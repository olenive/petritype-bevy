//! Groups, headless (DESIGN §3.13): a group is a named set of places and
//! transitions of one net, set in its definition, that only drawings read.
//! Every view draws each group of the net it shows in a frame titled with
//! the group's name, with no setting to turn them on: the canvas, the side
//! panel and an inner window, for a net in process and for a remote one.
//! The nodes in no group have no frame.
//!
//! The net is the protocol's conformance net `groups` (§11), built by the
//! Rust runner's example nets, included by path: `Inbox`, in no group;
//! `Sorted` and `Sort` in the group `Sorting`; the subnet place `Box` and
//! `Pack` in `Packing`, `Pack` putting the letter into the box's port
//! `Tray`. Inside the box, its own group `Sealing` holds `Tray` and `Seal`,
//! and `Sealed` is in none. The same net is drawn in process and from the
//! Rust runner's state machine in process, and gives the same frames;
//! `tests/remote_process.rs` draws it from both real runners.

mod common;

use common::*;
use petritype_bevy::{
    CanvasClick, EdgeView, GroupView, InnerWindows, LayoutNode, LayoutRes, NetRes,
    OpenSubnetWindow, Pane, SidePanel, ToBevy, ViewFilter,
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

/// One frame as a view draws it: the group's name, and its frame in the
/// view's own coordinates.
type Frame = (String, Rect);

/// The net, as the runner builds it.
fn groups_net() -> Net {
    nets::groups::groups(&Params::new()).expect("the net builds")
}

/// An app on the net in process, bodies inline and moves instant.
fn in_process() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(groups_net()))
        .insert_resource(petritype_bevy::Executor::Inline)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    app.update();
    app
}

/// An app live on the net under the Rust runner's state machine, in
/// process.
fn under_the_rust_runner() -> App {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(nets::groups_registry()),
        Some("groups"),
        json!({}),
    ));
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

/// The names of `frames`.
fn names(frames: &[Frame]) -> Vec<&str> {
    frames.iter().map(|(name, _)| name.as_str()).collect()
}

/// Whether `inner` lies within `outer`.
fn within(outer: Rect, inner: Rect) -> bool {
    outer.contains(inner.min) && outer.contains(inner.max)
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

/// Asserts what a view of the net itself draws: a frame for each group in
/// declared order, its members inside it, the box in its group's frame
/// with its port, `Inbox` outside every frame, and the edges from `Inbox`
/// and out of `Sorted` crossing a frame.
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
    // fainter; the edges inside a frame are not.
    let crossing: HashSet<(Entity, Entity)> = index
        .edges
        .iter()
        .map(|&e| *app.world().get::<EdgeView>(e).unwrap())
        .filter(|edge| edge.cross_group)
        .map(|edge| (edge.from, edge.to))
        .collect();
    assert_eq!(
        crossing,
        HashSet::from([
            (index.places[&INBOX], index.transitions[&SORT]),
            (index.places[&SORTED], index.transitions[&PACK]),
        ])
    );
}

/// Asserts what a view of the box's own net draws: its one group,
/// `Sealing`, framed round the port and `Seal`, and `Sealed` outside it.
#[track_caller]
fn assert_the_box_is_framed(frames: &[Frame], layout: &petritype_bevy::Layout) {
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

// ----- in process ------------------------------------------------------------------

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
fn every_group_is_drawn_open_whatever_the_layout_resource_asks() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(groups_net()))
        .insert_resource(LayoutRes(
            petritype_bevy::Layout::default().with_closed(["Sorting", "Packing"]),
        ));
    app.update();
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
    app.world_mut()
        .write_message(OpenSubnetWindow { place: BOX });
    for _ in 0..3 {
        app.update();
    }
    let window = app
        .world()
        .resource::<InnerWindows>()
        .iter()
        .next()
        .cloned()
        .expect("a window");
    let frames = pane_frames(&app, window.pane);
    let pane = app.world().get::<Pane>(window.pane).expect("its pane");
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

// ----- under the Rust runner -------------------------------------------------------

#[test]
fn the_rust_runner_draws_the_frames_the_net_in_process_draws() {
    let here = in_process();
    let mut app = under_the_rust_runner();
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
    let mut app = under_the_rust_runner();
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

// ----- the example -----------------------------------------------------------------

/// The `hike` example, whose net is a walker's energy shared by two groups.
#[path = "../examples/hike.rs"]
#[allow(dead_code)]
mod hike;

#[test]
fn the_hike_example_frames_its_two_groups_round_the_energy_they_share() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(hike::build().expect("the hike builds")))
        .insert_resource(petritype_bevy::Executor::Inline)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    app.update();
    let frames = canvas_frames(&app);
    assert_eq!(names(&frames), ["Walk", "Eat"]);
    let net = &app.world().resource::<NetRes>().0;
    let energy = net.place_named("Energy").expect("Energy");
    let layout = app.world().resource::<LayoutRes>();
    assert_eq!(layout.group_of(LayoutNode::Place(energy)), None);
    let at = layout.position_of_place(energy).unwrap().to_bevy();
    assert!(frames.iter().all(|(_, frame)| !frame.contains(at)));

    // Walked to the end, the frames as they were.
    *app.world_mut().resource_mut::<petritype_bevy::RunMode>() =
        petritype_bevy::RunMode::RepeatStep;
    for _ in 0..200 {
        app.update();
        if *app.world().resource::<petritype_bevy::RunMode>() == petritype_bevy::RunMode::Idle {
            break;
        }
    }
    let net = &app.world().resource::<NetRes>().0;
    assert_eq!(net.count(net.place_named("Walked").unwrap()), 4);
    assert_eq!(canvas_frames(&app), frames);
}
