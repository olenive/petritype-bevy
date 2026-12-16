//! Differential integration oracles, headless.
//!
//! Two classes of property-based oracles run on headless `MinimalPlugins` apps
//! with zero sleeps and zero subprocesses:
//!
//! 1. **Incremental mirror vs fresh rebuild**: randomized sequences of firings,
//!    steps, switch toggles, resets, group opens/closes, view filters and token
//!    filters on a local net are checked at checkpoints against a freshly built
//!    view of the identical net state and view settings.
//! 2. **Local vs remote**: the exact same randomized operation sequences are
//!    driven on a local [`NetRes`] app and an in-process [`RemoteNet`] app
//!    backed by `petritype_runner::Owner` ([`common::OwnerTransport`]),
//!    asserting exact agreement on [`NetView`], [`ViewIndex`], [`PlaceView`],
//!    [`TransitionView`], [`TokenView`], [`HiddenTokens`], [`FiringStats`],
//!    [`Activities`], [`Histories`] folds and [`SidePanel`] subnet panes.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::time::Duration;

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use petritype::{
    BuildError, Counts, Filter, Guard, InhibitorArc, KeyValue, Launch, Lent, Net, NetBuilder,
    PlaceId, TakeArc, TokenId, TransitionId,
};
use petritype_activity::Standing;
use petritype_bevy::{
    Activities, ClosedGroups, Departing, Entering, Executor, FilteredOut, FiringStats, Flash,
    GroupFlash, GroupView, HeldBackSummary, HiddenTokens, Histories, History, HoldingSummary,
    InPane, MirrorPlugin, NetFactory, NetReader, NetRes, Pace, Phase, PlaceFlash, PlaceKind,
    PlaceState, PlaceView, RecordSettings, RemoteNet, ResetNet, RunMode, Selection, SidePanel,
    Stepper, SubnetFlash, ThumbnailPlugin, TokenFilter, TokenView, TransitionState, TransitionView,
    Tween, ViewFilter, ViewIndex,
};
use petritype_runner::{NetEntry, Params};
use proptest::prelude::*;
use serde_json::json;

use common::OwnerTransport;

/// Fixed frame duration long enough that transient 400 ms flashes clear in a
/// couple of deterministic headless updates without any real-time sleep.
const STEP_FRAME: Duration = Duration::from_millis(200);

/// Maximum headless updates allowed for one operation to settle.
const MAX_SETTLE_FRAMES: usize = 32;

fn prop_config(cases: u32) -> proptest::test_runner::Config {
    proptest::test_runner::Config {
        cases,
        failure_persistence: None,
        ..proptest::test_runner::Config::default()
    }
}

// ----- representative nets ---------------------------------------------------

/// Token payload for the workbench net: fixed static kinds and keys so remote
/// string interning never grows across proptest cases.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    id: u32,
    kind: &'static str,
    urgent: bool,
    weight: i64,
}

/// Error returned by the workbench net's failing transition.
#[derive(Debug)]
struct Boom;

impl fmt::Display for Boom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("boom")
    }
}

impl Error for Boom {}

const INBOX: PlaceId = PlaceId::new(0);
const QUEUE: PlaceId = PlaceId::new(1);

const WORKBENCH_TRANSITIONS: [&str; 8] = [
    "Fast", "Triage", "Promote", "Reject", "Ship", "Recycle", "Lock", "Unlock",
];

const WORKBENCH_GROUPS: [&str; 2] = ["Intake", "Dispatch"];

