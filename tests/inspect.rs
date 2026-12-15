//! The selection, the firing statistics and the camera, headless.
//!
//! Like `tests/mirror.rs`, every app here runs `MinimalPlugins` with time
//! stepped by hand. The camera tests add [`CameraPlugin`] with a primary
//! `Window` and a `Camera2d` spawned by hand, and press keys and buttons by
//! writing the input resources directly: there is no `InputPlugin` to clear
//! them, so a test releases and clears what it pressed.

use std::error::Error;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bevy::input::gestures::PinchGesture;
use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::input::touch::TouchPhase;
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use bevy::window::{PrimaryWindow, WindowResolution};
use petritype::{Lent, Net, NetBuilder, PlaceRef, TakeArc, TransitionId};
use petritype_bevy::{
    BAR_HEIGHT, CameraPlugin, CanvasClick, Epoch, Executor, FiringStats, FitMargin, GroupsAtStart,
    INSPECTOR_WIDTH, Inspector, LayoutRes, MirrorPlugin, NetFactory, NetRes, Pace, ResetNet,
    RunMode, Selection, ToBevy, TokenView, ViewCamera, ViewFilter, ZOOM_RANGE, fit_room, fit_view,
    screen_to_world, zoom_about,
};

const FRAME: Duration = Duration::from_millis(16);
const WINDOW: Vec2 = Vec2::new(1000.0, 700.0);

/// `A -> Move -> B -> Pass -> C`, seeded into `A`, declared resettable.
fn chain() -> Result<Net, petritype::BuildError> {
    let mut b = NetBuilder::new();
    b.resettable();
    let a = b.place::<u32>("A");
    let bb = b.place::<u32>("B");
    let c = b.place::<u32>("C");
    b.seed(a, [1, 2, 3]);
    b.transition(
        "Move",
        (TakeArc::new(a).named("n"),),
        (bb.named("bb").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    b.transition(
        "Pass",
        (TakeArc::new(bb).named("n"),),
        (c.named("c"),),
        |n: Lent<u32>| (*n + 1,),
    );
    b.build()
}

#[derive(Debug)]
struct Boom;

impl fmt::Display for Boom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("boom")
    }
}

impl Error for Boom {}

/// `A -> Flaky -> Out`: the first call fails, its token staying where it
/// was, and the rest succeed.
fn flaky() -> (Net, TransitionId, PlaceRef<u32>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let out = b.place::<u32>("Out");
    b.seed(a, [1]);
    let t = b
        .transition(
            "Flaky",
            (TakeArc::new(a).named("n"),),
            (out.named("out").passing_on("n"),),
            move |n: Lent<u32>| {
                if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err(Boom)
                } else {
                    Ok((n.pass_on(),))
                }
            },
        )
        .id();
    (b.build().expect("the net builds"), t, a)
}

fn headless(net: Net) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(net))
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    app
}

/// The headless app plus the camera: a primary window, a 2D camera, and
/// input resources nobody clears but the test.
fn with_camera(net: Net) -> App {
    let mut app = headless(net);
    app.init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_plugins(CameraPlugin);
    let mut window = Window {
        resolution: WindowResolution::new(WINDOW.x as u32, WINDOW.y as u32),
        ..default()
    };
    window.set_cursor_position(Some(Vec2::new(500.0, 400.0)));
    app.world_mut().spawn((window, PrimaryWindow));
    app.world_mut().spawn(Camera2d);
    app
}

fn selection(app: &App) -> Selection {
    app.world().resource::<Selection>().clone()
}

fn click(app: &mut App, world: Vec2) {
    app.world_mut().write_message(CanvasClick { world });
    app.update();
}

fn place_at(app: &App, name: &str) -> Vec2 {
    let net = &app.world().resource::<NetRes>().0;
    let id = net.place_named(name).expect("a place by that name");
    app.world()
        .resource::<LayoutRes>()
        .position_of_place(id)
        .expect("placed")
        .to_bevy()
}

fn transition_at(app: &App, name: &str) -> Vec2 {
    let net = &app.world().resource::<NetRes>().0;
    let id = net
        .transition_named(name)
        .expect("a transition by that name");
    app.world()
        .resource::<LayoutRes>()
        .position_of_transition(id)
        .expect("placed")
        .to_bevy()
}

fn run_to_quiescence(app: &mut App) {
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    for _ in 0..200 {
        app.update();
        if *app.world().resource::<RunMode>() == RunMode::Idle {
            return;
        }
    }
    panic!("never went idle");
}

