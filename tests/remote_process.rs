//! A remote net in a real child process: the conformance net under the
//! Rust runner's example binary and under the Python runner, spawned with
//! `RemoteNet::spawn` and driven from the controls in real time.
//!
//! Each test runs once per runner, sharing one body, and skips with a
//! message when its runner is not there. The Rust runner is found at
//! `PETRITYPE_RUNNER_BIN`, or at
//! `../petritype-rs/target/debug/examples/parcel_runner` when that has been
//! built; the Python runner only from `PETRITYPE_PYTHON_RUNNER`, a whole
//! command line, for example
//! `uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution`.
//! One test runs only under the Python runner, on the `slow-body` net:
//! its command line is `PETRITYPE_PYTHON_RUNNER` with the module after
//! `--module` swapped for `tests.protocol_nets.slow_body`. One runs only
//! under the Rust runner, on the conformance net `transit` its example
//! binary carries: a bus's badge, and descending into its cabin and back;
//! four more there: a descent by double-click, the side panel showing the
//! cabin while the city steps, a peek into the bus, and a window on the
//! ferry while the canvas shows the bus.
//! Another runs only under the Rust runner too, on `wildlife`: the token
//! filter's `Mammal` tab, and a migration while it stands; a second one
//! projects the connection through that tab, through the same migration;
//! both skip with a message when the example binary predates the keys and
//! has no `wildlife`. One more looks for a token of a cabin that holds a
//! net, to descend a second level, and says there is none in `transit`.
//! Two more run under both runners on the conformance nets of the edges
//! that accept an empty place (protocol §11, split so on 2026-10-16): one
//! loads `shop`, whose one transition surveys a place that may be empty,
//! and the other `traffic-light`, whose `Go` drains the cars waiting and
//! reads the light through a plain snapshot; each drives its transcript's
//! script through `inject` and Step. Under the Python runner their command
//! line is `PETRITYPE_PYTHON_RUNNER` with the module swapped for
//! `tests.protocol_nets.shop` or `tests.protocol_nets.traffic_light`. Each
//! skips with a message when its runner predates the split: an example
//! binary or a Python checkout with no `traffic-light`, or one whose `shop`
//! still has `Close Day`.
//! Two more, under both runners, press the traffic light's controls
//! over the pipe (protocol §6.6): `change` and `car`, the marking and the
//! light's colour read through the view, and refusals answered with their
//! codes; each skips with a message under a runner whose traffic light
//! declares no controls.
//! One more runs under both runners on the conformance net of subnet
//! places, `levels` (protocol §11, §12.7): a hero through both levels and
//! out, both levels' views open, the two views of each port agreeing after
//! every step. Under the Python runner its command line is
//! `PETRITYPE_PYTHON_RUNNER` with the module swapped for
//! `tests.protocol_nets.levels`; under the Rust runner the example binary
//! carries the net.
//! One more runs under both runners on the conformance net of groups,
//! `groups` (protocol §11, §5.1): the canvas starts with the net's two
//! groups closed, each a box where a net in process built by the Rust
//! runner's example nets has it, counts a step's letter in its box, and
//! opened frames them where the net in process does; the side panel does
//! the same with the box's own group. Under the Python runner its command
//! line is `PETRITYPE_PYTHON_RUNNER` with the module swapped for
//! `tests.protocol_nets.groups`. A second on the same net, under both
//! runners, steps the letter into the box and seals it there: `Packing`'s
//! box flashes for the firing inside the box it hides, and with every group
//! open the box's own outline flashes instead.
//! The tests at the end need no runner.

mod common;

use std::process::Command;
use std::time::Instant;

use common::*;
use petritype::control::{Action, ControlKind, Node as ControlNode, Value as ControlValue};
use petritype::style::PlaceStyle;
use petritype_bevy::{
    CanvasClick, ChildTransport, ClosedGroups, FilteredOut, GroupFlash, GroupView, GroupsAtStart,
    HiddenTokens, InnerStatus, InnerViewId, InnerWindows, Layout, LayoutNode, LayoutRes, NetEvents,
    OpenInnerWindow, OuterNotes, Pane, PathStep, PressAnswer, PressStatus, ResetNet, RunMode,
    SidePanel, StepPhase, Stepper, SubnetFlash, ToBevy, TokenFilter,
};

const DISPATCHED: PlaceId = PlaceId::new(3);
/// How long any one wait may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(60);
/// The sleep between two updates: the process runs while the app waits.
const NAP: Duration = Duration::from_millis(5);
/// Where the Rust runner's example binary is when it has been built.
const RUST_RUNNER: &str = "../petritype-rs/target/debug/examples/parcel_runner";
/// The net both runners carry.
const NET: &str = "parcel-distribution";
/// The Python module carrying the `slow-body` net, and its body's sleep.
const SLOW_MODULE: &str = "tests.protocol_nets.slow_body";
const SLOW_DELAY: Duration = Duration::from_secs(1);
/// The Python modules carrying the conformance nets `shop` and
/// `traffic-light`, each alone.
const SHOP_MODULE: &str = "tests.protocol_nets.shop";
const TRAFFIC_LIGHT_MODULE: &str = "tests.protocol_nets.traffic_light";
/// The Python module carrying the conformance net `levels` alone.
const LEVELS_MODULE: &str = "tests.protocol_nets.levels";
/// The Python module carrying the conformance net `groups` alone.
const GROUPS_MODULE: &str = "tests.protocol_nets.groups";

/// The Rust runner's example nets, the conformance net `groups` among them,
/// included by path to build the net in process and lay it out, as the
/// viewer lays out a net in process. It belongs to petritype-rs, so `cargo
/// fmt` here leaves it alone.
#[path = "../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

// ----- the runners -----------------------------------------------------------------

/// A runner's command line and the runtime it reports.
#[derive(Debug, Clone)]
struct Runner {
    runtime: &'static str,
    argv: Vec<String>,
    /// Extra environment for the process.
    env: Vec<(&'static str, String)>,
}

impl Runner {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.argv[0]);
        command.args(&self.argv[1..]);
        command.envs(self.env.iter().map(|(key, value)| (key, value)));
        command
    }
}

/// The Rust runner, or what to set to get it.
fn rust_runner() -> Result<Runner, &'static str> {
    let program = match std::env::var("PETRITYPE_RUNNER_BIN") {
        Ok(program) if !program.is_empty() => program,
        _ if std::path::Path::new(RUST_RUNNER).is_file() => RUST_RUNNER.to_string(),
        _ => {
            return Err(
                "set PETRITYPE_RUNNER_BIN to the Rust runner's example binary, or build \
                        it with `cargo build --manifest-path ../petritype-rs/Cargo.toml -p \
                        petritype-runner --example parcel_runner`",
            );
        }
    };
    Ok(Runner {
        runtime: "rust",
        argv: vec![program],
        env: Vec::new(),
    })
}

/// The Python runner, or what to set to get it.
fn python_runner() -> Result<Runner, &'static str> {
    let line = std::env::var("PETRITYPE_PYTHON_RUNNER").unwrap_or_default();
    let argv: Vec<String> = line.split_whitespace().map(str::to_string).collect();
    if argv.is_empty() {
        return Err(
            "set PETRITYPE_PYTHON_RUNNER to the Python runner's command line, for \
                    example `uv run --directory ../petritype python -m petritype.runner \
                    --module tests.protocol_nets.parcel_distribution`",
        );
    }
    Ok(Runner {
        runtime: "python",
        argv,
        env: Vec::new(),
    })
}

/// The Python runner on another module: `PETRITYPE_PYTHON_RUNNER` with the
/// value after `--module` replaced, beating every 100 ms. Panics when that
/// command line has no `--module`.
fn python_runner_for(module: &str) -> Result<Runner, &'static str> {
    let mut runner = python_runner()?;
    let at = runner
        .argv
        .iter()
        .position(|arg| arg == "--module")
        .filter(|at| at + 1 < runner.argv.len())
        .unwrap_or_else(|| {
            panic!(
                "PETRITYPE_PYTHON_RUNNER has no `--module <module>` to replace with {module}: {:?}",
                runner.argv
            )
        });
    runner.argv[at + 1] = module.to_string();
    runner
        .env
        .push(("PETRITYPE_RUNNER_HEARTBEAT_MS", "100".to_string()));
    Ok(runner)
}

/// One `#[test]` per runner for each body: `rust::NAME` and `python::NAME`.
macro_rules! for_each_runner {
    ($($body:ident),* $(,)?) => {
        mod rust {
            $(
                #[test]
                fn $body() {
                    super::run(super::rust_runner(), stringify!($body), super::$body);
                }
            )*
        }
        mod python {
            $(
                #[test]
                fn $body() {
                    super::run(super::python_runner(), stringify!($body), super::$body);
                }
            )*
        }
    };
}

