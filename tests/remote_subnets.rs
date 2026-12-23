//! Subnet places over the wire, headless (DESIGN §3.12, protocol §12.7):
//! the wire shapes of a net with subnet places, read into the model a net
//! in process fills, and the rule by which the two views of a port are kept
//! level, each net's version moving by the value a notification gives for
//! it.
//!
//! The first tests play lines in the Python runner's shapes, by hand,
//! through a scripted transport: a firing launched and landed, a change of a port
//! told by either net, one notification carrying both versions, a gap, a
//! view opened late, a failure that puts a token back, a page and a query
//! that name a port by its pair. Their net, `dungeon`, is written for them
//! and served by no runner: shaped as the conformance net `levels`, a world
//! whose `Level 1` and `Level 2` are subnet places built from one template,
//! each with the ports `Lobby` and `Exit Hall` and its own `Arena`, but with
//! a transition of its own on each side, `Rest` and `Wait`, that passes a
//! hero back to the port it took them from, heroes that carry no
//! experience, and as many of them as a test needs. A hero at the `Door`
//! `Enter`s level 1's lobby, `Climb`s from its exit hall into level 2's
//! lobby, and `Leave`s level 2's exit hall for `Outside`; inside a level,
//! `Walk In` takes the hero from the lobby to the arena, `Fight` fights
//! there, and `Win` hands them to the exit hall. The levels mint their own
//! token ids, which equal the world's.
//!
//! The last ones drive the Rust runner's state machine in process over
//! `levels` itself, its own registry included by path.
//!
//! After every update the canvas's token entities must be the tokens of the
//! net it shows, its ports aside, whose tokens are their subnets'; and the
//! two views of every port must agree.

mod common;

use common::*;
use petritype_bevy::{
    Activities, InnerViewId, LayoutNode, PathStep, PlaceFlash, PlaceKind, PlaceLine, PlaceState,
    PlaceView, QueryMatch, SubnetFlash, ThumbnailPlugin, TokenValue,
};

// ----- the world, as the wire gives it -------------------------------------------

/// The world's places in the mirror's ids: its own, each subnet place with
/// the places it has for its ports right after it, as the core lists them.
const DOOR: PlaceId = PlaceId::new(0);
const LEVEL_1: PlaceId = PlaceId::new(1);
const LOBBY_1: PlaceId = PlaceId::new(2);
const EXIT_1: PlaceId = PlaceId::new(3);
const LEVEL_2: PlaceId = PlaceId::new(4);
const LOBBY_2: PlaceId = PlaceId::new(5);
const EXIT_2: PlaceId = PlaceId::new(6);
const ENTER: TransitionId = TransitionId::new(0);

/// A level's places, in its own ids.
const LOBBY: PlaceId = PlaceId::new(0);
const ARENA: PlaceId = PlaceId::new(1);
const EXIT_HALL: PlaceId = PlaceId::new(2);

/// The levels' nested ids.
const ONE: &str = "1";
const TWO: &str = "2";

/// A hero's label, as the Python runner writes it: its JSON.
fn label(name: &str, fought: bool) -> String {
    format!("{{\"name\":\"{name}\",\"fought\":{fought}}}")
}

/// A token entry of a hero.
fn hero(id: u64, name: &str, fought: bool) -> Value {
    json!({"id": id.to_string(), "label": label(name, fought)})
}

/// A place's marking: these tokens, all of them listed.
fn listed(tokens: &[Value]) -> Value {
    json!({"count": tokens.len(), "tokens": tokens})
}

/// A port entry of a subnet place's `ports`, and the same place in its
/// subnet's own topology.
fn hero_place(name: &str) -> Value {
    json!({"name": name, "type_name": "Hero", "serializable": true})
}

/// The world's topology (protocol §12.7): each level a subnet place with
/// its ports, and the arcs at a port naming it beside its subnet place.
/// `Rest` passes a hero in level 1's exit hall back there.
fn world_topology() -> Value {
    let level = |name: &str| {
        json!({"name": name, "type_name": "Level", "subnet": true, "stepping": "inner_first",
               "ports": [hero_place("Lobby"), hero_place("Exit Hall")]})
    };
    json!({
        "places": [hero_place("Door"), level("Level 1"), level("Level 2"), hero_place("Outside")],
        "transitions": [wire_transition("Enter"), wire_transition("Climb"),
                        wire_transition("Leave"), wire_transition("Rest")],
        "arcs": [
            {"name": "hero", "place": "Door", "transition": "Enter", "direction": "in",
             "does": "take"},
            {"name": "hero", "place": "Level 1", "port": "Exit Hall", "transition": "Climb",
             "direction": "in", "does": "take"},
            {"name": "hero", "place": "Level 2", "port": "Exit Hall", "transition": "Leave",
             "direction": "in", "does": "take"},
            {"name": "hero", "place": "Level 1", "port": "Lobby", "transition": "Enter",
             "direction": "out", "count": 1},
            {"name": "hero", "place": "Level 2", "port": "Lobby", "transition": "Climb",
             "direction": "out", "count": 1},
            {"name": "hero", "place": "Outside", "transition": "Leave", "direction": "out", "count": 1},
            {"name": "hero", "place": "Level 1", "port": "Exit Hall", "transition": "Rest",
             "direction": "in", "does": "take"},
            {"name": "hero", "place": "Level 1", "port": "Exit Hall", "transition": "Rest",
             "direction": "out", "count": 1},
        ],
        "tie_break": "first_declared",
    })
}

/// A subnet place's entry in the world's marking: its subnet, with its
/// marking stamp and the count inside, and its ports' tokens.
fn subnet_entry(
    (nested_id, stamp): (&str, u64),
    name: &str,
    inside: usize,
    lobby: &[Value],
    exit: &[Value],
) -> Value {
    json!({
        "subnet": {"nested_id": nested_id, "path": [{"place": name}], "template": "Level",
                   "marking_stamp": stamp, "count": inside},
        "ports": {"Lobby": listed(lobby), "Exit Hall": listed(exit)},
    })
}

/// The world at `version` with `marking`.
fn world(version: u64, marking: Value) -> Value {
    json!({
        "protocol_version": 4, "runtime": "python", "net": "dungeon", "generation": 1,
        "marking_stamp": version, "running": false, "running_stamp": 0,
        "topology": world_topology(),
        "transitions": {
            "Enter": wire_transition_state(true),
            "Climb": wire_transition_state(false),
            "Leave": wire_transition_state(false),
            "Rest": wire_transition_state(false),
        },
        "marking": {"places": marking},
        "progress": no_progress(),
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    })
}

/// The world as loaded: Ada at the door, both levels empty.
fn seeded() -> Value {
    world(
        0,
        json!({
            "Door": listed(&[hero(1, "Ada", false)]),
            "Level 1": subnet_entry((ONE, 0), "Level 1", 0, &[], &[]),
            "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
            "Outside": listed(&[]),
        }),
    )
}

/// A level's own state, `get_state {nested_id}` answered, at `version`,
/// its ports marked as such. `Wait` passes a hero in the lobby back there.
fn level(nested_id: &str, name: &str, version: u64, places: [&[Value]; 3]) -> Value {
    let port = |name: &str| {
        let mut place = hero_place(name);
        place["port"] = json!(true);
        place
    };
    json!({
        "protocol_version": 4, "runtime": "python", "net": name, "generation": 1,
        "marking_stamp": version, "running": false, "running_stamp": 0,
        "path": [{"place": name}], "nested_id": nested_id, "template": "Level",
        "topology": {
            "places": [port("Lobby"), hero_place("Arena"), port("Exit Hall")],
            "transitions": [wire_transition("Walk In"), wire_transition("Fight"),
                            wire_transition("Win"), wire_transition("Wait")],
            "arcs": [
                {"name": "hero", "place": "Lobby", "transition": "Walk In", "direction": "in",
                 "does": "take"},
                {"name": "hero", "place": "Arena", "transition": "Walk In", "direction": "out", "count": 1},
                {"name": "hero", "place": "Arena", "transition": "Fight", "direction": "in",
                 "does": "take"},
                {"name": "hero", "place": "Arena", "transition": "Fight", "direction": "out", "count": 1},
                {"name": "hero", "place": "Arena", "transition": "Win", "direction": "in",
                 "does": "take"},
                {"name": "hero", "place": "Exit Hall", "transition": "Win", "direction": "out", "count": 1},
                {"name": "hero", "place": "Lobby", "transition": "Wait", "direction": "in",
                 "does": "take"},
                {"name": "hero", "place": "Lobby", "transition": "Wait", "direction": "out", "count": 1},
            ],
            "tie_break": "first_declared",
        },
        "transitions": {},
        "marking": {"places": {
            "Lobby": listed(places[0]), "Arena": listed(places[1]), "Exit Hall": listed(places[2]),
        }},
        "progress": no_progress(),
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    })
}

