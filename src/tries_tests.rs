//! A firing that tries again, and a transition a failure switches off, as
//! the viewer reads, draws and tells them (DESIGN §3.18, §3.19): on
//! `workshop`, the conformance net whose `Polish` has 2 tries, its wait the
//! default, and is switched off when a firing of it fails, built in
//! process and served by the Rust runner's state machine, both on a
//! simulated clock standing still at 08:00. No test sleeps.

use petritype::{Counts, Event, FiringId, PlaceId, TransitionId};
use serde_json::json;

use crate::clock::{LaunchTime, parse};
use crate::controls::{BETWEEN_TRIES_LINE, RESERVED_LINE, state_line_of};
use crate::inspector::{between_tries_text, in_flight_text};
use crate::mirror::transition_state;
use crate::reader::{HeldInPlace, NetView};
use crate::remote::testing::{city, live_on, live_workshop, workshop_net, workshop_state_after};
use crate::remote::{Followed, Mirror, RemoteNet};
use crate::render::rows_of;
use crate::view::{HeldMark, TransitionState};
use crate::waiting::Ready;

/// `workshop`'s `Polish`, declared before `Ship`.
const POLISH: TransitionId = TransitionId::new(5);

/// An instant on 2026-12-14, `HH:MM:SS`, UTC.
fn at(time: &str) -> LaunchTime {
    parse(&format!("2026-12-14T{time}.000Z")).expect("an instant")
}

/// The place `name` of the net `view` shows.
fn place(view: &NetView, name: &str) -> PlaceId {
    view.places()
        .into_iter()
        .find(|place| place.name == name)
        .unwrap_or_else(|| panic!("{name}"))
        .id
}

/// What the viewer shows of `Polish` and of the pots in `Rough` and on the
/// `Shelf`, read through `view` as every drawing reads it.
#[derive(Debug, Clone, PartialEq)]
struct Picture {
    /// Polish as drawn, and its state as the hover and the inspector say it.
    state: (TransitionState, String),
    /// Whether it is switched on, and in flight.
    on_and_flying: (bool, bool),
    /// The firings between tries: id, tries made, next due.
    between: Vec<(u64, u32, Option<LaunchTime>)>,
    /// The firings reserved, in flight and between tries, counted.
    counted: (usize, usize, usize),
    /// What the inspector says of Polish's firings between tries and in
    /// flight.
    inspector: (Option<String>, String),
    /// Polish's four counts.
    counts: Counts,
    /// The pots drawn in Rough, by label, and how many on the Shelf.
    drawn: (Vec<String>, usize),
    /// What the count beside Rough says of its held pots.
    held: HeldInPlace,
    /// Who holds each pot drawn in Rough, and the mark it is ringed with.
    holders: Vec<(String, bool, bool, Option<HeldMark>)>,
}

impl Picture {
    fn of(view: &NetView) -> Self {
        let rough = place(view, "Rough");
        let shelf = place(view, "Shelf");
        let labels: Vec<String> = view
            .drawn_tokens(rough)
            .into_iter()
            .map(|token| view.label(rough, token).unwrap_or_default())
            .collect();
        let state = transition_state(view, POLISH, false, &[], &Ready::of(view));
        let now = view.reading();
        let tries = view.transition(POLISH).expect("Polish").tries;
        Picture {
            state: (state, state_line_of(view, POLISH, state, None)),
            on_and_flying: (view.is_switched_on(POLISH), view.is_in_flight(POLISH)),
            between: view
                .firings_between_tries()
                .into_iter()
                .map(|each| (each.firing.get(), each.try_number, each.next_try_at))
                .collect(),
            counted: (
                view.reserved_count(),
                view.in_flight_count(),
                view.between_tries_count(),
            ),
            inspector: (
                between_tries_text(view, (POLISH, tries), now),
                in_flight_text(view, (POLISH, tries), now),
            ),
            counts: view.transition_counts(POLISH),
            drawn: (labels, view.drawn_tokens(shelf).len()),
            held: view.held_in(rough),
            holders: view
                .drawn_tokens(rough)
                .into_iter()
                .map(|token| {
                    let holders = view.token_holders(rough, token);
                    let words = crate::reader::HolderSummary::words(&holders).unwrap_or_default();
                    let mark = HeldMark::of(&holders, |name| (name == "Polish").then_some(POLISH));
                    let first = holders.first();
                    (
                        words,
                        first.is_some_and(|holder| holder.reserved),
                        first.is_some_and(|holder| holder.between_tries),
                        mark,
                    )
                })
                .collect(),
        }
    }
}

