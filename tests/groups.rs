//! Groups, headless (DESIGN §3.13): a group is a named set of places and
//! transitions of one net, set in its definition, that only drawings read.
//! Every view draws each group of the net it shows, with no setting to turn
//! them on: the canvas, the side panel and an inner window, for a net in
//! process and for a remote one. Open, a group is a frame titled with its
//! name; closed, one box with its name and the count of the tokens in its
//! places, whose arrows stand for its members' arcs. Every group is closed
//! at the start unless [`GroupsAtStart::Open`] asks for all open, and each
//! view closes and opens its own. The nodes in no group have no frame.
//!
//! The net of most tests is the protocol's conformance net `groups` (§11),
//! built by the Rust runner's example nets, included by path: `Inbox`, in no
//! group; `Sorted` and `Sort` in the group `Sorting`; the subnet place `Box`
//! and `Pack` in `Packing`, `Pack` putting the letter into the box's port
//! `Tray`. Inside the box, its own group `Sealing` holds `Tray` and `Seal`,
//! and `Sealed` is in none. The same net is drawn in process and from the
//! Rust runner's state machine in process, and gives the same frames and
//! boxes; `tests/remote_process.rs` draws it from both real runners. The
//! tokens going into and out of a box travel a small trip of this file's
//! own, [`trip`].

mod common;

use common::*;
use std::collections::HashMap;

use petritype::{Count, Lent, ReadArc};
use petritype_activity::Entry;
use petritype_bevy::{
    ArcView, ArcViewKind, CanvasClick, ClosedGroups, DOUBLE_CLICK, Entering, Executor,
    FLASH_DURATION, GhostBeside, GhostSide, GhostView, Ghosting, GroupFlash, GroupView,
    GroupsAtStart, History, HistoryDisc, HistoryMode, InFlightDisc, InnerWindows, InputArc,
    InputDoes, Inspector, Layout, LayoutNode, LayoutRes, Motion, NetFactory, NetRes,
    OpenSubnetWindow, Pane, ResetNet, RunMode, SidePanel, Stepper, SubnetFlash, ThumbnailPlugin,
    ToBevy, Tween, ViewFilter,
};

/// The Rust runner's example nets, the conformance net `groups` among them
/// ([`nets::groups_registry`], [`nets::groups::groups`]), included as the
/// runner's own transcript tests include them. It belongs to petritype-rs,
/// so `cargo fmt` here leaves it alone.
#[path = "../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

/// The net's places and transitions, in the core's ids and the mirror's
/// alike: a subnet place's port right after it.
const INBOX: PlaceId = PlaceId::new(0);
const SORTED: PlaceId = PlaceId::new(1);
const BOX: PlaceId = PlaceId::new(2);
const TRAY: PlaceId = PlaceId::new(3);
const SORT: TransitionId = TransitionId::new(0);
const PACK: TransitionId = TransitionId::new(1);

/// The box's places, in its own ids.
const INNER_TRAY: PlaceId = PlaceId::new(0);
const SEALED: PlaceId = PlaceId::new(1);
const SEAL: TransitionId = TransitionId::new(0);

/// The trip's places and transitions ([`trip`]).
const HOME: PlaceId = PlaceId::new(0);
const ON_ROAD: PlaceId = PlaceId::new(1);
const OUT: PlaceId = PlaceId::new(2);
const MAP: PlaceId = PlaceId::new(3);
const LEAVE: TransitionId = TransitionId::new(0);
const ARRIVE: TransitionId = TransitionId::new(1);

/// One frame as a view draws it: the group's name, and its frame in the
/// view's own coordinates.
type Frame = (String, Rect);

/// The net, as the runner builds it.
fn groups_net() -> Net {
    nets::groups::groups(&Params::new()).expect("the net builds")
}

/// A trip: `Home -Leave-> On Road -Arrive-> Out`, with `Leave`, `On Road`
/// and `Arrive` in the group `Road`, and `Map`, in no group, read by both
/// transitions through a read arc. Two travellers at home.
fn trip() -> Net {
    trip_gated(&Gate::opened())
}

/// [`trip`], every transition function waiting at `gate`.
fn trip_gated(gate: &Gate) -> Net {
    let (leaving, arriving) = (gate.clone(), gate.clone());
    let mut b = NetBuilder::new();
    let road = b.group("Road");
    let home = b.place::<u32>("Home");
    let on_road = b.place::<u32>("On Road");
    let out = b.place::<u32>("Out");
    let map = b.place::<u32>("Map");
    b.in_group(road, on_road);
    b.seed(home, [1, 2]);
    b.seed(map, [0]);
    b.transition(
        "Leave",
        (
            TakeArc::new(home).named("n"),
            ReadArc::new(map).named("map"),
        ),
        (on_road.named("on_road").passing_on("n"),),
        move |n: Lent<u32>, _: &u32| {
            leaving.wait();
            (n.pass_on(),)
        },
    )
    .group(road);
    b.transition(
        "Arrive",
        (
            TakeArc::new(on_road).named("n"),
            ReadArc::new(map).named("map"),
        ),
        (out.named("out").passing_on("n"),),
        move |n: Lent<u32>, _: &u32| {
            arriving.wait();
            (n.pass_on(),)
        },
    )
    .group(road);
    b.build().expect("the trip builds")
}

/// An app on `net` in process, its groups as `start` says, laid out with
/// `layout`, each frame waiting for the transition functions of the firings
/// it launches, and every move taking `tween`.
fn app_on(net: Net, start: GroupsAtStart, layout: Layout, tween: Duration) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(net))
        .insert_resource(start)
        .insert_resource(LayoutRes(layout))
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: tween,
            activate_tween: tween,
        });
    app.update();
    app
}

/// The net in process with every group open, moves instant: the open
/// drawing.
fn in_process() -> App {
    app_on(
        groups_net(),
        GroupsAtStart::Open,
        Layout::default(),
        Duration::ZERO,
    )
}

/// The net in process as the viewer starts it, every group closed, moves
/// instant.
fn closed() -> App {
    app_on(
        groups_net(),
        GroupsAtStart::Closed,
        Layout::default(),
        Duration::ZERO,
    )
}

/// An app live on the net under the Rust runner's state machine, in
/// process, its groups as `start` says.
fn under_the_rust_runner(start: GroupsAtStart) -> App {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(nets::groups_registry()),
        Some("groups"),
        json!({}),
    ));
    app.insert_resource(start);
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    app
}

/// The canvas's frames, in the order of its group entities.
fn canvas_frames(app: &App) -> Vec<Frame> {
    let layout = app.world().resource::<LayoutRes>();
    app.world()
        .resource::<ViewIndex>()
        .groups
        .iter()
        .map(|&entity| {
            let view = app.world().get::<GroupView>(entity).expect("a group");
            assert!(
                app.world().get::<InPane>(entity).is_none(),
                "the canvas's own"
            );
            let bounds = layout.group_bounds(&view.name).expect("a frame");
            (view.name.clone(), bounds.to_bevy())
        })
        .collect()
}

/// The frames of the pane whose root is `root`, in the order of its group
/// entities, each a child of the root.
fn pane_frames(app: &App, root: Entity) -> Vec<Frame> {
    let pane = app.world().get::<Pane>(root).expect("a pane");
    pane.index()
        .groups
        .iter()
        .map(|&entity| {
            let view = app.world().get::<GroupView>(entity).expect("a group");
            assert_eq!(
                app.world().get::<InPane>(entity).map(|in_pane| in_pane.0),
                Some(root),
                "the pane's own"
            );
            assert_eq!(
                app.world().get::<ChildOf>(entity).map(ChildOf::parent),
                Some(root)
            );
            let bounds = pane.layout().group_bounds(&view.name).expect("a frame");
            (view.name.clone(), bounds.to_bevy())
        })
        .collect()
}

/// The groups `entities` draw, each by its name and whether it is closed.
fn drawn(app: &App, entities: &[Entity]) -> Vec<(String, bool)> {
    entities
        .iter()
        .map(|&entity| {
            let view = app.world().get::<GroupView>(entity).expect("a group");
            (view.name.clone(), view.closed)
        })
        .collect()
}

/// The canvas's groups, each by its name and whether it is closed.
fn canvas_groups(app: &App) -> Vec<(String, bool)> {
    drawn(app, &app.world().resource::<ViewIndex>().groups)
}

/// The groups of the pane whose root is `root`.
fn pane_groups(app: &App, root: Entity) -> Vec<(String, bool)> {
    let pane = app.world().get::<Pane>(root).expect("a pane");
    drawn(app, &pane.index().groups)
}