for_each_runner!(
    goes_live,
    repeat_step_runs_to_the_end,
    activate_runs_to_the_end,
    reset_starts_again,
    single_steps,
);

/// Rust only, on `transit`, which the Rust runner's example binary carries
/// (DESIGN §3.5).
#[test]
fn rust_descends_into_a_cabin_and_back() {
    run(
        rust_runner(),
        "descends_into_a_cabin_and_back",
        descends_into_a_cabin_and_back,
    );
}

/// Rust only, on `transit`: a double-click on the bus descends into its
/// cabin (DESIGN §3.5).
#[test]
fn rust_descends_into_a_cabin_by_double_click() {
    run(
        rust_runner(),
        "descends_into_a_cabin_by_double_click",
        descends_into_a_cabin_by_double_click,
    );
}

/// Rust only, on `transit`: the side panel shows the bus's cabin while the
/// city steps, and names the outer firing that touched it.
#[test]
fn rust_the_side_panel_shows_the_cabin_while_the_city_steps() {
    run(
        rust_runner(),
        "the_side_panel_shows_the_cabin_while_the_city_steps",
        the_side_panel_shows_the_cabin_while_the_city_steps,
    );
}

/// Rust only, on `transit`: the inspector's peek into the bus's cabin.
#[test]
fn rust_peeks_into_the_bus() {
    run(rust_runner(), "peeks_into_the_bus", peeks_into_the_bus);
}

/// Rust only, on `transit`: a window on the ferry's deck while the canvas
/// shows the bus's cabin.
#[test]
fn rust_opens_a_window_on_the_ferry_while_the_canvas_shows_the_bus() {
    run(
        rust_runner(),
        "opens_a_window_on_the_ferry_while_the_canvas_shows_the_bus",
        opens_a_window_on_the_ferry_while_the_canvas_shows_the_bus,
    );
}

/// Rust only, on `wildlife`, which the Rust runner's example binary carries
/// since the keys (DESIGN §3.6): the spec's done-when for the viewer.
#[test]
fn rust_filters_wildlife_through_the_mammal_tab() {
    run(
        rust_runner(),
        "filters_wildlife_through_the_mammal_tab",
        filters_wildlife_through_the_mammal_tab,
    );
}

/// Rust only, on `wildlife`: the Mammal tab projected on the connection
/// (DESIGN §3.6): only mammals told of, the counts true through a migration
/// of the hidden robin.
#[test]
fn rust_projects_wildlife_through_the_mammal_tab() {
    run(
        rust_runner(),
        "projects_wildlife_through_the_mammal_tab",
        projects_wildlife_through_the_mammal_tab,
    );
}

/// Rust only, on `transit`: a second level down, if a cabin holds a token
/// that holds a net; none does as `transit` is built, which it says.
#[test]
fn rust_descends_a_second_level_where_a_cabin_holds_a_net() {
    run(
        rust_runner(),
        "descends_a_second_level_where_a_cabin_holds_a_net",
        descends_a_second_level_where_a_cabin_holds_a_net,
    );
}

/// On `shop`, which the Rust runner's example binary carries since slice
/// 22, reduced to the survey since the split: a survey read over the wire,
/// and transcript 07's script driven through it.
#[test]
fn rust_surveys_the_shop() {
    run(rust_runner(), "surveys_the_shop", surveys_the_shop);
}

/// The same under the Python runner, on its `tests.protocol_nets.shop`.
#[test]
fn python_surveys_the_shop() {
    run(
        python_runner_for(SHOP_MODULE),
        "surveys_the_shop",
        surveys_the_shop,
    );
}

/// On `traffic-light`, which both runners carry since the split: a drain
/// and a snapshot read over the wire, and transcript 08's script driven
/// through them.
#[test]
fn rust_drains_the_traffic_light() {
    run(
        rust_runner(),
        "drains_the_traffic_light",
        drains_the_traffic_light,
    );
}

/// The same under the Python runner, on its
/// `tests.protocol_nets.traffic_light`.
#[test]
fn python_drains_the_traffic_light() {
    run(
        python_runner_for(TRAFFIC_LIGHT_MODULE),
        "drains_the_traffic_light",
        drains_the_traffic_light,
    );
}

/// On `traffic-light` again, its two controls (protocol §6.6): `press`
/// over the wire, answered by the process that owns the net.
#[test]
fn rust_presses_the_traffic_light() {
    run(
        rust_runner(),
        "presses_the_traffic_light",
        presses_the_traffic_light,
    );
}

/// The same under the Python runner, on its
/// `tests.protocol_nets.traffic_light`.
#[test]
fn python_presses_the_traffic_light() {
    run(
        python_runner_for(TRAFFIC_LIGHT_MODULE),
        "presses_the_traffic_light",
        presses_the_traffic_light,
    );
}

/// On `levels`, the conformance net of subnet places (protocol §11,
/// §12.7): a hero through both levels and out, both levels' views open.
/// Under the Rust runner's example binary; `tests/remote_subnets.rs` drives
/// the same net under the Rust runner's state machine in process.
#[test]
fn rust_climbs_the_levels() {
    run(rust_runner(), "climbs_the_levels", climbs_the_levels);
}

/// The same under the Python runner, on its `tests.protocol_nets.levels`.
#[test]
fn python_climbs_the_levels() {
    run(
        python_runner_for(LEVELS_MODULE),
        "climbs_the_levels",
        climbs_the_levels,
    );
}

/// On `groups`, the conformance net of groups (protocol §11, §5.1): the
/// net's boxes and frames on the canvas and the box's in the side panel, as
/// a net in process has them. `tests/groups.rs` draws the same net in
/// process and under the Rust runner's state machine.
#[test]
fn rust_draws_the_groups() {
    run(rust_runner(), "draws_the_groups", draws_the_groups);
}

/// The same under the Python runner, on its `tests.protocol_nets.groups`.
#[test]
fn python_draws_the_groups() {
    run(
        python_runner_for(GROUPS_MODULE),
        "draws_the_groups",
        draws_the_groups,
    );
}

/// On `groups` again: `Seal` fires inside the box, which the closed
/// `Packing` hides, and `Packing`'s box flashes for it.
#[test]
fn rust_flashes_the_box_for_a_firing_inside() {
    run(
        rust_runner(),
        "flashes_the_box_for_a_firing_inside",
        flashes_the_box_for_a_firing_inside,
    );
}

/// The same under the Python runner, on its `tests.protocol_nets.groups`.
#[test]
fn python_flashes_the_box_for_a_firing_inside() {
    run(
        python_runner_for(GROUPS_MODULE),
        "flashes_the_box_for_a_firing_inside",
        flashes_the_box_for_a_firing_inside,
    );
}

/// Python only: the Rust runner has no `slow-body` net, and its side of
/// the comparison is in `tests/remote_drive.rs`.
#[test]
fn python_slow_body_is_in_flight_at_once() {
    run(
        python_runner_for(SLOW_MODULE),
        "slow_body_is_in_flight_at_once",
        slow_body_is_in_flight_at_once,
    );
}

/// Runs `body` against `runner` and says how long it took, or skips.
fn run(runner: Result<Runner, &'static str>, name: &str, body: fn(&Runner)) {
    match runner {
        Err(what) => eprintln!("skipping: {what}"),
        Ok(runner) => {
            let started = Instant::now();
            body(&runner);
            eprintln!("{} {name}: {:.2?}", runner.runtime, started.elapsed());
        }
    }
}

// ----- driving the app in real time ----------------------------------------------

/// An app with the mirror and a freshly spawned net process, in real time.
fn spawn(runner: &Runner) -> App {
    spawn_net(runner, NET, json!({}))
}

/// An app with the mirror and a freshly spawned process loading `net`.
fn spawn_net(runner: &Runner, net: &str, params: Value) -> App {
    let remote = RemoteNet::spawn(runner.command(), Some(net), params)
        .unwrap_or_else(|error| panic!("could not start {:?}: {error}", runner.argv));
    let mut app = headless(remote);
    // Real time, not the stepped frames of the other remote tests: the
    // process answers when it answers.
    app.insert_resource(TimeUpdateStrategy::Automatic);
    app
}

fn set_mode(app: &mut App, mode: RunMode) {
    *app.world_mut().resource_mut::<RunMode>() = mode;
}

fn mode(app: &App) -> RunMode {
    *app.world().resource::<RunMode>()
}

fn step_phase(app: &App) -> StepPhase {
    app.world().resource::<Stepper>().phase()
}

