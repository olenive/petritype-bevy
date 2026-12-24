//! Timed transitions and the net's clock, as the viewer reads, draws and
//! moves them: on `bakery`, the conformance net of timed transitions,
//! built in process and served by the Rust runner's state machine, both on
//! a simulated clock from 06:00 (DESIGN §5). No test sleeps: a clock that
//! stands still, a `ManualTime`, or the viewer's own time handed in.

use std::time::{Duration, SystemTime};

use petritype::{Clock, Event, Lent, ManualTime, NetBuilder, TakeArc, Timing, TransitionId};
use serde_json::json;

use crate::clock::{NetClock, instant_words, parse};
use crate::reader::NetView;
use crate::remote::testing::{SIX, bakery_net, live_bakery, six};
use crate::remote::{RemoteNet, Transport};
use crate::render::rows_of;
use crate::run::{ClockRequest, wanted_rate};
use crate::waiting::Ready;

/// `bakery`'s transitions, in declaration order.
const REST: TransitionId = TransitionId::new(0);
const RISE: TransitionId = TransitionId::new(1);
const STIR: TransitionId = TransitionId::new(2);
const OPEN: TransitionId = TransitionId::new(3);
const PROOF: TransitionId = TransitionId::new(4);

/// An instant on 2026-12-12, `HH:MM`, UTC.
fn at(time: &str) -> petritype::SystemTime {
    parse(&format!("2026-12-12T{time}:00.000Z")).expect("an instant")
}

/// The texts of every transition's box under its name, by transition.
fn box_rows(net: &NetView) -> Vec<Vec<String>> {
    net.transitions()
        .iter()
        .map(|summary| {
            rows_of(summary)
                .into_iter()
                .skip(1)
                .map(|row| row.text)
                .collect()
        })
        .collect()
}

/// A2. The wire's state tells the clock and each timed transition's
/// timing, deadline, start and due instant, and the viewer reads them all;
/// a `clock` moves the reading, an `enabled` tells what came due, and a
/// firing reserved or launched carries the instant it was due.
#[test]
fn the_wire_tells_the_clock_and_each_timed_transition_and_the_viewer_reads_it_all() {
    let mut remote = live_bakery();
    let view = NetView::of_remote(&remote);
    let clock = view.clock().expect("the state's clock");
    assert_eq!(
        (clock.rate, clock.told, clock.next_due),
        (Some(0.0), six(), Some(at("06:10")))
    );
    for (transition, since, due) in [
        (RISE, "06:00", "07:00"),
        (STIR, "06:00", "06:10"),
        (OPEN, "06:00", "06:30"),
    ] {
        assert_eq!(
            view.enabled_since(transition),
            Some(at(since)),
            "{transition:?}"
        );
        assert_eq!(view.due(transition), Some(at(due)), "{transition:?}");
        assert!(!view.timing_failed(transition));
    }
    assert_eq!(view.due(REST), None, "not enabled");
    assert!(view.firable().is_empty(), "nothing is due at 06:00");

    remote.request("advance", json!({})).expect("sent");
    remote.pump();
    let view = NetView::of_remote(&remote);
    assert_eq!(view.reading(), at("06:10"), "the `clock` the advance told");
    assert_eq!(view.firable(), [STIR], "the `enabled` that followed");

    remote.request("fire", json!({})).expect("sent");
    remote.pump();
    let launched: Vec<(Option<petritype::SystemTime>, Option<petritype::SystemTime>)> = remote
        .outer()
        .mirror
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Launched {
                due_at,
                deadline_at,
                ..
            } => Some((*due_at, *deadline_at)),
            _ => None,
        })
        .collect();
    assert_eq!(launched, [(Some(at("06:10")), None)], "Stir, due at 06:10");

    remote.request("advance", json!({})).expect("sent");
    remote.pump();
    remote.request("fire", json!({})).expect("sent");
    remote.pump();
    let view = NetView::of_remote(&remote);
    let (open, _, reserved_at) = view.firings_reserved()[0];
    assert_eq!(reserved_at, Some(at("06:30")));
    let times = view.firing_times(open);
    assert_eq!(
        (times.chosen_at, times.due_at, times.deadline_at),
        (Some(at("06:30")), Some(at("06:30")), None),
        "Open, reserved at its due instant"
    );
}