/// The canvas's entity for the group called `name`.
fn group_entity(app: &App, name: &str) -> Entity {
    app.world()
        .resource::<ViewIndex>()
        .groups
        .iter()
        .copied()
        .find(|&entity| app.world().get::<GroupView>(entity).unwrap().name == name)
        .unwrap_or_else(|| panic!("no group {name}"))
}

/// `(name, closed)` pairs, for comparing with [`drawn`].
fn groups(pairs: &[(&str, bool)]) -> Vec<(String, bool)> {
    pairs
        .iter()
        .map(|(name, closed)| (name.to_string(), *closed))
        .collect()
}

/// The names of `frames`.
fn names(frames: &[Frame]) -> Vec<&str> {
    frames.iter().map(|(name, _)| name.as_str()).collect()
}

/// Whether `inner` lies within `outer`.
fn within(outer: Rect, inner: Rect) -> bool {
    outer.contains(inner.min) && outer.contains(inner.max)
}

/// Whether `point` is where an arrow meets the box `bounds`: on its
/// outline, a hair outside it.
fn on_the_edge(bounds: Rect, point: Vec2) -> bool {
    bounds.inflate(3.0).contains(point) && !bounds.contains(point)
}

/// The box of the canvas's closed group called `name`, in world
/// coordinates.
fn box_of(app: &App, name: &str) -> Rect {
    app.world()
        .resource::<LayoutRes>()
        .group_box(name)
        .unwrap_or_else(|| panic!("{name} is closed"))
        .bounds()
        .to_bevy()
}

/// How many tokens a box of the group called `name` counts.
fn count(app: &mut App, name: &'static str) -> usize {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().group_count(name))
        .expect("the reader runs")
}

/// How many entities have a `C`.
fn how_many<C: Component>(app: &mut App) -> usize {
    let mut query = app.world_mut().query_filtered::<(), With<C>>();
    query.iter(app.world()).count()
}

/// The side panel unfolded on the box, as a click on it and `P` open it:
/// its pane's root.
fn panel_on_the_box(app: &mut App) -> Entity {
    app.world_mut().resource_mut::<SidePanel>().open = true;
    *app.world_mut().resource_mut::<Selection>() = Selection::Place(BOX);
    for _ in 0..4 {
        app.update();
    }
    app.world()
        .resource::<SidePanel>()
        .pane()
        .expect("the panel's pane")
}

/// An inner window opened on the box: its pane's root.
fn window_on_the_box(app: &mut App) -> Entity {
    app.world_mut()
        .write_message(OpenSubnetWindow { place: BOX });
    for _ in 0..3 {
        app.update();
    }
    app.world()
        .resource::<InnerWindows>()
        .iter()
        .next()
        .expect("a window")
        .pane
}

/// A click on the canvas at `world`, and the frame that takes it.
fn click(app: &mut App, world: Vec2) {
    app.world_mut().write_message(CanvasClick { world });
    app.update();
}

/// Enough frames for a click to be a click of its own, not the second of a
/// double-click.
fn rest(app: &mut App) {
    let frames = DOUBLE_CLICK.as_millis() / FRAME.as_millis() + 2;
    for _ in 0..frames {
        app.update();
    }
}

/// Asserts what a view of the net itself draws with every group open: a
/// frame for each group in declared order, its members inside it, the box
/// in its group's frame with its port, `Inbox` outside every frame, and the
/// arcs from `Inbox` and out of `Sorted` crossing a frame.
#[track_caller]
fn assert_the_net_is_framed(app: &App) {
    let frames = canvas_frames(app);
    assert_eq!(names(&frames), ["Sorting", "Packing"]);
    let layout = app.world().resource::<LayoutRes>();
    for (node, group) in [
        (LayoutNode::Place(INBOX), None),
        (LayoutNode::Place(SORTED), Some("Sorting")),
        (LayoutNode::Transition(SORT), Some("Sorting")),
        (LayoutNode::Place(BOX), Some("Packing")),
        (LayoutNode::Place(TRAY), Some("Packing")),
        (LayoutNode::Transition(PACK), Some("Packing")),
    ] {
        assert_eq!(layout.group_of(node), group, "{node:?}");
    }
    let frame = |name: &str| {
        frames
            .iter()
            .find(|(group, _)| group == name)
            .map(|(_, bounds)| *bounds)
            .expect("a frame")
    };
    let at = |node| layout.position_of(node).expect("placed").to_bevy();
    assert!(frame("Sorting").contains(at(LayoutNode::Place(SORTED))));
    assert!(frame("Sorting").contains(at(LayoutNode::Transition(SORT))));
    assert!(frame("Packing").contains(at(LayoutNode::Transition(PACK))));
    // A subnet place in a group is drawn inside the frame, as it is drawn
    // anywhere: its box, holding its port's circle.
    let drawn = layout.subnet_box(BOX).expect("the box").bounds().to_bevy();
    assert!(within(frame("Packing"), drawn), "{drawn:?}");
    assert!(drawn.contains(at(LayoutNode::Place(TRAY))));
    let inbox = at(LayoutNode::Place(INBOX));
    assert!(frames.iter().all(|(_, bounds)| !bounds.contains(inbox)));
    // The frames' titles sit just inside their frames' top-left corners.
    let index = app.world().resource::<ViewIndex>();
    for (&entity, (_, bounds)) in index.groups.iter().zip(&frames) {
        let corner = app.world().get::<Transform>(entity).unwrap().translation;
        assert!(bounds.contains(corner.truncate()));
        assert!(corner.x - bounds.min.x < 20.0 && bounds.max.y - corner.y < 20.0);
    }
    // `Inbox -> Sort` and `Sorted -> Pack` cross a frame and are drawn
    // fainter; the arcs inside a frame are not.
    let crossing: HashSet<(Entity, Entity)> = index
        .arcs
        .iter()
        .map(|&e| *app.world().get::<ArcView>(e).unwrap())
        .filter(|arc| arc.cross_group)
        .map(|arc| (arc.from, arc.to))
        .collect();
    assert_eq!(
        crossing,
        HashSet::from([
            (index.places[&INBOX], index.transitions[&SORT]),
            (index.places[&SORTED], index.transitions[&PACK]),
        ])
    );
}

/// Asserts what a view of the net itself draws with every group closed: a
/// box for each group in declared order, at its entity, where the layout
/// put it; no entity for any member, the box and its port among them; and
/// `Inbox`, in no group, drawn with its letter.
#[track_caller]
fn assert_the_net_is_boxed(app: &App) {
    assert_eq!(
        canvas_groups(app),
        groups(&[("Sorting", true), ("Packing", true)])
    );
    let layout = app.world().resource::<LayoutRes>();
    let index = app.world().resource::<ViewIndex>();
    for &entity in &index.groups {
        let view = app.world().get::<GroupView>(entity).unwrap();
        let drawn = layout.group_box(&view.name).expect("a box");
        assert!(layout.group_bounds(&view.name).is_none(), "no frame");
        let at = app.world().get::<Transform>(entity).unwrap().translation;
        assert_eq!(at.truncate(), drawn.centre.to_bevy(), "{}", view.name);
    }
    for (node, group) in [
        (LayoutNode::Place(SORTED), "Sorting"),
        (LayoutNode::Transition(SORT), "Sorting"),
        (LayoutNode::Place(BOX), "Packing"),
        (LayoutNode::Place(TRAY), "Packing"),
        (LayoutNode::Transition(PACK), "Packing"),
    ] {
        assert_eq!(layout.hidden_in(node), Some(group), "{node:?}");
        assert_eq!(layout.position_of(node), None, "{node:?}");
    }
    assert!(layout.subnet_box(BOX).is_none(), "the box is hidden too");
    assert_eq!(index.places.keys().collect::<Vec<_>>(), [&INBOX]);
    assert!(index.transitions.is_empty());
    assert_eq!(index.tokens.len(), 1, "the letter in Inbox");
}

