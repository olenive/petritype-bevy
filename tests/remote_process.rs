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
//! binary carries: a bus's badge, and descending into its cabin and back.
//! Another runs only under the Rust runner too, on `wildlife`: the token
//! filter's `Mammal` tab, and a migration while it stands; it skips with a
//! message when the example binary predates the keys and has no
//! `wildlife`. The tests at the end need no runner.

mod common;

use std::process::Command;
use std::time::Instant;

use common::*;
use petritype_bevy::{
    ChildTransport, FilteredOut, HiddenTokens, ResetNet, RunMode, StepPhase, Stepper, TokenFilter,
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

/// Transcript 05's opening over `transit`, then the viewer's part: the
/// holds disabled, three boardings counted on the bus's badge, a descent
/// into its cabin by the nested id the mirror holds, a step that fires
/// `Sit` inside (a token from `Door` to `Seats`), the way back up, and one
/// more step inside that leaves the badge at three.
fn descends_into_a_cabin_and_back(runner: &Runner) {
    const HOLDS: [&str; 9] = [
        "Alight Depot",
        "Alight Central",
        "Alight Harbour",
        "Alight Airport",
        "Depart Depot",
        "Depart Central",
        "Depart Harbour",
        "Depart Airport",
        "Arrive",
    ];
    let mut app = spawn_net(runner, "transit", json!({}));
    wait_live(&mut app);
    for transition in HOLDS {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request("disable", json!({ "transition": transition }))
            .expect("the request is sent");
    }
    wait_for(&mut app, "the holds", |app| {
        read(app, |view| {
            view.transitions().iter().filter(|t| !t.enabled).count()
        }) == HOLDS.len()
    });
    let depot = place_named(&mut app, "Depot");
    let bus = listed(&mut app, depot)[0];
    assert_eq!(inner_count(&mut app, depot, bus), Some(0), "an empty cabin");
    for aboard in 1..=3 {
        step_until(&mut app, "a boarding", move |app| {
            inner_count(app, depot, bus) == Some(aboard)
        });
    }
    let shown = token_view(&mut app, bus).expect("the bus has an entity");
    assert_eq!(shown.inner_count, Some(3), "the badge says three aboard");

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
    assert_eq!(
        (count_in(&mut app, door), count_in(&mut app, seats)),
        (3, 0)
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
    assert_eq!(inner_count(&mut app, depot, bus), Some(3));
    assert_eq!(
        token_view(&mut app, bus).and_then(|view| view.inner_count),
        Some(3)
    );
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
/// real process: the `Mammal` tab shows fox, zebra and hare only, the counts
/// read `matching / count`, the banner's count is the five hidden, and with
/// `season` set to `Autumn` a step migrates the robin while the filter
/// stands, the robin hidden throughout.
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
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.set_tabs(Some("class".into()));
        filter.select_tab(Some("Mammal".into()));
    }
    update(&mut app);
    let mammals: Vec<(String, String)> = [
        ("Forest", "Fox"),
        ("Savanna", "Zebra"),
        ("Tundra", "Arctic Hare"),
        ("Tundra", "Fox"),
    ]
    .map(|(place, species)| (place.to_string(), species.to_string()))
    .to_vec();
    assert_eq!(drawn_species(&mut app), mammals);
    for (place, counts) in [
        ("Forest", (1, 2)),
        ("Wetland", (0, 2)),
        ("Savanna", (1, 2)),
        ("Reef", (0, 1)),
        ("Tundra", (2, 2)),
        ("Migrating", (0, 0)),
    ] {
        assert_eq!(matching_of(&mut app, place), counts, "{place}");
    }
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 5);

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("set_param", json!({"param": "season", "value": "Autumn"}))
        .expect("the request is sent");
    let migrating = place_named(&mut app, "Migrating");
    step_until(&mut app, "the robin to migrate", move |app| {
        count_in(app, migrating) == 1
    });
    assert_eq!(drawn_species(&mut app), mammals, "the filter stands");
    assert_eq!(matching_of(&mut app, "Forest"), (1, 1));
    assert_eq!(matching_of(&mut app, "Migrating"), (0, 1));
    assert_eq!(app.world().resource::<HiddenTokens>().total(), 5);
    assert_eq!(
        app.world().resource::<TokenFilter>().tab,
        Some("Mammal".into())
    );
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
