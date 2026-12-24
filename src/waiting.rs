//! A transition that is enabled and not launching (DESIGN §3.18): drawn in
//! one look between idle and lit ([`TransitionState::Waiting`]), whatever
//! the reason, with the reason ([`WaitReason`]) on hover and in the
//! inspector. What outranks one, whether its guard, a filter, its priority
//! function or its timing failed, and when a timed one is due, is the
//! library's answer,
//! never worked out here; only whether the clock's reading has reached that
//! instant is.
//!
//! [`TransitionState::Waiting`]: crate::view::TransitionState::Waiting

use std::collections::{HashMap, HashSet};
use std::fmt;

use petritype::{FiringId, TransitionId};

use crate::clock::LaunchTime;
use crate::marked::{Marked, Said, Told};
use crate::reader::NetView;

/// Why a transition that is enabled is not launching now, as the hover and
/// the inspector say it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum WaitReason {
    /// A timed transition, enabled and not yet due by the net's clock:
    /// `waits for the clock, due 06:30`, as the libraries say what a net
    /// waits for, and the instant as the viewer writes one against
    /// `reading`, the clock's reading. Told before
    /// outranked: what priority holds back once it is due is told then.
    Clock {
        /// The instant it is due.
        due: LaunchTime,
        /// The clock's reading it is told against.
        reading: LaunchTime,
    },
    /// A transition of higher priority in its net is firable or has a
    /// firing in flight, and holds it back: `outranked by Dismiss (priority
    /// 1)`, or `outranked by firing 7 of Dismiss (priority 1)`, as the
    /// library names it; `outranked` where the source does not say.
    Outranked(Option<Outranker>),
    /// Firable, and every token it fits is in use: `waiting for a free
    /// token`.
    FreeToken,
    /// Firable, its tokens free, and its transition function does not fit
    /// the thread limit until a function on a thread returns:
    /// `waiting for a thread`.
    Thread,
    /// Its priority function failed, which makes it not firable and holds
    /// nothing back: `its priority function failed`. No wait: it is not
    /// drawn waiting.
    PriorityFailed,
    /// Its timing failed, which makes it not firable and holds nothing
    /// back, as a failed priority function does: `its timing failed`. No
    /// wait: it is not drawn waiting.
    TimingFailed,
    /// Its guard or one of its filters failed as its enabling was worked
    /// out, no binding found before it, which tells it not enabled and holds
    /// nothing back: `its guard or a filter failed`. Said of a transition drawn idle, as a failed
    /// priority function is.
    EnablingFailed,
}

/// What holds a transition back by priority, as the library names it: the
/// transition, the priority it holds it back with, and the firing in
/// flight when what outranks is one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Outranker {
    /// The outranking transition's name.
    pub(crate) name: String,
    /// The priority it holds the other back with.
    pub(crate) priority: f64,
    /// The firing in flight that outranks, when it is a firing and not a
    /// firable transition.
    pub(crate) firing: Option<FiringId>,
}

/// What a net as a whole waits for, as its source answers it: the answer's
/// words, for people, a runner's as they come and a net in process's with
/// each net inside named as a runner names it; its fields, the same for
/// either source, which the status line is composed from; and the instant
/// it waits for on the clock. Nothing is read from the words.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NetWaits {
    /// The words.
    pub(crate) words: String,
    /// The answer's fields, or `None` where they do not all read, and the
    /// words are shown as they are.
    pub(crate) told: Option<Told>,
    /// The instant of a wait for the clock, or of the clock beside a
    /// launch; `None` for any other.
    pub(crate) at: Option<LaunchTime>,
    /// Whether it is for something that has come due in a net a firing
    /// holds, which is said whatever is in flight: that firing is, as often
    /// as not.
    pub(crate) held: bool,
}

impl NetWaits {
    /// The library's answer of `net` ([`Net::waiting`](petritype::Net::waiting)),
    /// its words as a runner sends them ([`waiting`](crate::said::waiting)).
    pub(crate) fn of_local(net: &petritype::Net, waiting: &petritype::Waiting) -> Self {
        let at = match waiting {
            petritype::Waiting::Clock(clock) => Some(clock.at),
            petritype::Waiting::Launch(launch) => launch.clock.as_ref().map(|clock| clock.at),
            _ => None,
        };
        NetWaits {
            words: crate::said::waiting(net, waiting),
            told: Told::of_local(net, waiting),
            at,
            held: matches!(waiting, petritype::Waiting::Clock(clock) if clock.holder.is_some()),
        }
    }