/// Asserts what a view of the box's own net draws with its group open: its
/// one group, `Sealing`, framed round the port and `Seal`, and `Sealed`
/// outside it.
#[track_caller]
fn assert_the_box_is_framed(frames: &[Frame], layout: &Layout) {
    assert_eq!(names(frames), ["Sealing"]);
    assert_eq!(
        layout.group_of(LayoutNode::Place(INNER_TRAY)),
        Some("Sealing")
    );
    assert_eq!(
        layout.group_of(LayoutNode::Transition(SEAL)),
        Some("Sealing")
    );
    assert_eq!(layout.group_of(LayoutNode::Place(SEALED)), None);
    let frame = frames[0].1;
    let at = |node| layout.position_of(node).expect("placed").to_bevy();
    assert!(frame.contains(at(LayoutNode::Place(INNER_TRAY))));
    assert!(frame.contains(at(LayoutNode::Transition(SEAL))));
    assert!(!frame.contains(at(LayoutNode::Place(SEALED))));
}

// ----- in process, open ------------------------------------------------------------

#[test]
fn the_canvas_frames_each_group_of_a_net_in_process_and_its_box_inside_its_frame() {
    let mut app = in_process();
    assert_eq!(read(&mut app, |view| view.groups()), ["Sorting", "Packing"]);
    let groups: Vec<Option<String>> = read(&mut app, |view| {
        view.transitions()
            .into_iter()
            .map(|transition| transition.group)
            .collect()
    });
    assert_eq!(groups, [Some("Sorting".into()), Some("Packing".into())]);
    assert_the_net_is_framed(&app);
}

#[test]
fn the_side_panel_frames_the_boxs_own_group() {
    let mut app = in_process();
    let root = panel_on_the_box(&mut app);
    let frames = pane_frames(&app, root);
    let pane = app.world().get::<Pane>(root).expect("the pane");
    assert_the_box_is_framed(&frames, pane.layout());
    // The canvas still frames the net's own.
    assert_eq!(names(&canvas_frames(&app)), ["Sorting", "Packing"]);
}

#[test]
fn an_inner_window_frames_the_boxs_own_group() {
    let mut app = in_process();
    let window = window_on_the_box(&mut app);
    let frames = pane_frames(&app, window);
    let pane = app.world().get::<Pane>(window).expect("its pane");
    assert_the_box_is_framed(&frames, pane.layout());
}

#[test]
fn the_canvas_inside_the_box_frames_its_own_group() {
    let mut app = in_process();
    // A double-click on the box shows its net on the canvas.
    let world = app
        .world()
        .resource::<LayoutRes>()
        .position_of_place(BOX)
        .expect("the box")
        .to_bevy();
    for _ in 0..2 {
        app.world_mut().write_message(CanvasClick { world });
        app.update();
    }
    app.update();
    let shown: Vec<String> = read(&mut app, |view| {
        view.places().into_iter().map(|place| place.name).collect()
    });
    assert_eq!(shown, ["Tray", "Sealed"]);
    assert_eq!(read(&mut app, |view| view.groups()), ["Sealing"]);
    let frames = canvas_frames(&app);
    assert_the_box_is_framed(&frames, app.world().resource::<LayoutRes>());
}

#[test]
fn the_filter_shows_one_group_and_the_places_its_transitions_touch() {
    let mut app = in_process();
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::group("Packing");
    app.update();
    let index = app.world().resource::<ViewIndex>();
    let mut places: Vec<PlaceId> = index.places.keys().copied().collect();
    places.sort();
    // `Pack`, the box with its port, and `Sorted`, which `Pack` takes from.
    assert_eq!(places, [SORTED, BOX, TRAY]);
    assert_eq!(index.transitions.keys().collect::<Vec<_>>(), [&PACK]);
    // One group alone is a plain drawing, with no frame.
    assert!(index.groups.is_empty());

    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::groups(["Sorting", "Packing"]);
    app.update();
    assert_eq!(app.world().resource::<ViewIndex>().transitions.len(), 2);
    assert_eq!(names(&canvas_frames(&app)), ["Sorting", "Packing"]);
    // `Inbox`, in no group, is touched by `Sort`.
    assert!(
        app.world()
            .resource::<ViewIndex>()
            .places
            .contains_key(&INBOX)
    );
}

// ----- closed at the start, and all open by configuration --------------------------

#[test]
fn every_group_starts_closed_a_box_each_beside_the_nodes_in_no_group() {
    let app = closed();
    let closed = app.world().resource::<ClosedGroups>();
    assert_eq!(closed.groups(), ["Sorting", "Packing"]);
    assert!(closed.is_closed("Sorting") && closed.is_closed("Packing"));
    assert_the_net_is_boxed(&app);
}

#[test]
fn every_group_starts_closed_whatever_the_layout_resource_closes() {
    let app = app_on(
        groups_net(),
        GroupsAtStart::default(),
        Layout::default().with_closed(["Sorting"]),
        Duration::ZERO,
    );
    assert_the_net_is_boxed(&app);
}

#[test]
fn all_open_by_configuration_whatever_the_layout_resource_closes() {
    let app = app_on(
        groups_net(),
        GroupsAtStart::Open,
        Layout::default().with_closed(["Sorting", "Packing"]),
        Duration::ZERO,
    );
    assert!(app.world().resource::<ClosedGroups>().closed().is_empty());
    assert_the_net_is_framed(&app);
}

#[test]
fn a_reset_net_starts_closed_again() {
    let mut app = closed();
    app.world_mut().resource_mut::<ClosedGroups>().open_all();
    app.update();
    assert_the_net_is_framed(&app);
    // A new net, as a reset builds one: every group closed again.
    app.world_mut().resource_mut::<NetRes>().0 = groups_net();
    app.update();
    assert_the_net_is_boxed(&app);
}

// ----- the closed drawing ----------------------------------------------------------

#[test]
fn a_closed_groups_arrows_end_at_its_box_one_per_direction_and_node() {
    let app = closed();
    let index = app.world().resource::<ViewIndex>();
    let layout = app.world().resource::<LayoutRes>();
    let (sorting, packing) = (group_entity(&app, "Sorting"), group_entity(&app, "Packing"));
    let arrows: Vec<(Entity, Entity, ArcViewKind, bool)> = index
        .arcs
        .iter()
        .map(|&entity| {
            let arc = app.world().get::<ArcView>(entity).unwrap();
            (arc.from, arc.to, arc.kind, arc.cross_group)
        })
        .collect();
    // `Inbox` into `Sorting`'s box, and one box into the other, each drawn
    // as the take it stands for; `Sort -> Sorted` and `Pack -> Tray` are
    // inside their boxes, and not drawn.
    let take = ArcViewKind::Input(InputArc::new(InputDoes::Take, Count::One));
    assert_eq!(
        arrows,
        [
            (index.places[&INBOX], sorting, take, false),
            (sorting, packing, take, false),
        ]
    );
    let merged: Vec<Vec<(LayoutNode, LayoutNode)>> = layout
        .merged_arrows()
        .map(|arrow| arrow.arcs.clone())
        .collect();
    assert_eq!(
        merged,
        [
            vec![(LayoutNode::Place(INBOX), LayoutNode::Transition(SORT))],
            vec![(LayoutNode::Place(SORTED), LayoutNode::Transition(PACK))],
        ]
    );
    assert!(
        layout
            .merged_arrow_for(LayoutNode::Transition(PACK), LayoutNode::Place(TRAY))
            .is_none()
    );
}

