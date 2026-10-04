//! A net in another process, headless: the remote source over a scripted
//! transport and over the Rust runner's own state machine in process.
//!
//! Every app here runs `MinimalPlugins` plus [`MirrorPlugin`] with a
//! [`RemoteNet`] in place of a `NetRes`. Python-shaped lines are written by
//! hand from the protocol's examples and pushed through a
//! [`ScriptedHandle`]; Rust-shaped ones come from
//! `petritype_runner::Owner`, driven exactly as its transcript harness
//! drives it. After every update the token entities must be the mirror's
//! tokens, as `tests/mirror.rs` checks for a net in process.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use petritype::{Event, Net, NetBuilder, PlaceId, TakeAllEdge, TakeEdge, TokenId, TransitionId};
use petritype_bevy::{
    Departing, Epoch, FiringStats, MirrorPlugin, MirrorSystems, NetReader, NetRes, NetView, Pace,
    PetritypeEvent, Phase, RemoteNet, ScriptedHandle, ScriptedTransport, Selection, TokenView,
    TransitionState, TransitionView, Transport, TransportError, ViewIndex,
};
use petritype_runner::protocol::Request;
use petritype_runner::{Input, LoadError, NetEntry, Outgoing, Owner, Params};
use serde_json::{Value, json};

/// How much time one `app.update()` takes, as far as the app is concerned.
const FRAME: Duration = Duration::from_millis(16);

const RECEIVING: PlaceId = PlaceId::new(0);
const SORTING: PlaceId = PlaceId::new(1);
const STAGING: PlaceId = PlaceId::new(2);
const SORT: TransitionId = TransitionId::new(0);
const STAGE: TransitionId = TransitionId::new(1);
const DISPATCH: TransitionId = TransitionId::new(2);

fn token(n: u64) -> TokenId {
    TokenId::new(n)
}

// ----- the app ----------------------------------------------------------------

/// Every [`PetritypeEvent`] the mirror has emitted, oldest first.
#[derive(Resource, Debug, Default)]
struct Seen(Vec<Event>);

fn record(mut events: MessageReader<PetritypeEvent>, mut seen: ResMut<Seen>) {
    seen.0
        .extend(events.read().map(|PetritypeEvent(event)| event.clone()));
}

/// An app with the mirror and a remote net, and nothing else.
fn headless(remote: RemoteNet) -> App {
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
fn scripted(net: Option<&str>) -> (App, ScriptedHandle) {
    let (transport, handle) = ScriptedTransport::new();
    (
        headless(RemoteNet::connect(transport, net, json!({}))),
        handle,
    )
}

fn remote(app: &App) -> &RemoteNet {
    app.world().resource::<RemoteNet>()
}

fn phase(app: &App) -> Phase {
    remote(app).phase().clone()
}

fn epoch(app: &App) -> Option<Epoch> {
    app.world().resource::<ViewIndex>().epoch()
}

/// Asks the source a question through the public reader, as a system
/// would.
fn read<T: Send + 'static>(app: &mut App, ask: fn(NetView) -> T) -> T {
    app.world_mut()
        .run_system_once(move |net: NetReader| ask(net.view()))
        .expect("the reader runs")
}

/// Every token the mirror knows, over every place.
fn marking(app: &mut App) -> HashSet<TokenId> {
    read(app, |view| {
        view.places()
            .iter()
            .flat_map(|place| view.tokens(place.id))
            .collect()
    })
}

fn tokens_of(app: &mut App, place: PlaceId) -> Vec<TokenId> {
    match place.index() {
        0 => read(app, |view| view.tokens(RECEIVING)),
        1 => read(app, |view| view.tokens(SORTING)),
        2 => read(app, |view| view.tokens(STAGING)),
        _ => read(app, |view| view.tokens(PlaceId::new(3))),
    }
}

fn token_entities(app: &mut App) -> HashSet<TokenId> {
    let mut query = app.world_mut().query::<&TokenView>();
    query.iter(app.world()).map(|view| view.id).collect()
}

fn token_view(app: &mut App, id: TokenId) -> Option<TokenView> {
    let mut query = app.world_mut().query::<&TokenView>();
    query.iter(app.world()).find(|view| view.id == id).cloned()
}

