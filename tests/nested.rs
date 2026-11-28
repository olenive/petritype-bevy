//! Tokens that hold nets, headless: the count of the tokens inside them,
//! which a drawn badge shows on demand, descending into an inner
//! net and back up, and the inner views beside the canvas, the side panel,
//! the windows' registry, the peek and the outer firings seen from inside
//! (DESIGN §3.5).
//!
//! The remote tests play a Rust-shaped runner on a small transit net
//! through a [`ScriptedHandle`], with the shapes of protocol §12 as
//! `petritype-runner` sends them (transcript `05_nested_nets.json`): a bus
//! in `Depot` holding a cabin. One drives the Rust runner's own state
//! machine in process over `transit`, the core's example included by path,
//! as the runner's example binary includes it. Some use a net in process
//! with nested places: its counts, and its own inner views (the panel, a
//! window, a descent two levels down, the net moving inside under Repeat
//! Step). The last play a cabin with a rack holding luggage, two levels
//! down, and a bus holding a cabin and a hold. After every update the token
//! entities must be the mirror's tokens.

mod common;

use common::*;
use petritype::Stepping;
use petritype_bevy::{
    CanvasClick, InnerNet, InnerStatus, InnerViewId, InnerWindow, InnerWindows, NetRes,
    OpenInnerWindow, OuterFlash, OuterNotes, Pane, PaneClick, PathStep, PlaceLine, PlaceView,
    SidePanel, ToBevy, TokenFilter, Transport, Tween,
};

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
    json!({"protocol_version": 2, "runtime": "rust", "runtime_version": "0.1.0",
           "nets": [{"name": "transit", "description": "Vehicles board, carry and alight passengers",
                     "mode": "manual", "params": []}]})
}

/// The path of the cabin of the bus `bus` in `place`: one step, a token's
/// net (protocol §12.1).
fn path(place: &str, bus: u64) -> Value {
    json!([{"place": place, "token": bus.to_string(), "net": "cabin"}])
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
        "protocol_version": 2, "runtime": "rust", "net": "transit", "generation": 1,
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
        "protocol_version": 2, "runtime": "rust", "net": "cabin", "generation": 1,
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
fn nested(handle: &ScriptedHandle, nested_id: &str, path: &Value, method: &str, params: Value) {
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

/// The count `token`'s entity carries, of the tokens its nets hold: what
/// its badge shows while it is hovered or selected. `None` for a token that
/// holds no nets, which has no ring.
fn count_inside(app: &mut App, token: TokenId) -> Option<usize> {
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

// ----- the count inside ----------------------------------------------------------

#[test]
fn a_token_that_holds_nets_carries_the_count_of_the_tokens_inside() {
    let (mut app, _handle) = live_city(3, 0);
    assert_eq!(inner_count(&mut app, DEPOT, token(BUS)), Some(3));
    assert_eq!(count_inside(&mut app, token(BUS)), Some(3));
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
            Some(&[PathStep::token("Depot", "1", "cabin")][..]),
            Some("Cabin"),
            3
        )
    );
    // Asked of the wrong place, the bus holds nothing.
    assert_eq!(inner_count(&mut app, PLATFORM, token(BUS)), None);
    let places = read(&mut app, |view| view.places());
    assert!(places[DEPOT.index() as usize].nested);
    assert!(!places[PLATFORM.index() as usize].nested);
    assert_eq!(
        places[DEPOT.index() as usize].stepping,
        None,
        "this city's runner gives no rule"
    );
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
    assert_eq!(count_inside(&mut app, token(BUS)), Some(3));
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
    assert_eq!(count_inside(&mut app, token(BUS)), Some(1), "two taken out");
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
    nested(&handle, "c-99", &path("Depot", 5), "added", elsewhere);
    update(&mut app);
    assert_eq!(count_inside(&mut app, token(BUS)), Some(2));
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
        count_inside(&mut app, token(9)),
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
    assert_eq!(count_inside(&mut app, token(9)), Some(4));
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
    assert_eq!(count_inside(&mut app, token(9)), Some(3));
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

/// The places outlined with `line` ([`PlaceLine`]): the canvas's for
/// `pane` `None`, or those of that pane's drawing.
fn drawn_with(app: &mut App, pane: Option<Entity>, line: PlaceLine) -> HashSet<PlaceId> {
    let mut query = app
        .world_mut()
        .query::<(&PlaceView, &PlaceLine, Option<&InPane>)>();
    query
        .iter(app.world())
        .filter(|(_, drawn, in_pane)| **drawn == line && in_pane.map(|in_pane| in_pane.0) == pane)
        .map(|(view, ..)| view.id)
        .collect()
}

/// The places drawn dotted, a port's outline: the canvas's for `pane`
/// `None`, or those of that pane's drawing.
fn dotted(app: &mut App, pane: Option<Entity>) -> HashSet<PlaceId> {
    drawn_with(app, pane, PlaceLine::Dotted)
}

/// The city with `Platform@Depot` marked a port, as a runner shows the
/// loaded net's own ports since 2026-11-23 (protocol §5.1).
fn city_with_a_port(aboard: usize) -> Value {
    let mut city = city(aboard, 0);
    city["topology"]["places"][PLATFORM.index() as usize]["port"] = json!(true);
    city
}

/// The cabin with `Door` and `Seats` marked ports, as a runner shows the
/// ports of a net a token carries since 2026-11-23 (protocol §5.1).
fn cabin_with_ports(door: u64) -> Value {
    let mut cabin = cabin(door);
    for place in [DOOR, SEATS] {
        cabin["topology"]["places"][place.index() as usize]["port"] = json!(true);
    }
    cabin
}

/// Every net shows its own ports on the wire (protocol §5.1), and the
/// viewer draws them dotted over a connection as it does in process: the
/// city's platform on the canvas, the cabin's door and seats once the
/// canvas descends into the bus, the platform again back up, and the
/// cabin's two in the side panel opened on the bus. Neither net declares
/// itself open, so every other place is solid.
#[test]
fn the_ports_of_the_loaded_net_and_of_a_tokens_net_are_dotted_over_a_connection() {
    let (mut app, handle) = scripted(Some("transit"));
    connect(
        &mut app,
        &handle,
        rust_describe(),
        python_load(1),
        city_with_a_port(3),
    );
    assert_eq!(dotted(&mut app, None), HashSet::from([PLATFORM]));
    assert_eq!(
        drawn_with(&mut app, None, PlaceLine::Solid),
        HashSet::from([DEPOT, IN_TRANSIT])
    );
    assert!(drawn_with(&mut app, None, PlaceLine::Dashed).is_empty());

    take_requests(&handle);
    assert!(remote_mut(&mut app).descend(DEPOT, token(BUS)));
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": CABIN}));
    respond(&handle, &id, cabin_with_ports(3));
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("cabin"));
    assert_eq!(dotted(&mut app, None), HashSet::from([DOOR, SEATS]));

    assert!(remote_mut(&mut app).ascend());
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("transit"));
    assert_eq!(dotted(&mut app, None), HashSet::from([PLATFORM]));

    // The side panel on the bus, in an app of its own, so that its view is
    // the panel's alone.
    let (mut app, handle) = scripted(Some("transit"));
    connect(
        &mut app,
        &handle,
        rust_describe(),
        python_load(1),
        city_with_a_port(3),
    );
    app.world_mut().resource_mut::<SidePanel>().open = true;
    select(&mut app, bus_selected());
    update(&mut app);
    let (id, params) = one_view_read(&handle);
    assert_eq!(params, json!({"nested_id": CABIN}));
    respond(&handle, &id, cabin_with_ports(3));
    update(&mut app);
    update(&mut app);
    let pane = panel(&app).pane().expect("the panel's pane");
    assert_eq!(dotted(&mut app, Some(pane)), HashSet::from([DOOR, SEATS]));
    assert_eq!(
        dotted(&mut app, None),
        HashSet::from([PLATFORM]),
        "the canvas keeps the city's"
    );
}

/// `net` declared open, as its topology says it with `open: true`
/// (protocol §5.1).
fn declared_open(mut net: Value) -> Value {
    net["topology"]["open"] = json!(true);
    net
}

/// A remote net declared open has its places but its ports drawn dashed,
/// and a port dotted, the port's pattern winning: the city on the canvas,
/// and the cabin, declared open too, once the canvas descends into the bus
/// and in the side panel opened on it. Each net's own topology says it,
/// so the open city around a closed cabin draws the cabin's places solid.
#[test]
fn a_remote_net_declared_open_is_dashed_on_the_canvas_and_in_the_side_panel() {
    let (mut app, handle) = scripted(Some("transit"));
    connect(
        &mut app,
        &handle,
        rust_describe(),
        python_load(1),
        declared_open(city_with_a_port(3)),
    );
    assert_eq!(
        drawn_with(&mut app, None, PlaceLine::Dashed),
        HashSet::from([DEPOT, IN_TRANSIT])
    );
    assert_eq!(dotted(&mut app, None), HashSet::from([PLATFORM]));

    // Into the bus, whose cabin marks its door a port and declares
    // nothing: closed, whatever the city around it declares.
    take_requests(&handle);
    assert!(remote_mut(&mut app).descend(DEPOT, token(BUS)));
    let (id, _) = one_request(&handle, "get_state");
    let mut cabin = cabin(3);
    cabin["topology"]["places"][DOOR.index() as usize]["port"] = json!(true);
    respond(&handle, &id, cabin.clone());
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("cabin"));
    assert!(drawn_with(&mut app, None, PlaceLine::Dashed).is_empty());
    assert_eq!(dotted(&mut app, None), HashSet::from([DOOR]));

    // The cabin declared open, in the side panel of an app of its own.
    let (mut app, handle) = scripted(Some("transit"));
    connect(
        &mut app,
        &handle,
        rust_describe(),
        python_load(1),
        city_with_a_port(3),
    );
    app.world_mut().resource_mut::<SidePanel>().open = true;
    select(&mut app, bus_selected());
    update(&mut app);
    let (id, _) = one_view_read(&handle);
    respond(&handle, &id, declared_open(cabin));
    update(&mut app);
    update(&mut app);
    let pane = panel(&app).pane().expect("the panel's pane");
    let others = HashSet::from([SEATS, PlaceId::new(2), PlaceId::new(3)]);
    assert_eq!(drawn_with(&mut app, Some(pane), PlaceLine::Dashed), others);
    assert_eq!(dotted(&mut app, Some(pane)), HashSet::from([DOOR]));
    assert!(
        drawn_with(&mut app, None, PlaceLine::Dashed).is_empty(),
        "the closed city on the canvas stays solid"
    );
}