/// A3, B1. A net in process is read through the library's own readings,
/// and its boxes draw the very rows the same net draws over the wire: the
/// timing and the net-time deadline in the library's words, after the
/// guard and before `waits for launch`.
#[test]
fn a_net_in_process_reads_its_clock_from_the_library_and_draws_what_the_wire_draws() {
    let mut net = bakery_net(0.0);
    let view = NetView::of_local(&net);
    let clock = view.clock().expect("a net in process has one");
    assert_eq!(
        (clock.rate, clock.told, clock.next_due),
        (Some(0.0), six(), Some(at("06:10")))
    );
    assert_eq!(view.due(STIR), Some(at("06:10")));
    assert_eq!(view.enabled_since(RISE), Some(six()));
    let remote = live_bakery();
    let rows = box_rows(&view);
    assert_eq!(rows, box_rows(&NetView::of_remote(&remote)), "alike");
    assert_eq!(
        rows,
        [
            vec!["rested"],
            vec!["after <rising>"],
            vec!["priority 1", "every 30min from 2026-12-12T06:10:00.000Z"],
            vec!["daily at 07:30 +01:00", "waits for launch"],
            vec!["lands by after <proving>"],
            vec![],
            vec![
                "[dark]",
                "reads external state: the daylight, rechecked every 12h"
            ],
        ]
    );

    assert_eq!(net.advance().expect("to 06:10"), at("06:10"));
    let stir = net.fire(None).expect("fires").expect("Stir");
    assert_eq!(stir.due_at(), Some(at("06:10")));
    net.advance().expect("to 06:30");
    let open = net.fire(None).expect("fires").expect("Open");
    let times = NetView::of_local(&net).firing_times(open.id());
    assert_eq!(
        (times.chosen_at, times.due_at),
        (Some(at("06:30")), Some(at("06:30")))
    );
}

/// B2, B3. `reads external state` is a row of the box, after the guard
/// and before the timing, as petritype-dot draws it, a length in the
/// library's words; and the hover tells each row with what it means.
#[test]
fn reading_external_state_is_a_row_and_the_hover_tells_each_row_with_its_meaning() {
    use petritype::ExternalState;

    use crate::render::transition_rows;

    let external = ExternalState::new()
        .what("the clock")
        .recheck_every(Duration::from_secs(1));
    let timing = Timing::after(Duration::from_secs(30));
    let deadline = Timing::from(Timing::every(Duration::from_secs(300)));
    let rows: Vec<String> = transition_rows(
        "Tick",
        None,
        None,
        None,
        None,
        None,
        None,
        Some(&external),
        Some(&timing),
        Some(&deadline),
        crate::render::Tries::ONE,
        true,
    )
    .into_iter()
    .map(|row| format!("{}: {}", row.text, row.what))
    .collect();
    assert_eq!(
        rows[1..],
        [
            "reads external state: the clock, rechecked every 1s: its guard, a filter, its \
             priority or its binding function reads what the net does not hold, so the net asks \
             again rather than keeping the answer",
            "after 30s: timing: due then, counted from the instant it became enabled, and firable \
             no sooner",
            "lands by every 5min: net-time deadline: each firing must have landed by then, \
             counted from its launch, or it fails",
            "waits for launch: a firing chosen is reserved, its tokens taken, and its transition \
             function runs once it is launched",
        ]
    );
    let net = bakery_net(0.0);
    let proof = NetView::of_local(&net).transition(PROOF).expect("Proof");
    let tip = crate::controls::transition_tip(Some(&proof), None, None);
    assert!(
        tip.contains(
            "lands by after <proving>: net-time deadline: each firing must have landed by then"
        ),
        "{tip}"
    );
}

