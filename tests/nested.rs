//! Tokens that hold nets, headless: the badge, and descending into an inner
//! net and back up (DESIGN §3.5).
//!
//! The remote tests play a Rust-shaped runner on a small transit net
//! through a [`ScriptedHandle`], with the shapes of protocol §12 as
//! `petritype-runner` sends them (transcript `05_nested_nets.json`): a bus
//! in `Depot` holding a cabin. One drives the Rust runner's own state
//! machine in process over `transit`, the core's example included by path,
//! as the runner's example binary includes it. The last uses a net in
//! process with a nested place. After every update the token entities must
//! be the mirror's tokens.

mod common;

use common::*;
use petritype_bevy::{InnerNet, NetRes, Transport};

const DEPOT: PlaceId = PlaceId::new(0);
const PLATFORM: PlaceId = PlaceId::new(1);
const IN_TRANSIT: PlaceId = PlaceId::new(2);
const BOARD: TransitionId = TransitionId::new(0);
const DEPART: TransitionId = TransitionId::new(1);

const DOOR: PlaceId = PlaceId::new(0);
const SEATS: PlaceId = PlaceId::new(1);
const SIT: TransitionId = TransitionId::new(0);

/// The cabin's nested id, opaque on the wire.
const CABIN: &str = "c-17";
/// The bus's token id in `Depot`.
const BUS: u64 = 1;
/// The outer net's version in [`city`].
const OUTER: u64 = 10;
/// The cabin's version in [`cabin`].
const INNER: u64 = 4;

fn rust_describe() -> Value {
    json!({"protocol_version": 1, "runtime": "rust", "runtime_version": "0.1.0",
           "nets": [{"name": "transit", "description": "Vehicles board, carry and alight passengers",
                     "mode": "manual", "params": []}]})
}

fn path(place: &str, bus: u64) -> String {
    format!("transit/{place}/#{bus}/cabin")
}

fn bus_nets(place: &str, bus: u64, aboard: usize) -> Value {
    json!([{"name": "cabin", "nested_id": CABIN, "path": path(place, bus),
            "template": "Cabin", "count": aboard}])
}

fn bus_label() -> String {
    "Vehicle { name: \"Bus 1\", kind: Bus, destination: None, .. }".to_string()
}

/// The city: `Depot` (nested) holding the bus with `aboard` passengers in
/// its cabin, `Platform@Depot` with `waiting` passengers (tokens 2, 3, ...),
/// and `In Transit` (nested), empty; `Board Depot` and `Depart Depot`.
fn city(aboard: usize, waiting: usize) -> Value {
    let platform: Vec<Value> = (0..waiting)
        .map(|k| json!({"id": (k as u64 + 2).to_string(), "label": format!("\"P{k}\"")}))
        .collect();
    json!({
        "protocol_version": 1, "runtime": "rust", "net": "transit", "generation": 1,
        "marking_version": OUTER, "running": false,
        "topology": {
            "places": [
                {"name": "Depot", "type_name": "transit::Vehicle", "serializable": true, "nested": true},
                {"name": "Platform@Depot", "type_name": "alloc::string::String", "serializable": true},
                {"name": "In Transit", "type_name": "transit::Vehicle", "serializable": true, "nested": true},
            ],
            "transitions": [{"name": "Board Depot"}, {"name": "Depart Depot"}],
            "edges": [
                {"place": "Platform@Depot", "transition": "Board Depot", "direction": "in", "kind": "take"},
                {"place": "Depot", "transition": "Board Depot", "direction": "in", "kind": "mutate"},
                {"place": "Depot", "transition": "Depart Depot", "direction": "in", "kind": "take"},
                {"place": "In Transit", "transition": "Depart Depot", "direction": "out"},
            ],
        },
        "transitions": {
            "Board Depot": {"enabled": true, "fireable": waiting > 0, "in_flight": false},
            "Depart Depot": {"enabled": false, "fireable": false, "in_flight": false},
        },
        "marking": {"places": {
            "Depot": {"count": 1, "tokens": [
                {"id": BUS.to_string(), "label": bus_label(), "nets": bus_nets("Depot", BUS, aboard)}]},
            "Platform@Depot": {"count": waiting, "tokens": platform},
            "In Transit": {"count": 0, "tokens": []},
        }},
        "progress": {"step_count": 3, "last_fired": "Board Depot", "fired_counts": {"Board Depot": 3}},
    })
}

