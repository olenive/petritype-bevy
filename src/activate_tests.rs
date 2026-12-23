//! Activate on a net in process does what the library's run does on a
//! clock that moves (DESIGN §3.20): it sleeps where a run sleeps, until what
//! is first due, and there carries on as a run does, acting on what the
//! landing or the failure enables, or stopping where the failure ends a
//! run. Each net goes by a clock whose source of real time the test moves
//! by hand, and each frame is the app's catch-up and then Activate; the
//! library's own run of a twin, on a clock that stands still given an
//! instant to run until past it, ends with the same marking. No test
//! sleeps: a wait for a function's return is heard, and bounded.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::World;
use petritype::drivers::{self, DriverError, Limits, Mode};
use petritype::{
    Clock, FailureKind, Firing, Lent, ManualTime, Net, NetBuilder, Stepping, TakeArc, Timing,
};

use crate::gate::Gate;
use crate::mirror::NetRes;
use crate::pane::OuterNotes;
use crate::run::{ClockSleep, Executor, HeldFailures, Launches, RunMode, activate, catch_up};

/// How long a test waits for a function to return before it fails.
const PATIENCE: Duration = Duration::from_secs(20);

/// 2027-01-15T08:00:00Z.
fn nine() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// A world holding a net in process under Activate, as the app holds it.
struct Driven(World);

impl Driven {
    fn new(net: Net, executor: Executor) -> Self {
        let mut world = World::new();
        world.insert_resource(RunMode::Activate);
        world.insert_resource(executor);
        world.insert_resource(NetRes(net));
        world.init_resource::<Launches>();
        world.init_resource::<OuterNotes>();
        world.init_resource::<HeldFailures>();
        world.init_resource::<ClockSleep>();
        Driven(world)
    }

    /// One frame, in the app's order: the catch-up, then Activate. The
    /// mode after it, and whether Activate sleeps for the clock.
    fn frame(&mut self) -> (RunMode, bool) {
        self.0.run_system_once(catch_up).expect("the catch-up runs");
        self.0.run_system_once(activate).expect("Activate runs");
        (
            *self.0.resource::<RunMode>(),
            self.0.resource::<ClockSleep>().0,
        )
    }

    /// Frames until Activate rests, asleep or idle, eight at most: the
    /// mode then, and whether it sleeps.
    #[track_caller]
    fn settle(&mut self) -> (RunMode, bool) {
        for _ in 0..8 {
            let rested = self.frame();
            if rested != (RunMode::Activate, false) {
                return rested;
            }
        }
        panic!("Activate rests within eight frames");
    }

    fn net(&self) -> &Net {
        &self.0.resource::<NetRes>().0
    }
}

/// Where the till is in the net run.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Within {
    /// The till is the net run.
    Itself,
    /// The subnet of `Desk`, a passive subnet place, whose ports `Orders`
    /// and `Paid` the net around takes from.
    PassiveSubnet,
    /// The net of the token in `Tills`, a passive place.
    PassivePlace,
}

/// What is left of the till's firing of `Charge`, between tries.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Left {
    /// Its next try, a second on, the wait between tries the default.
    Try,
    /// Its net-time deadline, a second on, before its next try ten on.
    Deadline,
    /// As [`Deadline`](Left::Deadline), `Charge` switched off when a
    /// firing of it fails.
    DeadlineSwitchingOff,
    /// As [`Deadline`](Left::Deadline), `Charge` switched off by hand.
    SwitchedOff,
}