#[test]
fn the_merged_arrows_of_several_arcs_and_a_ghost_beside_the_box() {
    // `Map`, read by both of `Road`'s transitions, ghosted.
    let ghosted = Layout::default().with_ghosting(Ghosting::named(["Map"]));
    let mut app = app_on(trip(), GroupsAtStart::Closed, ghosted, Duration::ZERO);
    let road = group_entity(&app, "Road");
    let index = app.world().resource::<ViewIndex>();
    // One ghost beside the box, for both arcs, and none beside a hidden
    // transition; `Map` keeps its home node.
    assert!(index.ghosts.is_empty());
    let key = (MAP, "Road".to_string(), GhostSide::Input);
    assert_eq!(
        index.group_ghosts.keys().collect::<Vec<_>>(),
        [&key],
        "one ghost beside the box"
    );
    let ghost = index.group_ghosts[&key];
    let view = app.world().get::<GhostView>(ghost).expect("a ghost");
    assert_eq!(view.beside, GhostBeside::Group("Road".into()));
    let layout = app.world().resource::<LayoutRes>();
    assert_eq!(
        app.world()
            .get::<Transform>(ghost)
            .unwrap()
            .translation
            .truncate(),
        layout
            .group_ghost_position(MAP, "Road", GhostSide::Input)
            .unwrap()
            .to_bevy()
    );
    assert!(index.places.contains_key(&MAP));
    // Three arrows: `Home` in, `Map`'s two reads as one from its ghost,
    // drawn as the reads they are, and out to `Out`.
    let arrows: Vec<(Entity, Entity, ArcViewKind)> = index
        .arcs
        .iter()
        .map(|&entity| {
            let arc = app.world().get::<ArcView>(entity).unwrap();
            (arc.from, arc.to, arc.kind)
        })
        .collect();
    assert_eq!(
        arrows,
        [
            (
                index.places[&HOME],
                road,
                ArcViewKind::Input(InputArc::new(InputDoes::Take, Count::One))
            ),
            (
                ghost,
                road,
                ArcViewKind::Input(InputArc::new(InputDoes::Read, Count::One))
            ),
            (road, index.places[&OUT], ArcViewKind::Output),
        ]
    );
    let map_arrow = layout
        .merged_arrow_for(LayoutNode::Place(MAP), LayoutNode::Transition(LEAVE))
        .expect("an arrow");
    assert_eq!(map_arrow.arcs.len(), 2, "both reads");

    // Open, a ghost beside each transition and none beside a box.
    app.world_mut().resource_mut::<ClosedGroups>().open("Road");
    app.update();
    let index = app.world().resource::<ViewIndex>();
    assert!(index.group_ghosts.is_empty());
    let mut ghosts: Vec<_> = index.ghosts.keys().copied().collect();
    ghosts.sort_by_key(|key| key.1);
    assert_eq!(
        ghosts,
        [
            (MAP, LEAVE, GhostSide::Input),
            (MAP, ARRIVE, GhostSide::Input)
        ]
    );
    assert_eq!(index.arcs.len(), 6, "every arc drawn as itself");
}

#[test]
fn a_closed_box_counts_its_tokens_and_they_vanish_at_it_and_start_from_it() {
    // Moves of a second, so that a token is seen on its way, and each
    // transition function waiting at the gate, so that its firing stays in
    // flight until the test lands it.
    let gate = Gate::default();
    let mut app = app_on(
        trip_gated(&gate),
        GroupsAtStart::Closed,
        Layout::default(),
        Duration::from_secs(1),
    );
    let edge = box_of(&app, "Road");
    assert_eq!(count(&mut app, "Road"), 0);

    // `Leave` takes a traveller from `Home` along the arrow into the box,
    // to its edge, where it vanishes.
    let slot = app
        .world()
        .resource::<LayoutRes>()
        .position_of_token(HOME, 0)
        .unwrap()
        .to_bevy();
    let firing = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(LEAVE)
        .expect("Leave can fire")
        .expect("named");
    update(&mut app);
    let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
    let (gone, tween) = departing.single(app.world()).expect("one on its way");
    assert_eq!(gone.transition, LEAVE);
    assert_eq!(tween.from, slot, "from its slot");
    assert!(
        on_the_edge(edge, tween.to),
        "to the box's edge: {:?}",
        tween.to
    );
    assert_eq!(count(&mut app, "Road"), 0, "in flight, in no place");
    for _ in 0..70 {
        update(&mut app);
    }
    assert_eq!(how_many::<Departing>(&mut app), 0, "vanished at the box");
    gate.let_through(1);
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .wait(&[firing])
        .unwrap();
    update(&mut app);
    assert_eq!(app.world().resource::<NetRes>().0.count(ON_ROAD), 1);
    assert_eq!(count(&mut app, "Road"), 1, "on the road, in the box");
    assert_eq!(how_many::<Entering>(&mut app), 0, "made inside the box");

    // `Arrive` takes it inside the box, where nothing travels, and puts it
    // into `Out`: it comes out of the box's edge and goes to its slot.
    let firing = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(ARRIVE)
        .expect("Arrive can fire")
        .expect("named");
    update(&mut app);
    assert_eq!(how_many::<Departing>(&mut app), 0, "taken inside the box");
    assert_eq!(count(&mut app, "Road"), 0);
    gate.let_through(1);
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .wait(&[firing])
        .unwrap();
    update(&mut app);
    let index = app.world().resource::<ViewIndex>();
    let out = app
        .world()
        .resource::<NetRes>()
        .0
        .tokens(OUT)
        .next()
        .unwrap()
        .0;
    let entity = index.tokens[&out];
    let tween = app.world().get::<Tween>(entity).expect("on its way out");
    assert!(
        on_the_edge(edge, tween.from),
        "from the box's edge: {:?}",
        tween.from
    );
    let slot = app
        .world()
        .resource::<LayoutRes>()
        .position_of_token(OUT, 0)
        .unwrap()
        .to_bevy();
    assert_eq!(tween.to, slot, "to its slot in Out");
    for _ in 0..70 {
        update(&mut app);
    }
    assert!(app.world().get::<Tween>(entity).is_none(), "arrived");
}

#[test]
fn a_closed_box_flashes_when_one_of_its_transitions_fires() {
    let mut app = app_on(
        trip(),
        GroupsAtStart::Closed,
        Layout::default(),
        Duration::ZERO,
    );
    let road = group_entity(&app, "Road");
    assert!(app.world().get::<GroupFlash>(road).is_none());
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire_with(None, petritype::Launch::WAIT)
        .expect("Leave fires");
    update(&mut app);
    assert!(app.world().get::<GroupFlash>(road).is_some(), "it flashes");
    let frames = FLASH_DURATION.as_millis() / FRAME.as_millis() + 2;
    for _ in 0..frames {
        update(&mut app);
    }
    assert!(app.world().get::<GroupFlash>(road).is_none(), "then stops");
    // Open, its transitions flash on their own, and the frame does not.
    app.world_mut().resource_mut::<ClosedGroups>().open_all();
    update(&mut app);
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire_with(None, petritype::Launch::WAIT)
        .expect("it fires");
    update(&mut app);
    assert_eq!(how_many::<GroupFlash>(&mut app), 0);
}

// ----- a firing inside a subnet place hidden in a closed group -----------------------

/// One firing of the net in process, its choice, taking turns with the
/// nets inside it as the run modes do, landed within the call, and the
/// frame that shows it.
fn deep_step(app: &mut App) {
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire_with(None, petritype::Launch::WAIT)
        .expect("it steps")
        .expect("something fires");
    update(app);
}

/// Takes every flash off, a group's box's and a subnet place's, so that the
/// next check sees only what comes after.
fn clear_flashes(app: &mut App) {
    let mut query = app
        .world_mut()
        .query_filtered::<Entity, Or<(With<GroupFlash>, With<SubnetFlash>)>>();
    let flashed: Vec<Entity> = query.iter(app.world()).collect();
    for entity in flashed {
        app.world_mut()
            .entity_mut(entity)
            .remove::<(GroupFlash, SubnetFlash)>();
    }
}

/// The names of the canvas's groups whose boxes flash.
fn flashing_on_the_canvas(app: &mut App) -> Vec<String> {
    let mut query = app
        .world_mut()
        .query_filtered::<&GroupView, (With<GroupFlash>, Without<InPane>)>();
    query
        .iter(app.world())
        .map(|view| view.name.clone())
        .collect()
}

/// The names of the groups whose boxes flash in the pane whose root is
/// `root`.
fn flashing_in(app: &App, root: Entity) -> Vec<String> {
    let pane = app.world().get::<Pane>(root).expect("a pane");
    pane.index()
        .groups
        .iter()
        .filter(|&&entity| app.world().get::<GroupFlash>(entity).is_some())
        .map(|&entity| app.world().get::<GroupView>(entity).unwrap().name.clone())
        .collect()
}

#[test]
fn a_firing_inside_a_subnet_place_hidden_in_a_closed_group_flashes_the_groups_box() {
    let mut app = closed();
    // `Sort`, then `Pack` into the box's port, each flashing its own box.
    deep_step(&mut app);
    assert_eq!(flashing_on_the_canvas(&mut app), ["Sorting"]);
    clear_flashes(&mut app);
    deep_step(&mut app);
    assert_eq!(flashing_on_the_canvas(&mut app), ["Packing"]);
    clear_flashes(&mut app);

    // `Seal`, inside the box, the box stepping inner first: the box is
    // hidden in `Packing`, whose box flashes for it as for its own `Pack`.
    deep_step(&mut app);
    let net = &app.world().resource::<NetRes>().0;
    assert_eq!(
        net.subnet(BOX).expect("the box's net").count(SEALED),
        1,
        "sealed inside the box"
    );
    assert_eq!(flashing_on_the_canvas(&mut app), ["Packing"]);
    assert_eq!(how_many::<SubnetFlash>(&mut app), 0, "no box of its own");
    let frames = FLASH_DURATION.as_millis() / FRAME.as_millis() + 2;
    for _ in 0..frames {
        update(&mut app);
    }
    assert!(flashing_on_the_canvas(&mut app).is_empty(), "then stops");

    // With every group open, the subnet place's own box flashes, as before,
    // and no group's.
    let mut app = in_process();
    for _ in 0..2 {
        deep_step(&mut app);
    }
    clear_flashes(&mut app);
    deep_step(&mut app);
    let the_box = app.world().resource::<ViewIndex>().places[&BOX];
    assert!(app.world().get::<SubnetFlash>(the_box).is_some());
    assert_eq!(how_many::<GroupFlash>(&mut app), 0);
}