/// The cabin as `get_state {nested_id}` answers it: `Door` with tokens
/// 1 to `door`, `Seats` empty, and `Sit` between them. Its token ids are
/// its own, and overlap the outer net's on purpose.
fn cabin(door: u64) -> Value {
    let tokens: Vec<Value> = (1..=door)
        .map(|id| json!({"id": id.to_string(), "label": format!("\"P{id}\"")}))
        .collect();
    json!({
        "protocol_version": 1, "runtime": "rust", "net": "cabin", "generation": 1,
        "marking_version": INNER, "running": false,
        "path": path("Depot", BUS), "nested_id": CABIN, "template": "Cabin",
        "topology": {
            "places": [
                {"name": "Door", "type_name": "alloc::string::String", "serializable": true},
                {"name": "Seats", "type_name": "alloc::string::String", "serializable": true},
                {"name": "Standing", "type_name": "alloc::string::String", "serializable": true},
                {"name": "Announcements", "type_name": "alloc::string::String", "serializable": true},
            ],
            "transitions": [{"name": "Sit"}, {"name": "Stand"}],
            "edges": [
                {"place": "Door", "transition": "Sit", "direction": "in", "kind": "take"},
                {"place": "Seats", "transition": "Sit", "direction": "out"},
                {"place": "Door", "transition": "Stand", "direction": "in", "kind": "take"},
                {"place": "Standing", "transition": "Stand", "direction": "out"},
            ],
        },
        "transitions": {
            "Sit": {"enabled": true, "fireable": door > 0, "in_flight": false},
            "Stand": {"enabled": true, "fireable": false, "in_flight": false},
        },
        "marking": {"places": {"Door": {"count": door, "tokens": tokens}}},
        "progress": {"step_count": 0, "last_fired": null, "fired_counts": {}},
    })
}

/// An app live on the city, its bus holding `aboard`.
fn live_city(aboard: usize, waiting: usize) -> (App, ScriptedHandle) {
    let (mut app, handle) = scripted(Some("transit"));
    connect(
        &mut app,
        &handle,
        rust_describe(),
        python_load(1),
        city(aboard, waiting),
    );
    (app, handle)
}

fn remote_mut(app: &mut App) -> Mut<'_, RemoteNet> {
    app.world_mut().resource_mut::<RemoteNet>()
}

/// A `nested` line around `method` with `params`, for `nested_id` at
/// `path`, the outer net still at `outer`.
fn nested(handle: &ScriptedHandle, nested_id: &str, path: &str, method: &str, params: Value) {
    notify(
        handle,
        "nested",
        json!({"path": path, "nested_id": nested_id,
               "event": {"method": method, "params": params},
               "marking_version": OUTER, "running": false}),
    );
}

fn inner_count(app: &mut App, place: PlaceId, token: TokenId) -> Option<usize> {
    let ask = move |view: NetView| view.inner_count(place, token);
    app.world_mut()
        .run_system_once(move |net: NetReader| ask(net.view()))
        .expect("the reader runs")
}

fn inner_nets(app: &mut App, place: PlaceId, token: TokenId) -> Option<Vec<InnerNet>> {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().inner_nets(place, token))
        .expect("the reader runs")
}

fn badge(app: &mut App, token: TokenId) -> Option<usize> {
    token_view(app, token)
        .expect("the token has an entity")
        .inner_count
}

fn place_names(app: &mut App) -> Vec<String> {
    read(app, |view| {
        view.places()
            .into_iter()
            .map(|place| place.name)
            .collect::<Vec<_>>()
    })
}

/// Descends into the bus's cabin and answers with [`cabin`]: the view is
/// the cabin's from here.
fn descend(app: &mut App, handle: &ScriptedHandle, door: u64) {
    take_requests(handle);
    assert!(remote_mut(app).descend(DEPOT, token(BUS)));
    let (id, params) = one_request(handle, "get_state");
    assert_eq!(params, json!({"nested_id": CABIN}));
    respond(handle, &id, cabin(door));
    update(app);
    assert_eq!(phase(app), Phase::Live);
    assert_eq!(remote(app).net_name(), Some("cabin"));
}