/// The workshop in process and on the runner, a pot named `pot` put into
/// `Rough` in each.
fn both_with(pot: &str) -> (petritype::Net, RemoteNet) {
    let mut net = workshop_net();
    let rough = net.place_ref::<String>("Rough").expect("Rough");
    net.put(rough, pot.to_string());
    let mut remote = live_workshop();
    ask(
        &mut remote,
        "inject",
        json!({"place": "Rough", "token": pot}),
    );
    (net, remote)
}

/// Sends `method` to the runner and reads what it brings.
fn ask(remote: &mut RemoteNet, method: &str, params: serde_json::Value) {
    remote.request(method, params).expect("sent");
    remote.pump();
}

/// The two pictures, the net's in process and the mirror's, which agree.
#[track_caller]
fn agreed(net: &petritype::Net, remote: &RemoteNet, when: &str) -> Picture {
    let local = Picture::of(&NetView::of_local(net));
    let mirrored = Picture::of(&NetView::of_remote(remote));
    assert_eq!(local, mirrored, "in process and over the wire {when}");
    local
}

/// The events of `Polish` the mirror queued since the last call, as the
/// view's event path takes them: launches, tries, landings and failures.
fn firings_told(events: impl IntoIterator<Item = Event>) -> Vec<String> {
    events
        .into_iter()
        .filter_map(|event| match event {
            Event::Launched { firing, .. } => Some(format!("launched {}", firing.get())),
            Event::TryFailed {
                firing,
                try_number,
                kind,
                next_try_at,
                abandoned,
                ..
            } => Some(format!(
                "firing {}: try {try_number} failed ({kind:?}), next at {}{}",
                firing.get(),
                crate::clock::instant_words(next_try_at, at("08:00:00")),
                if abandoned { ", abandoned" } else { "" }
            )),
            Event::TryLaunched {
                firing,
                try_number,
                launched_at,
                ..
            } => Some(format!(
                "firing {}: try {try_number} launched at {}",
                firing.get(),
                crate::clock::instant_words(launched_at, at("08:00:00"))
            )),
            Event::Landed { firing, .. } => Some(format!("landed {}", firing.get())),
            Event::Failed { firing, kind, .. } => {
                Some(format!("failed {} ({kind:?})", firing.get()))
            }
            Event::Switched {
                transition,
                switched_on,
                ..
            } if transition == POLISH => Some(format!("switched on: {switched_on}")),
            _ => None,
        })
        .collect()
}

/// Polish's box draws its tries and their wait, `tries 2, waits 1s
/// doubling`, the default wait as the wire writes it, and `switched off
/// when failed`, in process and over the wire alike, as petritype-dot
/// draws them; the hover tells each row's meaning in its words, and no
/// other transition of the workshop draws either row.
#[test]
fn polish_draws_its_tries_and_its_switch_off_in_process_and_over_the_wire_alike() {
    let net = workshop_net();
    let remote = live_workshop();
    let rows = |view: &NetView| -> Vec<Vec<(String, String)>> {
        view.transitions()
            .iter()
            .map(|summary| {
                rows_of(summary)
                    .into_iter()
                    .filter(|row| row.text.starts_with("tries") || row.text.starts_with("switched"))
                    .map(|row| (row.text, row.what))
                    .collect()
            })
            .collect()
    };
    let local = rows(&NetView::of_local(&net));
    assert_eq!(local, rows(&NetView::of_remote(&remote)), "alike");
    let none: Vec<(String, String)> = Vec::new();
    assert_eq!(
        local,
        [
            none.clone(),
            none.clone(),
            none.clone(),
            none.clone(),
            none.clone(),
            vec![
                (
                    "tries 2, waits 1s doubling".to_string(),
                    "tries: a firing's function is started up to 2 times, each try after one \
                     that failed or ran out of its real-time limit once the wait is over"
                        .to_string()
                ),
                (
                    "switched off when failed".to_string(),
                    "a firing that fails, a cancel excepted, switches the transition off"
                        .to_string()
                ),
            ],
            // Ship, declared last.
            none,
        ]
    );
    let polish = NetView::of_remote(&remote)
        .transition(POLISH)
        .expect("Polish");
    assert_eq!(
        (
            polish.name.as_str(),
            polish.tries,
            polish.switched_off_when_failed
        ),
        ("Polish", 2, true)
    );
}