/// An app live on the seeded world, and the handle playing the Python
/// runner.
fn live() -> (App, ScriptedHandle) {
    let (mut app, handle) = scripted(Some("dungeon"));
    connect(
        &mut app,
        &handle,
        json!({"protocol_version": 4, "runtime": "python", "runtime_version": "0.9.0",
               "nets": [{"name": "dungeon"}]}),
        json!({"status": "loaded", "generation": 1, "marking_stamp": 0, "running": false, "running_stamp": 0}),
        seeded(),
    );
    (app, handle)
}

/// Opens a view of the subnet of `place` beside the canvas, as the side
/// panel and a window do, and answers its `get_state` with `state`.
fn open(app: &mut App, handle: &ScriptedHandle, place: PlaceId, state: Value) -> InnerViewId {
    let id = app
        .world_mut()
        .resource_mut::<RemoteNet>()
        .open_subnet(None, place)
        .expect("a subnet place's view opens");
    let (request, params) = one_request(handle, "get_state");
    assert_eq!(
        params["nested_id"], state["nested_id"],
        "a subnet's view is addressed by its nested id"
    );
    respond(handle, &request, state);
    tick(app);
    id
}

/// The scripted runner says `method` with `params`.
fn says(handle: &ScriptedHandle, method: &str, params: Value) {
    notify(handle, method, params);
}

/// The world's `Enter` as its firing `firing`: Ada (1) taken from the
/// `Door` at the world's `version`, and landed in level 1's lobby, hero 1
/// there, at `version + 1`, level 1 then at `level`.
fn enter(handle: &ScriptedHandle, firing: u64, version: u64, level: u64) {
    says(
        handle,
        "launched",
        json!({"firing": firing, "transition": "Enter",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Door", "id": "1", "does": "take"}],
               "marking_stamp": version, "running": false, "running_stamp": 0}),
    );
    says(
        handle,
        "landed",
        json!({"firing": firing, "transition": "Enter",
               "produced": [{"arc": "hero", "place": "Level 1", "port": "Lobby", "id": "1",
                             "label": label("Ada", false)}],
               "duration_ms": 0.1, "subnet_marking_stamps": {"Level 1": level},
               "marking_stamp": version + 1, "running": false, "running_stamp": 0}),
    );
}

/// Level 1's `Walk In` as its first firing, launched and landed at once:
/// Ada (1) taken from the lobby, a port, the world then at `outer` and the
/// level at `level`, and landed in the arena as hero 3, the level at
/// `level + 1`.
fn walk_in(handle: &ScriptedHandle, outer: u64, level: u64) {
    inside(
        handle,
        ONE,
        "Level 1",
        outer,
        json!({"method": "launched", "params": {"firing": 1, "transition": "Walk In",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Lobby", "id": "1", "does": "take"}],
               "outer_marking_stamp": outer, "marking_stamp": level, "running": false, "running_stamp": 0}}),
    );
    inside(
        handle,
        ONE,
        "Level 1",
        outer,
        json!({"method": "landed", "params": {"firing": 1, "transition": "Walk In",
               "produced": [{"arc": "hero", "place": "Arena", "id": "3",
                             "label": label("Ada", false)}],
               "duration_ms": 0.1, "marking_stamp": level + 1, "running": false, "running_stamp": 0}}),
    );
}

/// The scripted runner says `event` happened in the level `nested_id`, the
/// world's version `outer` on the wrapper.
fn inside(handle: &ScriptedHandle, nested_id: &str, name: &str, outer: u64, event: Value) {
    notify(
        handle,
        "nested",
        json!({"path": [{"place": name}], "nested_id": nested_id, "event": event,
               "marking_stamp": outer, "running": false, "running_stamp": 0}),
    );
}

/// The tokens of the net the canvas shows, its ports aside, by place.
fn shown(app: &mut App) -> HashSet<(PlaceId, TokenId)> {
    read(app, |view| {
        view.places()
            .iter()
            .filter(|place| !matches!(place.kind, PlaceKind::Port(_)))
            .flat_map(|place| view.tokens(place.id).into_iter().map(|t| (place.id, t)))
            .collect()
    })
}

/// The canvas's token entities, by place.
fn drawn(app: &mut App) -> HashSet<(PlaceId, TokenId)> {
    let mut query = app
        .world_mut()
        .query_filtered::<&TokenView, Without<InPane>>();
    query
        .iter(app.world())
        .map(|view| (view.place, view.id))
        .collect()
}

/// One update, and the invariants: the canvas draws the tokens of the net
/// it shows and none of a port's, and the two views of every port agree.
#[track_caller]
fn tick(app: &mut App) {
    app.update();
    assert_eq!(drawn(app), shown(app), "the canvas's token entities");
    assert_ports_agree(app);
}

/// Every request since the last call: none must be a whole `get_state`,
/// which a change told would never need.
#[track_caller]
fn assert_no_refetch(handle: &ScriptedHandle) {
    let asked: Vec<(String, Value)> = take_requests(handle)
        .into_iter()
        .map(|(_, method, params)| (method, params))
        .collect();
    assert!(
        !asked.iter().any(|(method, _)| method == "get_state"),
        "nothing told needs a whole state: {asked:?}"
    );
}

fn count(app: &mut App, place: PlaceId) -> usize {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().count(place))
        .expect("the reader runs")
}

fn tokens(app: &mut App, place: PlaceId) -> Vec<TokenId> {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().tokens(place))
        .expect("the reader runs")
}

/// The count inside the subnet of `place`, as its box says it.
fn inside_count(app: &mut App, place: PlaceId) -> Option<usize> {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().subnet(place).map(|net| net.count))
        .expect("the reader runs")
}

/// What a view's net holds in `place`, and its version.
fn in_view(app: &App, view: InnerViewId, place: PlaceId) -> (Vec<TokenId>, u64) {
    let net = remote(app).inner_net_view(view).expect("a live view");
    (net.tokens(place), net.version())
}

/// The canvas entity of `place`.
fn entity_of(app: &App, place: PlaceId) -> Entity {
    app.world().resource::<ViewIndex>().places[&place]
}

fn flashes(app: &App, place: PlaceId) -> bool {
    app.world()
        .get::<SubnetFlash>(entity_of(app, place))
        .is_some()
}

fn lit(app: &App, place: PlaceId) -> Option<PlaceState> {
    let entity = entity_of(app, place);
    app.world()
        .get::<PlaceFlash>(entity)
        .and(app.world().get::<PlaceView>(entity))
        .map(|view| view.state)
}

/// Clears the flashes, so that the next check sees only what comes after.
fn clear_flashes(app: &mut App) {
    let entities: Vec<Entity> = app
        .world()
        .resource::<ViewIndex>()
        .places
        .values()
        .copied()
        .collect();
    for entity in entities {
        app.world_mut()
            .entity_mut(entity)
            .remove::<(SubnetFlash, PlaceFlash)>();
    }
}

// ----- the tests ---------------------------------------------------------------------