/// Updates the app, napping between updates, until `done` holds; fails
/// after a minute, or as soon as the connection closes, with the phase and
/// the end of the process's stderr.
#[track_caller]
fn wait_for(app: &mut App, what: &str, done: impl Fn(&mut App) -> bool) {
    let started = Instant::now();
    loop {
        update(app);
        if done(app) {
            return;
        }
        let closed = matches!(phase(app), Phase::Closed(_));
        if closed || started.elapsed() > PATIENCE {
            let log: Vec<&str> = remote(app).log().collect();
            let tail = &log[log.len().saturating_sub(10)..];
            panic!(
                "{} waiting for {what}: phase {:?}, mode {:?}, stepper {:?}; the end of stderr:\n{}",
                if closed { "closed" } else { "timed out" },
                phase(app),
                mode(app),
                step_phase(app),
                tail.join("\n"),
            );
        }
        std::thread::sleep(NAP);
    }
}

#[track_caller]
fn wait_live(app: &mut App) {
    wait_for(app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });
}

/// The conformance net's end: all eight parcels dispatched, every other
/// place empty.
#[track_caller]
fn assert_finished(app: &mut App) {
    assert_eq!(read(app, |view| view.count(DISPATCHED)), 8);
    for place in [RECEIVING, SORTING, STAGING] {
        assert_eq!(read_count(app, place), 0, "{place:?} is empty");
        assert!(tokens_of(app, place).is_empty(), "{place:?} lists no token");
    }
    assert!(read(app, |view| view.fired_count()) > 0);
    assert_mirror_exact(app);
}

fn read_count(app: &mut App, place: PlaceId) -> usize {
    match place.index() {
        0 => read(app, |view| view.count(RECEIVING)),
        1 => read(app, |view| view.count(SORTING)),
        2 => read(app, |view| view.count(STAGING)),
        _ => read(app, |view| view.count(DISPATCHED)),
    }
}

/// Repeat Step until the mode drops back to idle by itself.
#[track_caller]
fn repeat_step_to_the_end(app: &mut App) {
    set_mode(app, RunMode::RepeatStep);
    wait_for(app, "Repeat Step to finish", |app| {
        mode(app) == RunMode::Idle && step_phase(app) == StepPhase::Ready
    });
}

// ----- the bodies --------------------------------------------------------------------

fn goes_live(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    assert_eq!(remote(&app).runtime(), Some(runner.runtime));
    assert_eq!(remote(&app).net_name(), Some(NET));
    assert_eq!(read(&mut app, |view| view.places().len()), 4);
    assert_eq!(read(&mut app, |view| view.transitions().len()), 3);
    assert_eq!(read(&mut app, |view| view.edges().len()), 7);
    assert_eq!(token_entities(&mut app).len(), 8);
    assert_eq!(tokens_of(&mut app, RECEIVING).len(), 8);
    assert_mirror_exact(&mut app);

    // Dropping the app closes the process's stdin and it exits; a second
    // process starts as the first did.
    let dropping = Instant::now();
    drop(app);
    let dropped = dropping.elapsed();
    assert!(
        dropped < Duration::from_secs(3),
        "the drop took {dropped:?}"
    );
    let mut app = spawn(runner);
    wait_live(&mut app);
    assert_eq!(token_entities(&mut app).len(), 8);
}

fn repeat_step_runs_to_the_end(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    repeat_step_to_the_end(&mut app);
    assert_finished(&mut app);
}

fn activate_runs_to_the_end(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    set_mode(&mut app, RunMode::Activate);
    wait_for(&mut app, "Activate to finish", |app| {
        mode(app) == RunMode::Idle
    });
    // The last firings may still be travelling; the marking is final.
    assert_finished(&mut app);
}

fn reset_starts_again(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    repeat_step_to_the_end(&mut app);
    assert_finished(&mut app);
    app.world_mut().write_message(ResetNet);
    wait_for(&mut app, "the reset net", |app| {
        epoch(app)
            == Some(Epoch::Remote {
                generation: 2,
                sync: 1,
            })
            && tokens_of(app, RECEIVING).len() == 8
    });
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(token_entities(&mut app).len(), 8);
    assert_eq!(read(&mut app, |view| view.count(DISPATCHED)), 0);
    assert_eq!(read(&mut app, |view| view.fired_count()), 0);
}

fn single_steps(runner: &Runner) {
    let mut app = spawn(runner);
    wait_live(&mut app);
    for fired in 1..=2 {
        app.world_mut().resource_mut::<Stepper>().request_step();
        wait_for(&mut app, "the step", move |app| {
            step_phase(app) == StepPhase::Ready && read(app, |view| view.fired_count()) == fired
        });
    }
    // Nothing more is asked for, so nothing more fires.
    for _ in 0..20 {
        update(&mut app);
        std::thread::sleep(NAP);
    }
    assert_eq!(read(&mut app, |view| view.fired_count()), 2);
    assert_eq!(mode(&app), RunMode::Idle);
}

/// One frame of [`slow_body_is_in_flight_at_once`].
#[derive(Debug)]
struct Sample {
    at: Duration,
    phase: StepPhase,
    in_flight: usize,
    /// Tokens in `In` and in `Out`.
    counts: (usize, usize),
}

/// Tokens in `In` and in `Out` of the `slow-body` net, found by name.
fn in_and_out(app: &mut App) -> (usize, usize) {
    read(app, |view| {
        let places = view.places();
        let count = |name: &str| {
            places
                .iter()
                .find(|place| place.name == name)
                .unwrap_or_else(|| panic!("no place {name}"))
                .count
        };
        (count("In"), count("Out"))
    })
}

/// The Python runner reports a firing in two pieces (since 2026-10-04):
/// `launched` goes out as soon as the step is taken, so within a few frames,
/// long before the body's second is up, the view shows `Work` in flight,
/// the consumed token gone from `In`, nothing yet in `Out`, and the stepper
/// past `Requested`; `distributed` lands when the body returns. The Rust
/// side of the same shape is covered in process by `tests/remote_drive.rs`.
fn slow_body_is_in_flight_at_once(runner: &Runner) {
    let mut app = spawn_net(
        runner,
        "slow-body",
        json!({"delay_s": SLOW_DELAY.as_secs_f64()}),
    );
    wait_live(&mut app);
    assert_eq!(in_and_out(&mut app), (2, 0));

    let asked = Instant::now();
    app.world_mut().resource_mut::<Stepper>().request_step();
    let mut samples = Vec::new();
    let landed = loop {
        update(&mut app);
        let at = asked.elapsed();
        samples.push(Sample {
            at,
            phase: step_phase(&app),
            in_flight: read(&mut app, |view| view.in_flight_count()),
            counts: in_and_out(&mut app),
        });
        if read(&mut app, |view| view.fired_count()) == 1 {
            break at;
        }
        assert!(
            at < PATIENCE && !matches!(phase(&app), Phase::Closed(_)),
            "no firing landed: phase {:?}; the last samples: {:?}",
            phase(&app),
            &samples[samples.len().saturating_sub(5)..],
        );
        std::thread::sleep(NAP);
    };

    let in_flight = samples.iter().find(|sample| {
        sample.in_flight == 1
            && sample.counts == (1, 0)
            && matches!(
                sample.phase,
                StepPhase::Absorbing(_) | StepPhase::Running(_)
            )
    });
    eprintln!(
        "slow-body: {} samples, first in flight at {:?}, landed at {landed:?}",
        samples.len(),
        in_flight.map(|sample| sample.at),
    );
    let in_flight = in_flight.unwrap_or_else(|| {
        panic!("no frame showed Work in flight with its token taken: {samples:?}")
    });
    assert!(
        in_flight.at < Duration::from_millis(300),
        "Work was first shown in flight after {:?}",
        in_flight.at
    );
    assert!(
        landed >= SLOW_DELAY.mul_f64(0.8),
        "the firing landed after {landed:?}, before the body's {SLOW_DELAY:?} were up"
    );

    wait_for(&mut app, "the stepper to be ready", |app| {
        step_phase(app) == StepPhase::Ready
    });
    assert_eq!(in_and_out(&mut app), (1, 1));
    assert_eq!(read(&mut app, |view| view.fired_count()), 1);
}

/// A place of the net shown, by name.
#[track_caller]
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

/// How many tokens a place of the net shown holds.
fn count_in(app: &mut App, place: PlaceId) -> usize {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().count(place))
        .expect("the reader runs")
}

/// The tokens a place of the net shown lists.
fn listed(app: &mut App, place: PlaceId) -> Vec<TokenId> {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().tokens(place))
        .expect("the reader runs")
}

/// What a token's badge counts, as the reader answers it.
fn inner_count(app: &mut App, place: PlaceId, token: TokenId) -> Option<usize> {
    app.world_mut()
        .run_system_once(move |net: NetReader| net.view().inner_count(place, token))
        .expect("the reader runs")
}

/// One step, until the stepper is ready again and `done` holds.
#[track_caller]
fn step_until(app: &mut App, what: &str, done: impl Fn(&mut App) -> bool) {
    app.world_mut().resource_mut::<Stepper>().request_step();
    wait_for(app, what, |app| {
        step_phase(app) == StepPhase::Ready && done(app)
    });
}