// ----- the badge -----------------------------------------------------------------

#[test]
fn a_token_that_holds_nets_is_badged_with_their_count() {
    let (mut app, _handle) = live_city(3, 0);
    assert_eq!(inner_count(&mut app, DEPOT, token(BUS)), Some(3));
    assert_eq!(badge(&mut app, token(BUS)), Some(3));
    let nets = inner_nets(&mut app, DEPOT, token(BUS)).expect("the bus holds a net");
    assert_eq!(nets.len(), 1);
    assert_eq!(
        (
            nets[0].name.as_str(),
            nets[0].nested_id.as_str(),
            nets[0].path.as_deref(),
            nets[0].template.as_deref(),
            nets[0].count
        ),
        (
            "cabin",
            CABIN,
            Some("transit/Depot/#1/cabin"),
            Some("Cabin"),
            3
        )
    );
    // Asked of the wrong place, the bus holds nothing.
    assert_eq!(inner_count(&mut app, PLATFORM, token(BUS)), None);
    let places = read(&mut app, |view| view.places());
    assert!(places[DEPOT.index() as usize].nested);
    assert!(!places[PLATFORM.index() as usize].nested);
    assert!(!places[DEPOT.index() as usize].passive);
}

#[test]
fn a_nested_event_moves_the_count_and_not_the_version() {
    let (mut app, handle) = live_city(2, 3);
    let epoch_before = epoch(&app);
    let inner = |version: u64| json!({"marking_version": version, "running": false});
    let p = path("Depot", BUS);

    // `Board Depot` as the runner writes it: the passenger taken, the
    // cabin's `added`, the bus mutated, the firing landed.
    notify(
        &handle,
        "launched",
        json!({"transition": "Board Depot", "consumed": [["Platform@Depot", "2"]],
               "marking_version": OUTER + 1, "running": false}),
    );
    let mut added = inner(1);
    added["place"] = json!("Door");
    added["id"] = json!("1");
    added["label"] = json!("\"P0\"");
    nested(&handle, CABIN, &p, "added", added);
    notify(
        &handle,
        "mutated",
        json!({"place": "Depot", "id": "1", "label": bus_label(),
               "marking_version": OUTER + 2, "running": false}),
    );
    notify(
        &handle,
        "distributed",
        json!({"transition": "Board Depot", "produced": [], "duration_ms": 0.1,
               "marking_version": OUTER + 3, "running": false}),
    );
    update(&mut app);
    assert_eq!(badge(&mut app, token(BUS)), Some(3));
    assert_eq!(read(&mut app, |view| view.version()), OUTER + 3);

    // Inside alone: the outer version stays, and nothing is a gap.
    let mut fired = inner(2);
    fired["transition"] = json!("Sit");
    fired["consumed"] = json!([["Door", "1"]]);
    fired["produced"] = json!([["Seats", "2", "\"P0\""]]);
    nested(&handle, CABIN, &p, "fired", fired);
    let mut taken = inner(3);
    taken["transition"] = json!("Stand");
    taken["consumed"] = json!([["Door", "3"], ["Door", "4"]]);
    nested(&handle, CABIN, &p, "launched", taken);
    update(&mut app);
    assert_eq!(badge(&mut app, token(BUS)), Some(1), "two taken out");
    let mut landed = inner(4);
    landed["transition"] = json!("Stand");
    landed["produced"] = json!([["Standing", "5", "\"P1\""], ["Standing", "6", "\"P2\""]]);
    nested(&handle, CABIN, &p, "distributed", landed);
    let mut gone = inner(5);
    gone["place"] = json!("Seats");
    gone["id"] = json!("2");
    nested(&handle, CABIN, &p, "removed", gone);
    // Nothing that moves no token moves the count, and a net no token holds
    // is nobody's.
    let mut toggled = inner(6);
    toggled["transition"] = json!("Sit");
    toggled["enabled"] = json!(false);
    nested(&handle, CABIN, &p, "toggled", toggled);
    nested(
        &handle,
        CABIN,
        &p,
        "fireable",
        json!({"transitions": [], "marking_version": 6, "running": false}),
    );
    let mut elsewhere = inner(1);
    elsewhere["place"] = json!("Door");
    elsewhere["id"] = json!("1");
    nested(
        &handle,
        "c-99",
        "transit/Depot/#5/cabin",
        "added",
        elsewhere,
    );
    update(&mut app);
    assert_eq!(badge(&mut app, token(BUS)), Some(2));
    assert_eq!(inner_count(&mut app, DEPOT, token(BUS)), Some(2));
    assert_eq!(read(&mut app, |view| view.version()), OUTER + 3);
    assert_eq!(epoch(&app), epoch_before, "no resync");
    assert!(take_requests(&handle).is_empty(), "no gap, no read");
}