fn transition_state(app: &mut App, id: TransitionId) -> TransitionState {
    let mut query = app.world_mut().query::<&TransitionView>();
    query
        .iter(app.world())
        .find(|view| view.id == id)
        .map(|view| view.state)
        .expect("the transition has an entity")
}

/// The invariant: after any update, the `TokenView`s are the mirror's
/// tokens, and [`ViewIndex`] agrees.
#[track_caller]
fn assert_mirror_exact(app: &mut App) {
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
fn update(app: &mut App) {
    app.update();
    assert_mirror_exact(app);
}

/// Every request sent since the last call, as `(id, method, params)`.
fn take_requests(handle: &ScriptedHandle) -> Vec<(String, String, Value)> {
    let requests = handle.sent_requests();
    handle.take_sent();
    requests
}

/// The one request sent since the last call, which must be `method`.
#[track_caller]
fn one_request(handle: &ScriptedHandle, method: &str) -> (String, Value) {
    let requests = take_requests(handle);
    let methods: Vec<&str> = requests.iter().map(|(_, m, _)| m.as_str()).collect();
    assert_eq!(methods, [method], "expected one `{method}` request");
    let (id, _, params) = requests.into_iter().next().expect("one request");
    (id, params)
}

fn respond(handle: &ScriptedHandle, id: &str, result: Value) {
    handle.push(json!({ "id": id, "result": result }).to_string());
}

fn respond_error(handle: &ScriptedHandle, id: &str, code: &str, message: &str) {
    handle.push(json!({ "id": id, "error": { "message": message, "code": code } }).to_string());
}

fn notify(handle: &ScriptedHandle, method: &str, params: Value) {
    handle.push(json!({ "method": method, "params": params }).to_string());
}

/// The handshake, frame by frame, asserting each request: `describe`
/// answered with `describe`, `load` with `load_progress`, `reloaded` and
/// `load`, and `get_state` with `state`. Returns the `load` params sent.
#[track_caller]
fn connect(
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

fn python_describe() -> Value {
    json!({
        "protocol_version": 1,
        "runtime": "python",
        "runtime_version": "0.9.0",
        "nets": [{"name": "parcel-distribution", "description": "Sort, stage and dispatch parcels",
                  "mode": "manual", "params": []}],
    })
}

fn python_load(generation: u64) -> Value {
    json!({"status": "loaded", "generation": generation, "marking_version": 0})
}

/// A Python parcel's label.
fn parcel(id: u64) -> String {
    format!("Parcel(id={id}, deferrals=0)")
}

/// The wire form of a token.
fn wire_token(id: u64) -> Value {
    json!({"id": id.to_string(), "label": parcel(id)})
}

/// The conformance net's state as the Python runner sends it, with the
/// given tokens listed in Receiving out of `count`, at `version`.
fn python_state_with(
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
fn python_state(generation: u64) -> Value {
    python_state_with(generation, 0, 1..=8, 8)
}

/// An app live on the Python-shaped conformance net.
fn live_python() -> (App, ScriptedHandle) {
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

/// A Python `fired` of Sort taking `taken` and making `made`.
fn sort_fired(version: u64, taken: u64, made: u64) -> Value {
    json!({
        "transition": "Sort",
        "consumed": [["Receiving", taken.to_string()]],
        "produced": [["Sorting", made.to_string(), parcel(taken), "#4f8fd9"]],
        "duration_ms": 1.25,
        "marking_version": version,
        "running": false,
    })
}

// ----- the handshake -------------------------------------------------------------

#[test]
fn a_remote_net_connects_and_builds_the_view_from_the_state() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    let load = connect(
        &mut app,
        &handle,
        python_describe(),
        python_load(1),
        python_state(1),
    );
    assert_eq!(load, json!({"net": "parcel-distribution", "params": {}}));
    assert!(remote(&app).is_live());
    assert_eq!(remote(&app).runtime(), Some("python"));
    assert_eq!(remote(&app).runtime_version(), Some("0.9.0"));
    assert_eq!(remote(&app).net_name(), Some("parcel-distribution"));

    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.places.len(), 4);
    assert_eq!(index.transitions.len(), 3);
    assert_eq!(index.edges.len(), 7);
    assert_eq!(index.tokens.len(), 8);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 1
        })
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=8).map(token).collect::<Vec<_>>()
    );
    let label = token_view(&mut app, token(3))
        .expect("token 3 has an entity")
        .label;
    assert_eq!(label, parcel(3));
    let detail = read(&mut app, |view| view.transition(SORT).expect("Sort").detail);
    assert!(detail.contains(&("function_name".into(), "sort".into())));
    let summary = read(&mut app, |view| {
        view.transition(DISPATCH).expect("Dispatch")
    });
    assert_eq!(summary.outputs, [PlaceId::new(3), STAGING]);
    assert_eq!(summary.detachable, None);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Fireable);
    assert_eq!(transition_state(&mut app, STAGE), TransitionState::Idle);
}