/// A crate holding the box: the subnet place `Crate`, in no group, whose
/// net has the subnet place `Box` in its group `Packing`, and nothing
/// else; inside the box, `Tray -Seal-> Sealed`, with two letters on the
/// tray. Every firing is `Seal`, two levels down.
fn crate_of_the_box() -> Net {
    let mut inside = NetBuilder::new();
    let tray = inside.place::<String>("Tray");
    let sealed = inside.place::<String>("Sealed");
    inside.seed(tray, ["Letter 1".to_owned(), "Letter 2".to_owned()]);
    inside.transition(
        "Seal",
        (TakeArc::new(tray).named("letter"),),
        (sealed.named("sealed").passing_on("letter"),),
        |letter: Lent<String>| (letter.pass_on(),),
    );
    let the_box = inside.build().expect("the box builds");
    let mut middle = NetBuilder::new();
    let packing = middle.group("Packing");
    let box_place = middle.subnet_place("Box", the_box);
    middle.in_group(packing, box_place);
    let the_crate = middle.build().expect("the crate builds");
    let mut b = NetBuilder::new();
    b.subnet_place("Crate", the_crate);
    b.build().expect("the net builds")
}

/// The crate, and the box inside its net.
const CRATE: PlaceId = PlaceId::new(0);
const BOX_IN_THE_CRATE: PlaceId = PlaceId::new(0);

#[test]
fn a_firing_inside_a_hidden_subnet_place_flashes_the_groups_box_in_the_side_panel_and_a_window() {
    let mut app = app_on(
        crate_of_the_box(),
        GroupsAtStart::Closed,
        Layout::default(),
        Duration::ZERO,
    );
    app.world_mut().resource_mut::<SidePanel>().open = true;
    *app.world_mut().resource_mut::<Selection>() = Selection::Place(CRATE);
    app.world_mut()
        .write_message(OpenSubnetWindow { place: CRATE });
    for _ in 0..4 {
        app.update();
    }
    let panel = app.world().resource::<SidePanel>().pane().expect("a panel");
    let window = app
        .world()
        .resource::<InnerWindows>()
        .iter()
        .next()
        .expect("a window")
        .pane;
    for root in [panel, window] {
        assert_eq!(pane_groups(&app, root), groups(&[("Packing", true)]));
    }

    // `Seal` fires inside the box, hidden in the crate's closed `Packing`:
    // that box flashes in both panes, and the crate on the canvas, as ever.
    deep_step(&mut app);
    let the_crate = app.world().resource::<ViewIndex>().places[&CRATE];
    assert!(app.world().get::<SubnetFlash>(the_crate).is_some());
    for root in [panel, window] {
        assert_eq!(flashing_in(&app, root), ["Packing"], "{root:?}");
    }

    // Opened in the side panel alone: there the box flashes, as before, and
    // the window's `Packing` still does.
    app.world_mut()
        .get_mut::<Pane>(panel)
        .expect("the panel")
        .closed_groups_mut()
        .open_all();
    update(&mut app);
    clear_flashes(&mut app);
    deep_step(&mut app);
    let pane = app.world().get::<Pane>(panel).expect("the panel");
    let the_box = pane.index().places[&BOX_IN_THE_CRATE];
    assert!(app.world().get::<SubnetFlash>(the_box).is_some());
    assert!(flashing_in(&app, panel).is_empty());
    assert_eq!(flashing_in(&app, window), ["Packing"]);
}

#[test]
fn under_the_rust_runner_a_firing_inside_the_hidden_box_flashes_packings_box() {
    // Steps until the stepper is ready again, and says whether the box of
    // `Packing` flashed on the canvas meanwhile, and whether a subnet place
    // did.
    let step = |app: &mut App| {
        app.world_mut().resource_mut::<Stepper>().request_fire();
        let (mut boxed, mut own) = (false, false);
        for _ in 0..20 {
            update(app);
            boxed |= flashing_on_the_canvas(app) == ["Packing"];
            own |= how_many::<SubnetFlash>(app) > 0;
        }
        (boxed, own)
    };
    // Closed: `Sort`, `Pack`, then `Seal` inside the box.
    let mut app = under_the_rust_runner(GroupsAtStart::Closed);
    step(&mut app);
    assert_eq!(step(&mut app), (true, false), "Pack, Packing's own");
    assert_eq!(read(&mut app, |view| view.count(TRAY)), 1, "on the tray");
    clear_flashes(&mut app);
    assert_eq!(step(&mut app), (true, false), "Seal, inside the box");
    assert_eq!(read(&mut app, |view| view.count(TRAY)), 0, "sealed");

    // Open: the subnet place flashes, and no group's box.
    let mut app = under_the_rust_runner(GroupsAtStart::Open);
    step(&mut app);
    step(&mut app);
    clear_flashes(&mut app);
    assert_eq!(step(&mut app), (false, true), "Seal, the box's own flash");
}

#[test]
fn repeat_step_through_a_closed_box_takes_every_traveller_in_and_out_and_leaves_nothing_behind() {
    let mut app = app_on(
        trip(),
        GroupsAtStart::Closed,
        Layout::default(),
        Duration::from_millis(100),
    );
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
    for _ in 0..2000 {
        update(&mut app);
        if *app.world().resource::<RunMode>() == RunMode::Idle {
            break;
        }
    }
    assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
    let net = &app.world().resource::<NetRes>().0;
    assert_eq!(net.count(OUT), 2, "both arrived");
    assert_eq!(net.counts().landed, 4);
    for _ in 0..20 {
        update(&mut app);
    }
    assert_eq!(how_many::<Departing>(&mut app), 0);
    assert_eq!(how_many::<Entering>(&mut app), 0);
    assert_eq!(how_many::<Tween>(&mut app), 0);
    assert_eq!(count(&mut app, "Road"), 0);
}

#[test]
fn closing_or_opening_with_tokens_in_flight_leaves_no_stray_token_or_arrow() {
    // Each transition function waits at the gate, so that its firing stays
    // in flight until the test lands it.
    let gate = Gate::default();
    let mut app = app_on(
        trip_gated(&gate),
        GroupsAtStart::Open,
        Layout::default(),
        Duration::from_secs(1),
    );
    let firing = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(LEAVE)
        .expect("Leave can fire")
        .expect("named");
    for _ in 0..20 {
        update(&mut app);
    }
    assert_eq!(how_many::<Departing>(&mut app), 1, "on its way to Leave");
    // Closed with the traveller half-way: laid out again from the net's
    // state, the token in flight dropped, no node of the box left.
    app.world_mut().resource_mut::<ClosedGroups>().close("Road");
    update(&mut app);
    assert_eq!(how_many::<Departing>(&mut app), 0);
    assert_eq!(how_many::<TransitionView>(&mut app), 0);
    assert_eq!(app.world().resource::<ViewIndex>().arcs.len(), 3);
    assert_eq!(how_many::<ArcView>(&mut app), 3, "no arc left over");
    // The firing lands inside the box: nothing travels, the count says it.
    gate.let_through(1);
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .wait(&[firing])
        .unwrap();
    update(&mut app);
    assert_eq!(count(&mut app, "Road"), 1);
    assert_eq!(how_many::<Entering>(&mut app), 0);

    // Out of the box into `Out`, and opened with it on its way.
    let firing = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(ARRIVE)
        .expect("Arrive can fire")
        .expect("named");
    update(&mut app);
    gate.let_through(1);
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .wait(&[firing])
        .unwrap();
    for _ in 0..10 {
        update(&mut app);
    }
    assert_eq!(how_many::<Tween>(&mut app), 1, "out of the box, on its way");
    app.world_mut().resource_mut::<ClosedGroups>().open("Road");
    update(&mut app);
    assert_eq!(how_many::<Tween>(&mut app), 0, "in its slot at once");
    assert_eq!(how_many::<TransitionView>(&mut app), 2);
    assert_eq!(how_many::<ArcView>(&mut app), 6);
    assert_eq!(how_many::<GroupView>(&mut app), 1);
    for _ in 0..70 {
        update(&mut app);
    }
}