#[test]
fn a_token_put_into_a_nested_place_is_read_for_its_nets() {
    let (mut app, handle) = live_city(3, 0);
    // `Depart Depot`: the bus taken, its cabin told it is moving while the
    // body holds it, and the bus put into `In Transit` under a new id. The
    // `produced` entry carries no nets.
    notify(
        &handle,
        "launched",
        json!({"transition": "Depart Depot", "consumed": [["Depot", "1"]],
               "marking_version": OUTER + 1, "running": false}),
    );
    nested(
        &handle,
        CABIN,
        &path("In Transit", 9),
        "param_changed",
        json!({"param": "stopped", "marking_version": INNER + 1, "running": false}),
    );
    notify(
        &handle,
        "distributed",
        json!({"transition": "Depart Depot", "produced": [["In Transit", "9", bus_label()]],
               "duration_ms": 0.2, "marking_version": OUTER + 2, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        badge(&mut app, token(9)),
        None,
        "no nets until they are read"
    );
    let (id, params) = one_request(&handle, "get_token");
    assert_eq!(params, json!({"id": "9"}));

    // An event inside while the read is out: the answer is later, and
    // counts it.
    nested(
        &handle,
        CABIN,
        &path("In Transit", 9),
        "added",
        json!({"place": "Announcements", "id": "8", "label": "\"Next: Central\"",
               "marking_version": INNER + 2, "running": false}),
    );
    respond(
        &handle,
        &id,
        json!({"id": "9", "place": "In Transit", "type_name": "transit::Vehicle", "kind": "json",
               "value": {"name": "Bus 1"}, "nets": bus_nets("In Transit", 9, 4)}),
    );
    update(&mut app);
    assert_eq!(badge(&mut app, token(9)), Some(4));
    // From here its events count, under the bus's new id.
    nested(
        &handle,
        CABIN,
        &path("In Transit", 9),
        "removed",
        json!({"place": "Announcements", "id": "8", "marking_version": INNER + 3,
               "running": false}),
    );
    update(&mut app);
    assert_eq!(badge(&mut app, token(9)), Some(3));
    assert_eq!(
        remote(&app).token_value(token(9)),
        None,
        "its value changed inside, so it is fetched again when asked"
    );
    assert!(take_requests(&handle).is_empty());
}

// ----- descending ----------------------------------------------------------------

#[test]
fn descend_reads_the_inner_net_by_its_nested_id_and_rebuilds_the_view() {
    let (mut app, handle) = live_city(3, 0);
    let outer_epoch = epoch(&app);
    take_requests(&handle);
    assert!(remote_mut(&mut app).descend(DEPOT, token(BUS)));
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": CABIN}));
    assert_eq!(phase(&app), Phase::Syncing);
    assert_eq!(
        remote(&app)
            .address()
            .map(|a| (a.nested_id.as_str(), a.name.as_str())),
        Some((CABIN, "cabin"))
    );
    // Until the state arrives the outer net is still drawn, and the outer
    // net's events no longer apply.
    notify(
        &handle,
        "fired",
        json!({"transition": "Board Depot", "consumed": [],
        "produced": [], "marking_version": OUTER + 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(epoch(&app), outer_epoch);

    respond(&handle, &id, cabin(3));
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        place_names(&mut app),
        ["Door", "Seats", "Standing", "Announcements"]
    );
    assert_eq!(remote(&app).net_name(), Some("cabin"));
    assert_eq!(remote(&app).outer_net_name(), Some("transit"));
    assert_eq!(remote(&app).template(), Some("Cabin"));
    assert_eq!(
        remote(&app).breadcrumb().as_deref(),
        Some("transit > Depot/#1/cabin")
    );
    assert_eq!(read(&mut app, |view| view.version()), INNER);
    assert_ne!(epoch(&app), outer_epoch, "another net, another epoch");
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 2
        })
    );
    assert_eq!(tokens_of(&mut app, DOOR), [token(1), token(2), token(3)]);
    assert_eq!(app.world().resource::<ViewIndex>().transitions.len(), 2);

    // A token of the cabin is read with the cabin's nested id, and token
    // 1 here is not the bus.
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .fetch_token(token(1));
    let (_, params) = one_request(&handle, "get_token");
    assert_eq!(params, json!({"id": "1", "nested_id": CABIN}));
}

#[test]
fn while_descended_its_events_apply_and_the_outer_net_and_other_nets_do_not() {
    let (mut app, handle) = live_city(3, 1);
    descend(&mut app, &handle, 3);
    // The outer net's own: ignored, and not a gap either.
    notify(
        &handle,
        "launched",
        json!({"transition": "Board Depot", "consumed": [["Platform@Depot", "2"]],
               "marking_version": OUTER + 1, "running": false}),
    );
    notify(
        &handle,
        "fireable",
        json!({"transitions": ["Board Depot"], "marking_version": OUTER + 1, "running": false}),
    );
    // Another cabin's: ignored.
    nested(
        &handle,
        "c-99",
        "transit/Depot/#5/cabin",
        "fired",
        json!({"transition": "Sit", "consumed": [["Door", "1"]], "produced": [["Seats", "9", "x"]],
               "marking_version": INNER + 1, "running": false}),
    );
    // This cabin's: applied, at the cabin's own next version, the bus having
    // moved meanwhile (the path follows it).
    nested(
        &handle,
        CABIN,
        "transit/In Transit/#9/cabin",
        "fired",
        json!({"transition": "Sit", "consumed": [["Door", "1"]],
               "produced": [["Seats", "4", "\"P1\""]],
               "marking_version": INNER + 1, "running": false}),
    );
    nested(
        &handle,
        CABIN,
        "transit/In Transit/#9/cabin",
        "fireable",
        json!({"transitions": ["Sit"], "marking_version": INNER + 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(tokens_of(&mut app, DOOR), [token(2), token(3)]);
    assert_eq!(tokens_of(&mut app, SEATS), [token(4)]);
    assert_eq!(read(&mut app, |view| view.version()), INNER + 1);
    assert_eq!(read(&mut app, |view| view.fired_count()), 1);
    let seen = &app.world().resource::<Seen>().0;
    assert_eq!(
        seen.last(),
        Some(&Event::Fired {
            transition: SIT,
            consumed: vec![(DOOR, token(1))],
            produced: vec![(SEATS, token(4))],
        })
    );
    assert_eq!(transition_state(&mut app, SIT), TransitionState::Fireable);
    assert_eq!(
        remote(&app).address().map(|a| a.path.as_str()),
        Some("transit/In Transit/#9/cabin")
    );
    assert_eq!(
        remote(&app).breadcrumb().as_deref(),
        Some("transit > In Transit/#9/cabin")
    );
    assert!(take_requests(&handle).is_empty(), "no gap");
}

#[test]
fn a_gap_in_the_inner_version_reads_the_inner_net_again() {
    let (mut app, handle) = live_city(3, 0);
    descend(&mut app, &handle, 3);
    nested(
        &handle,
        CABIN,
        &path("Depot", BUS),
        "fired",
        json!({"transition": "Sit", "consumed": [["Door", "1"]],
               "produced": [["Seats", "4", "\"P1\""]],
               "marking_version": INNER + 2, "running": false}),
    );
    update(&mut app);
    assert_eq!(phase(&app), Phase::Syncing);
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": CABIN}));
    let mut fresh = cabin(2);
    fresh["marking_version"] = json!(INNER + 2);
    respond(&handle, &id, fresh);
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(read(&mut app, |view| view.version()), INNER + 2);
    assert_eq!(remote(&app).net_name(), Some("cabin"));
}

#[test]
fn a_place_of_the_inner_net_is_paged_with_its_nested_id() {
    let (mut app, handle) = live_city(3, 0);
    let mut capped = cabin(1);
    capped["marking"]["places"]["Door"]["count"] = json!(5);
    take_requests(&handle);
    assert!(remote_mut(&mut app).descend(DEPOT, token(BUS)));
    let (id, _) = one_request(&handle, "get_state");
    respond(&handle, &id, capped);
    update(&mut app);
    nested(
        &handle,
        CABIN,
        &path("Depot", BUS),
        "launched",
        json!({"transition": "Sit", "consumed": [["Door", "4"]],
               "marking_version": INNER + 1, "running": false}),
    );
    update(&mut app);
    let (_, params) = one_request(&handle, "get_place_tokens");
    assert_eq!(
        params,
        json!({"place": "Door", "offset": 0, "limit": 200, "nested_id": CABIN})
    );
}

#[test]
fn ascend_rebuilds_the_outer_view() {
    let (mut app, handle) = live_city(3, 0);
    descend(&mut app, &handle, 3);
    let inner_epoch = epoch(&app);
    assert!(remote_mut(&mut app).ascend());
    assert!(remote(&app).address().is_none());
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({}));
    respond(&handle, &id, city(3, 0));
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(remote(&app).net_name(), Some("transit"));
    assert_eq!(
        place_names(&mut app),
        ["Depot", "Platform@Depot", "In Transit"]
    );
    assert_ne!(epoch(&app), inner_epoch);
    assert_eq!(badge(&mut app, token(BUS)), Some(3));
    assert_eq!(remote(&app).breadcrumb(), None);
    assert_eq!(remote(&app).notice(), None);
    assert!(!remote_mut(&mut app).ascend(), "already up");
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn an_inner_net_that_is_gone_sends_the_view_back_up() {
    // Answered `unknown_net` on the way down: the bus was consumed.
    let (mut app, handle) = live_city(3, 0);
    take_requests(&handle);
    assert!(remote_mut(&mut app).descend(DEPOT, token(BUS)));
    let (id, _) = one_request(&handle, "get_state");
    respond_error(&handle, &id, "unknown_net", "no net with nested id c-17");
    update(&mut app);
    assert!(remote(&app).address().is_none());
    assert_eq!(remote(&app).notice(), Some("inner net gone"));
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({}));
    respond(&handle, &id, city(3, 0));
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(remote(&app).net_name(), Some("transit"));

    // A read of one of its tokens answered so, once it is shown.
    descend(&mut app, &handle, 3);
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .fetch_token(token(2));
    let (id, _) = one_request(&handle, "get_token");
    respond_error(&handle, &id, "unknown_net", "no net with nested id c-17");
    update(&mut app);
    assert!(remote(&app).address().is_none());
    assert_eq!(remote(&app).notice(), Some("inner net gone"));
    let (_, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({}));

    // An outer reload (a reset): every inner net is gone.
    let (mut app, handle) = live_city(3, 0);
    descend(&mut app, &handle, 3);
    notify(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset", "marking_version": OUTER, "running": false}),
    );
    update(&mut app);
    assert!(remote(&app).address().is_none());
    assert_eq!(remote(&app).notice(), Some("inner net gone: reset"));
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({}));
    let mut fresh = city(0, 3);
    fresh["generation"] = json!(2);
    respond(&handle, &id, fresh);
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("transit"));
    assert_eq!(remote(&app).generation(), 2);
}

#[test]
fn step_and_reset_while_descended_still_go_to_the_outer_net() {
    let (mut app, handle) = live_city(3, 0);
    descend(&mut app, &handle, 3);
    app.world_mut()
        .resource_mut::<petritype_bevy::Stepper>()
        .request_step();
    update(&mut app);
    let (id, params) = one_request(&handle, "step");
    assert_eq!(
        params,
        json!({}),
        "a step names no net: it steps the whole one"
    );
    // The runner fires inside the cabin, one piece, and says where.
    nested(
        &handle,
        CABIN,
        &path("Depot", BUS),
        "fired",
        json!({"transition": "Sit", "consumed": [["Door", "1"]],
               "produced": [["Seats", "4", "\"P1\""]],
               "marking_version": INNER + 1, "running": false}),
    );
    respond(
        &handle,
        &id,
        json!({"fired": true, "transition": "Sit", "path": path("Depot", BUS),
               "nested_id": CABIN, "marking_version": OUTER, "running": false}),
    );
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(tokens_of(&mut app, SEATS), [token(4)]);
    assert_eq!(
        app.world().resource::<petritype_bevy::Stepper>().phase(),
        petritype_bevy::StepPhase::Ready
    );
    app.world_mut().write_message(petritype_bevy::ResetNet);
    update(&mut app);
    let (_, params) = one_request(&handle, "reset");
    assert_eq!(params, json!({}));
}

/// A scripted transport that, like `HttpTransport`, cannot name an inner
/// net.
struct NoInnerNets(ScriptedTransport);

impl Transport for NoInnerNets {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        self.0.send(line)
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        self.0.receive()
    }

    fn addresses_inner_nets(&self) -> bool {
        false
    }
}