    /// What the status line says of it, `reading` the net's clock's
    /// reading: `waiting: ` and the line composed from its fields, cut
    /// after `chars` characters, with the words on the hover; or the words
    /// as they are, cut so too, where its fields do not all read.
    pub(crate) fn said(&self, reading: LaunchTime, chars: usize) -> Said {
        let lead = "waiting: ";
        match &self.told {
            Some(told) => Said {
                line: Marked::of_plain(lead).then(told.line(reading).cut(chars)),
                sentence: Some(format!("{lead}{}", self.words)),
                full: None,
            },
            None => Said::as_is(format!(
                "{lead}{}",
                crate::controls::truncate(&self.words, chars)
            )),
        }
    }
}

impl fmt::Display for WaitReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WaitReason::Clock { due, reading } => write!(
                f,
                "waits for the clock, {}",
                crate::clock::due_words(*due, *reading)
            ),
            WaitReason::Outranked(Some(by)) => match by.firing {
                Some(firing) => write!(
                    f,
                    "outranked by firing {} of {} (priority {})",
                    firing.get(),
                    by.name,
                    by.priority
                ),
                None => write!(f, "outranked by {} (priority {})", by.name, by.priority),
            },
            WaitReason::Outranked(None) => f.write_str("outranked"),
            WaitReason::FreeToken => f.write_str("waiting for a free token"),
            WaitReason::Thread => f.write_str("waiting for a thread"),
            WaitReason::PriorityFailed => f.write_str("its priority function failed"),
            WaitReason::TimingFailed => f.write_str("its timing failed"),
            WaitReason::EnablingFailed => f.write_str("its guard or a filter failed"),
        }
    }
}

/// Which transitions of a net could launch now, and which are enabled and
/// not launching, with why.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Ready {
    /// The firable transitions ([`NetView::firable`]).
    pub(crate) firable: HashSet<TransitionId>,
    /// The transitions that are enabled and not launching, each with why:
    /// one that is not firable is outranked, as the library says, unless
    /// its priority function failed; one that is firable waits for a free
    /// token while every token it fits is in use, or for a thread while its
    /// transition function does not fit the thread limit.
    pub(crate) waiting: HashMap<TransitionId, WaitReason>,
    /// The enabled transitions whose priority function failed: not
    /// firable, and no wait.
    pub(crate) priority_failed: HashSet<TransitionId>,
    /// The enabled transitions whose timing failed: not firable, and no
    /// wait.
    pub(crate) timing_failed: HashSet<TransitionId>,
    /// The transitions whose guard or a filter failed as their enabling
    /// was worked out: not enabled where no binding was found before it,
    /// and else enabled as for the bindings found.
    pub(crate) enabling_failed: HashSet<TransitionId>,
}

impl Ready {
    /// What `net` says now.
    pub(crate) fn of(net: &NetView) -> Self {
        Ready::at(net, crate::clock::now())
    }

    /// What `net` says at `now`, the viewer's own time, against which its
    /// clock's reading is carried: a timed transition not firable and not
    /// yet due by that reading waits for the clock, before anything
    /// outranks it.
    pub(crate) fn at(net: &NetView, now: std::time::SystemTime) -> Self {
        let firable = net.firable_at(now);
        let reading = net.reading_at(now);
        let mut waiting = HashMap::new();
        let mut priority_failed = HashSet::new();
        let mut timing_failed = HashSet::new();
        for transition in net.enabled() {
            if !firable.contains(&transition) {
                if net.timing_failed(transition) {
                    timing_failed.insert(transition);
                } else if net.priority_failed(transition) {
                    priority_failed.insert(transition);
                } else if let Some(due) = net.due(transition).filter(|due| *due > reading) {
                    waiting.insert(transition, WaitReason::Clock { due, reading });
                } else {
                    waiting.insert(
                        transition,
                        WaitReason::Outranked(net.outranked_by(transition)),
                    );
                }
            } else if net.is_waiting_for_free_token(transition) {
                waiting.insert(transition, WaitReason::FreeToken);
            } else if net.is_waiting_for_thread_at(transition, now) {
                waiting.insert(transition, WaitReason::Thread);
            }
        }
        Ready {
            firable: firable.into_iter().collect(),
            waiting,
            priority_failed,
            timing_failed,
            enabling_failed: net.enabling_failures().into_iter().collect(),
        }
    }
}

/// Why `transition` of `net` is enabled and not launching, or `None` where
/// it is not: what the hover and the inspector say of it.
pub(crate) fn reason(net: &NetView, transition: TransitionId) -> Option<WaitReason> {
    let mut ready = Ready::of(net);
    // A guard or a filter that failed once a binding was found leaves the
    // transition enabled (protocol §5.2): what it waits for goes first.
    if let Some(why) = ready.waiting.remove(&transition) {
        return Some(why);
    }
    if ready.enabling_failed.contains(&transition) {
        return Some(WaitReason::EnablingFailed);
    }
    if ready.priority_failed.contains(&transition) {
        return Some(WaitReason::PriorityFailed);
    }
    if ready.timing_failed.contains(&transition) {
        return Some(WaitReason::TimingFailed);
    }
    None
}

