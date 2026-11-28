//! What the remote tests share: the headless app, the scripted net
//! process and its handshake, the Python-shaped lines, the Rust runner's
//! state machine in process behind the transport trait, and the scripts of
//! the conformance nets `shop` and `traffic-light`, whatever runs them.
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
pub use petritype::{
    Event, Net, NetBuilder, PlaceId, TakeAllEdge, TakeEdge, TokenId, TransitionId,
};
pub use petritype_bevy::{
    Departing, Epoch, InPane, InnerViewId, MirrorPlugin, MirrorSystems, NetReader, NetView, Pace,
    PetritypeEvent, Phase, RemoteNet, ScriptedHandle, ScriptedTransport, Selection, TokenView,
    TransitionState, TransitionView, Transport, TransportError, ViewIndex,
};
pub use petritype_runner::protocol::Request;
pub use petritype_runner::{Input, LoadError, NetEntry, Outgoing, Owner, Params};
pub use serde_json::{Value, json};

/// How much time one `app.update()` takes, as far as the app is concerned.
pub const FRAME: Duration = Duration::from_millis(16);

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

/// Every token the mirror knows, over every place but the ports of subnet
/// places, whose tokens are their subnets' and are not drawn out here, and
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
                .flat_map(|place| view.tokens(place.id))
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

/// Where the hero of the conformance net `levels` (protocol §11) is, as the
/// world and the views of its two levels say it: the counts of the world's
/// `Door`, of the four places it has for the levels' ports (level 1's
/// `Lobby` and `Exit Hall`, then level 2's) and of `Outside`; the count
/// inside each level's box; and the counts of each level's own `Lobby`,
/// `Arena` and `Exit Hall`, level 1's then level 2's, from their views.
/// The world's places are numbered as the mirror numbers them, each subnet
/// place with the places for its ports right after it.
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

/// The world as seeded: the hero at the door, the levels empty.
pub fn levels_seeded() -> Whereabouts {
    (vec![1, 0, 0, 0, 0, 0], vec![0, 0], vec![0; 6])
}

/// The conformance net's story (protocol §11), one deep step at a time, and
/// where the hero is after each: `Enter` into level 1's lobby; the level's
/// `Walk In`, `Fight` and `Win`, inner first; `Climb` into level 2's lobby;
/// its three; and `Leave`. Then nothing is fireable.
pub fn levels_story() -> Vec<(&'static str, Whereabouts)> {
    vec![
        (
            "Enter",
            (vec![0, 1, 0, 0, 0, 0], vec![1, 0], vec![1, 0, 0, 0, 0, 0]),
        ),
        (
            "Walk In",
            (vec![0, 0, 0, 0, 0, 0], vec![1, 0], vec![0, 1, 0, 0, 0, 0]),
        ),
        (
            "Fight",
            (vec![0, 0, 0, 0, 0, 0], vec![1, 0], vec![0, 1, 0, 0, 0, 0]),
        ),
        (
            "Win",
            (vec![0, 0, 1, 0, 0, 0], vec![1, 0], vec![0, 0, 1, 0, 0, 0]),
        ),
        (
            "Climb",
            (vec![0, 0, 0, 1, 0, 0], vec![0, 1], vec![0, 0, 0, 1, 0, 0]),
        ),
        (
            "Walk In",
            (vec![0, 0, 0, 0, 0, 0], vec![0, 1], vec![0, 0, 0, 0, 1, 0]),
        ),
        (
            "Fight",
            (vec![0, 0, 0, 0, 0, 0], vec![0, 1], vec![0, 0, 0, 0, 1, 0]),
        ),
        (
            "Win",
            (vec![0, 0, 0, 0, 1, 0], vec![0, 1], vec![0, 0, 0, 0, 0, 1]),
        ),
        ("Leave", (vec![0, 0, 0, 0, 0, 1], vec![0, 0], vec![0; 6])),
    ]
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
        json!({"step": "build", "message": "building", "marking_version": 0, "running": false}),
    );
    let generation = load["generation"].clone();
    notify(
        handle,
        "reloaded",
        json!({"generation": generation, "reason": "load", "marking_version": 0, "running": false}),
    );
    respond(handle, &id, load);
    update(app);
    let (id, _) = one_request(handle, "get_state");
    assert_eq!(phase(app), Phase::Syncing);
    respond(handle, &id, state);
    update(app);
    assert_eq!(phase(app), Phase::Live);
    load_params
}