/// The transitions held off so that the city stands still around the bus
/// at `Depot`: the journey's (alighting, departing, arriving), and the
/// ferry's boarding, so that once the bus has boarded the city has nothing
/// to fire and a step fires inside a cabin, the bus's first.
const HOLDS: [&str; 10] = [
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
];

/// Disables [`HOLDS`] and waits until the mirror says so.
#[track_caller]
fn hold_the_city(app: &mut App) {
    for transition in HOLDS {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request("disable", json!({ "transition": transition }))
            .expect("the request is sent");
    }
    wait_for(app, "the holds", |app| {
        read(app, |view| {
            view.transitions().iter().filter(|t| !t.enabled).count()
        }) == HOLDS.len()
    });
}

/// Transcript 05's opening over `transit`, then the viewer's part: the
/// city held, three boardings counted on the bus's badge (over the cabin's
/// one open door, `Front`, which every cabin holds as built), a descent
/// into its cabin by the nested id the mirror holds, a step that fires
/// `Sit` inside (a token from `Door` to `Seats`), the way back up, and one
/// more step inside that leaves the badge at four.
fn descends_into_a_cabin_and_back(runner: &Runner) {
    let mut app = spawn_net(runner, "transit", json!({}));
    wait_live(&mut app);
    hold_the_city(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    assert_eq!(
        inner_count(&mut app, depot, bus),
        Some(1),
        "nobody aboard, the front door open"
    );
    for aboard in 1..=3 {
        step_until(&mut app, "a boarding", move |app| {
            inner_count(app, depot, bus) == Some(aboard + 1)
        });
    }
    let shown = token_view(&mut app, bus).expect("the bus has an entity");
    assert_eq!(
        shown.inner_count,
        Some(4),
        "the badge says three aboard and the open door"
    );

    let nested_id = read(&mut app, |view| {
        let depot = view
            .places()
            .into_iter()
            .find(|place| place.name == "Depot")
            .expect("a depot");
        let bus = view.tokens(depot.id)[0];
        view.inner_nets(depot.id, bus)
            .expect("the bus holds its cabin")[0]
            .nested_id
            .clone()
    });
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(depot, bus)
    );
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    assert_eq!(
        remote(&app).address().map(|a| a.nested_id.clone()),
        Some(nested_id)
    );
    assert_eq!(remote(&app).template(), Some("Cabin"));
    let door = place_named(&mut app, "Door");
    let seats = place_named(&mut app, "Seats");
    let open = place_named(&mut app, "Doors Open");
    assert_eq!(
        (
            count_in(&mut app, door),
            count_in(&mut app, seats),
            count_in(&mut app, open)
        ),
        (3, 0, 1)
    );
    let first = listed(&mut app, door)[0];
    step_until(&mut app, "Sit inside the cabin", move |app| {
        count_in(app, seats) == 1
    });
    assert_eq!(count_in(&mut app, door), 2);
    assert!(
        !listed(&mut app, door).contains(&first),
        "the oldest at the door sat down"
    );
    assert_eq!(listed(&mut app, seats).len(), 1);
    assert_mirror_exact(&mut app);

    assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
    wait_for(&mut app, "the city", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("transit")
    });
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    // Inside the cabin again, unseen: the count stays.
    step_until(&mut app, "the second sit", |_| true);
    assert_eq!(inner_count(&mut app, depot, bus), Some(4));
    assert_eq!(
        token_view(&mut app, bus).and_then(|view| view.inner_count),
        Some(4)
    );
}

/// `transit` live and held ([`HOLDS`]), and the bus at `Depot`: its place
/// and token.
fn held_transit(runner: &Runner) -> (App, PlaceId, TokenId) {
    let mut app = spawn_net(runner, "transit", json!({}));
    wait_live(&mut app);
    hold_the_city(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    (app, depot, bus)
}

/// Where a token of the canvas is drawn.
fn drawn_at(app: &mut App, id: TokenId) -> Vec2 {
    let mut query = app
        .world_mut()
        .query_filtered::<(&TokenView, &Transform), Without<InPane>>();
    query
        .iter(app.world())
        .find(|(view, _)| view.id == id)
        .map(|(_, at)| at.translation.truncate())
        .expect("the token is drawn")
}

/// How many tokens a place of an inner view's net holds, by name.
fn inner_count_in(app: &App, view: InnerViewId, name: &str) -> Option<usize> {
    let net = remote(app).inner_net_view(view)?;
    let place = net.places().into_iter().find(|place| place.name == name)?;
    Some(net.count(place.id))
}

fn descends_into_a_cabin_by_double_click(runner: &Runner) {
    let (mut app, _depot, bus) = held_transit(runner);
    let at = drawn_at(&mut app, bus);
    for _ in 0..2 {
        app.world_mut().write_message(CanvasClick { world: at });
        update(&mut app);
    }
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    let open = place_named(&mut app, "Doors Open");
    assert_eq!(count_in(&mut app, open), 1, "the front door, open");
    assert_eq!(
        remote(&app)
            .breadcrumb()
            .as_deref()
            .map(|crumb| crumb.starts_with("transit > Depot/#")),
        Some(true)
    );
    assert_mirror_exact(&mut app);
}

fn the_side_panel_shows_the_cabin_while_the_city_steps(runner: &Runner) {
    let (mut app, depot, bus) = held_transit(runner);
    app.world_mut().resource_mut::<SidePanel>().open = true;
    *app.world_mut().resource_mut::<Selection>() = Selection::Token {
        place: depot,
        token: bus,
    };
    wait_for(&mut app, "the panel's cabin", |app| {
        let panel = app.world().resource::<SidePanel>();
        panel.view().is_some_and(|view| {
            remote(app).inner_status(view) == Some(InnerStatus::Live)
                && app
                    .world()
                    .get::<Pane>(panel.pane().expect("a pane"))
                    .and_then(Pane::built)
                    == Some(view)
        })
    });
    let view = app.world().resource::<SidePanel>().view().expect("a view");
    assert_eq!(inner_count_in(&app, view, "Door"), Some(0));
    // The city steps: `Board Depot` puts a passenger at the cabin's door.
    step_until(&mut app, "a boarding seen inside", move |app| {
        inner_count_in(app, view, "Door") == Some(1)
    });
    wait_for(&mut app, "the outer firing named", move |app| {
        app.world().resource::<OuterNotes>().text(view).as_deref() == Some("outer: Board Depot")
    });
    assert_eq!(
        remote(&app).inner_fired(view).map(|(_, outer)| outer),
        Some(1)
    );
    let line = {
        let panel = app.world().resource::<SidePanel>();
        panel.status_line(Some(remote(&app)), app.world().resource::<OuterNotes>())
    };
    assert!(
        line.contains("outer: Board Depot") && line.contains("| 1 outer"),
        "{line}"
    );
    let pane = app.world().resource::<SidePanel>().pane().expect("a pane");
    let drawn: HashSet<TokenId> = {
        let mut query = app.world_mut().query::<(&TokenView, &InPane)>();
        query
            .iter(app.world())
            .filter(|(_, in_pane)| in_pane.0 == pane)
            .map(|(view, _)| view.id)
            .collect()
    };
    let known: HashSet<TokenId> = {
        let net = remote(&app).inner_net_view(view).expect("live");
        net.places()
            .iter()
            .flat_map(|place| net.tokens(place.id))
            .collect()
    };
    assert_eq!(drawn, known, "the pane draws the cabin's tokens");
    assert_eq!(
        remote(&app).net_name(),
        Some("transit"),
        "the canvas stays on the city"
    );
    assert_mirror_exact(&mut app);
}

fn peeks_into_the_bus(runner: &Runner) {
    let (mut app, depot, bus) = held_transit(runner);
    let nested_id = read(&mut app, |view| {
        let depot = view
            .places()
            .into_iter()
            .find(|place| place.name == "Depot")
            .expect("a depot");
        let bus = view.tokens(depot.id)[0];
        view.inner_nets(depot.id, bus).expect("its cabin")[0]
            .nested_id
            .clone()
    });
    *app.world_mut().resource_mut::<Selection>() = Selection::Token {
        place: depot,
        token: bus,
    };
    let id = nested_id.clone();
    wait_for(&mut app, "the peek", move |app| {
        remote(app).peek_answer(&id).is_some()
    });
    let peek = remote(&app)
        .peek_answer(&nested_id)
        .cloned()
        .expect("answered");
    let counts: Vec<(&str, usize)> = peek
        .places
        .iter()
        .map(|(name, count)| (name.as_str(), *count))
        .collect();
    assert_eq!(
        counts,
        [
            ("Door", 0),
            ("Seats", 0),
            ("Standing", 0),
            ("Announcements", 0),
            ("Doors Open", 1),
            ("Doors Closed", 0)
        ]
    );
    assert!(
        peek.fireable.contains(&"Close Doors".to_string()),
        "nobody aboard: the doors may close; {:?}",
        peek.fireable
    );
}

fn opens_a_window_on_the_ferry_while_the_canvas_shows_the_bus(runner: &Runner) {
    let (mut app, depot, bus) = held_transit(runner);
    let harbour = place_named(&mut app, "Harbour");
    let ferry = listed(&mut app, harbour)[0];
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(depot, bus)
    );
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    app.world_mut().write_message(OpenInnerWindow {
        place: harbour,
        token: ferry,
    });
    wait_for(&mut app, "the ferry's window", |app| {
        app.world()
            .resource::<InnerWindows>()
            .iter()
            .next()
            .is_some_and(|window| remote(app).inner_status(window.view) == Some(InnerStatus::Live))
    });
    let window = app
        .world()
        .resource::<InnerWindows>()
        .iter()
        .next()
        .cloned()
        .expect("a window");
    assert_eq!(app.world().resource::<InnerWindows>().len(), 1);
    assert!(
        remote(&app)
            .inner_address(window.view)
            .is_some_and(|address| matches!(
                &address.path[..],
                [PathStep::Token { place, .. }] if place == "Harbour"
            )),
        "{:?}",
        remote(&app).inner_address(window.view)
    );
    assert_eq!(
        inner_count_in(&app, window.view, "Doors Open"),
        Some(2),
        "bow and stern"
    );
    assert!(
        inner_count_in(&app, window.view, "Lower Deck").is_some(),
        "a deck"
    );
    assert_eq!(
        remote(&app).net_name(),
        Some("cabin"),
        "the canvas stays on the bus"
    );
    assert_ne!(remote(&app).shown_inner(), Some(window.view));
    assert_mirror_exact(&mut app);
}