#[test]
fn a_subnet_place_in_a_closed_group_is_hidden_with_its_port_and_its_opened_views_stay() {
    let mut app = in_process();
    let panel = panel_on_the_box(&mut app);
    let shown = app.world().resource::<SidePanel>().view().expect("a view");
    let window = window_on_the_box(&mut app);
    app.world_mut()
        .resource_mut::<ClosedGroups>()
        .close("Packing");
    for _ in 0..3 {
        app.update();
    }
    let index = app.world().resource::<ViewIndex>();
    assert!(!index.places.contains_key(&BOX) && !index.places.contains_key(&TRAY));
    let layout = app.world().resource::<LayoutRes>();
    assert!(layout.subnet_box(BOX).is_none());
    assert_eq!(layout.hidden_in(LayoutNode::Place(TRAY)), Some("Packing"));
    // The box stays selected, shown by the box of its group, and the views
    // opened on its net stay as they are.
    assert_eq!(*app.world().resource::<Selection>(), Selection::Place(BOX));
    assert_eq!(app.world().resource::<SidePanel>().view(), Some(shown));
    let pane = app.world().get::<Pane>(panel).expect("the panel");
    assert_the_box_is_framed(&pane_frames(&app, panel), pane.layout());
    let pane = app.world().get::<Pane>(window).expect("the window");
    assert_the_box_is_framed(&pane_frames(&app, window), pane.layout());
}

// ----- closing and opening, per view -----------------------------------------------

#[test]
fn each_view_closes_and_opens_its_own_groups_in_place_and_leaves_the_others_alone() {
    let mut app = in_process();
    let panel = panel_on_the_box(&mut app);
    let window = window_on_the_box(&mut app);
    let pane_entities = |app: &App, root: Entity| {
        app.world()
            .get::<Pane>(root)
            .expect("a pane")
            .index()
            .groups
            .clone()
    };
    assert_eq!(
        canvas_groups(&app),
        groups(&[("Sorting", false), ("Packing", false)])
    );
    assert_eq!(pane_groups(&app, panel), groups(&[("Sealing", false)]));
    assert_eq!(pane_groups(&app, window), groups(&[("Sealing", false)]));
    let (in_panel, in_window) = (pane_entities(&app, panel), pane_entities(&app, window));

    // The canvas closes `Sorting`, laid out again; the panes are not.
    app.world_mut()
        .resource_mut::<ClosedGroups>()
        .close("Sorting");
    app.update();
    assert_eq!(
        canvas_groups(&app),
        groups(&[("Sorting", true), ("Packing", false)])
    );
    let layout = app.world().resource::<LayoutRes>();
    assert_eq!(layout.hidden_in(LayoutNode::Place(SORTED)), Some("Sorting"));
    assert!(layout.group_bounds("Packing").is_some());
    assert_eq!(pane_entities(&app, panel), in_panel, "the panel as it was");
    assert_eq!(pane_entities(&app, window), in_window, "the window too");

    // The panel closes `Sealing`; the canvas and the window as they were.
    let on_canvas = app.world().resource::<ViewIndex>().groups.clone();
    app.world_mut()
        .get_mut::<Pane>(panel)
        .unwrap()
        .closed_groups_mut()
        .close("Sealing");
    app.update();
    assert_eq!(pane_groups(&app, panel), groups(&[("Sealing", true)]));
    let pane = app.world().get::<Pane>(panel).unwrap();
    assert_eq!(
        pane.layout().hidden_in(LayoutNode::Place(INNER_TRAY)),
        Some("Sealing")
    );
    assert!(pane.closed_groups().is_closed("Sealing"));
    assert_eq!(app.world().resource::<ViewIndex>().groups, on_canvas);
    assert_eq!(pane_entities(&app, window), in_window);

    // The window closes all and opens all, on its own.
    let in_panel = pane_entities(&app, panel);
    app.world_mut()
        .get_mut::<Pane>(window)
        .unwrap()
        .closed_groups_mut()
        .close_all();
    app.update();
    assert_eq!(pane_groups(&app, window), groups(&[("Sealing", true)]));
    app.world_mut()
        .get_mut::<Pane>(window)
        .unwrap()
        .closed_groups_mut()
        .open_all();
    app.update();
    let pane = app.world().get::<Pane>(window).unwrap();
    assert_the_box_is_framed(&pane_frames(&app, window), pane.layout());
    assert_eq!(pane_entities(&app, panel), in_panel);
    assert_eq!(app.world().resource::<ViewIndex>().groups, on_canvas);

    // The canvas opens all: framed as at the start.
    app.world_mut().resource_mut::<ClosedGroups>().open_all();
    app.update();
    assert_the_net_is_framed(&app);
}

#[test]
fn a_click_on_a_title_or_a_box_selects_the_group_and_a_double_click_opens_or_closes_it() {
    let mut app = in_process();
    let title = |app: &App| {
        let frame = app
            .world()
            .resource::<LayoutRes>()
            .group_bounds("Sorting")
            .expect("a frame")
            .to_bevy();
        Vec2::new(frame.min.x + 20.0, frame.max.y - 12.0)
    };
    let selection = |app: &App| app.world().resource::<Selection>().clone();
    let sorting = Selection::Group("Sorting".into());

    let at = title(&app);
    click(&mut app, at);
    assert_eq!(selection(&app), sorting, "the title selects it");
    assert!(app.world().resource::<Inspector>().open);
    assert!(!app.world().resource::<ClosedGroups>().is_closed("Sorting"));
    // Off it, on empty canvas: nothing.
    rest(&mut app);
    click(&mut app, Vec2::splat(1.0e5));
    assert_eq!(selection(&app), Selection::None);

    // A double-click on the title closes it; it stays selected.
    rest(&mut app);
    click(&mut app, at);
    click(&mut app, at);
    assert!(app.world().resource::<ClosedGroups>().is_closed("Sorting"));
    assert_eq!(
        canvas_groups(&app),
        groups(&[("Sorting", true), ("Packing", false)])
    );
    assert_eq!(selection(&app), sorting);

    // A click on its box selects it; a double-click opens it again.
    rest(&mut app);
    let centre = box_of(&app, "Sorting").center();
    click(&mut app, Vec2::splat(1.0e5));
    rest(&mut app);
    click(&mut app, centre);
    assert_eq!(selection(&app), sorting, "the box selects it");
    click(&mut app, centre);
    assert!(!app.world().resource::<ClosedGroups>().is_closed("Sorting"));
    assert_the_net_is_framed(&app);
}

#[test]
fn a_double_click_in_the_side_panel_opens_or_closes_the_panels_group_alone() {
    use petritype_bevy::PaneClick;
    let mut app = in_process();
    let root = panel_on_the_box(&mut app);
    let title = {
        let pane = app.world().get::<Pane>(root).unwrap();
        let frame = pane.layout().group_bounds("Sealing").unwrap().to_bevy();
        Vec2::new(frame.min.x + 20.0, frame.max.y - 12.0)
    };
    for _ in 0..2 {
        app.world_mut().write_message(PaneClick {
            pane: root,
            at: title,
        });
        app.update();
    }
    // Laid out again in the next frame.
    app.update();
    let panel = app.world().resource::<SidePanel>();
    assert_eq!(panel.selection, Selection::Group("Sealing".into()));
    assert_eq!(pane_groups(&app, root), groups(&[("Sealing", true)]));
    // The canvas's selection and groups are its own.
    assert_eq!(*app.world().resource::<Selection>(), Selection::Place(BOX));
    assert!(app.world().resource::<ClosedGroups>().closed().is_empty());
}