/// Fixed-topology, resettable, inline workbench net covering:
/// - two groups (`Intake`, `Dispatch`) plus ungrouped nodes;
/// - token keys (`kind`, `urgent`, `weight`) for [`TokenFilter`];
/// - priority outranking (`Fast` at priority `2.0` vs others at `0.0`);
/// - arc filters (`Filter::equal`, `Filter::not_equal`) and a transition guard;
/// - an inhibitor arc (`Hold` inhibiting `Ship`, toggled by `Lock`/`Unlock`);
/// - a place capacity (`Ready` capped at 4) exercising `held_back`;
/// - pass-on token identity alongside newly minted tokens;
/// - an always-failing transition (`Reject`) that restores its token's slot.
fn build_workbench_net_result() -> Result<Net, BuildError> {
    let mut b = NetBuilder::new();
    b.resettable();

    let intake = b.group("Intake");
    let dispatch = b.group("Dispatch");

    let inbox = b.place::<Item>("Inbox");
    let queue = b.place::<Item>("Queue");
    let ready = b.place::<Item>("Ready");
    let done = b.place::<Item>("Done");
    let clear = b.place::<u32>("Clear");
    let hold = b.place::<u32>("Hold");

    b.in_group(intake, inbox);
    b.in_group(intake, queue);
    b.in_group(dispatch, ready);
    b.in_group(dispatch, done);

    b.capacity(ready, 4);

    for place in [inbox, queue, ready, done] {
        b.key(place, "kind", |item: &Item| item.kind);
        b.key(place, "urgent", |item: &Item| item.urgent);
        b.key(place, "weight", |item: &Item| item.weight);
    }

    b.seed(
        inbox,
        [
            Item {
                id: 1,
                kind: "alpha",
                urgent: true,
                weight: 10,
            },
            Item {
                id: 2,
                kind: "beta",
                urgent: false,
                weight: 20,
            },
            Item {
                id: 3,
                kind: "bad",
                urgent: false,
                weight: 5,
            },
        ],
    );
    b.seed(
        queue,
        [
            Item {
                id: 4,
                kind: "alpha",
                urgent: false,
                weight: 15,
            },
            Item {
                id: 5,
                kind: "bad",
                urgent: false,
                weight: 7,
            },
        ],
    );
    b.seed(
        ready,
        [Item {
            id: 6,
            kind: "beta",
            urgent: false,
            weight: 30,
        }],
    );
    b.seed(clear, [1]);

    // 0: Fast (high priority, ungrouped, passes urgent items straight to Ready)
    b.transition(
        "Fast",
        (TakeArc::new(inbox)
            .filter(Filter::equal("urgent", true))
            .named("item"),),
        (ready.named("ready").passing_on("item"),),
        |item: Lent<Item>| (item.pass_on(),),
    )
    .priority(2.0)
    .inline();

    // 1: Triage (Intake, mints a new token in Queue)
    b.transition(
        "Triage",
        (TakeArc::new(inbox).named("item"),),
        (queue.named("queue"),),
        |item: Lent<Item>| {
            (Item {
                id: item.id.saturating_add(100),
                kind: item.kind,
                urgent: false,
                weight: item.weight + 1,
            },)
        },
    )
    .group(intake)
    .inline();

    // 2: Promote (Intake, filtered + guarded, passes on to Ready)
    b.transition(
        "Promote",
        (TakeArc::new(queue)
            .filter(Filter::not_equal("kind", "bad"))
            .named("item"),),
        (ready.named("ready").passing_on("item"),),
        |item: Lent<Item>| (item.pass_on(),),
    )
    .guard(Guard::function(
        "positive_weight",
        ("item",),
        |item: &Item| item.weight > 0,
    ))
    .group(intake)
    .inline();

    // 3: Reject (Intake, always fails on "bad" items in Queue)
    b.transition(
        "Reject",
        (TakeArc::new(queue)
            .filter(Filter::equal("kind", "bad"))
            .named("item"),),
        (done.named("rejected"),),
        |_: Lent<Item>| Err::<(Item,), Boom>(Boom),
    )
    .group(intake)
    .inline();

    // 4: Ship (Dispatch, inhibited by Hold, passes on to Done)
    b.transition(
        "Ship",
        (TakeArc::new(ready).named("item"),),
        (done.named("done").passing_on("item"),),
        |item: Lent<Item>| (item.pass_on(),),
    )
    .inhibitor(InhibitorArc::new(hold).named("hold"))
    .group(dispatch)
    .inline();

    // 5: Recycle (Dispatch, cycles Done back to Inbox flipping urgent)
    b.transition(
        "Recycle",
        (TakeArc::new(done).named("item"),),
        (inbox.named("inbox"),),
        |item: Lent<Item>| {
            (Item {
                id: item.id,
                kind: item.kind,
                urgent: !item.urgent,
                weight: item.weight,
            },)
        },
    )
    .group(dispatch)
    .inline();

    // 6: Lock (ungrouped, puts flag into Hold to inhibit Ship)
    b.transition(
        "Lock",
        (TakeArc::new(clear).named("flag"),),
        (hold.named("hold").passing_on("flag"),),
        |flag: Lent<u32>| (flag.pass_on(),),
    )
    .inline();

    // 7: Unlock (ungrouped, moves flag back to Clear to re-enable Ship)
    b.transition(
        "Unlock",
        (TakeArc::new(hold).named("flag"),),
        (clear.named("clear").passing_on("flag"),),
        |flag: Lent<u32>| (flag.pass_on(),),
    )
    .inline();

    b.build()
}

fn build_workbench_net() -> Net {
    build_workbench_net_result().expect("workbench net builds")
}

/// Compact resettable inline net with a subnet place (`Level`) and an outer
/// group (`Outer`) for testing local vs remote subnet stepping and [`SidePanel`].
fn build_subnet_net_result() -> Result<Net, BuildError> {
    let mut sub = NetBuilder::new();
    let lobby = sub.place::<u32>("Lobby");
    let arena = sub.place::<u32>("Arena");
    let exit = sub.place::<u32>("Exit");
    sub.port(lobby);
    sub.port(exit);
    sub.transition(
        "WalkIn",
        (TakeArc::new(lobby).named("hero"),),
        (arena.named("arena").passing_on("hero"),),
        |hero: Lent<u32>| (hero.pass_on(),),
    )
    .inline();
    sub.transition(
        "Win",
        (TakeArc::new(arena).named("hero"),),
        (exit.named("exit"),),
        |hero: Lent<u32>| (*hero + 10,),
    )
    .inline();
    let level_net = sub.build()?;

    let mut b = NetBuilder::new();
    b.resettable();
    let outer = b.group("Outer");
    let door = b.place::<u32>("Door");
    b.in_group(outer, door);
    b.seed(door, [1, 2, 3]);
    let level = b.subnet_place("Level", level_net);
    let level_lobby = b.port_of::<u32>(level, "Lobby");
    let level_exit = b.port_of::<u32>(level, "Exit");
    let outside = b.place::<u32>("Outside");

    b.transition(
        "Enter",
        (TakeArc::new(door).named("hero"),),
        (level_lobby.named("lobby"),),
        |hero: Lent<u32>| (*hero,),
    )
    .group(outer)
    .inline();

    b.transition(
        "Leave",
        (TakeArc::new(level_exit).named("hero"),),
        (outside.named("outside"),),
        |hero: Lent<u32>| (*hero,),
    )
    .inline();

    b.transition(
        "Return",
        (TakeArc::new(outside).named("hero"),),
        (door.named("door"),),
        |hero: Lent<u32>| (*hero % 10,),
    )
    .inline();

    b.build()
}

fn build_subnet_net() -> Net {
    build_subnet_net_result().expect("subnet net builds")
}

// ----- headless app builders & deterministic pumping -------------------------

fn local_app(
    net: Net,
    factory: impl Fn() -> Result<Net, BuildError> + Send + Sync + 'static,
) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(STEP_FRAME))
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(NetRes(net))
        .insert_resource(NetFactory::new(factory))
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    settle(&mut app);
    app
}

fn remote_app(
    name: &'static str,
    build: fn(&Params) -> Result<Net, petritype_runner::LoadError>,
) -> App {
    let transport = OwnerTransport::carrying(vec![NetEntry::new(name, build)]);
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(STEP_FRAME))
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(RemoteNet::connect(transport, Some(name), json!({})))
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    settle(&mut app);
    app
}