#[test]
fn while_descended_its_events_apply_to_the_view_and_the_outer_nets_to_the_outer_mirror() {
    let (mut app, handle) = live_city(3, 1);
    descend(&mut app, &handle, 3);
    // The outer net's own: applied to the outer mirror, kept live beside
    // the view, and not a gap either.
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
        &path("Depot", 5),
        "fired",
        json!({"transition": "Sit", "consumed": [["Door", "1"]], "produced": [["Seats", "9", "x"]],
               "marking_version": INNER + 1, "running": false}),
    );
    // This cabin's: applied, at the cabin's own next version, the bus having
    // moved meanwhile (the path follows it).
    nested(
        &handle,
        CABIN,
        &path("In Transit", 9),
        "fired",
        json!({"transition": "Sit", "consumed": [["Door", "1"]],
               "produced": [["Seats", "4", "\"P1\""]],
               "marking_version": INNER + 1, "running": false}),
    );
    nested(
        &handle,
        CABIN,
        &path("In Transit", 9),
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
        remote(&app).address().map(|a| &a.path[..]),
        Some(&[PathStep::token("In Transit", "9", "cabin")][..])
    );
    assert_eq!(
        remote(&app).breadcrumb().as_deref(),
        Some("transit > In Transit/#9/cabin")
    );
    assert!(take_requests(&handle).is_empty(), "no gap");

    // Back up, the outer net is where its own notifications left it.
    assert!(remote_mut(&mut app).ascend());
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.version()), OUTER + 1);
    assert!(
        tokens_of(&mut app, PLATFORM).is_empty(),
        "the passenger taken"
    );
    assert!(take_requests(&handle).is_empty());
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
fn ascend_rebuilds_the_outer_view_from_the_mirror_kept_live() {
    let (mut app, handle) = live_city(3, 0);
    descend(&mut app, &handle, 3);
    let inner_epoch = epoch(&app);
    assert!(remote_mut(&mut app).ascend());
    assert!(remote(&app).address().is_none());
    assert!(
        take_requests(&handle).is_empty(),
        "the outer mirror stayed live: nothing to fetch"
    );
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(remote(&app).net_name(), Some("transit"));
    assert_eq!(
        place_names(&mut app),
        ["Depot", "Platform@Depot", "In Transit"]
    );
    assert_ne!(epoch(&app), inner_epoch);
    assert_eq!(count_inside(&mut app, token(BUS)), Some(3));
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
    assert!(take_requests(&handle).is_empty(), "the outer net is live");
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
    assert!(take_requests(&handle).is_empty());
    assert_eq!(
        place_names(&mut app),
        ["Depot", "Platform@Depot", "In Transit"]
    );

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

/// The cabin with keys: `Door` holding an adult (1) and a child (2), each
/// keyed by its `fare`. Through a filter of `fares`, as a process projects
/// a read, `Door` lists only the matching ones and says how many match.
fn keyed_cabin(fares: Option<&[&str]>) -> Value {
    let mut state = cabin(2);
    for place in state["topology"]["places"].as_array_mut().expect("places") {
        place["key_names"] = json!(["fare"]);
    }
    let tokens = [
        json!({"id": "1", "label": "\"P1\"", "keys": {"fare": "adult"}}),
        json!({"id": "2", "label": "\"P2\"", "keys": {"fare": "child"}}),
    ];
    state["marking"]["places"]["Door"] = match fares {
        None => json!({"count": 2, "tokens": tokens}),
        Some(fares) => {
            let kept: Vec<&Value> = tokens
                .iter()
                .filter(|token| fares.iter().any(|fare| token["keys"]["fare"] == *fare))
                .collect();
            json!({"count": 2, "matching": kept.len(), "tokens": kept})
        }
    };
    state
}

#[test]
fn a_projected_inner_net_is_cleared_by_its_nested_id_when_the_canvas_leaves_it() {
    let (mut app, handle) = live_city(2, 0);
    take_requests(&handle);
    assert!(remote_mut(&mut app).descend(DEPOT, token(BUS)));
    let (id, _) = one_request(&handle, "get_state");
    respond(&handle, &id, keyed_cabin(None));
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("cabin"));

    // The cabin projected through its children, by its nested id.
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.toggle("fare", "child".into());
        filter.projected = true;
    }
    update(&mut app);
    let requests = take_requests(&handle);
    let sent: Vec<(&str, &Value)> = requests
        .iter()
        .map(|(_, method, params)| (method.as_str(), params))
        .collect();
    assert_eq!(
        sent,
        [
            (
                "set_filter",
                &json!({"filter": {"clauses": [{"key": "fare", "values": ["child"]}]},
                        "nested_id": CABIN})
            ),
            ("get_state", &json!({"nested_id": CABIN})),
        ]
    );
    respond(&handle, &requests[1].0, keyed_cabin(Some(&["child"])));
    update(&mut app);
    assert!(remote(&app).is_projected());
    assert_eq!(read(&mut app, |view| view.tokens(DOOR)), [token(2)]);

    // Up, and the switch off: the cabin's view closes, and the process is
    // told to drop the cabin's filter by its nested id. Nothing follows
    // the cabin, so nothing is read back.
    assert!(remote_mut(&mut app).ascend());
    app.world_mut().resource_mut::<TokenFilter>().projected = false;
    update(&mut app);
    let requests = take_requests(&handle);
    let sent: Vec<(&str, &Value)> = requests
        .iter()
        .map(|(_, method, params)| (method.as_str(), params))
        .collect();
    assert_eq!(sent, [("set_filter", &json!({"nested_id": CABIN}))]);
    respond(&handle, &requests[0].0, json!({"marking_version": INNER}));
    update(&mut app);
    assert!(!remote(&app).is_projected());

    // A later view of the cabin, unprojected, reads it whole.
    let view = remote_mut(&mut app)
        .open_inner(DEPOT, token(BUS))
        .expect("a view of the cabin");
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": CABIN}));
    respond(&handle, &id, keyed_cabin(None));
    update(&mut app);
    let net = remote(&app).inner_net_view(view).expect("the cabin is in");
    assert_eq!(net.tokens(DOOR), [token(1), token(2)]);
    assert_eq!(net.projected_matching(DOOR), None);
    assert!(take_requests(&handle).is_empty());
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
    assert_eq!(
        count_inside(&mut app, token(BUS)),
        Some(3),
        "the count is known"
    );
    take_requests(&handle);
    assert!(!remote_mut(&mut app).descend(DEPOT, token(BUS)));
    assert_eq!(
        remote(&app).notice(),
        Some("descend needs a connection that can name an inner net")
    );
    assert!(remote(&app).address().is_none());
    assert_eq!(phase(&app), Phase::Live);
    assert!(take_requests(&handle).is_empty(), "nothing is asked");
}

#[test]
fn a_token_without_nets_is_not_descended_into_at_any_level() {
    let (mut app, handle) = live_city(3, 1);
    take_requests(&handle);
    assert!(!remote_mut(&mut app).descend(PLATFORM, token(2)));
    assert_eq!(remote(&app).notice(), Some("this token holds no nets"));
    assert!(!remote_mut(&mut app).descend(IN_TRANSIT, token(BUS)));
    assert!(take_requests(&handle).is_empty());

    descend(&mut app, &handle, 3);
    // A passenger in the cabin holds no nets: one level down, the same rule.
    assert!(!remote_mut(&mut app).descend(DOOR, token(1)));
    assert_eq!(remote(&app).notice(), Some("this token holds no nets"));
    assert!(take_requests(&handle).is_empty());
    assert_eq!(remote(&app).net_name(), Some("cabin"));
    let _ = (BOARD, DEPART);
}

// ----- inner views: several over one connection ------------------------------------

/// The ferry's deck's nested id, opaque on the wire.
const DECK: &str = "d-5";
/// The ferry's token id in `Harbour`.
const FERRY: u64 = 20;
/// `Harbour`, after the city's three places.
const HARBOUR: PlaceId = PlaceId::new(3);
/// The deck's version in [`deck`].
const DECK_VERSION: u64 = 7;

/// The deck's path: the ferry's net, in `Harbour`.
fn deck_path() -> Value {
    json!([{"place": "Harbour", "token": FERRY.to_string(), "net": "deck"}])
}

/// The city of [`city`] with a ferry too: `Harbour` (nested) holding the
/// ferry, token 20, whose deck holds `aboard`.
fn city_and_ferry(aboard: usize) -> Value {
    let mut state = city(aboard, 1);
    state["topology"]["places"]
        .as_array_mut()
        .expect("places")
        .push(
            json!({"name": "Harbour", "type_name": "transit::Vehicle", "serializable": true,
               "nested": true}),
        );
    state["marking"]["places"]["Harbour"] = json!({"count": 1, "tokens": [
        {"id": FERRY.to_string(), "label": "Vehicle { name: \"Ferry 1\", kind: Ferry, .. }",
         "nets": [{"name": "deck", "nested_id": DECK, "path": deck_path(),
                   "template": "Deck", "count": aboard}]}]});
    state
}

/// The deck as `get_state {nested_id}` answers it: `Door` with tokens 1 to
/// `door`, `Lower Deck` empty, `Doors Open` with the bow's door.
fn deck(door: u64) -> Value {
    let tokens: Vec<Value> = (1..=door)
        .map(|id| json!({"id": id.to_string(), "label": format!("\"F{id}\"")}))
        .collect();
    json!({
        "protocol_version": 2, "runtime": "rust", "net": "deck", "generation": 1,
        "marking_version": DECK_VERSION, "running": false,
        "path": deck_path(), "nested_id": DECK, "template": "Deck",
        "topology": {
            "places": [{"name": "Door"}, {"name": "Lower Deck"}, {"name": "Doors Open"}],
            "transitions": [{"name": "Go Below"}],
            "edges": [
                {"place": "Door", "transition": "Go Below", "direction": "in", "kind": "take"},
                {"place": "Lower Deck", "transition": "Go Below", "direction": "out"},
            ],
        },
        "transitions": {"Go Below": {"enabled": true, "fireable": door > 0, "in_flight": false}},
        "marking": {"places": {
            "Door": {"count": door, "tokens": tokens},
            "Doors Open": {"count": 1, "tokens": [{"id": "9", "label": "\"Bow\""}]},
        }},
        "progress": {"step_count": 2, "last_fired": "Go Below", "fired_counts": {"Go Below": 2}},
    })
}

