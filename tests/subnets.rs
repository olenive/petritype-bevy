//! Subnet places, headless, over a net in process (DESIGN §3.12): a place
//! that holds a separate net, drawn closed as a box with a circle for each
//! of its ports, opened on the canvas, in the side panel and in a window,
//! and the two views of a port kept level.
//!
//! The net is a small world of two levels built from one definition, the
//! core's `levels` example with numbers for heroes: heroes at the `Door`
//! `Enter` the lobby of `Level 1`, `Climb` from its exit hall into the
//! lobby of `Level 2`, and `Leave` its exit hall for `Outside`. Inside a
//! level, `Fight` takes a hero from the lobby to the arena and `Win` from
//! the arena to the exit hall. Both levels' ports have the same names, and
//! the levels mint their own token ids, which equal the world's.
//!
//! After every update the canvas's token entities must be the tokens of the
//! places of the net it shows, its ports aside, whose tokens are their
//! subnets' and are drawn only inside; and every view of a port must agree
//! with the net.

mod common;

use common::*;
use petritype::KeyValue;
use petritype_bevy::{
    Activities, CanvasClick, Entering, InnerWindows, LayoutNode, LayoutRes, NetRes,
    OpenSubnetWindow, Pane, PlaceKind, PlaceLine, PlaceView, RunMode, SidePanel, Stepper,
    SubnetFlash, ThumbnailPlugin, ToBevy, TokenFilter, Tween, ViewFilter,
};

/// A level: heroes come in by its `Lobby` port, `Fight` takes them to its
/// own `Arena`, and `Win` to its `Exit Hall` port. The lobby derives a key,
/// `parity`, from each hero's number.
fn level() -> Net {
    let mut b = NetBuilder::new();
    let lobby = b.place::<u32>("Lobby");
    let arena = b.place::<u32>("Arena");
    let exit = b.place::<u32>("Exit Hall");
    b.port(lobby);
    b.port(exit);
    b.keys(lobby, ["parity"], |n: &u32| {
        [KeyValue::from(if n.is_multiple_of(2) {
            "even"
        } else {
            "odd"
        })]
    });
    b.transition("Fight", (TakeEdge(lobby),), (arena,), |n: u32| (n,));
    b.transition("Win", (TakeEdge(arena),), (exit,), |n: u32| (n,));
    b.build().expect("the level builds")
}

/// The places of the world, in the order the core lists them: its own,
/// then each subnet place with the places it has for its ports right
/// after it.
struct World {
    door: PlaceId,
    outside: PlaceId,
    level_1: PlaceId,
    lobby_1: PlaceId,
    exit_1: PlaceId,
    level_2: PlaceId,
    lobby_2: PlaceId,
}

/// The world, `heroes` at its door, resettable.
fn world(heroes: u32) -> (Net, World) {
    world_with(heroes, None)
}