/// A bowl's first coat does not take: its first try fails, and the firing
/// waits between tries, holding the bowl as a firing reserved holds its
/// tokens. Polish is drawn reserved and said to be between tries, the bowl
/// drawn in Rough where it stood, held and ringed as a reservation's, the
/// count beside Rough saying so, and the inspector names the firing, the
/// try that failed and when the next is due; nothing is in flight, and the
/// firing is counted launched once. Once the clock reads 08:00:01 a step
/// launches the second try, which lands the bowl on the shelf, where Pack
/// reserves it. In process
/// and over the wire alike, at every moment, and the events tell each try.
#[test]
fn a_firing_between_tries_holds_its_bowl_as_a_reservation_does_until_its_second_try_lands() {
    let (mut net, mut remote) = both_with("Bowl");
    net.record_events(true);
    let fresh = agreed(&net, &remote, "before the fire");
    assert_eq!(fresh.drawn.0, ["\"Bowl\""]);

    net.fire(POLISH).expect("fires").expect("named");
    ask(&mut remote, "fire", json!({"transition": "Polish"}));
    let between = agreed(&net, &remote, "between tries");
    assert_eq!(
        between,
        Picture {
            state: (TransitionState::Reserved, BETWEEN_TRIES_LINE.to_string()),
            on_and_flying: (true, false),
            between: vec![(1, 1, Some(at("08:00:01")))],
            counted: (0, 0, 1),
            inspector: (
                Some("between tries: firing 1, try 1 of 2 failed, next due 08:00:01".to_string()),
                "in flight: no".to_string()
            ),
            counts: Counts {
                reserved: 1,
                launched: 1,
                landed: 0,
                failed: 0
            },
            drawn: (vec!["\"Bowl\"".to_string()], 0),
            held: HeldInPlace {
                reserved: 1,
                held: 1
            },
            holders: vec![(
                "firing 1 of Polish".to_string(),
                false,
                true,
                Some(HeldMark {
                    reserved: true,
                    holders: 1,
                    transitions: vec![POLISH],
                })
            )],
        }
    );
    let told = [
        "launched 1",
        "firing 1: try 1 failed (TransitionFunction), next at 08:00:01",
    ];
    assert_eq!(firings_told(net.drain_events().collect::<Vec<_>>()), told);
    assert_eq!(firings_told(remote.drain_events()), told, "over the wire");

    net.advance().expect("to 08:00:01");
    ask(&mut remote, "advance", json!({}));
    net.step().expect("steps");
    ask(&mut remote, "step", json!({}));
    let landed = agreed(&net, &remote, "after its second try");
    assert_eq!(
        (landed.state.0, landed.between, landed.counted),
        (TransitionState::Idle, Vec::new(), (1, 0, 0)),
        "Pack, which waits for its launch, reserved the bowl"
    );
    assert_eq!(landed.drawn, (Vec::new(), 1), "on the shelf");
    assert_eq!(
        landed.counts,
        Counts {
            reserved: 1,
            launched: 1,
            landed: 1,
            failed: 0
        }
    );
    let told = ["firing 1: try 2 launched at 08:00:01", "landed 1"];
    assert_eq!(firings_told(net.drain_events().collect::<Vec<_>>()), told);
    assert_eq!(firings_told(remote.drain_events()), told, "over the wire");
}