/// C1, C3. A timed transition enabled and not yet due waits for the
/// clock, told before outranked, and is drawn waiting; one whose timing
/// failed is drawn as one whose priority function failed, with words of
/// its own.
#[test]
fn a_transition_not_yet_due_waits_for_the_clock_and_a_failed_timing_says_so() {
    use crate::controls::state_line;
    use crate::mirror::transition_state;
    use crate::view::TransitionState;

    let mut net = bakery_net(0.0);
    let now = SystemTime::now();
    let view = NetView::of_local(&net);
    let ready = Ready::at(&view, now);
    for (transition, words) in [
        (RISE, "waits for the clock, due 07:00"),
        (STIR, "waits for the clock, due 06:10"),
        (OPEN, "waits for the clock, due 06:30"),
    ] {
        let why = ready.waiting.get(&transition).expect("waits");
        assert_eq!(why.to_string(), words);
        let state = transition_state(&view, transition, false, &[], &ready);
        assert_eq!(state, TransitionState::Waiting);
        assert_eq!(state_line(state, Some(why)), words);
    }
    net.advance().expect("to 06:10");
    let view = NetView::of_local(&net);
    let ready = Ready::at(&view, now);
    assert!(ready.firable.contains(&STIR));
    assert!(
        view.outranked_by(RISE).is_some(),
        "the library says Stir outranks Rise"
    );
    assert_eq!(
        ready.waiting.get(&RISE).map(ToString::to_string).as_deref(),
        Some("waits for the clock, due 07:00"),
        "told before outranked"
    );

    // A designer's timing that answers no instant.
    let mut b = NetBuilder::new();
    b.clock(Clock::simulated(six()));
    let mail = b.place::<u32>("Mail");
    b.seed(mail, [1]);
    let send = b
        .transition(
            "Send",
            (TakeArc::new(mail).named("mail"),),
            (),
            |_: Lent<u32>| {},
        )
        .timing(Timing::function("never", (), |_: petritype::SystemTime| {
            None
        }))
        .id();
    let net = b.build().expect("builds");
    let view = NetView::of_local(&net);
    let ready = Ready::at(&view, now);
    assert!(view.timing_failed(send));
    assert!(ready.timing_failed.contains(&send) && ready.waiting.is_empty());
    let state = transition_state(&view, send, false, &[], &ready);
    assert_eq!(state, TransitionState::Idle);
    assert_eq!(
        state_line(state, crate::waiting::reason(&view, send).as_ref()),
        "its timing failed"
    );
}

/// C5, D1. Over the wire, on a clock that moves, a transition comes due
/// with no event: the viewer carries the clock's reading forward by its
/// own time at the rate told, and shows it firable from that instant; the
/// key of what is firable moves then. Every view of the connection goes
/// by the tree's clock.
#[test]
fn a_transition_comes_due_with_no_event_by_the_reading_carried_at_the_rate_told() {
    let mut remote = live_bakery();
    remote
        .request("set_clock_rate", json!({"rate": 60}))
        .expect("sent");
    remote.pump();
    let clock = remote.clock().expect("the clock");
    // The runner tells its reading as it set the rate, a whole millisecond
    // taken up.
    assert_eq!(clock.rate, Some(60.0));
    assert!(clock.told >= six() && clock.told < at("06:01"), "{clock:?}");
    let view = NetView::of_remote(&remote);
    assert_eq!(
        view.clock(),
        NetView::of_outer(&remote).clock(),
        "the tree's"
    );
    let told = clock.at;
    assert!(view.firable_at(told).is_empty());
    let before = view.dues_passed(told);
    // Eleven seconds of the viewer's time at 60 are eleven minutes of the
    // net's.
    let later = told + Duration::from_secs(11);
    assert_eq!(
        view.reading_at(later),
        clock.told + Duration::from_secs(660)
    );
    assert_eq!(view.firable_at(later), [STIR], "due with no event");
    assert_eq!(view.dues_passed(later), before + 1);
    assert_eq!(
        Ready::at(&view, later)
            .waiting
            .get(&OPEN)
            .map(ToString::to_string)
            .as_deref(),
        Some("waits for the clock, due 06:30")
    );
}

