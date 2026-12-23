//! The mirror, the run modes and the layout, headless.
//!
//! Every app here runs `MinimalPlugins` plus [`MirrorPlugin`]: no window, no
//! renderer, no font. [`RenderPlugin`](petritype_bevy::RenderPlugin) is
//! exercised only by `examples/parcel.rs`.
//!
//! Time is driven by hand with `TimeUpdateStrategy::ManualDuration`, so a
//! frame is exactly [`FRAME`] long whatever the machine is doing. Transition
//! functions run with [`Executor::Blocking`] unless a test says otherwise,
//! and token moves take zero time unless a test sets a [`Pace`], so every
//! run is the same sequence of frames.

use std::collections::HashSet;
use std::error::Error;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use petritype::{
    BuildError, Filter, Guard, Launch, Lent, Net, NetBuilder, PlaceId, PlaceRef, TakeArc, TokenId,
    TransitionId,
};
use petritype_bevy::{
    ArcView, Departing, Direction, Epoch, Executor, FiringStats, Generation, GhostSide, GhostView,
    Ghosting, GroupView, GroupsAtStart, Layout, LayoutNode, LayoutRes, MirrorPlugin, MirrorSystems,
    NetFactory, NetRes, Pace, Paint, Palette, PlaceState, PlaceView, Point, ResetNet, RunMode,
    Selection, Stepper, TOKENS_DRAWN, Theme, ThemePlugin, ToBevy, TokenOverflow, TokenView,
    TransitionState, TransitionView, Tween, ViaGhost, ViewFilter, ViewIndex,
};
use serde_json::json;

mod common;
use common::FirePhase;

/// How much time one `app.update()` takes, as far as the app is concerned.
const FRAME: Duration = Duration::from_millis(16);

/// How long a test waits for a transition function's return it has let
/// through before it fails: only a hang outlasts it.
const PATIENCE: Duration = Duration::from_secs(20);

/// A three-place chain with the handles a test needs to poke it.
struct Chain {
    net: Net,
    a: PlaceRef<u32>,
    b: PlaceRef<u32>,
    c: PlaceRef<u32>,
    t1: TransitionId,
    t2: TransitionId,
}

/// `A -> Move -> B -> Pass -> C`, seeded into `A`.
fn chain(seed: impl IntoIterator<Item = u32>) -> Chain {
    chain_with(seed, false, false)
}

/// The same chain, declared resettable if asked, and with `C` a port if
/// asked: the one place of the encapsulated chain where a token from outside
/// comes in or leaves.
fn chain_with(seed: impl IntoIterator<Item = u32>, resettable: bool, c_is_port: bool) -> Chain {
    chain_gated(seed, resettable, c_is_port, &common::Gate::opened())
}

/// [`chain_with`], every transition function waiting at `gate`.
fn chain_gated(
    seed: impl IntoIterator<Item = u32>,
    resettable: bool,
    c_is_port: bool,
    gate: &common::Gate,
) -> Chain {
    let (moving, passing) = (gate.clone(), gate.clone());
    let mut builder = NetBuilder::new();
    if resettable {
        builder.resettable();
    }
    let a = builder.place::<u32>("A");
    let b = builder.place::<u32>("B");
    let c = builder.place::<u32>("C");
    if c_is_port {
        builder.port(c);
    }
    builder.seed(a, seed);
    let t1 = builder
        .transition(
            "Move",
            (TakeArc::new(a).named("n"),),
            (b.named("b").passing_on("n"),),
            move |n: Lent<u32>| {
                moving.wait();
                (n.pass_on(),)
            },
        )
        .id();
    let t2 = builder
        .transition(
            "Pass",
            (TakeArc::new(b).named("n"),),
            (c.named("c"),),
            move |n: Lent<u32>| {
                passing.wait();
                (*n + 1,)
            },
        )
        .id();
    Chain {
        net: builder.build().expect("the net builds"),
        a,
        b,
        c,
        t1,
        t2,
    }
}

/// The error a failing transition function returns.
#[derive(Debug)]
struct Boom;

impl fmt::Display for Boom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("boom")
    }
}

impl Error for Boom {}

/// `A -> Boom` (always fails) beside `D -> Fine` (always works). `A`
/// holds 1, 2 and 3, and `Boom` takes the 2, from the middle of the place.
///
/// `Boom` is declared first, so the default selector picks it while `A`
/// holds the 2.
fn failing() -> (Net, TransitionId, TransitionId, PlaceRef<u32>) {
    failing_gated(&common::Gate::opened())
}

/// [`failing`], `Boom`'s transition function waiting at `gate` before it
/// fails.
fn failing_gated(gate: &common::Gate) -> (Net, TransitionId, TransitionId, PlaceRef<u32>) {
    let booming = gate.clone();
    let mut builder = NetBuilder::new();
    let a = builder.place::<u32>("A");
    let d = builder.place::<u32>("D");
    let out = builder.place::<u32>("Out");
    let fine_out = builder.place::<u32>("Fine Out");
    builder.seed(a, [1, 2, 3]);
    builder.seed(d, [9]);
    let boom = builder
        .transition(
            "Boom",
            (TakeArc::new(a)
                .filter(Filter::function("two", |n: &u32| *n == 2))
                .named("n"),),
            (out.named("out"),),
            move |_n: Lent<u32>| {
                booming.wait();
                Err::<(u32,), Boom>(Boom)
            },
        )
        .id();
    let fine = builder
        .transition(
            "Fine",
            (TakeArc::new(d).named("n"),),
            (fine_out.named("fine_out").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .id();
    (builder.build().expect("the net builds"), boom, fine, a)
}

/// The parcel net of `examples/parcel.rs`, petritype-rs's own
/// (`common::parcel_distribution_net`), with its node ids: Receiving, Sort,
/// Sorting, Stage, Staging Area, Dispatch Truck, Dispatched and Dispatch
/// Last Truck.
fn parcel() -> (Net, Vec<LayoutNode>) {
    let centre =
        common::parcel_distribution_net::build_parcel_distribution().expect("the net builds");
    let named = |name: &str| {
        centre
            .net
            .transition_named(name)
            .unwrap_or_else(|| panic!("no transition {name}"))
    };
    let order = vec![
        LayoutNode::Place(centre.receiving.id()),
        LayoutNode::Transition(named("Sort")),
        LayoutNode::Place(centre.sorting.id()),
        LayoutNode::Transition(named("Stage")),
        LayoutNode::Place(centre.staging.id()),
        LayoutNode::Transition(centre.dispatch_truck),
        LayoutNode::Place(centre.dispatched.id()),
        LayoutNode::Transition(centre.dispatch_last_truck),
    ];
    (centre.net, order)
}

/// An app with the mirror and nothing else: no window, no renderer. Each
/// frame waits for the transition functions of the firings it launches, and
/// tokens move instantly.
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

fn set_mode(app: &mut App, mode: RunMode) {
    *app.world_mut().resource_mut::<RunMode>() = mode;
}

fn mode(app: &App) -> RunMode {
    *app.world().resource::<RunMode>()
}

fn phase(app: &App) -> FirePhase {
    FirePhase::of(app.world().resource::<Stepper>())
}

fn net(app: &App) -> &Net {
    &app.world().resource::<NetRes>().0
}

/// Every token in the net, by id.
fn tokens_in_net(app: &App) -> HashSet<TokenId> {
    let net = net(app);
    let places: Vec<PlaceId> = net.places().map(|(id, _)| id).collect();
    let mut tokens = HashSet::new();
    for place in places {
        tokens.extend(net.tokens(place).map(|(token, _)| token));
    }
    tokens
}

/// Every token entity in the world, by the id it stands for.
fn token_entities(app: &mut App) -> HashSet<TokenId> {
    let mut query = app.world_mut().query::<&TokenView>();
    query.iter(app.world()).map(|view| view.id).collect()
}

/// The invariant: after any update, the `TokenView`s *are* the marking.
///
/// Checked against both the world and [`ViewIndex`], because the two are
/// written in the same breath and a bug in either is a bug in the mirror.
/// Departing tokens are not `TokenView`s, so they do not count.
#[track_caller]
fn assert_mirror_exact(app: &mut App) {
    let expected = tokens_in_net(app);
    let indexed: HashSet<TokenId> = app
        .world()
        .resource::<ViewIndex>()
        .tokens
        .keys()
        .copied()
        .collect();
    assert_eq!(indexed, expected, "ViewIndex does not match the marking");
    assert_eq!(
        token_entities(app),
        expected,
        "the token entities do not match the marking"
    );
}

/// Runs one update and checks the invariant.
#[track_caller]
fn update(app: &mut App) {
    app.update();
    assert_mirror_exact(app);
}

/// Updates until `done` holds, at most `max` times, and says how many it
/// took. With `pause`, sleeps that long between frames, for transition
/// functions on real threads.
#[track_caller]
fn run_until(
    app: &mut App,
    max: usize,
    pause: Option<Duration>,
    mut done: impl FnMut(&mut App) -> bool,
) -> usize {
    for frame in 1..=max {
        update(app);
        if done(app) {
            return frame;
        }
        if let Some(pause) = pause {
            std::thread::sleep(pause);
        }
    }
    panic!("not done after {max} updates");
}

/// How the mirror is drawing a transition right now.
fn state_of(app: &mut App, transition: TransitionId) -> TransitionState {
    let mut query = app.world_mut().query::<&TransitionView>();
    query
        .iter(app.world())
        .find(|view| view.id == transition)
        .map(|view| view.state)
        .expect("the transition has a view entity")
}

/// How many entities carry a given component.
fn count_of<C: Component>(app: &mut App) -> usize {
    let mut query = app.world_mut().query::<&C>();
    query.iter(app.world()).count()
}

/// Where a token entity's current move started, if it is moving.
fn tween_start(app: &mut App, token: TokenId) -> Option<Vec2> {
    let entity = app.world().resource::<ViewIndex>().tokens[&token];
    app.world().get::<Tween>(entity).map(|t| t.from)
}

/// Where a token entity is.
fn token_position(app: &mut App, token: TokenId) -> Vec2 {
    let entity = app.world().resource::<ViewIndex>().tokens[&token];
    app.world()
        .get::<Transform>(entity)
        .expect("a token has a transform")
        .translation
        .truncate()
}

fn layout(app: &App) -> &Layout {
    app.world().resource::<LayoutRes>()
}

// ----- the view -----------------------------------------------------------

#[test]
fn building_the_view_spawns_one_entity_per_node_arc_and_token() {
    let chain = chain([1, 2, 3]);
    let mut app = headless(chain.net);

    update(&mut app);

    assert_eq!(count_of::<PlaceView>(&mut app), 3, "A, B, C");
    assert_eq!(count_of::<TransitionView>(&mut app), 2, "Move, Pass");
    assert_eq!(count_of::<ArcView>(&mut app), 4, "one in and one out each");
    assert_eq!(count_of::<TokenView>(&mut app), 3, "the three seeds");

    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.places.len(), 3);
    assert_eq!(index.transitions.len(), 2);
    assert_eq!(index.tokens.len(), 3);
    assert_eq!(index.arcs.len(), 4);
    assert_eq!(
        index.epoch(),
        Some(Epoch::Local {
            net: net(&app).id(),
            topology: 0
        }),
        "built once, from the net"
    );

    // Every view entity carries a `Name`, for an inspector.
    let names = count_of::<Name>(&mut app);
    assert_eq!(names, 3 + 2 + 4 + 3, "a name on every view entity");

    // Nothing fired: the app starts idle.
    assert_eq!(net(&app).counts().landed, 0);
    assert_eq!(mode(&app), RunMode::Idle);
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Enabled);
    assert_eq!(state_of(&mut app, chain.t2), TransitionState::Idle);
}

#[test]
fn idle_never_fires() {
    let chain = chain([1, 2, 3]);
    let mut app = headless(chain.net);

    let mut before = HashSet::new();
    for step in 0..20 {
        update(&mut app);
        if step == 0 {
            before = tokens_in_net(&app);
        }
    }

    assert_eq!(net(&app).counts().landed, 0);
    assert_eq!(tokens_in_net(&app), before, "the marking never moved");
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Enabled);
}

#[test]
fn external_input_and_removal_reach_the_view() {
    let chain = chain_with([], false, true);
    let mut app = headless(chain.net);

    update(&mut app);
    assert_eq!(count_of::<TokenView>(&mut app), 0, "nothing was seeded");

    let token = app.world_mut().resource_mut::<NetRes>().0.put(chain.c, 42);
    update(&mut app);
    assert_eq!(count_of::<TokenView>(&mut app), 1);
    let slot = layout(&app)
        .position_of_token(chain.c.id(), 0)
        .unwrap()
        .to_bevy();
    assert_eq!(
        token_position(&mut app, token),
        slot,
        "a token from outside snaps into its slot"
    );

    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .remove(chain.c.id(), token)
        .expect("the token is there");
    update(&mut app);
    assert_eq!(count_of::<TokenView>(&mut app), 0);
    assert_eq!(count_of::<Departing>(&mut app), 0, "removed, not consumed");
}

#[test]
fn a_full_place_draws_nineteen_tokens_and_hides_the_rest() {
    let chain = chain(0..25);
    let mut app = headless(chain.net);
    update(&mut app);

    assert_eq!(count_of::<TokenView>(&mut app), 25);
    assert_eq!(count_of::<TokenOverflow>(&mut app), 25 - TOKENS_DRAWN);

    let layout = layout(&app);
    let slots: Vec<Vec2> = (0..TOKENS_DRAWN)
        .map(|k| layout.token_offset(k).unwrap().to_bevy())
        .collect();
    assert_eq!(slots[0], Vec2::ZERO, "the first token sits at the centre");
    for (i, a) in slots.iter().enumerate() {
        assert!(
            a.length() + layout.token_radius <= layout.place_radius,
            "slot {i} is inside the place"
        );
        for b in &slots[i + 1..] {
            assert!(
                a.distance(*b) >= 2.0 * layout.token_radius,
                "tokens do not overlap"
            );
        }
    }
    assert_eq!(layout.token_offset(TOKENS_DRAWN), None);
}

#[test]
fn switching_a_transition_restyles_it() {
    let chain = chain([1]);
    let mut app = headless(chain.net);

    update(&mut app);
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Enabled);

    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .switch_off(chain.t1)
        .expect("the transition exists");
    update(&mut app);
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::SwitchedOff);

    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .switch_on(chain.t1)
        .expect("the transition exists");
    update(&mut app);
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Enabled);
}

