//! What the remote tests share: the headless app, the scripted net
//! process and its handshake, the Python-shaped lines, the conformance net
//! `parcel-distribution` from petritype-rs, the Rust runner's state machine
//! in process behind the transport trait, and the scripts of the
//! conformance nets `shop` and `traffic-light`, whatever runs them.
//!
//! Each test binary uses a part of it, so the rest is dead code, and some
//! of the re-exports unused, there.

#![allow(dead_code, unused_imports)]

pub use std::collections::{HashSet, VecDeque};
pub use std::sync::{Arc, Mutex};
pub use std::time::{Duration, SystemTime};

pub use bevy::ecs::system::RunSystemOnce;
pub use bevy::prelude::*;
pub use bevy::time::TimeUpdateStrategy;
pub use petritype::{Event, Lent, Net, NetBuilder, PlaceId, TakeArc, TokenId, TransitionId};
pub use petritype_bevy::{
    Departing, Epoch, FiringPhase, InPane, InnerViewId, MirrorPlugin, MirrorSystems, NetReader,
    NetView, Pace, PetritypeEvent, Phase, RemoteNet, ScriptedHandle, ScriptedTransport, Selection,
    Stepper, TokenView, TransitionState, TransitionView, Transport, TransportError, ViewIndex,
};
pub use petritype_runner::protocol::Request;
pub use petritype_runner::{Input, LoadError, NetEntry, Outgoing, Owner, Params};
pub use serde_json::{Value, json};

/// How much time one `app.update()` takes, as far as the app is concerned.
pub const FRAME: Duration = Duration::from_millis(16);

/// Where a Fire under way is, with the one transition it launched: the
/// stepper's phase and its transitions in the shape these tests compare.
/// A Fire launches one firing, so a phase names one transition at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FirePhase {
    Ready,
    Requested,
    Absorbing(TransitionId),
    Running(TransitionId),
    Settling(TransitionId),
}

impl FirePhase {
    /// The phase of `stepper`, which must follow one firing at most.
    #[track_caller]
    pub fn of(stepper: &Stepper) -> Self {
        let transitions = stepper.transitions();
        let one = || match transitions.as_slice() {
            [one] => *one,
            many => panic!("a Fire follows one firing, and this follows {many:?}"),
        };
        match stepper.phase() {
            FiringPhase::Ready => FirePhase::Ready,
            FiringPhase::Requested => FirePhase::Requested,
            FiringPhase::Absorbing => FirePhase::Absorbing(one()),
            FiringPhase::Running => FirePhase::Running(one()),
            FiringPhase::Settling => FirePhase::Settling(one()),
        }
    }
}

/// A gate a test's transition function waits at. A firing's function starts
/// at its launch and the net lands its result at its next launching call or
/// catch-up, the viewer's every frame: a function that waits here keeps its
/// firing in flight until the test lets it through. Clones are the same
/// gate.
#[derive(Debug, Clone, Default)]
pub struct Gate(Arc<(Mutex<u64>, std::sync::Condvar)>);

impl Gate {
    /// A gate open from the start.
    pub fn opened() -> Self {
        let gate = Self::default();
        gate.open();
        gate
    }

    /// Waits until the gate lets this call through.
    pub fn wait(&self) {
        let (passes, changed) = &*self.0;
        let mut passes = passes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *passes == 0 {
            passes = changed
                .wait(passes)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if *passes != u64::MAX {
            *passes -= 1;
        }
    }

    /// Lets `calls` more calls through, those waiting first.
    pub fn let_through(&self, calls: u64) {
        let (passes, changed) = &*self.0;
        let mut passes = passes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *passes = passes.saturating_add(calls);
        changed.notify_all();
    }

    /// Opens the gate, for every call waiting and every one to come.
    pub fn open(&self) {
        self.let_through(u64::MAX);
    }
}

pub const RECEIVING: PlaceId = PlaceId::new(0);
pub const SORTING: PlaceId = PlaceId::new(1);
pub const STAGING: PlaceId = PlaceId::new(2);
pub const SORT: TransitionId = TransitionId::new(0);
pub const STAGE: TransitionId = TransitionId::new(1);
pub const DISPATCH: TransitionId = TransitionId::new(2);

pub fn token(n: u64) -> TokenId {
    TokenId::new(n)
}

// ----- the app ----------------------------------------------------------------

/// Every [`PetritypeEvent`] the mirror has emitted, oldest first.
#[derive(Resource, Debug, Default)]
pub struct Seen(pub Vec<Event>);

pub fn record(mut events: MessageReader<PetritypeEvent>, mut seen: ResMut<Seen>) {
    seen.0
        .extend(events.read().map(|PetritypeEvent(event)| event.clone()));
}

/// An app with the mirror and a remote net, and nothing else.
pub fn headless(remote: RemoteNet) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(remote)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        })
        .init_resource::<Seen>()
        .add_systems(Update, record.after(MirrorSystems::Mirror));
    app
}

/// An app connected to a scripted net process, and the handle playing it.
pub fn scripted(net: Option<&str>) -> (App, ScriptedHandle) {
    let (transport, handle) = ScriptedTransport::new();
    (
        headless(RemoteNet::connect(transport, net, json!({}))),
        handle,
    )
}

pub fn remote(app: &App) -> &RemoteNet {
    app.world().resource::<RemoteNet>()
}

pub fn phase(app: &App) -> Phase {
    remote(app).phase().clone()
}

pub fn epoch(app: &App) -> Option<Epoch> {
    app.world().resource::<ViewIndex>().epoch()
}

/// Asks the source a question through the public reader, as a system
/// would.
pub fn read<T: Send + 'static>(app: &mut App, ask: fn(NetView) -> T) -> T {
    app.world_mut()
        .run_system_once(move |net: NetReader| ask(net.view()))
        .expect("the reader runs")
}

/// Every token the mirror knows drawn in a place, those a firing reserved
/// took among them, over every place but the ports of subnet places, whose tokens are their subnets' and are not drawn out here, and
/// the places the canvas hides in a closed group's box, which counts their
/// tokens instead of drawing them (DESIGN §3.13). With every group open,
/// that is every place but the ports.
pub fn marking(app: &mut App) -> HashSet<TokenId> {
    use petritype_bevy::{LayoutNode, LayoutRes};
    app.world_mut()
        .run_system_once(|net: NetReader, layout: Res<LayoutRes>| {
            let view = net.view();
            view.places()
                .iter()
                .filter(|place| !place.is_window())
                .filter(|place| layout.hidden_in(LayoutNode::Place(place.id)).is_none())
                .flat_map(|place| view.drawn_tokens(place.id))
                .collect::<HashSet<TokenId>>()
        })
        .expect("the reader runs")
}