fn camera(app: &mut App) -> (Vec2, f32) {
    let mut query = app
        .world_mut()
        .query_filtered::<(&Transform, &Projection), With<Camera2d>>();
    let (transform, projection) = query.single(app.world()).expect("one camera");
    let Projection::Orthographic(ortho) = projection else {
        panic!("a 2D camera is orthographic");
    };
    (transform.translation.truncate(), ortho.scale)
}

fn view(app: &App) -> ViewCamera {
    *app.world().resource::<ViewCamera>()
}

fn set_cursor(app: &mut App, at: Vec2) {
    let mut query = app
        .world_mut()
        .query_filtered::<&mut Window, With<PrimaryWindow>>();
    query
        .single_mut(app.world_mut())
        .expect("a window")
        .set_cursor_position(Some(at));
}

fn press<T: Copy + Eq + std::hash::Hash + Send + Sync + 'static>(app: &mut App, input: T) {
    app.world_mut()
        .resource_mut::<ButtonInput<T>>()
        .press(input);
}

fn release<T: Copy + Eq + std::hash::Hash + Send + Sync + 'static>(app: &mut App, input: T) {
    app.world_mut()
        .resource_mut::<ButtonInput<T>>()
        .release(input);
}

fn clear_input(app: &mut App) {
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .clear();
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .clear();
}

fn wheel(app: &mut App, unit: MouseScrollUnit, y: f32) {
    let window = app
        .world_mut()
        .query_filtered::<Entity, With<PrimaryWindow>>()
        .single(app.world())
        .expect("a window");
    app.world_mut().write_message(MouseWheel {
        unit,
        x: 0.0,
        y,
        window,
        phase: TouchPhase::Moved,
    });
}

// ----- selection ----------------------------------------------------------

#[test]
fn clicks_select_places_transitions_and_tokens_and_empty_canvas_clears() {
    let mut app = headless(chain().unwrap());
    app.update();
    assert_eq!(selection(&app), Selection::None);
    assert!(!app.world().resource::<Inspector>().open, "hidden at first");

    let net = &app.world().resource::<NetRes>().0;
    let (b, mv) = (
        net.place_named("B").unwrap(),
        net.transition_named("Move").unwrap(),
    );
    // B is empty, so a click in it is on the place itself.
    let at = place_at(&app, "B");
    click(&mut app, at);
    assert_eq!(selection(&app), Selection::Place(b));
    assert!(
        app.world().resource::<Inspector>().open,
        "a click on a node opens the inspector"
    );

    let at = transition_at(&app, "Move");
    click(&mut app, at);
    assert_eq!(selection(&app), Selection::Transition(mv));

    // A token sits on top of its place, and wins.
    let (token, place, at) = {
        let mut query = app.world_mut().query::<(&TokenView, &Transform)>();
        let (view, at) = query.iter(app.world()).next().expect("a token");
        (view.id, view.place, at.translation.truncate())
    };
    click(&mut app, at);
    assert_eq!(selection(&app), Selection::Token { place, token });

    click(&mut app, Vec2::new(10_000.0, 10_000.0));
    assert_eq!(selection(&app), Selection::None, "empty canvas clears");
    assert!(
        app.world().resource::<Inspector>().open,
        "clearing the selection leaves the panel open"
    );
}

#[test]
fn a_reset_clears_the_selection() {
    let mut app = headless(chain().unwrap());
    app.insert_resource(NetFactory::new(chain));
    app.update();
    let at = place_at(&app, "C");
    click(&mut app, at);
    assert!(matches!(selection(&app), Selection::Place(_)));

    app.world_mut().write_message(ResetNet);
    app.update();
    assert_eq!(selection(&app), Selection::None);
}

// ----- firing statistics --------------------------------------------------

#[test]
fn firings_are_counted_per_transition() {
    let mut app = headless(chain().unwrap());
    app.update();
    run_to_quiescence(&mut app);
    let net = &app.world().resource::<NetRes>().0;
    let (mv, pass) = (
        net.transition_named("Move").unwrap(),
        net.transition_named("Pass").unwrap(),
    );
    let stats = app.world().resource::<FiringStats>();
    assert_eq!(stats.fired(mv), 3);
    assert_eq!(stats.fired(pass), 3);
    assert_eq!(stats.last_failure(mv), None);
}