/// C5, D5. A net in process on a clock that moves comes due by itself, and
/// is read again then: what is firable moves without an event. Activate
/// on it does not go idle while it waits: it sleeps until the next due
/// instant; on a clock that stands still it goes idle.
#[test]
fn a_net_in_process_comes_due_by_itself_and_activate_sleeps_until_then() {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    use crate::mirror::NetRes;
    use crate::pane::OuterNotes;
    use crate::run::{ClockSleep, Executor, Launches, RunMode, activate};

    let time = ManualTime::new(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000));
    let mut net = bakery_net(0.0);
    net.set_clock(Clock::simulated(six()).rate(60.0).source(time.clone()))
        .expect("a clock that moves");
    let key = NetView::of_local(&net).enabled_key();
    assert!(NetView::of_local(&net).firable().is_empty());
    time.move_on(Duration::from_secs(10));
    assert_eq!(net.now(), at("06:10"));
    let view = NetView::of_local(&net);
    assert_eq!(view.firable(), [STIR]);
    assert_ne!(view.enabled_key(), key, "read again once due");

    let activated = |net: petritype::Net| {
        let mut world = World::new();
        world.insert_resource(RunMode::Activate);
        world.insert_resource(Executor::Blocking);
        world.insert_resource(NetRes(net));
        world.init_resource::<Launches>();
        world.init_resource::<OuterNotes>();
        world.init_resource::<ClockSleep>();
        world.run_system_once(activate).expect("runs");
        (
            *world.resource::<RunMode>(),
            world.resource::<ClockSleep>().0,
        )
    };
    let mut moving = bakery_net(0.0);
    moving
        .set_clock(
            Clock::simulated(six())
                .rate(1.0)
                .source(ManualTime::new(six())),
        )
        .expect("a clock that moves");
    assert_eq!(activated(moving), (RunMode::Activate, true), "asleep");
    assert_eq!(
        activated(bakery_net(0.0)),
        (RunMode::Idle, false),
        "at rest"
    );
}

/// D3. An instant is a time of day in UTC, its seconds and milliseconds
/// only where they are not whole, its date only where it is not the
/// reading's; a length is written as the library writes one.
#[test]
fn instants_and_lengths_are_written_as_the_viewer_and_the_library_write_them() {
    let reading = at("06:10");
    for (instant, words) in [
        ("2026-12-12T06:10:00.000Z", "06:10"),
        ("2026-12-12T06:10:05.000Z", "06:10:05"),
        ("2026-12-12T23:59:05.250Z", "23:59:05.250"),
        ("2026-12-13T06:30:00.000Z", "2026-12-13 06:30"),
        ("2024-02-29T00:00:00.000Z", "2024-02-29 00:00"),
    ] {
        assert_eq!(instant_words(parse(instant).unwrap(), reading), words);
    }
    for (length, words) in [
        (Duration::ZERO, "0s"),
        (Duration::from_secs(15), "15s"),
        (Duration::from_secs(300), "5min"),
        (Duration::from_millis(1_500), "1500ms"),
        (Duration::from_secs(7_200), "2h"),
    ] {
        assert_eq!(Timing::length_words(length), words);
    }
}

/// D1, D2. A reading over the wire is carried forward by the viewer's own
/// time at the rate told; a clock that stands still stands still, and so
/// does every length counted on it.
#[test]
fn a_reading_is_carried_at_its_rate_and_stands_still_at_rate_zero() {
    let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(5_000);
    let six = six();
    let moving = NetClock {
        rate: Some(60.0),
        told: six,
        at: wall,
        next_due: Some(at("06:30")),
    };
    assert_eq!(moving.reading(wall + Duration::from_secs(2)), at("06:02"));
    assert_eq!(moving.reading(wall - Duration::from_secs(2)), six);
    assert_eq!(
        moving.until(at("06:30"), wall),
        Some(Duration::from_secs(30))
    );
    let still = NetClock {
        rate: Some(0.0),
        ..moving
    };
    assert!(still.stands_still() && still.is_simulated());
    assert_eq!(still.reading(wall + Duration::from_secs(3_600)), six);
    assert_eq!(still.until(at("06:30"), wall), None);
    let real = NetClock {
        rate: None,
        ..moving
    };
    assert!(!real.is_simulated());
    assert_eq!(
        real.reading(wall + Duration::from_secs(2)),
        six + Duration::from_secs(2)
    );
    // A firing launched at 06:00 has been in flight for no time at all on
    // a clock that stands still, however long the viewer waits.
    let times = crate::reader::FiringTimes {
        chosen_at: Some(at("06:20")),
        due_at: Some(at("06:10")),
        deadline_at: Some(at("06:35")),
    };
    assert_eq!(
        crate::inspector::firing_times_text(times, still.reading(wall + Duration::from_secs(60))),
        ", due 06:10, late by 10min, lands by 06:35"
    );
}