#[test]
fn a_remote_net_with_no_name_loads_the_first_net_described() {
    let (mut app, handle) = scripted(None);
    let mut describe = python_describe();
    describe["nets"] = json!([
        {"name": "parcel-intake"},
        {"name": "parcel-distribution"},
    ]);
    let load = connect(&mut app, &handle, describe, python_load(1), python_state(1));
    assert_eq!(load["net"], json!("parcel-intake"));
}

#[test]
fn a_wrong_protocol_version_or_a_failed_load_closes_the_connection() {
    let (mut app, handle) = scripted(None);
    update(&mut app);
    let (id, _) = one_request(&handle, "describe");
    let mut describe = python_describe();
    describe["protocol_version"] = json!(2);
    respond(&handle, &id, describe);
    update(&mut app);
    let Phase::Closed(reason) = phase(&app) else {
        panic!("not closed: {:?}", phase(&app));
    };
    assert!(reason.contains("version 2"), "{reason}");
    assert!(take_requests(&handle).is_empty(), "nothing is loaded");

    let (mut app, handle) = scripted(None);
    update(&mut app);
    let (id, _) = one_request(&handle, "describe");
    respond(&handle, &id, python_describe());
    update(&mut app);
    let (id, _) = one_request(&handle, "load");
    respond_error(&handle, &id, "load_failed", "the factory raised");
    update(&mut app);
    let Phase::Closed(reason) = phase(&app) else {
        panic!("not closed: {:?}", phase(&app));
    };
    assert!(reason.contains("load_failed"), "{reason}");
    assert!(reason.contains("the factory raised"), "{reason}");
    assert!(!remote(&app).is_live());
}

// ----- notifications ---------------------------------------------------------------

#[test]
fn a_python_fired_moves_a_token() {
    let (mut app, handle) = live_python();
    let departing = app.world().resource::<ViewIndex>().tokens[&token(1)];
    notify(&handle, "fired", sort_fired(1, 1, 9));
    update(&mut app);

    assert!(
        app.world().get_entity(departing).is_err(),
        "the consumed token travelled to Sort and was absorbed"
    );
    let mut departing = app.world_mut().query::<&Departing>();
    assert_eq!(departing.iter(app.world()).count(), 0);
    let made = token_view(&mut app, token(9)).expect("the produced token has an entity");
    assert_eq!(made.place, SORTING);
    assert_eq!(made.label, parcel(1));
    let seen = &app.world().resource::<Seen>().0;
    assert_eq!(
        seen.as_slice(),
        [Event::Fired {
            transition: SORT,
            consumed: vec![(RECEIVING, token(1))],
            produced: vec![(SORTING, token(9))],
        }]
    );
    assert_eq!(read(&mut app, |view| view.version()), 1);
    assert_eq!(read(&mut app, |view| view.fired_count()), 1);
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 7);
    assert_eq!(read(&mut app, |view| view.count(SORTING)), 1);
    assert_eq!(app.world().resource::<FiringStats>().fired(SORT), 1);
    assert!(take_requests(&handle).is_empty(), "no gap, no request");
}