pub fn tokens_of(app: &mut App, place: PlaceId) -> Vec<TokenId> {
    match place.index() {
        0 => read(app, |view| view.tokens(RECEIVING)),
        1 => read(app, |view| view.tokens(SORTING)),
        2 => read(app, |view| view.tokens(STAGING)),
        _ => read(app, |view| view.tokens(PlaceId::new(3))),
    }
}

/// The canvas's token entities: a pane's ([`InPane`]) are another net's.
pub fn token_entities(app: &mut App) -> HashSet<TokenId> {
    let mut query = app
        .world_mut()
        .query_filtered::<&TokenView, Without<InPane>>();
    query.iter(app.world()).map(|view| view.id).collect()
}

pub fn token_view(app: &mut App, id: TokenId) -> Option<TokenView> {
    let mut query = app
        .world_mut()
        .query_filtered::<&TokenView, Without<InPane>>();
    query.iter(app.world()).find(|view| view.id == id).cloned()
}

/// Every entity of the canvas standing for `token`: a disc in a place, or
/// one on its way in to a transition. A token is one disc all the way, so
/// never more than one.
pub fn discs_of(app: &mut App, token: TokenId) -> Vec<Entity> {
    let mut query = app
        .world_mut()
        .query_filtered::<(Entity, Option<&TokenView>, Option<&Departing>), Without<InPane>>();
    query
        .iter(app.world())
        .filter(|(_, view, departing)| {
            view.is_some_and(|view| view.id == token)
                || departing.is_some_and(|departing| departing.token == token)
        })
        .map(|(entity, ..)| entity)
        .collect()
}

pub fn transition_state(app: &mut App, id: TransitionId) -> TransitionState {
    let mut query = app
        .world_mut()
        .query_filtered::<&TransitionView, Without<InPane>>();
    query
        .iter(app.world())
        .find(|view| view.id == id)
        .map(|view| view.state)
        .expect("the transition has an entity")
}

/// The invariant: after any update, the canvas's `TokenView`s are the
/// mirror's tokens, and [`ViewIndex`] agrees.
#[track_caller]
pub fn assert_mirror_exact(app: &mut App) {
    let expected = marking(app);
    let indexed: HashSet<TokenId> = app
        .world()
        .resource::<ViewIndex>()
        .tokens
        .keys()
        .copied()
        .collect();
    assert_eq!(indexed, expected, "ViewIndex does not match the mirror");
    assert_eq!(
        token_entities(app),
        expected,
        "the token entities do not match the mirror"
    );
}

/// Runs one update and checks the invariant.
#[track_caller]
pub fn update(app: &mut App) {
    app.update();
    assert_mirror_exact(app);
}

/// The two views of every port agree (DESIGN §3.12, protocol §12.7): for
/// each net the connection shows or follows (the loaded net and every inner
/// view live), and each of its subnet places whose subnet has a live view,
/// every port lists the same tokens, ids, labels and count in the net around
/// the subnet as in the subnet's view, and the box's count inside is the
/// view's tokens in the subnet's own places, its ports included and the
/// ports of its own subnet places left to theirs. Returns how many subnets
/// it compared.
#[track_caller]
pub fn assert_ports_agree(app: &mut App) -> usize {
    use petritype_bevy::PlaceKind;
    app.world_mut()
        .run_system_once(|net: NetReader, remote: Res<RemoteNet>| {
            let mut nets = vec![(String::from("the loaded net"), net.outer())];
            for id in remote.inner_views() {
                if let Some(view) = remote.inner_net_view(id) {
                    nets.push((remote.inner_breadcrumb(id).unwrap_or_default(), view));
                }
            }
            let mut compared = 0;
            for (around, outside) in &nets {
                for subnet in outside.places() {
                    if subnet.kind != PlaceKind::Subnet {
                        continue;
                    }
                    let Some(held) = outside.subnet(subnet.id) else {
                        continue;
                    };
                    let inside = remote.inner_views().into_iter().find_map(|id| {
                        remote
                            .inner_address(id)
                            .filter(|address| address.nested_id == held.nested_id)
                            .and_then(|_| remote.inner_net_view(id))
                    });
                    let Some(inside) = inside else {
                        continue;
                    };
                    compared += 1;
                    let own: Vec<_> = inside
                        .places()
                        .into_iter()
                        .filter(|place| place.kind == PlaceKind::Ordinary)
                        .collect();
                    for window in outside.ports(subnet.id) {
                        let name = outside.place(window).expect("a port").name;
                        let place = own
                            .iter()
                            .find(|place| place.name == name)
                            .unwrap_or_else(|| panic!("{} has no {name:?}", subnet.name));
                        let what = format!("{name:?} of {:?} in {around}", subnet.name);
                        assert!(place.port, "{what}: a port seen from inside");
                        assert_eq!(
                            outside.count(window),
                            inside.count(place.id),
                            "{what}: the count"
                        );
                        let tokens = outside.tokens(window);
                        assert_eq!(tokens, inside.tokens(place.id), "{what}: the tokens");
                        for token in tokens {
                            assert_eq!(
                                outside.label(window, token),
                                inside.label(place.id, token),
                                "{what}: the label of {token}"
                            );
                        }
                    }
                    let tokens: usize = own.iter().map(|place| inside.count(place.id)).sum();
                    assert_eq!(
                        held.count, tokens,
                        "the count inside {:?} in {around}",
                        subnet.name
                    );
                }
            }
            compared
        })
        .expect("the reader runs")
}

// ----- the levels ------------------------------------------------------------------

/// The conformance net `levels` (protocol §11, §12.7), petritype-rs's own
/// `petritype/examples/levels/net.rs`, which the Rust runner and the
/// `levels` example include too. It belongs to petritype-rs, so `cargo fmt`
/// here leaves it alone.
#[path = "../../../petritype-rs/petritype/examples/levels/net.rs"]
#[rustfmt::skip]
pub mod levels_net;

/// The world's places of `levels` in process: its own, and the places it
/// has for each level's ports.
#[derive(Debug, Clone, Copy)]
pub struct LevelsPlaces {
    pub door: PlaceId,
    pub level_1: PlaceId,
    pub lobby_1: PlaceId,
    pub exit_1: PlaceId,
    pub level_2: PlaceId,
    pub lobby_2: PlaceId,
    pub exit_2: PlaceId,
    pub outside: PlaceId,
}

/// `levels` in process as seeded, Ada, Bram and Cato at the door, and its
/// places found by name.
pub fn levels() -> (Net, LevelsPlaces) {
    let net = levels_net::build_levels().expect("the levels build");
    let named = |name: &str| net.place_named(name).expect("a place of the world");
    let port = |level: PlaceId, name: &str| {
        net.port_ref::<levels_net::Hero>(level, name)
            .expect("a port of the level")
            .id()
    };
    let (level_1, level_2) = (named("Level 1"), named("Level 2"));
    let places = LevelsPlaces {
        door: named("Door"),
        level_1,
        lobby_1: port(level_1, "Lobby"),
        exit_1: port(level_1, "Exit Hall"),
        level_2,
        lobby_2: port(level_2, "Lobby"),
        exit_2: port(level_2, "Exit Hall"),
        outside: named("Outside"),
    };
    (net, places)
}