#[test]
fn descend_over_a_transport_that_cannot_name_an_inner_net_is_refused() {
    let (transport, handle) = ScriptedTransport::new();
    let mut app = headless(RemoteNet::connect(
        NoInnerNets(transport),
        Some("transit"),
        json!({}),
    ));
    connect(
        &mut app,
        &handle,
        rust_describe(),
        python_load(1),
        city(3, 0),
    );
    assert_eq!(badge(&mut app, token(BUS)), Some(3), "the badge is shown");
    take_requests(&handle);
    assert!(!remote_mut(&mut app).descend(DEPOT, token(BUS)));
    assert_eq!(remote(&app).notice(), Some("descend needs a direct runner"));
    assert!(remote(&app).address().is_none());
    assert_eq!(phase(&app), Phase::Live);
    assert!(take_requests(&handle).is_empty(), "nothing is asked");
}

#[test]
fn a_token_without_nets_or_a_second_level_is_not_descended_into() {
    let (mut app, handle) = live_city(3, 1);
    take_requests(&handle);
    assert!(!remote_mut(&mut app).descend(PLATFORM, token(2)));
    assert_eq!(remote(&app).notice(), Some("this token holds no nets"));
    assert!(!remote_mut(&mut app).descend(IN_TRANSIT, token(BUS)));
    assert!(take_requests(&handle).is_empty());

    descend(&mut app, &handle, 3);
    assert!(!remote_mut(&mut app).descend(DOOR, token(1)));
    assert_eq!(
        remote(&app).notice(),
        Some("descend goes one level down for now")
    );
    assert!(take_requests(&handle).is_empty());
    assert_eq!(remote(&app).net_name(), Some("cabin"));
    let _ = (BOARD, DEPART);
}