/// The till: `Charge` takes the one order in `Orders` and puts it in
/// `Paid`, both ports, with two tries, the first declined. Inline, unless
/// `gate`, which its later calls wait at, on threads of their own.
fn till(left: Left, gate: Option<Gate>) -> Net {
    let mut b = NetBuilder::new();
    b.clock(Clock::simulated(nine()));
    let orders = b.place::<u32>("Orders");
    let paid = b.place::<u32>("Paid");
    b.port(orders);
    b.port(paid);
    b.seed(orders, [1]);
    let calls = AtomicU32::new(0);
    let waits = gate.clone();
    let mut charge = b.transition(
        "Charge",
        (TakeArc::new(orders).named("order"),),
        (paid.named("paid"),),
        move |order: Lent<u32>| -> Result<(u32,), std::io::Error> {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(std::io::Error::other("declined"));
            }
            if let Some(gate) = &waits {
                gate.wait();
            }
            Ok((*order,))
        },
    );
    charge.tries(2);
    if gate.is_none() {
        charge.inline();
    }
    if left != Left::Try {
        charge
            .wait_between_tries(Timing::after(secs(10)))
            .net_time_deadline(Timing::after(secs(1)));
    }
    if left == Left::DeadlineSwitchingOff {
        charge.switched_off_when_failed(true);
    }
    b.build().expect("the till builds")
}

/// The net run, on `clock`, with the till where `within` says. Around a
/// till in `Desk`, `Collect` takes what is `Paid` there into `Banked`, and
/// `Refund` what is back in its `Orders` into `Refunded`, both inline.
fn shop(within: Within, clock: Clock, till: Net) -> Net {
    if within == Within::Itself {
        let mut till = till;
        till.set_clock(clock).expect("the till's clock");
        return till;
    }
    let mut b = NetBuilder::new();
    b.clock(clock);
    if within == Within::PassivePlace {
        let tills = b.place_nested::<Net>("Tills");
        b.stepping(tills, Stepping::Passive);
        b.seed(tills, [till]);
        return b.build().expect("the shop builds");
    }
    let desk = b.subnet_place("Desk", till);
    b.stepping(desk, Stepping::Passive);
    let paid = b.port_of::<u32>(desk, "Paid");
    let orders = b.port_of::<u32>(desk, "Orders");
    let banked = b.place::<u32>("Banked");
    let refunded = b.place::<u32>("Refunded");
    b.transition(
        "Collect",
        (TakeArc::new(paid).named("paid"),),
        (banked.named("banked").passing_on("paid"),),
        |paid: Lent<u32>| (paid.pass_on(),),
    )
    .inline();
    b.transition(
        "Refund",
        (TakeArc::new(orders).named("order"),),
        (refunded.named("refunded").passing_on("order"),),
        |order: Lent<u32>| (order.pass_on(),),
    )
    .inline();
    b.build().expect("the shop builds")
}

/// `f` with the till of a [`shop`], `within` the net run.
fn in_till<R>(net: &mut Net, within: Within, f: impl FnOnce(&mut Net) -> R) -> R {
    match within {
        Within::Itself => f(net),
        Within::PassiveSubnet => {
            let desk = net.place_named("Desk").expect("Desk");
            net.subnet_scope(desk, f).expect("Desk's subnet")
        }
        Within::PassivePlace => {
            let tills = net.place_named("Tills").expect("Tills");
            let token = net.tokens(tills).next().expect("a till").0;
            net.nested_scope(tills, token, |nets| f(&mut *nets[0].1))
                .expect("the till's net")
        }
    }
}

/// A [`shop`] on `clock` whose till's `Charge`, inline, has failed its
/// first try at nine and has `left` left, with the firing.
fn left_till(within: Within, clock: Clock, left: Left) -> (Net, Firing) {
    let mut net = shop(within, clock, till(left, None));
    let firing = in_till(&mut net, within, |till| {
        let charge = till.transition_named("Charge").expect("Charge");
        let firing = till.fire(charge).expect("Charge fires").expect("named");
        if left == Left::SwitchedOff {
            till.switch_off(charge).expect("switched off");
        }
        firing
    });
    assert!(firing.is_between_tries(), "{within:?}, {left:?}");
    (net, firing)
}

