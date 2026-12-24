//! A net in process whose landing fails a key does not stop the viewer: a
//! key read from a net its token carries is worked out again as that net
//! changes, and the library tells one that fails by a panic, the change
//! standing. Whatever call of the viewer's lands it, the failure is said as
//! a refusal is and the net goes on. So does a try due that no executor
//! takes, which the catch-up is refused.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime};

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::{IntoSystem, Messages, System, World};
use petritype::control::{Control, Value};
use petritype::{Clock, Lent, Loan, ManualTime, Net, NetBuilder, Stepping, TakeArc, TransitionId};

use crate::gate::{Gate, TaskQueue};
use crate::mirror::NetRes;
use crate::reader::{NetEvents, PressStatus};
use crate::reset::{NetFactory, ResetNet, reset_net};
use crate::run::{
    ClockSleep, Executor, Generation, HeldFailures, Launches, RunMode, Stepper, activate, catch_up,
};
use crate::view::ViewIndex;
use crate::viewer_log::ViewerLog;

/// How long a test waits for a function to return before it fails.
const PATIENCE: Duration = Duration::from_secs(20);

/// What the viewer says of the key: the library's words.
const SAID: &str = "a tank below empty";

/// `Tanks`, whose token carries a tank, a passive net keyed by its level,
/// a key that fails below empty; the tank's `Drain` takes its level at
/// `gate` and puts one ten lower. Beside it `Ring` takes a bell, inline,
/// which the control `ring` fires; and where there is a `form`, `Sign`
/// takes it, waiting for its launch.
fn yard(gate: &Gate, form: bool) -> Net {
    yard_stepping(gate, form, Stepping::Passive, false)
}

/// [`yard`], its tank's `Drain` fired by `stepping`, and run within its
/// launch where it is `inline`.
fn yard_stepping(gate: &Gate, form: bool, stepping: Stepping, inline: bool) -> Net {
    let gate = gate.clone();
    let mut inner = NetBuilder::new();
    let level = inner.place::<i64>("Level");
    inner.seed(level, [1]);
    let mut drain = inner.transition(
        "Drain",
        (TakeArc::new(level).named("level"),),
        (level.named("left"),),
        move |level: Lent<i64>| {
            gate.wait();
            (*level - 10,)
        },
    );
    if inline {
        drain.inline();
    }
    let tank = inner.build().expect("a tank");
    let mut b = NetBuilder::new();
    b.resettable();
    let tanks = b.place_nested::<Net>("Tanks");
    b.stepping(tanks, stepping);
    b.key(tanks, "level", move |tank: &Net| {
        let total: i64 = tank
            .tokens(level.id())
            .map(|(id, _)| *tank.token::<i64>(level.id(), id).expect("a level"))
            .sum();
        assert!(total >= 0, "{SAID}");
        total
    });
    b.seed(tanks, [tank]);
    let bells = b.place::<u32>("Bells");
    b.seed(bells, [1]);
    let ring = b
        .transition(
            "Ring",
            (TakeArc::new(bells).named("bell"),),
            (),
            |_: Lent<u32>| (),
        )
        .inline()
        .id();
    b.control(Control::fire("ring", "Ring", ring));
    if form {
        let forms = b.place::<u32>("Forms");
        b.seed(forms, [1]);
        b.transition(
            "Sign",
            (TakeArc::new(forms).named("form"),),
            (),
            |_: Lent<u32>| (),
        )
        .inline()
        .waits_for_launch();
    }
    b.build().expect("the yard builds")
}

/// A [`yard`] whose tank's `Drain` has returned and not landed, so that
/// the next call that lands it fails the key; `Sign` reserved before where
/// there is a `form`.
fn drained(form: bool) -> Net {
    let gate = Gate::default();
    let mut net = yard(&gate, form);
    if form {
        let sign = net.transition_named("Sign").expect("Sign");
        net.fire(sign).expect("Sign is reserved").expect("named");
    }
    let (returned, heard) = mpsc::channel();
    net.wake_on_return(move || {
        let _ = returned.send(());
    });
    in_tank(&mut net, |tank| {
        let drain = tank.transition_named("Drain").expect("Drain");
        tank.fire(drain).expect("Drain launches").expect("named");
    });
    gate.open();
    heard.recv_timeout(PATIENCE).expect("Drain returns");
    net
}

fn in_tank<R>(net: &mut Net, f: impl FnOnce(&mut Net) -> R) -> R {
    let tanks = net.place_named("Tanks").expect("Tanks");
    let token = net.tokens(tanks).next().expect("a tank").0;
    net.nested_scope(tanks, token, |nets| f(&mut *nets[0].1))
        .expect("the tank")
}

/// The level of the yard's tank.
fn level(net: &Net) -> i64 {
    let tanks = net.place_named("Tanks").expect("Tanks");
    let token = net.tokens(tanks).next().expect("a tank").0;
    let tank = net.nested(tanks, token).expect("its net")[0].1;
    let level = tank.place_named("Level").expect("Level");
    let id = tank.tokens(level).next().expect("a level").0;
    *tank.token::<i64>(level, id).expect("an amount")
}

