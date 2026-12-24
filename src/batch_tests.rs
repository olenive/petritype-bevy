//! A transition that fires in batches, as the viewer reads, draws and tells
//! it (DESIGN §3.18, §3.19): on `kiln`, the conformance net whose `Throw`
//! fires in batches of 2 to 3, and on `studio`, whose `Throw` fires in
//! batches, waits for its launch and fails every try, each built in process
//! and served by the Rust runner's state machine, on a simulated clock
//! standing still at 08:00. No test sleeps.

use petritype::{Batch, Event, FiringId, Lent, NetBuilder, TakeArc, TransitionId};
use petritype_activity::{Activity, ActivitySettings, Entry};
use serde_json::{Value, json};

use crate::history_view::entry_text;
use crate::inspector::{between_tries_text, in_flight_text, reserved_text};
use crate::reader::NetView;
use crate::remote::testing::{
    kiln_net, kiln_registry, live_carrying, live_on, stand_at_eight, state_after,
};
use crate::remote::{Followed, Mirror, RemoteNet};
use crate::render::rows_of;

/// `kiln`'s `Load`, which waits for its launch, the first declared.
const LOAD: TransitionId = TransitionId::new(0);
/// `kiln`'s `Throw`, the last declared but `Inspect`; `studio`'s only
/// transition.
const THROW: TransitionId = TransitionId::new(4);
const STUDIO_THROW: TransitionId = TransitionId::new(0);

/// What the viewer tells of the firings of `reserving`, reserved, and of
/// `flying`, in flight and between tries, read through `view` as the
/// inspector reads it.
#[derive(Debug, Clone, PartialEq)]
struct Told {
    /// What the inspector says of `reserving`'s firings reserved, and of
    /// `flying`'s between tries and in flight.
    inspector: (Option<String>, Option<String>, String),
    /// Every firing reserved, in flight or between tries, by its id, with
    /// how many times it does its transition.
    times: Vec<(u64, Option<u32>)>,
}

impl Told {
    fn of(view: &NetView, reserving: TransitionId, flying: TransitionId) -> Self {
        let now = view.reading();
        let tries = view.transition(flying).expect("a transition").tries;
        let mut firings: Vec<FiringId> = view
            .firings_reserved()
            .into_iter()
            .map(|(firing, ..)| firing)
            .chain(
                view.firings_in_flight()
                    .into_iter()
                    .map(|(firing, ..)| firing),
            )
            .chain(
                view.firings_between_tries()
                    .into_iter()
                    .map(|each| each.firing),
            )
            .collect();
        firings.sort_by_key(|firing| firing.get());
        Told {
            inspector: (
                reserved_text(view, reserving, now),
                between_tries_text(view, (flying, tries), now),
                in_flight_text(view, (flying, tries), now),
            ),
            times: firings
                .into_iter()
                .map(|firing| (firing.get(), view.times(firing)))
                .collect(),
        }
    }
}

/// What every reader of `net` tells, which agree: the net in process, a
/// mirror of it as an inner view keeps one, the mirror `followed` that
/// followed the runner's notifications, and one that joined at the end,
/// reading the state the runner writes after `requests` (`nets` carrying
/// the net `name`).
#[track_caller]
fn agreed(
    net: &petritype::Net,
    followed: &RemoteNet,
    (nets, name, requests): (Vec<petritype_runner::NetEntry>, &str, &[(&str, Value)]),
    (reserving, flying): (TransitionId, TransitionId),
) -> Told {
    let local = Told::of(&NetView::of_local(net), reserving, flying);
    let mut inner = Followed::default();
    inner.mirror = Mirror::from_local(net, name);
    let view = NetView::of_mirror(&inner, NetView::of_local(net).epoch(), None);
    assert_eq!(
        Told::of(&view, reserving, flying),
        local,
        "a mirror of the net in process"
    );
    assert_eq!(
        Told::of(&NetView::of_remote(followed), reserving, flying),
        local,
        "followed over the wire"
    );
    let (joined, _handle) = live_on(state_after(nets, name, requests));
    assert_eq!(
        Told::of(&NetView::of_remote(&joined), reserving, flying),
        local,
        "read whole over the wire"
    );
    local
}