fn has_transient_state(app: &mut App) -> bool {
    if app.world().resource::<Stepper>().is_busy() {
        return true;
    }
    if let Some(remote) = app.world().get_resource::<RemoteNet>()
        && (remote.is_waiting() || !remote.is_live())
    {
        return true;
    }
    let world = app.world_mut();
    world.query::<&Tween>().iter(world).next().is_some()
        || world.query::<&Departing>().iter(world).next().is_some()
        || world.query::<&Entering>().iter(world).next().is_some()
        || world.query::<&Flash>().iter(world).next().is_some()
        || world.query::<&PlaceFlash>().iter(world).next().is_some()
        || world.query::<&GroupFlash>().iter(world).next().is_some()
        || world.query::<&SubnetFlash>().iter(world).next().is_some()
}

/// Pumps headless `app.update()` calls deterministically until all in-process
/// transport responses, stepper phases, tweens and flashes have settled, plus
/// two convergence frames so multi-stage `Commands` flushes (such as pane
/// spawns/despawns and post-flash transition state derivation) finish.
fn settle(app: &mut App) {
    app.update();
    for _ in 0..MAX_SETTLE_FRAMES {
        if !has_transient_state(app) {
            app.update();
            app.update();
            if !has_transient_state(app) {
                return;
            }
        }
        app.update();
    }
    let phase = app
        .world()
        .get_resource::<RemoteNet>()
        .map(|r| r.phase().clone());
    let stepper = app.world().resource::<Stepper>().phase();
    panic!(
        "headless app did not settle within {MAX_SETTLE_FRAMES} updates \
         (remote={phase:?}, stepper={stepper:?})"
    );
}

