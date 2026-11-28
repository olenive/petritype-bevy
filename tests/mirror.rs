//! The mirror, the run modes and the layout, headless.
//!
//! Every app here runs `MinimalPlugins` plus [`MirrorPlugin`]: no window, no
//! renderer, no font. [`RenderPlugin`](petritype_bevy::RenderPlugin) is
//! exercised only by `examples/parcel.rs`.
//!
//! Time is driven by hand with `TimeUpdateStrategy::ManualDuration`, so a
//! frame is exactly [`FRAME`] long whatever the machine is doing. Bodies run
//! with [`Executor::Inline`] unless a test says otherwise, and token moves
//! take zero time unless a test sets a [`Pace`], so every run is the same
//! sequence of frames.

use std::collections::HashSet;
use std::error::Error;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use petritype::{Net, NetBuilder, PlaceId, PlaceRef, TakeAllEdge, TakeEdge, TokenId, TransitionId};
use petritype_bevy::{
    Departing, Direction, EdgeView, Epoch, Executor, FiringStats, Generation, GhostSide, GhostView,
    Ghosting, GroupView, GroupsAtStart, Layout, LayoutNode, LayoutRes, MirrorPlugin, NetFactory,
    NetRes, Pace, Paint, Palette, PlaceState, PlaceView, ResetNet, RunMode, Selection, StepPhase,
    Stepper, TOKEN_CAPACITY, Theme, ThemePlugin, ToBevy, TokenOverflow, TokenView, TransitionState,
    TransitionView, Tween, ViaGhost, ViewFilter, ViewIndex,
};
use serde_json::json;

mod common;

/// How much time one `app.update()` takes, as far as the app is concerned.
const FRAME: Duration = Duration::from_millis(16);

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
/// asked: the one place of the closed chain where a token from outside
/// comes in or leaves.
fn chain_with(seed: impl IntoIterator<Item = u32>, resettable: bool, c_is_port: bool) -> Chain {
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
        .transition("Move", (TakeEdge(a),), (b,), |n: u32| (n,))
        .id();
    let t2 = builder
        .transition("Pass", (TakeEdge(b),), (c,), |n: u32| (n + 1,))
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

/// The error a failing body returns.
#[derive(Debug)]
struct Boom;

impl fmt::Display for Boom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("boom")
    }
}

impl Error for Boom {}

/// `A -> Boom` (always fails) beside `D -> Fine` (always works).
///
/// `Boom` is declared first, so the default selector picks it while `A` has
/// anything in it.
fn failing(restore: bool) -> (Net, TransitionId, TransitionId, PlaceRef<u32>) {
    let mut builder = NetBuilder::new();
    let a = builder.place::<u32>("A");
    let d = builder.place::<u32>("D");
    let out = builder.place::<u32>("Out");
    let fine_out = builder.place::<u32>("Fine Out");
    builder.seed(a, [1]);
    builder.seed(d, [9]);
    let mut boom = builder.transition("Boom", (TakeEdge(a),), (out,), |_n: u32| {
        Err::<(u32,), Boom>(Boom)
    });
    if restore {
        boom.restore_tokens_on_failure();
    }
    let boom = boom.id();
    let fine = builder
        .transition("Fine", (TakeEdge(d),), (fine_out,), |n: u32| (n,))
        .id();
    (builder.build().expect("the net builds"), boom, fine, a)
}

/// A parcel, as in `examples/parcel.rs`.
#[derive(Debug, Clone, PartialEq)]
struct Parcel {
    id: u32,
    deferrals: u32,
}

/// The parcel net from `examples/parcel.rs`, with its node ids in the order
/// they should be stacked: Receiving, Sort, Sorting, Stage, Staging Area,
/// Dispatch Truck, Dispatched.
fn parcel() -> (Net, Vec<LayoutNode>) {
    let mut b = NetBuilder::new();
    let receiving = b.place::<Parcel>("Receiving");
    let sorting = b.place::<Parcel>("Sorting");
    let staging = b.place::<Parcel>("Staging Area");
    let dispatched = b.place::<Parcel>("Dispatched");
    b.seed(receiving, (1..=8).map(|id| Parcel { id, deferrals: 0 }));
    let sort = b
        .transition("Sort", (TakeEdge(receiving),), (sorting,), |p: Parcel| (p,))
        .id();
    let stage = b
        .transition("Stage", (TakeEdge(sorting),), (staging,), |p: Parcel| (p,))
        .id();
    let dispatch = b
        .transition(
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
        })
        .id();
    let order = vec![
        LayoutNode::Place(receiving.id()),
        LayoutNode::Transition(sort),
        LayoutNode::Place(sorting.id()),
        LayoutNode::Transition(stage),
        LayoutNode::Place(staging.id()),
        LayoutNode::Transition(dispatch),
        LayoutNode::Place(dispatched.id()),
    ];
    (b.build().expect("the net builds"), order)
}