/// Sends `method` to the runner and reads what it brings.
fn ask(remote: &mut RemoteNet, method: &str, params: Value) {
    remote.request(method, params).expect("sent");
    remote.pump();
}

/// What the history's caption says of each reservation and launch among
/// `events`, the places and transitions named as `net` names them.
fn captions(net: &petritype::Net, events: impl IntoIterator<Item = Event>) -> Vec<String> {
    let names = Activity::from_net(net, ActivitySettings::default());
    events
        .into_iter()
        .filter(|event| matches!(event, Event::Reserved { .. } | Event::Launched { .. }))
        .filter_map(|event| Entry::from_event(&event))
        .map(|entry| entry_text(&entry, &names))
        .collect()
}

/// Throw's box draws its batch, `batch 2..3`, straight under its name, in
/// process and over the wire alike, as petritype-dot draws it, and the
/// hover tells what it means in petritype-dot's words; no other
/// transition of the kiln draws such a row.
#[test]
fn throw_draws_its_batch_in_process_and_over_the_wire_alike() {
    let net = kiln_net(&[], &[]);
    let remote = live_carrying(kiln_registry(), "kiln");
    let rows = |view: &NetView| -> Vec<(String, Vec<(String, String)>)> {
        view.transitions()
            .iter()
            .map(|summary| {
                let rows = rows_of(summary)
                    .into_iter()
                    .filter(|row| row.name != "transition name")
                    .map(|row| (row.text, row.what))
                    .collect();
                (summary.name.clone(), rows)
            })
            .collect()
    };
    let local = rows(&NetView::of_local(&net));
    assert_eq!(local, rows(&NetView::of_remote(&remote)), "alike");
    let none = Vec::new;
    assert_eq!(
        local,
        [
            ("Load".to_string(), vec![
                ("x2".to_string(), "auto-concurrency, up to 2 firings reserved, in flight or between tries at once".to_string()),
                (
                    "waits for launch".to_string(),
                    "a firing chosen is reserved, its tokens taken, and its transition function \
                     runs once it is launched"
                        .to_string()
                ),
            ]),
            ("Fire".to_string(), none()),
            ("Pack".to_string(), none()),
            ("Sell".to_string(), none()),
            ("Throw".to_string(), vec![(
                "batch 2..3".to_string(),
                "batch firing: each firing does the transition as many times as fit, from 2 to \
                 3, as one firing"
                    .to_string()
            )]),
            ("Inspect".to_string(), vec![
                ("x4".to_string(), "auto-concurrency, up to 4 firings reserved, in flight or between tries at once".to_string()),
                (
                    "waits for launch".to_string(),
                    "a firing chosen is reserved, its tokens taken, and its transition function \
                     runs once it is launched"
                        .to_string()
                ),
            ]),
        ]
    );
    let batch = Some(Batch {
        at_least: 2,
        at_most: Some(3),
    });
    assert_eq!(
        NetView::of_local(&net)
            .transition(THROW)
            .expect("Throw")
            .batch,
        batch
    );
    assert_eq!(
        NetView::of_remote(&remote)
            .transition(THROW)
            .expect("Throw")
            .batch,
        batch
    );
}

/// Two pots in Greenware and six lumps of clay: Load reserves the two
/// pots, and Throw, launched, takes all six lumps, 3 times of its batch,
/// its most. Every reader says Throw's firing in flight with its times,
/// `firing 2, 3 times`, and Load's reservation with none; and the
/// history's caption says the launch with its times, its place counting
/// every lump.
#[test]
fn a_throw_in_flight_is_said_with_its_times_and_a_load_reserved_with_none() {
    let lumps = ["l1", "l2", "l3", "l4", "l5", "l6"];
    let mut net = kiln_net(&["p1", "p2"], &lumps);
    net.record_events(true);
    net.fire(LOAD).expect("fires").expect("named");
    net.fire(THROW).expect("fires").expect("named");

    let mut requests: Vec<(&str, Value)> = Vec::new();
    for pot in ["p1", "p2"] {
        requests.push((
            "inject",
            json!({"place": "Greenware", "token": {"id": pot}}),
        ));
    }
    for lump in lumps {
        requests.push(("inject", json!({"place": "Clay", "token": {"id": lump}})));
    }
    requests.push(("fire", json!({"transition": "Load"})));
    requests.push(("fire", json!({"transition": "Throw"})));
    let mut followed = live_carrying(kiln_registry(), "kiln");
    for (method, params) in &requests {
        ask(&mut followed, method, params.clone());
    }

    let told = agreed(
        &net,
        &followed,
        (kiln_registry(), "kiln", &requests),
        (LOAD, THROW),
    );
    assert_eq!(
        told,
        Told {
            inspector: (
                Some("reserved: firing 1, 0.0 s".to_string()),
                None,
                "in flight: firing 2, 3 times, 0.0 s".to_string()
            ),
            times: vec![(1, None), (2, Some(3))],
        }
    );
    let said = [
        "reserved Load: Greenware -2",
        "launched Throw, 3 times: Clay -6",
    ];
    let events: Vec<Event> = net.drain_events().collect();
    assert_eq!(captions(&net, events), said);
    assert_eq!(
        captions(&net, followed.drain_events()),
        said,
        "over the wire"
    );
}