/// Where the heroes of `levels` are, as the world and the views of its two
/// levels say it: the counts of the world's `Door`, of the four places it
/// has for the levels' ports (level 1's `Lobby` and `Exit Hall`, then level
/// 2's) and of `Outside`; the count inside each level's box; and the counts
/// of each level's own `Lobby`, `Arena` and `Exit Hall`, level 1's then
/// level 2's, from their views. The world's places are numbered as the
/// mirror numbers them, each subnet place with the places for its ports
/// right after it.
pub type Whereabouts = (Vec<usize>, Vec<usize>, Vec<usize>);

/// [`Whereabouts`] in the world the canvas shows, `views` the open views of
/// its two levels.
pub fn whereabouts(app: &mut App, views: [InnerViewId; 2]) -> Whereabouts {
    let world = [0, 2, 3, 5, 6, 7].map(|at| {
        app.world_mut()
            .run_system_once(move |net: NetReader| net.view().count(PlaceId::new(at)))
            .expect("the reader runs")
    });
    let boxes = [1, 4].map(|at| {
        app.world_mut()
            .run_system_once(move |net: NetReader| {
                net.view()
                    .subnet(PlaceId::new(at))
                    .expect("a subnet place")
                    .count
            })
            .expect("the reader runs")
    });
    let remote = app.world().resource::<RemoteNet>();
    let levels = views
        .iter()
        .flat_map(|&view| {
            let net = remote.inner_net_view(view).expect("a live view");
            [0, 1, 2].map(|at| net.count(PlaceId::new(at)))
        })
        .collect();
    (world.to_vec(), boxes.to_vec(), levels)
}

/// [`Whereabouts`] written as one row: the world's six counts, the two
/// boxes' and the levels' six.
fn whereabouts_of(row: [usize; 14]) -> Whereabouts {
    (row[..6].to_vec(), row[6..8].to_vec(), row[8..].to_vec())
}