/// D4. The status line tells a simulated clock's reading and rate, and
/// for any clock the next due instant; nothing of a real clock with
/// nothing due.
#[test]
fn the_status_line_tells_a_simulated_clock_and_what_is_next_due() {
    use crate::controls::clock_words;

    let wall = SystemTime::UNIX_EPOCH;
    let clock = |rate: Option<f64>, next_due: Option<&str>| NetClock {
        rate,
        told: at("06:10"),
        at: wall,
        next_due: next_due.map(at),
    };
    assert_eq!(
        clock_words(Some(clock(Some(0.0), Some("06:30"))), wall).as_deref(),
        Some("clock 06:10 stands still   next due 06:30")
    );
    assert_eq!(
        clock_words(Some(clock(Some(60.0), None)), wall).as_deref(),
        Some("clock 06:10 x60")
    );
    assert_eq!(
        clock_words(Some(clock(None, Some("06:30"))), wall).as_deref(),
        Some("next due 06:30")
    );
    assert_eq!(clock_words(Some(clock(None, None)), wall), None);
    assert_eq!(clock_words(None, wall), None);
}

/// Why `bakery`, its clock standing still at 06:10 with `Stir` due and not
/// fired, refuses to advance: the library's words, which the status line
/// says of the net in process, and which leave out the net asked.
const STIR_DUE: &str = "the clock stands still, and transition \"Stir\" is due to fire at \
                        2026-12-12T06:10:00.000Z, the clock's reading, and has not been chosen: \
                        that happens when its net next chooses, once nothing holds it up";

/// What the status line says of the same net on the Rust runner: the
/// runner's words, which name the loaded net by the name `load` gave it
/// (PROTOCOL.md §3).
const STIR_OF_BAKERY_DUE: &str = "the clock stands still, and transition \"Stir\" of net \
                                  \"bakery\" is due to fire at 2026-12-12T06:10:00.000Z, the \
                                  clock's reading, and has not been chosen: that happens when \
                                  its net next chooses, once nothing holds it up";

/// E1, E2. The controls of a simulated clock step its rate through the
/// ladder, stand it still or take a rate typed; a net in process moves its
/// clock at once, and a refusal, `due_first` or `clock_not_simulated`, is
/// told on the status line in the library's words.
#[test]
fn a_net_in_process_moves_its_clock_and_a_refusal_is_told_in_words() {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    use crate::mirror::NetRes;
    use crate::pane::OuterNotes;
    use crate::run::move_clock;

    assert_eq!(wanted_rate(ClockRequest::Faster, Some(0.0)), Some(0.5));
    assert_eq!(wanted_rate(ClockRequest::Faster, Some(45.0)), Some(60.0));
    assert_eq!(wanted_rate(ClockRequest::Slower, Some(60.0)), Some(30.0));
    assert_eq!(wanted_rate(ClockRequest::Slower, Some(0.0)), None);
    assert_eq!(wanted_rate(ClockRequest::Faster, Some(3_600.0)), None);
    assert_eq!(
        wanted_rate(ClockRequest::Faster, None),
        None,
        "the real clock"
    );
    assert_eq!(wanted_rate(ClockRequest::StandStill, Some(60.0)), Some(0.0));
    assert_eq!(wanted_rate(ClockRequest::Rate(7.5), Some(60.0)), Some(7.5));
    assert_eq!(wanted_rate(ClockRequest::Advance, Some(60.0)), None);

    let moved = |net: petritype::Net, requests: &[ClockRequest]| {
        let mut world = World::new();
        world.insert_resource(NetRes(net));
        world.init_resource::<OuterNotes>();
        world.init_resource::<Messages<ClockRequest>>();
        for &request in requests {
            world.write_message(request);
        }
        world.run_system_once(move_clock).expect("runs");
        let net = world.remove_resource::<NetRes>().expect("the net").0;
        let note = world
            .resource::<OuterNotes>()
            .launch_note()
            .map(str::to_string);
        (net, note)
    };
    let (net, note) = moved(
        bakery_net(0.0),
        &[ClockRequest::Advance, ClockRequest::Faster],
    );
    assert_eq!(
        (net.now(), net.clock_rate(), note),
        (at("06:10"), Some(0.5), None)
    );
    let (_, note) = moved(net, &[ClockRequest::StandStill, ClockRequest::Advance]);
    assert_eq!(
        note.as_deref(),
        Some(STIR_DUE),
        "refused: Stir is due and has not fired"
    );
    // A transition due in a net inside is said with its net, as the wire
    // names one no template built: by its nested id.
    let mut till = NetBuilder::new();
    let bell = till.place::<u32>("Bell");
    till.seed(bell, [1]);
    till.transition(
        "Ring",
        (TakeArc::new(bell).named("bell"),),
        (),
        |_: Lent<u32>| (),
    )
    .inline()
    .timing(Timing::after(Duration::from_secs(600)));
    let mut b = NetBuilder::new();
    b.clock(Clock::simulated(six()));
    let tills = b.place_nested::<petritype::Net>("Tills");
    b.seed(tills, [till.build().expect("a till")]);
    let net = b.build().expect("tills");
    let token = net.tokens(tills.id()).next().expect("the till").0;
    let till = net.nested(tills.id(), token).expect("its net")[0].1.id();
    let (_, note) = moved(net, &[ClockRequest::Advance, ClockRequest::Advance]);
    assert_eq!(
        note,
        Some(format!(
            "the clock stands still, and transition \"Ring\" in the net with nested_id {till}, \
             which token 0 at place \"Tills\" carries, is due to fire at \
             2026-12-12T06:10:00.000Z, the clock's reading, and has not been chosen: that \
             happens when its net next chooses, once nothing holds it up"
        ))
    );
    let mut b = NetBuilder::new();
    b.place::<u32>("Nothing");
    let (_, note) = moved(b.build().expect("builds"), &[ClockRequest::Rate(2.0)]);
    assert!(
        note.as_deref()
            .is_some_and(|note| note.starts_with("the net's clock is the real clock")),
        "{note:?}"
    );
    assert_eq!(
        crate::reader::net_code(&petritype::NetError::ClockNotSimulated),
        "clock_not_simulated"
    );
}