#[test]
fn a_failure_is_kept_until_the_next_success_and_a_reset_forgets_everything() {
    let (net, flaky_t, _) = flaky();
    let mut app = headless(net);
    app.update();

    // One firing at a time: the first fails, and its token stays.
    app.world_mut()
        .resource_mut::<petritype_bevy::Stepper>()
        .request_fire();
    for _ in 0..20 {
        app.update();
    }
    {
        let stats = app.world().resource::<FiringStats>();
        assert_eq!(stats.fired(flaky_t), 0);
        assert_eq!(stats.last_failure(flaky_t), Some("boom"));
    }

    run_to_quiescence(&mut app);
    {
        let stats = app.world().resource::<FiringStats>();
        assert_eq!(stats.fired(flaky_t), 1);
        assert_eq!(
            stats.last_failure(flaky_t),
            None,
            "a success clears the failure"
        );
    }

    // A reset: the chain net replaces this one, and what was recorded
    // about the old net is gone.
    let mut app = headless(chain().unwrap());
    app.insert_resource(NetFactory::new(chain));
    app.update();
    run_to_quiescence(&mut app);
    let mv = app
        .world()
        .resource::<NetRes>()
        .0
        .transition_named("Move")
        .unwrap();
    assert_eq!(app.world().resource::<FiringStats>().fired(mv), 3);
    app.world_mut().write_message(ResetNet);
    app.update();
    let stats = app.world().resource::<FiringStats>();
    assert_eq!(stats.fired(mv), 0, "reset starts the counts again");
    let net = &app.world().resource::<NetRes>().0;
    assert_eq!(
        stats.epoch(),
        Some(Epoch::Local {
            net: net.id(),
            topology: net.topology_counter()
        })
    );
}

// ----- camera maths -------------------------------------------------------

#[test]
fn zooming_keeps_the_point_under_the_cursor_and_clamps() {
    let camera = Vec2::new(30.0, -20.0);
    let scale = 2.0;
    let cursor = Vec2::new(700.0, 150.0);
    let anchor = screen_to_world(cursor, WINDOW, camera, scale);

    for factor in [0.5, 0.9, 1.25, 3.0] {
        let (moved, new_scale) = zoom_about(camera, scale, anchor, factor, (0.01, 100.0));
        assert!((new_scale - scale * factor).abs() < 1e-5);
        let after = screen_to_world(cursor, WINDOW, moved, new_scale);
        assert!(
            after.distance(anchor) < 1e-3,
            "factor {factor}: {after} != {anchor}"
        );
    }

    // Clamped at both ends, and the anchor still holds at the clamp.
    let (moved, clamped) = zoom_about(camera, scale, anchor, 0.001, (0.5, 8.0));
    assert_eq!(clamped, 0.5);
    assert!(screen_to_world(cursor, WINDOW, moved, clamped).distance(anchor) < 1e-3);
    let (_, clamped) = zoom_about(camera, scale, anchor, 1000.0, (0.5, 8.0));
    assert_eq!(clamped, 8.0);
}

#[test]
fn the_fit_leaves_room_for_the_bar_and_the_open_inspector() {
    let closed = fit_room(WINDOW, false);
    assert_eq!(closed.min, Vec2::new(0.0, BAR_HEIGHT));
    assert_eq!(closed.max, WINDOW);
    let open = fit_room(WINDOW, true);
    assert_eq!(open.min, Vec2::new(0.0, BAR_HEIGHT));
    assert_eq!(open.max, Vec2::new(WINDOW.x - INSPECTOR_WIDTH, WINDOW.y));

    // A drawing framed in the room is centred in it, edge to edge on its
    // tighter axis.
    let bounds = Rect::from_center_size(Vec2::new(100.0, 50.0), Vec2::new(400.0, 1200.0));
    for room in [closed, open] {
        let (camera, scale) = fit_view(bounds, WINDOW, room);
        let centre = screen_to_world(room.center(), WINDOW, camera, scale);
        assert!(centre.distance(bounds.center()) < 1e-3);
        let expected = (bounds.width() / room.width()).max(bounds.height() / room.height());
        assert!((scale - expected).abs() < 1e-5);
    }
}

// ----- the camera, driven ---------------------------------------------------