/// The world as seeded: the three heroes at the door, the levels empty.
pub fn levels_seeded() -> Whereabouts {
    whereabouts_of([3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
}

/// The conformance net's stated run (protocol §11), one deep step at a
/// time, and where the heroes are after each: each hero in turn `Enter`s
/// level 1's lobby and the level's `Walk In`, `Fight` and `Win` follow,
/// inner first; then each in turn `Climb`s into level 2's lobby and its
/// three follow; then `Leave` three times. Then nothing is enabled.
pub fn levels_story() -> Vec<(&'static str, Whereabouts)> {
    #[rustfmt::skip]
    let story: [(&str, [usize; 14]); 27] = [
        //            world: door, lobby 1, exit 1, lobby 2, exit 2, outside;
        //            boxes: level 1, level 2;
        //            inside: lobby, arena, exit hall of level 1, then of level 2
        ("Enter",   [2, 1, 0, 0, 0, 0,  1, 0,  1, 0, 0,  0, 0, 0]),
        ("Walk In", [2, 0, 0, 0, 0, 0,  1, 0,  0, 1, 0,  0, 0, 0]),
        ("Fight",   [2, 0, 0, 0, 0, 0,  1, 0,  0, 1, 0,  0, 0, 0]),
        ("Win",     [2, 0, 1, 0, 0, 0,  1, 0,  0, 0, 1,  0, 0, 0]),
        ("Enter",   [1, 1, 1, 0, 0, 0,  2, 0,  1, 0, 1,  0, 0, 0]),
        ("Walk In", [1, 0, 1, 0, 0, 0,  2, 0,  0, 1, 1,  0, 0, 0]),
        ("Fight",   [1, 0, 1, 0, 0, 0,  2, 0,  0, 1, 1,  0, 0, 0]),
        ("Win",     [1, 0, 2, 0, 0, 0,  2, 0,  0, 0, 2,  0, 0, 0]),
        ("Enter",   [0, 1, 2, 0, 0, 0,  3, 0,  1, 0, 2,  0, 0, 0]),
        ("Walk In", [0, 0, 2, 0, 0, 0,  3, 0,  0, 1, 2,  0, 0, 0]),
        ("Fight",   [0, 0, 2, 0, 0, 0,  3, 0,  0, 1, 2,  0, 0, 0]),
        ("Win",     [0, 0, 3, 0, 0, 0,  3, 0,  0, 0, 3,  0, 0, 0]),
        ("Climb",   [0, 0, 2, 1, 0, 0,  2, 1,  0, 0, 2,  1, 0, 0]),
        ("Walk In", [0, 0, 2, 0, 0, 0,  2, 1,  0, 0, 2,  0, 1, 0]),
        ("Fight",   [0, 0, 2, 0, 0, 0,  2, 1,  0, 0, 2,  0, 1, 0]),
        ("Win",     [0, 0, 2, 0, 1, 0,  2, 1,  0, 0, 2,  0, 0, 1]),
        ("Climb",   [0, 0, 1, 1, 1, 0,  1, 2,  0, 0, 1,  1, 0, 1]),
        ("Walk In", [0, 0, 1, 0, 1, 0,  1, 2,  0, 0, 1,  0, 1, 1]),
        ("Fight",   [0, 0, 1, 0, 1, 0,  1, 2,  0, 0, 1,  0, 1, 1]),
        ("Win",     [0, 0, 1, 0, 2, 0,  1, 2,  0, 0, 1,  0, 0, 2]),
        ("Climb",   [0, 0, 0, 1, 2, 0,  0, 3,  0, 0, 0,  1, 0, 2]),
        ("Walk In", [0, 0, 0, 0, 2, 0,  0, 3,  0, 0, 0,  0, 1, 2]),
        ("Fight",   [0, 0, 0, 0, 2, 0,  0, 3,  0, 0, 0,  0, 1, 2]),
        ("Win",     [0, 0, 0, 0, 3, 0,  0, 3,  0, 0, 0,  0, 0, 3]),
        ("Leave",   [0, 0, 0, 0, 2, 1,  0, 2,  0, 0, 0,  0, 0, 2]),
        ("Leave",   [0, 0, 0, 0, 1, 2,  0, 1,  0, 0, 0,  0, 0, 1]),
        ("Leave",   [0, 0, 0, 0, 0, 3,  0, 0,  0, 0, 0,  0, 0, 0]),
    ];
    story
        .into_iter()
        .map(|(firing, row)| (firing, whereabouts_of(row)))
        .collect()
}

/// Where the heroes are at the end of [`levels_story`]: all three outside.
pub fn levels_done() -> Whereabouts {
    whereabouts_of([0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0])
}

/// The epoch of the canvas's net and of each of `views`' nets: a whole
/// state read again moves one.
pub fn epochs(app: &App, views: &[InnerViewId]) -> Vec<Option<Epoch>> {
    let remote = app.world().resource::<RemoteNet>();
    let mut all = vec![epoch(app)];
    all.extend(
        views
            .iter()
            .map(|&view| remote.inner_net_view(view).map(|net| net.epoch())),
    );
    all
}

/// Every request sent since the last call, as `(id, method, params)`.
pub fn take_requests(handle: &ScriptedHandle) -> Vec<(String, String, Value)> {
    let requests = handle.sent_requests();
    handle.take_sent();
    requests
}

/// The one request sent since the last call, which must be `method`.
#[track_caller]
pub fn one_request(handle: &ScriptedHandle, method: &str) -> (String, Value) {
    let requests = take_requests(handle);
    let methods: Vec<&str> = requests.iter().map(|(_, m, _)| m.as_str()).collect();
    assert_eq!(methods, [method], "expected one `{method}` request");
    let (id, _, params) = requests.into_iter().next().expect("one request");
    (id, params)
}

pub fn respond(handle: &ScriptedHandle, id: &str, result: Value) {
    handle.push(json!({ "id": id, "result": result }).to_string());
}

pub fn respond_error(handle: &ScriptedHandle, id: &str, code: &str, message: &str) {
    handle.push(json!({ "id": id, "error": { "message": message, "code": code } }).to_string());
}

pub fn notify(handle: &ScriptedHandle, method: &str, params: Value) {
    handle.push(json!({ "method": method, "params": params }).to_string());
}

/// The handshake, frame by frame, asserting each request: `describe`
/// answered with `describe`, `load` with `load_progress`, `reloaded` and
/// `load`, and `get_state` with `state`. Returns the `load` params sent.
#[track_caller]
pub fn connect(
    app: &mut App,
    handle: &ScriptedHandle,
    describe: Value,
    load: Value,
    state: Value,
) -> Value {
    let load_params = handshake(app, handle, describe, load, state);
    assert_eq!(phase(app), Phase::Live);
    load_params
}

/// The handshake of [`connect`] answered with a `state` the viewer
/// refuses: why the connection closed.
#[track_caller]
pub fn connect_refused(
    app: &mut App,
    handle: &ScriptedHandle,
    describe: Value,
    load: Value,
    state: Value,
) -> String {
    handshake(app, handle, describe, load, state);
    match phase(app) {
        Phase::Closed(reason) => reason,
        other => panic!("the state was not refused: {other:?}"),
    }
}

#[track_caller]
fn handshake(
    app: &mut App,
    handle: &ScriptedHandle,
    describe: Value,
    load: Value,
    state: Value,
) -> Value {
    update(app);
    let (id, _) = one_request(handle, "describe");
    assert_eq!(phase(app), Phase::Describing);
    respond(handle, &id, describe);
    update(app);
    let (id, load_params) = one_request(handle, "load");
    assert_eq!(phase(app), Phase::Loading);
    notify(
        handle,
        "load_progress",
        json!({"step": "build", "message": "building", "marking_stamp": 0,
               "running": false, "running_stamp": 0}),
    );
    let generation = load["generation"].clone();
    notify(
        handle,
        "reloaded",
        json!({"generation": generation, "reason": "load", "marking_stamp": 0,
               "running": false, "running_stamp": 0}),
    );
    respond(handle, &id, load);
    update(app);
    let (id, _) = one_request(handle, "get_state");
    assert_eq!(phase(app), Phase::Syncing);
    respond(handle, &id, state);
    update(app);
    load_params
}

// ----- Python-shaped lines -------------------------------------------------------

pub fn python_describe() -> Value {
    json!({
        "protocol_version": 4,
        "runtime": "python",
        "runtime_version": "0.9.0",
        "nets": [{"name": "parcel-distribution", "description": "Sort, stage and dispatch parcels",
                  "mode": "manual", "params": []}],
    })
}

pub fn python_load(generation: u64) -> Value {
    json!({"status": "loaded", "generation": generation, "marking_stamp": 0, "running": false, "running_stamp": 0})
}

/// A Python parcel's label.
pub fn parcel(id: u64) -> String {
    format!("Parcel(id={id}, deferrals=0)")
}

/// The wire form of a token.
pub fn wire_token(id: u64) -> Value {
    json!({"id": id.to_string(), "label": parcel(id)})
}

/// A transition as a topology lists it, each field the protocol always
/// sends at the Rust runner's default.
pub fn wire_transition(name: &str) -> Value {
    json!({"name": name, "runs": "thread", "waits_for_launch": false, "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false, "auto_concurrency": 1,
           "per_thread": 1, "priority": 0.0})
}

/// A transition's state as the state lists it, switched on with nothing
/// in flight and nothing fired: enabled at degree 1 and firable, or
/// neither.
pub fn wire_transition_state(enabled: bool) -> Value {
    json!({"switched_on": true, "enabled": enabled, "reserved": [], "in_flight": [], "between_tries": [],
           "enabling_degree": u32::from(enabled), "waiting_for_free_token": false,
           "firable": enabled, "waiting_for_thread": false, "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}})
}

/// The progress of a net that has fired nothing, as a state gives it.
pub fn no_progress() -> Value {
    json!({"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}, "last_landed": null,
           "last_progress_at": null})
}

/// The conformance net's state as the Python runner sends it, with the
/// given tokens listed in Receiving out of `count`, at `version`.
pub fn python_state_with(
    generation: u64,
    version: u64,
    receiving: impl IntoIterator<Item = u64>,
    count: usize,
) -> Value {
    let mut tokens: Vec<Value> = receiving.into_iter().map(wire_token).collect();
    if let Some(first) = tokens.first_mut() {
        first["fill"] = json!("#d94f4f");
    }
    let detail = |name: &str| {
        json!({"function_name": name.to_lowercase().replace(' ', "_"),
               "signature": "(parcel: Parcel) -> Parcel",
               "docstring": format!("{name} a parcel.")})
    };
    let zero = json!({"reserved": 0, "launched": 0, "landed": 0, "failed": 0});
    json!({
        "protocol_version": 4,
        "runtime": "python",
        "net": "parcel-distribution",
        "generation": generation,
        "marking_stamp": version,
        "running": false, "running_stamp": 0,
        "topology": {
            "places": [
                {"name": "Receiving", "type_name": "Parcel", "serializable": true, "port": true},
                {"name": "Sorting", "type_name": "Parcel", "serializable": true},
                {"name": "Staging Area", "type_name": "Parcel", "serializable": true},
                {"name": "Dispatched", "type_name": "Parcel", "serializable": true},
            ],
            "transitions": [
                {"name": "Sort", "detail": detail("Sort"), "runs": "thread", "waits_for_launch": false,
                 "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false, "auto_concurrency": 1, "per_thread": 1,
                 "priority": 0.0},
                {"name": "Stage", "detail": detail("Stage"), "runs": "thread", "waits_for_launch": false,
                 "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false, "auto_concurrency": 1, "per_thread": 1,
                 "priority": 0.0},
                {"name": "Dispatch Truck", "detail": detail("Dispatch Truck"), "runs": "thread", "waits_for_launch": false,
                 "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false, "auto_concurrency": 1, "per_thread": 1,
                 "priority": 0.0},
                {"name": "Dispatch Last Truck", "detail": detail("Dispatch Last Truck"),
                 "runs": "thread", "waits_for_launch": false, "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false, "auto_concurrency": 1,
                 "per_thread": 1, "priority": 0.0},
            ],
            "arcs": [
                {"name": "parcel", "place": "Receiving", "transition": "Sort", "direction": "in",
                 "does": "take"},
                {"name": "parcel", "place": "Sorting", "transition": "Sort", "direction": "out", "count": 1},
                {"name": "parcel", "place": "Sorting", "transition": "Stage", "direction": "in",
                 "does": "take"},
                {"name": "parcel", "place": "Staging Area", "transition": "Stage",
                 "direction": "out", "count": 1},
                {"name": "parcels", "place": "Staging Area", "transition": "Dispatch Truck",
                 "direction": "in", "does": "take", "list_of": "all", "at_least": 2},
                {"name": "dispatched", "place": "Dispatched", "transition": "Dispatch Truck",
                 "direction": "out", "count": 1},
                {"name": "left", "place": "Staging Area", "transition": "Dispatch Truck",
                 "direction": "out", "count": 1},
                {"name": "parcels", "place": "Staging Area", "transition": "Dispatch Last Truck",
                 "direction": "in", "does": "take", "list_of": "all", "at_least": 1},
                {"name": "receiving", "place": "Receiving", "transition": "Dispatch Last Truck",
                 "direction": "in", "does": "inhibit", "count": 1},
                {"name": "sorting", "place": "Sorting", "transition": "Dispatch Last Truck",
                 "direction": "in", "does": "inhibit", "count": 1},
                {"name": "dispatched", "place": "Dispatched", "transition": "Dispatch Last Truck",
                 "direction": "out", "count": 1},
                {"name": "left", "place": "Staging Area", "transition": "Dispatch Last Truck",
                 "direction": "out", "count": 1},
            ],
            "hints": {"positions": {"Receiving": {"x": 0, "y": 0}}},
            "tie_break": "first_declared",
        },
        "transitions": {
            "Sort": {"switched_on": true, "enabled": true, "reserved": [], "in_flight": [], "between_tries": [], "counts": zero,
                     "enabling_degree": 1, "waiting_for_free_token": false,
                     "firable": true, "waiting_for_thread": false, "priority": 0.0},
            "Stage": {"switched_on": true, "enabled": false, "reserved": [], "in_flight": [], "between_tries": [], "counts": zero,
                      "enabling_degree": 0, "waiting_for_free_token": false,
                      "firable": false, "waiting_for_thread": false, "priority": 0.0},
            "Dispatch Truck": {"switched_on": true, "enabled": false, "reserved": [], "in_flight": [], "between_tries": [],
                               "enabling_degree": 0, "waiting_for_free_token": false,
                               "firable": false, "waiting_for_thread": false,
                               "counts": zero},
            "Dispatch Last Truck": {"switched_on": true, "enabled": false, "reserved": [], "in_flight": [], "between_tries": [],
                                    "enabling_degree": 0, "waiting_for_free_token": false,
                                    "firable": false, "waiting_for_thread": false,
                                    "counts": zero},
        },
        "marking": {"places": {
            "Receiving": {"count": count, "tokens": tokens},
            "Sorting": {"count": 0, "tokens": []},
            "Staging Area": {"count": 0, "tokens": []},
            "Dispatched": {"count": 0, "tokens": []},
        }},
        "progress": {"counts": zero, "last_landed": null,
                     "last_progress_at": null},
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        "an_extra_field": {"ignored": true},
    })
}

/// The conformance net freshly loaded: seven parcels "1" to "7" in
/// Receiving. The Python runner numbers the tokens it makes after them from
/// "8".
pub fn python_state(generation: u64) -> Value {
    python_state_with(generation, 0, 1..=7, 7)
}

/// An app live on the Python-shaped conformance net.
pub fn live_python() -> (App, ScriptedHandle) {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    connect(
        &mut app,
        &handle,
        python_describe(),
        python_load(1),
        python_state(1),
    );
    (app, handle)
}

/// Sort's `launched` as firing `firing`, taking parcel `taken` out of
/// Receiving, at `version`.
pub fn sort_launched(version: u64, firing: u64, taken: u64) -> Value {
    json!({
        "firing": firing,
        "transition": "Sort",
        "launched_at": "2026-12-08T10:00:00.000Z",
        "tokens": [{"arc": "parcel", "place": "Receiving", "id": taken.to_string(),
                    "does": "take"}],
        "marking_stamp": version,
        "running": false, "running_stamp": 0,
    })
}

/// Sort's `landed` for firing `firing`: parcel `taken` passed on into
/// Sorting as `made`, at `version`.
pub fn sort_landed(version: u64, firing: u64, made: u64, taken: u64) -> Value {
    json!({
        "firing": firing,
        "transition": "Sort",
        "produced": [{"arc": "parcel", "place": "Sorting", "id": made.to_string(),
                      "label": parcel(taken), "fill": "#4f8fd9"}],
        "duration_ms": 1.25,
        "marking_stamp": version,
        "running": false, "running_stamp": 0,
    })
}

/// One firing of Sort told whole, as a runner tells a quick one: its
/// launch at `version` and its landing at `version + 1`, in one batch.
pub fn sort_fires(handle: &ScriptedHandle, version: u64, firing: u64, taken: u64, made: u64) {
    notify(handle, "launched", sort_launched(version, firing, taken));
    notify(
        handle,
        "landed",
        sort_landed(version + 1, firing, made, taken),
    );
}

// ----- the Rust runner, in process -----------------------------------------------------

/// The conformance net `parcel-distribution` (protocol §11), petritype-rs's
/// own `petritype/examples/parcel_distribution/net.rs`, which the Rust
/// runner includes too. It belongs to petritype-rs, so `cargo fmt` here
/// leaves it alone.
#[path = "../../../petritype-rs/petritype/examples/parcel_distribution/net.rs"]
#[rustfmt::skip]
pub mod parcel_distribution_net;

/// The conformance net as the Rust runner loads it, for a [`NetEntry`].
pub fn parcel_distribution(_: &Params) -> Result<Net, LoadError> {
    Ok(parcel_distribution_net::build_parcel_distribution()?.net)
}

/// The Rust runner's state machine behind the transport trait: each
/// request line goes to [`Owner::handle`], and the transport waits, within
/// the call, for every transition function the net launched meanwhile to
/// return (told by [`Owner::wake_on_return`]) or run out of time, feeding
/// the owner each return and every tick it asks for, so that a request's
/// lines are all there by the next `receive`. That drains the returns told
/// since, an abandoned function's among them, into the owner first.
pub struct OwnerTransport {
    owner: Mutex<Owner>,
    returns: Mutex<std::sync::mpsc::Receiver<()>>,
    lines: VecDeque<String>,
}

/// How long past the earliest real-time limit the owner is ticked to fail
/// a firing out of time, so that a transition function returning at the
/// edge of its time comes home for the core to judge rather than racing the
/// tick, as the runner's replay does.
const GRACE: Duration = Duration::from_millis(20);

impl OwnerTransport {
    pub fn new() -> Self {
        Self::carrying(vec![NetEntry::new(
            "parcel-distribution",
            parcel_distribution,
        )])
    }

    /// The runner's state machine carrying `nets`.
    pub fn carrying(nets: Vec<NetEntry>) -> Self {
        let status = petritype_runner::StatusCell::default();
        let mut owner = Owner::new(nets, status, Duration::from_secs(30));
        let (tell, returns) = std::sync::mpsc::channel();
        owner.wake_on_return(move || {
            let _ = tell.send(());
        });
        Self {
            owner: Mutex::new(owner),
            returns: Mutex::new(returns),
            lines: VecDeque::new(),
        }
    }
}

impl OwnerTransport {
    /// Hands `input` to the owner, then a tick while it wants one, and
    /// while a firing of the loaded net is in flight, its function's return
    /// as it is told, or a tick once the earliest real-time limit has
    /// passed; keeping the lines it writes.
    fn feed(&mut self, input: Input) {
        let owner = self.owner.get_mut().expect("the owner is not poisoned");
        let returns = self.returns.get_mut().expect("the channel is not poisoned");
        let mut next = Some(input);
        while let Some(input) = next.take() {
            for outgoing in owner.handle(input) {
                if let Outgoing::Line(line) = outgoing {
                    self.lines.push_back(line);
                }
            }
            if owner.wants_tick() {
                next = Some(Input::Tick);
            } else if let Some(left) = owner.wake_in() {
                next = Some(match returns.recv_timeout(left + GRACE) {
                    Ok(()) => Input::Returned,
                    Err(_) => Input::Tick,
                });
            }
        }
    }
}

impl Transport for OwnerTransport {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        let request = Request::parse(line).map_err(|error| TransportError(error.message))?;
        self.feed(Input::Request(request));
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        let returns = self.returns.get_mut().expect("the channel is not poisoned");
        if returns.try_iter().count() > 0 {
            self.feed(Input::Returned);
        }
        Ok(self.lines.drain(..).collect())
    }
}

impl OwnerTransport {
    /// The loaded net's state as the runner writes it now (`get_state`),
    /// read past the connection, which never sees it: what a mirror is
    /// checked against.
    pub fn state_now(&mut self) -> Value {
        let line = json!({"id": "probe", "method": "get_state", "params": {}}).to_string();
        let request = Request::parse(&line).expect("the probe parses");
        let owner = self.owner.get_mut().expect("the owner is not poisoned");
        owner
            .handle(Input::Request(request))
            .into_iter()
            .find_map(|outgoing| match outgoing {
                Outgoing::Line(line) => serde_json::from_str::<Value>(&line)
                    .ok()
                    .filter(|answer| answer["id"] == "probe")
                    .map(|answer| answer["result"].clone()),
                _ => None,
            })
            .expect("the runner answers the probe")
    }
}

/// A transport on the Rust runner's state machine that the test keeps a
/// hold of too, to read its state past the connection
/// ([`OwnerTransport::state_now`]).
#[derive(Clone)]
pub struct SharedOwner(pub Arc<Mutex<OwnerTransport>>);

impl Transport for SharedOwner {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        self.0.lock().expect("not poisoned").send(line)
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        self.0.lock().expect("not poisoned").receive()
    }
}

/// An app live on the Rust runner's conformance net, in process.
pub fn live_rust() -> App {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::new(),
        Some("parcel-distribution"),
        json!({}),
    ));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    app
}