#[test]
fn a_rust_shaped_firing_runs_between_launched_and_distributed() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "launched",
        json!({"transition": "Sort", "consumed": [["Receiving", "1"]],
               "marking_version": 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Running);
    assert_eq!(read(&mut app, |view| view.in_flight_count()), 1);
    assert!(token_view(&mut app, token(1)).is_none());

    notify(
        &handle,
        "distributed",
        json!({"transition": "Sort", "produced": [["Sorting", "9", "Parcel { id: 1 }"]],
               "duration_ms": 0.5, "marking_version": 2, "running": false}),
    );
    update(&mut app);
    assert_ne!(transition_state(&mut app, SORT), TransitionState::Running);
    assert_eq!(read(&mut app, |view| view.in_flight_count()), 0);
    let made = token_view(&mut app, token(9)).expect("the produced token has an entity");
    assert_eq!(
        (made.place, made.label.as_str()),
        (SORTING, "Parcel { id: 1 }")
    );
    assert_eq!(read(&mut app, |view| view.fired_count()), 1);
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn a_restored_failure_puts_the_tokens_back_at_the_front() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "launched",
        json!({"transition": "Sort", "consumed": [["Receiving", "1"]],
               "marking_version": 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(tokens_of(&mut app, RECEIVING)[0], token(2));

    notify(
        &handle,
        "failed",
        json!({"transition": "Sort", "error": "boom", "restored": true,
               "consumed": [["Receiving", "1"]], "marking_version": 2, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=8).map(token).collect::<Vec<_>>()
    );
    assert_eq!(
        token_view(&mut app, token(1))
            .expect("token 1 is back")
            .label,
        parcel(1),
        "with its label"
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 8);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Failed);
    assert_eq!(
        app.world().resource::<FiringStats>().last_failure(SORT),
        Some("boom")
    );

    // A Python failure is one piece: the tokens never left.
    notify(
        &handle,
        "failed",
        json!({"transition": "Sort", "error": "boom again", "restored": true,
               "consumed": [["Receiving", "1"]], "marking_version": 3, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=8).map(token).collect::<Vec<_>>()
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 8);
    assert_eq!(read(&mut app, |view| view.version()), 3);
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn added_removed_mutated_toggled_and_fireable_reach_the_view() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "added",
        json!({"place": "Sorting", "id": "9", "label": "Parcel(id=9, deferrals=0)",
               "color": "#00ff00", "marking_version": 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        token_view(&mut app, token(9)).expect("added").place,
        SORTING
    );

    notify(
        &handle,
        "removed",
        json!({"place": "Receiving", "id": "8", "marking_version": 2, "running": false}),
    );
    update(&mut app);
    assert!(token_view(&mut app, token(8)).is_none());
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 7);

    notify(
        &handle,
        "mutated",
        json!({"place": "Receiving", "id": "1", "label": "Parcel(id=1, deferrals=1)",
               "marking_version": 3, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        token_view(&mut app, token(1)).expect("mutated").label,
        "Parcel(id=1, deferrals=1)"
    );

    notify(
        &handle,
        "toggled",
        json!({"transition": "Stage", "enabled": false, "marking_version": 4, "running": false}),
    );
    update(&mut app);
    assert_eq!(transition_state(&mut app, STAGE), TransitionState::Disabled);

    notify(
        &handle,
        "fireable",
        json!({"transitions": ["Dispatch Truck"], "marking_version": 4, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        transition_state(&mut app, DISPATCH),
        TransitionState::Fireable
    );
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Idle);
    assert_eq!(transition_state(&mut app, STAGE), TransitionState::Disabled);
    assert_eq!(read(&mut app, |view| view.fireable()), [DISPATCH]);

    let seen = &app.world().resource::<Seen>().0;
    assert_eq!(
        seen.as_slice(),
        [
            Event::Added {
                place: SORTING,
                token: token(9)
            },
            Event::Removed {
                place: RECEIVING,
                token: token(8)
            },
            Event::Mutated {
                place: RECEIVING,
                token: token(1)
            },
            Event::Toggled {
                transition: STAGE,
                enabled: false
            },
        ]
    );
    assert!(take_requests(&handle).is_empty());
}

// ----- gaps --------------------------------------------------------------------------

#[test]
fn a_version_gap_fetches_the_state_and_rebuilds_the_view() {
    let (mut app, handle) = live_python();
    notify(&handle, "fired", sort_fired(2, 1, 9));
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    assert_eq!(read(&mut app, |view| view.version()), 0, "nothing applied");
    assert!(token_view(&mut app, token(9)).is_none());

    // Already reflected in the answer on its way.
    notify(&handle, "fired", sort_fired(3, 2, 10));
    update(&mut app);
    assert_eq!(
        read(&mut app, |view| view.version()),
        0,
        "ignored while syncing"
    );
    assert!(take_requests(&handle).is_empty());

    let mut state = python_state_with(1, 3, 3..=8, 6);
    state["marking"]["places"]["Sorting"] = json!({"count": 2, "tokens": [
        {"id": "9", "label": parcel(1)}, {"id": "10", "label": parcel(2)}]});
    state["progress"]["step_count"] = json!(2);
    respond(&handle, &id, state);
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 2
        })
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (3..=8).map(token).collect::<Vec<_>>()
    );
    assert_eq!(tokens_of(&mut app, SORTING), [token(9), token(10)]);
    assert_eq!(
        token_entities(&mut app),
        [3, 4, 5, 6, 7, 8, 9, 10].into_iter().map(token).collect()
    );
    assert_eq!(read(&mut app, |view| view.version()), 3);
    assert_eq!(read(&mut app, |view| view.fired_count()), 2);

    // And it follows on from there.
    notify(&handle, "fired", sort_fired(4, 3, 11));
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.version()), 4);
    assert!(token_view(&mut app, token(11)).is_some());
}

#[test]
fn a_reload_rebuilds_the_view_and_forgets_the_old_net() {
    let (mut app, handle) = live_python();
    notify(&handle, "fired", sort_fired(1, 1, 9));
    update(&mut app);
    assert_eq!(app.world().resource::<FiringStats>().fired(SORT), 1);
    *app.world_mut().resource_mut::<Selection>() = Selection::Place(SORTING);
    update(&mut app);

    notify(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset", "marking_version": 1, "running": false}),
    );
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    assert_eq!(phase(&app), Phase::Syncing);
    respond(&handle, &id, python_state_with(2, 1, 1..=8, 8));
    update(&mut app);

    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 2,
            sync: 1
        })
    );
    assert_eq!(remote(&app).generation(), 2);
    assert_eq!(*app.world().resource::<Selection>(), Selection::None);
    let stats = app.world().resource::<FiringStats>();
    assert_eq!(stats.fired(SORT), 0);
    assert_eq!(stats.epoch(), epoch(&app));
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=8).map(token).collect::<Vec<_>>()
    );
    assert!(tokens_of(&mut app, SORTING).is_empty());
}