/// `Look`'s recheck is due while `Look` is switched on and nowhere while it
/// is off, and the status line says so of the net in process and of the
/// same net on the Rust runner: `bakery` with only `Look` on, then off and
/// advanced past the instant, then on again and advanced to what is due.
#[test]
fn a_recheck_is_said_to_be_next_due_only_while_its_transition_is_switched_on() {
    use crate::controls::clock_words;

    let mut net = bakery_net(0.0);
    let mut remote = live_bakery();
    let mut both = |net: &mut petritype::Net, method: &str, params: serde_json::Value| {
        let named = params["transition"].as_str();
        let transition = named.map(|name| net.transition_named(name).expect("a transition"));
        match (method, transition) {
            ("switch_on", Some(transition)) => net.switch_on(transition).expect("on"),
            ("switch_off", Some(transition)) => net.switch_off(transition).expect("off"),
            _ => {
                match params["by"].as_u64() {
                    Some(seconds) => net.advance_by(Duration::from_secs(seconds)),
                    None => net.advance(),
                }
                .expect("the clock moves");
            }
        }
        // What each frame reads, by which `Look` is asked again.
        let _ = NetView::of_local(net).enabled();
        remote.request(method, params).expect("sent");
        remote.pump();
        let words = |view: &NetView| clock_words(view.clock(), SystemTime::now());
        (
            words(&NetView::of_local(net)),
            words(&NetView::of_remote(&remote)),
        )
    };
    let said = |words: &str| (Some(words.to_owned()), Some(words.to_owned()));
    for name in ["Rise", "Stir", "Open", "Look"] {
        both(&mut net, "switch_off", json!({"transition": name}));
    }
    assert_eq!(
        both(&mut net, "advance", json!({"by": 46_800})),
        said("clock 19:00 stands still"),
        "past 18:00, where Look would have been asked again"
    );
    both(&mut net, "switch_on", json!({"transition": "Look"}));
    assert_eq!(
        both(&mut net, "advance", json!({})),
        said("clock 07:00 stands still   next due 19:00"),
        "asked again at 07:00, and next twelve hours on"
    );
}