// ----- snapshots for exact structural comparison -----------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlaceSnapshot {
    id: PlaceId,
    name: String,
    kind: PlaceKind,
    count: usize,
    tokens: Vec<(TokenId, String)>,
    drawn_tokens: Vec<TokenId>,
    subnet_count: Option<usize>,
    group: Option<String>,
    capacity: Option<u32>,
    minimum: u32,
    holding: Option<HoldingSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TransitionSnapshot {
    id: TransitionId,
    name: String,
    switched_on: bool,
    in_flight: bool,
    reserved: bool,
    enabling_degree: u32,
    waiting_for_free_token: bool,
    waiting_for_thread: bool,
    held_back: Option<HeldBackSummary>,
    counts: Counts,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NetStateSnapshot {
    places: Vec<PlaceSnapshot>,
    transitions: Vec<TransitionSnapshot>,
    enabled: Vec<TransitionId>,
    firable: Vec<TransitionId>,
    counts: Counts,
    in_flight_count: usize,
    reserved_count: usize,
    group_counts: Vec<(String, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EcsViewSnapshot {
    indexed_places: BTreeSet<PlaceId>,
    indexed_transitions: BTreeSet<TransitionId>,
    indexed_tokens: BTreeSet<TokenId>,
    arc_count: usize,
    place_views: BTreeMap<PlaceId, PlaceState>,
    transition_views: BTreeMap<TransitionId, TransitionState>,
    token_views: BTreeMap<TokenId, (PlaceId, String, bool)>,
    hidden_active: bool,
    hidden_total: usize,
    hidden_per_place: BTreeMap<PlaceId, (usize, usize)>,
    groups: Vec<(String, bool)>,
    closed_groups: BTreeSet<String>,
    view_filter: ViewFilter,
}

type PlaceRoster = (PlaceId, Vec<(TokenId, Option<String>)>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActivityHistorySnapshot {
    activity_place_counts: Vec<(PlaceId, usize)>,
    activity_in_flight: Vec<(TransitionId, bool)>,
    standing: Standing,
    log_len: usize,
    folded_counts: Option<Vec<(PlaceId, usize)>>,
    folded_roster: Option<Vec<PlaceRoster>>,
    firing_stats: Vec<(TransitionId, u64, Option<String>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PaneSnapshot {
    open: bool,
    following_subnet: Option<PlaceId>,
    places: BTreeMap<PlaceId, PlaceState>,
    transitions: BTreeMap<TransitionId, TransitionState>,
    tokens: BTreeMap<TokenId, (PlaceId, String)>,
}

fn snapshot_net_state(app: &mut App) -> NetStateSnapshot {
    app.world_mut()
        .run_system_once(|net: NetReader| {
            let view = net.view();
            let places = view
                .places()
                .into_iter()
                .map(|summary| {
                    let tokens = view
                        .tokens(summary.id)
                        .into_iter()
                        .map(|tok| (tok, view.label(summary.id, tok).unwrap_or_default()))
                        .collect();
                    PlaceSnapshot {
                        id: summary.id,
                        name: summary.name,
                        kind: summary.kind,
                        count: view.count(summary.id),
                        tokens,
                        drawn_tokens: view.drawn_tokens(summary.id),
                        subnet_count: view.subnet(summary.id).map(|sub| sub.count),
                        group: summary.group,
                        capacity: summary.capacity,
                        minimum: summary.minimum,
                        holding: summary.holding,
                    }
                })
                .collect();
            let transitions = view
                .transitions()
                .into_iter()
                .map(|summary| TransitionSnapshot {
                    id: summary.id,
                    name: summary.name,
                    switched_on: view.is_switched_on(summary.id),
                    in_flight: view.is_in_flight(summary.id),
                    reserved: view.is_reserved(summary.id),
                    enabling_degree: summary.enabling_degree,
                    waiting_for_free_token: view.is_waiting_for_free_token(summary.id),
                    waiting_for_thread: view.is_waiting_for_thread(summary.id),
                    held_back: summary.held_back,
                    counts: view.transition_counts(summary.id),
                })
                .collect();
            let group_counts = view
                .groups()
                .into_iter()
                .map(|g| {
                    let count = view.group_count(&g);
                    (g, count)
                })
                .collect();
            NetStateSnapshot {
                places,
                transitions,
                enabled: view.enabled(),
                firable: view.firable(),
                counts: view.counts(),
                in_flight_count: view.in_flight_count(),
                reserved_count: view.reserved_count(),
                group_counts,
            }
        })
        .expect("NetReader snapshot runs")
}

fn snapshot_ecs_view(app: &mut App) -> EcsViewSnapshot {
    let (indexed_places, indexed_transitions, indexed_tokens, arc_count, groups) = {
        let index = app.world().resource::<ViewIndex>();
        let groups = index
            .groups
            .iter()
            .map(|&entity| {
                let gv = app
                    .world()
                    .get::<GroupView>(entity)
                    .expect("group entity carries GroupView");
                (gv.name.clone(), gv.closed)
            })
            .collect();
        (
            index.places.keys().copied().collect::<BTreeSet<_>>(),
            index.transitions.keys().copied().collect::<BTreeSet<_>>(),
            index.tokens.keys().copied().collect::<BTreeSet<_>>(),
            index.arcs.len(),
            groups,
        )
    };

    let place_views: BTreeMap<PlaceId, PlaceState> = {
        let world = app.world_mut();
        let mut q = world.query_filtered::<&PlaceView, Without<InPane>>();
        q.iter(world).map(|pv| (pv.id, pv.state)).collect()
    };

    let transition_views: BTreeMap<TransitionId, TransitionState> = {
        let world = app.world_mut();
        let mut q = world.query_filtered::<&TransitionView, Without<InPane>>();
        q.iter(world).map(|tv| (tv.id, tv.state)).collect()
    };

    let token_views: BTreeMap<TokenId, (PlaceId, String, bool)> = {
        let world = app.world_mut();
        let mut q = world.query_filtered::<(&TokenView, Has<FilteredOut>), Without<InPane>>();
        q.iter(world)
            .map(|(tv, filtered)| (tv.id, (tv.place, tv.label.clone(), filtered)))
            .collect()
    };

    let (hidden_active, hidden_total, hidden_per_place) = app
        .world_mut()
        .run_system_once(|net: NetReader, hidden: Res<HiddenTokens>| {
            let view = net.view();
            let per_place: BTreeMap<PlaceId, (usize, usize)> = view
                .places()
                .into_iter()
                .map(|p| (p.id, (hidden.in_place(p.id), hidden.matching(&view, p.id))))
                .collect();
            (hidden.is_active(), hidden.total(), per_place)
        })
        .expect("HiddenTokens snapshot runs");

    let closed_groups = app.world().resource::<ClosedGroups>().closed().clone();
    let view_filter = app.world().resource::<ViewFilter>().clone();

    EcsViewSnapshot {
        indexed_places,
        indexed_transitions,
        indexed_tokens,
        arc_count,
        place_views,
        transition_views,
        token_views,
        hidden_active,
        hidden_total,
        hidden_per_place,
        groups,
        closed_groups,
        view_filter,
    }
}

fn snapshot_activity_and_history(app: &mut App) -> ActivityHistorySnapshot {
    let (place_ids, transition_ids) = app
        .world_mut()
        .run_system_once(|net: NetReader| {
            let view = net.view();
            let places: Vec<PlaceId> = view.places().into_iter().map(|p| p.id).collect();
            let transitions: Vec<TransitionId> =
                view.transitions().into_iter().map(|t| t.id).collect();
            (places, transitions)
        })
        .expect("NetReader ids run");

    let (activity_place_counts, activity_in_flight) = {
        let activities = app.world().resource::<Activities>();
        let canvas = activities.canvas().expect("canvas activity present");
        let activity = canvas.activity();
        let places = place_ids
            .iter()
            .map(|&id| (id, activity.place(id).map_or(0, |p| p.count)))
            .collect();
        let transitions = transition_ids
            .iter()
            .map(|&id| (id, activity.transition(id).is_some_and(|t| t.in_flight)))
            .collect();
        (places, transitions)
    };

    let (standing, log_len) = {
        let histories = app.world().resource::<Histories>();
        let outer = histories.get(None).expect("outer net history present");
        (outer.standing().clone(), outer.log().len())
    };

    let (folded_counts, folded_roster) =
        app.world_mut()
            .resource_scope(|world, mut history: Mut<History>| {
                let activities = world.resource::<Activities>();
                let histories = world.resource::<Histories>();
                let settings = world.resource::<RecordSettings>();
                history.turn_on_at_newest(activities, histories, settings);
                let counts = history.fold().map(|activity| {
                    place_ids
                        .iter()
                        .map(|&id| (id, activity.place(id).map_or(0, |p| p.count)))
                        .collect::<Vec<_>>()
                });
                let roster = history.tokens().map(|roster| {
                    place_ids
                        .iter()
                        .map(|&id| {
                            let tokens = roster
                                .tokens(id)
                                .into_iter()
                                .map(|tok| (tok, roster.look(tok).map(|look| look.label.clone())))
                                .collect::<Vec<_>>();
                            (id, tokens)
                        })
                        .collect::<Vec<_>>()
                });
                history.jump_newest();
                (counts, roster)
            });

    let firing_stats = {
        let stats = app.world().resource::<FiringStats>();
        transition_ids
            .iter()
            .map(|&id| {
                (
                    id,
                    stats.fired(id),
                    stats.last_failure(id).map(str::to_owned),
                )
            })
            .collect()
    };

    ActivityHistorySnapshot {
        activity_place_counts,
        activity_in_flight,
        standing,
        log_len,
        folded_counts,
        folded_roster,
        firing_stats,
    }
}

fn snapshot_side_panel(app: &mut App) -> PaneSnapshot {
    let (open, following_subnet, pane) = {
        let panel = app.world().resource::<SidePanel>();
        (panel.open, panel.following_subnet(), panel.pane())
    };
    let (places, transitions, tokens) = match pane {
        Some(pane_entity) => {
            let world = app.world_mut();
            let places = {
                let mut q = world.query::<(&PlaceView, &InPane)>();
                q.iter(world)
                    .filter(|(_, in_pane)| in_pane.0 == pane_entity)
                    .map(|(pv, _)| (pv.id, pv.state))
                    .collect()
            };
            let transitions = {
                let mut q = world.query::<(&TransitionView, &InPane)>();
                q.iter(world)
                    .filter(|(_, in_pane)| in_pane.0 == pane_entity)
                    .map(|(tv, _)| (tv.id, tv.state))
                    .collect()
            };
            let tokens = {
                let mut q = world.query::<(&TokenView, &InPane)>();
                q.iter(world)
                    .filter(|(_, in_pane)| in_pane.0 == pane_entity)
                    .map(|(tv, _)| (tv.id, (tv.place, tv.label.clone())))
                    .collect()
            };
            (places, transitions, tokens)
        }
        None => (BTreeMap::new(), BTreeMap::new(), BTreeMap::new()),
    };
    PaneSnapshot {
        open,
        following_subnet,
        places,
        transitions,
        tokens,
    }
}

// ----- operation strategies --------------------------------------------------

#[derive(Debug, Clone)]
enum ViewFilterChoice {
    All,
    Intake,
    Dispatch,
    Both,
    Missing,
}

impl ViewFilterChoice {
    fn into_filter(self) -> ViewFilter {
        match self {
            ViewFilterChoice::All => ViewFilter::All,
            ViewFilterChoice::Intake => ViewFilter::group("Intake"),
            ViewFilterChoice::Dispatch => ViewFilter::group("Dispatch"),
            ViewFilterChoice::Both => ViewFilter::groups(["Intake", "Dispatch"]),
            ViewFilterChoice::Missing => ViewFilter::group("NoSuchGroup"),
        }
    }
}

#[derive(Debug, Clone)]
enum GroupAction {
    Open(usize),
    Close(usize),
    Toggle(usize),
    OpenAll,
    CloseAll,
}

impl GroupAction {
    fn apply(&self, closed: &mut ClosedGroups) {
        match *self {
            GroupAction::Open(idx) => closed.open(WORKBENCH_GROUPS[idx % WORKBENCH_GROUPS.len()]),
            GroupAction::Close(idx) => closed.close(WORKBENCH_GROUPS[idx % WORKBENCH_GROUPS.len()]),
            GroupAction::Toggle(idx) => {
                closed.toggle(WORKBENCH_GROUPS[idx % WORKBENCH_GROUPS.len()]);
            }
            GroupAction::OpenAll => closed.open_all(),
            GroupAction::CloseAll => closed.close_all(),
        }
    }
}

#[derive(Debug, Clone)]
enum TokenFilterAction {
    ToggleKind(usize),
    ToggleUrgent(bool),
    SetTabs(Option<usize>),
    SelectTab(Option<usize>),
    RestrictPlaces(bool),
    SetPrefix(Option<&'static str>),
    Clear,
}

const KIND_VALUES: [&str; 3] = ["alpha", "beta", "bad"];
const TAB_KEYS: [&str; 2] = ["kind", "urgent"];

impl TokenFilterAction {
    fn apply(&self, filter: &mut TokenFilter) {
        match *self {
            TokenFilterAction::ToggleKind(idx) => {
                filter.toggle("kind", KeyValue::from(KIND_VALUES[idx % KIND_VALUES.len()]));
            }
            TokenFilterAction::ToggleUrgent(val) => {
                filter.toggle("urgent", KeyValue::from(val));
            }
            TokenFilterAction::SetTabs(None) => filter.set_tabs(None),
            TokenFilterAction::SetTabs(Some(idx)) => {
                filter.set_tabs(Some(TAB_KEYS[idx % TAB_KEYS.len()].to_string()));
            }
            TokenFilterAction::SelectTab(None) => filter.select_tab(None),
            TokenFilterAction::SelectTab(Some(idx)) => match filter.tabs.as_deref() {
                Some("kind") => {
                    filter.select_tab(Some(KeyValue::from(KIND_VALUES[idx % KIND_VALUES.len()])));
                }
                Some("urgent") => {
                    filter.select_tab(Some(KeyValue::from(idx.is_multiple_of(2))));
                }
                _ => filter.select_tab(None),
            },
            TokenFilterAction::RestrictPlaces(on) => {
                filter.query.places = on.then(|| vec![INBOX, QUEUE]);
            }
            TokenFilterAction::SetPrefix(prefix) => {
                filter.query.prefix = prefix.map(str::to_string);
            }
            TokenFilterAction::Clear => filter.clear(),
        }
    }
}

#[derive(Debug, Clone)]
enum WorkbenchOp {
    FireFirable(usize),
    FireTransition(usize),
    RequestFire,
    RequestStep,
    ActivateOnce,
    SwitchOn(usize),
    SwitchOff(usize),
    Reset,
    SetViewFilter(ViewFilterChoice),
    Group(GroupAction),
    TokenFilter(TokenFilterAction),
}

fn view_filter_strategy() -> BoxedStrategy<ViewFilterChoice> {
    prop_oneof![
        Just(ViewFilterChoice::All),
        Just(ViewFilterChoice::Intake),
        Just(ViewFilterChoice::Dispatch),
        Just(ViewFilterChoice::Both),
        Just(ViewFilterChoice::Missing),
    ]
    .boxed()
}

fn group_action_strategy() -> BoxedStrategy<GroupAction> {
    prop_oneof![
        (0usize..2).prop_map(GroupAction::Open),
        (0usize..2).prop_map(GroupAction::Close),
        (0usize..2).prop_map(GroupAction::Toggle),
        Just(GroupAction::OpenAll),
        Just(GroupAction::CloseAll),
    ]
    .boxed()
}

fn token_filter_action_strategy() -> BoxedStrategy<TokenFilterAction> {
    prop_oneof![
        (0usize..3).prop_map(TokenFilterAction::ToggleKind),
        any::<bool>().prop_map(TokenFilterAction::ToggleUrgent),
        prop::option::of(0usize..2).prop_map(TokenFilterAction::SetTabs),
        prop::option::of(0usize..3).prop_map(TokenFilterAction::SelectTab),
        any::<bool>().prop_map(TokenFilterAction::RestrictPlaces),
        prop_oneof![
            Just(None),
            Just(Some("In")),
            Just(Some("R")),
            Just(Some("Z")),
        ]
        .prop_map(TokenFilterAction::SetPrefix),
        Just(TokenFilterAction::Clear),
    ]
    .boxed()
}

fn workbench_op_strategy(include_activate: bool) -> BoxedStrategy<WorkbenchOp> {
    if include_activate {
        prop_oneof![
            3 => (0usize..8).prop_map(WorkbenchOp::FireFirable),
            3 => (0usize..8).prop_map(WorkbenchOp::FireTransition),
            3 => Just(WorkbenchOp::RequestFire),
            3 => Just(WorkbenchOp::RequestStep),
            2 => Just(WorkbenchOp::ActivateOnce),
            2 => (0usize..8).prop_map(WorkbenchOp::SwitchOn),
            2 => (0usize..8).prop_map(WorkbenchOp::SwitchOff),
            1 => Just(WorkbenchOp::Reset),
            2 => view_filter_strategy().prop_map(WorkbenchOp::SetViewFilter),
            2 => group_action_strategy().prop_map(WorkbenchOp::Group),
            2 => token_filter_action_strategy().prop_map(WorkbenchOp::TokenFilter),
        ]
        .boxed()
    } else {
        prop_oneof![
            3 => (0usize..8).prop_map(WorkbenchOp::FireFirable),
            3 => (0usize..8).prop_map(WorkbenchOp::FireTransition),
            3 => Just(WorkbenchOp::RequestFire),
            3 => Just(WorkbenchOp::RequestStep),
            2 => (0usize..8).prop_map(WorkbenchOp::SwitchOn),
            2 => (0usize..8).prop_map(WorkbenchOp::SwitchOff),
            1 => Just(WorkbenchOp::Reset),
            2 => view_filter_strategy().prop_map(WorkbenchOp::SetViewFilter),
            2 => group_action_strategy().prop_map(WorkbenchOp::Group),
            2 => token_filter_action_strategy().prop_map(WorkbenchOp::TokenFilter),
        ]
        .boxed()
    }
}

#[derive(Debug, Clone)]
enum SubnetOp {
    RequestFire,
    RequestStep,
    TogglePanel,
    ToggleOuterGroup,
    Reset,
}

fn subnet_op_strategy() -> BoxedStrategy<SubnetOp> {
    prop_oneof![
        4 => Just(SubnetOp::RequestFire),
        2 => Just(SubnetOp::RequestStep),
        2 => Just(SubnetOp::TogglePanel),
        2 => Just(SubnetOp::ToggleOuterGroup),
        1 => Just(SubnetOp::Reset),
    ]
    .boxed()
}

// ----- Oracle 1: Incremental Mirror vs Fresh Rebuild -------------------------

/// Builds a fresh headless app from `shadow` with the exact `ViewFilter`,
/// `ClosedGroups`, and `TokenFilter` currently active in `inc_app`, snapshots
/// it, and returns `shadow` so the caller can keep mutating it.
fn snapshot_fresh_rebuild(
    shadow: Net,
    view_filter: ViewFilter,
    closed: BTreeSet<String>,
    token_filter: TokenFilter,
) -> (Net, NetStateSnapshot, EcsViewSnapshot) {
    let mut fresh = App::new();
    fresh
        .add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(STEP_FRAME))
        .add_plugins((MirrorPlugin, ThumbnailPlugin))
        .insert_resource(NetRes(shadow))
        .insert_resource(Executor::Blocking)
        .insert_resource(Pace {
            step_tween: Duration::ZERO,
            activate_tween: Duration::ZERO,
        });
    // First update populates ClosedGroups with the net's declared groups.
    fresh.update();
    *fresh.world_mut().resource_mut::<ViewFilter>() = view_filter;
    {
        let mut cg = fresh.world_mut().resource_mut::<ClosedGroups>();
        cg.open_all();
        for name in &closed {
            cg.close(name);
        }
    }
    *fresh.world_mut().resource_mut::<TokenFilter>() = token_filter;
    settle(&mut fresh);

    let net_snap = snapshot_net_state(&mut fresh);
    let ecs_snap = snapshot_ecs_view(&mut fresh);
    let shadow = fresh
        .world_mut()
        .remove_resource::<NetRes>()
        .expect("fresh app holds NetRes")
        .0;
    (shadow, net_snap, ecs_snap)
}

proptest! {
    #![proptest_config(prop_config(20))]

    #[test]
    fn incremental_mirror_matches_fresh_rebuild(
        ops in prop::collection::vec(workbench_op_strategy(true), 10..=18),
    ) {
        let mut inc = local_app(build_workbench_net(), build_workbench_net_result);
        let mut shadow = build_workbench_net();

        for (step_idx, op) in ops.iter().enumerate() {
            match op {
                WorkbenchOp::FireFirable(choice) => {
                    let firable = inc
                        .world_mut()
                        .run_system_once(|net: NetReader| net.view().firable())
                        .expect("firable reads");
                    if !firable.is_empty() {
                        let tid = TransitionId::new(firable[*choice % firable.len()].index());
                        let _ = inc
                            .world_mut()
                            .resource_mut::<NetRes>()
                            .0
                            .fire_with(tid, Launch::WAIT);
                        let _ = shadow.fire_with(tid, Launch::WAIT);
                    }
                    settle(&mut inc);
                }
                WorkbenchOp::FireTransition(idx) => {
                    let tid = TransitionId::new((*idx % WORKBENCH_TRANSITIONS.len()) as u32);
                    let _ = inc
                        .world_mut()
                        .resource_mut::<NetRes>()
                        .0
                        .fire_with(tid, Launch::WAIT);
                    let _ = shadow.fire_with(tid, Launch::WAIT);
                    settle(&mut inc);
                }
                WorkbenchOp::RequestFire => {
                    inc.world_mut().resource_mut::<Stepper>().request_fire();
                    let _ = shadow.fire_with(None, Launch::WAIT);
                    settle(&mut inc);
                }
                WorkbenchOp::RequestStep => {
                    inc.world_mut().resource_mut::<Stepper>().request_step();
                    let _ = shadow.step_with(Launch::WAIT);
                    settle(&mut inc);
                }
                WorkbenchOp::ActivateOnce => {
                    *inc.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
                    inc.update();
                    *inc.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
                    if let Ok(Some(_)) = shadow.fire_with(None, Launch::WAIT) {
                        let _ = shadow.step_with(Launch::WAIT);
                    }
                    settle(&mut inc);
                }
                WorkbenchOp::SwitchOn(idx) => {
                    let tid = TransitionId::new((*idx % WORKBENCH_TRANSITIONS.len()) as u32);
                    let _ = inc.world_mut().resource_mut::<NetRes>().0.switch_on(tid);
                    let _ = shadow.switch_on(tid);
                    settle(&mut inc);
                }
                WorkbenchOp::SwitchOff(idx) => {
                    let tid = TransitionId::new((*idx % WORKBENCH_TRANSITIONS.len()) as u32);
                    let _ = inc.world_mut().resource_mut::<NetRes>().0.switch_off(tid);
                    let _ = shadow.switch_off(tid);
                    settle(&mut inc);
                }
                WorkbenchOp::Reset => {
                    inc.world_mut().write_message(ResetNet);
                    shadow = build_workbench_net();
                    settle(&mut inc);
                }
                WorkbenchOp::SetViewFilter(choice) => {
                    *inc.world_mut().resource_mut::<ViewFilter>() = choice.clone().into_filter();
                    settle(&mut inc);
                }
                WorkbenchOp::Group(action) => {
                    action.apply(&mut inc.world_mut().resource_mut::<ClosedGroups>());
                    settle(&mut inc);
                }
                WorkbenchOp::TokenFilter(action) => {
                    action.apply(&mut inc.world_mut().resource_mut::<TokenFilter>());
                    settle(&mut inc);
                }
            }

            let is_checkpoint = step_idx % 3 == 2 || step_idx + 1 == ops.len();
            if is_checkpoint {
                let view_filter = inc.world().resource::<ViewFilter>().clone();
                let closed = inc.world().resource::<ClosedGroups>().closed().clone();
                let token_filter = inc.world().resource::<TokenFilter>().clone();

                let inc_net = snapshot_net_state(&mut inc);
                let inc_ecs = snapshot_ecs_view(&mut inc);
                let (returned_shadow, fresh_net, fresh_ecs) =
                    snapshot_fresh_rebuild(shadow, view_filter, closed, token_filter);
                shadow = returned_shadow;

                prop_assert_eq!(&inc_net, &fresh_net, "NetView diverged at op {}", step_idx);
                prop_assert_eq!(&inc_ecs, &fresh_ecs, "ECS view diverged at op {}", step_idx);

                // Activity & history standing counts in the incremental app must
                // also match the live marking.
                let act_hist = snapshot_activity_and_history(&mut inc);
                let live_counts: Vec<(PlaceId, usize)> = inc_net
                    .places
                    .iter()
                    .map(|p| (p.id, p.count))
                    .collect();
                prop_assert_eq!(&act_hist.activity_place_counts, &live_counts);
                let live_nonzero: Vec<(PlaceId, usize)> = live_counts
                    .into_iter()
                    .filter(|&(_, c)| c > 0)
                    .collect();
                prop_assert_eq!(act_hist.standing.counts(), live_nonzero.as_slice());
            }
        }
    }
}

// ----- Oracle 2: Local NetRes vs RemoteNet (in-process OwnerTransport) -------

fn workbench_entry(_: &Params) -> Result<Net, petritype_runner::LoadError> {
    Ok(build_workbench_net_result()?)
}

fn subnet_entry(_: &Params) -> Result<Net, petritype_runner::LoadError> {
    Ok(build_subnet_net_result()?)
}

proptest! {
    #![proptest_config(prop_config(16))]

    #[test]
    fn local_and_remote_agree_on_workbench_net(
        ops in prop::collection::vec(workbench_op_strategy(false), 10..=18),
    ) {
        let mut local = local_app(build_workbench_net(), build_workbench_net_result);
        let mut remote = remote_app("workbench", workbench_entry);

        // Initial settled state must already match identically.
        prop_assert_eq!(snapshot_net_state(&mut local), snapshot_net_state(&mut remote));
        prop_assert_eq!(snapshot_ecs_view(&mut local), snapshot_ecs_view(&mut remote));
        prop_assert_eq!(
            snapshot_activity_and_history(&mut local),
            snapshot_activity_and_history(&mut remote),
        );

        for (step_idx, op) in ops.iter().enumerate() {
            match op {
                WorkbenchOp::FireFirable(choice) => {
                    let firable = local
                        .world_mut()
                        .run_system_once(|net: NetReader| net.view().firable())
                        .expect("firable reads");
                    if !firable.is_empty() {
                        let tid = TransitionId::new(firable[*choice % firable.len()].index());
                        let name = WORKBENCH_TRANSITIONS[tid.index() as usize];
                        let _ = local
                            .world_mut()
                            .resource_mut::<NetRes>()
                            .0
                            .fire_with(tid, Launch::WAIT);
                        remote
                            .world_mut()
                            .resource_mut::<RemoteNet>()
                            .request("fire", json!({ "transition": name }))
                            .expect("remote fire request sends");
                    }
                    settle(&mut local);
                    settle(&mut remote);
                }
                WorkbenchOp::FireTransition(idx) => {
                    let slot = *idx % WORKBENCH_TRANSITIONS.len();
                    let tid = TransitionId::new(slot as u32);
                    let name = WORKBENCH_TRANSITIONS[slot];
                    let _ = local
                        .world_mut()
                        .resource_mut::<NetRes>()
                        .0
                        .fire_with(tid, Launch::WAIT);
                    remote
                        .world_mut()
                        .resource_mut::<RemoteNet>()
                        .request("fire", json!({ "transition": name }))
                        .expect("remote fire request sends");
                    settle(&mut local);
                    settle(&mut remote);
                }
                WorkbenchOp::RequestFire => {
                    local.world_mut().resource_mut::<Stepper>().request_fire();
                    remote.world_mut().resource_mut::<Stepper>().request_fire();
                    settle(&mut local);
                    settle(&mut remote);
                }
                WorkbenchOp::RequestStep => {
                    local.world_mut().resource_mut::<Stepper>().request_step();
                    remote.world_mut().resource_mut::<Stepper>().request_step();
                    settle(&mut local);
                    settle(&mut remote);
                }
                WorkbenchOp::ActivateOnce => {
                    // Excluded from the local-vs-remote strategy.
                }
                WorkbenchOp::SwitchOn(idx) => {
                    let slot = *idx % WORKBENCH_TRANSITIONS.len();
                    let tid = TransitionId::new(slot as u32);
                    let name = WORKBENCH_TRANSITIONS[slot];
                    let _ = local.world_mut().resource_mut::<NetRes>().0.switch_on(tid);
                    remote
                        .world_mut()
                        .resource_mut::<RemoteNet>()
                        .request("switch_on", json!({ "transition": name }))
                        .expect("remote switch_on sends");
                    settle(&mut local);
                    settle(&mut remote);
                }
                WorkbenchOp::SwitchOff(idx) => {
                    let slot = *idx % WORKBENCH_TRANSITIONS.len();
                    let tid = TransitionId::new(slot as u32);
                    let name = WORKBENCH_TRANSITIONS[slot];
                    let _ = local.world_mut().resource_mut::<NetRes>().0.switch_off(tid);
                    remote
                        .world_mut()
                        .resource_mut::<RemoteNet>()
                        .request("switch_off", json!({ "transition": name }))
                        .expect("remote switch_off sends");
                    settle(&mut local);
                    settle(&mut remote);
                }
                WorkbenchOp::Reset => {
                    local.world_mut().write_message(ResetNet);
                    remote.world_mut().write_message(ResetNet);
                    settle(&mut local);
                    settle(&mut remote);
                }
                WorkbenchOp::SetViewFilter(choice) => {
                    let filter = choice.clone().into_filter();
                    *local.world_mut().resource_mut::<ViewFilter>() = filter.clone();
                    *remote.world_mut().resource_mut::<ViewFilter>() = filter;
                    settle(&mut local);
                    settle(&mut remote);
                }
                WorkbenchOp::Group(action) => {
                    action.apply(&mut local.world_mut().resource_mut::<ClosedGroups>());
                    action.apply(&mut remote.world_mut().resource_mut::<ClosedGroups>());
                    settle(&mut local);
                    settle(&mut remote);
                }
                WorkbenchOp::TokenFilter(action) => {
                    action.apply(&mut local.world_mut().resource_mut::<TokenFilter>());
                    action.apply(&mut remote.world_mut().resource_mut::<TokenFilter>());
                    settle(&mut local);
                    settle(&mut remote);
                }
            }

            let remote_live = *remote.world().resource::<RemoteNet>().phase() == Phase::Live;
            prop_assert!(remote_live, "remote connection left Live at op {}", step_idx);

            prop_assert_eq!(
                snapshot_net_state(&mut local),
                snapshot_net_state(&mut remote),
                "NetView diverged at op {}",
                step_idx
            );
            prop_assert_eq!(
                snapshot_ecs_view(&mut local),
                snapshot_ecs_view(&mut remote),
                "ECS view diverged at op {}",
                step_idx
            );
            prop_assert_eq!(
                snapshot_activity_and_history(&mut local),
                snapshot_activity_and_history(&mut remote),
                "Activities/Histories/FiringStats diverged at op {}",
                step_idx
            );
        }
    }
}

// ----- Oracle 3: Local vs Remote on Subnet Place + SidePanel -----------------

proptest! {
    #![proptest_config(prop_config(12))]

    #[test]
    fn local_and_remote_agree_on_subnet_and_side_panel(
        ops in prop::collection::vec(subnet_op_strategy(), 8..=14),
    ) {
        let mut local = local_app(build_subnet_net(), build_subnet_net_result);
        let mut remote = remote_app("subnet", subnet_entry);

        let level_place = local
            .world_mut()
            .run_system_once(|net: NetReader| {
                net.view()
                    .places()
                    .into_iter()
                    .find(|p| p.kind == PlaceKind::Subnet)
                    .expect("subnet place exists")
                    .id
            })
            .expect("find subnet place");

        for (step_idx, op) in ops.iter().enumerate() {
            match op {
                SubnetOp::RequestFire => {
                    local.world_mut().resource_mut::<Stepper>().request_fire();
                    remote.world_mut().resource_mut::<Stepper>().request_fire();
                }
                SubnetOp::RequestStep => {
                    local.world_mut().resource_mut::<Stepper>().request_step();
                    remote.world_mut().resource_mut::<Stepper>().request_step();
                }
                SubnetOp::TogglePanel => {
                    let open_now = !local.world().resource::<SidePanel>().open;
                    *local.world_mut().resource_mut::<Selection>() = if open_now {
                        Selection::Place(level_place)
                    } else {
                        Selection::None
                    };
                    *remote.world_mut().resource_mut::<Selection>() = if open_now {
                        Selection::Place(level_place)
                    } else {
                        Selection::None
                    };
                    local.world_mut().resource_mut::<SidePanel>().open = open_now;
                    remote.world_mut().resource_mut::<SidePanel>().open = open_now;
                }
                SubnetOp::ToggleOuterGroup => {
                    local.world_mut().resource_mut::<ClosedGroups>().toggle("Outer");
                    remote.world_mut().resource_mut::<ClosedGroups>().toggle("Outer");
                }
                SubnetOp::Reset => {
                    local.world_mut().write_message(ResetNet);
                    remote.world_mut().write_message(ResetNet);
                }
            }

            settle(&mut local);
            settle(&mut remote);

            let remote_live = *remote.world().resource::<RemoteNet>().phase() == Phase::Live;
            prop_assert!(remote_live, "remote connection left Live at subnet op {}", step_idx);

            prop_assert_eq!(
                snapshot_net_state(&mut local),
                snapshot_net_state(&mut remote),
                "subnet outer NetView diverged at op {}",
                step_idx
            );
            prop_assert_eq!(
                snapshot_ecs_view(&mut local),
                snapshot_ecs_view(&mut remote),
                "subnet outer ECS view diverged at op {}",
                step_idx
            );
            prop_assert_eq!(
                snapshot_side_panel(&mut local),
                snapshot_side_panel(&mut remote),
                "SidePanel pane diverged at op {}",
                step_idx
            );
            prop_assert_eq!(
                snapshot_activity_and_history(&mut local),
                snapshot_activity_and_history(&mut remote),
                "subnet outer Activities/Histories diverged at op {}",
                step_idx
            );
        }
    }
}