/// An app with the mirror and nothing else: no window, no renderer. Bodies
/// run inline and tokens move instantly.
fn headless(net: Net) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(net))
        .insert_resource(Executor::Inline)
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

fn phase(app: &App) -> StepPhase {
    app.world().resource::<Stepper>().phase()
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
/// took. With `pause`, sleeps that long between frames, for bodies on real
/// threads.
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
fn building_the_view_spawns_one_entity_per_node_edge_and_token() {
    let chain = chain([1, 2, 3]);
    let mut app = headless(chain.net);

    update(&mut app);

    assert_eq!(count_of::<PlaceView>(&mut app), 3, "A, B, C");
    assert_eq!(count_of::<TransitionView>(&mut app), 2, "Move, Pass");
    assert_eq!(count_of::<EdgeView>(&mut app), 4, "one in and one out each");
    assert_eq!(count_of::<TokenView>(&mut app), 3, "the three seeds");

    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.places.len(), 3);
    assert_eq!(index.transitions.len(), 2);
    assert_eq!(index.tokens.len(), 3);
    assert_eq!(index.edges.len(), 4);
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
    assert_eq!(net(&app).fired_count(), 0);
    assert_eq!(mode(&app), RunMode::Idle);
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Fireable);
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

    assert_eq!(net(&app).fired_count(), 0);
    assert_eq!(tokens_in_net(&app), before, "the marking never moved");
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Fireable);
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
    assert_eq!(count_of::<TokenOverflow>(&mut app), 25 - TOKEN_CAPACITY);

    let layout = layout(&app);
    let slots: Vec<Vec2> = (0..TOKEN_CAPACITY)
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
    assert_eq!(layout.token_offset(TOKEN_CAPACITY), None);
}

#[test]
fn toggling_a_transition_restyles_it() {
    let chain = chain([1]);
    let mut app = headless(chain.net);

    update(&mut app);
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Fireable);

    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .disable(chain.t1)
        .expect("the transition exists");
    update(&mut app);
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Disabled);

    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .enable(chain.t1)
        .expect("the transition exists");
    update(&mut app);
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Fireable);
}

#[test]
fn a_staged_firing_is_running_between_its_halves() {
    let chain = chain([5]);
    let mut app = headless(chain.net);
    update(&mut app);

    let completed = {
        let mut net = app.world_mut().resource_mut::<NetRes>();
        let firing = net.0.launch(chain.t1).expect("Move is fireable");
        firing.run()
    };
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

    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .distribute(completed)
        .expect("this firing is ours");
    update(&mut app);

    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Idle);
    assert_eq!(state_of(&mut app, chain.t2), TransitionState::Fireable);
    assert_eq!(count_of::<TokenView>(&mut app), 1, "the output landed");
    let b = app.world().resource::<ViewIndex>().places[&chain.b.id()];
    assert_eq!(
        app.world().get::<PlaceView>(b).unwrap().state,
        PlaceState::OutputSelected
    );
}

// ----- the layout ---------------------------------------------------------

#[test]
fn the_parcel_net_is_one_column_in_order_with_one_back_edge() {
    let (net, order) = parcel();
    let mut app = headless(net);
    update(&mut app);

    let layout = layout(&app);
    let positions: Vec<Vec2> = order
        .iter()
        .map(|&node| {
            layout
                .position_of(node)
                .expect("every node is placed")
                .to_bevy()
        })
        .collect();
    for (rank, (&node, position)) in order.iter().zip(&positions).enumerate() {
        assert_eq!(layout.placement(node).unwrap().rank, rank, "{node:?}");
        assert!(
            (position.x - positions[0].x).abs() < 1e-3,
            "{node:?} is in the column"
        );
    }
    for pair in positions.windows(2) {
        assert!(
            pair[1].y < pair[0].y - 100.0,
            "each node is a rank below the last"
        );
    }

    let back: Vec<(LayoutNode, LayoutNode)> = layout.back_edges().collect();
    assert_eq!(
        back,
        [(order[5], order[4])],
        "Dispatch Truck -> Staging Area is the one back-edge"
    );
    let mut edges = app.world_mut().query::<&EdgeView>();
    let curved = edges.iter(app.world()).filter(|e| e.back).count();
    assert_eq!(curved, 1, "and it is the one edge drawn curved");
}