/// `next due` over the wire is what the wire last told, until a line that
/// may have made it untrue: on the Rust runner a switch and a firing each
/// take it off the status line, and the `clock` of the next advance tells it
/// again, as the net in process says at once. The frame loop still wakes at
/// the instant last told, since something may be due then.
#[test]
fn next_due_over_the_wire_is_not_said_after_a_line_that_may_change_it() {
    use crate::controls::clock_words;

    let mut remote = live_bakery();
    let words =
        |remote: &RemoteNet| clock_words(NetView::of_remote(remote).clock(), SystemTime::now());
    let said = |words: &str| Some(words.to_owned());
    let ask = |remote: &mut RemoteNet, method: &str, params: serde_json::Value| {
        remote.request(method, params).expect("sent");
        remote.pump();
    };
    assert_eq!(
        words(&remote),
        said("clock 06:00 stands still   next due 06:10"),
        "as the state tells it"
    );

    let before = remote.revision();
    ask(&mut remote, "switch_off", json!({"transition": "Stir"}));
    assert_eq!(
        words(&remote),
        said("clock 06:00 stands still"),
        "Stir is off, and nothing has told what is due next"
    );
    assert!(remote.revision() > before, "drawn again");
    assert_eq!(remote.next_due_told(), Some(at("06:10")), "woken for");
    ask(&mut remote, "advance", json!({"by": 60}));
    assert_eq!(
        words(&remote),
        said("clock 06:01 stands still   next due 06:30"),
        "the advance's `clock` tells it"
    );

    ask(&mut remote, "advance", json!({}));
    assert_eq!(
        words(&remote),
        said("clock 06:30 stands still   next due 06:30")
    );
    ask(&mut remote, "fire", json!({"transition": "Open"}));
    assert_eq!(
        words(&remote),
        said("clock 06:30 stands still"),
        "Open has fired: 06:30 is no longer what is next due"
    );
}

/// E1. An advance that would pass several things due is refused for each,
/// under both runners: the status line says the runner's whole sentence,
/// and nothing the answer's `data` tells beside it is left out of it.
#[test]
fn under_each_runner_a_refused_advance_says_everything_it_would_pass() {
    use crate::pane::OuterNotes;
    use crate::remote::testing::{StillAt, runner_command};
    use crate::remote::{ChildTransport, Outcome, Phase, Wake};

    let rust = "the clock stands still, and transition \"Rise\" of net \"bakery\" is due to fire \
                at 2026-12-12T07:00:00.000Z, before the instant asked: advance to that first, and \
                it happens when its net next chooses; also, transition \"Look\" of net \"bakery\" \
                is due to be asked again at 2026-12-12T18:00:00.000Z, before the instant asked: it \
                happens when its net next chooses or is read";
    let python = "advancing the clock is refused: the clock stands still and transition 'Rise' of \
                  net 'bakery' is due to fire at 2026-12-12T07:00:00.000Z, before that; advance \
                  to 2026-12-12T07:00:00.000Z first, and step or fire the net; also, transition \
                  'Look' of net 'bakery' is due to be asked again at 2026-12-12T18:00:00.000Z, \
                  before the instant asked; a step or a fire of the net does it";
    for (runtime, whole) in [("rust", rust), ("python", python)] {
        let Some(command) = runner_command(runtime, "tests.protocol_nets.bakery") else {
            eprintln!("skipping: no {runtime} runner in the environment");
            continue;
        };
        let child = ChildTransport::spawn(command).expect("the runner starts");
        let mut remote = RemoteNet::connect(StillAt(child, SIX), Some("bakery"), json!({}));
        let (woken, heard) = std::sync::mpsc::channel();
        remote.set_wake(Wake::new(move || {
            let _ = woken.send(());
        }));
        let settle = |remote: &mut RemoteNet, holds: &mut dyn FnMut(&mut RemoteNet) -> bool| {
            loop {
                remote.pump();
                if holds(remote) {
                    return;
                }
                assert!(
                    !matches!(remote.phase(), Phase::Closed(_)),
                    "{runtime}: {}",
                    remote.status()
                );
                heard
                    .recv_timeout(Duration::from_secs(60))
                    .unwrap_or_else(|_| panic!("{runtime}: no line came"));
            }
        };
        settle(&mut remote, &mut |remote| remote.is_live());
        for (method, params) in [
            ("switch_off", json!({"transition": "Stir"})),
            ("switch_off", json!({"transition": "Open"})),
            ("advance", json!({"by": 46_800})),
        ] {
            remote.request(method, params).expect("sent");
        }
        let mut refused = Vec::new();
        settle(&mut remote, &mut |remote| {
            refused
                .extend(remote.take_outcomes(|outcome| matches!(outcome, Outcome::ClockError(_))));
            !refused.is_empty()
        });
        let [Outcome::ClockError(error)] = refused.as_slice() else {
            panic!("{runtime}: not one advance refused: {refused:?}");
        };
        assert_eq!(error.code, "due_first", "{runtime}");
        let mut notes = OuterNotes::default();
        crate::remote::drive::refused(&mut notes, error);
        assert_eq!(notes.launch_note(), Some(whole), "{runtime}");
        let data = error.data.as_ref().expect("its data");
        let also = data["also"].as_array().expect("the others");
        assert_eq!(also.len(), 1, "{runtime}: {also:?}");
        for other in also {
            let message = other["message"].as_str().expect("a message");
            assert!(whole.ends_with(message), "{runtime}: {message}");
        }
    }
}