/// The species of the drawn tokens, by place name: the token entities the
/// token filter does not hide, sorted.
fn drawn_species(app: &mut App) -> Vec<(String, String)> {
    let shown: Vec<(PlaceId, TokenId)> = {
        let mut query = app
            .world_mut()
            .query_filtered::<&TokenView, Without<FilteredOut>>();
        query
            .iter(app.world())
            .map(|view| (view.place, view.id))
            .collect()
    };
    let mut drawn: Vec<(String, String)> = app
        .world_mut()
        .run_system_once(move |net: NetReader| {
            let view = net.view();
            shown
                .iter()
                .map(|&(place, token)| {
                    let name = view.place(place).map(|p| p.name).unwrap_or_default();
                    let species = view
                        .keys(place, token)
                        .and_then(|keys| keys.get("species").map(ToString::to_string))
                        .unwrap_or_default();
                    (name, species)
                })
                .collect::<Vec<_>>()
        })
        .expect("the reader runs");
    drawn.sort();
    drawn
}

/// `(matching, count)` of the place called `name`, as its label reads it.
fn matching_of(app: &mut App, name: &'static str) -> (usize, usize) {
    let place = place_named(app, name);
    app.world_mut()
        .run_system_once(move |net: NetReader, hidden: Res<HiddenTokens>| {
            let view = net.view();
            (hidden.matching(&view, place), view.count(place))
        })
        .expect("the reader runs")
}

/// The spec's done-when (`TOKEN_QUERYING_AND_FILTERING.md` R4) against the
/// real process: the `Mammal` tab shows the eight mammals only, the counts
/// read `matching / count`, the banner's count is the twelve hidden, and
/// with `season` at its Autumn default a step migrates the robin while the
/// filter stands, the robin hidden throughout.
fn filters_wildlife_through_the_mammal_tab(runner: &Runner) {
    let mut app = spawn_net(runner, "wildlife", json!({}));
    let started = Instant::now();
    loop {
        update(&mut app);
        match phase(&app) {
            Phase::Live => break,
            Phase::Closed(reason) if reason.contains("no net named") => {
                eprintln!(
                    "skipping: {reason}; the runner's example binary predates the keys, rebuild \
                     it with `cargo build --manifest-path ../petritype-rs/Cargo.toml -p \
                     petritype-runner --example parcel_runner`"
                );
                return;
            }
            Phase::Closed(reason) => panic!("closed: {reason}"),
            _ => {}
        }
        assert!(started.elapsed() < PATIENCE, "timed out going live");
        std::thread::sleep(NAP);
    }
    if !wildlife_second_edition(&mut app) {
        return;
    }
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.set_tabs(Some("class".into()));
        filter.select_tab(Some("Mammal".into()));
    }
    update(&mut app);
    let mammals: Vec<(String, String)> = [
        ("Forest", "Deer"),
        ("Forest", "Fox"),
        ("Savanna", "Lion"),
        ("Savanna", "Zebra"),
        ("Tundra", "Arctic Hare"),
        ("Tundra", "Fox"),
        ("Tundra", "Lemming"),
        ("Wetland", "Otter"),
    ]
    .map(|(place, species)| (place.to_string(), species.to_string()))
    .to_vec();
    assert_eq!(drawn_species(&mut app), mammals);
    for (place, counts) in [
        ("Forest", (2, 4)),
        ("Wetland", (1, 4)),
        ("Savanna", (2, 4)),
        ("Reef", (0, 4)),
        ("Tundra", (3, 4)),
        ("Migrating", (0, 0)),
    ] {
        assert_eq!(matching_of(&mut app, place), counts, "{place}");
    }
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);

    let migrating = place_named(&mut app, "Migrating");
    step_until(&mut app, "the robin to migrate", move |app| {
        count_in(app, migrating) == 1
    });
    assert_eq!(drawn_species(&mut app), mammals, "the filter stands");
    assert_eq!(matching_of(&mut app, "Forest"), (2, 3));
    assert_eq!(matching_of(&mut app, "Migrating"), (0, 1));
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);
    assert_eq!(
        app.world().resource::<TokenFilter>().tab,
        Some("Mammal".into())
    );
    assert_mirror_exact(&mut app);
}

/// Waits for `wildlife` to go live, or says the example binary predates
/// the keys; `false` when it does.
fn wildlife_live(app: &mut App) -> bool {
    let started = Instant::now();
    loop {
        update(app);
        match phase(app) {
            Phase::Live => return true,
            Phase::Closed(reason) if reason.contains("no net named") => {
                eprintln!(
                    "skipping: {reason}; the runner's example binary predates the keys, rebuild \
                     it with `cargo build --manifest-path ../petritype-rs/Cargo.toml -p \
                     petritype-runner --example parcel_runner`"
                );
                return false;
            }
            Phase::Closed(reason) => panic!("closed: {reason}"),
            _ => {}
        }
        assert!(started.elapsed() < PATIENCE, "timed out going live");
        std::thread::sleep(NAP);
    }
}

/// Whether the live `wildlife` is its second edition (twenty species, the
/// Forest holding four; petritype-rs `cd9475d`), which these tests expect.
/// A binary carrying the first edition says so and `false` comes back, so
/// a main checkout from before it still passes.
fn wildlife_second_edition(app: &mut App) -> bool {
    if matching_of(app, "Forest").1 == 4 {
        return true;
    }
    eprintln!(
        "skipping: the runner's example binary carries the first edition of wildlife; \
         rebuild it from petritype-rs at or after cd9475d, or set PETRITYPE_RUNNER_BIN"
    );
    false
}

/// The projection against the real process: the Mammal tab projected, the
/// mirror holds the eight mammals alone with every count true, a migration
/// of the hidden robin keeps them true, and ending the projection brings
/// the hidden tokens back.
fn projects_wildlife_through_the_mammal_tab(runner: &Runner) {
    let mut app = spawn_net(runner, "wildlife", json!({}));
    if !wildlife_live(&mut app) || !wildlife_second_edition(&mut app) {
        return;
    }
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.set_tabs(Some("class".into()));
        filter.select_tab(Some("Mammal".into()));
        filter.projected = true;
    }
    wait_for(&mut app, "the projected state", |app| {
        remote(app).is_projected() && phase(app) == Phase::Live && marking(app).len() == 8
    });
    let mammals: Vec<(String, String)> = [
        ("Forest", "Deer"),
        ("Forest", "Fox"),
        ("Savanna", "Lion"),
        ("Savanna", "Zebra"),
        ("Tundra", "Arctic Hare"),
        ("Tundra", "Fox"),
        ("Tundra", "Lemming"),
        ("Wetland", "Otter"),
    ]
    .map(|(place, species)| (place.to_string(), species.to_string()))
    .to_vec();
    assert_eq!(drawn_species(&mut app), mammals);
    for (place, counts) in [
        ("Forest", (2, 4)),
        ("Wetland", (1, 4)),
        ("Savanna", (2, 4)),
        ("Reef", (0, 4)),
        ("Tundra", (3, 4)),
        ("Migrating", (0, 0)),
    ] {
        assert_eq!(matching_of(&mut app, place), counts, "{place}");
    }
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);

    let migrating = place_named(&mut app, "Migrating");
    step_until(&mut app, "the hidden robin to migrate", move |app| {
        count_in(app, migrating) == 1
    });
    wait_for(&mut app, "the forest's count", |app| {
        matching_of(app, "Forest") == (2, 3)
    });
    assert_eq!(matching_of(&mut app, "Migrating"), (0, 1));
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 12);
    assert_eq!(drawn_species(&mut app), mammals, "no hidden token drawn");
    assert_eq!(marking(&mut app).len(), 8);

    app.world_mut().resource_mut::<TokenFilter>().projected = false;
    wait_for(&mut app, "the hidden tokens back", |app| {
        !remote(app).is_projected() && phase(app) == Phase::Live && marking(app).len() == 20
    });
    assert_eq!(drawn_species(&mut app), mammals, "the view filters them");
    assert_mirror_exact(&mut app);
}

