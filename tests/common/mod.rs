//! What the remote tests share: the headless app, the scripted net
//! process and its handshake, the Python-shaped lines, and the Rust
//! runner's state machine in process behind the transport trait.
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
    Departing, Epoch, InPane, MirrorPlugin, MirrorSystems, NetReader, NetView, Pace,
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

/// Every token the mirror knows, over every place.
pub fn marking(app: &mut App) -> HashSet<TokenId> {
    read(app, |view| {
        view.places()
            .iter()
            .flat_map(|place| view.tokens(place.id))
            .collect()
    })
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
        "protocol_version": 1,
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
        "protocol_version": 1,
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

/// The conformance net of protocol §11, as the runner's example builds it.
pub fn parcel_distribution(_: &Params) -> Result<Net, LoadError> {
    let mut b = NetBuilder::new();
    let receiving = b.place::<Parcel>("Receiving");
    let sorting = b.place::<Parcel>("Sorting");
    let staging = b.place::<Parcel>("Staging Area");
    let dispatched = b.place::<Parcel>("Dispatched");
    for place in [receiving, sorting, staging, dispatched] {
        b.serializable(place);
    }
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