#[test]
fn a_branching_net_shares_a_rank_in_a_deterministic_order() {
    let build = || {
        let mut b = NetBuilder::new();
        let source = b.place::<u32>("Source");
        let left = b.place::<u32>("Left Out");
        let right = b.place::<u32>("Right Out");
        let go_left = b
            .transition("Go Left", (TakeEdge(source),), (left,), |n: u32| (n,))
            .id();
        let go_right = b
            .transition("Go Right", (TakeEdge(source),), (right,), |n: u32| (n,))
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
    assert_eq!(layout.back_edges().count(), 0);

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

#[test]
fn a_single_step_launches_waits_runs_and_distributes() {
    // A body that counts its calls, so the test can see when it ran.
    let calls = Arc::new(AtomicUsize::new(0));
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let out = b.place::<u32>("B");
    b.seed(a, [7]);
    let counter = Arc::clone(&calls);
    let t = b
        .transition("Move", (TakeEdge(a),), (out,), move |n: u32| {
            counter.fetch_add(1, Ordering::SeqCst);
            (n,)
        })
        .id();
    let mut app = headless(b.build().expect("the net builds"));
    // Slow enough to watch: three frames per move.
    app.insert_resource(Pace {
        step_tween: FRAME * 3,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);

    app.world_mut().resource_mut::<Stepper>().request_step();
    update(&mut app);
    assert_eq!(phase(&app), StepPhase::Absorbing(t));
    assert_eq!(state_of(&mut app, t), TransitionState::Selected);
    assert_eq!(
        count_of::<Departing>(&mut app),
        1,
        "the input is travelling"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0, "the body waits for it");
    assert_eq!(net(&app).in_flight(), [t], "but the firing is launched");

    let frames = run_until(&mut app, 20, None, |app| {
        matches!(phase(app), StepPhase::Running(_))
    });
    assert!(frames >= 2, "the move took its time");
    assert_eq!(count_of::<Departing>(&mut app), 0, "absorbed");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "and now the body ran");

    run_until(&mut app, 20, None, |app| {
        matches!(phase(app), StepPhase::Settling(_))
    });
    assert_eq!(net(&app).fired_count(), 1, "distributed");
    let produced = *tokens_in_net(&app).iter().next().unwrap();
    let centre = layout(&app).position_of_transition(t).unwrap().to_bevy();
    assert_eq!(
        tween_start(&mut app, produced),
        Some(centre),
        "the output starts at the transition"
    );

    run_until(&mut app, 20, None, |app| phase(app) == StepPhase::Ready);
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
    assert_eq!(net(&app).fired_count(), 1);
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

    app.world_mut().resource_mut::<Stepper>().request_step();
    update(&mut app);
    assert_eq!(phase(&app), StepPhase::Absorbing(chain.t1));

    // A second click while the first step is still animating.
    app.world_mut().resource_mut::<Stepper>().request_step();
    run_until(&mut app, 40, None, |app| phase(app) == StepPhase::Ready);
    for _ in 0..20 {
        update(&mut app);
    }
    assert_eq!(net(&app).fired_count(), 1, "the second click was dropped");
    assert_eq!(phase(&app), StepPhase::Ready);
    assert_eq!(mode(&app), RunMode::Idle);

    // A click when idle fires exactly one more.
    app.world_mut().resource_mut::<Stepper>().request_step();
    run_until(&mut app, 40, None, |app| {
        app.world().resource::<Stepper>().is_busy()
    });
    run_until(&mut app, 40, None, |app| phase(app) == StepPhase::Ready);
    for _ in 0..20 {
        update(&mut app);
    }
    assert_eq!(net(&app).fired_count(), 2, "exactly one per idle click");
}

#[test]
fn repeat_step_goes_through_every_phase_and_stops_at_quiescence() {
    let chain = chain([1, 2, 3, 4]);
    let mut app = headless(chain.net);
    update(&mut app);
    set_mode(&mut app, RunMode::RepeatStep);

    let mut seen = Vec::new();
    run_until(&mut app, 400, None, |app| {
        let now = phase(app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        mode(app) == RunMode::Idle
    });

    assert_eq!(net(&app).fired_count(), 8, "four tokens, two hops each");
    assert_eq!(net(&app).count(chain.c.id()), 4);
    assert_eq!(
        &seen[..4],
        [
            StepPhase::Absorbing(chain.t1),
            StepPhase::Running(chain.t1),
            StepPhase::Settling(chain.t1),
            StepPhase::Ready,
        ],
        "one firing, all the way through, before the next"
    );
    let launches = seen
        .iter()
        .filter(|p| matches!(p, StepPhase::Absorbing(_)))
        .count();
    assert_eq!(launches, 8, "one launch per firing");

    for _ in 0..30 {
        update(&mut app);
    }
    assert_eq!(net(&app).fired_count(), 8, "and stays stopped");
    assert_eq!(state_of(&mut app, chain.t1), TransitionState::Idle);
    assert_eq!(state_of(&mut app, chain.t2), TransitionState::Idle);
}

#[test]
fn repeat_step_fires_in_the_installed_selectors_order() {
    // Two transitions competing for one place. The default rule would pick
    // `First` every time; this selector prefers the one declared last.
    let mut b = NetBuilder::new();
    let inbox = b.place::<u32>("Inbox");
    let out = b.place::<u32>("Out");
    b.seed(inbox, [1, 2, 3]);
    let first = b
        .transition("First", (TakeEdge(inbox),), (out,), |n: u32| (n,))
        .id();
    let second = b
        .transition("Second", (TakeEdge(inbox),), (out,), |n: u32| (n,))
        .id();
    let mut net0 = b.build().expect("the net builds");
    net0.set_selector(|_net, fireable| fireable.last().copied());
    let mut app = headless(net0);
    update(&mut app);
    set_mode(&mut app, RunMode::RepeatStep);

    let mut launched = Vec::new();
    let mut before = StepPhase::Ready;
    run_until(&mut app, 100, None, |app| {
        let now = phase(app);
        if let StepPhase::Absorbing(t) = now
            && now != before
        {
            launched.push(t);
        }
        before = now;
        mode(app) == RunMode::Idle
    });

    assert_eq!(launched, [second, second, second], "never {first:?}");
    assert_eq!(net(&app).fired_count(), 3);
    assert_eq!(net(&app).count(out.id()), 3);
}

#[test]
fn turning_repeat_step_off_finishes_the_current_firing() {
    let chain = chain([1, 2, 3]);
    let mut app = headless(chain.net);
    update(&mut app);
    set_mode(&mut app, RunMode::RepeatStep);
    update(&mut app);
    assert_eq!(phase(&app), StepPhase::Absorbing(chain.t1));

    set_mode(&mut app, RunMode::Idle);
    run_until(&mut app, 20, None, |app| phase(app) == StepPhase::Ready);
    for _ in 0..10 {
        update(&mut app);
    }
    assert_eq!(net(&app).fired_count(), 1, "that one firing, and no more");
    assert!(net(&app).in_flight().is_empty(), "nothing stranded");
}

#[test]
fn a_failing_body_shows_failed_and_repeat_step_carries_on() {
    let (net0, boom, fine, a) = failing(false);
    let mut app = headless(net0);
    update(&mut app);
    set_mode(&mut app, RunMode::RepeatStep);

    let mut boom_failed = false;
    run_until(&mut app, 100, None, |app| {
        boom_failed |= state_of(app, boom) == TransitionState::Failed;
        mode(app) == RunMode::Idle
    });

    assert!(boom_failed, "Boom was drawn failed");
    assert_eq!(
        net(&app).count(a.id()),
        0,
        "a failed firing loses its inputs"
    );
    assert_eq!(net(&app).fired_count(), 1, "Fine fired after it");

    // The flash runs out.
    for _ in 0..30 {
        update(&mut app);
    }
    assert_eq!(state_of(&mut app, boom), TransitionState::Idle);
    assert_eq!(state_of(&mut app, fine), TransitionState::Idle);
}

#[test]
fn a_restoring_failure_puts_the_tokens_back_in_their_slots() {
    let (net0, boom, _fine, a) = failing(true);
    let mut app = headless(net0);
    app.insert_resource(Pace {
        step_tween: FRAME * 2,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);
    let before = tokens_in_net(&app);

    app.world_mut().resource_mut::<Stepper>().request_step();
    run_until(&mut app, 20, None, |app| {
        matches!(phase(app), StepPhase::Settling(_))
    });
    assert_eq!(state_of(&mut app, boom), TransitionState::Failed);
    assert_eq!(net(&app).count(a.id()), 1, "restore_tokens_on_failure");
    assert_eq!(tokens_in_net(&app), before, "with the ids they had");
    let restored = *before
        .iter()
        .find(|t| net(&app).tokens(a.id()).any(|(id, _)| id == **t))
        .unwrap();
    let centre = layout(&app).position_of_transition(boom).unwrap().to_bevy();
    assert_eq!(
        tween_start(&mut app, restored),
        Some(centre),
        "it travels back from the transition"
    );

    run_until(&mut app, 20, None, |app| phase(app) == StepPhase::Ready);
    let slot = layout(&app).position_of_token(a.id(), 0).unwrap().to_bevy();
    assert_eq!(token_position(&mut app, restored), slot, "to its slot");
    assert_eq!(net(&app).fired_count(), 0);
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
    assert_eq!(net.fired_count(), 6, "three tokens, two hops each");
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

    assert_eq!(net(&app).fired_count(), 8);
    assert_eq!(net(&app).count(chain.c.id()), 4);
}

/// Two transitions competing for one key: `First` and `Second` each take
/// it from `Key`, write their name to `Log` and put the key back, so only
/// one of them can be launched at a time. `Second` has the priority given,
/// and ties are broken by `tie_break`.
fn contest(second_priority: f64, tie_break: petritype::TieBreak) -> Net {
    let mut b = NetBuilder::new();
    let key = b.place::<u32>("Key");
    let log = b.place::<String>("Log");
    b.seed(key, [1]);
    b.tie_break(tie_break);
    b.transition("First", (TakeEdge(key),), (key, log), |k: u32| {
        (k, "First".to_string())
    });
    b.transition("Second", (TakeEdge(key),), (key, log), |k: u32| {
        (k, "Second".to_string())
    })
    .priority(move |_| second_priority);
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
    run_until(&mut app, 200, None, |app| net(app).fired_count() >= firings);
    set_mode(&mut app, RunMode::Idle);
    run_until(&mut app, 50, None, |app| net(app).in_flight().is_empty());
    app.world_mut()
        .remove_resource::<NetRes>()
        .expect("the net")
        .0
}

/// The same net run by the core's concurrent driver for `firings`.
fn driven(mut net: Net, firings: u64) -> Net {
    use petritype::drivers::{Limits, Mode, OnFailure, run};
    run(
        &mut net,
        Mode::Concurrent,
        Limits {
            stop_after_n_firings: Some(firings),
            ..Limits::default()
        },
        OnFailure::Stop,
    )
    .expect("the driver runs");
    net
}

/// Activate launches what the net chooses, as the core's concurrent
/// driver does: of two transitions competing for one key, `Second`,
/// declared later with the higher priority; with a custom selector that
/// picks the later one, `Second` again; under the round robin, `First` and
/// `Second` by turns across sweeps; and in each case the same firings, in
/// the same order, as the driver makes.
#[test]
fn activate_launches_the_nets_choice_as_the_concurrent_driver_does() {
    use petritype::TieBreak;
    let by_priority = || contest(1.0, TieBreak::FirstDeclared);
    let by_selector = || {
        let mut net = contest(0.0, TieBreak::FirstDeclared);
        net.set_selector(|_net, fireable| fireable.last().copied());
        net
    };
    let by_turns = || contest(0.0, TieBreak::RoundRobin);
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

/// Everything fireable that competes for nothing is launched in one sweep,
/// in the first frame of Activate.
#[test]
fn activate_launches_everything_that_does_not_compete_in_one_sweep() {
    let mut b = NetBuilder::new();
    let (a, c) = (b.place::<u32>("A"), b.place::<u32>("C"));
    let (out_a, out_c) = (b.place::<u32>("Out A"), b.place::<u32>("Out C"));
    b.seed(a, [1]);
    b.seed(c, [2]);
    b.transition("Take A", (TakeEdge(a),), (out_a,), |n: u32| (n,));
    b.transition("Take C", (TakeEdge(c),), (out_c,), |n: u32| (n,));
    let mut app = headless(b.build().expect("the net builds"));
    update(&mut app);
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let net = net(&app);
    assert_eq!(
        net.fired_count() + net.in_flight().len() as u64,
        2,
        "both launched in the first sweep"
    );
}

/// A fireable transition whose priority is `NaN` ranks nowhere, so the net
/// cannot choose and nothing fires: Repeat Step and Activate each go idle
/// at once, as a runner's `step` and running net stop, rather than asking
/// again every frame.
#[test]
fn a_choice_the_net_cannot_make_stops_the_run_modes_and_fires_nothing() {
    for run in [RunMode::RepeatStep, RunMode::Activate] {
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let out = b.place::<u32>("Out");
        b.seed(inbox, [1, 2]);
        b.transition("Sort", (TakeEdge(inbox),), (out,), |n: u32| (n,))
            .priority(|_| f64::NAN);
        let mut app = headless(b.build().expect("the net builds"));
        update(&mut app);
        set_mode(&mut app, run);
        run_until(&mut app, 5, None, |app| mode(app) == RunMode::Idle);
        assert_eq!(net(&app).fired_count(), 0, "{run:?}");
        assert!(net(&app).in_flight().is_empty(), "{run:?}");
        assert_eq!(phase(&app), StepPhase::Ready, "{run:?}");
    }
}

#[test]
fn a_token_consumed_mid_move_turns_from_where_it_is() {
    let chain = chain([1]);
    let mut app = headless(chain.net);
    app.insert_resource(Pace {
        step_tween: FRAME * 10,
        activate_tween: Duration::ZERO,
    });
    update(&mut app);

    // Move fires by hand; its output starts travelling to B.
    {
        let mut net = app.world_mut().resource_mut::<NetRes>();
        let completed = net.0.launch(chain.t1).unwrap().run();
        net.0.distribute(completed).unwrap();
    }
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
        .launch(chain.t2)
        .unwrap();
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

    let completed = firing.run();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .distribute(completed)
        .unwrap();
    update(&mut app);
}

/// `A -> Go -> B`, and `B -> Back -> A`, which the layout sets aside as a
/// back-edge and draws curved; seeded into `B`.
fn looped() -> (Net, PlaceRef<u32>, PlaceRef<u32>, TransitionId) {
    let mut builder = NetBuilder::new();
    let a = builder.place::<u32>("A");
    let b = builder.place::<u32>("B");
    builder.seed(b, [1]);
    builder.transition("Go", (TakeEdge(a),), (b,), |n: u32| (n,));
    let back = builder
        .transition("Back", (TakeEdge(b),), (a,), |n: u32| (n,))
        .id();
    (builder.build().expect("the net builds"), a, b, back)
}

/// How many updates it takes until `done` holds.
fn frames_until(app: &mut App, mut done: impl FnMut(&mut App) -> bool) -> usize {
    run_until(app, 200, None, |app| done(app))
}

#[test]
fn a_move_takes_the_pace_whatever_its_length() {
    let (looped, a, _, back) = looped();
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
        .launch(back)
        .unwrap();
    update(&mut app);
    let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
    let tween_in = *departing.single(app.world()).expect("one departs").1;
    let frames_in = 1 + frames_until(&mut app, |app| count_of::<Departing>(app) == 0);

    // ... and out along the long curve of the back-edge into `A`.
    let completed = firing.run();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .distribute(completed)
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
        let completed = net.0.launch(chain.t1).unwrap().run();
        net.0.distribute(completed).unwrap();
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
    let build = || Ok(chain_with([1, 2, 3], true, false).net);
    let a = chain([]).a.id();
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build));
    update(&mut app);

    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 50, None, |app| mode(app) == RunMode::Idle);
    assert_eq!(net(&app).fired_count(), 6);
    assert_eq!(net(&app).count(a), 0);

    reset(&mut app);
    update(&mut app);

    assert_eq!(net(&app).fired_count(), 0, "a fresh net");
    assert_eq!(net(&app).state_counter(), 0);
    assert_eq!(net(&app).count(a), 3, "the seeds are back");
    assert_eq!(count_of::<TokenView>(&mut app), 3);
    assert_eq!(count_of::<PlaceView>(&mut app), 3, "one view, not two");
    assert_eq!(count_of::<EdgeView>(&mut app), 4);
    assert_eq!(app.world().resource::<Generation>().current(), 1);
}

#[test]
fn reset_mid_animation_leaves_nothing_moving() {
    let build = || Ok(chain_with([1, 2, 3], true, false).net);
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build))
        .insert_resource(Pace {
            step_tween: FRAME * 10,
            activate_tween: Duration::ZERO,
        });
    update(&mut app);
    let before = layout(&app).clone();

    set_mode(&mut app, RunMode::RepeatStep);
    update(&mut app);
    update(&mut app);
    assert!(matches!(phase(&app), StepPhase::Absorbing(_)));
    assert!(count_of::<Departing>(&mut app) > 0, "mid-animation");

    reset(&mut app);
    update(&mut app);

    assert_eq!(mode(&app), RunMode::Idle);
    assert_eq!(phase(&app), StepPhase::Ready, "the held firing is dropped");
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
}