/// E1, E2, E3. A remote net is sent `advance` and `set_clock_rate` while
/// its connection can move a clock, and a refusal is told on the status
/// line in the runner's words, those of the net in process but for the
/// loaded net's name; over a relay, which has no route for them, the
/// controls are not offered, nor for a real clock or a read-only view.
#[test]
fn a_remote_net_is_sent_the_clocks_requests_and_a_relay_is_offered_no_controls() {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    use crate::clock_rate::offered;
    use crate::pane::OuterNotes;
    use crate::remote::drive::move_clock;
    use crate::remote::{ScriptedTransport, TransportError};

    let remote = live_bakery();
    assert!(offered(&NetView::of_remote(&remote), false));
    assert!(!offered(&NetView::of_remote(&remote), true), "read-only");
    let mut world = World::new();
    world.insert_resource(remote);
    world.init_resource::<OuterNotes>();
    world.init_resource::<Messages<ClockRequest>>();
    world.write_message(ClockRequest::Faster);
    world.write_message(ClockRequest::Advance);
    world.run_system_once(move_clock).expect("runs");
    world.resource_mut::<RemoteNet>().pump();
    let remote = world.resource::<RemoteNet>();
    let clock = remote.clock().expect("the clock");
    assert_eq!((clock.rate, clock.told), (Some(0.5), at("06:10")));
    // Advance again, while Stir is due and has not fired: refused.
    world.write_message(ClockRequest::StandStill);
    world.run_system_once(move_clock).expect("runs");
    world.resource_mut::<RemoteNet>().pump();
    world.write_message(ClockRequest::Advance);
    world.run_system_once(move_clock).expect("runs");
    world.resource_mut::<RemoteNet>().pump();
    world.run_system_once(move_clock).expect("runs");
    let note = world
        .resource::<OuterNotes>()
        .launch_note()
        .map(str::to_string);
    assert_eq!(
        note.as_deref(),
        Some(STIR_OF_BAKERY_DUE),
        "refused, naming the loaded net"
    );
    assert_eq!(
        STIR_OF_BAKERY_DUE,
        STIR_DUE.replacen("\"Stir\"", "\"Stir\" of net \"bakery\"", 1),
        "as the net in process says it, but for the net's name"
    );

    /// A relay's word on the clock: it has no route for it.
    struct Relay(ScriptedTransport);
    impl Transport for Relay {
        fn send(&mut self, line: &str) -> Result<(), TransportError> {
            self.0.send(line)
        }
        fn receive(&mut self) -> Result<Vec<String>, TransportError> {
            self.0.receive()
        }
        fn moves_clock(&self) -> bool {
            false
        }
    }
    let (transport, handle) = ScriptedTransport::new();
    let mut relayed = RemoteNet::connect(Relay(transport), None, json!({}));
    relayed.pump();
    crate::remote::testing::answer(&handle, crate::remote::testing::describe("bakery"));
    relayed.pump();
    crate::remote::testing::answer(
        &handle,
        json!({"status": "loaded", "generation": 1, "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    relayed.pump();
    let mut state = crate::remote::testing::city(0);
    state["clock"] = json!({"kind": "simulated", "now": SIX, "rate": 0});
    crate::remote::testing::answer(&handle, state);
    relayed.pump();
    assert!(relayed.is_live());
    assert!(!relayed.moves_clock());
    assert!(
        !offered(&NetView::of_remote(&relayed), false),
        "over a relay"
    );
    let (real, _handle) = crate::remote::testing::live_city(0);
    assert!(!offered(&NetView::of_remote(&real), false), "a real clock");
}