/// How many bells wait at `Ring`.
fn bells(net: &Net) -> usize {
    net.count(net.place_named("Bells").expect("Bells"))
}

/// The world the app holds `net` in, in `mode`.
fn world(net: Net, mode: RunMode) -> World {
    let mut world = World::new();
    world.insert_resource(mode);
    world.insert_resource(Executor::Threads);
    world.insert_resource(NetRes(net));
    world.init_resource::<Launches>();
    world.init_resource::<ViewerLog>();
    world.init_resource::<HeldFailures>();
    world.init_resource::<ClockSleep>();
    world
}

fn net(world: &World) -> &Net {
    &world.resource::<NetRes>().0
}

/// What the status line says of the last refusal.
fn note(world: &World) -> Option<String> {
    let notes = world.resource::<ViewerLog>();
    notes.refusal().map(str::to_string)
}

/// The line the status line composes of the tank's key that failed.
const LINE: &str = "key level of token 0 at Tanks failed";

/// What the status line says of the last refusal, and on its hover.
fn said(world: &World) -> (String, String) {
    let notes = world.resource::<ViewerLog>();
    let said = notes.refusal_said().expect("something is said");
    (
        said.line.text(),
        said.sentence.clone().expect("the library's words"),
    )
}

/// The catch-up of a frame lands the drain: the level stands below empty,
/// the key's failure is said and Activate stops, as the library's run
/// stops; the next frames have nothing to say, and the net fires.
#[test]
fn a_catch_up_whose_landing_fails_a_key_says_so_and_stops_the_mode() {
    let mut world = world(drained(false), RunMode::Activate);
    world
        .run_system_once(catch_up)
        .expect("the catch-up does not stop the viewer");
    assert_eq!(level(net(&world)), -9, "the landing stands");
    assert_eq!(*world.resource::<RunMode>(), RunMode::Idle);
    let (line, words) = said(&world);
    assert_eq!(line, LINE);
    assert!(words.contains(SAID) && words.contains("Tanks"), "{words}");

    world.insert_resource(ViewerLog::default());
    world.run_system_once(catch_up).expect("the next frame");
    assert_eq!(note(&world), None, "told once");
    *world.resource_mut::<RunMode>() = RunMode::Activate;
    world.run_system_once(activate).expect("Activate runs");
    assert_eq!(bells(net(&world)), 0, "the net fires");
}

/// A launching call lands what has returned first: Activate's meets the
/// key's failure with its own firing launched, and says it the same.
#[test]
fn a_launch_that_lands_a_failing_key_says_so_and_stands() {
    let mut world = world(drained(false), RunMode::Activate);
    world.run_system_once(activate).expect("Activate runs");
    assert_eq!((level(net(&world)), bells(net(&world))), (-9, 0));
    assert_eq!(*world.resource::<RunMode>(), RunMode::Idle);
    let (line, words) = said(&world);
    assert_eq!(line, LINE);
    assert!(words.contains(SAID), "{words}");
}

/// A press that lands it is answered `key_failed`, its firing standing,
/// and so is the inspector's launch.
#[test]
fn a_press_or_an_inspectors_launch_that_lands_a_failing_key_is_answered_key_failed() {
    let mut world = world(drained(false), RunMode::Idle);
    let answer = world
        .run_system_once(|mut net: NetEvents| net.press("ring", Value::None))
        .expect("the press runs")
        .expect("answered at once");
    assert_eq!(answer.status, PressStatus::Error("key_failed".to_string()));
    let line = answer.line.as_ref().map(crate::marked::Marked::text);
    assert_eq!(line.as_deref(), Some(LINE));
    assert!(
        answer.reason.is_some_and(|reason| reason.contains(SAID)),
        "in the library's words"
    );
    assert_eq!((level(net(&world)), bells(net(&world))), (-9, 0));

    let waiting = drained(true);
    let sign = waiting.transition_named("Sign").expect("Sign");
    let mut world = self::world(waiting, RunMode::Idle);
    let refused = launch(&mut world, sign).expect("the key's failure");
    assert_eq!(refused.code, "key_failed");
    let line = refused.line.as_ref().map(crate::marked::Marked::text);
    assert_eq!(line.as_deref(), Some(LINE));
    assert!(refused.message.contains(SAID), "{}", refused.message);
    assert_eq!(net(&world).firings_reserved().len(), 0, "launched");
}