// ----- the Rust runner, in process --------------------------------------------------

/// The protocol's conformance net `transit`, the core's own example, as the
/// runner's example binary includes it. It belongs to petritype-rs, so
/// `cargo fmt` here leaves it alone.
#[path = "../../petritype-rs/petritype/examples/transit/net.rs"]
#[allow(dead_code, unreachable_pub)]
#[rustfmt::skip]
mod transit_net;

fn transit(_: &Params) -> Result<Net, LoadError> {
    transit_net::build_city()
        .map(|city| city.net)
        .map_err(|error| LoadError::Other(error.to_string()))
}

/// A place of the net shown, by name.
fn place_named(app: &mut App, name: &'static str) -> PlaceId {
    app.world_mut()
        .run_system_once(move |net: NetReader| {
            net.view()
                .places()
                .into_iter()
                .find(|place| place.name == name)
                .map(|place| place.id)
        })
        .expect("the reader runs")
        .unwrap_or_else(|| panic!("no place {name}"))
}

fn count_in(app: &mut App, place: PlaceId) -> usize {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().count(place))
        .expect("the reader runs")
}

fn listed(app: &mut App, place: PlaceId) -> Vec<TokenId> {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().tokens(place))
        .expect("the reader runs")
}

/// One step, run until the stepper is ready again.
fn step(app: &mut App) {
    app.world_mut()
        .resource_mut::<petritype_bevy::Stepper>()
        .request_step();
    for _ in 0..8 {
        update(app);
    }
    assert_eq!(
        app.world().resource::<petritype_bevy::Stepper>().phase(),
        petritype_bevy::StepPhase::Ready
    );
}