/// An app live on [`city_and_ferry`].
fn live_city_and_ferry(aboard: usize) -> (App, ScriptedHandle) {
    let (mut app, handle) = scripted(Some("transit"));
    connect(
        &mut app,
        &handle,
        rust_describe(),
        python_load(1),
        city_and_ferry(aboard),
    );
    (app, handle)
}

/// Opens an inner view on `token` in `place` and answers its `get_state`
/// with `state`.
fn open_view(
    app: &mut App,
    handle: &ScriptedHandle,
    place: PlaceId,
    holder: u64,
    state: Value,
) -> InnerViewId {
    take_requests(handle);
    let view = remote_mut(app)
        .open_inner(place, token(holder))
        .expect("the view opens");
    let (id, params) = one_request(handle, "get_state");
    assert_eq!(params["nested_id"], json!(nested_of(place)));
    respond(handle, &id, state);
    update(app);
    assert_eq!(remote(app).inner_status(view), Some(InnerStatus::Live));
    view
}

/// The reads that open an inner view among the requests sent since the
/// last call: `get_state` naming a nested id with no token limit, which a
/// peek and a probe have. The selection's `get_token` and the peek go by.
fn view_reads(handle: &ScriptedHandle) -> Vec<(String, Value)> {
    take_requests(handle)
        .into_iter()
        .filter(|(_, method, params)| {
            method == "get_state"
                && params.get("nested_id").is_some()
                && params.get("token_limit").is_none()
        })
        .map(|(id, _, params)| (id, params))
        .collect()
}

/// The one read that opens an inner view among the requests sent since
/// the last call.
#[track_caller]
fn one_view_read(handle: &ScriptedHandle) -> (String, Value) {
    let mut reads = view_reads(handle);
    assert_eq!(reads.len(), 1, "one inner view opened: {reads:?}");
    reads.remove(0)
}

fn nested_of(place: PlaceId) -> &'static str {
    if place == HARBOUR { DECK } else { CABIN }
}

/// The version of an inner view's net.
fn inner_version(app: &App, view: InnerViewId) -> Option<u64> {
    remote(app).inner_net_view(view).map(|net| net.version())
}

/// The tokens an inner view's mirror knows, over every place.
fn view_tokens(app: &App, view: InnerViewId) -> HashSet<TokenId> {
    let Some(net) = remote(app).inner_net_view(view) else {
        return HashSet::new();
    };
    net.places()
        .iter()
        .flat_map(|place| net.tokens(place.id))
        .collect()
}

/// The token entities of one pane.
fn pane_tokens(app: &mut App, pane: Entity) -> HashSet<TokenId> {
    let mut query = app.world_mut().query::<(&TokenView, &InPane)>();
    query
        .iter(app.world())
        .filter(|(_, in_pane)| in_pane.0 == pane)
        .map(|(view, _)| view.id)
        .collect()
}

/// The place entity of a pane standing for `place`.
fn pane_place(app: &App, pane: Entity, place: PlaceId) -> Option<Entity> {
    app.world()
        .get::<Pane>(pane)?
        .index()
        .places
        .get(&place)
        .copied()
}

fn panel(app: &App) -> &SidePanel {
    app.world().resource::<SidePanel>()
}

fn select(app: &mut App, selection: Selection) {
    *app.world_mut().resource_mut::<Selection>() = selection;
}

fn bus_selected() -> Selection {
    Selection::Token {
        place: DEPOT,
        token: token(BUS),
    }
}

/// `Board Depot` as the runner writes it: the passenger taken, the cabin's
/// `added` at `Door` (its next version, `inner`), the bus mutated, the
/// firing landed; the outer net at `outer` and on.
fn board(handle: &ScriptedHandle, outer: u64, inner: u64, passenger: u64) {
    notify(
        handle,
        "launched",
        json!({"transition": "Board Depot", "consumed": [["Platform@Depot", passenger.to_string()]],
               "marking_version": outer + 1, "running": false}),
    );
    nested(
        handle,
        CABIN,
        &path("Depot", BUS),
        "added",
        json!({"place": "Door", "id": "50", "label": "\"Dan\"", "marking_version": inner,
               "running": false}),
    );
    notify(
        handle,
        "mutated",
        json!({"place": "Depot", "id": BUS.to_string(), "label": bus_label(),
               "marking_version": outer + 2, "running": false}),
    );
    notify(
        handle,
        "distributed",
        json!({"transition": "Board Depot", "produced": [], "duration_ms": 0.1,
               "marking_version": outer + 3, "running": false}),
    );
}