#[test]
fn a_body_finishing_after_a_reset_is_discarded() {
    // Move sleeps, so it is still running on its thread when the reset
    // comes.
    let build = || {
        let mut b = NetBuilder::new();
        b.resettable();
        let a = b.place::<u32>("A");
        let out = b.place::<u32>("B");
        b.seed(a, [1, 2]);
        b.transition("Move", (TakeEdge(a),), (out,), |n: u32| {
            std::thread::sleep(Duration::from_millis(50));
            (n,)
        });
        b.build()
    };
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build))
        .insert_resource(Executor::Threads);
    update(&mut app);

    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    assert_eq!(net(&app).in_flight().len(), 1, "launched and sleeping");

    reset(&mut app);
    update(&mut app);
    assert_eq!(net(&app).fired_count(), 0);
    assert!(
        net(&app).in_flight().is_empty(),
        "the new net has nothing out"
    );

    run_until(&mut app, 500, Some(Duration::from_millis(2)), |app| {
        app.world().resource::<Generation>().discarded() == 1
    });
    assert_eq!(
        net(&app).fired_count(),
        0,
        "never distributed into the new net"
    );
    assert_eq!(net(&app).state_counter(), 0, "not even as a failure");

    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 2000, Some(Duration::from_millis(1)), |app| {
        mode(app) == RunMode::Idle
    });
    assert_eq!(net(&app).fired_count(), 2, "the new net runs normally");
    assert_eq!(app.world().resource::<Generation>().discarded(), 1);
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

    assert_eq!(net(&app).fired_count(), 6, "the same net");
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

    set_mode(&mut app, RunMode::RepeatStep);
    reset(&mut app);
    update(&mut app);

    assert_eq!(tokens_in_net(&app), before, "the old net, untouched");
    assert_eq!(net(&app).fired_count(), 0);
    assert_eq!(mode(&app), RunMode::Idle);
}