// ----- Python-shaped lines -------------------------------------------------------

pub fn python_describe() -> Value {
    json!({
        "protocol_version": 2,
        "runtime": "python",
        "runtime_version": "0.9.0",
        "nets": [{"name": "parcel-distribution", "description": "Sort, stage and dispatch parcels",
                  "mode": "manual", "params": []}],
    })
}

pub fn python_load(generation: u64) -> Value {
    json!({"status": "loaded", "generation": generation, "marking_version": 0})
}

/// A Python parcel's label.
pub fn parcel(id: u64) -> String {
    format!("Parcel(id={id}, deferrals=0)")
}

/// The wire form of a token.
pub fn wire_token(id: u64) -> Value {
    json!({"id": id.to_string(), "label": parcel(id)})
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
        first["color"] = json!("#d94f4f");
    }
    let detail = |name: &str| {
        json!({"function_name": name.to_lowercase().replace(' ', "_"),
               "signature": "(parcel: Parcel) -> Parcel",
               "docstring": format!("{name} a parcel.")})
    };
    json!({
        "protocol_version": 2,
        "runtime": "python",
        "net": "parcel-distribution",
        "generation": generation,
        "marking_version": version,
        "running": false,
        "topology": {
            "places": [
                {"name": "Receiving", "type_name": "Parcel", "serializable": true},
                {"name": "Sorting", "type_name": "Parcel", "serializable": true},
                {"name": "Staging Area", "type_name": "Parcel", "serializable": true},
                {"name": "Dispatched", "type_name": "Parcel", "serializable": true},
            ],
            "transitions": [
                {"name": "Sort", "detail": detail("Sort")},
                {"name": "Stage", "detail": detail("Stage")},
                {"name": "Dispatch Truck", "detail": detail("Dispatch Truck")},
            ],
            "edges": [
                {"place": "Receiving", "transition": "Sort", "direction": "in", "kind": "take"},
                {"place": "Sorting", "transition": "Sort", "direction": "out"},
                {"place": "Sorting", "transition": "Stage", "direction": "in", "kind": "take"},
                {"place": "Staging Area", "transition": "Stage", "direction": "out"},
                {"place": "Staging Area", "transition": "Dispatch Truck", "direction": "in",
                 "kind": "take_all"},
                {"place": "Dispatched", "transition": "Dispatch Truck", "direction": "out",
                 "slot": 0},
                {"place": "Staging Area", "transition": "Dispatch Truck", "direction": "out",
                 "slot": 1},
            ],
            "hints": {"positions": {"Receiving": {"x": 0, "y": 0}}},
        },
        "transitions": {
            "Sort": {"enabled": true, "fireable": true, "in_flight": false, "priority": 0.0},
            "Stage": {"enabled": true, "fireable": false, "in_flight": false, "priority": 0.0},
            "Dispatch Truck": {"enabled": true, "fireable": false, "in_flight": false},
        },
        "marking": {"places": {
            "Receiving": {"count": count, "tokens": tokens},
            "Sorting": {"count": 0, "tokens": []},
            "Staging Area": {"count": 0, "tokens": []},
            "Dispatched": {"count": 0, "tokens": []},
        }},
        "progress": {"step_count": 0, "last_fired": null, "fired_counts": {},
                     "last_progress_at": null},
        "an_extra_field": {"ignored": true},
    })
}