#[cfg(test)]
mod tests {
    use petritype::{
        FiringId, Lent, NetBuilder, NetError, Priority, ReadArc, TakeArc, TransitionId,
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::mirror::transition_state;
    use crate::remote::testing::live_on;
    use crate::view::TransitionState;

    /// Every transition's state as drawn, by `ready`, none failed or
    /// chosen by a step.
    fn states(net: &NetView, ready: &Ready, ids: &[TransitionId]) -> Vec<TransitionState> {
        ids.iter()
            .map(|&id| transition_state(net, id, false, &[], ready))
            .collect()
    }

    /// A firable transition whose function does not fit the thread limit,
    /// its tokens free, is drawn waiting, and waits for a thread, as the
    /// library says; the thread limit and what of it is in use are read as
    /// the inspector shows them. Once the function on the thread has
    /// landed, it is lit again.
    #[test]
    fn a_transition_whose_function_does_not_fit_the_thread_limit_waits_for_a_thread() {
        // Hold's transition function waits at the gate, on the one thread
        // the thread limit allows.
        let gate = crate::gate::Gate::default();
        let holding = gate.clone();
        let mut b = NetBuilder::new();
        let first = b.place::<u32>("First");
        let second = b.place::<u32>("Second");
        b.seed(first, [1]);
        b.seed(second, [2]);
        let hold = b
            .transition(
                "Hold",
                (TakeArc::new(first).named("n"),),
                (),
                move |_: Lent<u32>| holding.wait(),
            )
            .id();
        let other = b
            .transition(
                "Other",
                (TakeArc::new(second).named("n"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let mut net = b.build().expect("the net builds");
        let one = petritype::Launch {
            threads: std::num::NonZeroUsize::new(1),
            wait: false,
        };
        let firing = net
            .fire_with(hold, one)
            .expect("Hold launches")
            .expect("named");

        let view = NetView::of_local(&net);
        let ready = Ready::of(&view);
        assert!(view.is_waiting_for_thread(other));
        assert_eq!(ready.waiting, HashMap::from([(other, WaitReason::Thread)]));
        assert_eq!(
            states(&view, &ready, &[hold, other]),
            [TransitionState::Running, TransitionState::Waiting]
        );
        assert_eq!(
            reason(&view, other).map(|why| why.to_string()).as_deref(),
            Some("waiting for a thread")
        );
        let threads = view.thread_limit().expect("a net in process says it");
        assert_eq!(threads, crate::reader::ThreadLimit::new(1, vec![(1, 1)]));
        assert_eq!(
            crate::inspector::thread_limit_rows(&threads),
            [
                "threads: 1 of 1 in use",
                "functions on threads: 1 at 1 per thread"
            ]
        );

        gate.open();
        let landed = net.wait(&[firing]).expect("of this net");
        assert!(landed[0].landed(), "it lands");
        let view = NetView::of_local(&net);
        let ready = Ready::of(&view);
        assert!(ready.waiting.is_empty(), "{:?}", ready.waiting);
        assert!(ready.firable.contains(&other));
        assert_eq!(
            crate::inspector::thread_limit_rows(&view.thread_limit().expect("said")),
            ["threads: 0 of 1 in use"]
        );
    }

    /// An enabled transition that one of higher priority holds back is
    /// drawn waiting, between idle and lit, and outranked by the
    /// transition the library names when asked to launch it, with the
    /// priority it holds it back with: the first firable one, or, where
    /// none is firable, the earliest launched firing in flight, by its id,
    /// at the priority of its launch, a function's among them.
    #[test]
    fn an_outranked_transition_waits_named_by_what_outranks_it_as_the_library_names_it() {
        // Dismiss waits at the gate, so that it stays in flight while a
        // refused fire lands what has returned.
        let gate = crate::gate::Gate::default();
        let build = |dismiss: Priority| {
            let dismissing = gate.clone();
            let mut b = NetBuilder::new();
            let jobs = b.place::<u32>("Jobs");
            let calls = b.place::<u32>("Calls");
            b.seed(jobs, [3]);
            b.seed(calls, [1, 2]);
            let work = b
                .transition(
                    "Work",
                    (TakeArc::new(jobs).named("job"),),
                    (),
                    |_: Lent<u32>| {},
                )
                .id();
            let dismiss = b
                .transition(
                    "Dismiss",
                    (TakeArc::new(calls).named("call"),),
                    (),
                    move |_: Lent<u32>| dismissing.wait(),
                )
                .priority(dismiss)
                .id();
            (b.build().expect("the net builds"), work, dismiss)
        };
        let (mut net, work, dismiss) = build(Priority::from(1.0));
        let view = NetView::of_local(&net);
        let ready = Ready::of(&view);
        let by = |name: &str, priority: f64| {
            WaitReason::Outranked(Some(Outranker {
                name: name.into(),
                priority,
                firing: None,
            }))
        };
        let by_firing = |name: &str, priority: f64, firing: FiringId| {
            WaitReason::Outranked(Some(Outranker {
                name: name.into(),
                priority,
                firing: Some(firing),
            }))
        };
        assert_eq!(ready.waiting, HashMap::from([(work, by("Dismiss", 1.0))]));
        assert_eq!(
            states(&view, &ready, &[work, dismiss]),
            [TransitionState::Waiting, TransitionState::Enabled]
        );
        assert_eq!(
            ready.waiting[&work].to_string(),
            "outranked by Dismiss (priority 1)"
        );
        let Err(NetError::Outranked(refused)) = net.fire(work) else {
            panic!("Work is outranked");
        };
        assert_eq!(
            (refused.by_name.as_str(), refused.by_priority),
            ("Dismiss", 1.0)
        );

        // Dismiss in flight, and so not enabled: nothing is firable, and its
        // firing holds Work back.
        let firing = net.fire(dismiss).expect("Dismiss launches").expect("named");
        let view = NetView::of_local(&net);
        let ready = Ready::of(&view);
        assert!(ready.firable.is_empty());
        assert_eq!(
            ready.waiting,
            HashMap::from([(work, by_firing("Dismiss", 1.0, firing.id()))])
        );
        assert_eq!(
            ready.waiting[&work].to_string(),
            format!(
                "outranked by firing {} of Dismiss (priority 1)",
                firing.id().get()
            )
        );
        let Err(NetError::Outranked(refused)) = net.fire(work) else {
            panic!("Work is outranked by a firing in flight");
        };
        assert!(refused.in_flight);
        assert_eq!(refused.by_name, "Dismiss");
        gate.let_through(1);
        let landed = net.wait(&[firing]).expect("of this net");
        assert!(landed[0].landed(), "it lands");

        // A firing keeps the priority of its launch, which the library
        // names, a function's as a number's.
        let (mut net, work, dismiss) =
            build(Priority::function("urgent", ("call",), |_: &u32| 1.0));
        let firing = net.fire(dismiss).expect("Dismiss launches").expect("named");
        let view = NetView::of_local(&net);
        let ready = Ready::of(&view);
        assert_eq!(
            ready.waiting,
            HashMap::from([(work, by_firing("Dismiss", 1.0, firing.id()))])
        );
        gate.open();
    }

    /// A firable transition every token of which is in use, here read by a
    /// firing in flight, waits for a free token: drawn waiting, and said
    /// so. A transition whose priority function fails is not firable and
    /// holds nothing back, which is no wait: it stays idle, not outranked,
    /// and says its priority function failed.
    #[test]
    fn a_firable_transition_waiting_for_a_free_token_waits_and_a_failing_priority_does_not() {
        let mut b = NetBuilder::new();
        let light = b.place::<u32>("Light");
        let looks = b.place::<()>("Looks");
        b.seed(light, [1]);
        b.seed(looks, [()]);
        let look = b
            .transition(
                "Look",
                (
                    TakeArc::new(looks).named("look"),
                    ReadArc::new(light).named("light"),
                ),
                (),
                |_: Lent<()>, _: &u32| {},
            )
            .id();
        let change = b
            .transition(
                "Change",
                (TakeArc::new(light).named("light"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let mut net = b.build().expect("the net builds");
        // In flight until a call of the net lands it, its function returned
        // or not.
        net.fire(look).expect("Look launches").expect("named");
        let view = NetView::of_local(&net);
        assert!(view.is_waiting_for_free_token(change));
        let ready = Ready::of(&view);
        assert_eq!(
            ready.waiting,
            HashMap::from([(change, WaitReason::FreeToken)])
        );
        assert_eq!(
            ready.waiting[&change].to_string(),
            "waiting for a free token"
        );
        assert_eq!(
            states(&view, &ready, &[look, change]),
            [TransitionState::Running, TransitionState::Waiting]
        );

        let mut b = NetBuilder::new();
        let odd = b.place::<u32>("Odd");
        let jobs = b.place::<u32>("Jobs");
        b.seed(odd, [7]);
        b.seed(jobs, [1]);
        let broken = b
            .transition(
                "Broken",
                (TakeArc::new(odd).named("odd"),),
                (),
                |_: Lent<u32>| {},
            )
            .priority(Priority::function("nan", ("odd",), |_: &u32| f64::NAN))
            .id();
        let work = b
            .transition(
                "Work",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let net = b.build().expect("the net builds");
        let view = NetView::of_local(&net);
        let ready = Ready::of(&view);
        assert!(ready.waiting.is_empty(), "{:?}", ready.waiting);
        assert_eq!(ready.priority_failed, HashSet::from([broken]));
        assert_eq!(
            states(&view, &ready, &[broken, work]),
            [TransitionState::Idle, TransitionState::Enabled]
        );
        assert_eq!(reason(&view, broken), Some(WaitReason::PriorityFailed));
        assert_eq!(reason(&view, work), None);
        assert_eq!(
            crate::controls::state_line(TransitionState::Idle, Some(&WaitReason::PriorityFailed)),
            "its priority function failed"
        );
    }

    /// A transition whose guard fails as its enabling is worked out is not
    /// enabled, as the library tells it, and holds nothing back: drawn idle
    /// as one whose priority function failed is, and saying that its guard
    /// or a filter failed, in a net in process. The panic goes no further
    /// than the library's status.
    #[test]
    fn a_transition_whose_guard_fails_is_idle_and_says_so() {
        use petritype::Guard;
        let mut b = NetBuilder::new();
        let odd = b.place::<u32>("Odd");
        let jobs = b.place::<u32>("Jobs");
        b.seed(odd, [7]);
        b.seed(jobs, [1]);
        let broken = b
            .transition(
                "Broken",
                (TakeArc::new(odd).named("odd"),),
                (),
                |_: Lent<u32>| {},
            )
            .guard(Guard::function("broken", ("odd",), |_: &u32| -> bool {
                panic!("the guard fails")
            }))
            .id();
        let work = b
            .transition(
                "Work",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let net = b.build().expect("the net builds");
        let view = NetView::of_local(&net);
        assert_eq!(view.enabling_failures(), [broken]);
        assert_eq!(view.enabled(), [work], "not enabled");
        let ready = Ready::of(&view);
        assert!(ready.waiting.is_empty(), "{:?}", ready.waiting);
        assert_eq!(ready.enabling_failed, HashSet::from([broken]));
        assert_eq!(
            states(&view, &ready, &[broken, work]),
            [TransitionState::Idle, TransitionState::Enabled]
        );
        assert_eq!(reason(&view, broken), Some(WaitReason::EnablingFailed));
        assert_eq!(reason(&view, work), None);
        assert_eq!(
            crate::controls::state_line(TransitionState::Idle, Some(&WaitReason::EnablingFailed)),
            "its guard or a filter failed"
        );
    }

    /// The hover and the inspector say a waiting transition's state as why
    /// it waits, and any other state by its name.
    #[test]
    fn a_waiting_transitions_state_is_said_as_why_it_waits() {
        use crate::controls::{state_line, transition_tip};
        let by = WaitReason::Outranked(Some(Outranker {
            name: "Dismiss".into(),
            priority: 1.0,
            firing: None,
        }));
        assert_eq!(
            transition_tip(
                None,
                Some(state_line(TransitionState::Waiting, Some(&by))),
                None
            ),
            "\noutranked by Dismiss (priority 1)"
        );
        assert_eq!(
            state_line(TransitionState::Waiting, Some(&WaitReason::FreeToken)),
            "waiting for a free token"
        );
        assert_eq!(state_line(TransitionState::Waiting, None), "waiting");
        assert_eq!(
            state_line(TransitionState::Enabled, Some(&WaitReason::FreeToken)),
            "enabled"
        );
    }

    /// A state with every field the protocol always sends, of a net whose
    /// transitions `Dismiss`, `Rush` and `Work` take from places of their
    /// own, with the priorities they declare and their states.
    fn state(declared: [Value; 3], states: [Value; 3]) -> Value {
        let names = ["Dismiss", "Rush", "Work"];
        let transitions: Vec<Value> = names
            .iter()
            .zip(declared)
            .map(|(name, priority)| {
                json!({"name": name, "runs": "thread", "waits_for_launch": false, "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false,
                       "auto_concurrency": 1, "per_thread": 1, "priority": priority})
            })
            .collect();
        let places: Vec<Value> = names
            .iter()
            .map(|name| {
                json!({"name": format!("{name} In"), "type_name": "u32",
                               "serializable": true})
            })
            .collect();
        let arcs: Vec<Value> = names
            .iter()
            .map(|name| {
                json!({"name": "in", "place": format!("{name} In"), "transition": name,
                               "direction": "in", "does": "take"})
            })
            .collect();
        let marking: serde_json::Map<String, Value> = names
            .iter()
            .map(|name| {
                (format!("{name} In"),
                 json!({"count": 1, "tokens": [{"id": format!("{}", name.len()), "label": "1"}]}))
            })
            .collect();
        let told: serde_json::Map<String, Value> = names
            .iter()
            .zip(states)
            .map(|(name, state)| (name.to_string(), state))
            .collect();
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "roll-call", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {"places": places, "transitions": transitions, "arcs": arcs,
                         "tie_break": "first_declared"},
            "transitions": told,
            "marking": {"places": marking},
            "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                         "last_landed": null, "last_progress_at": null},
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    /// A transition's state as a runner tells it, enabled or not, with
    /// `firing` in flight, and `outranked_by` or `priority_failed` when
    /// given.
    fn told(enabled: bool, waiting: bool, firable: bool, firing: Option<u64>) -> Value {
        let in_flight: Vec<Value> = firing
            .map(|firing| {
                json!({"firing": firing, "launched_at": "2026-12-08T10:00:00.000Z",
                       "tokens": []})
            })
            .into_iter()
            .collect();
        json!({"switched_on": true, "enabled": enabled, "reserved": [], "in_flight": in_flight, "between_tries": [],
               "enabling_degree": u32::from(enabled && !waiting),
               "waiting_for_free_token": waiting, "firable": firable, "waiting_for_thread": false,
               "counts": {"reserved": u32::from(firing.is_some()), "launched": u32::from(firing.is_some()), "landed": 0, "failed": 0}})
    }

    /// `state` outranked by what `by` says, as the wire tells it.
    fn outranked(mut state: Value, by: Value) -> Value {
        state["outranked_by"] = by;
        state
    }

    /// On a runner a waiting transition says why as the wire tells it: what
    /// outranks it, a transition or a firing in flight, by the library's
    /// answer; that it waits for a free token, or for a thread. One whose
    /// priority function failed says so and is not drawn waiting, though
    /// it is not firable.
    #[test]
    fn on_a_runner_a_waiting_transition_says_why_as_the_wire_tells() {
        let reasons = |state: Value| {
            let (remote, _handle) = live_on(state);
            let view = NetView::of_remote(&remote);
            let ready = Ready::of(&view);
            let ids: Vec<TransitionId> = (0..3).map(TransitionId::new).collect();
            let drawn = states(&view, &ready, &ids);
            let said: Vec<Option<String>> = ids
                .iter()
                .map(|&id| reason(&view, id).map(|why| why.to_string()))
                .collect();
            (drawn, said)
        };
        use TransitionState::{Enabled, Idle, Running, Waiting};

        let by_dismiss = json!({"transition": "Dismiss", "priority": 1.0});
        let (drawn, said) = reasons(state(
            [json!(1.0), json!("urgency"), json!(0.0)],
            [
                told(true, false, true, None),
                outranked(told(true, false, false, None), by_dismiss.clone()),
                outranked(told(true, false, false, None), by_dismiss),
            ],
        ));
        assert_eq!(drawn, [Enabled, Waiting, Waiting]);
        let by_dismiss = Some("outranked by Dismiss (priority 1)".to_string());
        assert_eq!(said, [None, by_dismiss.clone(), by_dismiss]);

        let by_rush = json!({"transition": "Rush", "priority": 2.5});
        let (drawn, said) = reasons(state(
            [json!(0.0), json!("urgency"), json!(0.0)],
            [
                outranked(told(true, false, false, None), by_rush.clone()),
                told(true, true, true, None),
                outranked(told(true, false, false, None), by_rush),
            ],
        ));
        assert_eq!(drawn, [Waiting, Waiting, Waiting]);
        let by_rush = Some("outranked by Rush (priority 2.5)".to_string());
        assert_eq!(
            said,
            [
                by_rush.clone(),
                Some("waiting for a free token".to_string()),
                by_rush
            ]
        );

        // A firable transition whose function does not fit the thread
        // limit, as the wire tells it.
        let mut for_a_thread = told(true, false, true, None);
        for_a_thread["waiting_for_thread"] = json!(true);
        let (drawn, said) = reasons(state(
            [json!(0.0), json!(0.0), json!(0.0)],
            [
                told(true, false, true, None),
                for_a_thread,
                told(false, false, false, None),
            ],
        ));
        assert_eq!(drawn, [Enabled, Waiting, Idle]);
        assert_eq!(said, [None, Some("waiting for a thread".to_string()), None]);

        // A priority function that failed: not firable, holding nothing
        // back, and no wait.
        let mut failed = told(true, false, false, None);
        failed["priority_failed"] = json!(true);
        let (drawn, said) = reasons(state(
            [json!(0.0), json!("urgency"), json!(0.0)],
            [
                told(true, false, true, None),
                failed,
                told(false, false, false, None),
            ],
        ));
        assert_eq!(drawn, [Enabled, Idle, Idle]);
        assert_eq!(
            said,
            [None, Some("its priority function failed".to_string()), None]
        );

        // A firing in flight that a reader never saw launch, named by the
        // wire with the priority of its launch.
        let (drawn, said) = reasons(state(
            [json!("urgency"), json!(0.0), json!(0.0)],
            [
                told(false, false, false, Some(7)),
                outranked(
                    told(true, false, false, None),
                    json!({"transition": "Dismiss", "priority": 5.0, "firing": 7}),
                ),
                told(false, false, false, None),
            ],
        ));
        assert_eq!(drawn, [Running, Waiting, Idle]);
        assert_eq!(
            said,
            [
                None,
                Some("outranked by firing 7 of Dismiss (priority 5)".to_string()),
                None
            ],
            "held by a firing in flight"
        );
    }

    /// On a runner a transition whose guard or a filter failed says so as
    /// the wire tells it, `enabling_failed`, and is drawn idle as one whose
    /// priority function failed is: by the state, and by each `enabled`
    /// that names it, one that leaves it out ending it.
    #[test]
    fn on_a_runner_a_transition_whose_guard_failed_says_so_while_the_wire_tells_it() {
        use TransitionState::{Enabled, Idle};
        let mut failed = told(false, false, false, None);
        failed["enabling_failed"] = json!(true);
        let (mut remote, handle) = live_on(state(
            [json!(0.0), json!(0.0), json!(0.0)],
            [
                told(true, false, true, None),
                failed,
                told(false, false, false, None),
            ],
        ));
        let rush = TransitionId::new(1);
        let reasons = |remote: &crate::remote::RemoteNet| {
            let view = NetView::of_remote(remote);
            let ready = Ready::of(&view);
            (
                view.enabling_failures().contains(&rush),
                states(&view, &ready, &[rush])[0],
                reason(&view, rush).map(|why| why.to_string()),
            )
        };
        let failing = (true, Idle, Some("its guard or a filter failed".to_string()));
        assert_eq!(reasons(&remote), failing, "the state's");
        let tell = |entry: Value, version: u64| {
            handle.push(
                json!({"method": "enabled", "params": {"transitions": {"Rush": entry},
                                                        "marking_stamp": version,
                                                        "running": false, "running_stamp": 0}})
                .to_string(),
            );
        };
        tell(
            json!({"enabling_degree": 1, "waiting_for_free_token": false, "firable": true,
                   "waiting_for_thread": false}),
            4,
        );
        remote.pump();
        assert_eq!(reasons(&remote), (false, Enabled, None), "left out");
        tell(
            json!({"enabling_degree": 0, "waiting_for_free_token": false, "firable": false,
                   "waiting_for_thread": false, "enabling_failed": true}),
            5,
        );
        remote.pump();
        assert_eq!(reasons(&remote), failing, "told again");
        // Failed once a binding was found: enabled as for that binding, lit
        // where it is firable and waiting as any where it is outranked.
        let mut found = json!({"enabling_degree": 1, "waiting_for_free_token": false,
                               "firable": true, "waiting_for_thread": false,
                               "enabling_failed": true});
        tell(found.clone(), 5);
        remote.pump();
        assert_eq!(reasons(&remote).1, Enabled, "lit");
        assert!(NetView::of_remote(&remote).enabled().contains(&rush));
        found["firable"] = json!(false);
        found["outranked_by"] = json!({"transition": "Dismiss", "priority": 1.0});
        tell(found, 5);
        remote.pump();
        let outranked = Some("outranked by Dismiss (priority 1)".to_string());
        assert_eq!(
            reasons(&remote),
            (true, TransitionState::Waiting, outranked),
            "it waits for what outranks it"
        );
    }

    /// A transition whose guard fails, served by the Rust runner's state
    /// machine, is said as the same net in process says it.
    #[test]
    fn the_rust_runner_tells_a_guard_that_failed_as_a_net_in_process_does() {
        use crate::remote::testing::live_carrying;
        use petritype::Guard;
        fn broken() -> petritype::Net {
            let mut b = NetBuilder::new();
            let odd = b.place::<u32>("Odd");
            b.seed(odd, [7]);
            b.transition(
                "Broken",
                (TakeArc::new(odd).named("odd"),),
                (),
                |_: Lent<u32>| {},
            )
            .guard(Guard::function("broken", ("odd",), |_: &u32| -> bool {
                panic!("the guard fails")
            }));
            b.build().expect("the net builds")
        }
        let entry =
            petritype_runner::NetEntry::new("broken", |_: &petritype_runner::Params| Ok(broken()));
        let remote = live_carrying(vec![entry], "broken");
        let net = broken();
        let broken_id = TransitionId::new(0);
        let said = |view: &NetView| {
            (
                view.enabling_failures().contains(&broken_id),
                view.enabled(),
                reason(view, broken_id).map(|why| why.to_string()),
            )
        };
        let local = said(&NetView::of_local(&net));
        assert_eq!(
            local,
            (
                true,
                Vec::new(),
                Some("its guard or a filter failed".to_string())
            )
        );
        assert_eq!(said(&NetView::of_remote(&remote)), local, "the runner's");
    }

    /// The loaded net's `enabled` telling its `threads` alone, at `version`.
    fn tell_threads(handle: &crate::remote::ScriptedHandle, threads: Value, version: u64) {
        handle.push(
            json!({"method": "enabled", "params": {"transitions": {}, "threads": threads,
                                                    "marking_stamp": version,
                                                    "running": false, "running_stamp": 0}})
            .to_string(),
        );
    }

    /// While the loaded net's `threads` says the system refuses a thread,
    /// every firable transition whose function runs on a thread waits for
    /// one, drawn waiting and said as one at the thread limit is, whatever
    /// its own entry says; an inline function, and a transition that is
    /// not firable, do not. A state says it, and the loaded net's `enabled`,
    /// carrying `threads` alone, begins and ends it. The inspector says it
    /// beside what is in use.
    #[test]
    fn while_the_system_refuses_a_thread_each_firable_function_on_one_waits() {
        use TransitionState::{Enabled, Idle, Waiting};
        let mut refusing = state(
            [json!(0.0), json!(0.0), json!(0.0)],
            [
                told(true, false, true, None),
                told(true, false, true, None),
                told(false, false, false, None),
            ],
        );
        refusing["topology"]["transitions"][1]["runs"] = json!("inline");
        refusing["threads"] = json!({"limit": 4, "in_use": [[1, 1]], "refused": true});
        let (mut remote, handle) = live_on(refusing);
        let ids: Vec<TransitionId> = (0..3).map(TransitionId::new).collect();
        let drawn = |remote: &crate::remote::RemoteNet| {
            let view = NetView::of_remote(remote);
            let ready = Ready::of(&view);
            let said: Vec<Option<String>> = ids
                .iter()
                .map(|&id| reason(&view, id).map(|why| why.to_string()))
                .collect();
            (states(&view, &ready, &ids), said)
        };
        let thread = Some("waiting for a thread".to_string());
        assert_eq!(
            drawn(&remote),
            (
                vec![Waiting, Enabled, Idle],
                vec![thread.clone(), None, None]
            ),
            "as the state says"
        );
        let threads = NetView::of_remote(&remote)
            .thread_limit()
            .expect("the state says");
        assert_eq!(
            crate::inspector::thread_limit_rows(&threads),
            [
                "threads: 1 of 4 in use",
                "functions on threads: 1 at 1 per thread",
                "the system refuses a thread"
            ]
        );

        tell_threads(&handle, json!({"limit": 4, "in_use": []}), 3);
        remote.pump();
        assert_eq!(
            drawn(&remote),
            (vec![Enabled, Enabled, Idle], vec![None, None, None]),
            "the refusal ended"
        );
        assert_eq!(
            crate::inspector::thread_limit_rows(
                &NetView::of_remote(&remote).thread_limit().expect("said")
            ),
            ["threads: 0 of 4 in use"]
        );
        tell_threads(
            &handle,
            json!({"limit": 4, "in_use": [], "refused": true}),
            3,
        );
        remote.pump();
        assert_eq!(
            drawn(&remote),
            (vec![Waiting, Enabled, Idle], vec![thread, None, None]),
            "the refusal begun again"
        );
    }

    /// A net inside the loaded one goes by the loaded net's word on the
    /// system's refusal of a thread, its `enabled` included, since its own
    /// entries are not told again when the refusal alone changes: its
    /// firable `Sit`, on a thread, waits for one while the refusal holds,
    /// and is lit once it ends, its state read once only.
    #[test]
    fn a_net_inside_waits_for_a_thread_while_the_loaded_net_says_one_is_refused() {
        use crate::remote::testing::{CABIN, cabin, city, transition_state};
        use petritype::{PlaceId, TokenId};
        let (mut remote, handle) = live_on(city(1));
        let view = remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("the cabin opens");
        let mut inside = cabin(1);
        inside["transitions"] = json!({"Sit": transition_state(1)});
        assert_eq!(inside["nested_id"], json!(CABIN));
        crate::remote::testing::answer(&handle, inside);
        remote.pump();
        let sit = TransitionId::new(0);
        let drawn = |remote: &crate::remote::RemoteNet| {
            let net = remote.inner_net_view(view).expect("the cabin's view");
            let ready = Ready::of(&net);
            let said = reason(&net, sit).map(|why| why.to_string());
            (states(&net, &ready, &[sit])[0], said, net.enabled_key())
        };
        let (state, said, before) = drawn(&remote);
        assert_eq!((state, said), (TransitionState::Enabled, None));

        tell_threads(
            &handle,
            json!({"limit": 4, "in_use": [], "refused": true}),
            3,
        );
        remote.pump();
        let (state, said, refusing) = drawn(&remote);
        assert_eq!(
            (state, said.as_deref()),
            (TransitionState::Waiting, Some("waiting for a thread"))
        );
        assert_ne!(refusing, before, "what is drawn is worked out again");
        assert!(
            remote
                .inner_net_view(view)
                .and_then(|net| net.thread_limit())
                .is_some_and(|threads| threads.refused),
            "the inspector of the cabin says it"
        );

        tell_threads(&handle, json!({"limit": 4, "in_use": []}), 3);
        remote.pump();
        let (state, said, _) = drawn(&remote);
        assert_eq!((state, said), (TransitionState::Enabled, None));
        assert!(handle.sent_requests().is_empty(), "nothing read again");
    }
}