#[test]
fn a_staged_firing_is_running_between_its_halves() {
    // Move waits at the gate, so that it stays in flight until the test
    // lands it.
    let gate = common::Gate::default();
    let chain = chain_gated([5], false, false, &gate);
    let mut app = headless(chain.net);
    update(&mut app);

    let firing = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(chain.t1)
        .expect("Move is enabled")
        .expect("named");
    update(&mut app);

    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Running);
    assert_eq!(
        count_of::<TokenView>(&mut app),
        0,
        "the input left its place at launch"
    );
    let a = app.world().resource::<ViewIndex>().places[&chain.a.id()];
    assert_eq!(
        app.world().get::<PlaceView>(a).unwrap().state,
        PlaceState::InputSelected
    );

    gate.let_through(1);
    let landed = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .wait(&[firing])
        .expect("this firing is ours");
    assert!(landed[0].landed());
    update(&mut app);

    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Idle);
    assert_eq!(state_of(&mut app, chain.t2), TransitionState::Enabled);
    assert_eq!(count_of::<TokenView>(&mut app), 1, "the output landed");
    let b = app.world().resource::<ViewIndex>().places[&chain.b.id()];
    assert_eq!(
        app.world().get::<PlaceView>(b).unwrap().state,
        PlaceState::OutputSelected
    );
}

// ----- the layout ---------------------------------------------------------

#[test]
fn the_parcel_net_is_a_column_with_its_trucks_side_by_side_and_two_back_arcs() {
    let (net, order) = parcel();
    let mut app = headless(net);
    update(&mut app);

    let layout = layout(&app);
    let at = |node: LayoutNode| {
        layout
            .position_of(node)
            .expect("every node is placed")
            .to_bevy()
    };
    let rank = |node: LayoutNode| layout.placement(node).expect("placed").rank;
    // The line from Receiving to Dispatched is one column, a rank apart.
    let column = at(order[0]).x;
    let line = [0, 1, 2, 3, 4, 6].map(|k| order[k]);
    for (&node, expected) in line.iter().zip([0, 1, 2, 3, 4, 6]) {
        assert_eq!(rank(node), expected, "{node:?}");
        assert!(
            (at(node).x - column).abs() < 1e-3,
            "{node:?} is in the column"
        );
    }
    for pair in line.windows(2) {
        assert!(at(pair[1]).y < at(pair[0]).y - 100.0, "{pair:?}");
    }
    // The two trucks share the rank between the platform and Dispatched,
    // either side of the column, in declaration order.
    let (truck, last) = (order[5], order[7]);
    assert_eq!((rank(truck), rank(last)), (5, 5));
    assert!((at(truck).y - at(last).y).abs() < 1e-3);
    assert!(at(truck).x < column && column < at(last).x);
    assert!((column - at(truck).x - (at(last).x - column)).abs() < 1e-3);

    // Each truck writes back to the platform: the two back-arcs, each
    // drawn curved; the last truck's inhibitor arcs run forward.
    let back: HashSet<(LayoutNode, LayoutNode)> = layout.back_arcs().collect();
    assert_eq!(back, HashSet::from([(truck, order[4]), (last, order[4])]));
    let mut arcs = app.world_mut().query::<&ArcView>();
    let curved = arcs.iter(app.world()).filter(|e| e.back).count();
    assert_eq!(curved, 2, "and they are the arcs drawn curved");
}