/// `studio`: `Clay`, five lumps, and `Pots`; `Throw` takes two lumps a
/// time into a pot a time, fires in batches, waits for its launch, runs
/// inline, and has 2 tries, each of which fails.
fn studio() -> petritype::Net {
    let mut b = NetBuilder::new();
    let clay = b.place::<u32>("Clay");
    let pots = b.place::<u32>("Pots");
    b.serializable(clay);
    b.serializable(pots);
    b.seed(clay, [1, 2, 3, 4, 5]);
    b.transition(
        "Throw",
        (TakeArc::new(clay).list_of(2).named("lumps"),),
        (pots.named("pots"),),
        |_: Vec<Lent<u32>>| -> Result<(Vec<u32>,), std::fmt::Error> { Err(std::fmt::Error) },
    )
    .batch()
    .waits_for_launch()
    .inline()
    .tries(2);
    let mut net = b.build().expect("studio builds");
    stand_at_eight(&mut net);
    net
}

/// The runner carrying `studio`.
fn studio_registry() -> Vec<petritype_runner::NetEntry> {
    vec![petritype_runner::NetEntry::new("studio", |_| Ok(studio()))]
}

/// Throw is reserved with two of its five lumps' pairs, 2 times; its
/// launch fails the first try, and the firing waits between tries. Every
/// reader says the reservation, then the firing between tries, with its
/// times, `firing 1, 2 times`; and the history's caption says the
/// reservation with its times and the launch, which tells none, without.
#[test]
fn a_batch_firing_reserved_then_between_tries_is_said_with_its_times() {
    let mut net = studio();
    net.record_events(true);
    let mut followed = live_carrying(studio_registry(), "studio");

    net.fire(STUDIO_THROW).expect("fires").expect("named");
    let fire = [("fire", json!({"transition": "Throw"}))];
    ask(&mut followed, "fire", fire[0].1.clone());
    let reserved = agreed(
        &net,
        &followed,
        (studio_registry(), "studio", &fire),
        (STUDIO_THROW, STUDIO_THROW),
    );
    assert_eq!(
        reserved,
        Told {
            inspector: (
                Some("reserved: firing 1, 2 times, 0.0 s".to_string()),
                None,
                "in flight: no".to_string()
            ),
            times: vec![(1, Some(2))],
        }
    );

    net.launch(STUDIO_THROW, petritype::control::Value::None)
        .expect("launches");
    let launch = [fire[0].clone(), ("launch", json!({"transition": "Throw"}))];
    ask(&mut followed, "launch", launch[1].1.clone());
    let between = agreed(
        &net,
        &followed,
        (studio_registry(), "studio", &launch),
        (STUDIO_THROW, STUDIO_THROW),
    );
    assert_eq!(
        between,
        Told {
            inspector: (
                None,
                Some(
                    "between tries: firing 1, 2 times, try 1 of 2 failed, next due 08:00:01"
                        .to_string()
                ),
                "in flight: no".to_string()
            ),
            times: vec![(1, Some(2))],
        }
    );
    let said = ["reserved Throw, 2 times: Clay -4", "launched Throw"];
    let events: Vec<Event> = net.drain_events().collect();
    assert_eq!(captions(&net, events), said);
    assert_eq!(
        captions(&net, followed.drain_events()),
        said,
        "over the wire"
    );
}