/// The conformance net freshly loaded: eight parcels "1" to "8" in
/// Receiving.
pub fn python_state(generation: u64) -> Value {
    python_state_with(generation, 0, 1..=8, 8)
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

/// A one-piece `fired` of Sort taking `taken` and making `made`: a
/// one-piece runtime's shape, which the Python runner sent until
/// 2026-10-04 and neither runner sends now.
pub fn sort_fired(version: u64, taken: u64, made: u64) -> Value {
    json!({
        "transition": "Sort",
        "consumed": [["Receiving", taken.to_string()]],
        "produced": [["Sorting", made.to_string(), parcel(taken), "#4f8fd9"]],
        "duration_ms": 1.25,
        "marking_version": version,
        "running": false,
    })
}

// ----- the Rust runner, in process -----------------------------------------------------

/// The conformance net's parcel, with the Python model's field names.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Parcel {
    id: u32,
    #[serde(default)]
    deferrals: u32,
}

/// The conformance net of protocol §11, as the runner's example builds it:
/// `Receiving` its port, where a parcel comes in from outside.
pub fn parcel_distribution(_: &Params) -> Result<Net, LoadError> {
    let mut b = NetBuilder::new();
    let receiving = b.place::<Parcel>("Receiving");
    let sorting = b.place::<Parcel>("Sorting");
    let staging = b.place::<Parcel>("Staging Area");
    let dispatched = b.place::<Parcel>("Dispatched");
    for place in [receiving, sorting, staging, dispatched] {
        b.serializable(place);
    }
    b.port(receiving);
    b.seed(receiving, (1..=8).map(|id| Parcel { id, deferrals: 0 }));
    b.transition("Sort", (TakeEdge(receiving),), (sorting,), |p: Parcel| (p,));
    b.transition("Stage", (TakeEdge(sorting),), (staging,), |p: Parcel| (p,));
    b.transition(
        "Dispatch Truck",
        (TakeAllEdge(staging),),
        (dispatched, staging),
        |parcels: Vec<Parcel>| {
            let (mut gone, mut left) = (Vec::new(), Vec::new());
            for mut parcel in parcels {
                if parcel.id % 4 == 0 && parcel.deferrals == 0 {
                    parcel.deferrals += 1;
                    left.push(parcel);
                } else {
                    gone.push(parcel);
                }
            }
            (gone, left)
        },
    )
    .guard(move |net: &Net| {
        net.count(staging.id()) >= 2
            || (net.count(receiving.id()) == 0 && net.count(sorting.id()) == 0)
    });
    Ok(b.build()?)
}

/// The Rust runner's state machine behind the transport trait: each
/// request line goes to [`Owner::handle`], every body it launches runs at
/// once and comes back, and every line it writes waits for the next
/// `receive`.
pub struct OwnerTransport {
    owner: Mutex<Owner>,
    lines: VecDeque<String>,
}

impl OwnerTransport {
    pub fn new() -> Self {
        Self::carrying(vec![NetEntry::new(
            "parcel-distribution",
            parcel_distribution,
        )])
    }

    /// The runner's state machine carrying `nets`.
    pub fn carrying(nets: Vec<NetEntry>) -> Self {
        let status = Arc::new(Mutex::new(None));
        Self {
            owner: Mutex::new(Owner::new(nets, status, Duration::from_secs(30))),
            lines: VecDeque::new(),
        }
    }
}

impl Transport for OwnerTransport {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        let request = Request::parse(line).map_err(|error| TransportError(error.message))?;
        let owner = self.owner.get_mut().expect("the owner is not poisoned");
        let mut pending = vec![Input::Request(request)];
        while let Some(input) = pending.pop() {
            for outgoing in owner.handle(input, SystemTime::now()) {
                match outgoing {
                    Outgoing::Line(line) => self.lines.push_back(line),
                    Outgoing::Launch(firing) => pending.push(Input::Completed(firing.run())),
                    Outgoing::Exit => {}
                }
            }
            if pending.is_empty() && owner.wants_tick() {
                pending.push(Input::Tick);
            }
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        Ok(self.lines.drain(..).collect())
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

/// The tokens the last firing the view was told of took, and where from.
pub fn last_consumed(app: &App) -> Vec<(PlaceId, TokenId)> {
    app.world()
        .resource::<Seen>()
        .0
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::Launched { consumed, .. } => Some(consumed.clone()),
            _ => None,
        })
        .expect("a firing was launched")
}