// ----- what the two scripts share -----------------------------------------------------

/// A place's tokens, oldest first, as the view lists them.
pub fn tokens_in(app: &mut App, place: PlaceId) -> Vec<TokenId> {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().tokens(place))
        .expect("the reader runs")
}

/// The value of a string token, read back from its label: a string's label
/// is its `Debug`, double-quoted, in process and from the Rust runner, and
/// its `repr`, single-quoted, from the Python runner.
pub fn unquote(label: String) -> String {
    if let Ok(value) = serde_json::from_str::<String>(&label) {
        return value;
    }
    match label
        .strip_prefix('\'')
        .and_then(|inner| inner.strip_suffix('\''))
    {
        Some(inner) => inner.to_string(),
        None => label,
    }
}

/// The values of a place's string tokens, oldest first, read back from
/// their labels ([`unquote`]).
pub fn values(app: &mut App, place: PlaceId) -> Vec<String> {
    app.world_mut()
        .run_system_once(move |net: NetReader| {
            let view = net.view();
            view.tokens(place)
                .into_iter()
                .map(|token| unquote(view.label(place, token).unwrap_or_default()))
                .collect::<Vec<String>>()
        })
        .expect("the reader runs")
}

/// The tokens the last firing the view saw launched took, and where from;
/// the tokens it read stay out of it.
pub fn last_taken(app: &App) -> Vec<(PlaceId, TokenId)> {
    app.world()
        .resource::<Seen>()
        .0
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::Launched {
                tokens: Some(tokens),
                ..
            } => Some(
                tokens
                    .iter()
                    .filter(|token| token.does == petritype::Does::Take)
                    .map(|token| (token.place, token.id))
                    .collect(),
            ),
            _ => None,
        })
        .expect("a firing was launched")
}