/// A cracked bowl breaks at every coat: its first try fails and it waits
/// between tries, and its second, the last, fails the firing, which puts
/// the bowl back in Rough, free, and switches Polish off, drawn so as a
/// transition switched off from outside is. In process and over the wire
/// alike.
#[test]
fn a_last_try_that_fails_puts_the_bowl_back_and_switches_polish_off() {
    let (mut net, mut remote) = both_with("Cracked bowl");
    net.record_events(true);
    net.fire(POLISH).expect("fires").expect("named");
    ask(&mut remote, "fire", json!({"transition": "Polish"}));
    let between = agreed(&net, &remote, "between tries");
    assert_eq!(between.counted, (0, 0, 1));
    let _ = net.drain_events().count();
    let _ = remote.drain_events();

    net.advance().expect("to 08:00:01");
    ask(&mut remote, "advance", json!({}));
    net.step().expect("steps");
    ask(&mut remote, "step", json!({}));
    let failed = agreed(&net, &remote, "after its last try");
    assert_eq!(
        failed.state,
        (TransitionState::SwitchedOff, "switched off".to_string())
    );
    assert_eq!(
        (failed.on_and_flying, failed.counted),
        ((false, false), (0, 0, 0))
    );
    assert_eq!(failed.drawn.0, ["\"Cracked bowl\""], "back where it stood");
    assert_eq!(
        (failed.held, failed.holders),
        (
            HeldInPlace::default(),
            vec![(String::new(), false, false, None)]
        ),
        "free"
    );
    assert_eq!(failed.counts.failed, 1);
    let told = [
        "firing 1: try 2 launched at 08:00:01",
        "failed 1 (TransitionFunction)",
        "switched on: false",
    ];
    assert_eq!(firings_told(net.drain_events().collect::<Vec<_>>()), told);
    assert_eq!(firings_told(remote.drain_events()), told, "over the wire");
}

/// A reader that joins while a firing is between tries reads it from the
/// state, its try and when the next is due, and holds the bowl as the
/// mirror that followed the notifications does; so does a mirror of the
/// net in process, as an inner view of one keeps. A firing in flight on its
/// second try says its try in the inspector, its time counted from its
/// first launch.
#[test]
fn a_reader_that_joins_between_tries_holds_the_bowl_and_a_later_try_is_said_in_flight() {
    let (mut net, mut remote) = both_with("Bowl");
    net.fire(POLISH).expect("fires").expect("named");
    ask(&mut remote, "fire", json!({"transition": "Polish"}));
    let followed = agreed(&net, &remote, "between tries");
    let (joined, _handle) = live_on(workshop_state_after(&[
        ("inject", json!({"place": "Rough", "token": "Bowl"})),
        ("fire", json!({"transition": "Polish"})),
    ]));
    assert_eq!(
        Picture::of(&NetView::of_remote(&joined)),
        followed,
        "read whole"
    );
    let mut inner = Followed::default();
    inner.mirror = Mirror::from_local(&net, "workshop");
    let mirrored = Picture::of(&NetView::of_mirror(
        &inner,
        NetView::of_local(&net).epoch(),
        None,
    ));
    assert_eq!(
        (
            mirrored.state.0,
            &mirrored.between,
            mirrored.counted,
            &mirrored.drawn,
            mirrored.held,
            &mirrored.holders
        ),
        (
            followed.state.0,
            &followed.between,
            followed.counted,
            &followed.drawn,
            followed.held,
            &followed.holders
        ),
        "a mirror of the net in process"
    );

    let mut state = city(2);
    state["transitions"]["Board Depot"]["in_flight"] = json!([
        {"firing": 7, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [], "try_number": 2}
    ]);
    let (city, _handle) = live_on(state);
    let view = NetView::of_remote(&city);
    let now = parse("2026-12-08T10:00:03.000Z").expect("a time");
    assert_eq!(
        in_flight_text(&view, (TransitionId::new(0), 3), now),
        "in flight: firing 7, try 2 of 3, 3.0 s"
    );
    assert_eq!(view.try_number(FiringId::new(7)), 2);
    assert_eq!(view.in_flight_count(), 1);
}