#[test]
fn each_inner_view_follows_its_own_net_while_the_outer_mirror_stays_live() {
    let (mut app, handle) = live_city_and_ferry(2);
    let outer_epoch = epoch(&app);
    let cabin_view = open_view(&mut app, &handle, DEPOT, BUS, cabin(2));
    let deck_view = open_view(&mut app, &handle, HARBOUR, FERRY, deck(3));
    assert_ne!(cabin_view, deck_view);
    assert_eq!(remote(&app).inner_views(), [cabin_view, deck_view]);
    assert_eq!(
        epoch(&app),
        outer_epoch,
        "the canvas still shows the outer net"
    );

    // One frame's lines: an outer firing, a firing inside the cabin and an
    // arrival on the deck, each to its own mirror.
    board(&handle, OUTER, INNER + 1, 2);
    nested(
        &handle,
        DECK,
        &deck_path(),
        "fired",
        json!({"transition": "Go Below", "consumed": [["Door", "1"]],
               "produced": [["Lower Deck", "4", "\"F1\""]],
               "marking_version": DECK_VERSION + 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.version()), OUTER + 3);
    assert_eq!(inner_version(&app, cabin_view), Some(INNER + 1));
    assert_eq!(inner_version(&app, deck_view), Some(DECK_VERSION + 1));
    assert!(view_tokens(&app, cabin_view).contains(&token(50)));
    assert!(view_tokens(&app, deck_view).contains(&token(4)));
    assert!(!view_tokens(&app, deck_view).contains(&token(1)));
    assert_eq!(
        count_inside(&mut app, token(BUS)),
        Some(3),
        "the count moves too"
    );
    assert_eq!(remote(&app).inner_fired(deck_view), Some((3, 0)));
    assert!(take_requests(&handle).is_empty(), "no gap anywhere");

    // A gap in the deck reads the deck again, and nothing else.
    nested(
        &handle,
        DECK,
        &deck_path(),
        "added",
        json!({"place": "Door", "id": "8", "label": "\"F8\"",
               "marking_version": DECK_VERSION + 5, "running": false}),
    );
    update(&mut app);
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": DECK}));
    assert_eq!(
        remote(&app).inner_status(cabin_view),
        Some(InnerStatus::Live)
    );
    let mut fresh = deck(1);
    fresh["marking_version"] = json!(DECK_VERSION + 5);
    respond(&handle, &id, fresh);
    update(&mut app);
    assert_eq!(inner_version(&app, deck_view), Some(DECK_VERSION + 5));
    assert_eq!(epoch(&app), outer_epoch);

    // A second open of the cabin holds the view already open: no request,
    // and it closes with the last hold.
    let again = remote_mut(&mut app)
        .open_inner(DEPOT, token(BUS))
        .expect("held");
    assert_eq!(again, cabin_view);
    assert!(take_requests(&handle).is_empty());
    remote_mut(&mut app).close_inner(cabin_view);
    assert_eq!(
        remote(&app).inner_status(cabin_view),
        Some(InnerStatus::Live)
    );
    remote_mut(&mut app).close_inner(cabin_view);
    assert_eq!(remote(&app).inner_status(cabin_view), None);
    assert_eq!(remote(&app).inner_views(), [deck_view]);
}

#[test]
fn an_inner_view_closes_when_its_net_is_gone_and_its_panel_and_window_fall_back() {
    /// The cabin open in the side panel (following the bus) and in a
    /// window, both live.
    fn both(app: &mut App, handle: &ScriptedHandle) -> InnerViewId {
        app.world_mut().resource_mut::<SidePanel>().open = true;
        select(app, bus_selected());
        update(app);
        let (id, params) = one_view_read(handle);
        assert_eq!(params, json!({"nested_id": CABIN}));
        respond(handle, &id, cabin(2));
        app.world_mut().write_message(OpenInnerWindow {
            place: DEPOT,
            token: token(BUS),
        });
        update(app);
        update(app);
        let view = panel(app).view().expect("the panel holds the cabin");
        assert_eq!(
            app.world()
                .resource::<InnerWindows>()
                .of_view(view)
                .map(|w| w.view),
            Some(view),
            "the window holds the same view"
        );
        assert!(view_reads(handle).is_empty(), "one read for both");
        view
    }

    // `unknown_net` answering a read of it.
    let (mut app, handle) = live_city(3, 1);
    let view = both(&mut app, &handle);
    remote_mut(&mut app).fetch_inner_token(view, token(1));
    let (id, params) = one_request(&handle, "get_token");
    assert_eq!(params, json!({"id": "1", "nested_id": CABIN}));
    respond_error(&handle, &id, "unknown_net", "no net with nested id c-17");
    update(&mut app);
    update(&mut app);
    assert_eq!(panel(&app).view(), None);
    assert!(app.world().resource::<InnerWindows>().is_empty());
    assert_eq!(remote(&app).inner_status(view), None, "every hold released");
    let notes = app.world().resource::<OuterNotes>();
    let status = panel(&app).status_line(Some(remote(&app)), notes);
    assert_eq!(status, "inner net gone");

    // An outer reload, a reset: every inner net is gone.
    let (mut app, handle) = live_city(3, 1);
    let view = both(&mut app, &handle);
    notify(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset", "marking_version": 0, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        remote(&app).inner_status(view),
        None,
        "gone, and let go by the panel and the window in the same frame"
    );
    assert!(app.world().resource::<InnerWindows>().is_empty());
    let notes = app.world().resource::<OuterNotes>();
    assert_eq!(
        panel(&app).status_line(Some(remote(&app)), notes),
        "inner net gone: reset"
    );

    // The token holding it removed from outside.
    let (mut app, handle) = live_city(3, 1);
    let view = both(&mut app, &handle);
    notify(
        &handle,
        "removed",
        json!({"place": "Depot", "id": BUS.to_string(), "marking_version": OUTER + 1,
               "running": false}),
    );
    update(&mut app);
    update(&mut app);
    assert_eq!(remote(&app).inner_status(view), None);
    assert!(app.world().resource::<InnerWindows>().is_empty());
    let notes = app.world().resource::<OuterNotes>();
    assert_eq!(
        panel(&app).status_line(Some(remote(&app)), notes),
        "inner net gone: its token was removed"
    );

    // Taken by a firing that does not put it back: asked after when the
    // firing lands, and the answer says it is gone.
    let (mut app, handle) = live_city(3, 1);
    let view = remote_mut(&mut app)
        .open_inner(DEPOT, token(BUS))
        .expect("opens");
    let (id, _) = one_request(&handle, "get_state");
    respond(&handle, &id, cabin(2));
    update(&mut app);
    notify(
        &handle,
        "launched",
        json!({"transition": "Depart Depot", "consumed": [["Depot", BUS.to_string()]],
               "marking_version": OUTER + 1, "running": false}),
    );
    update(&mut app);
    assert!(take_requests(&handle).is_empty(), "not before it lands");
    notify(
        &handle,
        "distributed",
        json!({"transition": "Depart Depot", "produced": [], "duration_ms": 0.2,
               "marking_version": OUTER + 2, "running": false}),
    );
    update(&mut app);
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": CABIN, "token_limit": 0}));
    respond_error(&handle, &id, "unknown_net", "no net with nested id c-17");
    update(&mut app);
    assert_eq!(
        remote(&app).inner_status(view),
        Some(InnerStatus::Gone("inner net gone".into()))
    );
}

#[test]
fn a_token_taken_and_put_back_keeps_its_view() {
    let (mut app, handle) = live_city(3, 0);
    let view = open_view(&mut app, &handle, DEPOT, BUS, cabin(2));
    // `Depart Depot`: taken, and put into `In Transit` under a new id; the
    // probe finds the net alive and where it is now.
    notify(
        &handle,
        "launched",
        json!({"transition": "Depart Depot", "consumed": [["Depot", BUS.to_string()]],
               "marking_version": OUTER + 1, "running": false}),
    );
    notify(
        &handle,
        "distributed",
        json!({"transition": "Depart Depot", "produced": [["In Transit", "9", bus_label()]],
               "duration_ms": 0.2, "marking_version": OUTER + 2, "running": false}),
    );
    update(&mut app);
    let requests = take_requests(&handle);
    let probe = requests
        .iter()
        .find(|(_, method, params)| method == "get_state" && params["token_limit"] == json!(0))
        .expect("asked after");
    let mut alive = cabin(2);
    alive["path"] = path("In Transit", 9);
    respond(&handle, &probe.0, alive);
    update(&mut app);
    assert_eq!(remote(&app).inner_status(view), Some(InnerStatus::Live));
    assert_eq!(
        remote(&app).inner_breadcrumb(view).as_deref(),
        Some("transit > In Transit/#9/cabin")
    );
}

#[test]
fn the_side_panel_is_folded_at_first_and_follows_the_selection_when_unfolded() {
    let (mut app, handle) = live_city(3, 1);
    assert!(!panel(&app).open, "folded by default");
    select(&mut app, bus_selected());
    update(&mut app);
    assert!(view_reads(&handle).is_empty(), "folded, it opens nothing");
    assert_eq!(panel(&app).pane(), None);

    app.world_mut().resource_mut::<SidePanel>().open = true;
    update(&mut app);
    let (id, params) = one_view_read(&handle);
    assert_eq!(params, json!({"nested_id": CABIN}));
    respond(&handle, &id, cabin(3));
    update(&mut app);
    update(&mut app);
    let view = panel(&app).view().expect("the panel follows the bus");
    let pane = panel(&app).pane().expect("its pane");
    assert_eq!(
        app.world().get::<Pane>(pane).and_then(Pane::view),
        Some(view)
    );
    assert_eq!(pane_tokens(&mut app, pane), view_tokens(&app, view));
    assert_eq!(pane_tokens(&mut app, pane).len(), 3);
    assert_mirror_exact(&mut app);
    let notes = app.world().resource::<OuterNotes>();
    assert_eq!(
        panel(&app).status_line(Some(remote(&app)), notes),
        "transit > Depot/#1/cabin   fired: 0 inner | 0 outer   state: 4"
    );

    // Firings inside play in the pane as on the canvas.
    nested(
        &handle,
        CABIN,
        &path("Depot", BUS),
        "fired",
        json!({"transition": "Sit", "consumed": [["Door", "1"]],
               "produced": [["Seats", "4", "\"P1\""]],
               "marking_version": INNER + 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(pane_tokens(&mut app, pane), view_tokens(&app, view));
    assert!(pane_tokens(&mut app, pane).contains(&token(4)));

    // A click in it selects within the inner net, and the inspector shows
    // that; a click on the canvas gives the inspector back.
    let sit = *app
        .world()
        .get::<Pane>(pane)
        .expect("the pane")
        .index()
        .transitions
        .get(&SIT)
        .expect("Sit is drawn");
    let at = app
        .world()
        .get::<Transform>(sit)
        .expect("placed")
        .translation
        .truncate();
    app.world_mut().write_message(PaneClick { pane, at });
    update(&mut app);
    assert_eq!(panel(&app).selection, Selection::Transition(SIT));
    assert!(panel(&app).inspecting);
    assert!(app.world().resource::<petritype_bevy::Inspector>().open);
    app.world_mut().write_message(CanvasClick {
        world: Vec2::new(1.0e6, 1.0e6),
    });
    update(&mut app);
    assert!(!panel(&app).inspecting);

    // A passenger holds no nets: the view goes, and the panel says so.
    select(
        &mut app,
        Selection::Token {
            place: PLATFORM,
            token: token(2),
        },
    );
    update(&mut app);
    update(&mut app);
    assert_eq!(panel(&app).view(), None);
    assert_eq!(remote(&app).inner_status(view), None);
    assert!(pane_tokens(&mut app, pane).is_empty());
    let notes = app.world().resource::<OuterNotes>();
    assert_eq!(
        panel(&app).status_line(Some(remote(&app)), notes),
        "Select a token that holds nets to see inside it."
    );

    // Folded again with the bus selected: nothing held.
    select(&mut app, bus_selected());
    app.world_mut().resource_mut::<SidePanel>().open = false;
    update(&mut app);
    assert!(view_reads(&handle).is_empty());
    assert!(remote(&app).inner_views().is_empty());
}

#[test]
fn a_double_click_on_a_token_that_holds_nets_descends_and_a_single_click_does_not() {
    let (mut app, handle) = live_city(3, 1);
    let at = |app: &mut App, id: TokenId| -> Vec2 {
        let mut query = app
            .world_mut()
            .query_filtered::<(&TokenView, &Transform), Without<InPane>>();
        query
            .iter(app.world())
            .find(|(view, _)| view.id == id)
            .map(|(_, at)| at.translation.truncate())
            .expect("the token is drawn")
    };
    let bus = at(&mut app, token(BUS));
    take_requests(&handle);
    app.world_mut().write_message(CanvasClick { world: bus });
    update(&mut app);
    assert_eq!(*app.world().resource::<Selection>(), bus_selected());
    assert!(remote(&app).address().is_none(), "one click selects");
    // Too slow for a double-click.
    for _ in 0..30 {
        update(&mut app);
    }
    app.world_mut().write_message(CanvasClick { world: bus });
    update(&mut app);
    assert!(remote(&app).address().is_none());
    // A passenger, twice: it holds no nets.
    let passenger = at(&mut app, token(2));
    for _ in 0..2 {
        app.world_mut()
            .write_message(CanvasClick { world: passenger });
        update(&mut app);
    }
    assert!(remote(&app).address().is_none());
    assert!(view_reads(&handle).is_empty());

    for _ in 0..2 {
        app.world_mut().write_message(CanvasClick { world: bus });
        update(&mut app);
    }
    assert_eq!(
        remote(&app).address().map(|a| a.nested_id.as_str()),
        Some(CABIN)
    );
    let (_, params) = one_view_read(&handle);
    assert_eq!(params, json!({"nested_id": CABIN}));
}

#[test]
fn a_peek_is_read_once_and_again_only_when_its_net_moves() {
    let (mut app, handle) = live_city(3, 1);
    take_requests(&handle);
    select(&mut app, bus_selected());
    update(&mut app);
    // The selected token's value, and one peek.
    let requests = take_requests(&handle);
    let peeks: Vec<&(String, String, Value)> = requests
        .iter()
        .filter(|(_, method, params)| method == "get_state" && params["token_limit"] == json!(0))
        .collect();
    assert_eq!(peeks.len(), 1);
    assert_eq!(peeks[0].2, json!({"nested_id": CABIN, "token_limit": 0}));
    let peek_id = peeks[0].0.clone();
    for _ in 0..3 {
        update(&mut app);
    }
    assert!(take_requests(&handle).is_empty(), "one in flight at most");
    respond(&handle, &peek_id, cabin(3));
    update(&mut app);
    let peek = remote(&app).peek_answer(CABIN).cloned().expect("answered");
    assert_eq!(peek.marking_version, INNER);
    assert_eq!(
        peek.places,
        [
            ("Door".to_string(), 3),
            ("Seats".to_string(), 0),
            ("Standing".to_string(), 0),
            ("Announcements".to_string(), 0)
        ]
    );
    assert_eq!(peek.fireable, ["Sit"]);
    assert!(remote(&app).peek_is_current(CABIN));
    for _ in 0..3 {
        update(&mut app);
    }
    assert!(
        take_requests(&handle).is_empty(),
        "current: not asked again"
    );

    // A `nested` of that net moves its version: asked again, once, however
    // many come before the answer.
    for version in [INNER + 1, INNER + 2] {
        nested(
            &handle,
            CABIN,
            &path("Depot", BUS),
            "added",
            json!({"place": "Door", "id": (version + 10).to_string(), "label": "\"x\"",
                   "marking_version": version, "running": false}),
        );
        update(&mut app);
    }
    assert!(!remote(&app).peek_is_current(CABIN));
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": CABIN, "token_limit": 0}));
    let mut later = cabin(5);
    later["marking_version"] = json!(INNER + 2);
    respond(&handle, &id, later);
    update(&mut app);
    assert!(remote(&app).peek_is_current(CABIN));
    assert_eq!(
        remote(&app).peek_answer(CABIN).map(|peek| peek.places[0].1),
        Some(5)
    );
}

#[test]
fn the_window_registry_opens_focuses_and_closes_on_gone() {
    let (mut app, handle) = live_city_and_ferry(2);
    take_requests(&handle);
    let ask = |app: &mut App, place: PlaceId, holder: u64| {
        app.world_mut().write_message(OpenInnerWindow {
            place,
            token: token(holder),
        });
        update(app);
    };
    ask(&mut app, DEPOT, BUS);
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": CABIN}));
    respond(&handle, &id, cabin(2));
    ask(&mut app, HARBOUR, FERRY);
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": DECK}));
    respond(&handle, &id, deck(1));
    update(&mut app);
    update(&mut app);
    let windows: Vec<InnerWindow> = app
        .world()
        .resource::<InnerWindows>()
        .iter()
        .cloned()
        .collect();
    assert_eq!(windows.len(), 2, "several allowed, one per inner net");
    assert!(
        windows.iter().all(|w| w.window.is_none() && !w.focus),
        "headless: no window"
    );
    let cabin_window = windows[0].clone();
    assert_eq!(
        pane_tokens(&mut app, cabin_window.pane),
        view_tokens(&app, cabin_window.view)
    );

    // A second ask for the cabin focuses its window: no new one, no read,
    // one hold.
    ask(&mut app, DEPOT, BUS);
    let registry = app.world().resource::<InnerWindows>();
    assert_eq!(registry.len(), 2);
    assert!(
        registry
            .of_view(cabin_window.view)
            .expect("still there")
            .focus
    );
    assert!(take_requests(&handle).is_empty());

    // The ferry removed: its window closes itself, its pane with it.
    let deck_window = windows[1].clone();
    notify(
        &handle,
        "removed",
        json!({"place": "Harbour", "id": FERRY.to_string(), "marking_version": OUTER + 1,
               "running": false}),
    );
    update(&mut app);
    update(&mut app);
    let registry = app.world().resource::<InnerWindows>();
    assert_eq!(registry.len(), 1);
    assert!(registry.of_view(deck_window.view).is_none());
    assert!(
        app.world().get_entity(deck_window.pane).is_err(),
        "its pane despawned"
    );
    assert_eq!(remote(&app).inner_status(deck_window.view), None);
    assert_eq!(
        remote(&app).inner_status(cabin_window.view),
        Some(InnerStatus::Live)
    );
}

#[test]
fn an_outer_firing_that_touches_an_inner_net_is_named_and_flashes_where_it_is_shown() {
    let (mut app, handle) = live_city(3, 2);
    // The cabin in the side panel and in a window.
    app.world_mut().resource_mut::<SidePanel>().open = true;
    select(&mut app, bus_selected());
    update(&mut app);
    let (id, _) = one_view_read(&handle);
    respond(&handle, &id, cabin(2));
    app.world_mut().write_message(OpenInnerWindow {
        place: DEPOT,
        token: token(BUS),
    });
    update(&mut app);
    update(&mut app);
    take_requests(&handle);
    let view = panel(&app).view().expect("the panel shows the cabin");
    let panel_pane = panel(&app).pane().expect("a pane");
    let window_pane = app
        .world()
        .resource::<InnerWindows>()
        .of_view(view)
        .expect("a window")
        .pane;

    board(&handle, OUTER, INNER + 1, 2);
    update(&mut app);
    update(&mut app);
    let notes = app.world().resource::<OuterNotes>();
    assert_eq!(notes.text(view).as_deref(), Some("outer: Board Depot"));
    assert_eq!(remote(&app).inner_fired(view), Some((0, 1)));
    let touch = remote(&app).outer_touch(view).expect("touched").clone();
    assert_eq!(touch.transition.as_deref(), Some("Board Depot"));
    assert_eq!(touch.places, [DOOR]);
    assert_eq!(
        panel(&app).status_line(Some(remote(&app)), notes),
        "transit > Depot/#1/cabin   outer: Board Depot   fired: 0 inner | 1 outer   state: 5"
    );
    for pane in [panel_pane, window_pane] {
        let door = pane_place(&app, pane, DOOR).expect("the door");
        assert!(
            app.world().get::<OuterFlash>(door).is_some(),
            "the touched place flashes"
        );
        let seats = pane_place(&app, pane, SEATS).expect("the seats");
        assert!(app.world().get::<OuterFlash>(seats).is_none());
    }

    // A firing inside is the net's own: counted inner, named nothing new.
    nested(
        &handle,
        CABIN,
        &path("Depot", BUS),
        "fired",
        json!({"transition": "Sit", "consumed": [["Door", "50"]],
               "produced": [["Seats", "51", "\"Dan\""]],
               "marking_version": INNER + 2, "running": false}),
    );
    update(&mut app);
    assert_eq!(remote(&app).inner_fired(view), Some((1, 1)));

    // A second outer firing counts; then the note runs out.
    board(&handle, OUTER + 3, INNER + 3, 3);
    update(&mut app);
    assert_eq!(remote(&app).inner_fired(view), Some((1, 2)));
    let frames = (petritype_bevy::OUTER_NOTE_DURATION.as_millis() / FRAME.as_millis()) as usize + 2;
    for _ in 0..frames {
        update(&mut app);
    }
    let notes = app.world().resource::<OuterNotes>();
    assert_eq!(notes.text(view), None, "for a moment only");
    let door = pane_place(&app, panel_pane, DOOR).expect("the door");
    assert!(app.world().get::<OuterFlash>(door).is_none());

    // On the canvas too, while it shows the cabin.
    let (mut app, handle) = live_city(3, 2);
    descend(&mut app, &handle, 2);
    let view = remote(&app).shown_inner().expect("descended");
    board(&handle, OUTER, INNER + 1, 2);
    update(&mut app);
    update(&mut app);
    let door = *app
        .world()
        .resource::<ViewIndex>()
        .places
        .get(&DOOR)
        .expect("the canvas shows the door");
    assert!(app.world().get::<OuterFlash>(door).is_some());
    assert_eq!(remote(&app).inner_fired(view), Some((0, 1)));
    assert_eq!(read(&mut app, |view| view.version()), INNER + 1);
}

#[test]
fn a_firing_in_one_piece_claims_what_it_did_inside_and_an_inject_is_from_outside() {
    // As the Rust runner's example binary writes a step: the cabin's
    // `added` and the bus's `mutated` first, then the one-piece `fired`.
    let (mut app, handle) = live_city(3, 2);
    let view = open_view(&mut app, &handle, DEPOT, BUS, cabin(2));
    nested(
        &handle,
        CABIN,
        &path("Depot", BUS),
        "added",
        json!({"place": "Door", "id": "50", "label": "\"Dan\"", "marking_version": INNER + 1,
               "running": false}),
    );
    notify(
        &handle,
        "mutated",
        json!({"place": "Depot", "id": BUS.to_string(), "label": bus_label(),
               "marking_version": OUTER + 1, "running": false}),
    );
    notify(
        &handle,
        "fired",
        json!({"transition": "Board Depot", "consumed": [["Platform@Depot", "2"]],
               "produced": [], "marking_version": OUTER + 2, "running": false}),
    );
    respond(
        &handle,
        "999",
        json!({"fired": true, "transition": "Board Depot", "marking_version": OUTER + 2}),
    );
    update(&mut app);
    let touch = remote(&app).outer_touch(view).expect("touched").clone();
    assert_eq!(touch.transition.as_deref(), Some("Board Depot"));
    assert_eq!(touch.places, [DOOR]);
    assert_eq!(remote(&app).inner_fired(view), Some((0, 1)));
    assert_eq!(
        app.world().resource::<OuterNotes>().text(view).as_deref(),
        Some("outer: Board Depot")
    );

    // An `inject` into the cabin: its `added`, then the answer, and no
    // firing.
    nested(
        &handle,
        CABIN,
        &path("Depot", BUS),
        "added",
        json!({"place": "Door", "id": "51", "label": "\"Hal\"", "marking_version": INNER + 2,
               "running": false}),
    );
    respond(
        &handle,
        "998",
        json!({"status": "injected", "id": "51", "marking_version": INNER + 2}),
    );
    update(&mut app);
    let touch = remote(&app).outer_touch(view).expect("touched").clone();
    assert_eq!(touch.transition, None);
    assert_eq!(remote(&app).inner_fired(view), Some((0, 1)), "no firing");
    assert_eq!(
        app.world().resource::<OuterNotes>().text(view).as_deref(),
        Some("outer: from outside")
    );
}

#[test]
fn over_a_transport_that_cannot_name_an_inner_net_every_inner_view_is_refused() {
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
        city(3, 1),
    );
    take_requests(&handle);
    assert_eq!(
        count_inside(&mut app, token(BUS)),
        Some(3),
        "the count is known"
    );
    // Opened by hand.
    assert_eq!(
        remote_mut(&mut app).open_inner(DEPOT, token(BUS)),
        Err("descend needs a connection that can name an inner net".to_string())
    );
    // The side panel.
    app.world_mut().resource_mut::<SidePanel>().open = true;
    select(&mut app, bus_selected());
    update(&mut app);
    assert_eq!(panel(&app).view(), None);
    let notes = app.world().resource::<OuterNotes>();
    assert_eq!(
        panel(&app).status_line(Some(remote(&app)), notes),
        "descend needs a connection that can name an inner net"
    );
    // A window.
    app.world_mut().write_message(OpenInnerWindow {
        place: DEPOT,
        token: token(BUS),
    });
    update(&mut app);
    assert!(app.world().resource::<InnerWindows>().is_empty());
    assert_eq!(
        remote(&app).notice(),
        Some("descend needs a connection that can name an inner net")
    );
    // A double-click.
    let mut query = app
        .world_mut()
        .query_filtered::<(&TokenView, &Transform), Without<InPane>>();
    let bus = query
        .iter(app.world())
        .find(|(view, _)| view.id == token(BUS))
        .map(|(_, at)| at.translation.truncate())
        .expect("drawn");
    for _ in 0..2 {
        app.world_mut().write_message(CanvasClick { world: bus });
        update(&mut app);
    }
    assert!(remote(&app).address().is_none());
    // The peek: nothing asked, whatever is selected.
    assert_eq!(remote(&app).peek_answer(CABIN), None);
    let requests = take_requests(&handle);
    assert!(
        requests
            .iter()
            .all(|(_, method, params)| method != "get_state" || params.get("nested_id").is_none()),
        "no inner net named: {requests:?}"
    );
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
/// viewer: the holds disabled (and the ferry's boarding, so that the city
/// has nothing left to fire after the bus's), three boardings counted on
/// the bus's count over its one open door, a descent into its cabin, `Sit`
/// fired inside, and back up.
#[test]
fn the_rust_runners_lines_count_and_descend_into_the_bus() {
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
        "Board Harbour",
    ] {
        remote_mut(&mut app)
            .request("disable", json!({ "transition": transition }))
            .expect("sent");
    }
    update(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    assert_eq!(
        count_inside(&mut app, bus),
        Some(1),
        "its door, `Front`, open"
    );
    for aboard in 1..=3 {
        step(&mut app);
        assert_eq!(
            count_inside(&mut app, bus),
            Some(aboard + 1),
            "boarding {aboard}"
        );
    }
    let harbour = place_named(&mut app, "Harbour");
    let ferry = listed(&mut app, harbour)[0];
    assert_eq!(
        count_inside(&mut app, ferry),
        Some(2),
        "nobody aboard the ferry, its two doors open"
    );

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
    assert_eq!(
        read(&mut app, |view| view.fired_count()),
        1,
        "the cabin counts its own"
    );

    assert!(remote_mut(&mut app).ascend());
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("transit"));
    step(&mut app);
    assert_eq!(
        count_inside(&mut app, bus),
        Some(4),
        "a sit moves nobody out of the cabin"
    );
    // Progress is per net (protocol §5.4): the city counts its three
    // boardings and none of the cabin's sits, whether counted on from the
    // events or read whole with the state.
    assert_eq!(read(&mut app, |view| view.fired_count()), 3);
    remote_mut(&mut app)
        .request("get_state", json!({}))
        .expect("sent");
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(read(&mut app, |view| view.fired_count()), 3);
}

// ----- a net in process ----------------------------------------------------------

/// A yard of bare nets: each token of `Yard` is a net whose `Cargo` is
/// its port. The yard declares itself open, so that the program reaches
/// the nets inside it, at their ports.
fn yard() -> (Net, petritype::PlaceRef<Net>, petritype::PlaceRef<u32>) {
    let mut inner = NetBuilder::new();
    let cargo = inner.place::<u32>("Cargo");
    inner.port(cargo);
    inner.seed(cargo, [1, 2, 3]);
    let inner = inner.build().expect("the inner net builds");
    let mut b = NetBuilder::new();
    b.open();
    let yard = b.place_nested::<Net>("Yard");
    let gate = b.place::<u32>("Gate");
    b.seed(yard, [inner]);
    b.seed(gate, [7]);
    (b.build().expect("the net builds"), yard, cargo)
}

#[test]
fn a_net_in_process_counts_inside_its_nested_tokens_and_follows_them() {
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
    assert_eq!(count_inside(&mut app, ship), Some(3));
    assert_eq!(count_inside(&mut app, parked), None);
    let nets = inner_nets(&mut app, yard.id(), ship).expect("the token is a net");
    assert_eq!((nets[0].name.as_str(), nets[0].count), ("", 3));
    assert_eq!(nets[0].path, None, "a net in process has no paths");
    let places = read(&mut app, |view| view.places());
    assert!(places[0].nested && !places[1].nested);

    // A change inside is lifted into the outer log as `Event::Nested`, and
    // the count follows it.
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .nested_scope(yard.id(), ship, |nets| nets[0].1.put(cargo, 4))
        .expect("a nested place");
    app.update();
    assert_eq!(count_inside(&mut app, ship), Some(4));
    assert_eq!(inner_count(&mut app, yard.id(), ship), Some(4));
}

// ----- inner views of a net in process -------------------------------------------

/// A desk holding a net of work: `Todo` with `1` and `2`, `Work` moving
/// them to `Done`. The outer net has nothing of its own to fire, so every
/// step is one inside.
fn desks() -> Net {
    let mut inner = NetBuilder::new();
    let todo = inner.place::<u32>("Todo");
    let done = inner.place::<u32>("Done");
    inner.seed(todo, [1, 2]);
    inner.transition("Work", (TakeEdge(todo),), (done,), |n: u32| (n,));
    let inner = inner.build().expect("the inner net builds");
    let mut b = NetBuilder::new();
    let desk = b.place_nested::<Net>("Desk");
    b.seed(desk, [inner]);
    b.build().expect("the net builds")
}

/// An app on [`desks`] in process, bodies inline and moves instant.
fn local_desks() -> (App, PlaceId, TokenId) {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(desks()))
        .insert_resource(petritype_bevy::Executor::Inline)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    update(&mut app);
    let desk = PlaceId::new(0);
    let token = app
        .world()
        .resource::<NetRes>()
        .0
        .tokens(desk)
        .next()
        .expect("a desk")
        .0;
    (app, desk, token)
}

/// Where each of a pane's tokens is: its place, by the pane's view.
fn pane_places(app: &mut App, pane: Entity) -> Vec<PlaceId> {
    let mut query = app.world_mut().query::<(&TokenView, &InPane)>();
    let mut places: Vec<PlaceId> = query
        .iter(app.world())
        .filter(|(_, in_pane)| in_pane.0 == pane)
        .map(|(view, _)| view.place)
        .collect();
    places.sort();
    places
}

/// Where each of the canvas's tokens is.
fn canvas_places(app: &mut App) -> Vec<PlaceId> {
    let mut query = app
        .world_mut()
        .query_filtered::<&TokenView, Without<InPane>>();
    let mut places: Vec<PlaceId> = query.iter(app.world()).map(|view| view.place).collect();
    places.sort();
    places
}

#[test]
fn a_net_in_process_shows_its_inner_nets_and_steps_them_when_it_has_nothing_to_fire() {
    let (mut app, desk, token) = local_desks();
    let (todo, done) = (PlaceId::new(0), PlaceId::new(1));
    assert_eq!(count_inside(&mut app, token), Some(2));

    // The side panel shows the desk's net, read straight off it.
    app.world_mut().resource_mut::<SidePanel>().open = true;
    select(&mut app, Selection::Token { place: desk, token });
    update(&mut app);
    update(&mut app);
    let pane = panel(&app).pane().expect("the panel's pane");
    assert!(panel(&app).view().is_some());
    assert_eq!(pane_places(&mut app, pane), [todo, todo]);
    // A window on the same net, from the message, as for a remote net.
    app.world_mut()
        .write_message(OpenInnerWindow { place: desk, token });
    update(&mut app);
    update(&mut app);
    let window = app
        .world()
        .resource::<InnerWindows>()
        .iter()
        .next()
        .cloned()
        .expect("a window");
    assert_eq!(Some(window.view), panel(&app).view(), "one view of one net");
    assert_eq!(pane_places(&mut app, window.pane), [todo, todo]);

    // Repeat Step: the outer net picks nothing, so the net inside moves,
    // one firing a step, and the panes follow its lifted events.
    *app.world_mut().resource_mut::<petritype_bevy::RunMode>() =
        petritype_bevy::RunMode::RepeatStep;
    for _ in 0..6 {
        update(&mut app);
    }
    assert_eq!(
        *app.world().resource::<petritype_bevy::RunMode>(),
        petritype_bevy::RunMode::Idle,
        "idle once nothing moves inside either"
    );
    assert_eq!(pane_places(&mut app, pane), [done, done]);
    assert_eq!(pane_places(&mut app, window.pane), [done, done]);
    assert_eq!(
        count_inside(&mut app, token),
        Some(2),
        "the desk still holds two"
    );
    {
        let net = &app.world().resource::<NetRes>().0;
        let inner = net.nested(desk, token).expect("nested")[0].1;
        assert_eq!(inner.count(done), 2);
        assert_eq!(inner.fired_count(), 2);
    }

    // A double-click descends, as into a remote token: the canvas shows the
    // inner net, its tokens its own.
    let at = {
        let mut query = app
            .world_mut()
            .query_filtered::<(&TokenView, &Transform), Without<InPane>>();
        query
            .iter(app.world())
            .find(|(view, _)| view.id == token)
            .map(|(_, at)| at.translation.truncate())
            .expect("the desk is drawn")
    };
    for _ in 0..2 {
        app.world_mut().write_message(CanvasClick { world: at });
        update(&mut app);
    }
    update(&mut app);
    assert_eq!(place_names(&mut app), ["Todo", "Done"]);
    assert_eq!(canvas_places(&mut app), [done, done]);
}

/// Where a ray from a node's centre toward `toward` leaves its outline, as
/// the canvas draws it: a circle of `radius`, or a box of `half` extents,
/// and two units more.
fn outline_toward(centre: Vec2, toward: Vec2, radius: Option<f32>, half: Vec2) -> Vec2 {
    let direction = (toward - centre).normalize();
    let reach = radius.unwrap_or_else(|| {
        let along = |half: f32, d: f32| {
            if d.abs() > f32::EPSILON {
                half / d.abs()
            } else {
                f32::INFINITY
            }
        };
        along(half.x, direction.x).min(along(half.y, direction.y))
    });
    centre + direction * (reach + 2.0)
}

#[test]
fn a_panes_tokens_move_along_the_arrows_of_its_own_drawing() {
    let (mut app, desk, token) = local_desks();
    let (todo, done, work) = (PlaceId::new(0), PlaceId::new(1), TransitionId::new(0));
    app.insert_resource(Pace::default());
    app.world_mut().resource_mut::<SidePanel>().open = true;
    select(&mut app, Selection::Token { place: desk, token });
    update(&mut app);
    update(&mut app);
    let pane = panel(&app).pane().expect("the panel's pane");

    // One step: the desk's net moves inside, and the panel draws it.
    app.world_mut()
        .resource_mut::<petritype_bevy::Stepper>()
        .request_step();
    update(&mut app);
    let layout = app.world().get::<Pane>(pane).unwrap().layout().clone();
    let at = |place| layout.position_of_place(place).unwrap().to_bevy();
    let centre = layout.position_of_transition(work).unwrap().to_bevy();
    let half = layout.transition_size.to_bevy() / 2.0;
    let radius = Some(layout.place_radius);

    let mut departing = app.world_mut().query::<(&Departing, &Tween, &InPane)>();
    let (_, tween, _) = departing
        .iter(app.world())
        .find(|(_, _, in_pane)| in_pane.0 == pane)
        .expect("a token of the pane departs");
    assert_eq!(
        tween.from,
        layout.position_of_token(todo, 0).unwrap().to_bevy()
    );
    let expected = [
        outline_toward(at(todo), centre, radius, half),
        outline_toward(centre, at(todo), None, half),
    ];
    assert_eq!(tween.corners().len(), 2);
    for (corner, expected) in tween.corners().iter().zip(expected) {
        assert!(
            corner.distance(expected) < 1e-3,
            "{corner} on the pane's arrow, not {expected}"
        );
    }
    assert_eq!(tween.to, centre, "absorbed at the pane's transition");
    assert_eq!(tween.duration, Pace::default().step_tween);

    // Out into `Done`, waiting for the input to arrive first.
    let mut arriving = app.world_mut().query::<(&TokenView, &Tween, &InPane)>();
    let (_, tween, _) = arriving
        .iter(app.world())
        .find(|(view, _, in_pane)| in_pane.0 == pane && view.place == done)
        .expect("a token of the pane arrives in Done");
    assert_eq!(tween.from, centre);
    let expected = [
        outline_toward(centre, at(done), None, half),
        outline_toward(at(done), centre, radius, half),
    ];
    for (corner, expected) in tween.corners().iter().zip(expected) {
        assert!(
            corner.distance(expected) < 1e-3,
            "{corner} on the pane's arrow, not {expected}"
        );
    }
    assert_eq!(
        tween.to,
        layout.position_of_token(done, 0).unwrap().to_bevy()
    );
    assert!(
        !tween.delay.is_zero(),
        "a firing in one piece plays as in, then out"
    );
}

/// Two levels of desks: the desk's net holds a drawer, a net of its own.
fn drawers() -> (Net, PlaceId) {
    let mut drawer = NetBuilder::new();
    let papers = drawer.place::<u32>("Papers");
    drawer.seed(papers, [7, 8, 9]);
    let drawer = drawer.build().expect("the drawer builds");
    let mut inner = NetBuilder::new();
    let todo = inner.place::<u32>("Todo");
    let drawers = inner.place_nested::<Net>("Drawers");
    inner.seed(todo, [1]);
    inner.seed(drawers, [drawer]);
    let inner = inner.build().expect("the desk's net builds");
    let mut b = NetBuilder::new();
    let desk = b.place_nested::<Net>("Desk");
    b.seed(desk, [inner]);
    (b.build().expect("the net builds"), drawers.id())
}

#[test]
fn a_net_in_process_is_descended_two_levels_and_its_panel_follows_a_level_down() {
    let (net, drawers) = drawers();
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(net));
    update(&mut app);
    let desk = PlaceId::new(0);
    let token = app
        .world()
        .resource::<NetRes>()
        .0
        .tokens(desk)
        .next()
        .expect("a desk")
        .0;
    let double_click = |app: &mut App, place: PlaceId, token: TokenId| {
        let at = {
            let mut query = app
                .world_mut()
                .query_filtered::<(&TokenView, &Transform), Without<InPane>>();
            query
                .iter(app.world())
                .find(|(view, _)| view.id == token && view.place == place)
                .map(|(_, at)| at.translation.truncate())
                .expect("the token is drawn")
        };
        for _ in 0..2 {
            app.world_mut().write_message(CanvasClick { world: at });
            update(app);
        }
        update(app);
    };
    double_click(&mut app, desk, token);
    assert_eq!(place_names(&mut app), ["Todo", "Drawers"]);
    let drawer = read(&mut app, |view| view.tokens(PlaceId::new(1)))[0];
    assert_eq!(
        count_inside(&mut app, drawer),
        Some(3),
        "a count one level down"
    );

    // The panel follows a token of the net the canvas shows: a level down.
    app.world_mut().resource_mut::<SidePanel>().open = true;
    select(
        &mut app,
        Selection::Token {
            place: drawers,
            token: drawer,
        },
    );
    update(&mut app);
    update(&mut app);
    let pane = panel(&app).pane().expect("a pane");
    assert_eq!(pane_places(&mut app, pane), [PlaceId::new(0); 3]);

    // And the canvas goes a second level down.
    double_click(&mut app, drawers, drawer);
    assert_eq!(place_names(&mut app), ["Papers"]);
    assert_eq!(canvas_places(&mut app), [PlaceId::new(0); 3]);
}

// ----- deeper than one level, and a token's other nets ----------------------------

/// The luggage net's nested id: a rack in the cabin holds it.
const LUGGAGE: &str = "l-3";
/// The cabin's `Racks`, after its four places.
const RACKS: PlaceId = PlaceId::new(4);
/// The rack's token id in the cabin.
const RACK: u64 = 3;

/// The luggage's path: the cabin's, then the rack's net, a level further
/// down.
fn luggage_path() -> Value {
    let mut path = path("Depot", BUS);
    path.as_array_mut()
        .expect("a list of steps")
        .push(json!({"place": "Racks", "token": RACK.to_string(), "net": "luggage"}));
    path
}

/// [`cabin`] with `Racks` (nested), holding the rack, whose luggage net
/// holds `bags`.
fn cabin_with_rack(door: u64, bags: usize) -> Value {
    let mut state = cabin(door);
    state["topology"]["places"]
        .as_array_mut()
        .expect("places")
        .push(json!({"name": "Racks", "type_name": "transit::Rack", "nested": true}));
    state["marking"]["places"]["Racks"] = json!({"count": 1, "tokens": [
        {"id": RACK.to_string(), "label": "Rack",
         "nets": [{"name": "luggage", "nested_id": LUGGAGE, "path": luggage_path(),
                   "template": "Luggage", "count": bags}]}]});
    state
}

/// The luggage as `get_state {nested_id}` answers it: `Bags` with tokens 1
/// to `bags`, at version 2.
fn luggage(bags: u64) -> Value {
    let tokens: Vec<Value> = (1..=bags)
        .map(|id| json!({"id": id.to_string(), "label": format!("\"Bag {id}\"")}))
        .collect();
    json!({
        "protocol_version": 2, "runtime": "rust", "net": "luggage", "generation": 1,
        "marking_version": 2, "running": false,
        "path": luggage_path(), "nested_id": LUGGAGE, "template": "Luggage",
        "topology": {"places": [{"name": "Bags"}], "transitions": [], "edges": []},
        "marking": {"places": {"Bags": {"count": bags, "tokens": tokens}}},
    })
}

/// Descends into the bus's cabin with a rack in it.
fn descend_into_racked_cabin(app: &mut App, handle: &ScriptedHandle) {
    take_requests(handle);
    assert!(remote_mut(app).descend(DEPOT, token(BUS)));
    let (id, _) = one_request(handle, "get_state");
    respond(handle, &id, cabin_with_rack(2, 2));
    update(app);
    assert_eq!(remote(app).net_name(), Some("cabin"));
}

#[test]
fn the_canvas_descends_two_levels_and_follows_the_deeper_net_by_its_nested_id() {
    let (mut app, handle) = live_city(2, 0);
    descend_into_racked_cabin(&mut app, &handle);
    let cabin_view = remote(&app).shown_inner().expect("the cabin's view");
    assert_eq!(
        count_inside(&mut app, token(RACK)),
        Some(2),
        "a count one level down"
    );

    // One level further: the luggage, read by its nested id.
    assert!(remote_mut(&mut app).descend(RACKS, token(RACK)));
    let (id, params) = one_request(&handle, "get_state");
    assert_eq!(params, json!({"nested_id": LUGGAGE}));
    assert_eq!(phase(&app), Phase::Syncing, "waiting for the luggage");
    respond(&handle, &id, luggage(2));
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(remote(&app).net_name(), Some("luggage"));
    assert_eq!(place_names(&mut app), ["Bags"]);
    let luggage_view = remote(&app).shown_inner().expect("the luggage's view");
    assert_eq!(remote(&app).inner_parent(luggage_view), Some(cabin_view));
    assert_eq!(
        remote(&app).breadcrumb().as_deref(),
        Some("transit > Depot/#1/cabin > Racks/#3/luggage"),
        "every level"
    );

    // Routing at depth: one wrapper, the innermost id, the full path.
    nested(
        &handle,
        LUGGAGE,
        &luggage_path(),
        "added",
        json!({"place": "Bags", "id": "3", "label": "\"Bag 3\"", "marking_version": 3,
               "running": false}),
    );
    update(&mut app);
    assert_eq!(token_entities(&mut app).len(), 3);
    assert_eq!(remote(&app).marking_version(), 3);
    let rack_count = remote(&app)
        .inner_net_view(cabin_view)
        .and_then(|net| net.inner_count(RACKS, token(RACK)));
    assert_eq!(rack_count, Some(3), "the rack's count, a level up, moved");
    assert_eq!(
        remote(&app)
            .inner_net_view(cabin_view)
            .map(|net| net.version()),
        Some(INNER),
        "the cabin's own version did not"
    );

    // Up one level, and up again: nothing fetched either time.
    take_requests(&handle);
    assert!(remote_mut(&mut app).ascend());
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("cabin"));
    assert_eq!(
        remote(&app).breadcrumb().as_deref(),
        Some("transit > Depot/#1/cabin")
    );
    assert_eq!(remote(&app).inner_status(luggage_view), None, "closed");
    assert!(remote_mut(&mut app).ascend());
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("transit"));
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn a_child_view_closes_with_its_parent() {
    let (mut app, handle) = live_city(2, 0);
    descend_into_racked_cabin(&mut app, &handle);
    let cabin_view = remote(&app).shown_inner().expect("the cabin's view");
    // The panel follows a rack selected on the canvas: a view a level down.
    app.world_mut().resource_mut::<SidePanel>().open = true;
    select(
        &mut app,
        Selection::Token {
            place: RACKS,
            token: token(RACK),
        },
    );
    update(&mut app);
    let (id, params) = one_view_read(&handle);
    assert_eq!(params, json!({"nested_id": LUGGAGE}));
    respond(&handle, &id, luggage(1));
    update(&mut app);
    let luggage_view = panel(&app).view().expect("the panel's view");
    assert_eq!(
        remote(&app).inner_status(luggage_view),
        Some(InnerStatus::Live)
    );
    assert_eq!(remote(&app).inner_parent(luggage_view), Some(cabin_view));

    // The bus is removed: the cabin goes, and the luggage with it.
    notify(
        &handle,
        "removed",
        json!({"place": "Depot", "id": BUS.to_string(), "marking_version": OUTER + 1,
               "running": false}),
    );
    update(&mut app);
    update(&mut app);
    assert_eq!(
        remote(&app).net_name(),
        Some("transit"),
        "the canvas went up"
    );
    assert_eq!(
        remote(&app).notice(),
        Some("inner net gone: its token was removed")
    );
    assert!(
        !matches!(
            remote(&app).inner_status(luggage_view),
            Some(InnerStatus::Live | InnerStatus::Opening)
        ),
        "the luggage went with its parent"
    );
    assert_eq!(remote(&app).inner_status(cabin_view), None);
}