#[test]
fn a_subnet_place_reads_as_a_box_whose_ports_are_named_by_their_pairs() {
    let (mut app, handle) = live();
    tick(&mut app);
    let kinds: Vec<(String, PlaceKind)> = read(&mut app, |view| {
        view.places()
            .into_iter()
            .map(|place| (place.name, place.kind))
            .collect()
    });
    assert_eq!(
        kinds,
        [
            ("Door".to_string(), PlaceKind::Ordinary),
            ("Level 1".to_string(), PlaceKind::Subnet),
            ("Lobby".to_string(), PlaceKind::Port(LEVEL_1)),
            ("Exit Hall".to_string(), PlaceKind::Port(LEVEL_1)),
            ("Level 2".to_string(), PlaceKind::Subnet),
            ("Lobby".to_string(), PlaceKind::Port(LEVEL_2)),
            ("Exit Hall".to_string(), PlaceKind::Port(LEVEL_2)),
            ("Outside".to_string(), PlaceKind::Ordinary),
        ],
        "the ports of two subnet places from one template, apart by their pairs"
    );
    // The arcs end at the ports' places.
    use petritype_bevy::ArcSummary;
    let arcs = read(&mut app, |view| view.arcs());
    assert!(arcs.contains(&ArcSummary::Output {
        name: "hero".into(),
        transition: ENTER,
        place: LOBBY_1,
        count: petritype::OutputCount::ONE,
        passes_on: None,
    }));
    assert!(arcs.iter().any(|arc| matches!(arc,
        ArcSummary::Input { place, transition, .. } if *place == EXIT_2 && *transition == TransitionId::new(2))));
    // The box's subnet, addressed by its nested id; its rule and template.
    let subnet = read(&mut app, |view| view.subnet(LEVEL_2)).expect("a subnet");
    assert_eq!(
        (
            subnet.name.as_str(),
            subnet.nested_id.as_str(),
            subnet.template.as_deref(),
            subnet.count
        ),
        ("Level 2", TWO, Some("Level"), 0)
    );
    assert_eq!(subnet.path, Some(vec![PathStep::subnet("Level 2")]));
    let summary = read(&mut app, |view| view.place(LEVEL_1)).expect("a summary");
    assert_eq!(
        (summary.stepping, summary.type_name.as_str(), summary.count),
        (Some(petritype::Stepping::InnerFirst), "Level", 0)
    );
    assert_eq!(
        read(&mut app, |view| view.ports(LEVEL_1)),
        [LOBBY_1, EXIT_1]
    );
    assert!(remote(&app).knows_every_token(), "every token listed");
    assert_no_refetch(&handle);
}