/// Whether the view reads `arc`, by its name, and the canvas draws an arc
/// that declares what it does.
#[track_caller]
fn assert_arc_read_and_drawn(app: &mut App, arc: petritype_bevy::ArcSummary) {
    use petritype_bevy::{ArcSummary, ArcView, ArcViewKind};

    let arcs: Vec<ArcSummary> = read(app, |view| view.arcs());
    assert!(arcs.contains(&arc), "no {arc:?} in {arcs:?}");
    let Some(input) = arc.input() else {
        panic!("{arc:?} is not an input arc");
    };
    let mut query = app
        .world_mut()
        .query_filtered::<&ArcView, Without<InPane>>();
    let kinds: Vec<ArcViewKind> = query.iter(app.world()).map(|arc| arc.kind).collect();
    assert!(kinds.contains(&ArcViewKind::Input(input)), "{kinds:?}");
}

// ----- the shop ------------------------------------------------------------------

/// The places of the conformance net `shop` (protocol §11; petritype-rs
/// `petritype/examples/shop/net.rs`), in declaration order, which is the
/// order of their ids.
pub const SHOP_PLACES: [&str; 4] = ["Orders", "Promotions", "Priced", "Savings"];
pub const ORDERS: PlaceId = PlaceId::new(0);
pub const PROMOTIONS: PlaceId = PlaceId::new(1);
pub const PRICED: PlaceId = PlaceId::new(2);
pub const SAVINGS: PlaceId = PlaceId::new(3);
/// Takes an order and surveys `Promotions`.
pub const PRICE_ORDER: TransitionId = TransitionId::new(0);