#[test]
fn a_child_view_closes_when_its_own_token_goes() {
    let (mut app, handle) = live_city(2, 0);
    descend_into_racked_cabin(&mut app, &handle);
    let cabin_view = remote(&app).shown_inner().expect("the cabin's view");
    let luggage_view = remote_mut(&mut app)
        .open_inner_net(Some(cabin_view), RACKS, token(RACK), 0)
        .expect("the luggage opens");
    let (id, _) = one_view_read(&handle);
    respond(&handle, &id, luggage(1));
    update(&mut app);
    assert_eq!(
        remote(&app).inner_status(luggage_view),
        Some(InnerStatus::Live)
    );
    // The cabin's rack is removed: the luggage goes, the cabin stays.
    nested(
        &handle,
        CABIN,
        &path("Depot", BUS),
        "removed",
        json!({"place": "Racks", "id": RACK.to_string(), "marking_version": INNER + 1,
               "running": false}),
    );
    update(&mut app);
    assert_eq!(
        remote(&app).inner_status(luggage_view),
        Some(InnerStatus::Gone(
            "inner net gone: its token was removed".into()
        ))
    );
    assert_eq!(
        remote(&app).inner_status(cabin_view),
        Some(InnerStatus::Live)
    );
    assert_eq!(remote(&app).net_name(), Some("cabin"));
    remote_mut(&mut app).close_inner(luggage_view);
    assert_eq!(remote(&app).inner_status(luggage_view), None);
}