#[test]
fn the_filter_draws_the_groups_it_shows_open_and_leaves_the_closed_ones_alone() {
    let mut app = closed();
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::group("Packing");
    app.update();
    // `Packing` alone, a plain drawing: `Pack`, and the box with its port.
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.transitions.keys().collect::<Vec<_>>(), [&PACK]);
    assert!(index.places.contains_key(&BOX) && index.places.contains_key(&TRAY));
    // `Sorted`, which `Pack` takes from, is in `Sorting`, which the canvas
    // closes: its box, and the arrow from it.
    assert_eq!(canvas_groups(&app), groups(&[("Sorting", true)]));
    let sorting = group_entity(&app, "Sorting");
    let index = app.world().resource::<ViewIndex>();
    assert!(index.arcs.iter().any(|&entity| {
        let arc = app.world().get::<ArcView>(entity).unwrap();
        arc.from == sorting && arc.to == index.transitions[&PACK]
    }));

    // Both shown: both open, each in its frame.
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::groups(["Sorting", "Packing"]);
    app.update();
    assert_eq!(names(&canvas_frames(&app)), ["Sorting", "Packing"]);
    // The canvas still closes both, for when the filter goes.
    assert_eq!(app.world().resource::<ClosedGroups>().closed().len(), 2);
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::All;
    app.update();
    assert_the_net_is_boxed(&app);
}

// ----- the history through a closed box -------------------------------------------

/// An app on `net` in process with the thumbnail's model beside the
/// mirror, so that the history can be played: its groups as `start` says,
/// each frame waiting for its transition functions and moves instant.
fn recorded(net: Net, start: GroupsAtStart) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .init_resource::<Assets<Image>>()
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(NetRes(net))
        .insert_resource(start)
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    app.update();
    app
}

/// Every history disc in motion, as its motion.
fn motions(app: &mut App) -> Vec<Motion> {
    let mut query = app.world_mut().query::<&Motion>();
    query.iter(app.world()).copied().collect()
}

/// Runs frames until no history disc is in motion, then asserts what the
/// discs at rest show: in each place drawn, as many as the history's fold
/// counts there, at the place's slots; none on a transition hidden in a
/// box; and the places hidden in a box drawing none.
#[track_caller]
fn assert_history_at_rest(app: &mut App) {
    for _ in 0..60 {
        if motions(app).is_empty() {
            break;
        }
        app.update();
    }
    assert!(motions(app).is_empty(), "the motion ends");
    let fold = app
        .world_mut()
        .resource_mut::<History>()
        .fold()
        .cloned()
        .expect("a fold");
    let layout = app.world().resource::<LayoutRes>().0.clone();
    let drawn: Vec<PlaceId> = app
        .world()
        .resource::<ViewIndex>()
        .places
        .keys()
        .copied()
        .collect();
    let mut discs = app.world_mut().query::<(&HistoryDisc, &Transform)>();
    let mut counts: HashMap<PlaceId, usize> = HashMap::new();
    for (disc, at) in discs.iter(app.world()) {
        assert!(drawn.contains(&disc.place), "{disc:?} in a place drawn");
        let slot = layout
            .position_of_token(disc.place, disc.slot)
            .expect("a slot")
            .to_bevy();
        assert!(
            at.translation.truncate().distance(slot) < 1e-3,
            "{disc:?} at its slot"
        );
        *counts.entry(disc.place).or_default() += 1;
    }
    for place in drawn {
        let expected = fold.place(place).map_or(0, |p| p.count);
        assert_eq!(
            counts.get(&place).copied().unwrap_or(0),
            expected,
            "{place:?}"
        );
    }
    let mut held = app.world_mut().query::<&InFlightDisc>();
    for disc in held.iter(app.world()) {
        assert!(
            layout.position_of_transition(disc.transition).is_some(),
            "{disc:?}: none on a hidden transition"
        );
    }
}

#[test]
fn the_history_moves_its_discs_through_a_closed_box_and_leaves_none_behind_when_the_box_opens_or_closes()
 {
    // The trip, `Road` closed, walked to the end under Repeat Step: a launch
    // and a landing for each leg of each traveller.
    let mut app = recorded(trip(), GroupsAtStart::Closed);
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
    for _ in 0..400 {
        update(&mut app);
        if *app.world().resource::<RunMode>() == RunMode::Idle {
            break;
        }
    }
    assert_eq!(app.world().resource::<NetRes>().0.count(OUT), 2);
    {
        let mut history = app.world_mut().resource_mut::<History>();
        history.toggle();
        assert_eq!(history.mode(), HistoryMode::Events, "on by event");
    }
    update(&mut app);
    let (first, last) = app.world().resource::<History>().range().expect("a range");
    let road = box_of(&app, "Road");

    // Back from the newest to the oldest, and forward again: each disc that
    // moves goes into the box or comes out of it at its edge, and at rest
    // the discs are the fold's.
    let mut through = 0;
    for forward in [false, true] {
        for _ in first..last {
            let mut history = app.world_mut().resource_mut::<History>();
            if forward {
                history.step_forward();
            } else {
                history.step_back();
            }
            update(&mut app);
            for motion in motions(&mut app) {
                if let Some(via) = motion.via {
                    assert!(on_the_edge(road, via), "{motion:?} at the box's edge");
                    through += 1;
                }
            }
            assert_history_at_rest(&mut app);
        }
    }
    // Two into the box and two out of it, each way, less the oldest entry,
    // which no step goes over.
    assert!(
        through >= 6,
        "into and out of the box, both ways: {through}"
    );

    // A step that takes a traveller from `Home` into the box, opened half
    // way: the motion ends at once, the drawing laid out again with the
    // fold's discs in every place, `On Road` among them, and none on `Leave`
    // though the fold has it in flight.
    let events = app
        .world()
        .resource::<History>()
        .events()
        .expect("a log")
        .clone();
    let launch = (first + 1..=last)
        .find(|&k| {
            matches!(
                events.get(k).map(|logged| &logged.entry),
                Some(Entry::Launched { transition, .. }) if *transition == LEAVE
            )
        })
        .expect("a launch of Leave");
    app.world_mut().resource_mut::<History>().seek(launch - 1);
    update(&mut app);
    assert_history_at_rest(&mut app);
    app.world_mut().resource_mut::<History>().step_forward();
    update(&mut app);
    for _ in 0..5 {
        update(&mut app);
    }
    assert_eq!(motions(&mut app).len(), 1, "on its way into the box");
    app.world_mut().resource_mut::<ClosedGroups>().open("Road");
    update(&mut app);
    assert!(motions(&mut app).is_empty(), "finished at once");
    assert!(
        app.world()
            .resource::<ViewIndex>()
            .places
            .contains_key(&ON_ROAD),
        "opened"
    );
    assert_history_at_rest(&mut app);
    let mut held = app.world_mut().query::<&InFlightDisc>();
    assert_eq!(
        held.iter(app.world()).count(),
        0,
        "a jump draws none in flight"
    );

    // Open, the next step moves through the transitions' centres, as for a
    // net with no groups; closed half way, nothing is left behind.
    app.world_mut().resource_mut::<History>().step_forward();
    update(&mut app);
    let layout = app.world().resource::<LayoutRes>().0.clone();
    let centres = [LEAVE, ARRIVE].map(|t| layout.position_of_transition(t).unwrap().to_bevy());
    let moving = motions(&mut app);
    assert!(!moving.is_empty());
    for motion in moving {
        if let Some(via) = motion.via {
            assert!(centres.contains(&via), "{motion:?} through a centre");
        }
    }
    update(&mut app);
    app.world_mut().resource_mut::<ClosedGroups>().close("Road");
    update(&mut app);
    assert!(motions(&mut app).is_empty(), "finished at once");
    assert_history_at_rest(&mut app);

    // The history off: no disc of any kind remains.
    app.world_mut().resource_mut::<History>().toggle();
    update(&mut app);
    assert_eq!(how_many::<HistoryDisc>(&mut app), 0);
    assert_eq!(how_many::<InFlightDisc>(&mut app), 0);
    assert_eq!(how_many::<Motion>(&mut app), 0);
}

// ----- under the Rust runner -------------------------------------------------------

#[test]
fn the_rust_runner_draws_the_frames_the_net_in_process_draws() {
    let here = in_process();
    let mut app = under_the_rust_runner(GroupsAtStart::Open);
    assert_eq!(read(&mut app, |view| view.groups()), ["Sorting", "Packing"]);
    let groups: Vec<Option<String>> = read(&mut app, |view| {
        view.places().into_iter().map(|place| place.group).collect()
    });
    // The box's port carries none: it goes where its box goes.
    assert_eq!(
        groups,
        [None, Some("Sorting".into()), Some("Packing".into()), None]
    );
    assert_the_net_is_framed(&app);
    assert_eq!(canvas_frames(&app), canvas_frames(&here));
}