#[test]
fn a_factory_without_the_resettable_flag_does_not_reset() {
    // The factory is there, but the net never promised a rebuild is a reset.
    let build = || Ok(chain([1, 2, 3]).net);
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build));
    update(&mut app);
    assert!(!net(&app).is_resettable());
    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 50, None, |app| mode(app) == RunMode::Idle);

    reset(&mut app);
    update(&mut app);

    assert_eq!(net(&app).fired_count(), 6, "the same net, not a fresh one");
    assert_eq!(app.world().resource::<Generation>().current(), 0);
}

#[test]
fn a_resettable_net_with_a_factory_resets() {
    let build = || Ok(chain_with([1], true, false).net);
    let mut app = headless(build().unwrap());
    app.insert_resource(NetFactory::new(build));
    update(&mut app);
    assert!(net(&app).is_resettable());
    set_mode(&mut app, RunMode::Activate);
    run_until(&mut app, 50, None, |app| mode(app) == RunMode::Idle);
    assert_eq!(net(&app).fired_count(), 2);

    reset(&mut app);
    update(&mut app);

    assert_eq!(net(&app).fired_count(), 0, "rebuilt");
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
    let edges: Vec<EdgeView> = app
        .world()
        .resource::<ViewIndex>()
        .edges
        .iter()
        .map(|&e| *app.world().get::<EdgeView>(e).unwrap())
        .collect();
    assert!(edges.iter().all(|edge| !edge.cross_group));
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
        .transition("Go A", (TakeEdge(a_in),), (a_out,), |n: u32| (n,))
        .group(group_a)
        .id();
    let go_b = b
        .transition("Go B", (TakeEdge(a_out),), (b_out,), |n: u32| (n,))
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
    // the edges inside a frame do not.
    let crossing: Vec<(Entity, Entity)> = index
        .edges
        .iter()
        .map(|&e| *app.world().get::<EdgeView>(e).unwrap())
        .filter(|edge| edge.cross_group)
        .map(|edge| (edge.from, edge.to))
        .collect();
    assert_eq!(
        crossing,
        [(index.places[&a_out.id()], index.transitions[&go_b])]
    );
}