#[test]
fn a_capped_place_is_paged_when_an_unknown_token_is_named() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    connect(
        &mut app,
        &handle,
        python_describe(),
        python_load(1),
        python_state_with(1, 0, 1..=200, 300),
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 300);
    assert_eq!(tokens_of(&mut app, RECEIVING).len(), 200);
    let before = epoch(&app);

    notify(&handle, "fired", sort_fired(1, 250, 301));
    update(&mut app);
    let (id, params) = one_request(&handle, "get_place_tokens");
    assert_eq!(
        params,
        json!({"place": "Receiving", "offset": 0, "limit": 200})
    );
    assert_eq!(
        read(&mut app, |view| view.version()),
        1,
        "the version moved"
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 299);
    assert!(token_view(&mut app, token(301)).is_some());

    // Another unknown in the same place asks nothing more.
    notify(&handle, "fired", sort_fired(2, 260, 302));
    update(&mut app);
    assert!(take_requests(&handle).is_empty());

    let page: Vec<Value> = (3..=202).map(wire_token).collect();
    respond(
        &handle,
        &id,
        json!({"place": "Receiving", "marking_version": 2, "count": 298, "offset": 0,
               "limit": 200, "tokens": page, "has_more": true}),
    );
    app.world_mut().resource_mut::<Seen>().0.clear();
    update(&mut app);
    assert_eq!(epoch(&app), before, "no rebuild");
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (3..=202).map(token).collect::<Vec<_>>()
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 298);
    let receiving: HashSet<TokenId> = {
        let mut query = app.world_mut().query::<&TokenView>();
        query
            .iter(app.world())
            .filter(|view| view.place == RECEIVING)
            .map(|view| view.id)
            .collect()
    };
    assert_eq!(receiving, (3..=202).map(token).collect());
    let seen = &app.world().resource::<Seen>().0;
    let removed: HashSet<TokenId> = seen
        .iter()
        .filter_map(|event| match event {
            Event::Removed { token, .. } => Some(*token),
            _ => None,
        })
        .collect();
    let added: HashSet<TokenId> = seen
        .iter()
        .filter_map(|event| match event {
            Event::Added { token, .. } => Some(*token),
            _ => None,
        })
        .collect();
    assert_eq!(removed, [1, 2].into_iter().map(token).collect());
    assert_eq!(added, [201, 202].into_iter().map(token).collect());
}