/// Whether the view reads `edge`, and the canvas draws an edge of its kind.
#[track_caller]
fn assert_edge_read_and_drawn(app: &mut App, edge: petritype::EdgeInfo) {
    use petritype::EdgeInfo;
    use petritype_bevy::{EdgeView, EdgeViewKind};

    let edges = read(app, |view| view.edges());
    assert!(edges.contains(&edge), "no {edge:?} in {edges:?}");
    let EdgeInfo::Input { kind, .. } = edge else {
        panic!("{edge:?} is not an input edge");
    };
    let mut query = app
        .world_mut()
        .query_filtered::<&EdgeView, Without<InPane>>();
    let kinds: Vec<EdgeViewKind> = query.iter(app.world()).map(|edge| edge.kind).collect();
    assert!(kinds.contains(&EdgeViewKind::Input(kind)), "{kinds:?}");
}

// ----- the shop ------------------------------------------------------------------

/// The places of the conformance net `shop` (protocol §11, as reduced to
/// the survey on 2026-10-16; petritype-rs `petritype/examples/shop/net.rs`),
/// in declaration order, which is the order of their ids.
pub const SHOP_PLACES: [&str; 4] = ["Orders", "Promotions", "Priced", "Discounts Applied"];
pub const ORDERS: PlaceId = PlaceId::new(0);
pub const PROMOTIONS: PlaceId = PlaceId::new(1);
pub const PRICED: PlaceId = PlaceId::new(2);
pub const DISCOUNTS_APPLIED: PlaceId = PlaceId::new(3);
/// Takes an order and surveys `Promotions`.
pub const PRICE_ORDER: TransitionId = TransitionId::new(0);

/// The places transcript `07_empty_place_edges.json` pins, as the view
/// reads them: `Priced`, `Discounts Applied` and `Promotions`.
pub fn shop_table(app: &mut App) -> [Vec<String>; 3] {
    [PRICED, DISCOUNTS_APPLIED, PROMOTIONS].map(|place| values(app, place))
}

/// The script of transcript `07_empty_place_edges.json` on the shop
/// (protocol §11), through the view, checking the shop's table after each
/// step. `inject` puts a string at the back of a place and returns once the
/// view lists it; `step` fires one transition through the
/// [`Stepper`](petritype_bevy::Stepper) and returns once the view has the
/// firing; `until` returns once its check holds, or fails, which for a net
/// that answers in the frame is at once.
#[track_caller]
pub fn the_shop_script(
    app: &mut App,
    mut inject: impl FnMut(&mut App, PlaceId, &str),
    mut step: impl FnMut(&mut App),
    until: impl Fn(&mut App, &str, &dyn Fn(&mut App) -> bool),
) {
    use petritype::{EdgeInfo, EdgeKind};

    // The survey, an edge that accepts an empty place, read as the core's
    // kind, with no filter, and drawn with it.
    assert_edge_read_and_drawn(
        app,
        EdgeInfo::Input {
            place: PROMOTIONS,
            transition: PRICE_ORDER,
            kind: EdgeKind::Survey,
            filter: None,
            reaches: Vec::new(),
        },
    );

    let row = |app: &mut App, after: &str, expected: [&[&str]; 3]| {
        let expected: [Vec<String>; 3] =
            expected.map(|column| column.iter().map(|value| value.to_string()).collect());
        until(app, after, &|app| shop_table(app) == expected);
        assert_eq!(shop_table(app), expected, "after {after}");
    };

    // An order, no promotion running: Price Order fires all the same.
    inject(app, ORDERS, "Order 1");
    until(app, "Price Order fireable on an empty Promotions", &|app| {
        read(app, |view| view.fireable()) == [PRICE_ORDER]
    });
    step(app);
    row(app, "Price Order (no promotions)", [&["Order 1"], &[], &[]]);
    assert_eq!(last_consumed(app).len(), 1, "the order alone");

    // Two promotions running and no order: Price Order waits for one.
    inject(app, PROMOTIONS, "10% off");
    inject(app, PROMOTIONS, "Free shipping");
    until(app, "nothing fireable without an order", &|app| {
        read(app, |view| view.fireable()).is_empty()
    });
    let running = tokens_in(app, PROMOTIONS);
    inject(app, ORDERS, "Order 2");
    step(app);
    row(
        app,
        "Price Order (two running)",
        [
            &["Order 1", "Order 2"],
            &["10% off on Order 2", "Free shipping on Order 2"],
            &["10% off", "Free shipping"],
        ],
    );
    assert_eq!(
        tokens_in(app, PROMOTIONS),
        running,
        "the survey leaves Promotions as it was, ids and all"
    );
    assert!(
        last_consumed(app).iter().all(|(place, _)| *place == ORDERS),
        "a survey consumes nothing"
    );
    assert!(tokens_in(app, ORDERS).is_empty(), "every order priced");

    // With the promotions still running, no order: nothing more fires.
    until(app, "the shop quiescent", &|app| {
        read(app, |view| view.fireable()).is_empty()
    });
}