/// Waits for `net` to go live, or says that the runner predates it: an
/// example binary with no such net, or a Python checkout with no such
/// module, which is how either reads from before the split of 2026-10-16
/// for `traffic-light`; `false` when it does.
fn live_or_skip(app: &mut App, net: &str) -> bool {
    let started = Instant::now();
    loop {
        update(app);
        match phase(app) {
            Phase::Live => return true,
            Phase::Closed(reason) if reason.contains("no net named") => {
                eprintln!(
                    "skipping: {reason}; the runner's example binary predates `{net}`, rebuild \
                     it from petritype-rs at or after the traffic light with `cargo build \
                     --manifest-path ../petritype-rs/Cargo.toml -p petritype-runner --example \
                     parcel_runner`, or set PETRITYPE_RUNNER_BIN"
                );
                return false;
            }
            Phase::Closed(reason)
                if remote(app)
                    .log()
                    .any(|line| line.contains("No module named")) =>
            {
                eprintln!(
                    "skipping: {reason}; the Python checkout has no module carrying `{net}`, \
                     which petritype has from the traffic light on"
                );
                return false;
            }
            Phase::Closed(reason) => panic!("closed: {reason}"),
            _ => {}
        }
        assert!(started.elapsed() < PATIENCE, "timed out going live");
        std::thread::sleep(NAP);
    }
}

/// Whether the live `shop` is the one reduced to the survey (protocol §11,
/// 2026-10-16), which the script expects. A runner carrying the shop from
/// before, with `Day End`, `Expired` and `Close Day`, says so and `false`
/// comes back, so a main checkout from before the split still passes.
fn shop_reduced(app: &mut App) -> bool {
    let names: Vec<String> = read(app, |view| {
        view.places().into_iter().map(|place| place.name).collect()
    });
    if names == SHOP_PLACES {
        return true;
    }
    eprintln!(
        "skipping: the runner carries the shop from before the traffic light took its drain \
         (places {names:?}); rebuild it from petritype-rs, or point PETRITYPE_PYTHON_RUNNER at \
         petritype, at or after the split"
    );
    false
}

/// `inject` over the pipe, the place named from `places`, waiting until
/// the view lists the token.
fn inject_over_the_pipe(places: &'static [&'static str]) -> impl FnMut(&mut App, PlaceId, &str) {
    move |app, place, value| {
        let before = count_in(app, place);
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request(
                "inject",
                json!({"place": places[place.index() as usize], "token": value}),
            )
            .expect("sent");
        wait_for(app, "the injected token", move |app| {
            count_in(app, place) == before + 1
        });
    }
}

/// The conformance net `levels` against the real process (protocol §11,
/// §12.7): a view of each level opened beside the world, as the side
/// panel and a window open them, then the story one step at a time, the
/// hero entering level 1 through its lobby, walking in, fighting and
/// winning, climbing into level 2, the same again, and leaving. After every
/// step the world's counts, the boxes' counts inside and the levels' own
/// places are where the story says, the two views of each port agree, and
/// no net was read whole again: each was told every change, at the version
/// given for it. Then a step fires nothing.
fn climbs_the_levels(runner: &Runner) {
    let mut app = spawn_net(runner, "levels", json!({}));
    if !live_or_skip(&mut app, "levels") {
        return;
    }
    let views = [PlaceId::new(1), PlaceId::new(4)].map(|place| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .open_subnet(None, place)
            .expect("a level's view opens")
    });
    wait_for(&mut app, "both levels' views", move |app| {
        views
            .iter()
            .all(|&view| remote(app).inner_status(view) == Some(InnerStatus::Live))
    });
    assert_eq!(whereabouts(&mut app, views), levels_seeded());
    assert_eq!(assert_ports_agree(&mut app), 2);
    let before = epochs(&app, &views);
    for (firing, expected) in levels_story() {
        let wanted = expected.clone();
        step_until(&mut app, firing, move |app| {
            whereabouts(app, views) == wanted
        });
        assert_eq!(whereabouts(&mut app, views), expected, "after {firing}");
        assert_eq!(assert_ports_agree(&mut app), 2, "after {firing}");
        assert_eq!(
            epochs(&app, &views),
            before,
            "nothing read whole again, after {firing}"
        );
    }
    let fired = read(&mut app, |view| view.fired_count());
    step_until(&mut app, "a step that fires nothing", |_| true);
    assert_eq!(read(&mut app, |view| view.fired_count()), fired);
    assert_eq!(whereabouts(&mut app, views), levels_story()[8].1);
}

/// Each closed group's name and box, in the order the layout draws them.
fn boxes_of(layout: &Layout) -> Vec<(String, Rect)> {
    layout
        .group_names()
        .map(|name| {
            let drawn = layout.group_box(name).expect("a closed group's box");
            (name.to_string(), drawn.bounds().to_bevy())
        })
        .collect()
}

/// Each group's name and frame, in the order the layout draws them.
fn frames_of(layout: &Layout) -> Vec<(String, Rect)> {
    layout
        .group_names()
        .map(|name| {
            let frame = layout.group_bounds(name).expect("an open group's frame");
            (name.to_string(), frame.to_bevy())
        })
        .collect()
}

/// The names of the group entities among `entities`.
fn group_entities(app: &App, entities: &[Entity]) -> Vec<String> {
    entities
        .iter()
        .map(|&entity| app.world().get::<GroupView>(entity).unwrap().name.clone())
        .collect()
}

/// The conformance net `groups` against the real process (protocol §11,
/// §5.1): the topology's groups read, every group closed at the start, a
/// box each on the canvas in declared order where the net laid out in
/// process with both closed has it, `Inbox` in none; a step takes the
/// letter into the closed `Sorting`, whose box counts it; opened, a frame
/// each where the net laid out in process has it. Then the side panel on
/// the box, whose own group `Sealing` starts closed in the panel and opened
/// is framed where the box's net laid out in process has it. Whichever
/// runner serves the net, the boxes and the frames are the same.
fn draws_the_groups(runner: &Runner) {
    let mut app = spawn_net(runner, "groups", json!({}));
    if !live_or_skip(&mut app, "groups") {
        return;
    }
    wait_for(&mut app, "the net's view", |app| {
        app.world().resource::<ViewIndex>().groups.len() == 2
    });
    let net = nets::groups::groups(&Params::new()).expect("the net builds");
    let mut closed = Layout::default().with_closed(["Sorting", "Packing"]);
    closed.compute(&net);
    let mut here = Layout::default();
    here.compute(&net);
    assert_eq!(read(&mut app, |view| view.groups()), ["Sorting", "Packing"]);
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(group_entities(&app, &index.groups), ["Sorting", "Packing"]);
    assert_eq!(index.places.len(), 1, "Inbox alone has a place of its own");
    let layout = app.world().resource::<LayoutRes>();
    assert_eq!(boxes_of(layout), boxes_of(&closed));
    let inbox = net.place_named("Inbox").expect("Inbox");
    assert_eq!(layout.group_of(LayoutNode::Place(inbox)), None);

    // A step: `Sort` takes the letter from `Inbox` into `Sorted`, in the
    // closed `Sorting`, whose box counts it.
    step_over_the_pipe()(&mut app);
    wait_for(&mut app, "the letter counted in Sorting's box", |app| {
        read(app, |view| view.group_count("Sorting")) == 1
    });
    assert!(app.world().resource::<ViewIndex>().tokens.is_empty());

    // Opened, every group in its frame, the letter in `Sorted`.
    app.world_mut().resource_mut::<ClosedGroups>().open_all();
    wait_for(&mut app, "the frames", |app| {
        app.world().resource::<ViewIndex>().places.len() == 4
    });
    let layout = app.world().resource::<LayoutRes>();
    assert_eq!(frames_of(layout), frames_of(&here));
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 1);

    // The box's own group, in the side panel: closed at the start there
    // too, then opened in the panel alone.
    let the_box = net.place_named("Box").expect("the box");
    app.world_mut().resource_mut::<SidePanel>().open = true;
    *app.world_mut().resource_mut::<Selection>() = Selection::Place(the_box);
    wait_for(&mut app, "the box's view in the side panel", |app| {
        app.world()
            .resource::<SidePanel>()
            .pane()
            .and_then(|root| app.world().get::<Pane>(root))
            .is_some_and(|pane| !pane.index().groups.is_empty())
    });
    let root = app.world().resource::<SidePanel>().pane().expect("a pane");
    let pane = app.world().get::<Pane>(root).expect("the pane");
    assert_eq!(group_entities(&app, &pane.index().groups), ["Sealing"]);
    let mut inside_closed = Layout::default().with_closed(["Sealing"]);
    inside_closed.compute(net.subnet(the_box).expect("the box's net"));
    assert_eq!(boxes_of(pane.layout()), boxes_of(&inside_closed));
    app.world_mut()
        .get_mut::<Pane>(root)
        .expect("the pane")
        .closed_groups_mut()
        .open_all();
    wait_for(&mut app, "the box's group open in the side panel", |app| {
        app.world()
            .get::<Pane>(root)
            .is_some_and(|pane| pane.layout().group_bounds("Sealing").is_some())
    });
    let pane = app.world().get::<Pane>(root).expect("the pane");
    let mut inside = Layout::default();
    inside.compute(net.subnet(the_box).expect("the box's net"));
    assert_eq!(frames_of(pane.layout()), frames_of(&inside));
    // The canvas kept its own: every group open.
    assert!(app.world().resource::<ClosedGroups>().closed().is_empty());
}