#[test]
fn lines_the_viewer_cannot_read_are_skipped_until_the_process_goes() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "teleported",
        json!({"marking_version": 1, "running": false}),
    );
    handle.push("this is not JSON");
    handle.push("[1, 2, 3]");
    let mut fired = sort_fired(1, 1, 9);
    fired["something_new"] = json!({"from": "version 1.1"});
    notify(&handle, "fired", fired);
    handle.push_stderr("sorting parcel 1");
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(read(&mut app, |view| view.version()), 1);
    assert!(token_view(&mut app, token(9)).is_some());
    assert_eq!(remote(&app).log().collect::<Vec<_>>(), ["sorting parcel 1"]);

    handle.close();
    update(&mut app);
    assert!(matches!(phase(&app), Phase::Closed(_)), "{:?}", phase(&app));
    // The view stays as it was last seen.
    assert!(token_view(&mut app, token(9)).is_some());
}

// ----- the source check ------------------------------------------------------------

fn tiny_net() -> Net {
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let out = b.place::<u32>("Out");
    b.transition("Move", (TakeEdge(a),), (out,), |n: u32| (n,));
    b.build().expect("the net builds")
}

#[test]
#[should_panic(expected = "has two nets to show")]
fn both_sources_at_once_is_refused_at_startup() {
    let (transport, _handle) = ScriptedTransport::new();
    let mut app = headless(RemoteNet::connect(transport, None, json!({})));
    app.insert_resource(NetRes(tiny_net()));
    app.update();
}

#[test]
#[should_panic(expected = "has no net to show")]
fn no_source_is_refused_at_startup() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins).add_plugins(MirrorPlugin);
    app.update();
}

// ----- the Rust runner, in process -----------------------------------------------------

/// The conformance net's parcel, with the Python model's field names.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Parcel {
    id: u32,
    #[serde(default)]
    deferrals: u32,
}

/// The conformance net of protocol §11, as the runner's example builds it.
fn parcel_distribution(_: &Params) -> Result<Net, LoadError> {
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
struct OwnerTransport {
    owner: Mutex<Owner>,
    lines: VecDeque<String>,
}

impl OwnerTransport {
    fn new() -> Self {
        let status = Arc::new(Mutex::new(None));
        let nets = vec![NetEntry::new("parcel-distribution", parcel_distribution)];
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
fn live_rust() -> App {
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

#[test]
fn the_rust_runner_in_process_connects_and_builds_the_view() {
    let mut app = live_rust();
    assert_eq!(remote(&app).runtime(), Some("rust"));
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 1
        })
    );
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(
        (
            index.places.len(),
            index.transitions.len(),
            index.edges.len()
        ),
        (4, 3, 7)
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (0..8).map(token).collect::<Vec<_>>()
    );
    let detail = read(&mut app, |view| view.transition(SORT).expect("Sort").detail);
    assert!(detail.contains(&("detachable".into(), "true".into())));
}

#[test]
fn the_rust_runner_in_process_steps_resets_and_takes_an_injection() {
    let mut app = live_rust();

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("step", json!({}))
        .expect("sent");
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.fired_count()), 1);
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 7);
    assert_eq!(read(&mut app, |view| view.count(SORTING)), 1);
    assert!(token_view(&mut app, token(0)).is_none());
    let made = tokens_of(&mut app, SORTING);
    assert_eq!(made.len(), 1);
    let seen = &app.world().resource::<Seen>().0;
    assert!(matches!(
        seen.as_slice(),
        [Event::Launched { .. }, Event::Distributed { .. }]
    ));
    assert_eq!(read(&mut app, |view| view.version()), 2);

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("reset", json!({}))
        .expect("sent");
    update(&mut app);
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 2,
            sync: 1
        })
    );
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 8);
    assert_eq!(read(&mut app, |view| view.fired_count()), 0);

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("inject", json!({"place": "Receiving", "token": {"id": 9}}))
        .expect("sent");
    update(&mut app);
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 9);
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 9);
    let newest = *tokens_of(&mut app, RECEIVING).last().expect("a token");
    let label = token_view(&mut app, newest)
        .expect("the injected token")
        .label;
    assert!(label.contains("id: 9"), "{label}");
}