/// The same key's failure is said in the same line whether the net is in
/// process or served by the Rust runner, whose answer names the key: as the
/// answer to a Fire that lands `Drain`, and to the inspector's launch of
/// `Sign`, which lands it first; a running net stops on it, and the log
/// names the key.
#[test]
fn a_key_that_fails_is_said_alike_in_process_and_from_the_runner() {
    use crate::remote::testing::live_carrying;
    use crate::remote::{Outcome, RemoteNet};
    use serde_json::json;
    let quick = || yard_stepping(&Gate::opened(), false, Stepping::InnerFirst, true);
    let mut world = world(quick(), RunMode::Idle);
    let fired = crate::run::without_panic(|| world.resource_mut::<NetRes>().0.fire(None));
    let Ok(Err(error)) = fired else {
        panic!("the key fails: {fired:?}");
    };
    let here = crate::marked::refusal_said(net(&world), net(&world), &error);
    assert_eq!(here.line.text(), LINE);

    let live = || {
        let build = move |_: &petritype_runner::Params| Ok(quick());
        live_carrying(vec![petritype_runner::NetEntry::new("yard", build)], "yard")
    };
    let outcomes = |remote: &mut RemoteNet, method: &str| {
        remote.request(method, json!({})).expect("sent");
        for _ in 0..3 {
            remote.pump();
        }
        remote.take_outcomes(|_| true)
    };
    let mut remote = live();
    let answered = outcomes(&mut remote, "fire");
    let [Outcome::LaunchError(error)] = answered.as_slice() else {
        panic!("{answered:?}");
    };
    assert_eq!(error.code, "key_failed");
    let line = crate::marked::error_line(error).expect("its fields read");
    assert_eq!(line, here.line, "the same line, marked alike");
    assert!(error.message.contains(SAID), "{error}");

    let stopped = outcomes(&mut live(), "start");
    let [Outcome::ExecutionStopped { reason, .. }] = stopped.as_slice() else {
        panic!("{stopped:?}");
    };
    assert!(
        reason.starts_with(&format!("key_failed: {LINE}: ")) && reason.contains(SAID),
        "{reason}"
    );
}

fn launch(world: &mut World, transition: TransitionId) -> Option<crate::reader::LaunchRefused> {
    world
        .run_system_once(move |mut net: NetEvents| net.launch(None, transition))
        .expect("the launch runs")
}

/// A reset lands what has returned before it cancels: the key's failure
/// goes with the old net, and the new one stands in its place.
#[test]
fn a_reset_that_lands_a_failing_key_replaces_the_net() {
    let mut world = world(drained(false), RunMode::Activate);
    let old = net(&world).id();
    world.insert_resource(NetFactory::new(|| {
        Ok::<_, petritype::BuildError>(yard(&Gate::opened(), false))
    }));
    world.init_resource::<Stepper>();
    world.init_resource::<Generation>();
    world.init_resource::<ViewIndex>();
    world.init_resource::<Messages<ResetNet>>();
    world.write_message(ResetNet);
    world
        .run_system_once(reset_net)
        .expect("the reset does not stop the viewer");
    assert_ne!(net(&world).id(), old, "the new net");
    assert_eq!(level(net(&world)), 1, "at its start");
    assert_eq!(world.resource::<Generation>().current(), 1);
}

/// An async function's second try falls due with no executor to take it:
/// the catch-up is refused in every frame, said once while the words stay,
/// and again where a mode is asked for, which it stops; once the executor
/// takes tasks the try launches, and nothing is said.
#[test]
fn a_due_try_no_executor_takes_is_said_once_and_stays_due() {
    let tasks = TaskQueue::default();
    let shut = Arc::new(AtomicBool::new(false));
    let start = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let hand = ManualTime::new(start);
    let mut b = NetBuilder::new();
    b.clock(Clock::simulated(start).rate(1.0).source(hand.clone()));
    let jobs = b.place::<u32>("Jobs");
    b.seed(jobs, [1]);
    let ask = b
        .transition_async(
            "Ask",
            (TakeArc::new(jobs).named("job"),),
            (),
            |_: Loan<u32>| async { Err::<(), _>(std::io::Error::other("no answer")) },
        )
        .tries(3)
        .id();
    let mut asking = b.build().expect("the net builds");
    asking
        .set_spawner(tasks.spawner_unless(&shut))
        .expect("the outermost net");
    asking.fire(ask).expect("Ask launches").expect("named");
    let mut world = world(asking, RunMode::Idle);
    let mut catch_up = IntoSystem::into_system(catch_up);
    catch_up.initialize(&mut world);
    let mut frame = |world: &mut World| {
        world.insert_resource(ViewerLog::default());
        catch_up.run((), world).expect("the catch-up runs");
        note(world)
    };
    assert_eq!(tasks.run(), 1, "its first try");
    assert_eq!(frame(&mut world), None);
    assert_eq!(net(&world).firings_between_tries().len(), 1);

    shut.store(true, Ordering::SeqCst);
    hand.move_on(Duration::from_secs(1));
    let said = frame(&mut world).expect("the refusal is said");
    assert!(
        said.contains("Ask") && said.contains("no executor took"),
        "{said}"
    );
    assert_eq!(frame(&mut world), None, "said once");
    assert_eq!(net(&world).firings_between_tries().len(), 1, "still due");
    *world.resource_mut::<RunMode>() = RunMode::RepeatFire;
    assert_eq!(
        frame(&mut world),
        Some(said),
        "a mode asked for is told why"
    );
    assert_eq!(*world.resource::<RunMode>(), RunMode::Idle);

    shut.store(false, Ordering::SeqCst);
    assert_eq!(frame(&mut world), None);
    assert_eq!(tasks.run(), 1, "its second try");
}