/// The conformance net `groups` against the real process, every group
/// closed at the start and then every group open: two steps take the
/// letter into the box's port, `Sort` and `Pack`, and the third, the box
/// stepping inner first, seals it inside the box (`Seal`). Closed, the box
/// is hidden in `Packing`, whose box flashes for the firing inside it as
/// for its own `Pack`, and no subnet place flashes; open, the box's own
/// outline flashes, and no group's box.
fn flashes_the_box_for_a_firing_inside(runner: &Runner) {
    // Whether `Packing`'s box flashes on the canvas, and whether a subnet
    // place does.
    let flashes = |app: &mut App| {
        let mut boxes = app
            .world_mut()
            .query_filtered::<&GroupView, (With<GroupFlash>, Without<InPane>)>();
        let packing = boxes.iter(app.world()).any(|view| view.name == "Packing");
        let mut own = app
            .world_mut()
            .query_filtered::<(), (With<SubnetFlash>, Without<InPane>)>();
        (packing, own.iter(app.world()).count() > 0)
    };
    let clear = |app: &mut App| {
        let mut query = app
            .world_mut()
            .query_filtered::<Entity, Or<(With<GroupFlash>, With<SubnetFlash>)>>();
        let flashed: Vec<Entity> = query.iter(app.world()).collect();
        for entity in flashed {
            app.world_mut()
                .entity_mut(entity)
                .remove::<(GroupFlash, SubnetFlash)>();
        }
    };
    // The box's port, `Tray`, as the net around the box has it.
    let on_the_tray = |app: &mut App| read(app, |view| view.count(PlaceId::new(3)));
    for (start, expected) in [
        (GroupsAtStart::Closed, (true, false)),
        (GroupsAtStart::Open, (false, true)),
    ] {
        let mut app = spawn_net(runner, "groups", json!({}));
        app.insert_resource(start);
        if !live_or_skip(&mut app, "groups") {
            return;
        }
        wait_for(&mut app, "the net's view", |app| {
            app.world().resource::<ViewIndex>().groups.len() == 2
        });
        let mut step = step_over_the_pipe();
        step(&mut app);
        step(&mut app);
        wait_for(&mut app, "the letter on the box's tray", |app| {
            on_the_tray(app) == 1
        });
        clear(&mut app);
        app.world_mut().resource_mut::<Stepper>().request_step();
        wait_for(&mut app, "the flash for the sealing", |app| {
            flashes(app) != (false, false)
        });
        assert_eq!(flashes(&mut app), expected, "{start:?}");
        wait_for(&mut app, "the letter sealed", |app| {
            step_phase(app) == StepPhase::Ready && on_the_tray(app) == 0
        });
    }
}

/// One step over the pipe, waiting until the view has the firing.
fn step_over_the_pipe() -> impl FnMut(&mut App) {
    let mut fired = 0;
    move |app| {
        fired += 1;
        let fired = fired;
        step_until(app, "the step", move |app| {
            read(app, |view| view.fired_count()) == fired
        });
    }
}

/// The survey against the real process (protocol §11, transcript
/// `07_empty_place_edges.json`): `Price Order` surveys `Promotions`, read as
/// the core's kind, and the transcript's script, injected and stepped over
/// the pipe, leaves the shop's table after every step: an order priced with
/// no promotion running, nothing fireable without an order, and the survey
/// leaving `Promotions` as it was.
fn surveys_the_shop(runner: &Runner) {
    let mut app = spawn_net(runner, "shop", json!({}));
    if !live_or_skip(&mut app, "shop") || !shop_reduced(&mut app) {
        return;
    }
    the_shop_script(
        &mut app,
        inject_over_the_pipe(&SHOP_PLACES),
        step_over_the_pipe(),
        |app, what, holds| wait_for(app, what, holds),
    );
    assert_mirror_exact(&mut app);
}

/// The drain against the real process (protocol §11, transcript
/// `08_traffic_light.json`): `Go` drains `Waiting` and reads `Light`
/// through a snapshot, both read as the core's kinds, and the transcript's
/// script leaves every place, the light's colour among them, and what is
/// fireable as it pins them after every step: `Change` alone fireable
/// round the colours with nobody waiting and with two cars waiting at
/// amber and red, `Go` beside it once the light is green with cars
/// waiting, the drain taking both and then a third car alone, the light
/// left in place, id and all, and the light still cycling at the end.
fn drains_the_traffic_light(runner: &Runner) {
    let mut app = spawn_net(runner, "traffic-light", json!({}));
    if !live_or_skip(&mut app, "traffic-light") {
        return;
    }
    the_traffic_light_script(
        &mut app,
        inject_over_the_pipe(&TRAFFIC_LIGHT_PLACES),
        step_over_the_pipe(),
        |app, what, holds| wait_for(app, what, holds),
    );
    assert_mirror_exact(&mut app);
}

/// Whether the live traffic light declares its controls (protocol §5.1,
/// since 2026-10-16), which the presses expect. A runner from before says
/// so and `false` comes back.
fn declares_controls(app: &mut App) -> bool {
    if !read(app, |view| view.controls()).is_empty() {
        return true;
    }
    eprintln!(
        "skipping: the runner's traffic light declares no controls; rebuild it from \
         petritype-rs, or point PETRITYPE_PYTHON_RUNNER at petritype, at or after the \
         net-declared controls (2026-10-16)"
    );
    false
}

/// Presses `control` with `value` through `NetEvents::press`, as the legend
/// does, and waits for the process's answer.
#[track_caller]
fn press_over_the_pipe(app: &mut App, control: &'static str, value: ControlValue) -> PressAnswer {
    let at_once = app
        .world_mut()
        .run_system_once(move |mut net: NetEvents| net.press(control, value.clone()))
        .expect("the press runs");
    assert_eq!(at_once, None, "a remote net answers later");
    let started = Instant::now();
    loop {
        update(app);
        let answers = app
            .world_mut()
            .run_system_once(|mut net: NetEvents| net.press_answers())
            .expect("the answers are read");
        if let Some(answer) = answers.into_iter().next() {
            assert_eq!(answer.control, control);
            return answer;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "no answer to the press of {control}"
        );
        std::thread::sleep(NAP);
    }
}

/// The light's colour, as the view reads it from its one token.
fn light_colour(app: &mut App) -> Option<Color> {
    read(app, |view| {
        let token = *view.tokens(LIGHT).first()?;
        view.colour(LIGHT, token)
    })
}