// ----- ghosts -------------------------------------------------------------

/// `Hub -> Use -> (Out, Hub)`, with one token in the hub.
fn hub_net() -> (Net, PlaceRef<u32>, PlaceRef<u32>, TransitionId) {
    let mut b = NetBuilder::new();
    let hub = b.place::<u32>("Hub");
    let out = b.place::<u32>("Out");
    b.seed(hub, [1]);
    let t = b
        .transition("Use", (TakeEdge(hub),), (out, hub), |n: u32| (n, n + 1))
        .id();
    (b.build().expect("the net builds"), hub, out, t)
}

fn ghosting_app(tween: Duration) -> (App, PlaceRef<u32>, PlaceRef<u32>, TransitionId) {
    let (net, hub, out, t) = hub_net();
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

fn fire(app: &mut App, t: TransitionId) {
    let mut net = app.world_mut().resource_mut::<NetRes>();
    let completed = net.0.launch(t).unwrap().run();
    net.0.distribute(completed).unwrap();
}

#[test]
fn a_ghosted_place_has_a_ghost_per_transition_and_side_and_its_edges_run_to_them() {
    let (mut app, hub, _, t) = ghosting_app(Duration::ZERO);
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.ghosts.len(), 2);
    let input = index.ghosts[&(hub.id(), t, GhostSide::Input)];
    let output = index.ghosts[&(hub.id(), t, GhostSide::Output)];
    let home = index.places[&hub.id()];
    let transition = index.transitions[&t];
    let edges: Vec<EdgeView> = index
        .edges
        .iter()
        .map(|&e| *app.world().get::<EdgeView>(e).unwrap())
        .collect();
    assert_eq!(edges.len(), 3);
    assert!(edges.iter().all(|e| e.from != home && e.to != home));
    assert!(edges.iter().any(|e| e.from == input && e.to == transition));
    assert!(edges.iter().any(|e| e.from == transition && e.to == output));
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
    let (mut app, hub, _, t) = ghosting_app(FRAME * 10);
    let token = *tokens_in_net(&app).iter().next().unwrap();
    let launched = app
        .world_mut()
        .resource_mut::<NetRes>()
        .0
        .launch(t)
        .unwrap();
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
    let completed = launched.run();
    app.world_mut()
        .resource_mut::<NetRes>()
        .0
        .distribute(completed)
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
        .transition("Go A", (TakeEdge(a_in),), (a_out,), |n: u32| (n,))
        .group(group_a)
        .id();
    let b_go = b
        .transition("Go B", (TakeEdge(a_out),), (b_out,), |n: u32| (n,))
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
    assert_eq!(index.edges.len(), 2);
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
    b.transition("Go A", (TakeEdge(a_in),), (a_out,), |n: u32| (n,))
        .group(a);
    b.transition("Go B", (TakeEdge(a_out),), (b_out,), |n: u32| (n,))
        .group(group_b);
    b.transition("Go C", (TakeEdge(b_out),), (c_out,), |n: u32| (n,))
        .group(c);
    b.transition("Go Lone", (TakeEdge(lone),), (lone_out,), |n: u32| (n,));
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
    assert_eq!(index.edges.len(), 4);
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
    let edge = |place: &str, transition: &str, direction: &str| match direction {
        "in" => {
            json!({"place": place, "transition": transition, "direction": "in", "kind": "take"})
        }
        _ => json!({"place": place, "transition": transition, "direction": "out"}),
    };
    let state = json!({
        "protocol_version": 2, "runtime": "python", "net": "unnamed", "generation": 1,
        "marking_version": 0, "running": false,
        "topology": {
            "groups": [""],
            "places": [
                {"name": "In", "group": ""}, {"name": "Out", "group": ""},
                {"name": "Lone"}, {"name": "Lone Out"},
            ],
            "transitions": [{"name": "Go", "group": ""}, {"name": "Go Lone"}],
            "edges": [
                edge("In", "Go", "in"), edge("Out", "Go", "out"),
                edge("Lone", "Go Lone", "in"), edge("Lone Out", "Go Lone", "out"),
            ],
        },
        "marking": {"places": {}},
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

    // Go B is shown: its input flies to it as usual.
    fire(&mut app, sp.b_go);
    app.update();
    assert_eq!(count_of::<Departing>(&mut app), 1);
    assert!(app.world().resource::<NetRes>().0.count(sp.b_out.id()) > 0);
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
            (TakeEdge(a_in), TakeEdge(hub)),
            (a_out,),
            |n: u32, _: u32| (n,),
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