/// The Rust runner's own lines for transcript 05's opening, read by the
/// viewer: the holds disabled, three boardings counted on the bus's badge,
/// a descent into its cabin, `Sit` fired inside, and back up.
#[test]
fn the_rust_runners_lines_badge_and_descend_into_the_bus() {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(vec![NetEntry::new("transit", transit)]),
        Some("transit"),
        json!({}),
    ));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    for transition in [
        "Alight Depot",
        "Alight Central",
        "Alight Harbour",
        "Alight Airport",
        "Depart Depot",
        "Depart Central",
        "Depart Harbour",
        "Depart Airport",
        "Arrive",
    ] {
        remote_mut(&mut app)
            .request("disable", json!({ "transition": transition }))
            .expect("sent");
    }
    update(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    assert_eq!(badge(&mut app, bus), Some(0));
    for aboard in 1..=3 {
        step(&mut app);
        assert_eq!(badge(&mut app, bus), Some(aboard), "boarding {aboard}");
    }
    let harbour = place_named(&mut app, "Harbour");
    let ferry = listed(&mut app, harbour)[0];
    assert_eq!(badge(&mut app, ferry), Some(0), "the ferry's deck is empty");

    assert!(remote_mut(&mut app).descend(depot, bus));
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("cabin"));
    assert_eq!(remote(&app).template(), Some("Cabin"));
    let (door, seats) = (
        place_named(&mut app, "Door"),
        place_named(&mut app, "Seats"),
    );
    assert_eq!(
        (count_in(&mut app, door), count_in(&mut app, seats)),
        (3, 0)
    );
    step(&mut app);
    assert_eq!(
        (count_in(&mut app, door), count_in(&mut app, seats)),
        (2, 1)
    );
    assert_eq!(
        app.world()
            .resource::<Seen>()
            .0
            .last()
            .map(|event| matches!(event, Event::Fired { .. })),
        Some(true),
        "the inner firing was played"
    );

    assert!(remote_mut(&mut app).ascend());
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("transit"));
    step(&mut app);
    assert_eq!(badge(&mut app, bus), Some(3), "a sit moves nobody out");
}