/// A failure that switches its transition off stops no mode, as it ends no
/// run of the libraries: on a clock that moves, the viewer's per-frame
/// catch-up launches a cracked bowl's second try, which fails and switches
/// Polish off, and Activate carries on. A last try that fails with no
/// switch-off declared stops it, as any failure does.
#[test]
fn a_failure_that_switches_its_transition_off_stops_no_mode() {
    use std::time::Duration;

    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::World;
    use petritype::{Clock, Lent, ManualTime, NetBuilder, TakeArc};

    use crate::mirror::NetRes;
    use crate::run::{HeldFailures, Launches, RunMode, catch_up};
    use crate::viewer_log::ViewerLog;

    /// `net`'s firing of `transition` between tries on a clock moving from
    /// 08:00, the clock moved on to its next try, and the mode after one
    /// frame's catch-up, with whether the transition is still switched on.
    fn after_its_last_try(mut net: petritype::Net, transition: TransitionId) -> (RunMode, bool) {
        let time = ManualTime::new(at("08:00:00"));
        net.set_clock(
            Clock::simulated(at("08:00:00"))
                .rate(1.0)
                .source(time.clone()),
        )
        .expect("a clock that moves");
        net.fire(transition).expect("fires").expect("named");
        assert_eq!(NetView::of_local(&net).between_tries_count(), 1);
        time.move_on(Duration::from_secs(1));
        let mut world = World::new();
        world.insert_resource(RunMode::Activate);
        world.insert_resource(NetRes(net));
        world.init_resource::<Launches>();
        world.init_resource::<HeldFailures>();
        world.init_resource::<ViewerLog>();
        world.run_system_once(catch_up).expect("runs");
        let net = &world.resource::<NetRes>().0;
        assert_eq!(net.counts().failed, 1, "its last try failed");
        (*world.resource::<RunMode>(), net.is_switched_on(transition))
    }

    let mut net = workshop_net();
    let rough = net.place_ref::<String>("Rough").expect("Rough");
    net.put(rough, "Cracked bowl".to_string());
    assert_eq!(
        after_its_last_try(net, POLISH),
        (RunMode::Activate, false),
        "switched off, and Activate carries on"
    );

    let mut b = NetBuilder::new();
    let jobs = b.place::<u32>("Jobs");
    b.seed(jobs, [1]);
    let fail = b
        .transition(
            "Fail",
            (TakeArc::new(jobs).named("job"),),
            (),
            |_: Lent<u32>| -> Result<(), std::io::Error> { Err(std::io::Error::other("no")) },
        )
        .inline()
        .tries(2)
        .id();
    assert_eq!(
        after_its_last_try(b.build().expect("the net builds"), fail),
        (RunMode::Idle, true),
        "not switched off: Activate stops"
    );
}