/// The labels of the places transcript `07_shop.json` pins,
/// as the view reads them: `Priced`, `Savings` and `Promotions`.
pub fn shop_table(app: &mut App) -> [Vec<String>; 3] {
    [PRICED, SAVINGS, PROMOTIONS].map(|place| values(app, place))
}

/// Whether `table` has as many labels in each column as `expected`, each
/// holding every piece of text expected of it: a Rust runner's labels are
/// `Debug`, a Python runner's `repr`, and the numbers and names in them
/// are the same. A label in process is cut to the net's limit, which a
/// receipt's total, written last, passes, so a receipt is known by its
/// basket and the arithmetic by the savings.
fn shop_table_fits(table: &[Vec<String>; 3], expected: &[&[&[&str]]; 3]) -> bool {
    table.iter().zip(expected).all(|(labels, wanted)| {
        labels.len() == wanted.len()
            && labels
                .iter()
                .zip(wanted.iter())
                .all(|(label, pieces)| pieces.iter().all(|piece| label.contains(piece)))
    })
}

/// The script of transcript `07_shop.json` on the shop
/// (protocol §11), stepped where the transcript runs the shop 24/7, through
/// the view, checking the shop's table after each step: the transcript's
/// orders and promotions, as JSON. `inject` puts a token at the back of a
/// place and returns once the view lists it; `step` fires one transition
/// through the [`Stepper`](petritype_bevy::Stepper) and returns once the
/// view has the firing; `until` returns once its check holds, or fails,
/// which for a net that answers in the frame is at once.
#[track_caller]
pub fn the_shop_script(
    app: &mut App,
    mut inject: impl FnMut(&mut App, PlaceId, Value),
    mut step: impl FnMut(&mut App),
    until: impl Fn(&mut App, &str, &dyn Fn(&mut App) -> bool),
) {
    use petritype::Count;
    use petritype_bevy::{ArcSummary, InputDoes};

    // The survey, a read of every token that accepts an empty place, read
    // as it declares, with no filter, and drawn so.
    assert_arc_read_and_drawn(
        app,
        ArcSummary::Input {
            name: "promotions".into(),
            place: PROMOTIONS,
            transition: PRICE_ORDER,
            does: InputDoes::Read,
            count: Count::All { at_least: 0 },
            filter: None,
            reaches: Vec::new(),
            cancels_reserved: false,
            chosen: false,
        },
    );

    let row = |app: &mut App, after: &str, expected: [&[&[&str]]; 3]| {
        until(app, after, &|app| {
            shop_table_fits(&shop_table(app), &expected)
        });
        let table = shop_table(app);
        assert!(
            shop_table_fits(&table, &expected),
            "after {after}: {table:?}"
        );
    };

    // An order, no promotion running: Price Order fires all the same, and
    // saves nothing.
    inject(
        app,
        ORDERS,
        json!({"number": 1, "basket": "Tea for two", "subtotal": 1200, "shipping": 450}),
    );
    until(app, "Price Order enabled on an empty Promotions", &|app| {
        read(app, |view| view.enabled()) == [PRICE_ORDER]
    });
    step(app);
    row(
        app,
        "Price Order (no promotions)",
        [&[&["Tea for two"]], &[], &[]],
    );
    assert_eq!(last_taken(app).len(), 1, "the order alone");

    // Three promotions running and no order: Price Order waits for one.
    inject(
        app,
        PROMOTIONS,
        json!({"name": "10% off", "percent_off": 10}),
    );
    inject(
        app,
        PROMOTIONS,
        json!({"name": "£5 off orders over £30", "amount_off": 500, "minimum": 3000}),
    );
    inject(
        app,
        PROMOTIONS,
        json!({"name": "Free shipping", "free_shipping": true}),
    );
    until(app, "nothing enabled without an order", &|app| {
        read(app, |view| view.enabled()).is_empty()
    });
    let running = tokens_in(app, PROMOTIONS);
    // An order below the £30 minimum: 10% off and free shipping apply, one
    // saving each, and the third saves nothing and has none.
    inject(
        app,
        ORDERS,
        json!({"number": 2, "basket": "Teapot", "subtotal": 2800, "shipping": 450}),
    );
    step(app);
    row(
        app,
        "Price Order (three running)",
        [
            &[&["Tea for two"], &["Teapot"]],
            &[&["10% off", "280"], &["Free shipping", "450"]],
            &[&["10% off"], &["5 off orders over"], &["Free shipping"]],
        ],
    );
    assert_eq!(
        tokens_in(app, PROMOTIONS),
        running,
        "the survey leaves Promotions as it was, ids and all"
    );
    assert!(
        last_taken(app).iter().all(|(place, _)| *place == ORDERS),
        "a survey consumes nothing"
    );
    assert!(tokens_in(app, ORDERS).is_empty(), "every order priced");

    // With the promotions still running, no order: nothing more fires.
    until(app, "the shop quiescent", &|app| {
        read(app, |view| view.enabled()).is_empty()
    });
}

// ----- the traffic light -------------------------------------------------------------

/// The places of the conformance net `traffic-light` (protocol §11,
/// petritype-rs `petritype/examples/traffic_light/net.rs`), in declaration
/// order, which is the order of their ids.
pub const TRAFFIC_LIGHT_PLACES: [&str; 4] = ["Light", "Waiting", "Passed", "Holds"];
/// The light: one token, whose value is the colour, `"red"`, `"green"` or
/// `"amber"`.
pub const LIGHT: PlaceId = PlaceId::new(0);
pub const WAITING: PlaceId = PlaceId::new(1);
pub const PASSED: PlaceId = PlaceId::new(2);
/// Each hold of the light, noted when its launch let the light go.
pub const HOLDS: PlaceId = PlaceId::new(3);
/// Guarded on green and someone waiting: drains `Waiting`, reads `Light`,
/// and writes the cars to `Passed`.
pub const GO: TransitionId = TransitionId::new(0);
/// Unguarded: takes the light and writes the next colour back, red to
/// green, green to amber, amber to red.
pub const CHANGE: TransitionId = TransitionId::new(1);
/// Reads the light and waits for its launch: a firing chosen for it is
/// reserved and holds the light, so `Change` waits until a launch lets it
/// go. Declared last, it is the net's choice only when nothing else can
/// fire.
pub const HOLD: TransitionId = TransitionId::new(2);