// ----- a net in process ----------------------------------------------------------

/// A yard of bare nets: each token of `Yard` is a net with a `Cargo` place.
fn yard() -> (Net, petritype::PlaceRef<Net>, petritype::PlaceRef<u32>) {
    let mut inner = NetBuilder::new();
    let cargo = inner.place::<u32>("Cargo");
    inner.seed(cargo, [1, 2, 3]);
    let inner = inner.build().expect("the inner net builds");
    let mut b = NetBuilder::new();
    let yard = b.place_nested::<Net>("Yard");
    let gate = b.place::<u32>("Gate");
    b.seed(yard, [inner]);
    b.seed(gate, [7]);
    (b.build().expect("the net builds"), yard, cargo)
}

#[test]
fn a_net_in_process_badges_its_nested_tokens_and_follows_them() {
    let (net, yard, cargo) = yard();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(net));
    app.update();
    let ship = {
        let net = &app.world().resource::<NetRes>().0;
        net.tokens(yard.id()).next().expect("a token").0
    };
    let gate = PlaceId::new(1);
    let parked = {
        let net = &app.world().resource::<NetRes>().0;
        net.tokens(gate).next().expect("a token").0
    };
    assert_eq!(badge(&mut app, ship), Some(3));
    assert_eq!(badge(&mut app, parked), None);
    let nets = inner_nets(&mut app, yard.id(), ship).expect("the token is a net");
    assert_eq!((nets[0].name.as_str(), nets[0].count), ("", 3));
    assert_eq!(nets[0].path, None, "a net in process has no paths");
    let places = read(&mut app, |view| view.places());
    assert!(places[0].nested && !places[1].nested);

    // A change inside is lifted into the outer log as `Event::Nested`, and
    // the badge follows it.
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .nested_scope(yard.id(), ship, |nets| nets[0].1.put(cargo, 4))
        .expect("a nested place");
    app.update();
    assert_eq!(badge(&mut app, ship), Some(4));
    assert_eq!(inner_count(&mut app, yard.id(), ship), Some(4));
}