#[test]
fn the_rust_runner_frames_the_boxs_own_group_in_the_side_panel_and_on_the_canvas() {
    let mut here = in_process();
    let here_root = panel_on_the_box(&mut here);
    let mut app = under_the_rust_runner(GroupsAtStart::Open);
    let root = panel_on_the_box(&mut app);
    for _ in 0..4 {
        update(&mut app);
    }
    let frames = pane_frames(&app, root);
    let pane = app.world().get::<Pane>(root).expect("the pane");
    assert_the_box_is_framed(&frames, pane.layout());
    assert_eq!(frames, pane_frames(&here, here_root));

    // Descended into, the box's net on the canvas, and back up.
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend_subnet(BOX)
    );
    for _ in 0..3 {
        update(&mut app);
    }
    assert_eq!(read(&mut app, |view| view.groups()), ["Sealing"]);
    let frames = canvas_frames(&app);
    assert_the_box_is_framed(&frames, app.world().resource::<LayoutRes>());
    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    update(&mut app);
    assert_the_net_is_framed(&app);
}

#[test]
fn the_rust_runner_starts_closed_counts_a_step_and_opens_as_the_net_in_process_does() {
    let here = closed();
    let boxes = |app: &App| -> Vec<(String, Rect)> {
        let layout = app.world().resource::<LayoutRes>();
        layout
            .group_names()
            .map(|name| {
                let drawn = layout.group_box(name).expect("a box");
                (name.to_string(), drawn.bounds().to_bevy())
            })
            .collect()
    };
    let mut app = under_the_rust_runner(GroupsAtStart::Closed);
    assert_the_net_is_boxed(&app);
    assert_eq!(boxes(&app), boxes(&here));

    // A step: `Sort` takes the letter from `Inbox` into the closed
    // `Sorting`, whose box counts it.
    app.world_mut().resource_mut::<Stepper>().request_fire();
    for _ in 0..20 {
        update(&mut app);
        if count(&mut app, "Sorting") == 1 {
            break;
        }
    }
    assert_eq!(count(&mut app, "Sorting"), 1);
    assert!(app.world().resource::<ViewIndex>().tokens.is_empty());
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(how_many::<Departing>(&mut app), 0);

    // The side panel on the box, whose own group starts closed there.
    let root = panel_on_the_box(&mut app);
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(pane_groups(&app, root), groups(&[("Sealing", true)]));
    app.world_mut()
        .get_mut::<Pane>(root)
        .unwrap()
        .closed_groups_mut()
        .open_all();
    update(&mut app);
    let pane = app.world().get::<Pane>(root).unwrap();
    assert_the_box_is_framed(&pane_frames(&app, root), pane.layout());
    assert_the_net_is_boxed_but_for_the_letter(&app);

    // Opened on the canvas: the frames the net in process draws, the
    // letter in `Sorted`.
    app.world_mut().resource_mut::<ClosedGroups>().open_all();
    update(&mut app);
    assert_the_net_is_framed(&app);
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 1);
}

/// The canvas still draws both boxes, after the letter left `Inbox`.
#[track_caller]
fn assert_the_net_is_boxed_but_for_the_letter(app: &App) {
    assert_eq!(
        canvas_groups(app),
        groups(&[("Sorting", true), ("Packing", true)])
    );
    assert!(app.world().resource::<ViewIndex>().tokens.is_empty());
}

// ----- the examples ----------------------------------------------------------------

/// The `remote` example, whose `--open-groups` asks for every group open.
#[path = "../examples/remote.rs"]
#[allow(dead_code)]
mod remote_example;

#[test]
fn the_remote_examples_open_groups_flag_is_read_in_every_form() {
    let open = |line: &str| {
        remote_example::parse(line.split_whitespace().map(str::to_string))
            .map(|args| args.open_groups)
    };
    assert_eq!(open("--net groups -- parcel_runner"), Ok(false));
    assert_eq!(
        open("--net groups --open-groups -- parcel_runner"),
        Ok(true)
    );
    assert_eq!(
        open("--server https://example --net 7 --open-groups"),
        Ok(true)
    );
    assert_eq!(open("--open-groups --attach 127.0.0.1:7878"), Ok(true));
    // After `--`, it is the command's.
    assert_eq!(
        open("--net groups -- parcel_runner --open-groups"),
        Ok(false)
    );
    assert_eq!(open("--open-groups"), Err(false), "no net to show");
}

/// The `hike` example, whose net is a hiker's energy that three groups take
/// and put back.
#[path = "../examples/hike.rs"]
#[allow(dead_code)]
mod hike;

/// The hike walked to its end: every leg walked, the snack eaten and both
/// benches rested at.
fn hike_to_the_end(app: &mut App) {
    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
    for _ in 0..200 {
        update(app);
        if *app.world().resource::<RunMode>() == RunMode::Idle {
            break;
        }
    }
    let net = &app.world().resource::<NetRes>().0;
    let count = |name: &str| net.count(net.place_named(name).unwrap());
    assert_eq!(
        (count("Walked"), count("Eaten"), count("Rested At")),
        (4, 1, 2)
    );
}

#[test]
fn the_hike_example_frames_its_three_groups_round_the_energy_they_share() {
    let mut app = app_on(
        hike::build().expect("the hike builds"),
        GroupsAtStart::Open,
        Layout::default(),
        Duration::ZERO,
    );
    let frames = canvas_frames(&app);
    assert_eq!(names(&frames), ["Walk", "Eat", "Rest"]);
    let net = &app.world().resource::<NetRes>().0;
    let energy = net.place_named("Energy").expect("Energy");
    let layout = app.world().resource::<LayoutRes>();
    assert_eq!(layout.group_of(LayoutNode::Place(energy)), None);
    let at = layout.position_of_place(energy).unwrap().to_bevy();
    assert!(frames.iter().all(|(_, frame)| !frame.contains(at)));

    // Walked to the end, the frames as they were.
    hike_to_the_end(&mut app);
    assert_eq!(canvas_frames(&app), frames);
}

#[test]
fn the_hike_example_starts_as_three_boxes_and_the_energy_they_share() {
    let mut app = app_on(
        hike::build().expect("the hike builds"),
        GroupsAtStart::Closed,
        Layout::default(),
        Duration::ZERO,
    );
    assert_eq!(
        canvas_groups(&app),
        groups(&[("Walk", true), ("Eat", true), ("Rest", true)])
    );
    let net = &app.world().resource::<NetRes>().0;
    let energy = net.place_named("Energy").expect("Energy");
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.places.keys().collect::<Vec<_>>(), [&energy]);
    // Between the energy and each box an arrow in, drawn as the take with a
    // filter it stands for, and one out, the new energy put back; and from
    // `Eat`'s box into `Rest`'s, the inhibitor arc on the pack.
    let (walk, eat, rest) = (
        group_entity(&app, "Walk"),
        group_entity(&app, "Eat"),
        group_entity(&app, "Rest"),
    );
    let at = index.places[&energy];
    let arrows: HashSet<(Entity, Entity, ArcViewKind)> = index
        .arcs
        .iter()
        .map(|&entity| {
            let arc = app.world().get::<ArcView>(entity).unwrap();
            (arc.from, arc.to, arc.kind)
        })
        .collect();
    let take = ArcViewKind::Input(InputArc::new(InputDoes::Take, Count::One).with_filter());
    let inhibitor = ArcViewKind::Input(InputArc::new(InputDoes::Inhibit, Count::Number(1)));
    assert_eq!(
        arrows,
        HashSet::from([
            (at, walk, take),
            (at, eat, take),
            (at, rest, take),
            (walk, at, ArcViewKind::Output),
            (eat, at, ArcViewKind::Output),
            (rest, at, ArcViewKind::Output),
            (eat, rest, inhibitor),
        ])
    );
    let counts = |app: &mut App| (count(app, "Walk"), count(app, "Eat"), count(app, "Rest"));
    assert_eq!(counts(&mut app), (4, 1, 2));

    // Walked to the end inside the boxes: the counts hold, every leg,
    // snack and bench still inside.
    hike_to_the_end(&mut app);
    assert_eq!(counts(&mut app), (4, 1, 2));

    // Reset builds the hike again from the same function: the trail
    // walked again from its start.
    app.insert_resource(NetFactory::new(hike::build));
    app.world_mut().write_message(ResetNet);
    update(&mut app);
    update(&mut app);
    let net = &app.world().resource::<NetRes>().0;
    assert!(net.is_resettable());
    assert_eq!(net.count(net.place_named("Walked").unwrap()), 0);
    assert_eq!(net.count(net.place_named("Trail").unwrap()), 4);
    assert_eq!(counts(&mut app), (4, 1, 2));
}