#[test]
fn panning_and_zooming_turn_auto_fit_off_and_f_or_reset_turn_it_back_on() {
    let mut app = with_camera(chain().unwrap());
    app.insert_resource(NetFactory::new(chain));
    app.update();
    let (framed_at, framed_scale) = camera(&mut app);
    assert!(view(&app).auto_fit);
    assert_eq!(framed_scale, view(&app).fit_scale());

    // The wheel zooms in about the cursor.
    let cursor = Vec2::new(600.0, 300.0);
    set_cursor(&mut app, cursor);
    let anchor = screen_to_world(cursor, WINDOW, framed_at, framed_scale);
    wheel(&mut app, MouseScrollUnit::Line, 3.0);
    app.update();
    let (at, scale) = camera(&mut app);
    assert!(scale < framed_scale, "scrolling up zooms in");
    assert!(screen_to_world(cursor, WINDOW, at, scale).distance(anchor) < 1e-2);
    assert!(!view(&app).auto_fit);

    // F frames the net again.
    press(&mut app, KeyCode::KeyF);
    app.update();
    release(&mut app, KeyCode::KeyF);
    clear_input(&mut app);
    assert!(view(&app).auto_fit);
    assert_eq!(camera(&mut app), (framed_at, framed_scale));

    // A pixel scroll and a pinch zoom too, and never past the limits.
    for _ in 0..50 {
        wheel(&mut app, MouseScrollUnit::Pixel, 400.0);
        app.world_mut().write_message(PinchGesture(0.5));
        app.update();
    }
    let (_, scale) = camera(&mut app);
    assert!((scale - framed_scale / ZOOM_RANGE).abs() < 1e-4);
    assert!(!view(&app).auto_fit);

    // A reset frames it again.
    app.world_mut().write_message(ResetNet);
    app.update();
    app.update();
    assert!(view(&app).auto_fit);
    assert_eq!(camera(&mut app), (framed_at, framed_scale));
}

#[test]
fn a_drag_pans_and_a_press_in_place_is_a_click() {
    let mut app = with_camera(chain().unwrap());
    app.update();
    let (framed_at, scale) = camera(&mut app);

    // A drag: the drawing follows the pointer.
    let start = Vec2::new(400.0, 400.0);
    set_cursor(&mut app, start);
    press(&mut app, MouseButton::Left);
    app.update();
    clear_input(&mut app);
    set_cursor(&mut app, start + Vec2::new(50.0, 20.0));
    app.update();
    release(&mut app, MouseButton::Left);
    app.update();
    clear_input(&mut app);
    let (at, _) = camera(&mut app);
    assert_eq!(at, framed_at + Vec2::new(-50.0, 20.0) * scale);
    assert!(!view(&app).auto_fit);
    assert_eq!(selection(&app), Selection::None, "a drag selects nothing");

    // A press and a release a couple of pixels apart, over Move: a click.
    let mv = app
        .world()
        .resource::<NetRes>()
        .0
        .transition_named("Move")
        .unwrap();
    let (at, scale) = camera(&mut app);
    let world = transition_at(&app, "Move");
    let screen = Vec2::new(
        (world.x - at.x) / scale + WINDOW.x / 2.0,
        WINDOW.y / 2.0 - (world.y - at.y) / scale,
    );
    set_cursor(&mut app, screen);
    press(&mut app, MouseButton::Left);
    app.update();
    clear_input(&mut app);
    set_cursor(&mut app, screen + Vec2::new(2.0, 1.0));
    release(&mut app, MouseButton::Left);
    app.update();
    app.update();
    clear_input(&mut app);
    assert_eq!(camera(&mut app).0, at, "a click does not pan");
    assert_eq!(selection(&app), Selection::Transition(mv));
    assert!(app.world().resource::<Inspector>().open);
}

#[test]
fn the_camera_reframes_when_the_inspector_opens_while_fitting() {
    let mut app = with_camera(chain().unwrap());
    app.update();
    let closed = camera(&mut app);
    app.world_mut().resource_mut::<Inspector>().open = true;
    app.update();
    let open = camera(&mut app);
    assert_ne!(open, closed, "the drawing moves out from under the panel");
    assert!(open.1 >= closed.1, "a narrower room never zooms in");
}