/// A net of `Load`, which takes a token of `From` while its guard,
/// `guard` named, says yes, or none for `None`.
fn loader(guard: Option<&'static str>) -> Net {
    let mut b = NetBuilder::new();
    let from = b.place::<u32>("From");
    let to = b.place::<u32>("To");
    let mut load = b.transition(
        "Load",
        (TakeArc::new(from).named("parcel"),),
        (to.named("parcel").passing_on("parcel"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    if let Some(name) = guard {
        load.guard(Guard::function(name, ("parcel",), |_: &u32| true));
    }
    b.build().expect("the net builds")
}

/// Every transition box of the net the canvas shows is the size the
/// layout was configured with, widened for the widest guard and laid out
/// for: built again for another net, it starts from that size again, and a
/// size set on the layout since is the one it starts from then.
#[test]
fn the_canvas_widens_its_transitions_for_their_guards_from_the_configured_size() {
    let long = "a_guard_whose_name_is_long_enough_to_need_a_wider_box";
    let mut app = headless(loader(Some(long)));
    app.world_mut().resource_mut::<LayoutRes>().transition_size = Point::new(150.0, 60.0);
    update(&mut app);
    // `[` and `]` around it, 7.2 a character rounded up, and 8 a side.
    let wide = ((long.len() + 2) * 36).div_ceil(5) as f32 + 16.0;
    assert_eq!(layout(&app).transition_size, Point::new(wide, 60.0));

    app.insert_resource(NetRes(loader(None)));
    update(&mut app);
    assert_eq!(
        layout(&app).transition_size,
        Point::new(150.0, 60.0),
        "the configured size again"
    );

    app.world_mut().resource_mut::<LayoutRes>().transition_size = Point::new(100.0, 30.0);
    app.insert_resource(NetRes(loader(Some("fits"))));
    update(&mut app);
    assert_eq!(
        layout(&app).transition_size,
        Point::new(100.0, 40.0),
        "a size set since, made tall enough for a name and a guard"
    );
}

#[test]
fn a_branching_net_shares_a_rank_in_a_deterministic_order() {
    let build = || {
        let mut b = NetBuilder::new();
        let source = b.place::<u32>("Source");
        let left = b.place::<u32>("Left Out");
        let right = b.place::<u32>("Right Out");
        let go_left = b
            .transition(
                "Go Left",
                (TakeArc::new(source).named("n"),),
                (left.named("left").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .id();
        let go_right = b
            .transition(
                "Go Right",
                (TakeArc::new(source).named("n"),),
                (right.named("right").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .id();
        let net = b.build().expect("the net builds");
        (net, source.id(), left.id(), right.id(), go_left, go_right)
    };
    let (net, source, left, right, go_left, go_right) = build();

    let mut layout = Layout::default();
    layout.compute(&net);
    let at = |node| layout.placement(node).unwrap();

    assert_eq!(at(LayoutNode::Place(source)).rank, 0);
    for node in [
        LayoutNode::Transition(go_left),
        LayoutNode::Transition(go_right),
    ] {
        assert_eq!(at(node).rank, 1);
    }
    let (tl, tr) = (
        at(LayoutNode::Transition(go_left)),
        at(LayoutNode::Transition(go_right)),
    );
    assert_eq!(tl.position.y, tr.position.y, "one rank, one row");
    assert!(
        tl.position.x < tr.position.x,
        "declaration order, left first"
    );
    assert!((tr.position.x - tl.position.x - layout.node_sep).abs() < 1e-3);
    let (pl, pr) = (
        at(LayoutNode::Place(left)).position,
        at(LayoutNode::Place(right)).position,
    );
    assert!(pl.x < pr.x, "each output under its own transition");
    assert!(
        (at(LayoutNode::Place(source)).position.x - (tl.position.x + tr.position.x) / 2.0).abs()
            < 1e-3,
        "the source is centred over the branches"
    );
    assert_eq!(layout.back_arcs().count(), 0);

    // The same net laid out again comes out the same.
    let (again, ..) = build();
    let mut second = Layout::default();
    second.compute(&again);
    assert_eq!(second, layout, "deterministic");

    // Left to right: the ranks run along x instead.
    let mut sideways = Layout::default().with_direction(Direction::LeftRight);
    sideways.compute(&net);
    let s = sideways.position_of_place(source).unwrap();
    let t = sideways.position_of_transition(go_left).unwrap();
    assert!(t.x > s.x, "rank 1 is to the right of rank 0");
}

// ----- Repeat Step --------------------------------------------------------

/// A step's firing that lands while its input is still on its way, here
/// in the frame that launches it (`Executor::Blocking`), sends what it made
/// out of the transition only once the input could have arrived: the
/// output's move waits one move, so the step reads as in, then out
/// (DESIGN §4.4), as a remote net's does.
#[test]
fn a_step_that_lands_at_once_sends_its_output_out_once_its_input_is_in() {
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let out = b.place::<u32>("B");
    b.seed(a, [7]);
    let t = b
        .transition(
            "Make",
            (TakeArc::new(a).named("n"),),
            (out.named("out"),),
            |n: Lent<u32>| (*n + 1,),
        )
        .id();
    let mut app = headless(b.build().expect("the net builds"));
    app.insert_resource(Pace {
        step_tween: FRAME * 3,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);

    app.world_mut().resource_mut::<Stepper>().request_fire();
    update(&mut app);
    assert_eq!(phase(&app), FirePhase::Absorbing(t));
    assert_eq!(net(&app).counts().landed, 1, "landed at its launch");
    assert_eq!(
        count_of::<Departing>(&mut app),
        1,
        "the input is travelling"
    );
    let made = net(&app).tokens(out.id()).next().expect("made").0;
    let entity = app.world().resource::<ViewIndex>().tokens[&made];
    let tween = *app.world().get::<Tween>(entity).expect("on its way");
    let centre = layout(&app).position_of_transition(t).unwrap().to_bevy();
    assert_eq!(tween.from, centre, "out of the transition");
    assert_eq!(tween.delay, FRAME * 3, "once the input's move is over");

    run_until(&mut app, 20, None, |app| phase(app) == FirePhase::Ready);
    let slot = layout(&app)
        .position_of_token(out.id(), 0)
        .unwrap()
        .to_bevy();
    assert_eq!(token_position(&mut app, made), slot, "and lands");
}

/// A single step launches the net's choice, its transition function
/// starting then, waits for the input to reach the transition and for the
/// firing to land, and draws the output out. The firing lands when its
/// function has returned, whatever the animation: here the function waits
/// at a gate until the input has arrived.
#[test]
fn a_single_step_launches_runs_waits_and_lands() {
    // A transition function that counts its calls, so the test can see when
    // it ran, and then waits at the gate.
    let calls = Arc::new(AtomicUsize::new(0));
    let gate = common::Gate::default();
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let out = b.place::<u32>("B");
    b.seed(a, [7]);
    let (counter, moving) = (Arc::clone(&calls), gate.clone());
    let t = b
        .transition(
            "Move",
            (TakeArc::new(a).named("n"),),
            (out.named("out").passing_on("n"),),
            move |n: Lent<u32>| {
                counter.fetch_add(1, Ordering::SeqCst);
                moving.wait();
                (n.pass_on(),)
            },
        )
        .id();
    let mut app = headless(b.build().expect("the net builds"));
    // Slow enough to watch: three frames per move. The transition function
    // runs on a thread, as it does by default.
    app.insert_resource(Pace {
        step_tween: FRAME * 3,
        activate_tween: Duration::ZERO,
    })
    .insert_resource(Executor::Threads);
    update(&mut app);

    app.world_mut().resource_mut::<Stepper>().request_fire();
    update(&mut app);
    assert_eq!(phase(&app), FirePhase::Absorbing(t));
    assert_eq!(state_of(&mut app, t), TransitionState::Selected);
    assert_eq!(
        count_of::<Departing>(&mut app),
        1,
        "the input is travelling"
    );
    let started = std::time::Instant::now();
    while calls.load(Ordering::SeqCst) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the transition function starts"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(net(&app).in_flight(), [t], "the firing is launched");
    assert_eq!(
        net(&app).counts().landed,
        0,
        "its transition function has not returned"
    );
    assert_eq!(
        count_of::<TokenView>(&mut app),
        0,
        "and nothing is drawn out"
    );

    let frames = run_until(&mut app, 20, None, |app| {
        matches!(phase(app), FirePhase::Running(_))
    });
    assert!(frames >= 2, "the move took its time");
    assert_eq!(count_of::<Departing>(&mut app), 0, "absorbed");
    assert_eq!(net(&app).counts().landed, 0, "and the firing still runs");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the transition function ran once"
    );

    gate.open();

    run_until(&mut app, 200, Some(Duration::from_millis(1)), |app| {
        matches!(phase(app), FirePhase::Settling(_))
    });
    assert_eq!(net(&app).counts().landed, 1, "landed");
    let produced = *tokens_in_net(&app).iter().next().unwrap();
    let centre = layout(&app).position_of_transition(t).unwrap().to_bevy();
    assert_eq!(
        tween_start(&mut app, produced),
        Some(centre),
        "the output starts at the transition"
    );

    run_until(&mut app, 20, None, |app| phase(app) == FirePhase::Ready);
    let slot = layout(&app)
        .position_of_token(out.id(), 0)
        .unwrap()
        .to_bevy();
    assert_eq!(token_position(&mut app, produced), slot, "and lands");
    assert_eq!(
        mode(&app),
        RunMode::Idle,
        "a single step leaves the mode alone"
    );
    let mut places = app.world_mut().query::<&PlaceView>();
    assert!(
        places
            .iter(app.world())
            .all(|p| p.state == PlaceState::Idle),
        "highlights cleared"
    );

    // Nothing more happens without another request.
    for _ in 0..10 {
        update(&mut app);
    }
    assert_eq!(net(&app).counts().landed, 1);
}

/// A firing's real-time limit counts from its launch until its transition
/// function returns, and a result waiting to be landed is not late: a
/// step's function starts at the launch, so a move to the transition slower
/// than the limit does not fail it. Under either executor, and the move
/// made slower than the limit in real time as well as in the app's.
#[test]
fn a_limit_shorter_than_the_move_does_not_fail_a_stepped_firing() {
    for executor in [Executor::Blocking, Executor::Threads] {
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let out = b.place::<u32>("B");
        b.seed(a, [7]);
        let t = b
            .transition(
                "Move",
                (TakeArc::new(a).named("n"),),
                (out.named("out").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .real_time_limit(Duration::from_millis(30))
            .id();
        let mut app = headless(b.build().expect("the net builds"));
        app.insert_resource(executor).insert_resource(Pace {
            step_tween: FRAME * 3,
            activate_tween: Duration::ZERO,
        });
        update(&mut app);

        app.world_mut().resource_mut::<Stepper>().request_fire();
        update(&mut app);
        assert_eq!(phase(&app), FirePhase::Absorbing(t), "{executor:?}");
        // Longer than the limit before the input reaches the transition.
        std::thread::sleep(Duration::from_millis(60));
        let mut failed = false;
        run_until(&mut app, 20, None, |app| {
            failed |= state_of(app, t) == TransitionState::Failed;
            phase(app) == FirePhase::Ready
        });
        assert!(!failed, "{executor:?}: never drawn failed");
        let counts = net(&app).counts();
        assert_eq!(
            (counts.landed, counts.failed),
            (1, 0),
            "{executor:?}: landed"
        );
        assert_eq!(net(&app).count(out.id()), 1, "{executor:?}");
    }
}

#[test]
fn a_step_request_during_a_step_is_ignored_not_queued() {
    let chain = chain([1, 2, 3]);
    let mut app = headless(chain.net);
    app.insert_resource(Pace {
        step_tween: FRAME * 3,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);

    app.world_mut().resource_mut::<Stepper>().request_fire();
    update(&mut app);
    assert_eq!(phase(&app), FirePhase::Absorbing(chain.t1));

    // A second click while the first step is still animating.
    app.world_mut().resource_mut::<Stepper>().request_fire();
    run_until(&mut app, 40, None, |app| phase(app) == FirePhase::Ready);
    for _ in 0..20 {
        update(&mut app);
    }
    assert_eq!(net(&app).counts().landed, 1, "the second click was dropped");
    assert_eq!(phase(&app), FirePhase::Ready);
    assert_eq!(mode(&app), RunMode::Idle);

    // A click when idle fires exactly one more.
    app.world_mut().resource_mut::<Stepper>().request_fire();
    run_until(&mut app, 40, None, |app| {
        app.world().resource::<Stepper>().is_busy()
    });
    run_until(&mut app, 40, None, |app| phase(app) == FirePhase::Ready);
    for _ in 0..20 {
        update(&mut app);
    }
    assert_eq!(net(&app).counts().landed, 2, "exactly one per idle click");
}

#[test]
fn repeat_step_goes_through_every_phase_and_stops_at_quiescence() {
    let chain = chain([1, 2, 3, 4]);
    let mut app = headless(chain.net);
    update(&mut app);
    set_mode(&mut app, RunMode::RepeatFire);

    let mut seen = Vec::new();
    run_until(&mut app, 400, None, |app| {
        let now = phase(app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        mode(app) == RunMode::Idle
    });

    assert_eq!(net(&app).counts().landed, 8, "four tokens, two hops each");
    assert_eq!(net(&app).count(chain.c.id()), 4);
    // The frame that launches waits for the transition function and lands
    // the firing (`Executor::Blocking`), so once the input has arrived the
    // step goes straight on to settle: there is no `Running` to wait in.
    assert_eq!(
        &seen[..3],
        [
            FirePhase::Absorbing(chain.t1),
            FirePhase::Settling(chain.t1),
            FirePhase::Ready,
        ],
        "one firing, all the way through, before the next"
    );
    let launches = seen
        .iter()
        .filter(|p| matches!(p, FirePhase::Absorbing(_)))
        .count();
    assert_eq!(launches, 8, "one launch per firing");

    for _ in 0..30 {
        update(&mut app);
    }
    assert_eq!(net(&app).counts().landed, 8, "and stays stopped");
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Idle);
    assert_eq!(state_of(&mut app, chain.t2), TransitionState::Idle);
}

#[test]
fn repeat_step_fires_in_the_order_of_the_nets_own_selector() {
    // Two transitions competing for one place. The default rule would pick
    // `First` every time; the net's selector, given when it is built,
    // prefers the one declared last.
    let mut b = NetBuilder::new();
    let inbox = b.place::<u32>("Inbox");
    let out = b.place::<u32>("Out");
    b.seed(inbox, [1, 2, 3]);
    b.selector(last_offered());
    let first = b
        .transition(
            "First",
            (TakeArc::new(inbox).named("n"),),
            (out.named("out").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .id();
    let second = b
        .transition(
            "Second",
            (TakeArc::new(inbox).named("n"),),
            (out.named("out").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .id();
    let mut app = headless(b.build().expect("the net builds"));
    update(&mut app);
    set_mode(&mut app, RunMode::RepeatFire);

    let mut launched = Vec::new();
    let mut before = FirePhase::Ready;
    run_until(&mut app, 100, None, |app| {
        let now = phase(app);
        if let FirePhase::Absorbing(t) = now
            && now != before
        {
            launched.push(t);
        }
        before = now;
        mode(app) == RunMode::Idle
    });

    assert_eq!(launched, [second, second, second], "never {first:?}");
    assert_eq!(net(&app).counts().landed, 3);
    assert_eq!(net(&app).count(out.id()), 3);
}

#[test]
fn turning_repeat_step_off_finishes_the_current_firing() {
    let chain = chain([1, 2, 3]);
    let mut app = headless(chain.net);
    update(&mut app);
    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    assert_eq!(phase(&app), FirePhase::Absorbing(chain.t1));

    set_mode(&mut app, RunMode::Idle);
    run_until(&mut app, 20, None, |app| phase(app) == FirePhase::Ready);
    for _ in 0..10 {
        update(&mut app);
    }
    assert_eq!(net(&app).counts().landed, 1, "that one firing, and no more");
    assert!(net(&app).in_flight().is_empty(), "nothing stranded");
}

/// A transition whose function fails is drawn failed, its token stays, and
/// the failure stops Repeat Step and Activate, as it stops the core's
/// drivers: the net would choose `Boom` again, and fail again.
#[test]
fn a_failing_transition_function_shows_failed_keeps_its_token_and_stops_the_run() {
    let (net0, boom, fine, a) = failing();
    let mut app = headless(net0);
    update(&mut app);
    set_mode(&mut app, RunMode::RepeatFire);

    let mut boom_failed = false;
    run_until(&mut app, 100, None, |app| {
        boom_failed |= state_of(app, boom) == TransitionState::Failed;
        mode(app) == RunMode::Idle
    });

    assert!(boom_failed, "Boom was drawn failed");
    assert_eq!(
        net(&app).count(a.id()),
        3,
        "a failed firing keeps its token"
    );
    assert_eq!(net(&app).counts().landed, 0, "Repeat Step stopped at Boom");
    assert!(
        net(&app).transition_status(boom).is_some_and(|s| s.enabled),
        "with Boom still enabled"
    );

    // The flash runs out, and both are drawn as the net has them: enabled.
    for _ in 0..30 {
        update(&mut app);
    }
    assert_eq!(state_of(&mut app, boom), TransitionState::Enabled);
    assert_eq!(state_of(&mut app, fine), TransitionState::Enabled);

    // Activate launches `Boom` and `Fine` in one sweep, stops when `Boom`
    // fails, and still lands `Fine`.
    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 100, None, |app| {
        mode(app) == RunMode::Idle && net(app).in_flight().is_empty()
    });
    assert_eq!(net(&app).count(a.id()), 3, "the token kept again");
    assert_eq!(net(&app).counts().landed, 1, "Fine landed");
    assert!(
        net(&app).transition_status(boom).is_some_and(|s| s.enabled),
        "Activate stopped at the failure"
    );
}

/// A failed firing's token comes back from the transition, along its arc,
/// to the slot it stood in: the middle of its place, the tokens after it
/// moving back up behind it.
#[test]
fn a_failure_puts_the_token_back_in_its_slot() {
    // Boom fails once its input has reached it: its transition function
    // waits at the gate, on a thread, until the step is running. One that
    // fails sooner is
    // `a_failure_while_its_token_is_on_its_way_in_is_drawn_in_then_back`.
    let gate = common::Gate::default();
    let (net0, boom, _fine, a) = failing_gated(&gate);
    let mut app = headless(net0);
    app.insert_resource(Pace {
        step_tween: FRAME * 2,
        activate_tween: Duration::ZERO,
    })
    .insert_resource(Executor::Threads);
    update(&mut app);
    let before = tokens_in_net(&app);
    let order: Vec<TokenId> = net(&app).tokens(a.id()).map(|(id, _)| id).collect();
    let middle = order[1];

    app.world_mut().resource_mut::<Stepper>().request_fire();
    run_until(&mut app, 20, None, |app| {
        matches!(phase(app), FirePhase::Running(_))
    });
    gate.open();
    run_until(&mut app, 200, Some(Duration::from_millis(1)), |app| {
        matches!(phase(app), FirePhase::Settling(_))
    });
    assert_eq!(state_of(&mut app, boom), TransitionState::Failed);
    assert_eq!(tokens_in_net(&app), before, "with the ids they had");
    let after: Vec<TokenId> = net(&app).tokens(a.id()).map(|(id, _)| id).collect();
    assert_eq!(after, order, "where they stood");
    let centre = layout(&app).position_of_transition(boom).unwrap().to_bevy();
    assert_eq!(
        tween_start(&mut app, middle),
        Some(centre),
        "it travels back from the transition"
    );

    run_until(&mut app, 20, None, |app| phase(app) == FirePhase::Ready);
    for (k, token) in order.into_iter().enumerate() {
        let slot = layout(&app).position_of_token(a.id(), k).unwrap().to_bevy();
        assert_eq!(
            token_position(&mut app, token),
            slot,
            "token {k} in slot {k}"
        );
    }
    assert_eq!(net(&app).counts().landed, 0);
}

/// Repeat Fire's firing of `Boom` fails at its launch, while the token it
/// took from the middle of `A` is still on its way in: the token is drawn
/// in, then back. Its disc goes on in to `Boom` while the token, back in
/// the net, waits there unseen; only once it is in does `Boom` flash, the
/// inspector keep the failure and Repeat Fire stop, and then the token
/// travels back to the slot it stood in.
#[test]
fn a_failure_while_its_token_is_on_its_way_in_is_drawn_in_then_back() {
    let (net0, boom, _fine, a) = failing();
    let mut app = headless(net0);
    app.insert_resource(Pace {
        step_tween: FRAME * 6,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);
    let order: Vec<TokenId> = net(&app).tokens(a.id()).map(|(id, _)| id).collect();
    let middle = order[1];
    let centre = layout(&app).position_of_transition(boom).unwrap().to_bevy();
    let slot = layout(&app).position_of_token(a.id(), 1).unwrap().to_bevy();
    let last_failure = |app: &App| {
        app.world()
            .resource::<FiringStats>()
            .last_failure(boom)
            .map(str::to_string)
    };
    let waiting = |app: &App| {
        let entity = app.world().resource::<ViewIndex>().tokens[&middle];
        app.world()
            .get::<Tween>(entity)
            .is_some_and(|tween| tween.is_waiting() && tween.from == centre)
    };

    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    assert_eq!(net(&app).counts().failed, 1, "failed at its launch");
    assert_eq!(net(&app).count(a.id()), 3, "the token is back in the net");
    let mut going_in = 0;
    loop {
        let mut discs = app.world_mut().query::<(&Departing, &Tween)>();
        let Some((departing, tween)) = discs.iter(app.world()).next() else {
            break;
        };
        assert_eq!(
            (departing.token, departing.transition, tween.to),
            (middle, boom, centre),
            "on its way in to Boom, frame {going_in}"
        );
        assert_ne!(
            state_of(&mut app, boom),
            TransitionState::Failed,
            "no flash before it is in, frame {going_in}"
        );
        assert_eq!(last_failure(&app), None, "frame {going_in}");
        assert_eq!(mode(&app), RunMode::RepeatFire, "frame {going_in}");
        assert!(waiting(&app), "the token waits at Boom, frame {going_in}");
        update(&mut app);
        going_in += 1;
        assert!(going_in < 20, "the token gets in");
    }
    assert!(going_in >= 4, "it took its move to get in: {going_in}");

    assert_eq!(
        state_of(&mut app, boom),
        TransitionState::Failed,
        "in: it flashes"
    );
    assert!(
        last_failure(&app).is_some_and(|error| error.contains("boom")),
        "{:?}",
        last_failure(&app)
    );
    assert_eq!(mode(&app), RunMode::Idle, "and Repeat Fire stops");
    assert!(!waiting(&app), "the token comes back out");
    let mut path = Vec::new();
    run_until(&mut app, 20, None, |app| {
        path.push(token_position(app, middle));
        phase(app) == FirePhase::Ready
    });
    let between = path
        .iter()
        .filter(|at| at.distance(centre) > 0.01 && at.distance(slot) > 0.01)
        .count();
    assert!(between >= 2, "it travels back: {path:?}");
    assert_eq!(token_position(&mut app, middle), slot, "to where it stood");
    assert_eq!(net(&app).counts().landed, 0);
}

/// `Yard -> Move -> Bay` passes its token on; `Bay -> Boom` takes the token
/// worth 1 and always fails. The yard is seeded first, so the token worth 1
/// has a smaller id than the one worth 5 already in the bay: once moved, the
/// bay's ids are out of its order of arrival. The bay is a port, where
/// tokens are put from outside.
fn bay() -> (Net, PlaceRef<u32>, TransitionId, TransitionId) {
    let mut builder = NetBuilder::new();
    let yard = builder.place::<u32>("Yard");
    let bay = builder.place::<u32>("Bay");
    let out = builder.place::<u32>("Out");
    builder.port(bay);
    builder.seed(yard, [1]);
    builder.seed(bay, [5]);
    let shift = builder
        .transition(
            "Move",
            (TakeArc::new(yard).named("n"),),
            (bay.named("bay").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .id();
    let boom = builder
        .transition(
            "Boom",
            (TakeArc::new(bay)
                .filter(Filter::function("one", |n: &u32| *n == 1))
                .named("n"),),
            (out.named("out"),),
            |_n: Lent<u32>| Err::<(u32,), Boom>(Boom),
        )
        .id();
    (builder.build().expect("the net builds"), bay, shift, boom)
}

/// A token passed on keeps its id and is drawn as one disc all the way: the
/// disc that stood in the yard goes in to `Move` and on out into the bay,
/// never one disc going in while another comes out.
#[test]
fn a_token_passed_on_keeps_its_id_and_its_disc() {
    let (net0, bay, shift, _boom) = bay();
    let mut app = headless(net0);
    app.insert_resource(Pace {
        step_tween: FRAME * 6,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);
    let yard = PlaceId::new(0);
    let token = net(&app).tokens(yard).next().expect("one in the yard").0;
    let disc = app.world().resource::<ViewIndex>().tokens[&token];

    fire(&mut app, shift);
    let mut frames = 0;
    loop {
        update(&mut app);
        assert_eq!(common::discs_of(&mut app, token), [disc], "frame {frames}");
        frames += 1;
        if count_of::<Tween>(&mut app) == 0 {
            break;
        }
        assert!(frames < 50, "the move ends");
    }
    let order: Vec<TokenId> = net(&app).tokens(bay.id()).map(|(id, _)| id).collect();
    assert_eq!(order[1], token, "the newest in the bay, under its id");
    assert_eq!(
        app.world().get::<TokenView>(disc).map(|view| view.place),
        Some(bay.id())
    );
    assert_eq!(
        token_position(&mut app, token),
        layout(&app)
            .position_of_token(bay.id(), 1)
            .unwrap()
            .to_bevy(),
        "in the bay's second slot"
    );
}

/// A token passed on back to the place it was taken from stands where it
/// stood, since it never left: the front token of three goes in to `Turn`
/// and comes back out to the front slot, as one disc, the others never
/// moving up.
#[test]
fn a_token_passed_back_to_its_place_comes_back_to_its_slot() {
    let mut builder = NetBuilder::new();
    let queue = builder.place::<u32>("Queue");
    builder.seed(queue, [1, 2, 3]);
    let turn = builder
        .transition(
            "Turn",
            (TakeArc::new(queue)
                .filter(Filter::function("one", |n: &u32| *n == 1))
                .named("n"),),
            (queue.named("queue").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .id();
    let mut app = headless(builder.build().expect("the net builds"));
    app.insert_resource(Pace {
        step_tween: FRAME * 6,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);
    let order: Vec<TokenId> = net(&app).tokens(queue.id()).map(|(id, _)| id).collect();
    let front = order[0];
    let disc = app.world().resource::<ViewIndex>().tokens[&front];
    let slot = |app: &App, k: usize| {
        layout(app)
            .position_of_token(queue.id(), k)
            .unwrap()
            .to_bevy()
    };

    fire(&mut app, turn);
    let mut frames = 0;
    loop {
        update(&mut app);
        assert_eq!(common::discs_of(&mut app, front), [disc], "frame {frames}");
        for (k, &token) in order.iter().enumerate().skip(1) {
            assert_eq!(
                token_position(&mut app, token),
                slot(&app, k),
                "frame {frames}"
            );
        }
        frames += 1;
        if count_of::<Tween>(&mut app) == 0 {
            break;
        }
        assert!(frames < 50, "the move ends");
    }
    let after: Vec<TokenId> = net(&app).tokens(queue.id()).map(|(id, _)| id).collect();
    assert_eq!(after, order, "where it stood");
    for (k, token) in order.into_iter().enumerate() {
        assert_eq!(token_position(&mut app, token), slot(&app, k), "token {k}");
    }
}

/// With the bay's ids out of its order of arrival (the token passed on
/// into it has the smaller id, and another came after it), a firing that
/// takes the token passed on and fails puts it back where it stood: the
/// middle of the bay, not the front its id would give.
#[test]
fn a_failed_firing_puts_a_token_back_in_its_place_whatever_its_id() {
    let (net0, bay, shift, boom) = bay();
    let mut app = headless(net0);
    app.insert_resource(Pace {
        step_tween: FRAME * 2,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);
    fire(&mut app, shift);
    update(&mut app);
    let seven = app.world_mut().resource_mut::<NetRes>().0.put(bay, 7);
    update(&mut app);
    let order: Vec<TokenId> = net(&app).tokens(bay.id()).map(|(id, _)| id).collect();
    let [five, one, after] = <[TokenId; 3]>::try_from(order.clone()).expect("three");
    assert!(one < five, "ids out of the order of arrival: {order:?}");
    assert_eq!(after, seven);

    app.world_mut().resource_mut::<Stepper>().request_fire();
    run_until(&mut app, 20, None, |app| {
        matches!(phase(app), FirePhase::Settling(_))
    });
    assert_eq!(state_of(&mut app, boom), TransitionState::Failed);
    let back: Vec<TokenId> = net(&app).tokens(bay.id()).map(|(id, _)| id).collect();
    assert_eq!(back, order, "where it stood");
    run_until(&mut app, 30, None, |app| phase(app) == FirePhase::Ready);
    for (k, token) in order.into_iter().enumerate() {
        let slot = layout(&app)
            .position_of_token(bay.id(), k)
            .unwrap()
            .to_bevy();
        assert_eq!(
            token_position(&mut app, token),
            slot,
            "token {k} in slot {k}"
        );
    }
}

// ----- Activate -----------------------------------------------------------

#[test]
fn activate_runs_to_quiescence_and_goes_idle() {
    let chain = chain([1, 2, 3]);
    let mut app = headless(chain.net);
    update(&mut app);
    set_mode(&mut app, RunMode::Activate);

    run_until(&mut app, 50, None, |app| mode(app) == RunMode::Idle);

    let net = net(&app);
    assert_eq!(net.counts().landed, 6, "three tokens, two hops each");
    assert_eq!(net.count(chain.a.id()), 0);
    assert_eq!(net.count(chain.b.id()), 0);
    assert_eq!(net.count(chain.c.id()), 3, "everything reached the end");
    assert!(net.in_flight().is_empty());
    assert_eq!(count_of::<TokenView>(&mut app), 3);
}

#[test]
fn activate_on_real_threads_reaches_quiescence() {
    let chain = chain([1, 2, 3, 4]);
    let mut app = headless(chain.net);
    app.insert_resource(Executor::Threads);
    update(&mut app);
    set_mode(&mut app, RunMode::Activate);

    run_until(&mut app, 2000, Some(Duration::from_millis(1)), |app| {
        mode(app) == RunMode::Idle
    });

    assert_eq!(net(&app).counts().landed, 8);
    assert_eq!(net(&app).count(chain.c.id()), 4);
}

/// A selector that picks the transition declared last of those offered.
fn last_offered() -> petritype::Selector {
    use petritype::{Offered, Selector};
    Selector::function("last", (), |offered: &[Offered]| {
        offered.last().map(|offered| offered.transition)
    })
}

/// Two transitions competing for one key: `First` and `Second` each take
/// it from `Key`, write their name to `Log` and put the key back, so only
/// one of them can be launched at a time. `Second` has the priority given,
/// ties are broken by `tie_break`, and the net has `selector` if given.
fn contest(
    second_priority: f64,
    tie_break: petritype::TieBreak,
    selector: Option<petritype::Selector>,
) -> Net {
    let mut b = NetBuilder::new();
    let key = b.place::<u32>("Key");
    let log = b.place::<String>("Log");
    b.seed(key, [1]);
    b.tie_break(tie_break);
    if let Some(selector) = selector {
        b.selector(selector);
    }
    b.transition(
        "First",
        (TakeArc::new(key).named("k"),),
        (key.named("key").passing_on("k"), log.named("log")),
        |k: Lent<u32>| (k.pass_on(), "First".to_string()),
    );
    b.transition(
        "Second",
        (TakeArc::new(key).named("k"),),
        (key.named("key").passing_on("k"), log.named("log")),
        |k: Lent<u32>| (k.pass_on(), "Second".to_string()),
    )
    .priority(second_priority);
    b.build().expect("the contest builds")
}

/// What `Log` holds, oldest first.
fn logged(net: &Net) -> Vec<String> {
    let log = net.place_named("Log").expect("the log");
    net.tokens(log)
        .map(|(token, _)| net.token::<String>(log, token).expect("a name").clone())
        .collect()
}

/// Activate on `net` until `firings` have landed, then stopped.
fn activated(built: Net, firings: u64) -> Net {
    let mut app = headless(built);
    update(&mut app);
    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 200, None, |app| {
        net(app).counts().landed >= firings
    });
    set_mode(&mut app, RunMode::Idle);
    run_until(&mut app, 50, None, |app| net(app).in_flight().is_empty());
    app.world_mut()
        .remove_resource::<NetRes>()
        .expect("the net")
        .0
}

/// The same net run by the core's concurrent driver for `firings`.
fn driven(mut net: Net, firings: u64) -> Net {
    use petritype::drivers::{Limits, Mode, run};
    run(
        &mut net,
        Mode::Concurrent,
        Limits {
            stop_after_n_firings: Some(firings),
            ..Limits::default()
        },
    )
    .expect("the driver runs");
    net
}

/// Activate launches what the net chooses, as the core's concurrent
/// driver does: of two transitions competing for one key, `Second`,
/// declared later with the higher priority; with the net's own selector
/// that picks the later one, `Second` again; under the round robin, `First`
/// and `Second` by turns across sweeps; and in each case the same firings,
/// in the same order, as the driver makes.
#[test]
fn activate_launches_the_nets_choice_as_the_concurrent_driver_does() {
    use petritype::TieBreak;
    let by_priority = || contest(1.0, TieBreak::FirstDeclared, None);
    let by_selector = || contest(0.0, TieBreak::FirstDeclared, Some(last_offered()));
    let by_turns = || contest(0.0, TieBreak::RoundRobin, None);
    let second = ["Second"; 4].map(String::from).to_vec();
    let turns = ["First", "Second", "First", "Second"]
        .map(String::from)
        .to_vec();
    for (case, build, expected) in [
        ("priority", &by_priority as &dyn Fn() -> Net, &second),
        ("selector", &by_selector, &second),
        ("round robin", &by_turns, &turns),
    ] {
        let viewer = logged(&activated(build(), 4));
        assert_eq!(viewer[..4], expected[..], "{case}");
        assert_eq!(
            viewer[..4],
            logged(&driven(build(), 4))[..4],
            "{case}: the driver's"
        );
    }
}

/// Everything enabled that competes for nothing is launched in one sweep,
/// in the first frame of Activate.
#[test]
fn activate_launches_everything_that_does_not_compete_in_one_sweep() {
    let mut b = NetBuilder::new();
    let (a, c) = (b.place::<u32>("A"), b.place::<u32>("C"));
    let (out_a, out_c) = (b.place::<u32>("Out A"), b.place::<u32>("Out C"));
    b.seed(a, [1]);
    b.seed(c, [2]);
    b.transition(
        "Take A",
        (TakeArc::new(a).named("n"),),
        (out_a.named("out_a").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    b.transition(
        "Take C",
        (TakeArc::new(c).named("n"),),
        (out_c.named("out_c").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    let mut app = headless(b.build().expect("the net builds"));
    update(&mut app);
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let net = net(&app);
    assert_eq!(
        net.counts().landed + net.in_flight().len() as u64,
        2,
        "both launched in the first sweep"
    );
}

/// A transition of higher priority holds a lower one back while it is in
/// flight: Activate's first sweep launches only `Take C`, of priority 1,
/// and `Take A`, which competes for nothing, once `Take C` has landed, as
/// the core's concurrent driver does.
#[test]
fn activate_launches_nothing_lower_beside_a_firing_of_higher_priority() {
    // Take C's transition function waits at the gate, on a thread, so that
    // it is in flight beside what Activate would launch: a frame that
    // waited for it would land it before launching more.
    let gate = common::Gate::default();
    let taking = gate.clone();
    let mut b = NetBuilder::new();
    let (a, c) = (b.place::<u32>("A"), b.place::<u32>("C"));
    let (out_a, out_c) = (b.place::<u32>("Out A"), b.place::<u32>("Out C"));
    b.seed(a, [1]);
    b.seed(c, [2]);
    let take_a = b
        .transition(
            "Take A",
            (TakeArc::new(a).named("n"),),
            (out_a.named("out_a").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .id();
    let take_c = b
        .transition(
            "Take C",
            (TakeArc::new(c).named("n"),),
            (out_c.named("out_c").passing_on("n"),),
            move |n: Lent<u32>| {
                taking.wait();
                (n.pass_on(),)
            },
        )
        .priority(1.0)
        .id();
    let mut app = headless(b.build().expect("the net builds"));
    app.insert_resource(Executor::Threads);
    update(&mut app);
    set_mode(&mut app, RunMode::Activate);
    for _ in 0..3 {
        update(&mut app);
    }
    let first = net(&app);
    assert_eq!(first.transition_counts(take_c).launched, 1);
    assert_eq!(
        first.transition_counts(take_a).launched,
        0,
        "held back while Take C is in flight"
    );
    gate.open();
    run_until(&mut app, 200, Some(Duration::from_millis(1)), |app| {
        mode(app) == RunMode::Idle
    });
    assert_eq!(net(&app).transition_counts(take_a).landed, 1);
    assert_eq!(net(&app).transition_counts(take_c).landed, 1);
}

/// An enabled transition that one of higher priority holds back is drawn
/// waiting, enabled and not launching, while that one is firable and while
/// a firing of it is in flight, and as enabled once nothing holds it back.
#[test]
fn an_outranked_transition_is_drawn_waiting() {
    // Sound waits at the gate, so that it stays in flight until the test
    // lands it.
    let gate = common::Gate::default();
    let sounding = gate.clone();
    let mut b = NetBuilder::new();
    let jobs = b.place::<u32>("Jobs");
    let alarms = b.place::<u32>("Alarms");
    let done = b.place::<u32>("Done");
    b.seed(jobs, [1]);
    b.seed(alarms, [2]);
    let work = b
        .transition(
            "Work",
            (TakeArc::new(jobs).named("job"),),
            (done.named("done").passing_on("job"),),
            |job: Lent<u32>| (job.pass_on(),),
        )
        .id();
    let sound = b
        .transition(
            "Sound",
            (TakeArc::new(alarms).named("alarm"),),
            (done.named("done").passing_on("alarm"),),
            move |alarm: Lent<u32>| {
                sounding.wait();
                (alarm.pass_on(),)
            },
        )
        .priority(5.0)
        .id();
    let mut app = headless(b.build().expect("the net builds"));
    update(&mut app);
    assert_eq!(state_of(&mut app, sound), TransitionState::Enabled);
    assert_eq!(
        state_of(&mut app, work),
        TransitionState::Waiting,
        "enabled, and outranked"
    );

    let firing = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(sound)
        .expect("Sound launches")
        .expect("named");
    update(&mut app);
    assert_eq!(state_of(&mut app, sound), TransitionState::Running);
    assert_eq!(
        state_of(&mut app, work),
        TransitionState::Waiting,
        "held back by a firing in flight"
    );

    gate.open();
    let landed = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .wait(&[firing])
        .expect("of this net");
    assert!(landed[0].landed(), "Sound lands");
    update(&mut app);
    assert_eq!(state_of(&mut app, sound), TransitionState::Idle);
    assert_eq!(state_of(&mut app, work), TransitionState::Enabled);
}

/// `A -> Move -> B`, `Move` of an auto-concurrency of `firings`, its
/// transition function holding each token whose number `holds` lists at the
/// gate beside it.
fn moves(
    seed: impl IntoIterator<Item = u32>,
    firings: u32,
    holds: Vec<(u32, common::Gate)>,
) -> (Net, TransitionId) {
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let out = b.place::<u32>("B");
    b.seed(a, seed);
    let t = b
        .transition(
            "Move",
            (TakeArc::new(a).named("n"),),
            (out.named("out").passing_on("n"),),
            move |n: Lent<u32>| {
                if let Some((_, gate)) = holds.iter().find(|(held, _)| *held == *n) {
                    gate.wait();
                }
                (n.pass_on(),)
            },
        )
        .auto_concurrency(firings)
        .id();
    (b.build().expect("the net builds"), t)
}

/// Activate launches what the net chooses, which may be one transition
/// again while it has fewer firings reserved, in flight or between tries
/// than its auto-concurrency:
/// three in the first sweep, from five tokens, the transition drawn
/// running, and every token through once the run is over. The transition
/// functions wait at a gate, on threads, so that the three are in flight
/// together: a frame that waited for them would land each before launching
/// the next.
#[test]
fn activate_launches_one_transition_again_while_it_has_room() {
    let gate = common::Gate::default();
    let (built, t) = moves(1..=5, 3, (1..=5).map(|n| (n, gate.clone())).collect());
    let mut app = headless(built);
    app.insert_resource(Executor::Threads);
    update(&mut app);
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    assert_eq!(net(&app).firings_in_flight().len(), 3, "three at once");
    assert_eq!(net(&app).transition_counts(t).launched, 3);
    assert_eq!(state_of(&mut app, t), TransitionState::Running);
    gate.open();
    run_until(&mut app, 2000, Some(Duration::from_millis(1)), |app| {
        mode(app) == RunMode::Idle
    });
    assert_eq!(net(&app).transition_counts(t).landed, 5);
    assert!(net(&app).in_flight().is_empty());
}

/// A step waits for its own firing alone: Activate, turned on during the
/// step, launches a second firing of the step's transition, whose
/// transition function is held, and the step still lands its own and is
/// done while the other is in flight; the run goes idle once that one lands
/// too. The step's own function is held too until both are in flight: the
/// net lands a firing whose function has returned at once, inputs
/// travelling or not.
#[test]
fn a_step_waits_for_its_own_firing_alone_beside_another_of_its_transition() {
    let (own_gate, other_gate) = (common::Gate::default(), common::Gate::default());
    let (built, t) = moves(
        [1, 2],
        2,
        vec![(1, own_gate.clone()), (2, other_gate.clone())],
    );
    let mut app = headless(built);
    app.insert_resource(Executor::Threads);
    update(&mut app);
    app.world_mut().resource_mut::<Stepper>().request_fire();
    update(&mut app);
    assert_eq!(phase(&app), FirePhase::Absorbing(t));
    let stepped = net(&app).firings_in_flight();
    assert_eq!(stepped.len(), 1);

    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let both = net(&app).firings_in_flight();
    assert_eq!(both.len(), 2, "both in flight");
    let other: Vec<_> = both.into_iter().filter(|f| !stepped.contains(f)).collect();

    own_gate.open();
    let pause = Some(Duration::from_millis(1));
    run_until(&mut app, 2000, pause, |app| phase(app) == FirePhase::Ready);
    assert_eq!(net(&app).firings_in_flight(), other, "the other still held");
    assert_eq!(
        net(&app).transition_counts(t).landed,
        1,
        "the step's landed"
    );

    other_gate.open();
    run_until(&mut app, 2000, pause, |app| mode(app) == RunMode::Idle);
    assert_eq!(net(&app).transition_counts(t).landed, 2);
}

/// A step absorbs its own firing's tokens alone: another firing of its
/// transition, which Activate launched during the step and whose transition
/// function is held, sends its token on a slower move, and the step's
/// firing runs once its own token has arrived, that one still on its way.
/// The step's own function is held too until both are in flight.
#[test]
fn a_step_absorbs_its_own_firings_tokens_alone() {
    let (own, other) = (common::Gate::default(), common::Gate::default());
    let (built, t) = moves([1, 2], 2, vec![(1, own.clone()), (2, other.clone())]);
    let mut app = headless(built);
    app.insert_resource(Executor::Threads)
        .insert_resource(Pace {
            step_tween: FRAME * 3,
            activate_tween: FRAME * 40,
        });
    update(&mut app);
    app.world_mut().resource_mut::<Stepper>().request_fire();
    update(&mut app);
    assert_eq!(phase(&app), FirePhase::Absorbing(t));

    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    assert_eq!(net(&app).firings_in_flight().len(), 2, "both in flight");
    run_until(&mut app, 10, None, |app| {
        !matches!(phase(app), FirePhase::Absorbing(_))
    });
    assert_eq!(
        count_of::<Departing>(&mut app),
        1,
        "the other firing's token still on its way"
    );

    own.open();
    other.open();
    let pause = Some(Duration::from_millis(1));
    run_until(&mut app, 2000, pause, |app| {
        phase(app) == FirePhase::Ready && mode(app) == RunMode::Idle
    });
    assert_eq!(net(&app).transition_counts(t).landed, 2);
}

/// An enabled transition whose priority function answers `NaN` ranks
/// nowhere, so the net cannot choose and nothing fires: Repeat Step and
/// Activate each go idle at once, as a runner's `step` and running net
/// stop, rather than asking again every frame.
#[test]
fn a_choice_the_net_cannot_make_stops_the_run_modes_and_fires_nothing() {
    for run in [RunMode::RepeatFire, RunMode::Activate] {
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let out = b.place::<u32>("Out");
        b.seed(inbox, [1, 2]);
        b.transition(
            "Sort",
            (TakeArc::new(inbox).named("n"),),
            (out.named("out").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .priority(petritype::Priority::function("nan", ("n",), |_: &u32| {
            f64::NAN
        }));
        let mut app = headless(b.build().expect("the net builds"));
        update(&mut app);
        set_mode(&mut app, run);
        run_until(&mut app, 5, None, |app| mode(app) == RunMode::Idle);
        assert_eq!(net(&app).counts().landed, 0, "{run:?}");
        assert!(net(&app).in_flight().is_empty(), "{run:?}");
        assert_eq!(phase(&app), FirePhase::Ready, "{run:?}");
    }
}

#[test]
fn a_token_consumed_mid_move_turns_from_where_it_is() {
    // Each transition function waits at the gate: Move is let through, and
    // Pass stays in flight until the test lands it.
    let gate = common::Gate::default();
    let chain = chain_gated([1], false, false, &gate);
    let mut app = headless(chain.net);
    app.insert_resource(Pace {
        step_tween: FRAME * 10,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);

    // Move fires by hand; its output starts travelling to B.
    gate.let_through(1);
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire_with(chain.t1, Launch::WAIT)
        .unwrap();
    update(&mut app);
    for _ in 0..3 {
        update(&mut app);
    }
    let token = *tokens_in_net(&app).iter().next().unwrap();
    let midway = token_position(&mut app, token);
    let move_centre = layout(&app)
        .position_of_transition(chain.t1)
        .unwrap()
        .to_bevy();
    let slot = layout(&app)
        .position_of_token(chain.b.id(), 0)
        .unwrap()
        .to_bevy();
    assert!(midway.distance(move_centre) > 1.0 && midway.distance(slot) > 1.0);

    // Pass takes it before it lands.
    let firing = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(chain.t2)
        .unwrap()
        .expect("named");
    update(&mut app);

    let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
    let (who, tween) = departing
        .iter(app.world())
        .find(|(d, _)| d.token == token)
        .map(|(d, t)| (*d, *t))
        .expect("the token is on its way to Pass");
    assert_eq!(who.transition, chain.t2);
    assert_eq!(tween.from, midway, "from where it was, not from its slot");
    assert_eq!(
        tween.to,
        layout(&app)
            .position_of_transition(chain.t2)
            .unwrap()
            .to_bevy()
    );

    gate.open();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .wait(&[firing])
        .unwrap();
    update(&mut app);
}

/// `A -> Go -> B`, and `B -> Back -> A`, which the layout sets aside as a
/// back-arc and draws curved; seeded into `B`.
fn looped_gated(gate: &common::Gate) -> (Net, PlaceRef<u32>, PlaceRef<u32>, TransitionId) {
    let backing = gate.clone();
    let mut builder = NetBuilder::new();
    let a = builder.place::<u32>("A");
    let b = builder.place::<u32>("B");
    builder.seed(b, [1]);
    builder.transition(
        "Go",
        (TakeArc::new(a).named("n"),),
        (b.named("b").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    let back = builder
        .transition(
            "Back",
            (TakeArc::new(b).named("n"),),
            (a.named("a").passing_on("n"),),
            move |n: Lent<u32>| {
                backing.wait();
                (n.pass_on(),)
            },
        )
        .id();
    (builder.build().expect("the net builds"), a, b, back)
}

/// How many updates it takes until `done` holds.
fn frames_until(app: &mut App, mut done: impl FnMut(&mut App) -> bool) -> usize {
    run_until(app, 200, None, |app| done(app))
}

#[test]
fn a_move_takes_the_pace_whatever_its_length() {
    // Back waits at the gate, so that it stays in flight until the test
    // lands it.
    let gate = common::Gate::default();
    let (looped, a, _, back) = looped_gated(&gate);
    let mut app = headless(looped);
    app.insert_resource(Pace {
        step_tween: FRAME * 10,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);

    // In along the short straight arrow from `B`...
    let firing = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(back)
        .unwrap()
        .expect("named");
    update(&mut app);
    let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
    let tween_in = *departing.single(app.world()).expect("one departs").1;
    let frames_in = 1 + frames_until(&mut app, |app| count_of::<Departing>(app) == 0);

    // ... and out along the long curve of the back-arc into `A`.
    gate.open();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .wait(&[firing])
        .unwrap();
    update(&mut app);
    let token = net(&app).tokens(a.id()).next().unwrap().0;
    let entity = app.world().resource::<ViewIndex>().tokens[&token];
    let tween_out = *app.world().get::<Tween>(entity).expect("on its way");
    let frames_out = 1 + frames_until(&mut app, |app| count_of::<Tween>(app) == 0);

    assert!(tween_out.corners().len() > 10, "the curve, point by point");
    assert!(
        tween_out.length() > 2.0 * tween_in.length(),
        "{} against {}",
        tween_out.length(),
        tween_in.length()
    );
    assert_eq!(
        (tween_in.duration, tween_out.duration),
        (FRAME * 10, FRAME * 10)
    );
    assert_eq!((frames_in, frames_out), (10, 10), "the same time each");
}

#[test]
fn a_change_of_pace_applies_to_the_moves_started_after_it() {
    let chain = chain([1, 2]);
    let mut app = headless(chain.net);
    let first = Duration::from_millis(320);
    app.world_mut().resource_mut::<Pace>().set_step_tween(first);
    update(&mut app);
    let fire_move = |app: &mut App| {
        let mut net = app.world_mut().resource_mut::<NetRes>();
        net.0.fire_with(chain.t1, Launch::WAIT).unwrap();
    };
    let moving = |app: &mut App| -> Vec<Duration> {
        let mut query = app.world_mut().query::<(&TokenView, &Tween)>();
        query
            .iter(app.world())
            .filter(|(view, _)| view.place == chain.b.id())
            .map(|(_, tween)| tween.duration)
            .collect()
    };

    fire_move(&mut app);
    update(&mut app);
    update(&mut app);
    assert_eq!(moving(&mut app), [first]);

    // Slower from now on: the move under way keeps its time.
    let second = Duration::from_millis(1000);
    app.world_mut()
        .resource_mut::<Pace>()
        .set_step_tween(second);
    update(&mut app);
    assert_eq!(moving(&mut app), [first]);

    fire_move(&mut app);
    update(&mut app);
    let mut durations = moving(&mut app);
    durations.sort();
    assert_eq!(
        durations,
        [first, second],
        "the new move takes the new time"
    );
    // Four frames of it went by above.
    let frames = frames_until(&mut app, |app| moving(app).len() == 1);
    assert_eq!(
        FRAME * (frames as u32 + 4),
        first,
        "the first landed on time"
    );
}

// ----- the theme ----------------------------------------------------------

#[test]
fn changing_the_theme_repaints_painted_entities() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, ThemePlugin));
    let text = app
        .world_mut()
        .spawn((Paint::Text, TextColor(Color::BLACK)))
        .id();
    let bar = app
        .world_mut()
        .spawn((Paint::Bar, BackgroundColor(Color::BLACK)))
        .id();
    let panel = app
        .world_mut()
        .spawn((Paint::Panel, BackgroundColor(Color::BLACK)))
        .id();
    // A UI text node has a background too; painting its text must leave
    // the background alone, or the text becomes a solid block.
    let ui_text = app
        .world_mut()
        .spawn((
            Paint::Text,
            TextColor(Color::BLACK),
            BackgroundColor(Color::NONE),
        ))
        .id();
    app.update();

    assert_eq!(*app.world().resource::<Theme>(), Theme::Dark, "the default");
    assert_eq!(
        app.world().get::<TextColor>(text).unwrap().0,
        Palette::DARK.text
    );
    assert_eq!(
        app.world().get::<BackgroundColor>(bar).unwrap().0,
        Palette::DARK.bar
    );
    assert_eq!(
        app.world().get::<BackgroundColor>(panel).unwrap().0,
        Palette::DARK.panel()
    );
    assert_eq!(app.world().resource::<ClearColor>().0, Palette::DARK.page);

    assert_eq!(
        app.world().get::<BackgroundColor>(ui_text).unwrap().0,
        Color::NONE
    );

    *app.world_mut().resource_mut::<Theme>() = Theme::Light;
    app.update();

    assert_eq!(
        app.world().get::<TextColor>(text).unwrap().0,
        Palette::LIGHT.text
    );
    assert_eq!(
        app.world().get::<BackgroundColor>(bar).unwrap().0,
        Palette::LIGHT.bar
    );
    assert_eq!(
        app.world().get::<BackgroundColor>(panel).unwrap().0,
        Palette::LIGHT.panel()
    );
    assert_eq!(app.world().resource::<ClearColor>().0, Palette::LIGHT.page);
}

/// The side panel's backdrop is a shade below the page in either theme, and
/// never the idle transition's fill, which is what hid the boxes in the
/// panel when it wore the bar's colour.
#[test]
fn the_panel_backdrop_sits_below_the_page_and_off_the_idle_fill() {
    for (name, palette) in [("dark", Palette::DARK), ("light", Palette::LIGHT)] {
        let page = palette.page.to_srgba();
        let panel = palette.panel().to_srgba();
        assert!(
            panel.red < page.red && panel.green < page.green && panel.blue < page.blue,
            "{name}: the panel {panel:?} is darker than the page {page:?}"
        );
        assert_eq!(panel.alpha, 1.0, "{name}: opaque");
        assert_ne!(
            panel.to_u8_array_no_alpha(),
            palette.transition_idle.to_srgba().to_u8_array_no_alpha(),
            "{name}: not the idle fill"
        );
    }
}

// ----- reset --------------------------------------------------------------

/// Asks for a reset, as the button and the `R` key do.
fn reset(app: &mut App) {
    app.world_mut().write_message(ResetNet);
}

#[test]
fn reset_from_quiescence_restores_the_seeded_marking() {
    let build = || Ok::<_, BuildError>(chain_with([1, 2, 3], true, false).net);
    let a = chain([]).a.id();
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build));
    update(&mut app);

    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 50, None, |app| mode(app) == RunMode::Idle);
    assert_eq!(net(&app).counts().landed, 6);
    assert_eq!(net(&app).count(a), 0);

    reset(&mut app);
    update(&mut app);

    assert_eq!(net(&app).counts().landed, 0, "a fresh net");
    assert_eq!(net(&app).state_counter(), 0);
    assert_eq!(net(&app).count(a), 3, "the seeds are back");
    assert_eq!(count_of::<TokenView>(&mut app), 3);
    assert_eq!(count_of::<PlaceView>(&mut app), 3, "one view, not two");
    assert_eq!(count_of::<ArcView>(&mut app), 4);
    assert_eq!(app.world().resource::<Generation>().current(), 1);
}

/// A net keeps no record of its events until asked, and a reset builds a
/// new net: the firings of the net the app hands over and of the one a
/// reset builds both reach the mirror.
#[test]
fn the_firings_of_the_net_in_process_reach_the_mirror_and_after_a_reset_too() {
    let build = || Ok::<_, BuildError>(chain_with([1], true, false).net);
    let Chain { t1, t2, .. } = chain([]);
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build))
        .init_resource::<common::Seen>()
        .add_systems(Update, common::record.after(MirrorSystems::Mirror));
    let landed = |app: &App| -> Vec<TransitionId> {
        let seen = &app.world().resource::<common::Seen>().0;
        seen.iter()
            .filter_map(|event| match event {
                petritype::Event::Landed { transition, .. } => Some(*transition),
                _ => None,
            })
            .collect()
    };
    let run = |app: &mut App| {
        set_mode(app, RunMode::Activate);
        for _ in 0..50 {
            app.update();
            if mode(app) == RunMode::Idle {
                return;
            }
        }
        panic!("not idle after 50 updates");
    };
    app.update();

    run(&mut app);
    assert_eq!(landed(&app), [t1, t2], "the net handed over");

    reset(&mut app);
    app.update();
    run(&mut app);
    assert_eq!(landed(&app), [t1, t2, t1, t2], "the net the reset built");
}

/// A net an app swaps into `NetRes` while a step's firing is in flight
/// takes the step's place: the firing went with the old net, the step is
/// over, and the next one is the new net's.
#[test]
fn a_net_swapped_in_mid_step_ends_the_step() {
    let gate = common::Gate::default();
    let mut app = headless(chain_gated([1], false, false, &gate).net);
    app.insert_resource(Executor::Threads);
    update(&mut app);
    app.world_mut().resource_mut::<Stepper>().request_fire();
    run_until(&mut app, 20, None, |app| {
        matches!(phase(app), FirePhase::Running(_))
    });

    let swapped = chain([1]);
    app.world_mut().resource_mut::<NetRes>().0 = swapped.net;
    run_until(&mut app, 20, None, |app| phase(app) == FirePhase::Ready);
    app.world_mut().resource_mut::<Stepper>().request_fire();
    run_until(&mut app, 200, Some(Duration::from_millis(1)), |app| {
        net(app).counts().landed == 1 && phase(app) == FirePhase::Ready
    });
    assert_eq!(net(&app).count(swapped.b.id()), 1, "the new net's step");
    gate.open();
}

/// A net an app swaps into `NetRes` after startup keeps its record of
/// events too, though nothing asked it before: the viewer asks the net it
/// finds there at the start of every frame, so the swapped net's firings
/// reach the mirror.
#[test]
fn a_net_swapped_in_after_startup_shows_its_firings() {
    let Chain { t1, t2, .. } = chain([]);
    let mut app = headless(chain([1]).net);
    app.init_resource::<common::Seen>()
        .add_systems(Update, common::record.after(MirrorSystems::Mirror));
    app.update();
    let swapped = chain([1]).net;
    assert!(
        !swapped.records_events(),
        "a net keeps no record until asked"
    );
    app.world_mut().resource_mut::<NetRes>().0 = swapped;
    app.update();
    assert!(
        net(&app).records_events(),
        "asked in the frame after the swap"
    );

    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 50, None, |app| mode(app) == RunMode::Idle);
    let landed: Vec<TransitionId> = app
        .world()
        .resource::<common::Seen>()
        .0
        .iter()
        .filter_map(|event| match event {
            petritype::Event::Landed { transition, .. } => Some(*transition),
            _ => None,
        })
        .collect();
    assert_eq!(landed, [t1, t2], "the swapped net's firings");
    assert_eq!(net(&app).count(net(&app).place_named("C").expect("C")), 1);
}

#[test]
fn reset_mid_animation_leaves_nothing_moving() {
    // The first net's transition functions wait at the gate, on threads, so
    // that the step's firing is in flight and its input on its way when the
    // reset comes: a firing that has landed sends a token passed on
    // straight out.
    let gate = common::Gate::default();
    let build = || Ok::<_, BuildError>(chain_with([1, 2, 3], true, false).net);
    let mut app = headless(chain_gated([1, 2, 3], true, false, &gate).net);
    app.insert_resource(NetFactory::new(build))
        .insert_resource(Executor::Threads)
        .insert_resource(Pace {
            step_tween: FRAME * 10,
            activate_tween: Duration::ZERO,
        });
    update(&mut app);
    let before = layout(&app).clone();

    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    update(&mut app);
    assert!(matches!(phase(&app), FirePhase::Absorbing(_)));
    assert!(count_of::<Departing>(&mut app) > 0, "mid-animation");

    reset(&mut app);
    update(&mut app);

    assert_eq!(mode(&app), RunMode::Idle);
    assert_eq!(phase(&app), FirePhase::Ready, "the held firing is dropped");
    assert_eq!(count_of::<Departing>(&mut app), 0);
    assert_eq!(count_of::<Tween>(&mut app), 0);
    assert_eq!(count_of::<petritype_bevy::Flash>(&mut app), 0);
    assert_eq!(count_of::<petritype_bevy::PlaceFlash>(&mut app), 0);
    let mut places = app.world_mut().query::<&PlaceView>();
    assert!(
        places
            .iter(app.world())
            .all(|p| p.state == PlaceState::Idle)
    );
    assert!(net(&app).in_flight().is_empty());
    // `update` has already checked that the token views equal the marking.
    assert_eq!(count_of::<TokenView>(&mut app), 3);
    assert_eq!(
        *layout(&app),
        before,
        "an identical net lays out identically"
    );
    gate.open();
}

/// A transition function still running at a reset hands its result to the
/// net it was launched on, which the reset threw away: the new net never
/// sees it. The firing is counted as discarded at the reset, and its
/// function, not returned, is an abandoned function of the new net, as at
/// a runner's reset: the new net launches nothing until it returns, and
/// logs its return, the one change it makes.
#[test]
fn a_transition_function_returning_after_a_reset_is_discarded() {
    // Move waits at the gate, so it is still running on its thread when
    // the reset comes, and says when it has returned.
    let gate = common::Gate::default();
    let returned = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&returned);
    let builds = gate.clone();
    let build = move || {
        let (counted, moving) = (Arc::clone(&counted), builds.clone());
        let mut b = NetBuilder::new();
        b.resettable();
        let a = b.place::<u32>("A");
        let out = b.place::<u32>("B");
        b.seed(a, [1, 2]);
        b.transition(
            "Move",
            (TakeArc::new(a).named("n"),),
            (out.named("out").passing_on("n"),),
            move |n: Lent<u32>| {
                moving.wait();
                counted.fetch_add(1, Ordering::SeqCst);
                (n.pass_on(),)
            },
        );
        b.build()
    };
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build))
        .insert_resource(Executor::Threads);
    update(&mut app);

    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    assert_eq!(net(&app).in_flight().len(), 1, "launched and held");

    reset(&mut app);
    update(&mut app);
    assert_eq!(net(&app).counts().landed, 0);
    assert!(
        net(&app).in_flight().is_empty(),
        "the new net has nothing out"
    );
    assert_eq!(
        net(&app).abandoned().len(),
        1,
        "the function has not returned, abandoned in the new net"
    );
    assert_eq!(app.world().resource::<Generation>().discarded(), 1);
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Idle, "the new net launches nothing");
    assert_eq!(net(&app).counts().launched, 0);

    gate.open();
    run_until(&mut app, 5000, Some(Duration::from_millis(1)), |app| {
        returned.load(Ordering::SeqCst) == 1 && net(app).abandoned().is_empty()
    });
    assert_eq!(net(&app).counts().landed, 0, "never landed in the new net");
    assert_eq!(
        net(&app).state_counter(),
        1,
        "its return is logged, and nothing else: not even as a failure"
    );

    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 5000, Some(Duration::from_millis(1)), |app| {
        mode(app) == RunMode::Idle
    });
    assert_eq!(net(&app).counts().landed, 2, "the new net runs normally");
    assert_eq!(app.world().resource::<Generation>().discarded(), 1);
}

/// A step's transition function starts at its launch, and its firing is in
/// flight while the inputs travel: a reset meanwhile throws it away with
/// the net, and counts it, whether the function has returned or not. The
/// function waits at a gate: open from the start, it has returned before
/// the reset, its return heard; shut, it returns after the reset, when the
/// test lets it through, and what it gave lands nowhere.
#[test]
fn a_steps_result_held_at_a_reset_is_discarded() {
    for returned_first in [true, false] {
        let gate = if returned_first {
            common::Gate::opened()
        } else {
            common::Gate::default()
        };
        let (tell, heard) = std::sync::mpsc::channel();
        let build = {
            let gate = gate.clone();
            move || {
                let (gate, tell) = (gate.clone(), tell.clone());
                let mut b = NetBuilder::new();
                b.resettable();
                let a = b.place::<u32>("A");
                let out = b.place::<u32>("B");
                b.seed(a, [1]);
                b.transition(
                    "Move",
                    (TakeArc::new(a).named("n"),),
                    (out.named("out").passing_on("n"),),
                    move |n: Lent<u32>| {
                        gate.wait();
                        (n.pass_on(),)
                    },
                );
                let mut net = b.build()?;
                net.wake_on_return(move || {
                    let _ = tell.send(());
                });
                Ok::<_, petritype::BuildError>(net)
            }
        };
        let mut app = headless(build().unwrap());
        app.insert_resource(NetFactory::new(build))
            .insert_resource(Executor::Threads)
            .insert_resource(Pace {
                step_tween: FRAME * 3,
                activate_tween: Duration::ZERO,
            });
        update(&mut app);
        app.world_mut().resource_mut::<Stepper>().request_fire();
        update(&mut app);
        let case = if returned_first {
            "returned before the reset"
        } else {
            "returned after it"
        };
        assert!(matches!(phase(&app), FirePhase::Absorbing(_)), "{case}");
        if returned_first {
            heard.recv_timeout(PATIENCE).expect("the function returns");
        }

        reset(&mut app);
        update(&mut app);
        assert_eq!(phase(&app), FirePhase::Ready, "{case}");
        assert_eq!(app.world().resource::<Generation>().discarded(), 1);
        if !returned_first {
            gate.open();
            heard.recv_timeout(PATIENCE).expect("the function returns");
        }
        for _ in 0..5 {
            update(&mut app);
        }
        let net = net(&app);
        assert_eq!(
            net.counts(),
            petritype::Counts::default(),
            "{case}: nothing here"
        );
        assert!(net.in_flight().is_empty());
        assert_eq!(app.world().resource::<Generation>().discarded(), 1, "once");
    }
}

#[test]
fn reset_without_a_factory_does_nothing() {
    let chain = chain([1, 2, 3]);
    let mut app = headless(chain.net);
    update(&mut app);
    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 50, None, |app| mode(app) == RunMode::Idle);

    let before = tokens_in_net(&app);
    reset(&mut app);
    update(&mut app);

    assert_eq!(net(&app).counts().landed, 6, "the same net");
    assert_eq!(tokens_in_net(&app), before);
    assert_eq!(app.world().resource::<Generation>().current(), 0);
}

#[test]
fn a_failing_factory_keeps_the_old_net() {
    let chain = chain_with([1], true, false);
    let mut app = headless(chain.net);
    app.insert_resource(NetFactory::new(|| {
        let mut b = NetBuilder::new();
        b.place::<u32>("A");
        b.place::<u32>("A");
        b.build()
    }));
    update(&mut app);
    let before = tokens_in_net(&app);

    set_mode(&mut app, RunMode::RepeatFire);
    reset(&mut app);
    update(&mut app);

    assert_eq!(tokens_in_net(&app), before, "the old net, untouched");
    assert_eq!(net(&app).counts().landed, 0);
    assert_eq!(mode(&app), RunMode::Idle);
}

#[test]
fn a_factory_without_the_resettable_flag_does_not_reset() {
    // The factory is there, but the net never promised a rebuild is a reset.
    let build = || Ok::<_, BuildError>(chain([1, 2, 3]).net);
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build));
    update(&mut app);
    assert!(!net(&app).is_resettable());
    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 50, None, |app| mode(app) == RunMode::Idle);

    reset(&mut app);
    update(&mut app);

    assert_eq!(
        net(&app).counts().landed,
        6,
        "the same net, not a fresh one"
    );
    assert_eq!(app.world().resource::<Generation>().current(), 0);
}

#[test]
fn a_resettable_net_with_a_factory_resets() {
    let build = || Ok::<_, BuildError>(chain_with([1], true, false).net);
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build));
    update(&mut app);
    assert!(net(&app).is_resettable());
    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 50, None, |app| mode(app) == RunMode::Idle);
    assert_eq!(net(&app).counts().landed, 2);

    reset(&mut app);
    update(&mut app);

    assert_eq!(net(&app).counts().landed, 0, "rebuilt");
    assert_eq!(app.world().resource::<Generation>().current(), 1);
}

/// The names of the group entities of the canvas, in the index's order.
fn frames(app: &App) -> Vec<String> {
    let index = app.world().resource::<ViewIndex>();
    index
        .groups
        .iter()
        .map(|&entity| app.world().get::<GroupView>(entity).unwrap().name.clone())
        .collect()
}

#[test]
fn a_net_with_no_groups_is_laid_out_as_before_with_no_frame() {
    let c = chain([1]);
    let mut expected = Layout::default();
    expected.compute(&c.net);
    let nodes: Vec<LayoutNode> = c
        .net
        .places()
        .map(|(id, _)| LayoutNode::Place(id))
        .chain(
            c.net
                .transitions()
                .map(|(id, _)| LayoutNode::Transition(id)),
        )
        .collect();
    let mut app = headless(c.net);
    update(&mut app);
    assert!(app.world().resource::<ViewIndex>().groups.is_empty());
    assert_eq!(count_of::<GroupView>(&mut app), 0);
    assert_eq!(layout(&app).group_names().count(), 0);
    for node in nodes {
        assert_eq!(
            layout(&app).placement(node),
            expected.placement(node),
            "{node:?}"
        );
        assert_eq!(layout(&app).group_of(node), None);
    }
    let arcs: Vec<ArcView> = app
        .world()
        .resource::<ViewIndex>()
        .arcs
        .iter()
        .map(|&e| *app.world().get::<ArcView>(e).unwrap())
        .collect();
    assert!(arcs.iter().all(|arc| !arc.cross_group));
}

#[test]
fn a_net_with_groups_spawns_one_group_entity_per_group_in_declared_order() {
    // `In A -> Go A -> Out A -> Go B -> Out B`, `B` declared before `A`,
    // and `Spare` in no group.
    let mut b = NetBuilder::new();
    let group_b = b.group("B");
    let group_a = b.group("A");
    let a_in = b.place::<u32>("In A");
    let a_out = b.place::<u32>("Out A");
    let b_out = b.place::<u32>("Out B");
    let spare = b.place::<u32>("Spare");
    b.in_group(group_a, a_in);
    b.in_group(group_a, a_out);
    b.in_group(group_b, b_out);
    let go_a = b
        .transition(
            "Go A",
            (TakeArc::new(a_in).named("n"),),
            (a_out.named("a_out").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .group(group_a)
        .id();
    let go_b = b
        .transition(
            "Go B",
            (TakeArc::new(a_out).named("n"),),
            (b_out.named("b_out").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .group(group_b)
        .id();
    let net = b.build().expect("the net builds");
    // The open drawing: each group in its frame.
    let mut app = headless(net);
    app.insert_resource(GroupsAtStart::Open);
    update(&mut app);

    assert_eq!(frames(&app), ["B", "A"], "in declared order");
    let index = app.world().resource::<ViewIndex>();
    for &entity in &index.groups {
        let view = app.world().get::<GroupView>(entity).unwrap();
        let bounds = layout(&app)
            .group_bounds(&view.name)
            .expect("an open group's frame")
            .to_bevy();
        // The title's corner, just inside the frame's top-left corner.
        let at = app.world().get::<Transform>(entity).unwrap().translation;
        assert!(bounds.contains(at.truncate()), "{} at {at}", view.name);
        assert!(at.z < 0.0, "behind the nodes");
    }
    // Every member inside its frame; the place in no group in none.
    for (node, group) in [
        (LayoutNode::Place(a_in.id()), Some("A")),
        (LayoutNode::Place(a_out.id()), Some("A")),
        (LayoutNode::Transition(go_a), Some("A")),
        (LayoutNode::Place(b_out.id()), Some("B")),
        (LayoutNode::Transition(go_b), Some("B")),
        (LayoutNode::Place(spare.id()), None),
    ] {
        assert_eq!(layout(&app).group_of(node), group, "{node:?}");
        let at = layout(&app).position_of(node).unwrap().to_bevy();
        if let Some(group) = group {
            let frame = layout(&app).group_bounds(group).unwrap().to_bevy();
            assert!(frame.contains(at), "{node:?} in {group}");
        }
    }
    // `Out A -> Go B` crosses from one frame to the other, drawn fainter;
    // the arcs inside a frame do not.
    let crossing: Vec<(Entity, Entity)> = index
        .arcs
        .iter()
        .map(|&e| *app.world().get::<ArcView>(e).unwrap())
        .filter(|arc| arc.cross_group)
        .map(|arc| (arc.from, arc.to))
        .collect();
    assert_eq!(
        crossing,
        [(index.places[&a_out.id()], index.transitions[&go_b])]
    );
}

// ----- ghosts -------------------------------------------------------------

/// `Hub -> Use -> (Out, Hub)`, with one token in the hub.
fn hub_net(gate: &common::Gate) -> (Net, PlaceRef<u32>, PlaceRef<u32>, TransitionId) {
    let using = gate.clone();
    let mut b = NetBuilder::new();
    let hub = b.place::<u32>("Hub");
    let out = b.place::<u32>("Out");
    b.seed(hub, [1]);
    let t = b
        .transition(
            "Use",
            (TakeArc::new(hub).named("n"),),
            (out.named("out").passing_on("n"), hub.named("hub")),
            move |n: Lent<u32>| {
                using.wait();
                let next = *n + 1;
                (n.pass_on(), next)
            },
        )
        .id();
    (b.build().expect("the net builds"), hub, out, t)
}

fn ghosting_app(tween: Duration) -> (App, PlaceRef<u32>, PlaceRef<u32>, TransitionId) {
    ghosting_app_gated(tween, &common::Gate::opened())
}

/// [`ghosting_app`], `Use`'s transition function waiting at `gate`.
fn ghosting_app_gated(
    tween: Duration,
    gate: &common::Gate,
) -> (App, PlaceRef<u32>, PlaceRef<u32>, TransitionId) {
    let (net, hub, out, t) = hub_net(gate);
    let mut app = headless(net);
    app.insert_resource(LayoutRes(
        Layout::default().with_ghosting(Ghosting::named(["Hub"])),
    ));
    app.insert_resource(Pace {
        step_tween: tween,
        activate_tween: tween,
    });
    update(&mut app);
    (app, hub, out, t)
}

/// Fires `t` by hand and lands it, within the call.
fn fire(app: &mut App, t: TransitionId) {
    let mut net = app.world_mut().resource_mut::<NetRes>();
    net.0.fire_with(t, Launch::WAIT).unwrap();
}

#[test]
fn a_ghosted_place_has_a_ghost_per_transition_and_side_and_its_arcs_run_to_them() {
    let (mut app, hub, _, t) = ghosting_app(Duration::ZERO);
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.ghosts.len(), 2);
    let input = index.ghosts[&(hub.id(), t, GhostSide::Input)];
    let output = index.ghosts[&(hub.id(), t, GhostSide::Output)];
    let home = index.places[&hub.id()];
    let transition = index.transitions[&t];
    let arcs: Vec<ArcView> = index
        .arcs
        .iter()
        .map(|&e| *app.world().get::<ArcView>(e).unwrap())
        .collect();
    assert_eq!(arcs.len(), 3);
    assert!(arcs.iter().all(|e| e.from != home && e.to != home));
    assert!(arcs.iter().any(|e| e.from == input && e.to == transition));
    assert!(arcs.iter().any(|e| e.from == transition && e.to == output));
    // The home node still holds the token.
    assert_eq!(count_of::<TokenView>(&mut app), 1);
}

#[test]
fn a_ghost_mirrors_the_highlight_of_its_place() {
    let (mut app, hub, _, t) = ghosting_app(Duration::ZERO);
    fire(&mut app, t);
    update(&mut app);
    let index = app.world().resource::<ViewIndex>();
    let ghost = app
        .world()
        .get::<GhostView>(index.ghosts[&(hub.id(), t, GhostSide::Input)])
        .unwrap();
    let place = app
        .world()
        .get::<PlaceView>(index.places[&hub.id()])
        .unwrap();
    assert_eq!(ghost.state, place.state);
    assert_ne!(ghost.state, PlaceState::Idle);
}

#[test]
fn a_token_taken_through_a_ghost_flies_from_the_ghost_to_the_transition() {
    // Use waits at the gate, so that it stays in flight until the test
    // lands it.
    let gate = common::Gate::default();
    let (mut app, hub, _, t) = ghosting_app_gated(FRAME * 10, &gate);
    let token = *tokens_in_net(&app).iter().next().unwrap();
    let launched = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .fire(t)
        .unwrap()
        .expect("named");
    update(&mut app);
    let ghost = layout(&app)
        .ghost_position(hub.id(), t, GhostSide::Input)
        .unwrap()
        .to_bevy();
    let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
    let (_, tween) = departing
        .iter(app.world())
        .find(|(d, _)| d.token == token)
        .map(|(d, t)| (*d, *t))
        .expect("the token departs");
    assert_eq!(tween.from, ghost);
    assert_eq!(
        tween.to,
        layout(&app).position_of_transition(t).unwrap().to_bevy()
    );
    gate.open();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .wait(&[launched])
        .unwrap();
    update(&mut app);
}

#[test]
fn a_token_put_through_a_ghost_flies_to_it_then_snaps_into_its_place() {
    let (mut app, hub, _, t) = ghosting_app(FRAME * 4);
    fire(&mut app, t);
    update(&mut app);
    let ghost = layout(&app)
        .ghost_position(hub.id(), t, GhostSide::Output)
        .unwrap()
        .to_bevy();
    let centre = layout(&app).position_of_transition(t).unwrap().to_bevy();
    let mut query = app.world_mut().query::<(&TokenView, &ViaGhost, &Tween)>();
    let (view, via, tween) = query
        .iter(app.world())
        .map(|(v, via, t)| (v.clone(), *via, *t))
        .next()
        .expect("the token for the hub flies through the ghost");
    assert_eq!(view.place, hub.id());
    assert_eq!(via.0, ghost);
    assert_eq!((tween.from, tween.to), (centre, ghost));

    // Once there it belongs to the hub's slot, with no flight across.
    for _ in 0..12 {
        update(&mut app);
    }
    assert_eq!(count_of::<ViaGhost>(&mut app), 0);
    let token = view.id;
    assert_eq!(
        token_position(&mut app, token),
        layout(&app)
            .position_of_token(hub.id(), 0)
            .unwrap()
            .to_bevy()
    );
    assert!(tween_start(&mut app, token).is_none());
}

// ----- filtered views -----------------------------------------------------

/// `In A -> Go A -> Out A -> Go B -> Out B`, one token in `In A` and one in
/// `Out A`, each node in the group its name ends with.
struct Split {
    net: Net,
    a_out: PlaceRef<u32>,
    b_out: PlaceRef<u32>,
    a_go: TransitionId,
    b_go: TransitionId,
}

fn split() -> Split {
    let mut b = NetBuilder::new();
    let group_a = b.group("A");
    let group_b = b.group("B");
    let a_in = b.place::<u32>("In A");
    let a_out = b.place::<u32>("Out A");
    let b_out = b.place::<u32>("Out B");
    b.in_group(group_a, a_in);
    b.in_group(group_a, a_out);
    b.in_group(group_b, b_out);
    b.seed(a_in, [1]);
    b.seed(a_out, [2]);
    let a_go = b
        .transition(
            "Go A",
            (TakeArc::new(a_in).named("n"),),
            (a_out.named("a_out").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .group(group_a)
        .id();
    let b_go = b
        .transition(
            "Go B",
            (TakeArc::new(a_out).named("n"),),
            (b_out.named("b_out").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .group(group_b)
        .id();
    Split {
        net: b.build().expect("the net builds"),
        a_out,
        b_out,
        a_go,
        b_go,
    }
}

/// The split under `filter`, moves taking `tween`, with every group open:
/// the filter's tests are about the open drawing, each group in its frame
/// (DESIGN §3.13).
fn split_app(filter: ViewFilter, tween: Duration) -> (App, Split) {
    let mut sp = split();
    let net = std::mem::replace(&mut sp.net, NetBuilder::new().build().unwrap());
    let mut app = headless(net);
    app.insert_resource(filter)
        .insert_resource(GroupsAtStart::Open)
        .insert_resource(Pace {
            step_tween: tween,
            activate_tween: tween,
        });
    app.update();
    (app, sp)
}

fn set_filter(app: &mut App, filter: ViewFilter) {
    *app.world_mut().resource_mut::<ViewFilter>() = filter;
}

#[test]
fn a_group_filter_shows_its_transitions_and_the_places_they_touch() {
    let (mut app, sp) = split_app(ViewFilter::group("B"), Duration::ZERO);
    let index = app.world().resource::<ViewIndex>();
    let mut places: Vec<_> = index.places.keys().copied().collect();
    places.sort_by_key(|p| p.index());
    assert_eq!(places, [sp.a_out.id(), sp.b_out.id()]);
    assert_eq!(
        index.transitions.keys().copied().collect::<Vec<_>>(),
        [sp.b_go]
    );
    assert_eq!(index.arcs.len(), 2);
    assert_eq!(
        index.tokens.len(),
        1,
        "only Out A's token is in a shown place"
    );
    // Laid out on its own: no frames.
    assert_eq!(layout(&app).group_names().count(), 0);
    assert!(index.groups.is_empty());

    // Everything again, each group in its frame.
    set_filter(&mut app, ViewFilter::All);
    update(&mut app);
    assert_eq!(frames(&app), ["A", "B"]);
    assert_eq!(app.world().resource::<ViewIndex>().places.len(), 3);
}

/// `In A -> Go A -> Out A -> Go B -> Out B -> Go C -> Out C`, each node in
/// the group its name ends with, and `Lone -> Go Lone -> Lone Out` in no
/// group, under `filter`, with every group open.
fn trio_app(filter: ViewFilter) -> App {
    let mut b = NetBuilder::new();
    let [a, group_b, c] = ["A", "B", "C"].map(|name| b.group(name));
    let a_in = b.place::<u32>("In A");
    let a_out = b.place::<u32>("Out A");
    let b_out = b.place::<u32>("Out B");
    let c_out = b.place::<u32>("Out C");
    let lone = b.place::<u32>("Lone");
    let lone_out = b.place::<u32>("Lone Out");
    b.in_group(a, a_in);
    b.in_group(a, a_out);
    b.in_group(group_b, b_out);
    b.in_group(c, c_out);
    b.seed(a_in, [1]);
    b.transition(
        "Go A",
        (TakeArc::new(a_in).named("n"),),
        (a_out.named("a_out").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    )
    .group(a);
    b.transition(
        "Go B",
        (TakeArc::new(a_out).named("n"),),
        (b_out.named("b_out").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    )
    .group(group_b);
    b.transition(
        "Go C",
        (TakeArc::new(b_out).named("n"),),
        (c_out.named("c_out").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    )
    .group(c);
    b.transition(
        "Go Lone",
        (TakeArc::new(lone).named("n"),),
        (lone_out.named("lone_out").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    let mut app = headless(b.build().expect("the net builds"));
    app.insert_resource(filter)
        .insert_resource(GroupsAtStart::Open);
    app.update();
    app
}

#[test]
fn a_set_of_groups_shows_their_transitions_each_in_its_own_frame() {
    let mut app = trio_app(ViewFilter::groups(["A", "C"]));
    let index = app.world().resource::<ViewIndex>();
    // Go A and Go C, with every place they touch: Out B is foreign, and
    // nothing in no group is touched.
    assert_eq!(index.transitions.len(), 2);
    assert_eq!(index.places.len(), 4);
    assert_eq!(index.arcs.len(), 4);
    assert_eq!(index.groups.len(), 2, "one frame per member of the set");
    assert_eq!(layout(&app).group_names().collect::<Vec<_>>(), ["A", "C"]);
    assert_eq!(frames(&app), ["A", "C"]);

    // Everything again: all three frames, and the nodes in no group
    // with none.
    set_filter(&mut app, ViewFilter::All);
    update(&mut app);
    assert_eq!(app.world().resource::<ViewIndex>().transitions.len(), 4);
    assert_eq!(frames(&app), ["A", "B", "C"]);
}

#[test]
fn a_set_with_no_match_shows_everything_and_one_with_some_shows_those() {
    let app = trio_app(ViewFilter::groups(["X", "Y"]));
    assert_eq!(app.world().resource::<ViewIndex>().transitions.len(), 4);
    let app = trio_app(ViewFilter::Groups(Default::default()));
    assert_eq!(app.world().resource::<ViewIndex>().transitions.len(), 4);
    let app = trio_app(ViewFilter::groups(["B", "Nope"]));
    assert_eq!(app.world().resource::<ViewIndex>().transitions.len(), 1);
}

#[test]
fn the_empty_name_is_a_group_like_any_other_and_never_the_nodes_in_none() {
    // `In -> Go -> Out` in the group called `""`, and `Lone -> Go Lone ->
    // Lone Out` in no group. Both libraries refuse the empty name at build,
    // so the net comes over a connection, as a runner from before they did
    // could send it.
    let (mut app, handle) = common::scripted(None);
    let arc = |place: &str, transition: &str, direction: &str| match direction {
        "in" => json!({"name": "token", "place": place, "transition": transition,
                       "direction": "in", "does": "take"}),
        _ => {
            json!({"name": "token", "place": place, "transition": transition, "direction": "out", "count": 1})
        }
    };
    let place = |name: &str, group: Option<&str>| {
        let mut place = json!({"name": name, "type_name": null, "serializable": false});
        if let Some(group) = group {
            place["group"] = json!(group);
        }
        place
    };
    let mut go = common::wire_transition("Go");
    go["group"] = json!("");
    let state = json!({
        "protocol_version": 4, "runtime": "python", "net": "unnamed", "generation": 1,
        "marking_stamp": 0, "running": false, "running_stamp": 0,
        "topology": {
            "groups": [""],
            "places": [
                place("In", Some("")), place("Out", Some("")),
                place("Lone", None), place("Lone Out", None),
            ],
            "transitions": [go, common::wire_transition("Go Lone")],
            "arcs": [
                arc("In", "Go", "in"), arc("Out", "Go", "out"),
                arc("Lone", "Go Lone", "in"), arc("Lone Out", "Go Lone", "out"),
            ],
            "tie_break": "first_declared",
        },
        "transitions": {},
        "marking": {"places": {}},
        "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                     "last_landed": null, "last_progress_at": null},
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    });
    common::connect(
        &mut app,
        &handle,
        common::python_describe(),
        common::python_load(1),
        state,
    );
    let lonely = TransitionId::new(1);
    assert_eq!(frames(&app), [""], "a frame, titled with the empty name");

    // The filter on `""` shows that group, not the nodes in no group.
    set_filter(&mut app, ViewFilter::group(""));
    app.update();
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.transitions.len(), 1);
    assert!(!index.transitions.contains_key(&lonely));
    assert_eq!(index.places.len(), 2);
}

#[test]
fn a_filter_naming_no_group_shows_everything() {
    let (app, _) = split_app(ViewFilter::group("Nope"), Duration::ZERO);
    assert_eq!(app.world().resource::<ViewIndex>().places.len(), 3);
    let (app, _) = split_app(ViewFilter::All, Duration::ZERO);
    assert_eq!(app.world().resource::<ViewIndex>().transitions.len(), 2);
}

#[test]
fn a_hidden_transitions_firing_just_changes_the_shown_tokens() {
    let (mut app, sp) = split_app(ViewFilter::group("B"), FRAME * 10);
    // Go A is hidden: it takes In A's token (hidden) and puts one into Out A
    // (shown).
    fire(&mut app, sp.a_go);
    app.update();
    assert_eq!(
        count_of::<Departing>(&mut app),
        0,
        "no flight into a hidden node"
    );
    assert_eq!(count_of::<Tween>(&mut app), 0, "and none out of it");
    assert_eq!(
        count_of::<TokenView>(&mut app),
        2,
        "the new token just appears"
    );

    // Go B is shown: its input flies to it as usual and, passed on, goes
    // on out into Out B as the same disc, under the same id.
    let front = net(&app).tokens(sp.a_out.id()).next().expect("a token").0;
    let disc = app.world().resource::<ViewIndex>().tokens[&front];
    fire(&mut app, sp.b_go);
    app.update();
    assert_eq!(count_of::<Departing>(&mut app), 0, "no disc left behind");
    assert_eq!(
        net(&app)
            .tokens(sp.b_out.id())
            .next()
            .map(|(token, _)| token),
        Some(front)
    );
    assert_eq!(app.world().resource::<ViewIndex>().tokens[&front], disc);
    assert_eq!(
        app.world().get::<TokenView>(disc).map(|view| view.place),
        Some(sp.b_out.id())
    );
    assert!(app.world().get::<Tween>(disc).is_some(), "on its way");
}

#[test]
fn a_shown_token_taken_by_a_hidden_transition_just_vanishes() {
    // Filter A: Go A is shown, Out B is hidden. Go B (hidden) takes from Out A
    // (shown): the token vanishes without travelling.
    let (mut app, sp) = split_app(ViewFilter::group("A"), FRAME * 10);
    fire(&mut app, sp.b_go);
    app.update();
    assert_eq!(count_of::<Departing>(&mut app), 0);
    assert_eq!(count_of::<TokenView>(&mut app), 1);
    assert!(
        !app.world()
            .resource::<ViewIndex>()
            .places
            .contains_key(&sp.b_out.id())
    );
}

#[test]
fn changing_the_filter_clears_a_selection_it_hides_and_keeps_the_stats() {
    let (mut app, sp) = split_app(ViewFilter::All, Duration::ZERO);
    update(&mut app);
    *app.world_mut().resource_mut::<Selection>() = Selection::Transition(sp.a_go);
    fire(&mut app, sp.a_go);
    // Same frame: the filter changes before the mirror sees the firing.
    set_filter(&mut app, ViewFilter::group("B"));
    app.update();
    assert_eq!(*app.world().resource::<Selection>(), Selection::None);
    assert_eq!(app.world().resource::<FiringStats>().fired(sp.a_go), 1);
}

#[test]
fn a_net_whose_groups_hold_nothing_builds_a_view_without_panicking() {
    let mut b = NetBuilder::new();
    b.group("Empty");
    let net = b.build().expect("a net with an empty group builds");
    let mut app = headless(net);
    update(&mut app);
    update(&mut app);
    assert!(app.world().resource::<ViewIndex>().groups.is_empty());
    let net = NetBuilder::new().build().expect("an empty net builds");
    let mut app = headless(net);
    app.insert_resource(ViewFilter::group("Empty"));
    update(&mut app);
    update(&mut app);
    assert!(app.world().resource::<ViewIndex>().groups.is_empty());
}

#[test]
fn a_filtered_view_has_no_home_node_for_a_foreign_hub_but_keeps_its_ghosts() {
    let mut b = NetBuilder::new();
    let group_a = b.group("A");
    let group_b = b.group("B");
    let a_in = b.place::<u32>("In A");
    let hub = b.place::<u32>("Hub");
    let a_out = b.place::<u32>("Out A");
    b.in_group(group_a, a_in);
    b.in_group(group_b, hub);
    b.in_group(group_a, a_out);
    b.seed(a_in, [1]);
    b.seed(hub, [2]);
    let go = b
        .transition(
            "Go A",
            (
                TakeArc::new(a_in).named("n"),
                TakeArc::new(hub).named("hub"),
            ),
            (a_out.named("a_out").passing_on("n"),),
            |n: Lent<u32>, _: Lent<u32>| (n.pass_on(),),
        )
        .group(group_a)
        .id();
    let mut app = headless(b.build().unwrap());
    // The open drawing: `B`, outside the filter, unframed rather than a
    // box.
    app.insert_resource(LayoutRes(
        Layout::default().with_ghosting(Ghosting::named(["Hub"])),
    ))
    .insert_resource(ViewFilter::group("A"))
    .insert_resource(GroupsAtStart::Open);
    app.update();
    let index = app.world().resource::<ViewIndex>();
    assert!(
        !index.places.contains_key(&hub.id()),
        "the ghost stands for it"
    );
    assert!(index.ghosts.contains_key(&(hub.id(), go, GhostSide::Input)));
    assert_eq!(index.places.len(), 2);

    // Picking the ghost selects the hub, and the view keeps that selection.
    *app.world_mut().resource_mut::<Selection>() = Selection::Place(hub.id());
    app.update();
    assert_eq!(
        *app.world().resource::<Selection>(),
        Selection::Place(hub.id())
    );
}

/// Two transitions, each with a token free, whose transition functions wait
/// at `gate`: `Left` takes from `A` into `B`, `Right` from `C` into `D`.
fn two_free(gate: &common::Gate) -> (Net, TransitionId, TransitionId) {
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let b_out = b.place::<u32>("B");
    let c = b.place::<u32>("C");
    let d = b.place::<u32>("D");
    b.seed(a, [1]);
    b.seed(c, [2]);
    let (left_gate, right_gate) = (gate.clone(), gate.clone());
    let left = b
        .transition(
            "Left",
            (TakeArc::new(a).named("n"),),
            (b_out.named("out").passing_on("n"),),
            move |n: Lent<u32>| {
                left_gate.wait();
                (n.pass_on(),)
            },
        )
        .id();
    let right = b
        .transition(
            "Right",
            (TakeArc::new(c).named("n"),),
            (d.named("out").passing_on("n"),),
            move |n: Lent<u32>| {
                right_gate.wait();
                (n.pass_on(),)
            },
        )
        .id();
    (b.build().expect("the net builds"), left, right)
}

/// Fire launches one firing, the one the net chooses; Step launches a
/// maximal step, every firing that can start now, here both transitions at
/// once. The stepper follows every firing the Step launched, and is ready
/// again only once each has landed.
#[test]
fn step_launches_every_firing_that_can_start_now_and_fire_launches_one() {
    let stepper = |app: &App| {
        let stepper = app.world().resource::<Stepper>();
        (stepper.phase(), stepper.transitions())
    };
    let landed = |app: &App| net(app).counts().landed;

    let gate = common::Gate::default();
    let (built, left, _) = two_free(&gate);
    let mut app = headless(built);
    app.insert_resource(Executor::Threads);
    update(&mut app);
    app.world_mut().resource_mut::<Stepper>().request_fire();
    update(&mut app);
    assert_eq!(net(&app).counts().launched, 1, "Fire launches one");
    assert_eq!(stepper(&app).1, [left], "the first declared");
    gate.open();
    run_until(&mut app, 5000, Some(Duration::from_millis(1)), |app| {
        stepper(app).0 == common::FiringPhase::Ready
    });
    assert_eq!((landed(&app), mode(&app)), (1, RunMode::Idle));

    let gate = common::Gate::default();
    let (built, left, right) = two_free(&gate);
    let mut app = headless(built);
    app.insert_resource(Executor::Threads);
    update(&mut app);
    app.world_mut().resource_mut::<Stepper>().request_step();
    update(&mut app);
    assert_eq!(net(&app).counts().launched, 2, "Step launches both");
    assert_eq!(stepper(&app).1, [left, right], "followed, in launch order");

    // One lands; the step is not over until the other has.
    gate.let_through(1);
    run_until(&mut app, 5000, Some(Duration::from_millis(1)), |app| {
        landed(app) == 1
    });
    for _ in 0..3 {
        update(&mut app);
    }
    assert_eq!(stepper(&app).0, common::FiringPhase::Running, "one to go");
    gate.open();
    run_until(&mut app, 5000, Some(Duration::from_millis(1)), |app| {
        stepper(app).0 == common::FiringPhase::Ready
    });
    assert_eq!((landed(&app), mode(&app)), (2, RunMode::Idle));
}