/// A firing between tries whose cancel was asked, left so in a net that an
/// abandoned function keeps, launches no next try and never reaches its
/// deadline (protocol §6.3): the inspector says neither of it, in process,
/// in the mirror a view of a net inside is read through, and over the wire,
/// where `cancel_asked` tells it. Before the cancel it says both. The state
/// of its transition says that its cancel was asked, where it said that it
/// waits for its next try, and so does that of a firing reserved, where it
/// said that it waits for its launch.
#[test]
fn a_firing_whose_cancel_was_asked_is_said_with_no_next_try_and_no_deadline() {
    use petritype::{Clock, Lent, Net, NetBuilder, ReadArc, TakeArc, Timing};
    use std::time::Duration;
    let gate = crate::gate::Gate::default();
    let held = gate.clone();
    let (began, begun) = std::sync::mpsc::channel();
    let mut till = NetBuilder::new();
    let orders = till.place::<u32>("Orders");
    till.seed(orders, [1]);
    let charge = till
        .transition(
            "Charge",
            (TakeArc::new(orders).named("order"),),
            (),
            |_: Lent<u32>| -> Result<(), std::fmt::Error> { Err(std::fmt::Error) },
        )
        .inline()
        .tries(2)
        .wait_between_tries(Timing::after(Duration::from_secs(10)))
        .net_time_deadline(Timing::after(Duration::from_secs(60)))
        .id();
    let forms = till.place::<u32>("Forms");
    till.seed(forms, [1]);
    let sign = till
        .transition(
            "Sign",
            (TakeArc::new(forms).named("form"),),
            (),
            |_: Lent<u32>| (),
        )
        .waits_for_launch()
        .id();
    let mut b = NetBuilder::new();
    b.clock(Clock::simulated(at("08:00:00")));
    let tills = b.place_nested::<Net>("Tills");
    b.seed(tills, [till.build().expect("a till")]);
    let tickets = b.place::<u32>("Tickets");
    b.seed(tickets, [1]);
    let count = b
        .transition(
            "Count",
            (
                TakeArc::new(tickets).named("ticket"),
                ReadArc::new(tills).named("till"),
            ),
            (),
            move |_: Lent<u32>, _: &Net| {
                let _ = began.send(());
                held.wait();
            },
        )
        .id();
    let mut net = b.build().expect("a shop");
    let token = net.tokens(tills.id()).next().expect("the till").0;
    for transition in [charge, sign] {
        net.nested_scope(tills.id(), token, |nets| nets[0].1.fire(transition))
            .expect("the till's net")
            .expect("it fires")
            .expect("named");
    }
    net.fire(count).expect("Count launches").expect("named");
    let said = |net: &Net| {
        let till = net.nested(tills.id(), token).expect("the till's net")[0].1;
        let mut mirror = Followed::default();
        mirror.mirror = Mirror::from_local(till, "till");
        let (now, epoch) = (at("08:00:00"), NetView::of_local(till).epoch());
        [
            between_tries_text(&NetView::of_local(till), (charge, 2), now),
            between_tries_text(&NetView::of_mirror(&mirror, epoch, None), (charge, 2), now),
        ]
    };
    // What the hover and the inspector say of Charge and of Sign.
    let states = |net: &Net| {
        let till = net.nested(tills.id(), token).expect("the till's net")[0].1;
        let mut mirror = Followed::default();
        mirror.mirror = Mirror::from_local(till, "till");
        let epoch = NetView::of_local(till).epoch();
        let of = |view: &NetView| {
            [charge, sign].map(|t| state_line_of(view, t, TransitionState::Reserved, None))
        };
        let local = of(&NetView::of_local(till));
        assert_eq!(local, of(&NetView::of_mirror(&mirror, epoch, None)));
        local
    };
    assert_eq!(states(&net), [BETWEEN_TRIES_LINE, RESERVED_LINE]);
    let both = "between tries: firing 1, try 1 of 2 failed, next due 08:00:10, lands by 08:01";
    assert_eq!(said(&net), [Some(both.to_string()), Some(both.to_string())]);
    // Cancelled before it began, Count's function would not run at all.
    begun
        .recv_timeout(Duration::from_secs(20))
        .expect("Count's function runs");
    net.cancel_in_flight();
    let neither = "between tries: firing 1, try 1 of 2 failed";
    assert_eq!(
        said(&net),
        [Some(neither.to_string()), Some(neither.to_string())]
    );
    assert_eq!(
        states(&net),
        [
            "a firing between tries, its cancel asked",
            "a firing reserved, its cancel asked"
        ]
    );
    gate.open();

    let mut state = workshop_state_after(&[
        ("inject", json!({"place": "Rough", "token": "Bowl"})),
        ("fire", json!({"transition": "Polish"})),
    ]);
    let over_the_wire = |state: &serde_json::Value| {
        let (remote, _handle) = live_on(state.clone());
        between_tries_text(&NetView::of_remote(&remote), (POLISH, 2), at("08:00:00"))
    };
    let listed = "/transitions/Polish/between_tries/0";
    let firing = state.pointer_mut(listed).expect("Polish between tries");
    firing["deadline_at"] = json!("2026-12-14T08:01:00.000Z");
    assert_eq!(
        over_the_wire(&state).as_deref(),
        Some("between tries: firing 1, try 1 of 2 failed, next due 08:00:01, lands by 08:01")
    );
    state.pointer_mut(listed).expect("Polish between tries")["cancel_asked"] = json!(true);
    assert_eq!(over_the_wire(&state).as_deref(), Some(neither));

    // Over the wire too, and one that still waits is said before one whose
    // cancel was asked: a firing of Polish between tries, and one reserved.
    let state_line = |state: &serde_json::Value| {
        let (remote, _handle) = live_on(state.clone());
        let view = NetView::of_remote(&remote);
        state_line_of(&view, POLISH, TransitionState::Reserved, None)
    };
    assert_eq!(
        state_line(&state),
        "a firing between tries, its cancel asked"
    );
    state["transitions"]["Polish"]["reserved"] = json!([
        {"firing": 9, "reserved_at": "2026-12-14T08:00:00.000Z", "tokens": []}
    ]);
    assert_eq!(state_line(&state), RESERVED_LINE);
    state["transitions"]["Polish"]["reserved"][0]["cancel_asked"] = json!(true);
    assert_eq!(state_line(&state), "a firing reserved, its cancel asked");
    let between = state.pointer_mut(listed).expect("Polish between tries");
    between["cancel_asked"] = json!(false);
    assert_eq!(state_line(&state), BETWEEN_TRIES_LINE);
}