/// Every place of the traffic light, as the view reads it, in declaration
/// order: `Light`, `Waiting` and `Passed`.
pub fn traffic_light_table(app: &mut App) -> [Vec<String>; 3] {
    [LIGHT, WAITING, PASSED].map(|place| values(app, place))
}

/// The script of transcript `08_traffic_light.json` on the traffic light
/// (protocol §11), from its seed, through the view, checking every place
/// and what is enabled after each step and arrival; `inject`, `step` and
/// `until` as for [`the_shop_script`]. `Light` always holds one token, its
/// colour: a new one after every `Change`, the same one, id and all, after
/// `Go`, whose read leaves it in its place.
#[track_caller]
pub fn the_traffic_light_script(
    app: &mut App,
    mut inject: impl FnMut(&mut App, PlaceId, Value),
    mut step: impl FnMut(&mut App),
    until: impl Fn(&mut App, &str, &dyn Fn(&mut App) -> bool),
) {
    use petritype::Count;
    use petritype_bevy::{ArcSummary, InputDoes};

    // The reset arc with no least, an arc that accepts an empty place, and
    // the read beside it, both `Go`'s, read as they declare, with no
    // filter, and drawn so.
    for (name, place, transition, does, count) in [
        (
            "cars",
            WAITING,
            GO,
            InputDoes::Take,
            Count::All { at_least: 0 },
        ),
        ("light", LIGHT, GO, InputDoes::Read, Count::One),
    ] {
        assert_arc_read_and_drawn(
            app,
            ArcSummary::Input {
                name: name.into(),
                place,
                transition,
                does,
                count,
                filter: None,
                reaches: Vec::new(),
                cancels_reserved: false,
                chosen: false,
            },
        );
    }

    let row = |app: &mut App, after: &str, expected: [&[&str]; 3]| {
        let expected: [Vec<String>; 3] =
            expected.map(|column| column.iter().map(|value| value.to_string()).collect());
        until(app, after, &|app| traffic_light_table(app) == expected);
        assert_eq!(traffic_light_table(app), expected, "after {after}");
    };
    let enabled = |app: &mut App, what: &str, expected: &'static [TransitionId]| {
        until(app, what, &|app| {
            read(app, |view| view.enabled()) == expected
        });
    };
    // One step that fires `Change`: the light alone taken, and a new token
    // for the new colour.
    let change =
        |app: &mut App, step: &mut dyn FnMut(&mut App), after: &str, expected: [&[&str]; 3]| {
            let light = tokens_in(app, LIGHT);
            step(app);
            row(app, after, expected);
            assert_eq!(last_taken(app), [(LIGHT, light[0])], "the light alone");
            assert_ne!(
                tokens_in(app, LIGHT),
                light,
                "a new token for the new colour"
            );
        };

    // The seed: the light at red, nobody waiting, and `Change` and `Hold`
    // enabled, `Go` held by its guard. `Hold`, declared last, is never the
    // net's choice here, so the light is never held.
    row(app, "the seed", [&["red"], &[], &[]]);
    enabled(app, "Change and Hold enabled at red", &[CHANGE, HOLD]);
    change(app, &mut step, "Change (to green)", [&["green"], &[], &[]]);
    // Green with nobody waiting: `Go` is held by the other half of its
    // guard, so the drain never fires on an empty queue and the light
    // goes on.
    enabled(
        app,
        "Change and Hold enabled at green, nobody waiting",
        &[CHANGE, HOLD],
    );
    change(app, &mut step, "Change (to amber)", [&["amber"], &[], &[]]);
    enabled(app, "Change and Hold enabled at amber", &[CHANGE, HOLD]);

    // Two cars arrive at amber: `Go` is not enabled, and they wait.
    inject(app, WAITING, json!("Car 1"));
    inject(app, WAITING, json!("Car 2"));
    row(
        app,
        "two cars arriving at amber",
        [&["amber"], &["Car 1", "Car 2"], &[]],
    );
    enabled(
        app,
        "Change and Hold enabled at amber, two waiting",
        &[CHANGE, HOLD],
    );
    let cars = tokens_in(app, WAITING);
    change(
        app,
        &mut step,
        "Change (to red)",
        [&["red"], &["Car 1", "Car 2"], &[]],
    );
    assert_eq!(tokens_in(app, WAITING), cars, "the cars still waiting");
    enabled(
        app,
        "Change and Hold enabled at red, two waiting",
        &[CHANGE, HOLD],
    );
    change(
        app,
        &mut step,
        "Change (to green, two waiting)",
        [&["green"], &["Car 1", "Car 2"], &[]],
    );
    assert_eq!(tokens_in(app, WAITING), cars, "the cars still waiting");

    // Green with cars waiting: all three enabled, and `Go`, declared
    // first, fires. Everyone who waited goes, oldest first; the light is only
    // read.
    enabled(
        app,
        "Go, Change and Hold enabled at green, two waiting",
        &[GO, CHANGE, HOLD],
    );
    let light = tokens_in(app, LIGHT);
    step(app);
    row(
        app,
        "Go (two waiting)",
        [&["green"], &[], &["Car 1", "Car 2"]],
    );
    let drained: Vec<(PlaceId, TokenId)> = cars.iter().map(|car| (WAITING, *car)).collect();
    assert_eq!(
        last_taken(app),
        drained,
        "the cars alone, oldest first: the light only read"
    );
    assert_eq!(
        tokens_in(app, LIGHT),
        light,
        "the read leaves the light in Light, id and all"
    );
    enabled(
        app,
        "Change and Hold enabled at green, nobody waiting",
        &[CHANGE, HOLD],
    );

    // A car arriving at green goes straight through, reading the light.
    inject(app, WAITING, json!("Car 3"));
    enabled(
        app,
        "Go, Change and Hold enabled at green, one waiting",
        &[GO, CHANGE, HOLD],
    );
    let car = tokens_in(app, WAITING);
    step(app);
    row(
        app,
        "Go (one waiting)",
        [&["green"], &[], &["Car 1", "Car 2", "Car 3"]],
    );
    assert_eq!(last_taken(app), [(WAITING, car[0])], "the car alone");
    assert_eq!(
        tokens_in(app, LIGHT),
        light,
        "the read leaves the light in Light, id and all"
    );
    enabled(
        app,
        "Change and Hold enabled after the car",
        &[CHANGE, HOLD],
    );
    change(
        app,
        &mut step,
        "Change (to amber, at the end)",
        [&["amber"], &[], &["Car 1", "Car 2", "Car 3"]],
    );

    // The light cycles by itself: the net never quiesces.
    enabled(app, "Change and Hold still enabled", &[CHANGE, HOLD]);
}
