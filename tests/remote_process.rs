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
//! The tests at the end need no runner.

mod common;

use std::process::Command;
use std::time::Instant;

use common::*;
use petritype_bevy::{ChildTransport, ResetNet, RunMode, StepPhase, Stepper};

const DISPATCHED: PlaceId = PlaceId::new(3);
/// How long any one wait may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(60);
/// The sleep between two updates: the process runs while the app waits.
const NAP: Duration = Duration::from_millis(5);
/// Where the Rust runner's example binary is when it has been built.
const RUST_RUNNER: &str = "../petritype-rs/target/debug/examples/parcel_runner";
/// The net both runners carry.
const NET: &str = "parcel-distribution";

// ----- the runners -----------------------------------------------------------------

/// A runner's command line and the runtime it reports.
#[derive(Debug, Clone)]
struct Runner {
    runtime: &'static str,
    argv: Vec<String>,
}

impl Runner {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.argv[0]);
        command.args(&self.argv[1..]);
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
    })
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
    let remote = RemoteNet::spawn(runner.command(), Some(NET), json!({}))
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