/// The world, with both levels in the group `levels` names when it names
/// one, and every other node in no group.
fn world_with(heroes: u32, levels: Option<&str>) -> (Net, World) {
    let mut b = NetBuilder::new();
    b.resettable();
    let group = levels.map(|name| b.group(name));
    let door = b.place::<u32>("Door");
    let outside = b.place::<u32>("Outside");
    let level_1 = b.subnet_place("Level 1", level());
    let level_2 = b.subnet_place("Level 2", level());
    if let Some(group) = group {
        b.in_group(group, level_1);
        b.in_group(group, level_2);
    }
    let lobby_1 = b.port_of::<u32>(level_1, "Lobby");
    let exit_1 = b.port_of::<u32>(level_1, "Exit Hall");
    let lobby_2 = b.port_of::<u32>(level_2, "Lobby");
    let exit_2 = b.port_of::<u32>(level_2, "Exit Hall");
    b.seed(door, 1..=heroes);
    b.transition("Enter", (TakeEdge(door),), (lobby_1,), |n: u32| (n,));
    b.transition("Climb", (TakeEdge(exit_1),), (lobby_2,), |n: u32| (n,));
    b.transition("Leave", (TakeEdge(exit_2),), (outside,), |n: u32| (n,));
    let net = b.build().expect("the world builds");
    let places = World {
        door: door.id(),
        outside: outside.id(),
        level_1: level_1.id(),
        lobby_1: lobby_1.id(),
        exit_1: exit_1.id(),
        level_2: level_2.id(),
        lobby_2: lobby_2.id(),
    };
    (net, places)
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

fn the_net(app: &App) -> &Net {
    &app.world().resource::<NetRes>().0
}

/// The tokens of the net the canvas shows, place by place, in the places
/// it shows, its ports aside, as the canvas should draw them.
fn shown_marking(app: &mut App) -> HashSet<(PlaceId, TokenId)> {
    let all: Vec<(PlaceId, TokenId)> = read(app, |view| {
        view.places()
            .iter()
            .filter(|place| !matches!(place.kind, PlaceKind::Port(_)))
            .flat_map(|place| view.tokens(place.id).into_iter().map(|t| (place.id, t)))
            .collect()
    });
    let index = app.world().resource::<ViewIndex>();
    all.into_iter()
        .filter(|(place, _)| index.places.contains_key(place))
        .collect()
}

/// The canvas's token entities, by place and id.
fn canvas_tokens(app: &mut App) -> HashSet<(PlaceId, TokenId)> {
    let mut query = app
        .world_mut()
        .query_filtered::<&TokenView, Without<InPane>>();
    query
        .iter(app.world())
        .map(|view| (view.place, view.id))
        .collect()
}

/// A pane's token entities, by place and id.
fn pane_tokens(app: &mut App, pane: Entity) -> HashSet<(PlaceId, TokenId)> {
    let mut query = app.world_mut().query::<(&TokenView, &InPane)>();
    query
        .iter(app.world())
        .filter(|(_, in_pane)| in_pane.0 == pane)
        .map(|(view, _)| (view.place, view.id))
        .collect()
}

/// Every token of `subnet`, the subnet of the subnet place `place` of the
/// world, by place and id: what a view of it must draw.
fn subnet_marking(app: &App, place: PlaceId) -> HashSet<(PlaceId, TokenId)> {
    let subnet = the_net(app).subnet(place).expect("a subnet place");
    subnet
        .places()
        .flat_map(|(id, _)| subnet.tokens(id).map(move |(token, _)| (id, token)))
        .collect()
}

/// The invariant: the canvas's token entities are the tokens of the net it
/// shows, its ports aside, and the index agrees.
#[track_caller]
fn assert_canvas_exact(app: &mut App) {
    let expected = shown_marking(app);
    assert_eq!(canvas_tokens(app), expected, "the canvas's token entities");
    let indexed: HashSet<TokenId> = app
        .world()
        .resource::<ViewIndex>()
        .tokens
        .keys()
        .copied()
        .collect();
    let ids: HashSet<TokenId> = expected.iter().map(|(_, token)| *token).collect();
    assert_eq!(indexed, ids, "the index");
}

/// One update, and the invariant.
#[track_caller]
fn tick(app: &mut App) {
    app.update();
    assert_canvas_exact(app);
}

/// The canvas entity of `place`.
fn place_entity(app: &App, place: PlaceId) -> Entity {
    app.world().resource::<ViewIndex>().places[&place]
}

/// Where the canvas draws `place`.
fn place_at(app: &App, place: PlaceId) -> Vec2 {
    app.world()
        .get::<Transform>(place_entity(app, place))
        .expect("a place's entity")
        .translation
        .truncate()
}

/// One step of the net, played out to its end.
fn step(app: &mut App) {
    app.world_mut().resource_mut::<Stepper>().request_step();
    for _ in 0..8 {
        tick(app);
    }
}

/// Two clicks on `place` a frame apart: a double-click.
fn double_click(app: &mut App, place: PlaceId) {
    let world = place_at(app, place);
    for _ in 0..2 {
        app.world_mut().write_message(CanvasClick { world });
        tick(app);
    }
}

#[test]
fn a_subnet_place_is_a_box_with_a_circle_for_each_port_and_its_tokens_are_drawn_inside_only() {
    let (net, w) = world(2);
    let mut app = in_process(net);
    tick(&mut app);
    // Each place goes to the layout with its kind.
    let kinds: Vec<PlaceKind> = read(&mut app, |view| {
        view.places().iter().map(|place| place.kind).collect()
    });
    assert_eq!(
        kinds,
        [
            PlaceKind::Ordinary,
            PlaceKind::Ordinary,
            PlaceKind::Subnet,
            PlaceKind::Port(w.level_1),
            PlaceKind::Port(w.level_1),
            PlaceKind::Subnet,
            PlaceKind::Port(w.level_2),
            PlaceKind::Port(w.level_2),
        ]
    );
    let layout = app.world().resource::<LayoutRes>().clone();
    let drawn = layout.subnet_box(w.level_1).expect("a box").clone();
    // The box is the subnet place's entity, each circle its port's.
    assert_eq!(place_at(&app, w.level_1), drawn.centre.to_bevy());
    for circle in &drawn.ports {
        assert_eq!(place_at(&app, circle.place), circle.centre.to_bevy());
        assert_eq!(
            layout.radius_of_place(circle.place),
            Some(layout.port_radius)
        );
    }
    assert_eq!(
        drawn
            .ports
            .iter()
            .map(|circle| circle.place)
            .collect::<HashSet<_>>(),
        HashSet::from([w.lobby_1, w.exit_1])
    );
    // From outside, a port's circle on the box is solid, as is every
    // place of the world, which is closed and marks no port: dotted is a
    // port's look from inside its own net.
    let mut lines = app.world_mut().query::<(&PlaceView, &PlaceLine)>();
    assert!(
        lines
            .iter(app.world())
            .all(|(_, line)| *line == PlaceLine::Solid)
    );

    // A hero walks in through the lobby: the circle counts it, no disc is
    // drawn in it, and the subnet's ids, which equal the world's, are never
    // taken for the world's.
    step(&mut app);
    assert_eq!(the_net(&app).count(w.lobby_1), 1);
    let inside = the_net(&app).subnet(w.level_1).expect("a subnet");
    assert_eq!(inside.places().map(|(_, p)| p.count).sum::<usize>(), 1);
    let summary = read(&mut app, |view| view.subnet(PlaceId::new(2)));
    assert_eq!(
        summary.map(|s| (s.name, s.count)),
        Some(("Level 1".into(), 1))
    );
    // The level fights it inside, at the next step: the count moves inside.
    step(&mut app);
    assert_eq!(the_net(&app).count(w.lobby_1), 0);
    let summary = read(&mut app, |view| view.subnet(PlaceId::new(2)));
    assert_eq!(summary.map(|s| s.count), Some(1), "in the arena");
    assert!(
        canvas_tokens(&mut app)
            .iter()
            .all(|(place, _)| *place == w.door || *place == w.outside)
    );
}

#[test]
fn a_token_put_into_a_port_travels_into_its_circle_and_one_taken_leaves_from_it() {
    let (net, w) = world(1);
    let mut app = in_process(net);
    *app.world_mut().resource_mut::<Pace>() = Pace {
        step_tween: Duration::from_millis(160),
        activate_tween: Duration::from_millis(160),
    };
    tick(&mut app);
    app.world_mut().resource_mut::<Stepper>().request_step();
    // `Enter` launches, its hero travels in from the door, and lands in the
    // lobby: a token travels the arrow into the lobby's circle, and no
    // further.
    let mut entering = None;
    for _ in 0..40 {
        tick(&mut app);
        let mut query = app.world_mut().query::<(&Entering, &Tween)>();
        if let Some((into, tween)) = query.iter(app.world()).next() {
            entering = Some((into.place, tween.to));
            break;
        }
    }
    let (into, to) = entering.expect("a token entering the lobby");
    assert_eq!(into, w.lobby_1);
    let layout = app.world().resource::<LayoutRes>().clone();
    let circle = layout
        .position_of_place(w.lobby_1)
        .expect("a circle")
        .to_bevy();
    assert!(
        (to.distance(circle) - (layout.port_radius + 2.0)).abs() < 1e-3,
        "the arrow ends on the circle's outline"
    );
    for _ in 0..30 {
        tick(&mut app);
    }
    let mut query = app.world_mut().query::<&Entering>();
    assert_eq!(query.iter(app.world()).count(), 0, "gone at the circle");
    assert_eq!(
        the_net(&app).count(w.lobby_1),
        1,
        "the hero is in the lobby"
    );

    // The level takes it inside, then `Win` puts it in the exit hall, and
    // `Climb` takes it from there: it leaves from the exit hall's circle,
    // as a token taken from any place leaves, and the step waits for it.
    for _ in 0..2 {
        app.world_mut().resource_mut::<Stepper>().request_step();
        for _ in 0..40 {
            tick(&mut app);
        }
    }
    assert_eq!(the_net(&app).count(w.exit_1), 1);
    app.world_mut().resource_mut::<Stepper>().request_step();
    let mut leaving = None;
    for _ in 0..40 {
        tick(&mut app);
        let mut query = app.world_mut().query::<(&Departing, &Tween)>();
        if let Some((_, tween)) = query.iter(app.world()).next() {
            leaving = Some(tween.from);
            break;
        }
    }
    let from = leaving.expect("a token leaving the exit hall");
    let circle = layout
        .position_of_place(w.exit_1)
        .expect("a circle")
        .to_bevy();
    assert!(from.distance(circle) < 1e-3, "from the exit hall's circle");
}

#[test]
fn a_firing_inside_flashes_the_box_and_lights_the_port_it_took_from() {
    let (net, w) = world(1);
    let mut app = in_process(net);
    tick(&mut app);
    step(&mut app);
    // The next deep step is inside, inner first: `Fight` takes from the
    // lobby.
    app.world_mut().resource_mut::<Stepper>().request_step();
    let mut flashed = false;
    let mut lit = false;
    for _ in 0..8 {
        tick(&mut app);
        let level = place_entity(&app, w.level_1);
        flashed |= app.world().get::<SubnetFlash>(level).is_some();
        let lobby = place_entity(&app, w.lobby_1);
        lit |= app.world().get::<PlaceView>(lobby).expect("a port").state
            == petritype_bevy::PlaceState::InputSelected;
    }
    assert!(flashed, "the box flashed");
    assert!(lit, "the lobby lit up");
    assert!(
        app.world()
            .get::<SubnetFlash>(place_entity(&app, w.level_2))
            .is_none(),
        "the other level did not fire"
    );
}

#[test]
fn a_double_click_on_a_box_opens_its_subnet_with_its_ports_dotted_and_follows_it_to_the_end() {
    let (net, w) = world(2);
    let mut app = in_process(net);
    tick(&mut app);
    step(&mut app);
    double_click(&mut app, w.level_1);
    tick(&mut app);
    // The canvas shows the level: its own places, its ports among them,
    // each drawn dotted, and its arena solid.
    let names: Vec<String> = read(&mut app, |view| {
        view.places().into_iter().map(|place| place.name).collect()
    });
    assert_eq!(names, ["Lobby", "Arena", "Exit Hall"]);
    let mut lines = app
        .world_mut()
        .query_filtered::<(&PlaceView, &PlaceLine), Without<InPane>>();
    let mut drawn: Vec<(PlaceId, PlaceLine)> = lines
        .iter(app.world())
        .map(|(view, line)| (view.id, *line))
        .collect();
    drawn.sort_by_key(|(place, _)| place.index());
    assert_eq!(
        drawn,
        [
            (PlaceId::new(0), PlaceLine::Dotted),
            (PlaceId::new(1), PlaceLine::Solid),
            (PlaceId::new(2), PlaceLine::Dotted),
        ]
    );
    assert_eq!(canvas_tokens(&mut app), subnet_marking(&app, w.level_1));

    // It plays to the end on the canvas, as the world fires around it.
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
    for _ in 0..200 {
        tick(&mut app);
        assert_eq!(canvas_tokens(&mut app), subnet_marking(&app, w.level_1));
        if *app.world().resource::<RunMode>() == RunMode::Idle {
            break;
        }
    }
    assert_eq!(the_net(&app).count(w.outside), 2);
    // A subnet lives as long as its net: the canvas is still on it.
    let names: Vec<String> = read(&mut app, |view| {
        view.places().into_iter().map(|place| place.name).collect()
    });
    assert_eq!(names, ["Lobby", "Arena", "Exit Hall"]);
}

#[test]
fn the_two_views_of_a_port_never_disagree_also_when_one_is_opened_late() {
    for late in [0, 1, 3] {
        let (net, w) = world(3);
        let mut app = in_process(net);
        tick(&mut app);
        for _ in 0..late {
            step(&mut app);
        }
        // The side panel on `Level 1`, beside the world on the canvas.
        app.world_mut().resource_mut::<SidePanel>().open = true;
        *app.world_mut().resource_mut::<Selection>() = Selection::Place(w.level_1);
        tick(&mut app);
        tick(&mut app);
        let pane = app
            .world()
            .resource::<SidePanel>()
            .pane()
            .expect("the panel's pane");
        assert!(app.world().resource::<SidePanel>().view().is_some());
        assert_eq!(
            app.world().resource::<SidePanel>().following_subnet(),
            Some(w.level_1)
        );
        *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
        for frame in 0..400 {
            tick(&mut app);
            // The level's view draws what the level holds, the ports the
            // world fills among it.
            assert_eq!(
                pane_tokens(&mut app, pane),
                subnet_marking(&app, w.level_1),
                "late {late}, frame {frame}"
            );
            // The world's count of each port is the level's.
            let held = {
                let inside = the_net(&app).subnet(w.level_1).expect("a subnet");
                inside.count(inside.place_named("Lobby").expect("the lobby"))
            };
            let counted = read(&mut app, |view| view.count(PlaceId::new(3)));
            assert_eq!(counted, held, "late {late}, frame {frame}");
            if *app.world().resource::<RunMode>() == RunMode::Idle {
                break;
            }
        }
        assert_eq!(the_net(&app).count(w.outside), 3, "late {late}");
    }
}

#[test]
fn the_side_panel_and_a_window_show_a_subnet_until_a_reset_takes_it() {
    use petritype_bevy::ResetNet;
    let (net, w) = world(1);
    let mut app = in_process(net);
    app.insert_resource(petritype_bevy::NetFactory::new(|| Ok(world(1).0)));
    tick(&mut app);
    app.world_mut()
        .write_message(OpenSubnetWindow { place: w.level_2 });
    tick(&mut app);
    let window = app
        .world()
        .resource::<InnerWindows>()
        .iter()
        .next()
        .cloned()
        .expect("a window");
    // A second ask focuses it.
    app.world_mut()
        .write_message(OpenSubnetWindow { place: w.level_2 });
    tick(&mut app);
    assert_eq!(app.world().resource::<InnerWindows>().len(), 1);
    // The world runs to its end; the level's view stays.
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
    for _ in 0..200 {
        tick(&mut app);
        assert_eq!(
            pane_tokens(&mut app, window.pane),
            subnet_marking(&app, w.level_2)
        );
        if *app.world().resource::<RunMode>() == RunMode::Idle {
            break;
        }
    }
    let pane = app.world().get::<Pane>(window.pane).expect("its pane");
    assert_eq!(pane.view(), Some(window.view));
    assert_eq!(app.world().resource::<InnerWindows>().len(), 1);
    // A reset builds a new world: the view is gone, and its window with it.
    app.world_mut().write_message(ResetNet);
    for _ in 0..3 {
        tick(&mut app);
    }
    assert!(app.world().resource::<InnerWindows>().is_empty());
}

/// A level that holds a floor of its own: a subnet inside a subnet.
fn tower() -> (Net, PlaceId) {
    let mut floor = NetBuilder::new();
    let stairs = floor.place::<u32>("Stairs");
    let roof = floor.place::<u32>("Roof");
    floor.port(stairs);
    floor.transition("Climb Up", (TakeEdge(stairs),), (roof,), |n: u32| (n,));
    let floor = floor.build().expect("the floor builds");
    let mut level = NetBuilder::new();
    let hall = level.place::<u32>("Hall");
    level.port(hall);
    let up = level.subnet_place("Floor", floor);
    let stairs = level.port_of::<u32>(up, "Stairs");
    level.transition("Go Up", (TakeEdge(hall),), (stairs,), |n: u32| (n,));
    let level = level.build().expect("the level builds");
    let mut b = NetBuilder::new();
    let street = b.place::<u32>("Street");
    let tower = b.subnet_place("Tower", level);
    let hall = b.port_of::<u32>(tower, "Hall");
    b.seed(street, [7]);
    b.transition("Walk In", (TakeEdge(street),), (hall,), |n: u32| (n,));
    (b.build().expect("the world builds"), tower.id())
}

#[test]
fn a_subnet_inside_a_subnet_opens_from_the_opened_one_and_runs_two_levels_down() {
    let (net, tower) = tower();
    let mut app = in_process(net);
    tick(&mut app);
    double_click(&mut app, tower);
    tick(&mut app);
    let floor = read(&mut app, |view| {
        view.places()
            .into_iter()
            .find(|place| place.kind == PlaceKind::Subnet)
            .map(|place| place.id)
    })
    .expect("the floor, a subnet place of the tower");
    double_click(&mut app, floor);
    tick(&mut app);
    let names: Vec<String> = read(&mut app, |view| {
        view.places().into_iter().map(|place| place.name).collect()
    });
    assert_eq!(names, ["Stairs", "Roof"]);
    // The walker goes in and up to the roof, two levels down.
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
    for _ in 0..200 {
        tick(&mut app);
        if *app.world().resource::<RunMode>() == RunMode::Idle {
            break;
        }
    }
    let roof = read(&mut app, |view| view.count(PlaceId::new(1)));
    assert_eq!(roof, 1, "on the roof");
}

#[test]
fn a_group_filter_shows_a_box_with_all_its_ports() {
    // `Level 1` and `Level 2` in the group `Levels`; `Door`, `Outside` and
    // the transitions in none. A port is in its box's group.
    let (net, w) = world_with(1, Some("Levels"));
    let mut app = in_process(net);
    app.insert_resource(ViewFilter::group("Levels"));
    tick(&mut app);
    let index = app.world().resource::<ViewIndex>();
    for place in [w.level_1, w.lobby_1, w.exit_1, w.level_2, w.lobby_2] {
        assert!(index.places.contains_key(&place), "{place:?} is shown");
    }
    // The world's transitions are in no group: their places are not shown.
    assert!(!index.places.contains_key(&w.door));
}

#[test]
fn the_token_filter_counts_a_ports_tokens_as_a_places() {
    let (net, w) = world(4);
    let mut app = in_process(net);
    tick(&mut app);
    // Four heroes in the level 1 lobby, two odd and two even: the closed
    // world's `Enter` carries each in from its door, and they stay, the
    // level's `Fight` switched off by the program, whose knobs they are.
    {
        let mut res = app.world_mut().resource_mut::<NetRes>();
        res.0
            .subnet_scope(w.level_1, |level| {
                let fight = level.transition_named("Fight").expect("Fight");
                level.disable(fight).expect("Fight is there");
            })
            .expect("a subnet place");
    }
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    for _ in 0..50 {
        tick(&mut app);
        if *app.world().resource::<RunMode>() == RunMode::Idle {
            break;
        }
    }
    assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
    assert_eq!(the_net(&app).count(w.lobby_1), 4);
    let mut filter = TokenFilter::default();
    filter.filter.clauses.push(petritype::Clause::In {
        key: "parity".into(),
        values: vec![KeyValue::from("even")],
    });
    app.insert_resource(filter);
    tick(&mut app);
    let hidden = app.world().resource::<petritype_bevy::HiddenTokens>();
    assert_eq!(hidden.in_place(w.lobby_1), 2, "two odd heroes hidden");
}

#[test]
fn the_thumbnail_gives_a_subnet_place_one_cell_lit_by_its_ports_and_inside() {
    let (net, w) = world(1);
    let mut app = in_process(net);
    app.add_plugins(ThumbnailPlugin);
    tick(&mut app);
    let cells = |app: &App| {
        let activities = app.world().resource::<Activities>();
        let shown = activities.canvas().expect("the canvas's model");
        shown
            .grid()
            .cells()
            .iter()
            .map(|cell| cell.node)
            .collect::<Vec<_>>()
    };
    let nodes = cells(&app);
    assert!(nodes.contains(&LayoutNode::Place(w.level_1)));
    assert!(
        !nodes.contains(&LayoutNode::Place(w.lobby_1)),
        "a port has no cell"
    );
    step(&mut app);
    step(&mut app);
    let glow = app
        .world()
        .resource::<Activities>()
        .canvas()
        .expect("the canvas's model")
        .activity()
        .glow(LayoutNode::Place(w.level_1));
    assert!(glow > 0.0, "the box's cell is lit: {glow}");
}

#[test]
fn the_world_runs_to_its_end_under_either_mode_drawn_as_it_goes() {
    for mode in [RunMode::RepeatStep, RunMode::Activate] {
        let (net, w) = world(2);
        let mut app = in_process(net);
        app.add_plugins(ThumbnailPlugin);
        tick(&mut app);
        // A subnet place holds no tokens; its ports are listed right after
        // it, under their own names, as the core lists them.
        let names: Vec<String> = read(&mut app, |view| {
            view.places().into_iter().map(|place| place.name).collect()
        });
        assert_eq!(
            names,
            [
                "Door",
                "Outside",
                "Level 1",
                "Lobby",
                "Exit Hall",
                "Level 2",
                "Lobby",
                "Exit Hall"
            ]
        );
        let summary = read(&mut app, |view| view.places());
        let level = &summary[w.level_1.index() as usize];
        assert_eq!(
            (level.count, level.nested, level.stepping),
            (0, false, Some(petritype::Stepping::InnerFirst))
        );
        *app.world_mut().resource_mut::<RunMode>() = mode;
        for _ in 0..400 {
            tick(&mut app);
            if *app.world().resource::<RunMode>() == RunMode::Idle {
                break;
            }
        }
        assert_eq!(the_net(&app).count(w.outside), 2, "{mode:?}");
        assert!(the_net(&app).is_quiescent_deep(), "{mode:?}");
        let fought = the_net(&app)
            .subnet(w.level_1)
            .expect("a subnet")
            .fired_count();
        assert_eq!(fought, 4, "Fight and Win for each hero, {mode:?}");
    }
}

#[test]
fn a_port_the_view_filter_hides_never_takes_a_shown_token_of_the_same_id() {
    // `Yard`, in the group `Shown`, holds the world's token 0; the level's
    // lobby holds the level's token 0, which `Take` takes, in the group
    // `Hidden`, which is not shown.
    let mut level = NetBuilder::new();
    let lobby = level.place::<u32>("Lobby");
    level.port(lobby);
    level.seed(lobby, [9]);
    let level = level.build().expect("a level");
    let mut b = NetBuilder::new();
    let shown = b.group("Shown");
    let hidden = b.group("Hidden");
    let yard = b.place::<u32>("Yard");
    b.in_group(shown, yard);
    b.seed(yard, [1]);
    let out = b.place::<u32>("Out");
    b.in_group(hidden, out);
    let inside = b.subnet_place("Level", level);
    b.in_group(hidden, inside);
    let lobby = b.port_of::<u32>(inside, "Lobby");
    b.stepping(inside, petritype::Stepping::Passive);
    b.transition("Take", (TakeEdge(lobby),), (out,), |n: u32| (n,))
        .group(hidden);
    let net = b.build().expect("a world");
    assert_eq!(
        net.tokens(yard.id()).next().map(|(id, _)| id),
        Some(token(0))
    );
    assert_eq!(
        net.tokens(lobby.id()).next().map(|(id, _)| id),
        Some(token(0))
    );
    let mut app = in_process(net);
    app.insert_resource(ViewFilter::group("Shown"));
    tick(&mut app);
    assert_eq!(
        canvas_tokens(&mut app),
        HashSet::from([(yard.id(), token(0))])
    );
    step(&mut app);
    assert_eq!(the_net(&app).count(out.id()), 1, "the hidden take fired");
    assert_eq!(
        canvas_tokens(&mut app),
        HashSet::from([(yard.id(), token(0))]),
        "the yard's token is still drawn"
    );
}