/// The traffic light's controls against the real process (protocol §6.6,
/// the end of transcript `08_traffic_light.json`): both read as declared,
/// `Light` filled by its token, and the light's colour read from its
/// token; `change` fires `Change`, red to green, and the view follows;
/// `car` with nothing typed adds `Car 1`, and with `"Taxi"` adds `Taxi`;
/// `change` again, with both waiting at green, fires `Change` and not `Go`,
/// green to amber; a control the net does not declare is `unknown_control`,
/// and values of the wrong kind `invalid_params`, nothing run.
fn presses_the_traffic_light(runner: &Runner) {
    let mut app = spawn_net(runner, "traffic-light", json!({}));
    if !live_or_skip(&mut app, "traffic-light") || !declares_controls(&mut app) {
        return;
    }
    let controls = read(&mut app, |view| view.controls());
    let names: Vec<(&str, &str)> = controls
        .iter()
        .map(|c| (c.name.as_str(), c.label.as_str()))
        .collect();
    assert_eq!(names, [("car", "+ Car"), ("change", "Change")]);
    assert_eq!(
        (&controls[0].kind, controls[0].node, controls[0].action),
        (
            &ControlKind::Text {
                placeholder: Some("name".into())
            },
            Some(ControlNode::Place(WAITING)),
            Some(Action::Inject)
        )
    );
    assert_eq!(
        (&controls[1].kind, controls[1].node, controls[1].action),
        (
            &ControlKind::Button,
            Some(ControlNode::Transition(CHANGE)),
            Some(Action::Fire)
        )
    );
    assert_eq!(
        read(&mut app, |view| view.place_style(LIGHT)),
        Some(PlaceStyle::fill_token())
    );
    assert_eq!(read(&mut app, |view| view.place_style(WAITING)), None);
    let row = |app: &mut App, what: &str, expected: [&[&str]; 3]| {
        let expected: [Vec<String>; 3] =
            expected.map(|column| column.iter().map(|value| value.to_string()).collect());
        wait_for(app, what, |app| traffic_light_table(app) == expected);
    };
    row(&mut app, "the seed", [&["red"], &[], &[]]);
    assert_eq!(
        light_colour(&mut app),
        Some(Color::srgb_u8(0xff, 0x63, 0x47))
    );

    let pressed = |answer: PressAnswer| (answer.status, answer.reason);
    assert_eq!(
        pressed(press_over_the_pipe(&mut app, "change", ControlValue::None)),
        (PressStatus::Pressed, None)
    );
    row(&mut app, "Change pressed", [&["green"], &[], &[]]);
    assert_eq!(
        light_colour(&mut app),
        Some(Color::srgb_u8(0x32, 0xcd, 0x32))
    );

    assert_eq!(
        pressed(press_over_the_pipe(
            &mut app,
            "car",
            ControlValue::Text(String::new())
        )),
        (PressStatus::Pressed, None)
    );
    row(
        &mut app,
        "a car with no name",
        [&["green"], &["Car 1"], &[]],
    );
    assert_eq!(
        pressed(press_over_the_pipe(
            &mut app,
            "car",
            ControlValue::Text("Taxi".into())
        )),
        (PressStatus::Pressed, None)
    );
    row(&mut app, "the taxi", [&["green"], &["Car 1", "Taxi"], &[]]);
    wait_for(&mut app, "Go and Change fireable", |app| {
        read(app, |view| view.fireable()) == [GO, CHANGE]
    });

    // `change` fires Change, whatever the net's own choice would be.
    assert_eq!(
        pressed(press_over_the_pipe(&mut app, "change", ControlValue::None)),
        (PressStatus::Pressed, None)
    );
    row(
        &mut app,
        "Change pressed with two waiting",
        [&["amber"], &["Car 1", "Taxi"], &[]],
    );
    assert_eq!(
        light_colour(&mut app),
        Some(Color::srgb_u8(0xff, 0xa5, 0x00))
    );

    // Refused, and nothing run.
    let refused = |answer: PressAnswer| match answer.status {
        PressStatus::Error(code) => code,
        other => panic!("not refused: {other:?} {:?}", answer.reason),
    };
    assert_eq!(
        refused(press_over_the_pipe(&mut app, "nope", ControlValue::None)),
        "unknown_control"
    );
    assert_eq!(
        refused(press_over_the_pipe(
            &mut app,
            "car",
            ControlValue::Number(7.0)
        )),
        "invalid_params"
    );
    assert_eq!(
        refused(press_over_the_pipe(
            &mut app,
            "change",
            ControlValue::Bool(true)
        )),
        "invalid_params"
    );
    assert_eq!(
        traffic_light_table(&mut app),
        [
            vec!["amber".to_string()],
            vec!["Car 1".to_string(), "Taxi".to_string()],
            vec![]
        ]
    );
    assert_mirror_exact(&mut app);
}

/// A second level against the real process: into the bus's cabin, then
/// into a token of the cabin that holds a net, if any does. As `transit`
/// is built (petritype-rs `79a7778`) no cabin place is nested: it says so,
/// and the depth is tested headless (`tests/nested.rs`).
fn descends_a_second_level_where_a_cabin_holds_a_net(runner: &Runner) {
    let mut app = spawn_net(runner, "transit", json!({}));
    wait_live(&mut app);
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(depot, bus)
    );
    wait_for(&mut app, "the cabin", |app| {
        phase(app) == Phase::Live && remote(app).net_name() == Some("cabin")
    });
    let holder = app
        .world_mut()
        .run_system_once(|net: NetReader| {
            let view = net.view();
            view.places()
                .into_iter()
                .filter(|place| place.nested)
                .find_map(|place| {
                    view.tokens(place.id)
                        .into_iter()
                        .find(|&token| view.inner_count(place.id, token).is_some())
                        .map(|token| (place.id, token))
                })
        })
        .expect("the reader runs");
    let Some((place, token)) = holder else {
        eprintln!("no token of transit's cabins holds a net: the second level is tested headless");
        return;
    };
    assert!(
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .descend(place, token)
    );
    wait_for(&mut app, "the second level", |app| {
        phase(app) == Phase::Live
            && remote(app)
                .breadcrumb()
                .is_some_and(|crumb| crumb.matches(" > ").count() == 2)
    });
    assert_mirror_exact(&mut app);
}

// ----- no runner needed ----------------------------------------------------------------

#[test]
fn a_program_that_does_not_exist_is_an_error() {
    let spawned = RemoteNet::spawn(
        Command::new("/definitely/not/a/program"),
        Some(NET),
        json!({}),
    );
    assert!(spawned.is_err());
}

#[cfg(unix)]
#[test]
fn a_process_that_exits_at_once_closes_the_connection() {
    let remote = RemoteNet::spawn(Command::new("true"), None, json!({})).expect("`true` starts");
    let mut app = headless(remote);
    app.insert_resource(TimeUpdateStrategy::Automatic);
    // A few updates, as a rule; the bound is generous because a process
    // another test spawns at the same moment can briefly hold this one's
    // pipes open (see the end of the file).
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        update(&mut app);
        if matches!(phase(&app), Phase::Closed(_)) {
            break;
        }
        std::thread::sleep(NAP);
    }
    let Phase::Closed(reason) = phase(&app) else {
        panic!("still {:?}", phase(&app));
    };
    eprintln!("`true` closed the connection: {reason}");
}

#[cfg(unix)]
#[test]
fn a_child_transport_echoes_through_cat_and_drops_promptly() {
    let mut transport = ChildTransport::spawn(Command::new("cat")).expect("`cat` starts");
    transport.send("{\"hello\": 1}").expect("`cat` reads");
    let started = Instant::now();
    let mut lines = Vec::new();
    while lines.is_empty() && started.elapsed() < Duration::from_secs(10) {
        lines = transport.receive().expect("`cat` is still there");
        std::thread::sleep(NAP);
    }
    assert_eq!(lines, ["{\"hello\": 1}"]);
    assert!(transport.stderr().is_empty());
    let dropping = Instant::now();
    drop(transport);
    // `cat` exits on end of file, and at worst it is killed when the two
    // seconds' grace is up: either way the drop does not hang.
    assert!(dropping.elapsed() < Duration::from_secs(3));
}

#[cfg(unix)]
#[test]
fn lines_written_before_an_exit_are_not_lost() {
    let mut command = Command::new("sh");
    command.args(["-c", "echo one; echo two >&2; echo; echo three; exit 3"]);
    let mut transport = ChildTransport::spawn(command).expect("`sh` starts");
    let started = Instant::now();
    let mut lines = Vec::new();
    let error = loop {
        match transport.receive() {
            Ok(more) => lines.extend(more),
            Err(error) => break error,
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no end of file"
        );
        std::thread::sleep(NAP);
    };
    assert_eq!(lines, ["one", "three"], "every line, and no empty one");
    assert!(error.0.starts_with("the net process"), "{error}");
    assert_eq!(transport.receive(), Err(error), "it keeps failing");
    let mut stderr = transport.stderr();
    while stderr.is_empty() && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(NAP);
        stderr = transport.stderr();
    }
    assert_eq!(stderr, ["two"]);
    // That a `send` now fails is not asserted: it once succeeded, most
    // likely because on macOS a pipe is made close-on-exec only after it is
    // made, so a process another test spawned at that moment inherited the
    // read end of this one's stdin and kept it open.
}