/// What a [`shop`] shows once a run of it has ended.
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    /// The till's `Charge`: landed, failed, and whether it is switched on.
    charge: (u64, u64, bool),
    /// How many tokens each place holds, the net around the till's first.
    places: Vec<(String, usize)>,
}

impl Shown {
    fn of(net: &mut Net, within: Within) -> Self {
        let counts = |net: &Net| -> Vec<(String, usize)> {
            net.places()
                .map(|(place, info)| (info.name.to_string(), net.count(place)))
                .collect()
        };
        let mut places = if within == Within::Itself {
            Vec::new()
        } else {
            counts(net)
        };
        let charge = in_till(net, within, |till| {
            places.extend(counts(till));
            let charge = till.transition_named("Charge").expect("Charge");
            let counted = till.transition_counts(charge);
            (counted.landed, counted.failed, till.is_switched_on(charge))
        });
        Shown { charge, places }
    }

    /// How many tokens the first place named `name` holds, if there is one.
    fn count(&self, name: &str) -> Option<usize> {
        self.places
            .iter()
            .find(|(place, _)| place == name)
            .map(|(_, count)| *count)
    }
}

/// How the library's run of a [`left_till`], on a clock that stands still
/// at nine given until nine and two seconds, ends: at rest, or on the
/// failure of a firing, of that kind; and what the net shows then.
fn as_a_run_ends(within: Within, left: Left) -> (Option<FailureKind>, Shown) {
    let (mut twin, _) = left_till(within, Clock::simulated(nine()), left);
    let limits = Limits {
        until: Some(nine() + secs(2)),
        ..Limits::default()
    };
    let ended = match drivers::run(&mut twin, Mode::Concurrent, limits) {
        Ok(summary) => {
            assert!(summary.quiesced, "{within:?}, {left:?}: {summary:?}");
            None
        }
        Err(DriverError::FiringFailed { error, .. }) => Some(error.kind),
        Err(other) => panic!("{within:?}, {left:?}: {other}"),
    };
    (ended, Shown::of(&mut twin, within))
}

/// A try due later, the deadline of a firing between tries, and a firing
/// between tries whose transition is switched off and has a deadline, in
/// the net itself or in a passive place's net, which no step enters: on a
/// clock that moves, Activate sleeps until that instant, as a run does,
/// the frame loop waking then (`next_due`). There the catch-up launches
/// the try, which lands, or fails the firing, and Activate does what a run
/// does: it fires what the landing or the failure enables, `Collect` or
/// `Refund` around a till in a subnet, and rests; but a failure that does
/// not switch its transition off stops it, as it ends a run, `Refund` left
/// unfired. The library's run of a twin ends the same.
#[test]
fn activate_sleeps_for_a_firing_between_tries_and_carries_on_there_as_a_run_does() {
    use Within::{Itself, PassivePlace, PassiveSubnet};
    let cases = [
        (PassiveSubnet, Left::Try),
        (PassivePlace, Left::Try),
        (PassiveSubnet, Left::Deadline),
        (PassivePlace, Left::Deadline),
        (PassiveSubnet, Left::DeadlineSwitchingOff),
        (Itself, Left::SwitchedOff),
        (PassiveSubnet, Left::SwitchedOff),
    ];
    for (within, left) in cases {
        let case = format!("{within:?}, {left:?}");
        let hand = ManualTime::new(nine());
        let moving = Clock::simulated(nine()).rate(1.0).source(hand.clone());
        let (net, firing) = left_till(within, moving, left);
        let waiting = net.waiting();
        assert!(
            matches!(waiting, Some(petritype::Waiting::Clock(_))),
            "{case}: {waiting:?}"
        );
        assert_eq!(net.next_due(), Some(nine() + secs(1)), "{case}: the wake");
        let mut driven = Driven::new(net, Executor::Blocking);
        assert_eq!(driven.frame(), (RunMode::Activate, true), "{case}: asleep");
        assert_eq!(driven.frame(), (RunMode::Activate, true), "{case}: still");
        assert!(firing.is_between_tries(), "{case}: nothing done early");

        hand.move_on(secs(1));
        assert_eq!(driven.settle(), (RunMode::Idle, false), "{case}: at rest");
        let failed = match left {
            Left::Try => {
                assert!(
                    firing.outcome().is_some_and(petritype::Outcome::landed),
                    "{case}: the try landed"
                );
                None
            }
            _ => {
                let kind = firing
                    .outcome()
                    .and_then(|outcome| outcome.failure())
                    .map(|failed| failed.kind);
                assert_eq!(kind, Some(FailureKind::DeadlinePassed), "{case}");
                (left != Left::DeadlineSwitchingOff).then_some(FailureKind::DeadlinePassed)
            }
        };
        let mut net = driven.0.remove_resource::<NetRes>().expect("the net").0;
        let shown = Shown::of(&mut net, within);
        assert_eq!(
            (failed, shown.clone()),
            as_a_run_ends(within, left),
            "{case}"
        );
        let acted_on = match (within, left) {
            (PassiveSubnet, Left::Try) => (Some(1), Some(0)),
            (PassiveSubnet, Left::DeadlineSwitchingOff) => (Some(0), Some(1)),
            (PassiveSubnet, _) => (Some(0), Some(0)),
            _ => (None, None),
        };
        assert_eq!(
            (shown.count("Banked"), shown.count("Refunded")),
            acted_on,
            "{case}: Collect, Refund"
        );
    }
}