/// The city with the bus holding its cabin and a hold, `9`.
fn city_with_hold() -> Value {
    let mut state = city(2, 0);
    state["marking"]["places"]["Depot"]["tokens"][0]["nets"]
        .as_array_mut()
        .expect("the bus's nets")
        .push(json!({"name": "hold", "nested_id": "9", "path": [{"place": "Depot", "token": BUS.to_string(), "net": "hold"}],
                     "template": "Hold", "count": 4}));
    state
}

#[test]
fn a_tokens_other_nets_are_chosen_for_the_panel_and_descended_into() {
    let (mut app, handle) = scripted(Some("transit"));
    connect(
        &mut app,
        &handle,
        rust_describe(),
        python_load(1),
        city_with_hold(),
    );
    let nets = inner_nets(&mut app, DEPOT, token(BUS)).expect("the bus holds nets");
    assert_eq!(
        nets.iter().map(|net| net.name.as_str()).collect::<Vec<_>>(),
        ["cabin", "hold"]
    );
    assert_eq!(
        count_inside(&mut app, token(BUS)),
        Some(6),
        "both nets' tokens"
    );

    // The panel shows the first by default.
    app.world_mut().resource_mut::<SidePanel>().open = true;
    select(&mut app, bus_selected());
    update(&mut app);
    let (_, params) = one_view_read(&handle);
    assert_eq!(params, json!({"nested_id": CABIN}));
    // The inspector chooses the hold: the panel follows it.
    app.world_mut()
        .resource_mut::<SidePanel>()
        .choose(DEPOT, token(BUS), 1);
    update(&mut app);
    let (id, params) = one_view_read(&handle);
    assert_eq!(params, json!({"nested_id": "9"}));
    let hold_view = panel(&app).view().expect("the hold's view");
    assert_eq!(
        remote(&app)
            .inner_address(hold_view)
            .map(|a| a.name.as_str()),
        Some("hold")
    );

    // The hold, descended into by its number; the panel's view is held, so
    // the canvas switches once its state is in. There is no third.
    assert_eq!(
        remote(&app)
            .descend_net_blocker(DEPOT, token(BUS), 2)
            .as_deref(),
        Some("this token holds 2 nets, not 3")
    );
    assert!(remote_mut(&mut app).descend_net(DEPOT, token(BUS), 1));
    assert!(view_reads(&handle).is_empty(), "the panel's view is held");
    let mut hold = cabin(0);
    hold["net"] = json!("hold");
    hold["nested_id"] = json!("9");
    respond(&handle, &id, hold);
    update(&mut app);
    assert_eq!(remote(&app).net_name(), Some("hold"));
    assert_eq!(remote(&app).shown_inner(), Some(hold_view));
}