// ----- the traffic light -------------------------------------------------------------

/// The places of the conformance net `traffic-light` (protocol §11, since
/// 2026-10-16, the light one place and two transitions in all since later
/// that day; petritype-rs `petritype/examples/traffic_light/net.rs`), in
/// declaration order, which is the order of their ids.
pub const TRAFFIC_LIGHT_PLACES: [&str; 3] = ["Light", "Waiting", "Passed"];
/// The light: one token, whose value is the colour, `"red"`, `"green"` or
/// `"amber"`.
pub const LIGHT: PlaceId = PlaceId::new(0);
pub const WAITING: PlaceId = PlaceId::new(1);
pub const PASSED: PlaceId = PlaceId::new(2);
/// Guarded on green and someone waiting: drains `Waiting`, reads `Light`
/// (a snapshot), and writes the cars to `Passed`.
pub const GO: TransitionId = TransitionId::new(0);
/// Unguarded: takes the light and writes the next colour back, red to
/// green, green to amber, amber to red.
pub const CHANGE: TransitionId = TransitionId::new(1);

/// Every place of the traffic light, as the view reads it, in declaration
/// order: `Light`, `Waiting` and `Passed`.
pub fn traffic_light_table(app: &mut App) -> [Vec<String>; 3] {
    [LIGHT, WAITING, PASSED].map(|place| values(app, place))
}