#[test]
fn changing_the_view_filter_frames_the_net_again() {
    let mut app = with_camera(two_groups());
    app.update();
    app.update();
    let whole = camera(&mut app);

    // Panning turns auto-fit off; a filter change turns it back on and
    // frames what is now shown.
    set_cursor(&mut app, Vec2::new(600.0, 300.0));
    wheel(&mut app, MouseScrollUnit::Line, 3.0);
    app.update();
    assert!(!view(&app).auto_fit);
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::group("A");
    app.update();
    app.update();
    assert!(view(&app).auto_fit);
    assert_ne!(camera(&mut app), whole, "a different drawing, framed anew");
}

/// `In A -Go A-> Out B`, with `In A` and `Go A` in the group `A` and `Out
/// B` in `B`.
fn two_groups() -> Net {
    let mut b = NetBuilder::new();
    let group_a = b.group("A");
    let group_b = b.group("B");
    let a = b.place::<u32>("In A");
    let out = b.place::<u32>("Out B");
    b.in_group(group_a, a);
    b.in_group(group_b, out);
    b.seed(a, [1]);
    b.transition(
        "Go A",
        (TakeArc::new(a).named("n"),),
        (out.named("out").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    )
    .group(group_a);
    b.build().unwrap()
}

/// A camera app with a net of two groups and a hand-set auto-fit.
fn filter_app() -> App {
    with_camera(two_groups())
}

#[test]
fn the_camera_frames_every_group_and_the_nodes_in_none() {
    // `Lone` in no group beside the two groups' frames.
    let mut b = NetBuilder::new();
    let group_a = b.group("A");
    let a = b.place::<u32>("In A");
    let out = b.place::<u32>("Out A");
    let lone = b.place::<u32>("Lone");
    b.in_group(group_a, a);
    b.in_group(group_a, out);
    b.transition(
        "Go A",
        (TakeArc::new(a).named("n"),),
        (out.named("out").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    )
    .group(group_a);
    let lone = lone.id();
    // The open drawing: the frame and the place in no group.
    let mut app = with_camera(b.build().unwrap());
    app.insert_resource(GroupsAtStart::Open);
    app.update();
    app.update();
    let layout = app.world().resource::<LayoutRes>();
    let frame = layout.group_bounds("A").expect("the frame").to_bevy();
    let lone_at = layout.position_of_place(lone).unwrap().to_bevy();
    assert!(
        !frame.contains(lone_at),
        "the place in no group has no frame"
    );
    // What the camera shows holds the frame and the place in no group.
    let (centre, scale) = camera(&mut app);
    let half = WINDOW / 2.0 * scale;
    let shown = Rect::from_center_half_size(centre, half);
    assert!(shown.contains(frame.min) && shown.contains(frame.max));
    assert!(shown.contains(lone_at));
}

#[test]
fn the_camera_frames_a_closed_groups_box_and_the_nodes_in_none() {
    // `Lone` in no group beside the group `A`, closed at the start.
    let mut b = NetBuilder::new();
    let group_a = b.group("A");
    let a = b.place::<u32>("In A");
    let out = b.place::<u32>("Out A");
    let lone = b.place::<u32>("Lone");
    b.in_group(group_a, a);
    b.in_group(group_a, out);
    b.transition(
        "Go A",
        (TakeArc::new(a).named("n"),),
        (out.named("out").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    )
    .group(group_a);
    let lone = lone.id();
    let mut app = with_camera(b.build().unwrap());
    app.update();
    app.update();
    let layout = app.world().resource::<LayoutRes>();
    let drawn = layout.group_box("A").expect("the box").bounds().to_bevy();
    let lone_at = layout.position_of_place(lone).unwrap().to_bevy();
    let (centre, scale) = camera(&mut app);
    let half = WINDOW / 2.0 * scale;
    let shown = Rect::from_center_half_size(centre, half);
    assert!(shown.contains(drawn.min) && shown.contains(drawn.max));
    assert!(shown.contains(lone_at));
}

#[test]
fn the_filter_the_app_starts_with_does_not_turn_auto_fit_back_on() {
    let mut app = filter_app();
    app.world_mut().resource_mut::<ViewCamera>().auto_fit = false;
    for _ in 0..3 {
        app.update();
    }
    assert!(!view(&app).auto_fit);
}

#[test]
fn writing_an_equal_filter_every_frame_leaves_the_camera_alone() {
    let mut app = filter_app();
    app.update();
    app.update();
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::group("A");
    app.update();
    app.update();

    set_cursor(&mut app, Vec2::new(600.0, 300.0));
    wheel(&mut app, MouseScrollUnit::Line, 3.0);
    app.update();
    assert!(!view(&app).auto_fit);
    for _ in 0..3 {
        // The same value, through `ResMut`: flagged as changed, not different.
        *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::group("A");
        app.update();
    }
    assert!(!view(&app).auto_fit, "an equal write is not a new filter");
}

#[test]
fn changing_from_one_group_to_a_set_refits_the_camera() {
    let mut app = filter_app();
    app.update();
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::group("A");
    app.update();
    app.update();

    set_cursor(&mut app, Vec2::new(600.0, 300.0));
    wheel(&mut app, MouseScrollUnit::Line, 3.0);
    app.update();
    assert!(!view(&app).auto_fit);
    *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::groups(["A", "B"]);
    app.update();
    app.update();
    assert!(view(&app).auto_fit, "a different drawing, framed anew");
}

#[test]
fn a_fit_margin_comes_off_the_room_and_the_fit_keeps_the_net_out_of_it() {
    // Zero changes nothing.
    for open in [false, true] {
        let room = fit_room(WINDOW, open);
        assert_eq!(FitMargin::default().shrink(room), room);
    }

    let margin = FitMargin {
        top: 60.0,
        right: 10.0,
        bottom: 30.0,
        left: 20.0,
    };
    for open in [false, true] {
        let room = fit_room(WINDOW, open);
        let shrunk = margin.shrink(room);
        assert_eq!(shrunk.min, room.min + Vec2::new(20.0, 60.0));
        assert_eq!(shrunk.max, room.max - Vec2::new(10.0, 30.0));

        // The net frames inside the shrunk room, centred in it.
        let bounds = Rect::from_center_size(Vec2::new(100.0, 50.0), Vec2::new(400.0, 1200.0));
        let (camera, scale) = fit_view(bounds, WINDOW, shrunk);
        let centre = screen_to_world(shrunk.center(), WINDOW, camera, scale);
        assert!(centre.distance(bounds.center()) < 1e-3);
        // Its corners land inside the shrunk room, and so clear of the
        // bar's strip of the toolbar the app put under it.
        let on_screen = |world: Vec2| {
            Vec2::new(
                WINDOW.x / 2.0 + (world.x - camera.x) / scale,
                WINDOW.y / 2.0 - (world.y - camera.y) / scale,
            )
        };
        for corner in [bounds.min, bounds.max] {
            let at = on_screen(corner);
            assert!(
                at.x >= shrunk.min.x - 1e-2 && at.x <= shrunk.max.x + 1e-2,
                "{at}"
            );
            assert!(
                at.y >= shrunk.min.y - 1e-2 && at.y <= shrunk.max.y + 1e-2,
                "{at}"
            );
        }
        assert!(
            scale > fit_view(bounds, WINDOW, room).1,
            "less room, a smaller drawing"
        );
    }

    // Negative amounts count as zero; huge ones leave a pixel, never an
    // inverted room.
    let room = fit_room(WINDOW, false);
    assert_eq!(FitMargin::all(-5.0).shrink(room), room);
    let squeezed = FitMargin::all(1.0e6).shrink(room);
    assert!(squeezed.width() >= 1.0 && squeezed.height() >= 1.0);
}

#[test]
fn the_camera_frames_the_net_below_the_fit_margin_and_reframes_when_it_changes() {
    let mut app = with_camera(chain().unwrap());
    app.update();
    app.update();
    let plain = camera(&mut app);
    assert!(view(&app).auto_fit);

    app.insert_resource(FitMargin {
        top: 200.0,
        ..default()
    });
    app.update();
    app.update();
    let (centre, scale) = camera(&mut app);
    assert_eq!(scale, view(&app).fit_scale());
    assert!(scale >= plain.1, "less room, a drawing no larger");
    assert_ne!((centre, scale), plain, "the margin moved the framing");
    // The framed drawing's centre (the world point in the middle of the
    // plain room) is now in the middle of what is left.
    let framed = screen_to_world(fit_room(WINDOW, false).center(), WINDOW, plain.0, plain.1);
    let room = FitMargin {
        top: 200.0,
        ..default()
    }
    .shrink(fit_room(WINDOW, false));
    let at = screen_to_world(room.center(), WINDOW, centre, scale);
    assert!(at.distance(framed) < 1.0, "{at} vs {framed}");

    // Back to nothing: the plain framing again.
    app.insert_resource(FitMargin::default());
    app.update();
    app.update();
    assert_eq!(camera(&mut app), plain);
}