/// A try on a thread of its own, launched by the catch-up in a passive
/// subnet: Activate goes on while it is in flight, as a run waits for what
/// it launched, and fires what its landing enables, `Collect`, once the
/// function returns; meanwhile it does not sleep, so frames go on.
#[test]
fn activate_waits_for_a_try_in_flight_in_a_net_inside_as_a_run_does() {
    let gate = Gate::default();
    let hand = ManualTime::new(nine());
    let moving = Clock::simulated(nine()).rate(1.0).source(hand.clone());
    let within = Within::PassiveSubnet;
    let mut net = shop(within, moving, till(Left::Try, Some(gate.clone())));
    // Each function's return is heard, whichever net tells it.
    let (returned, heard) = mpsc::channel();
    let firing = in_till(&mut net, within, |till| {
        let told = returned.clone();
        till.wake_on_return(move || {
            let _ = told.send(());
        });
        let charge = till.transition_named("Charge").expect("Charge");
        let firing = till.fire(charge).expect("Charge fires").expect("named");
        heard.recv_timeout(PATIENCE).expect("its first try returns");
        till.catch_up().expect("the next try is not due");
        firing
    });
    assert!(firing.is_between_tries());
    net.wake_on_return(move || {
        let _ = returned.send(());
    });
    let mut driven = Driven::new(net, Executor::Threads);
    assert_eq!(driven.frame(), (RunMode::Activate, true), "asleep");

    hand.move_on(secs(1));
    assert_eq!(
        driven.frame(),
        (RunMode::Activate, false),
        "awake while the try is in flight"
    );
    assert_eq!(driven.net().in_flight_summary().in_flight, 1, "the try");
    assert_eq!(driven.frame(), (RunMode::Activate, false), "and again");
    gate.open();
    heard.recv_timeout(PATIENCE).expect("its function returns");
    assert_eq!(driven.settle(), (RunMode::Idle, false), "at rest");
    assert!(firing.outcome().is_some_and(petritype::Outcome::landed));
    let banked = driven.net().place_named("Banked").expect("Banked");
    assert_eq!(driven.net().count(banked), 1, "Collect fired");
}