/// The lines the Python runner writes for `Enter` and level 1's `Walk In`
/// (protocol §12.7's example): the world's firing into the port tells both
/// versions, the level's firing out of it tells the world's beside its own,
/// on the event and on the wrapper. Each net's mirror moves to the value
/// given for it, neither sees a gap, and neither asks for a whole state.
#[test]
fn a_change_of_a_port_told_by_either_net_reaches_both_views_at_the_versions_given() {
    let (mut app, handle) = live();
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 0, [&[], &[], &[]]),
    );
    assert_eq!(
        remote(&app).inner_breadcrumb(view).as_deref(),
        Some("dungeon > Level 1")
    );
    let level_net = remote(&app).inner_net_view(view).expect("live");
    let kinds: Vec<bool> = level_net.places().iter().map(|place| place.port).collect();
    assert_eq!(kinds, [true, false, true], "the ports, seen from inside");

    // `Enter`, told by the world in two pieces.
    says(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Enter",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Door", "id": "1", "does": "take"}],
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    says(
        &handle,
        "landed",
        json!({"firing": 1, "transition": "Enter",
               "produced": [{"arc": "hero", "place": "Level 1", "port": "Lobby", "id": "1",
                             "label": label("Ada", false)}],
               "duration_ms": 0.5, "subnet_marking_stamps": {"Level 1": 1},
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    inside(
        &handle,
        ONE,
        "Level 1",
        2,
        json!({"method": "enabled", "params": {"transitions": {"Walk In": {
                                                     "enabling_degree": 1,
                                                     "waiting_for_free_token": false,
                                                     "firable": true, "waiting_for_thread": false}},
                                                 "marking_stamp": 1, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(remote(&app).marking_stamp(), 2);
    assert_eq!(
        tokens(&mut app, LOBBY_1),
        [token(1)],
        "the world's view of the lobby"
    );
    assert_eq!(count(&mut app, DOOR), 0);
    assert_eq!(
        in_view(&app, view, LOBBY),
        (vec![token(1)], 1),
        "the level's, at its version"
    );
    assert_eq!(
        inside_count(&mut app, LEVEL_1),
        Some(1),
        "the box counts the hero inside"
    );
    let touch = remote(&app).outer_touch(view).expect("touched from above");
    assert_eq!(
        (touch.transition.as_deref(), &touch.places[..]),
        (Some("Enter"), &[LOBBY][..]),
        "the world's firing, at the lobby"
    );
    assert_no_refetch(&handle);

    // `Walk In`, told by the level: its version and the world's.
    clear_flashes(&mut app);
    inside(
        &handle,
        ONE,
        "Level 1",
        3,
        json!({"method": "launched", "params": {"firing": 1, "transition": "Walk In",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Lobby", "id": "1", "does": "take"}],
               "outer_marking_stamp": 3, "marking_stamp": 2, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(
        remote(&app).marking_stamp(),
        3,
        "the world moved by the value told"
    );
    assert!(tokens(&mut app, LOBBY_1).is_empty());
    assert_eq!(in_view(&app, view, LOBBY), (vec![], 2));
    assert!(flashes(&app, LEVEL_1), "a firing inside flashes the box");
    assert!(!flashes(&app, LEVEL_2));
    assert_eq!(
        lit(&app, LOBBY_1),
        Some(PlaceState::InputSelected),
        "the port it took from"
    );
    inside(
        &handle,
        ONE,
        "Level 1",
        3,
        json!({"method": "landed", "params": {"firing": 1, "transition": "Walk In",
               "produced": [{"arc": "hero", "place": "Arena", "id": "2",
                             "label": label("Ada", false)}],
               "duration_ms": 0.3, "marking_stamp": 3, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(
        remote(&app).marking_stamp(),
        3,
        "no port changed: the world stays"
    );
    assert_eq!(in_view(&app, view, ARENA), (vec![token(2)], 3));
    assert_eq!(inside_count(&mut app, LEVEL_1), Some(1));
    assert_eq!(phase(&app), Phase::Live);
    assert_no_refetch(&handle);
}

/// A caller's replace of a hero in a port, told by the world, changes the
/// level's own token: the full value the level's view read of it is
/// forgotten as the change is heard, and read again by its nested id.
#[test]
fn a_ports_token_replaced_from_the_world_is_read_again_in_the_levels_view() {
    let (mut app, handle) = live();
    enter(&handle, 1, 1, 1);
    tick(&mut app);
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 1, [&[hero(1, "Ada", false)], &[], &[]]),
    );
    let value = |app: &App| {
        remote(app)
            .inner_net_view(view)
            .expect("live")
            .token_value(token(1))
            .cloned()
    };
    let ada = |fought: bool| {
        json!({"id": "1", "place": "Lobby", "type_name": "Hero",
               "marking_stamp": 1 + u64::from(fought), "running": false, "running_stamp": 0, "kind": "json",
               "value": {"name": "Ada", "fought": fought}, "nested_id": ONE})
    };
    let read = |app: &mut App, handle: &ScriptedHandle| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .fetch_inner_token(view, token(1));
        let (id, params) = one_request(handle, "get_token");
        assert_eq!(params, json!({"id": "1", "nested_id": ONE}));
        id
    };
    let id = read(&mut app, &handle);
    respond(&handle, &id, ada(false));
    tick(&mut app);
    assert_eq!(
        value(&app),
        Some(TokenValue::Json(json!({"name": "Ada", "fought": false})))
    );

    // The world replaces Ada in level 1's lobby.
    says(
        &handle,
        "mutated",
        json!({"place": "Level 1", "port": "Lobby", "id": "1", "label": label("Ada", true),
               "subnet_marking_stamps": {"Level 1": 2},
               "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(in_view(&app, view, LOBBY), (vec![token(1)], 2));
    assert_eq!(value(&app), None, "the value from before the change");
    let id = read(&mut app, &handle);
    respond(&handle, &id, ada(true));
    tick(&mut app);
    assert_eq!(
        value(&app),
        Some(TokenValue::Json(json!({"name": "Ada", "fought": true})))
    );
    assert_no_refetch(&handle);
}

/// A firing wholly inside a level touches no port: only the level's
/// version moves, and the box still flashes and lights its thumbnail cell.
#[test]
fn a_firing_wholly_inside_moves_the_level_alone_and_flashes_the_box() {
    let (transport, handle) = ScriptedTransport::new();
    let mut app = headless(RemoteNet::connect(transport, Some("dungeon"), json!({})));
    app.add_plugins(ThumbnailPlugin);
    let arena = [hero(2, "Ada", false)];
    let state = world(
        3,
        json!({
            "Door": listed(&[]),
            "Level 1": subnet_entry((ONE, 3), "Level 1", 1, &[], &[]),
            "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
            "Outside": listed(&[]),
        }),
    );
    connect(
        &mut app,
        &handle,
        json!({"protocol_version": 4, "runtime": "python", "runtime_version": "0.9.0",
               "nets": [{"name": "dungeon"}]}),
        json!({"status": "loaded", "generation": 1, "marking_stamp": 3, "running": false, "running_stamp": 0}),
        state,
    );
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 3, [&[], &arena, &[]]),
    );
    tick(&mut app);
    let before = activity_level(&app, LEVEL_1);
    inside(
        &handle,
        ONE,
        "Level 1",
        3,
        json!({"method": "launched", "params": {"firing": 1, "transition": "Fight",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Arena", "id": "2", "does": "take"}],
               "marking_stamp": 4, "running": false, "running_stamp": 0}}),
    );
    inside(
        &handle,
        ONE,
        "Level 1",
        3,
        json!({"method": "landed", "params": {"firing": 1, "transition": "Fight",
               "produced": [{"arc": "hero", "place": "Arena", "id": "3",
                             "label": label("Ada", true)}],
               "duration_ms": 0.1, "marking_stamp": 5, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(remote(&app).marking_stamp(), 3);
    assert_eq!(in_view(&app, view, ARENA), (vec![token(3)], 5));
    assert!(flashes(&app, LEVEL_1));
    assert!(
        lit(&app, LOBBY_1).is_none() && lit(&app, EXIT_1).is_none(),
        "no port touched"
    );
    assert!(
        activity_level(&app, LEVEL_1) > before,
        "the box's one cell is lit by what happens inside"
    );
    assert_eq!(inside_count(&mut app, LEVEL_1), Some(1));
    assert_no_refetch(&handle);
}

/// How lit the thumbnail's cell of `place` is in the canvas's model.
fn activity_level(app: &App, place: PlaceId) -> f32 {
    app.world()
        .resource::<Activities>()
        .canvas()
        .map_or(0.0, |shown| shown.activity().glow(LayoutNode::Place(place)))
}

/// `Climb`, launched and landed at once: its launch takes from level 1's
/// exit hall and carries level 1's version, its landing puts into level 2's
/// lobby and carries level 2's; each level's view takes its own half.
#[test]
fn one_firing_from_one_subnets_port_into_anothers_moves_both_levels() {
    let (mut app, handle) = live();
    // Ada in level 1's exit hall.
    let state = world(
        4,
        json!({
            "Door": listed(&[]),
            "Level 1": subnet_entry((ONE, 7), "Level 1", 1, &[], &[hero(4, "Ada", true)]),
            "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
            "Outside": listed(&[]),
        }),
    );
    says(
        &handle,
        "reloaded",
        json!({"generation": 1, "reason": "resync",
                                     "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    let (request, _) = one_request(&handle, "get_state");
    respond(&handle, &request, state);
    tick(&mut app);
    let one = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 7, [&[], &[], &[hero(4, "Ada", true)]]),
    );
    let two = open(
        &mut app,
        &handle,
        LEVEL_2,
        level(TWO, "Level 2", 0, [&[], &[], &[]]),
    );
    clear_flashes(&mut app);
    says(
        &handle,
        "launched",
        json!({"firing": 2, "transition": "Climb",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4",
                           "does": "take"}],
               "subnet_marking_stamps": {"Level 1": 8}, "marking_stamp": 5,
               "running": false, "running_stamp": 0}),
    );
    says(
        &handle,
        "landed",
        json!({"firing": 2, "transition": "Climb",
               "produced": [{"arc": "hero", "place": "Level 2", "port": "Lobby", "id": "1",
                             "label": label("Ada", true)}],
               "duration_ms": 0.2, "subnet_marking_stamps": {"Level 2": 1},
               "marking_stamp": 6, "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(remote(&app).marking_stamp(), 6);
    assert_eq!(in_view(&app, one, EXIT_HALL), (vec![], 8));
    assert_eq!(in_view(&app, two, LOBBY), (vec![token(1)], 1));
    assert_eq!(
        (
            inside_count(&mut app, LEVEL_1),
            inside_count(&mut app, LEVEL_2)
        ),
        (Some(0), Some(1))
    );
    assert!(tokens(&mut app, EXIT_1).is_empty());
    assert_eq!(tokens(&mut app, LOBBY_2), [token(1)]);
    assert!(
        !flashes(&app, LEVEL_1) && !flashes(&app, LEVEL_2),
        "a firing of the world is no firing inside"
    );
    assert_eq!(assert_ports_agree(&mut app), 2, "both levels compared");
    assert_no_refetch(&handle);
}

/// A world one level deeper (protocol §12.7, "one notification may carry
/// both"): `Level 1` holds a subnet place `Floor` whose port is `Stairs`,
/// and the level's own `Go Up` takes a hero from the level's port `Hall`
/// and the guide waiting at the floor's port, and puts the hero there. Its
/// launch, in a `nested` line as the Rust runner tells an inner firing,
/// carries the world's version and the floor's beside the level's; its
/// landing the floor's and the level's. Each net moves by the value given
/// for it.
#[test]
fn one_notification_carrying_both_versions_moves_the_three_nets_it_touches() {
    let (mut app, handle) = scripted(Some("tower"));
    let tower = json!({
        "protocol_version": 4, "runtime": "rust", "net": "tower", "generation": 1,
        "marking_stamp": 1, "running": false, "running_stamp": 0,
        "topology": {
            "places": [{"name": "Level 1", "type_name": "Level", "subnet": true,
                        "stepping": "inner_first", "ports": [hero_place("Hall")]}],
            "transitions": [],
            "arcs": [],
            "tie_break": "first_declared",
        },
        "transitions": {},
        "marking": {"places": {"Level 1": {
            "subnet": {"nested_id": "5", "path": [{"place": "Level 1"}], "template": "Level",
                       "marking_stamp": 10, "count": 1},
            "ports": {"Hall": listed(&[hero(1, "Ada", false)])}}}},
        "progress": no_progress(),
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    });
    connect(
        &mut app,
        &handle,
        json!({"protocol_version": 4, "runtime": "rust", "runtime_version": "0.1.0",
               "nets": [{"name": "tower"}]}),
        json!({"status": "loaded", "generation": 1, "marking_stamp": 1, "running": false, "running_stamp": 0}),
        tower,
    );
    let mut hall = hero_place("Hall");
    hall["port"] = json!(true);
    let level_1 = json!({
        "protocol_version": 4, "runtime": "rust", "net": "Level 1", "generation": 1,
        "marking_stamp": 10, "running": false, "running_stamp": 0,
        "path": [{"place": "Level 1"}], "nested_id": "5",
        "topology": {
            "places": [hall, {"name": "Floor", "type_name": "", "subnet": true,
                              "stepping": "inner_first", "ports": [hero_place("Stairs")]}],
            "transitions": [wire_transition("Go Up")],
            "arcs": [
                {"name": "hall", "place": "Hall", "transition": "Go Up", "direction": "in",
                 "does": "take"},
                {"name": "guide", "place": "Floor", "port": "Stairs", "transition": "Go Up",
                 "direction": "in", "does": "take"},
                {"name": "stairs", "place": "Floor", "port": "Stairs", "transition": "Go Up",
                 "direction": "out", "count": 1},
            ],
            "tie_break": "first_declared",
        },
        "transitions": {},
        "marking": {"places": {
            "Hall": listed(&[hero(1, "Ada", false)]),
            "Floor": {"subnet": {"nested_id": "6", "path": [{"place": "Level 1"}, {"place": "Floor"}],
                                 "marking_stamp": 20, "count": 1},
                      "ports": {"Stairs": listed(&[hero(7, "Guide", false)])}},
        }},
        "progress": no_progress(),
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    });
    let level = open(&mut app, &handle, LEVEL_1_OF_TOWER, level_1);
    let floor = app
        .world_mut()
        .resource_mut::<RemoteNet>()
        .open_subnet(Some(level), PlaceId::new(1))
        .expect("the floor's view opens from the level's");
    let (request, params) = one_request(&handle, "get_state");
    assert_eq!(params["nested_id"], json!("6"));
    let mut stairs = hero_place("Stairs");
    stairs["port"] = json!(true);
    respond(
        &handle,
        &request,
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "Floor", "generation": 1,
            "marking_stamp": 20, "running": false, "running_stamp": 0,
            "path": [{"place": "Level 1"}, {"place": "Floor"}], "nested_id": "6",
            "topology": {
                "places": [stairs],
                "transitions": [wire_transition("Rise")],
                "arcs": [{"name": "stairs", "place": "Stairs", "transition": "Rise",
                          "direction": "in", "does": "take"}],
                "tie_break": "first_declared",
            },
            "transitions": {},
            "marking": {"places": {"Stairs": listed(&[hero(7, "Guide", false)])}},
            "progress": no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }),
    );
    tick(&mut app);
    assert_eq!(
        remote(&app).inner_breadcrumb(floor).as_deref(),
        Some("tower > Level 1 > Floor")
    );
    clear_flashes(&mut app);

    inside(
        &handle,
        "5",
        "Level 1",
        2,
        json!({"method": "launched", "params": {"firing": 1, "transition": "Go Up",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hall", "place": "Hall", "id": "1", "does": "take"},
                          {"arc": "guide", "place": "Floor", "port": "Stairs", "id": "7",
                           "does": "take"}],
               "outer_marking_stamp": 2, "subnet_marking_stamps": {"Floor": 21},
               "marking_stamp": 11, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(remote(&app).marking_stamp(), 2, "the tower");
    assert!(
        tokens(&mut app, PlaceId::new(1)).is_empty(),
        "the tower's view of the hall"
    );
    assert_eq!(
        in_view(&app, level, PlaceId::new(0)),
        (vec![], 11),
        "the level's hall"
    );
    assert_eq!(
        in_view(&app, level, PlaceId::new(2)),
        (vec![], 11),
        "the level's view of the stairs"
    );
    assert_eq!(
        in_view(&app, floor, PlaceId::new(0)),
        (vec![], 21),
        "the floor's"
    );
    inside(
        &handle,
        "5",
        "Level 1",
        2,
        json!({"method": "landed", "params": {"firing": 1, "transition": "Go Up",
               "produced": [{"arc": "stairs", "place": "Floor", "port": "Stairs", "id": "1",
                             "label": label("Ada", false)}],
               "duration_ms": 0.1, "subnet_marking_stamps": {"Floor": 22},
               "marking_stamp": 12, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(remote(&app).marking_stamp(), 2, "the tower, untouched");
    assert_eq!(
        in_view(&app, level, PlaceId::new(0)),
        (vec![], 12),
        "the level's hall"
    );
    assert_eq!(
        in_view(&app, level, PlaceId::new(2)),
        (vec![token(1)], 12),
        "the level's view of the stairs"
    );
    assert_eq!(
        in_view(&app, floor, PlaceId::new(0)),
        (vec![token(1)], 22),
        "the floor's"
    );
    assert!(flashes(&app, LEVEL_1_OF_TOWER), "the level fired");
    assert_eq!(
        inside_count(&mut app, LEVEL_1_OF_TOWER),
        Some(0),
        "the hero is the floor's"
    );
    let floor_count = remote(&app)
        .inner_net_view(level)
        .and_then(|net| net.subnet(PlaceId::new(1)))
        .map(|net| net.count);
    assert_eq!(floor_count, Some(1), "and counted in the floor's box");
    assert_eq!(
        assert_ports_agree(&mut app),
        2,
        "the tower's level and the level's floor"
    );
    assert_no_refetch(&handle);

    // Deeper inside: a switch in the floor is no firing, and the floor's
    // own firing out of its port flashes the level's box in the tower, the
    // level moving by the value given for it and the tower not at all.
    clear_flashes(&mut app);
    let floor_says = |event: Value| {
        notify(
            &handle,
            "nested",
            json!({"path": [{"place": "Level 1"}, {"place": "Floor"}], "nested_id": "6",
                   "event": event, "marking_stamp": 2, "running": false, "running_stamp": 0}),
        );
    };
    floor_says(
        json!({"method": "switched", "params": {"transition": "Rise", "switched_on": true,
                                                       "marking_stamp": 23,
                                                       "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert!(!flashes(&app, LEVEL_1_OF_TOWER), "a switch is no firing");
    floor_says(
        json!({"method": "launched", "params": {"firing": 1, "transition": "Rise",
                      "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "stairs", "place": "Stairs", "id": "1",
                                  "does": "take"}],
                      "outer_marking_stamp": 13, "marking_stamp": 24, "running": false, "running_stamp": 0}}),
    );
    floor_says(
        json!({"method": "landed", "params": {"firing": 1, "transition": "Rise",
                      "produced": [], "duration_ms": 0.1,
                      "marking_stamp": 25, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert!(flashes(&app, LEVEL_1_OF_TOWER), "a firing deeper inside");
    assert_eq!(
        remote(&app).marking_stamp(),
        2,
        "the tower does not see the floor's port"
    );
    assert_eq!(in_view(&app, level, PlaceId::new(2)), (vec![], 13));
    assert_eq!(in_view(&app, floor, PlaceId::new(0)), (vec![], 25));
    assert_eq!(assert_ports_agree(&mut app), 2);
    assert_no_refetch(&handle);
}

/// The tower's one subnet place.
const LEVEL_1_OF_TOWER: PlaceId = PlaceId::new(0);

/// A view opened late reads its state at its own version, the changes told
/// before it opened already in it, and follows from there; one told while
/// its state is on its way is in that state too (protocol §4.1).
#[test]
fn a_view_opened_late_reads_its_state_at_its_own_version_and_follows() {
    let (mut app, handle) = live();
    // `Enter`, with no view of the level open: the world alone keeps it.
    enter(&handle, 1, 1, 1);
    tick(&mut app);
    assert_eq!(tokens(&mut app, LOBBY_1), [token(1)]);
    // Opened now: its state is asked, and a change told meanwhile waits for
    // it, already in it.
    let view = app
        .world_mut()
        .resource_mut::<RemoteNet>()
        .open_subnet(None, LEVEL_1)
        .expect("opens");
    let (request, _) = one_request(&handle, "get_state");
    says(
        &handle,
        "added",
        json!({"place": "Level 1", "port": "Lobby", "id": "2", "label": label("Bram", false),
               "subnet_marking_stamps": {"Level 1": 2}, "marking_stamp": 3,
               "running": false, "running_stamp": 0}),
    );
    respond(
        &handle,
        &request,
        level(
            ONE,
            "Level 1",
            2,
            [&[hero(1, "Ada", false), hero(2, "Bram", false)], &[], &[]],
        ),
    );
    tick(&mut app);
    assert_eq!(in_view(&app, view, LOBBY), (vec![token(1), token(2)], 2));
    assert_eq!(tokens(&mut app, LOBBY_1), [token(1), token(2)]);
    assert_eq!(inside_count(&mut app, LEVEL_1), Some(2));
    // And follows from there.
    walk_in(&handle, 4, 3);
    tick(&mut app);
    assert_eq!(in_view(&app, view, LOBBY), (vec![token(2)], 4));
    assert_eq!(in_view(&app, view, ARENA), (vec![token(3)], 4));
    assert_eq!(tokens(&mut app, LOBBY_1), [token(2)]);
    assert_eq!(remote(&app).marking_stamp(), 4);
    assert_no_refetch(&handle);
}

/// A value beyond the next for one net is a gap in that net alone: the
/// level's view, told a version it skipped, reads its state again, and the
/// world, told one by the level, reads its own.
#[test]
fn a_skipped_version_is_a_gap_in_that_net_alone() {
    let (mut app, handle) = live();
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 0, [&[], &[], &[]]),
    );
    enter(&handle, 1, 1, 2);
    // The level's view waits for its state, and until it comes the two
    // views of the lobby may differ.
    app.update();
    let asked = take_requests(&handle);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), &asked[0].2["nested_id"]),
        ("get_state", &json!(ONE)),
        "the level's view alone"
    );
    assert_eq!(remote(&app).marking_stamp(), 2, "the world applied it");
    respond(
        &handle,
        &asked[0].0,
        level(ONE, "Level 1", 2, [&[hero(1, "Ada", false)], &[], &[]]),
    );
    tick(&mut app);
    assert_eq!(in_view(&app, view, LOBBY), (vec![token(1)], 2));

    // The world told a version it skipped, by the level.
    walk_in(&handle, 5, 3);
    app.update();
    let asked = take_requests(&handle);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), asked[0].2.get("nested_id")),
        ("get_state", None),
        "the world alone"
    );
    assert_eq!(phase(&app), Phase::Syncing);
    assert_eq!(
        in_view(&app, view, ARENA),
        (vec![token(3)], 4),
        "the level applied it"
    );
    respond(
        &handle,
        &asked[0].0,
        world(
            5,
            json!({
                "Door": listed(&[]),
                "Level 1": subnet_entry((ONE, 4), "Level 1", 1, &[], &[]),
                "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
                "Outside": listed(&[]),
            }),
        ),
    );
    tick(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        assert_ports_agree(&mut app),
        1,
        "level again after the world's read"
    );
}

/// A failed firing of the world that took from a port puts the token back
/// where it stood, with the id it had, in both views; the level's view gets
/// its label from the world's mirror, which kept it.
#[test]
fn a_failed_outer_firing_puts_a_ports_token_back_in_both_views() {
    let (mut app, handle) = live();
    let state = world(
        4,
        json!({
            "Door": listed(&[]),
            "Level 1": subnet_entry((ONE, 7), "Level 1", 2, &[], &[hero(4, "Ada", true), hero(5, "Bram", true)]),
            "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
            "Outside": listed(&[]),
        }),
    );
    says(
        &handle,
        "reloaded",
        json!({"generation": 1, "reason": "resync",
                                     "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    let (request, _) = one_request(&handle, "get_state");
    respond(&handle, &request, state);
    tick(&mut app);
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(
            ONE,
            "Level 1",
            7,
            [&[], &[], &[hero(4, "Ada", true), hero(5, "Bram", true)]],
        ),
    );
    says(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Climb",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4",
                           "does": "take"}],
               "subnet_marking_stamps": {"Level 1": 8}, "marking_stamp": 5,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(in_view(&app, view, EXIT_HALL), (vec![token(5)], 8));
    assert_eq!(inside_count(&mut app, LEVEL_1), Some(1));
    says(
        &handle,
        "failed",
        json!({"firing": 1, "transition": "Climb", "kind": "transition_function", "error": "ValueError: no",
               "put_back": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4"}],
               "subnet_marking_stamps": {"Level 1": 9}, "marking_stamp": 6,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(
        tokens(&mut app, EXIT_1),
        [token(4), token(5)],
        "where it stood"
    );
    assert_eq!(
        in_view(&app, view, EXIT_HALL),
        (vec![token(4), token(5)], 9)
    );
    let label_inside = remote(&app)
        .inner_net_view(view)
        .and_then(|net| net.label(EXIT_HALL, token(4)));
    assert_eq!(label_inside, Some(label("Ada", true)));
    assert_eq!(inside_count(&mut app, LEVEL_1), Some(2));
    assert_no_refetch(&handle);
}

/// A port's tokens out of their order of arrival by id: Exit Hall holds
/// Bram (5), then Ada (4), then Cy (6). A firing on either side of the port
/// that takes Ada and fails puts her back between Bram and Cy in both
/// views, where her id would not put her: the world's own `Climb` from the
/// slot its mirror kept, the level's view after the token the world's
/// mirror has before her; and the level's own `Walk In` from its lobby,
/// the other way round.
#[test]
fn a_failure_at_a_port_puts_the_token_back_in_its_slot_in_both_views_whatever_its_id() {
    let (mut app, handle) = live();
    let exit = [
        hero(5, "Bram", true),
        hero(4, "Ada", true),
        hero(6, "Cy", true),
    ];
    let lobby = [hero(8, "Dee", false), hero(7, "Eve", false)];
    let state = world(
        4,
        json!({
            "Door": listed(&[]),
            "Level 1": subnet_entry((ONE, 7), "Level 1", 5, &lobby, &exit),
            "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
            "Outside": listed(&[]),
        }),
    );
    says(
        &handle,
        "reloaded",
        json!({"generation": 1, "reason": "resync", "marking_stamp": 4,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    let (request, _) = one_request(&handle, "get_state");
    respond(&handle, &request, state);
    tick(&mut app);
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 7, [&lobby, &[], &exit]),
    );
    let in_order = [token(5), token(4), token(6)];
    assert_eq!(tokens(&mut app, EXIT_1), in_order);
    assert_eq!(in_view(&app, view, EXIT_HALL), (in_order.to_vec(), 7));

    // The world's firing.
    says(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Climb",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4",
                           "does": "take"}],
               "subnet_marking_stamps": {"Level 1": 8}, "marking_stamp": 5,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(tokens(&mut app, EXIT_1), [token(5), token(6)]);
    assert_eq!(
        in_view(&app, view, EXIT_HALL),
        (vec![token(5), token(6)], 8)
    );
    says(
        &handle,
        "failed",
        json!({"firing": 1, "transition": "Climb", "kind": "transition_function", "error": "ValueError: no",
               "put_back": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4"}],
               "subnet_marking_stamps": {"Level 1": 9}, "marking_stamp": 6,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(tokens(&mut app, EXIT_1), in_order, "the world's view");
    assert_eq!(
        in_view(&app, view, EXIT_HALL),
        (in_order.to_vec(), 9),
        "the level's"
    );

    // The level's own firing, from its lobby: Eve (7) behind Dee (8).
    inside(
        &handle,
        ONE,
        "Level 1",
        7,
        json!({"method": "launched", "params": {"firing": 1, "transition": "Walk In",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Lobby", "id": "7", "does": "take"}],
               "outer_marking_stamp": 7, "marking_stamp": 10, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(tokens(&mut app, LOBBY_1), [token(8)]);
    inside(
        &handle,
        ONE,
        "Level 1",
        8,
        json!({"method": "failed", "params": {"firing": 1, "transition": "Walk In",
               "kind": "transition_function", "error": "no",
               "put_back": [{"arc": "hero", "place": "Lobby", "id": "7"}],
               "outer_marking_stamp": 8, "marking_stamp": 11, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(
        in_view(&app, view, LOBBY),
        (vec![token(8), token(7)], 11),
        "the level's view"
    );
    assert_eq!(
        tokens(&mut app, LOBBY_1),
        [token(8), token(7)],
        "the world's"
    );
    assert_no_refetch(&handle);
}

/// A token passed on back to the port it was taken from stands where it
/// stood in both views, since it never left: Ada (4) between Bram (5) and
/// Cy (6) after the world's `Rest`, launched then landed in a later frame,
/// and Dee (8) in front of Eve (7) after the level's own `Wait`, launched
/// and landed in one frame. The view that did not see the firing puts the
/// token after the one the other view has before it.
#[test]
fn a_token_passed_back_to_its_port_stands_where_it_stood_in_both_views() {
    let (mut app, handle) = live();
    let exit = [
        hero(5, "Bram", true),
        hero(4, "Ada", true),
        hero(6, "Cy", true),
    ];
    let lobby = [hero(8, "Dee", false), hero(7, "Eve", false)];
    let state = world(
        4,
        json!({
            "Door": listed(&[]),
            "Level 1": subnet_entry((ONE, 7), "Level 1", 5, &lobby, &exit),
            "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
            "Outside": listed(&[]),
        }),
    );
    says(
        &handle,
        "reloaded",
        json!({"generation": 1, "reason": "resync", "marking_stamp": 4,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    let (request, _) = one_request(&handle, "get_state");
    respond(&handle, &request, state);
    tick(&mut app);
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 7, [&lobby, &[], &exit]),
    );
    let in_order = [token(5), token(4), token(6)];

    // The world's firing, in two pieces.
    says(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Rest",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4",
                           "does": "take"}],
               "subnet_marking_stamps": {"Level 1": 8}, "marking_stamp": 5,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(tokens(&mut app, EXIT_1), [token(5), token(6)]);
    says(
        &handle,
        "landed",
        json!({"firing": 1, "transition": "Rest",
               "produced": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4",
                             "label": label("Ada", true)}],
               "duration_ms": 0.1, "subnet_marking_stamps": {"Level 1": 9},
               "marking_stamp": 6, "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(tokens(&mut app, EXIT_1), in_order, "the world's view");
    assert_eq!(
        in_view(&app, view, EXIT_HALL),
        (in_order.to_vec(), 9),
        "the level's"
    );

    // The level's own firing, launched and landed at once.
    inside(
        &handle,
        ONE,
        "Level 1",
        7,
        json!({"method": "launched", "params": {"firing": 1, "transition": "Wait",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Lobby", "id": "8", "does": "take"}],
               "outer_marking_stamp": 7, "marking_stamp": 10, "running": false, "running_stamp": 0}}),
    );
    inside(
        &handle,
        ONE,
        "Level 1",
        8,
        json!({"method": "landed", "params": {"firing": 1, "transition": "Wait",
               "produced": [{"arc": "hero", "place": "Lobby", "id": "8",
                             "label": label("Dee", false)}],
               "duration_ms": 0.1, "outer_marking_stamp": 8, "marking_stamp": 11,
               "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(
        in_view(&app, view, LOBBY),
        (vec![token(8), token(7)], 11),
        "the level's view"
    );
    assert_eq!(
        tokens(&mut app, LOBBY_1),
        [token(8), token(7)],
        "the world's"
    );
    assert_no_refetch(&handle);
}

/// A level's view and the world's `Rest`, which passes Ada (4) back into
/// level 1's exit hall: what the view read of her before is of the token
/// before the world's firing, which the landing passes on under her id. It
/// is forgotten as the landing is heard, and read again by its nested id.
#[test]
fn a_ports_token_the_world_passes_back_is_read_again_in_the_levels_view() {
    let (mut app, handle) = live();
    let exit = [hero(4, "Ada", true)];
    let state = world(
        4,
        json!({
            "Door": listed(&[]),
            "Level 1": subnet_entry((ONE, 7), "Level 1", 1, &[], &exit),
            "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
            "Outside": listed(&[]),
        }),
    );
    says(
        &handle,
        "reloaded",
        json!({"generation": 1, "reason": "resync", "marking_stamp": 4,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    let (request, _) = one_request(&handle, "get_state");
    respond(&handle, &request, state);
    tick(&mut app);
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 7, [&[], &[], &exit]),
    );
    let value = |app: &App| {
        remote(app)
            .inner_net_view(view)
            .expect("live")
            .token_value(token(4))
            .cloned()
    };
    let ada = json!({"id": "4", "place": "Exit Hall", "type_name": "Hero",
                     "marking_stamp": 7, "running": false, "running_stamp": 0, "kind": "json",
                     "value": {"name": "Ada", "fought": true}, "nested_id": ONE});
    let read = |app: &mut App, handle: &ScriptedHandle| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .fetch_inner_token(view, token(4));
        let (id, params) = one_request(handle, "get_token");
        assert_eq!(params, json!({"id": "4", "nested_id": ONE}));
        id
    };
    let id = read(&mut app, &handle);
    respond(&handle, &id, ada.clone());
    tick(&mut app);
    assert!(value(&app).is_some());

    says(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Rest",
               "launched_at": "2026-12-08T10:00:00.000Z",
               "tokens": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4",
                           "does": "take"}],
               "subnet_marking_stamps": {"Level 1": 8}, "marking_stamp": 5,
               "running": false, "running_stamp": 0}),
    );
    says(
        &handle,
        "landed",
        json!({"firing": 1, "transition": "Rest",
               "produced": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4",
                             "label": label("Ada", true)}],
               "duration_ms": 0.1, "subnet_marking_stamps": {"Level 1": 9},
               "marking_stamp": 6, "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(in_view(&app, view, EXIT_HALL), (vec![token(4)], 9));
    assert_eq!(
        value(&app),
        None,
        "the value from before the world's firing"
    );
    let id = read(&mut app, &handle);
    respond(&handle, &id, ada);
    tick(&mut app);
    assert!(value(&app).is_some());
    assert_no_refetch(&handle);
}

/// A level's view reads Ada (4) while the world's `Climb` holds her, taken
/// from level 1's exit hall: she is in no place, and the read is answered
/// `unknown_token`, which the view keeps from asking again. The firing
/// fails and puts her back: that failure to read her does not stand once
/// she is back, and the view reads her again.
#[test]
fn a_ports_token_the_world_puts_back_is_read_again_after_a_read_in_its_flight_failed() {
    let (mut app, handle) = live();
    let exit = [hero(4, "Ada", true), hero(5, "Bram", true)];
    let state = world(
        4,
        json!({
            "Door": listed(&[]),
            "Level 1": subnet_entry((ONE, 7), "Level 1", 2, &[], &exit),
            "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
            "Outside": listed(&[]),
        }),
    );
    says(
        &handle,
        "reloaded",
        json!({"generation": 1, "reason": "resync", "marking_stamp": 4,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    let (request, _) = one_request(&handle, "get_state");
    respond(&handle, &request, state);
    tick(&mut app);
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 7, [&[], &[], &exit]),
    );
    let ask = |app: &mut App| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .fetch_inner_token(view, token(4));
    };
    says(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Climb",
               "launched_at": "2026-12-08T10:00:00.000Z",
               "tokens": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4",
                           "does": "take"}],
               "subnet_marking_stamps": {"Level 1": 8}, "marking_stamp": 5,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    ask(&mut app);
    let (id, params) = one_request(&handle, "get_token");
    assert_eq!(params, json!({"id": "4", "nested_id": ONE}));
    respond_error(&handle, &id, "unknown_token", "no token 4");
    tick(&mut app);
    ask(&mut app);
    assert!(
        take_requests(&handle).is_empty(),
        "in flight she could not be read, and is not asked again"
    );

    says(
        &handle,
        "failed",
        json!({"firing": 1, "transition": "Climb", "kind": "transition_function",
               "error": "ValueError: no",
               "put_back": [{"arc": "hero", "place": "Level 1", "port": "Exit Hall", "id": "4"}],
               "subnet_marking_stamps": {"Level 1": 9}, "marking_stamp": 6,
               "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(
        in_view(&app, view, EXIT_HALL),
        (vec![token(4), token(5)], 9)
    );
    ask(&mut app);
    let (id, params) = one_request(&handle, "get_token");
    assert_eq!(params, json!({"id": "4", "nested_id": ONE}), "asked again");
    respond(
        &handle,
        &id,
        json!({"id": "4", "place": "Exit Hall", "type_name": "Hero",
               "marking_stamp": 7, "running": false, "running_stamp": 0, "kind": "json",
               "value": {"name": "Ada", "fought": true}, "nested_id": ONE}),
    );
    tick(&mut app);
    assert_eq!(
        remote(&app)
            .inner_net_view(view)
            .expect("live")
            .token_value(token(4))
            .cloned(),
        Some(TokenValue::Json(json!({"name": "Ada", "fought": true})))
    );
    assert_no_refetch(&handle);
}

/// A port is named by its pair wherever the viewer asks about one: a page
/// of a port that holds more tokens than the state listed, and a query's
/// match in a port.
#[test]
fn a_page_and_a_query_name_a_port_by_its_pair() {
    let (mut app, handle) = live();
    // The lobby holds two heroes and the state listed one.
    let mut state = world(
        2,
        json!({
            "Door": listed(&[]),
            "Level 1": subnet_entry((ONE, 8), "Level 1", 2, &[hero(1, "Ada", false)], &[]),
            "Level 2": subnet_entry((TWO, 0), "Level 2", 0, &[], &[]),
            "Outside": listed(&[]),
        }),
    );
    state["marking"]["places"]["Level 1"]["ports"]["Lobby"]["count"] = json!(2);
    says(
        &handle,
        "reloaded",
        json!({"generation": 1, "reason": "resync",
                                     "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    let (request, _) = one_request(&handle, "get_state");
    respond(&handle, &request, state);
    tick(&mut app);
    assert!(!remote(&app).knows_every_token());
    // The level takes the one the world did not list.
    inside(
        &handle,
        ONE,
        "Level 1",
        3,
        json!({"method": "launched", "params": {"firing": 1, "transition": "Walk In",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Lobby", "id": "2", "does": "take"}],
               "outer_marking_stamp": 3, "marking_stamp": 9, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    let (request, params) = one_request(&handle, "get_place_tokens");
    assert_eq!(
        (&params["place"], &params["port"], params.get("nested_id")),
        (&json!("Level 1"), &json!("Lobby"), None),
        "the port's page, by its pair on the world"
    );
    assert_eq!(count(&mut app, LOBBY_1), 1);
    respond(
        &handle,
        &request,
        json!({"place": "Level 1", "port": "Lobby", "marking_stamp": 3, "count": 1,
               "offset": 0, "limit": 200, "tokens": [hero(1, "Ada", false)],
               "running": false, "running_stamp": 0, "has_more": false}),
    );
    tick(&mut app);
    assert_eq!(tokens(&mut app, LOBBY_1), [token(1)]);
    assert!(remote(&app).knows_every_token());

    // A query: a match in a port is the place the world has for it.
    let query = petritype::Query::new().in_places([LOBBY_1]);
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .query(&query, 10);
    let (request, params) = one_request(&handle, "query");
    assert_eq!(
        params["places"],
        json!([{"place": "Level 1", "port": "Lobby"}]),
        "a query names a port by its pair"
    );
    respond(
        &handle,
        &request,
        json!({"marking_stamp": 3, "count": 1, "running": false, "running_stamp": 0, "matches": [
            {"place": "Level 1", "port": "Lobby", "token": hero(1, "Ada", false),
             "json": {"name": "Ada", "fought": false}}]}),
    );
    tick(&mut app);
    let found: Vec<(PlaceId, TokenId)> = remote(&app)
        .query_answer()
        .expect("answered")
        .matches
        .iter()
        .map(|found: &QueryMatch| (found.place, found.token))
        .collect();
    assert_eq!(found, [(LOBBY_1, token(1))]);
}

/// The canvas descends into a level by its place alone: the breadcrumb
/// names it by its place, its ports are drawn dotted, and the world stays
/// live above it. A change of a port told by the world while the canvas
/// shows the level comes in through the level's view, and back up the
/// world has it too, nothing fetched.
#[test]
fn the_canvas_descends_into_a_level_and_sees_the_worlds_change_of_its_port() {
    let (mut app, handle) = live();
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend_subnet(LEVEL_1)
    );
    let (request, params) = one_request(&handle, "get_state");
    assert_eq!(params["nested_id"], json!(ONE));
    respond(&handle, &request, level(ONE, "Level 1", 0, [&[], &[], &[]]));
    tick(&mut app);
    assert_eq!(
        remote(&app).breadcrumb().as_deref(),
        Some("dungeon > Level 1")
    );
    assert_eq!(remote(&app).net_name(), Some("Level 1"));
    let dotted: usize = {
        let mut query = app
            .world_mut()
            .query_filtered::<(&PlaceView, &PlaceLine), Without<InPane>>();
        query
            .iter(app.world())
            .filter(|(_, line)| **line == PlaceLine::Dotted)
            .count()
    };
    assert_eq!(dotted, 2, "the lobby and the exit hall, the level's ports");
    enter(&handle, 1, 1, 1);
    tick(&mut app);
    assert_eq!(
        tokens(&mut app, LOBBY),
        [token(1)],
        "drawn in the level's lobby"
    );
    assert_eq!(drawn(&mut app), [(LOBBY, token(1))].into_iter().collect());
    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    tick(&mut app);
    assert_eq!(tokens(&mut app, LOBBY_1), [token(1)]);
    assert_eq!(count(&mut app, DOOR), 0);
    assert_no_refetch(&handle);
}

/// A reset or a load is the only thing that closes a subnet's view: the
/// world's firings leave it open, and a `reloaded` takes it.
#[test]
fn a_subnets_view_closes_only_on_a_reload() {
    let (mut app, handle) = live();
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 0, [&[], &[], &[]]),
    );
    enter(&handle, 1, 1, 1);
    tick(&mut app);
    assert_eq!(
        remote(&app).inner_status(view),
        Some(petritype_bevy::InnerStatus::Live)
    );
    says(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset",
                                     "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    app.update();
    assert_eq!(
        remote(&app).inner_status(view),
        Some(petritype_bevy::InnerStatus::Gone(
            "inner net gone: reset".into()
        ))
    );
}

// ----- the Rust runner, in process -----------------------------------------------

/// The Rust runner's example nets, its conformance net `levels` among them
/// ([`nets::levels_registry`]), included as the runner's own transcript
/// tests include them. It
/// belongs to petritype-rs, so `cargo fmt` here leaves it alone.
#[path = "../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

/// An app live on the Rust runner's `levels` in process, a view of each
/// level open beside the canvas, as the side panel and a window open them.
fn rust_levels() -> (App, [InnerViewId; 2]) {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(nets::levels_registry()),
        Some("levels"),
        json!({}),
    ));
    for _ in 0..4 {
        tick(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(remote(&app).runtime(), Some("rust"));
    let views = [LEVEL_1, LEVEL_2].map(|place| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .open_subnet(None, place)
            .expect("a level's view opens")
    });
    for _ in 0..2 {
        tick(&mut app);
    }
    for view in views {
        assert_eq!(
            remote(&app).inner_status(view),
            Some(petritype_bevy::InnerStatus::Live)
        );
    }
    (app, views)
}

/// One step through the controls, played out until the stepper is ready
/// again.
fn step(app: &mut App) {
    app.world_mut()
        .resource_mut::<petritype_bevy::Stepper>()
        .request_fire();
    for _ in 0..8 {
        tick(app);
    }
    assert_eq!(
        app.world().resource::<petritype_bevy::Stepper>().phase(),
        petritype_bevy::FiringPhase::Ready
    );
}

/// The conformance net's stated run (protocol §11) under the Rust runner:
/// Ada, Bram and Cato each enter level 1 through its lobby, walk in, fight
/// and win there; each climbs into level 2 and does the same; and all
/// leave. After every step the box's counts, both levels' views and the
/// world's view of each port agree, and no net is read whole again: each
/// was told every change.
#[test]
fn the_rust_runner_steps_the_heroes_through_both_levels_and_the_views_of_each_port_agree() {
    let (mut app, views) = rust_levels();
    let before = epochs(&app, &views);
    assert_eq!(whereabouts(&mut app, views), levels_seeded());
    for (firing, expected) in levels_story() {
        step(&mut app);
        assert_eq!(whereabouts(&mut app, views), expected, "after {firing}");
        assert_eq!(assert_ports_agree(&mut app), 2, "after {firing}");
        assert_eq!(
            epochs(&app, &views),
            before,
            "nothing read whole again, after {firing}"
        );
    }
    let fired: Vec<u64> = views
        .iter()
        .map(|&view| remote(&app).inner_fired(view).expect("a view").0)
        .collect();
    assert_eq!(
        fired,
        [9, 9],
        "each level's own firings, counted in its view"
    );
    assert_eq!(
        read(&mut app, |view| view.counts().landed),
        9,
        "the world's own"
    );
}

/// The canvas descends into level 1 under the Rust runner, by the subnet
/// place alone: the world puts Ada into the lobby the canvas shows, the
/// level's own firings play there, and back up the world has her in the
/// exit hall's circle, nothing fetched for it.
#[test]
fn the_rust_runner_shows_a_level_on_the_canvas_while_the_world_steps() {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(nets::levels_registry()),
        Some("levels"),
        json!({}),
    ));
    for _ in 0..4 {
        tick(&mut app);
    }
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend_subnet(LEVEL_1)
    );
    for _ in 0..2 {
        tick(&mut app);
    }
    assert_eq!(remote(&app).net_name(), Some("Level 1"));
    assert_eq!(
        remote(&app).breadcrumb().as_deref(),
        Some("levels > Level 1")
    );
    let shown_at = epoch(&app);
    step(&mut app);
    assert_eq!(tokens(&mut app, LOBBY).len(), 1, "Enter, seen from inside");
    for _ in 0..3 {
        step(&mut app);
    }
    assert_eq!(tokens(&mut app, EXIT_HALL).len(), 1, "won");
    assert_eq!(epoch(&app), shown_at, "the level was told every change");
    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    tick(&mut app);
    assert_eq!(count(&mut app, EXIT_1), 1);
    assert_eq!(inside_count(&mut app, LEVEL_1), Some(1));
}

/// What an abandoned function kept at a port comes free at its return, a
/// change of the port for the net across (protocol §12.7): the world's
/// `function_returned` carries level 1's new version, and level 1's the
/// world's. Each net's mirror moves to the value given, neither sees a
/// gap, and neither asks for a whole state.
#[test]
fn a_function_returned_at_a_port_moves_the_net_across_to_the_version_given() {
    let (mut app, handle) = live();
    let view = open(
        &mut app,
        &handle,
        LEVEL_1,
        level(ONE, "Level 1", 0, [&[], &[], &[]]),
    );
    assert_eq!(
        (remote(&app).marking_stamp(), in_view(&app, view, LOBBY).1),
        (0, 0)
    );
    says(
        &handle,
        "function_returned",
        json!({"firing": 4, "transition": "Enter",
               "subnet_marking_stamps": {"Level 1": 1},
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    tick(&mut app);
    assert_eq!(
        (remote(&app).marking_stamp(), in_view(&app, view, LOBBY).1),
        (1, 1),
        "told by the world"
    );
    inside(
        &handle,
        ONE,
        "Level 1",
        2,
        json!({"method": "function_returned", "params": {"firing": 2, "transition": "Walk In",
               "outer_marking_stamp": 2, "marking_stamp": 2, "running": false, "running_stamp": 0}}),
    );
    tick(&mut app);
    assert_eq!(
        (remote(&app).marking_stamp(), in_view(&app, view, LOBBY).1),
        (2, 2),
        "told by the level"
    );
    assert_no_refetch(&handle);
}