/// The script of transcript `08_traffic_light.json` on the traffic light
/// (protocol §11), from its seed, through the view, checking every place
/// and what is fireable after each step and arrival; `inject`, `step` and
/// `until` as for [`the_shop_script`]. `Light` always holds one token, its
/// colour: a new one after every `Change`, the same one, id and all, after
/// `Go`, whose snapshot leaves it in its place.
#[track_caller]
pub fn the_traffic_light_script(
    app: &mut App,
    mut inject: impl FnMut(&mut App, PlaceId, &str),
    mut step: impl FnMut(&mut App),
    until: impl Fn(&mut App, &str, &dyn Fn(&mut App) -> bool),
) {
    use petritype::{EdgeInfo, EdgeKind};

    // The drain, an edge that accepts an empty place, and the plain snapshot
    // beside it, both `Go`'s, read as the core's kinds, with no filter,
    // and drawn with them.
    for (place, transition, kind) in [
        (WAITING, GO, EdgeKind::Drain),
        (LIGHT, GO, EdgeKind::Snapshot),
    ] {
        assert_edge_read_and_drawn(
            app,
            EdgeInfo::Input {
                place,
                transition,
                kind,
                filter: None,
                reaches: Vec::new(),
            },
        );
    }

    let row = |app: &mut App, after: &str, expected: [&[&str]; 3]| {
        let expected: [Vec<String>; 3] =
            expected.map(|column| column.iter().map(|value| value.to_string()).collect());
        until(app, after, &|app| traffic_light_table(app) == expected);
        assert_eq!(traffic_light_table(app), expected, "after {after}");
    };
    let fireable = |app: &mut App, what: &str, expected: &'static [TransitionId]| {
        until(app, what, &|app| {
            read(app, |view| view.fireable()) == expected
        });
    };
    // One step that fires `Change`: the light alone taken, and a new token
    // for the new colour.
    let change =
        |app: &mut App, step: &mut dyn FnMut(&mut App), after: &str, expected: [&[&str]; 3]| {
            let light = tokens_in(app, LIGHT);
            step(app);
            row(app, after, expected);
            assert_eq!(last_consumed(app), [(LIGHT, light[0])], "the light alone");
            assert_ne!(
                tokens_in(app, LIGHT),
                light,
                "a new token for the new colour"
            );
        };

    // The seed: the light at red, nobody waiting, and `Change` alone
    // fireable, `Go` held by its guard.
    row(app, "the seed", [&["red"], &[], &[]]);
    fireable(app, "Change alone fireable at red", &[CHANGE]);
    change(app, &mut step, "Change (to green)", [&["green"], &[], &[]]);
    // Green with nobody waiting: `Go` is held by the other half of its
    // guard, so the drain never fires on an empty queue and the light
    // goes on.
    fireable(
        app,
        "Change alone fireable at green, nobody waiting",
        &[CHANGE],
    );
    change(app, &mut step, "Change (to amber)", [&["amber"], &[], &[]]);
    fireable(app, "Change fireable at amber", &[CHANGE]);

    // Two cars arrive at amber: only Change is fireable, and they wait.
    inject(app, WAITING, "Car 1");
    inject(app, WAITING, "Car 2");
    row(
        app,
        "two cars arriving at amber",
        [&["amber"], &["Car 1", "Car 2"], &[]],
    );
    fireable(
        app,
        "Change alone fireable at amber, two waiting",
        &[CHANGE],
    );
    let cars = tokens_in(app, WAITING);
    change(
        app,
        &mut step,
        "Change (to red)",
        [&["red"], &["Car 1", "Car 2"], &[]],
    );
    assert_eq!(tokens_in(app, WAITING), cars, "the cars still waiting");
    fireable(app, "Change alone fireable at red, two waiting", &[CHANGE]);
    change(
        app,
        &mut step,
        "Change (to green, two waiting)",
        [&["green"], &["Car 1", "Car 2"], &[]],
    );
    assert_eq!(tokens_in(app, WAITING), cars, "the cars still waiting");

    // Green with cars waiting: both fireable, and `Go`, declared first,
    // fires. Everyone who waited goes, oldest first; the light is only
    // read.
    fireable(
        app,
        "Go and Change fireable at green, two waiting",
        &[GO, CHANGE],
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
        last_consumed(app),
        drained,
        "the cars alone, oldest first: the light only read"
    );
    assert_eq!(
        tokens_in(app, LIGHT),
        light,
        "the snapshot leaves the light in Light, id and all"
    );
    fireable(
        app,
        "Change alone fireable at green, nobody waiting",
        &[CHANGE],
    );

    // A car arriving at green goes straight through, reading the light.
    inject(app, WAITING, "Car 3");
    fireable(
        app,
        "Go and Change fireable at green, one waiting",
        &[GO, CHANGE],
    );
    let car = tokens_in(app, WAITING);
    step(app);
    row(
        app,
        "Go (one waiting)",
        [&["green"], &[], &["Car 1", "Car 2", "Car 3"]],
    );
    assert_eq!(last_consumed(app), [(WAITING, car[0])], "the car alone");
    assert_eq!(
        tokens_in(app, LIGHT),
        light,
        "the snapshot leaves the light in Light, id and all"
    );
    fireable(app, "Change alone fireable after the car", &[CHANGE]);
    change(
        app,
        &mut step,
        "Change (to amber, at the end)",
        [&["amber"], &[], &["Car 1", "Car 2", "Car 3"]],
    );

    // The light cycles by itself: the net never quiesces.
    fireable(app, "Change still fireable", &[CHANGE]);
}