/// A firing reserved, waiting for its launch, beside a timed transition
/// due later, `Ring`: on a clock that moves Activate sleeps until `Ring` is
/// due, as a run does, fires it there and then `Answer`, which its landing
/// enables, and rests with the reservation still waiting for its launch,
/// which the status line says; the library's run of a twin ends the same.
#[test]
fn activate_sleeps_beside_a_reservation_for_a_timed_transition_as_a_run_does() {
    let net = |clock: Clock| {
        let mut b = NetBuilder::new();
        b.clock(clock);
        let desk = b.place::<u32>("Desk");
        let bell = b.place::<u32>("Bell");
        let rung = b.place::<u32>("Rung");
        let answered = b.place::<u32>("Answered");
        b.seed(desk, [1]);
        b.seed(bell, [1]);
        b.transition(
            "Hold",
            (TakeArc::new(desk).named("desk"),),
            (),
            |_: Lent<u32>| {},
        )
        .inline()
        .waits_for_launch();
        b.transition(
            "Ring",
            (TakeArc::new(bell).named("bell"),),
            (rung.named("rung").passing_on("bell"),),
            |bell: Lent<u32>| (bell.pass_on(),),
        )
        .inline()
        .timing(Timing::after(secs(10)));
        b.transition(
            "Answer",
            (TakeArc::new(rung).named("rung"),),
            (answered.named("answered").passing_on("rung"),),
            |rung: Lent<u32>| (rung.pass_on(),),
        )
        .inline();
        b.build().expect("the net builds")
    };
    let shown = |net: &Net| -> Vec<(String, usize)> {
        net.places()
            .map(|(place, info)| (info.name.to_string(), net.count(place)))
            .collect()
    };
    let hand = ManualTime::new(nine());
    let mut driven = Driven::new(
        net(Clock::simulated(nine()).rate(1.0).source(hand.clone())),
        Executor::Blocking,
    );
    assert_eq!(driven.frame(), (RunMode::Activate, false), "Hold reserved");
    assert_eq!(driven.net().in_flight_summary().reserved, 1);
    assert_eq!(driven.frame(), (RunMode::Activate, true), "asleep");
    let Some(petritype::Waiting::Launch(launch)) = driven.net().waiting() else {
        panic!("Hold waits for its launch: {:?}", driven.net().waiting());
    };
    let clock = launch.clock.expect("Ring's clock beside the launch");
    assert_eq!(
        (clock.name.as_str(), clock.at, clock.words.as_str()),
        (
            "Ring",
            nine() + secs(10),
            "waits for the clock: transition \"Ring\" is due to fire at 2027-01-15T08:00:10.000Z"
        )
    );
    assert_eq!(driven.net().next_due(), Some(nine() + secs(10)), "the wake");
    hand.move_on(secs(9));
    assert_eq!(driven.frame(), (RunMode::Activate, true), "not yet");

    hand.move_on(secs(1));
    assert_eq!(driven.settle(), (RunMode::Idle, false), "at rest");
    let net_now = driven.net();
    let launch_of = |waiting: Option<&petritype::Waiting>| match waiting {
        Some(petritype::Waiting::Launch(launch)) => {
            Some((launch.name.clone(), launch.clock.clone()))
        }
        _ => None,
    };
    assert_eq!(
        launch_of(net_now.waiting().as_ref()),
        Some(("Hold".to_string(), None)),
        "the reservation waits on, nothing more due"
    );
    assert_eq!(net_now.in_flight_summary().reserved, 1);
    let mut twin = net(Clock::simulated(nine()));
    let limits = Limits {
        until: Some(nine() + secs(20)),
        ..Limits::default()
    };
    let summary = drivers::run(&mut twin, Mode::Concurrent, limits).expect("the run ends");
    assert_eq!(
        launch_of(summary.waiting.as_ref()),
        launch_of(net_now.waiting().as_ref()),
        "{summary:?}"
    );
    assert_eq!(shown(net_now), shown(&twin), "Ring and Answer fired");
    assert_eq!(
        shown(net_now),
        [
            ("Desk".to_string(), 0),
            ("Bell".to_string(), 0),
            ("Rung".to_string(), 0),
            ("Answered".to_string(), 1),
        ]
    );
}