// ----- the stepping rule, in process -------------------------------------------------

/// A worker: one job in `Todo`, which `Work` moves to `Done`.
fn worker() -> Net {
    let mut b = NetBuilder::new();
    let todo = b.place::<u32>("Todo");
    let done = b.place::<u32>("Done");
    b.seed(todo, [1]);
    b.transition("Work", (TakeEdge(todo),), (done,), |n: u32| (n,));
    b.build().expect("the worker builds")
}

/// An office: `Inbox -Forward-> Outbox` with one letter waiting, and
/// `Desk`, a nested place holding one worker, under `rule`, or the default
/// when `None`. Its `Inbox`, `Outbox` and `Desk`.
fn office(rule: Option<Stepping>) -> (Net, PlaceId, PlaceId, PlaceId) {
    let mut b = NetBuilder::new();
    let inbox = b.place::<u32>("Inbox");
    let outbox = b.place::<u32>("Outbox");
    let desk = b.place_nested::<Net>("Desk");
    b.seed(inbox, [7]);
    b.seed(desk, [worker()]);
    if let Some(rule) = rule {
        b.stepping(desk, rule);
    }
    b.transition("Forward", (TakeEdge(inbox),), (outbox,), |n: u32| (n,));
    let net = b.build().expect("the office builds");
    (net, inbox.id(), outbox.id(), desk.id())
}

/// An app on `net` in process, bodies inline and moves instant.
fn in_process(net: Net) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(net))
        .insert_resource(petritype_bevy::Executor::Inline)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    app
}

/// How many jobs the worker at the front of `desk` has done.
fn jobs_done(app: &App, desk: PlaceId) -> usize {
    let net = &app.world().resource::<NetRes>().0;
    let token = net.tokens(desk).next().expect("a worker").0;
    let worker = net.nested(desk, token).expect("a nested place")[0].1;
    let done = worker.place_ref::<u32>("Done").expect("the Done place");
    worker.count(done.id())
}

/// Runs `mode` until the view goes idle by itself.
fn run_to_rest(app: &mut App, mode: petritype_bevy::RunMode, check: fn(&mut App)) {
    *app.world_mut().resource_mut::<petritype_bevy::RunMode>() = mode;
    for _ in 0..60 {
        app.update();
        check(app);
        if *app.world().resource::<petritype_bevy::RunMode>() == petritype_bevy::RunMode::Idle {
            return;
        }
    }
    panic!("{mode:?} never went idle");
}

#[test]
fn a_net_in_process_steps_by_each_places_stepping_rule() {
    use petritype_bevy::RunMode;
    // What the first step fires: the worker's job, or the letter. Inner
    // first, the default, puts the worker ahead; taking turns, the ring
    // starts at the office; outer first and passive leave the worker for
    // later, and passive for good.
    for (rule, inside_first, works) in [
        (None, true, true),
        (Some(Stepping::InnerFirst), true, true),
        (Some(Stepping::TakeTurns), false, true),
        (Some(Stepping::OuterFirst), false, true),
        (Some(Stepping::Passive), false, false),
    ] {
        let (net, inbox, outbox, desk) = office(rule);
        let mut app = in_process(net);
        update(&mut app);
        let stepping = read(&mut app, |view| view.places()[2].stepping);
        assert_eq!(stepping, Some(rule.unwrap_or_default()), "{rule:?}");

        step(&mut app);
        assert_eq!(jobs_done(&app, desk), usize::from(inside_first), "{rule:?}");
        assert_eq!(
            count_in(&mut app, outbox),
            usize::from(!inside_first),
            "{rule:?}"
        );

        // Repeat Step to the end, then Activate on a fresh office.
        run_to_rest(&mut app, RunMode::RepeatStep, assert_mirror_exact);
        assert_eq!(count_in(&mut app, inbox), 0, "{rule:?}");
        assert_eq!(count_in(&mut app, outbox), 1, "{rule:?}");
        assert_eq!(jobs_done(&app, desk), usize::from(works), "{rule:?}");

        let (net, _, outbox, desk) = office(rule);
        let mut app = in_process(net);
        update(&mut app);
        run_to_rest(&mut app, RunMode::Activate, assert_mirror_exact);
        assert_eq!(count_in(&mut app, outbox), 1, "{rule:?}");
        assert_eq!(jobs_done(&app, desk), usize::from(works), "{rule:?}");
    }
}
