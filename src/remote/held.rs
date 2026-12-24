//! What arrives for a net while a whole state of it is on its way
//! (DESIGN §4.1): kept, and applied once the state is in.
//!
//! A net's whole state is read with `get_state`, and until the answer comes
//! its mirror applies nothing of the stamp rule's (`apply_with`). On a pipe
//! nothing is lost by that: the net process writes every line before the
//! answer that the answer reflects, so all that came meanwhile is at or below
//! the state's stamp. Over a relay the stream can bring an event the
//! worker made after it read the state, ahead of the read's answer; dropped,
//! it left the mirror behind until the net next moved. So what the stamp
//! rule would have applied is kept instead ([`Held`]), and once the state is
//! installed it is applied in the order it came, by the same rule: what the
//! state reflects applies nothing, the next stamp applies, and a jump past
//! it is a gap, which reads the state again and ends the replay, the fresh
//! read reflecting the rest. One rule for every transport: on a pipe each
//! kept event turns out stale and applies nothing.
//!
//! By kind:
//!
//! - **State notifications** of the net (`launched`, `landed`,
//!   `failed`, `added`, `removed`, `mutated`, `hidden`,
//!   `switched`, `param_changed`), its own or a `nested` one unwrapped for an
//!   inner view: kept, and applied by their marking stamp.
//! - **Changes of its ports another net told** (a subnet's view told by the
//!   net around it, or that net told by the subnet), at the stamp given
//!   for this net: kept, and applied by that stamp.
//! - **`enabled`**, which moves no stamp and is applied to the mirror as
//!   it comes, each transition it names to what it says: kept, and applied
//!   once the state is in only if its stamp is at or above the state's.
//!   One at the state's stamp may come after the read: an `advance`, a
//!   `set_clock_rate` and a reading of external state change what is
//!   enabled and move no stamp. One written before the read is applied
//!   again over a state that already shows it, or that a later one,
//!   kept too, puts right, since every change of an entry is told.
//! - **`clock`** of the loaded net, which moves no stamp either: read as
//!   it comes, against the viewer's time then, kept, and once the state is
//!   in, applied in the order they came if at or above the state's
//!   stamp, for the same reason. Applied at once, as it was, the state
//!   read before an `advance` put the clock back where it stood.
//! - **`reloaded`** is not kept: as before, it asks for a fresh state at
//!   once, which supersedes the read on its way, so what was kept before it
//!   is dropped (the fresh read reflects it), and what comes after it is
//!   kept for the fresh read. Its generation is therefore never weighed.
//! - **A line of a net inside**, for the count of the token or the subnet
//!   place that holds that net, whose own stamp the line does not move:
//!   kept apart, as its nested id, its own marking stamp and what it put in
//!   ([`InsideLine`]), and counted once the state is in, unless the state
//!   lists the net at that stamp or a later one. Past [`HELD_EVENTS`] of
//!   them the oldest go, the likeliest to be in the state.
//! - **Everything else** is handled as it comes, as before: `idle`,
//!   `execution_stopped` and `load_progress` (logged, the controls told),
//!   `heartbeat` (kept as the last heartbeat across the state), `stream_gap`
//!   and `projection` (the relay's word), and every notification's
//!   `running`, which its own stamp orders (`running`).
//!
//! What is kept is dropped when a fresh read is sent (it reflects all of
//! it), when the read is refused or the net is let go, and past
//! [`HELD_EVENTS`], when the net is read afresh as after a gap. The loaded
//! net's notifications take their places on the history's sequence as they
//! are applied, once each: nothing of them was recorded when they came.

use std::collections::BTreeMap;

use bevy::prelude::*;

use crate::viewer_log::LogKind;

use super::mirror::{InsideLine, Told};
use super::record::{self, NetChange};
use super::wire::{Enabling, Notification};
use super::{Followed, Phase, RemoteNet, Scope};
use crate::clock::NetClock;

/// The most kept for one net while its state is on its way, half of what
/// the relay's inbox holds unread before it drops for a gap: about a second
/// of the busiest stream a worker sends. Past it, everything kept is
/// dropped and the state is read afresh.
pub(crate) const HELD_EVENTS: usize = 10_000;

/// One thing kept for a net while its whole state is on its way.
#[derive(Debug, Clone)]
pub(crate) enum Held {
    /// A state notification of the net, applied by its marking stamp;
    /// boxed, as the largest by far.
    Event(Box<Notification>),
    /// Changes of its ports the net on the other side told, at the stamp
    /// given for this net.
    Told {
        stamp: u64,
        changes: Vec<Told>,
        tell: bool,
    },
    /// An `enabled`'s changes, as of the stamp it names.
    Enabled {
        stamp: u64,
        transitions: BTreeMap<String, Enabling>,
        threads: Option<super::wire::ThreadLimit>,
    },
    /// The loaded net's clock as a `clock` told it, read when it came, at
    /// the stamp it names.
    Clock { stamp: u64, clock: Option<NetClock> },
}

impl Followed {
    /// Keeps a line of the net `nested_id`, inside this one, until the state
    /// of this one is in: past [`HELD_EVENTS`] in place of the oldest.
    pub(crate) fn hold_inside(&mut self, nested_id: &str, line: InsideLine) {
        if self.held_inside.len() >= HELD_EVENTS {
            self.held_inside.pop_front();
        }
        self.held_inside.push_back((nested_id.to_string(), line));
    }
}

impl RemoteNet {
    /// Whether a whole state of the net `scope` is on its way: what the
    /// stamp rule would apply to it waits for it.
    pub(crate) fn awaits_state(&self, scope: Scope) -> bool {
        self.followed(scope)
            .is_some_and(|net| net.awaiting_state.is_some())
    }

    /// Keeps `item` for the net `scope` until its state is in. Past
    /// [`HELD_EVENTS`] everything kept is dropped, and the state is read
    /// afresh, as after a gap.
    pub(crate) fn hold(&mut self, scope: Scope, item: Held) {
        let Some(net) = self.followed_mut(scope) else {
            return;
        };
        if net.held.len() < HELD_EVENTS {
            net.held.push(item);
            return;
        }
        net.held.clear();
        let reason = format!(
            "more than {HELD_EVENTS} events came while a state was read: dropped, and the state read again"
        );
        warn!("{reason}");
        self.log_line(format!("stream gap: {reason}"));
        self.note(
            LogKind::Connection,
            format!("a gap in the stream: {reason}"),
        );
        self.resync(scope);
    }

    /// Applies what was kept for the net `scope` while its whole state, now
    /// installed at `stamp`, was on its way, in the order it came: state
    /// notifications and told changes by the stamp rule, an enabled set
    /// and the loaded net's clock only if at or above the state's stamp. A
    /// gap among them reads the state again and ends it; so does the net's
    /// view closing. Then the lines of the nets inside it are counted, each
    /// where the state's listing of its net does not have it. What hearing a
    /// line did, a token's full value forgotten among it, was done when it
    /// came, and is not done again.
    pub(crate) fn replay_held(&mut self, scope: Scope, held: Vec<Held>, stamp: u64) {
        let inside = self
            .followed_mut(scope)
            .map(|net| std::mem::take(&mut net.held_inside))
            .unwrap_or_default();
        if !held.is_empty() {
            debug!(
                "applying {} lines that came while the state was read",
                held.len()
            );
        }
        for item in held {
            if self.awaits_state(scope) || !self.holds_state(scope) {
                break;
            }
            match item {
                Held::Event(notification) if scope == Scope::Outer => {
                    self.replay_outer(*notification);
                }
                Held::Event(notification) => {
                    self.apply_with(scope, |mirror| mirror.apply(*notification));
                    self.follow_released_holders(scope);
                }
                Held::Told {
                    stamp,
                    changes,
                    tell,
                } => {
                    self.apply_with(scope, |mirror| mirror.apply_told(stamp, &changes, tell));
                    self.follow_released_holders(scope);
                }
                Held::Enabled {
                    stamp: at,
                    transitions,
                    threads,
                } => {
                    if at >= stamp
                        && let Some(net) = self.followed_mut(scope)
                    {
                        net.mirror.apply_enabled(&transitions, threads.as_ref());
                    }
                }
                Held::Clock { stamp: at, clock } => {
                    if at >= stamp && scope == Scope::Outer {
                        self.outer.mirror.clock = clock;
                        self.revision += 1;
                    }
                }
            }
        }
        for (nested_id, line) in inside {
            self.count_inside(scope, &nested_id, &line);
        }
    }

    /// One state notification of the loaded net kept while its state was
    /// read, applied now as it would have been when it came (what else it
    /// did was done then): the records of its subnets told, the mirror moved
    /// by the stamp rule, and what it did put on the history's sequence,
    /// one arrival for it.
    fn replay_outer(&mut self, notification: Notification) {
        self.arriving = None;
        let queued = self.outer.mirror.events.len();
        let live = self.phase == Phase::Live;
        let looks = if live && notification.state_stamp().is_some() {
            record::looks_of(&self.outer.mirror, &notification)
        } else {
            Vec::new()
        };
        let ahead = notification
            .state_stamp()
            .is_some_and(|stamp| stamp > self.outer.mirror.marking_stamp);
        if live && ahead && notification.subnet_stamps().is_some() {
            self.record_outer_told(&notification);
        }
        self.apply_with(Scope::Outer, |mirror| mirror.apply(notification));
        self.follow_released_holders(Scope::Outer);
        if self.recording {
            let events = self
                .outer
                .mirror
                .events
                .get(queued..)
                .map(<[_]>::to_vec)
                .unwrap_or_default();
            self.note_change(NetChange {
                net: None,
                events,
                looks,
            });
        }
        self.arriving = None;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use petritype::{PlaceId, TokenId};
    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::{HELD_EVENTS, Held};
    use crate::remote::testing::{CABIN, cabin, cabin_path, city, live_on};
    use crate::remote::{Phase, RemoteNet, Scope, ScriptedHandle, Taped};

    /// `Platform@Depot`, where the tests' passengers stand.
    const PLATFORM: PlaceId = PlaceId::new(1);

    /// A gap in the stream: the loaded net's state is asked again, and the
    /// request's id is returned.
    fn gap(remote: &mut RemoteNet, handle: &ScriptedHandle) -> String {
        handle
            .push(json!({"method": "stream_gap", "params": {"reason": "reconnected"}}).to_string());
        remote.pump();
        read_sent(handle, json!({}))
    }

    /// The one request sent since the last call, a `get_state` with
    /// `params`: its id.
    #[track_caller]
    fn read_sent(handle: &ScriptedHandle, params: Value) -> String {
        let sent = handle.sent_requests();
        handle.take_sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        let (id, method, asked) = sent.into_iter().next().expect("one");
        assert_eq!((method.as_str(), asked), ("get_state", params));
        id
    }

    fn respond(handle: &ScriptedHandle, id: &str, result: Value) {
        handle.push(json!({ "id": id, "result": result }).to_string());
    }

    /// A passenger `id` arriving on the platform, at `stamp`.
    fn arrives(id: u64, stamp: u64) -> String {
        json!({"method": "added", "params": {"place": "Platform@Depot", "id": id.to_string(),
                                               "label": format!("\"P{id}\""),
                                               "marking_stamp": stamp,
                                               "running": false, "running_stamp": 0}})
        .to_string()
    }

    /// The transit net at `stamp` of `generation`, with these
    /// passengers on the platform besides Dan (token 2).
    fn transit(generation: u64, stamp: u64, passengers: &[u64]) -> Value {
        let mut state = city(2);
        state["generation"] = json!(generation);
        state["marking_stamp"] = json!(stamp);
        let platform = &mut state["marking"]["places"]["Platform@Depot"];
        for &id in passengers {
            platform["tokens"]
                .as_array_mut()
                .expect("tokens")
                .push(json!({"id": id.to_string(), "label": format!("\"P{id}\"")}));
        }
        platform["count"] = json!(1 + passengers.len());
        state
    }

    fn platform(remote: &RemoteNet) -> Vec<u64> {
        remote
            .outer
            .mirror
            .place(PLATFORM)
            .map(|place| place.tokens.iter().map(|token| token.get()).collect())
            .unwrap_or_default()
    }

    /// The loaded net's changes on this frame's tape, one list per arrival.
    fn arrivals(remote: &RemoteNet) -> Vec<usize> {
        remote
            .tape()
            .iter()
            .filter_map(|taped| match taped {
                Taped::Arrival { changes, .. } => Some(
                    changes
                        .iter()
                        .filter(|change| change.net.is_none())
                        .map(|change| change.events.len())
                        .sum(),
                ),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn what_came_while_the_state_was_read_and_the_state_reflects_applies_nothing() {
        // As on a pipe: every line before the answer is one the answer
        // reflects.
        let (mut remote, handle) = live_on(transit(1, 3, &[]));
        remote.set_recording(true);
        let id = gap(&mut remote, &handle);
        handle.push(arrives(9, 4));
        handle.push(arrives(10, 5));
        respond(&handle, &id, transit(1, 5, &[9, 10]));
        remote.pump();
        assert_eq!(remote.phase(), &Phase::Live);
        assert_eq!(remote.outer.mirror.marking_stamp, 5);
        assert_eq!(platform(&remote), [2, 9, 10], "each passenger once");
        assert!(remote.outer.held.is_empty());
        assert!(handle.sent_requests().is_empty(), "nothing asked again");
        assert!(arrivals(&remote).is_empty(), "nothing on the history");
    }

    #[test]
    fn an_event_newer_than_the_state_is_applied_once_it_is_in_and_goes_on_the_history_once() {
        let (mut remote, handle) = live_on(transit(1, 3, &[]));
        remote.set_recording(true);
        let id = gap(&mut remote, &handle);
        // Made after the state was read, and here ahead of its answer, as a
        // relay's stream can bring it: one the state reflects, one it does
        // not, and the enabled set after it.
        handle.push(arrives(9, 4));
        handle.push(arrives(10, 5));
        handle.push(
            json!({"method": "enabled",
                   "params": {"transitions": {"Board Depot": {"enabling_degree": 0,
                                                              "waiting_for_free_token": false,
                                                              "firable": false, "waiting_for_thread": false}},
                              "marking_stamp": 5, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        respond(&handle, &id, transit(1, 4, &[9]));
        remote.pump();
        assert_eq!(remote.phase(), &Phase::Live);
        assert_eq!(remote.outer.mirror.marking_stamp, 5);
        assert_eq!(platform(&remote), [2, 9, 10]);
        assert!(
            remote.outer.mirror.enabled().is_empty(),
            "the enabled set newer than the state"
        );
        assert!(handle.sent_requests().is_empty(), "nothing asked again");
        // One arrival, the newer event's, on the history's sequence.
        assert_eq!(arrivals(&remote), [1]);
        remote.pump();
        assert!(arrivals(&remote).is_empty(), "and only once");
    }

    #[test]
    fn an_enabled_set_at_the_states_stamp_told_after_it_was_read_is_applied() {
        // The worker reads the state at stamp 3, then an `advance` moves
        // the clock, which moves no stamp, and tells what it changed: Board
        // Depot no longer enabled. Over a relay that comes ahead of the
        // read's answer.
        let (mut remote, handle) = live_on(transit(1, 3, &[]));
        assert!(!remote.outer.mirror.enabled().is_empty());
        let id = gap(&mut remote, &handle);
        handle.push(enabled_board(3, false));
        respond(&handle, &id, transit(1, 3, &[]));
        remote.pump();
        assert_eq!(remote.phase(), &Phase::Live);
        assert!(
            remote.outer.mirror.enabled().is_empty(),
            "what the advance said, not the state read before it"
        );
        assert!(handle.sent_requests().is_empty(), "nothing asked again");
    }

    #[test]
    fn the_clock_told_after_the_state_was_read_is_the_clock_once_it_is_in() {
        // On a clock standing still at eight: the worker reads the state at
        // stamp 3, then an `advance` moves the clock to 08:00:10, which
        // moves no stamp. Over a relay its `clock` comes ahead of the
        // read's answer.
        let on_clock = |now: &str| {
            let mut state = transit(1, 3, &[]);
            state["clock"] = json!({"kind": "simulated", "now": now, "rate": 0.0});
            state
        };
        let clock = |now: &str, stamp: u64| {
            json!({"method": "clock",
                   "params": {"now": now, "rate": 0.0, "marking_stamp": stamp,
                              "running": false, "running_stamp": 0}})
            .to_string()
        };
        let reading =
            |remote: &RemoteNet| remote.outer.mirror.clock.as_ref().map(|clock| clock.told);
        let eight = "2027-01-15T08:00:00.000Z";
        let ten_past = "2027-01-15T08:00:10.000Z";
        let (mut remote, handle) = live_on(on_clock(eight));
        let id = gap(&mut remote, &handle);
        handle.push(clock(ten_past, 3));
        respond(&handle, &id, on_clock(eight));
        remote.pump();
        assert_eq!(remote.phase(), &Phase::Live);
        assert_eq!(
            reading(&remote),
            crate::clock::parse(ten_past),
            "the advance's reading, not the state's from before it"
        );

        // One told below the state's stamp is older than the state.
        let (mut remote, handle) = live_on(on_clock(eight));
        let id = gap(&mut remote, &handle);
        handle.push(clock(ten_past, 3));
        handle.push(arrives(9, 4));
        let mut later = on_clock("2027-01-15T08:00:20.000Z");
        later["marking_stamp"] = json!(4);
        respond(&handle, &id, later);
        remote.pump();
        assert_eq!(
            reading(&remote),
            crate::clock::parse("2027-01-15T08:00:20.000Z")
        );
    }

    /// A state read before a line that may change what is next due does not
    /// tell it once it is in; one with nothing heard since it was asked
    /// does, and so does a `clock` heard after that line.
    #[test]
    fn what_is_next_due_is_the_states_unless_a_line_since_may_have_changed_it() {
        let due = "2027-01-15T09:00:00.000Z";
        let later = "2027-01-15T09:30:00.000Z";
        let eight = "2027-01-15T08:00:00.000Z";
        let state = || {
            let mut state = transit(1, 3, &[]);
            state["clock"] =
                json!({"kind": "simulated", "now": eight, "rate": 0.0, "next_due": due});
            state
        };
        let clock = json!({"method": "clock",
                           "params": {"now": eight, "rate": 0.0, "next_due": later,
                                      "marking_stamp": 4, "running": false, "running_stamp": 0}})
        .to_string();
        let next_due = |remote: &RemoteNet| remote.clock().and_then(|clock| clock.next_due);
        for (case, lines, told) in [
            ("nothing heard", vec![], Some(due)),
            ("a line that may change it", vec![arrives(9, 4)], None),
            (
                "then a clock",
                vec![arrives(9, 4), clock.clone()],
                Some(later),
            ),
            (
                "a clock, and the `enabled` it brought",
                vec![arrives(9, 4), clock.clone(), enabled_board(4, true)],
                Some(later),
            ),
            (
                "a clock, then an `enabled` with another due instant",
                vec![clock.clone(), due_board(4, due)],
                None,
            ),
            (
                "a clock, then a line",
                vec![clock.clone(), arrives(9, 4)],
                None,
            ),
        ] {
            let (mut remote, handle) = live_on(state());
            assert_eq!(next_due(&remote), crate::clock::parse(due), "{case}");
            let id = gap(&mut remote, &handle);
            for line in lines {
                handle.push(line);
            }
            respond(&handle, &id, state());
            remote.pump();
            assert_eq!(remote.phase(), &Phase::Live, "{case}");
            assert_eq!(
                next_due(&remote),
                told.and_then(crate::clock::parse),
                "{case}"
            );
        }
    }

    #[test]
    fn a_jump_among_what_was_kept_is_a_gap_and_the_state_is_read_again() {
        let (mut remote, handle) = live_on(transit(1, 3, &[]));
        let id = gap(&mut remote, &handle);
        // Stamp 5 came, stamp 4 was lost.
        handle.push(arrives(10, 5));
        respond(&handle, &id, transit(1, 3, &[]));
        remote.pump();
        assert_eq!(remote.phase(), &Phase::Syncing);
        let again = read_sent(&handle, json!({}));
        respond(&handle, &again, transit(1, 5, &[9, 10]));
        remote.pump();
        assert_eq!(remote.outer.mirror.marking_stamp, 5);
        assert_eq!(platform(&remote), [2, 9, 10]);
    }

    #[test]
    fn past_the_bound_what_was_kept_is_dropped_and_the_state_read_afresh() {
        let (mut remote, handle) = live_on(transit(1, 3, &[]));
        let id = gap(&mut remote, &handle);
        let switched = |stamp: u64| {
            json!({"method": "switched", "params": {"transition": "Board Depot", "switched_on": true,
                                                     "marking_stamp": stamp,
                                                     "running": false, "running_stamp": 0}})
            .to_string()
        };
        for n in 0..=HELD_EVENTS as u64 {
            handle.push(switched(4 + n));
        }
        remote.pump();
        // One fresh read, and nothing kept for it.
        let again = read_sent(&handle, json!({}));
        assert!(remote.outer.held.is_empty());
        assert!(
            remote
                .log()
                .any(|line| line.contains(&format!("more than {HELD_EVENTS} events"))),
            "{:?}",
            remote.log().collect::<Vec<_>>()
        );
        let last = 4 + HELD_EVENTS as u64;
        respond(&handle, &id, transit(1, 3, &[]));
        respond(&handle, &again, transit(1, last, &[]));
        remote.pump();
        assert_eq!(remote.phase(), &Phase::Live);
        assert_eq!(remote.outer.mirror.marking_stamp, last);
        assert!(handle.sent_requests().is_empty());
    }

    #[test]
    fn a_reloaded_while_the_state_is_read_reads_the_new_generation_and_keeps_what_follows() {
        let (mut remote, handle) = live_on(transit(1, 3, &[]));
        let first = gap(&mut remote, &handle);
        // Before the reset, then the reset (a Python net keeps its stamp
        // across it), then an event of the new generation the fresh read
        // misses.
        handle.push(arrives(9, 4));
        handle.push(
            json!({"method": "reloaded",
                   "params": {"generation": 2, "reason": "reset", "marking_stamp": 4,
                              "running": false, "running_stamp": 0}})
            .to_string(),
        );
        handle.push(arrives(20, 5));
        remote.pump();
        let fresh = read_sent(&handle, json!({}));
        // The first answer, of the old generation, is discarded; the fresh
        // one is installed, and the newer event applied to it.
        respond(&handle, &first, transit(1, 3, &[]));
        respond(&handle, &fresh, transit(2, 4, &[]));
        remote.pump();
        assert_eq!(remote.phase(), &Phase::Live);
        assert_eq!(remote.outer.mirror.generation, 2);
        assert_eq!(remote.outer.mirror.marking_stamp, 5);
        assert_eq!(
            platform(&remote),
            [2, 20],
            "the old generation's passenger is not"
        );
        assert!(handle.sent_requests().is_empty());
    }

    #[test]
    fn an_inner_views_state_read_keeps_what_comes_for_its_net_too() {
        let (mut remote, handle) = live_on(city(2));
        assert!(remote.descend(PlaceId::new(0), TokenId::new(1)));
        let id = read_sent(&handle, json!({"nested_id": CABIN}));
        // An event of the cabin made after it was read, ahead of the answer:
        // its stamp is the cabin's own.
        let nested = |id: u64, stamp: u64| {
            json!({"method": "nested", "params": {
                "path": cabin_path(), "nested_id": CABIN,
                "event": {"method": "added", "params": {"place": "Door", "id": id.to_string(),
                                                        "label": "\"Q\"", "marking_stamp": stamp,
                                                        "running": false, "running_stamp": 0}},
                "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string()
        };
        handle.push(nested(2, 5));
        handle.push(nested(3, 6));
        respond(&handle, &id, {
            let mut state = cabin(2);
            state["marking_stamp"] = json!(5);
            state
        });
        remote.pump();
        assert_eq!(remote.marking_stamp(), 6, "the cabin's newer event applied");
        let door: Vec<u64> = remote
            .canvas_net()
            .and_then(|view| remote.inner.get(&view))
            .and_then(|view| view.net.mirror.place(PlaceId::new(0)))
            .map(|place| place.tokens.iter().map(|token| token.get()).collect())
            .unwrap_or_default();
        assert_eq!(door, [1, 2, 3], "each passenger once");
    }

    #[derive(Debug, Clone)]
    enum StampKind {
        Stale(u64),
        Next,
        SameAsCur,
        Gap(u64),
    }

    #[derive(Debug, Clone)]
    enum HeldStep {
        Added(StampKind),
        Enabled { stamp: StampKind, firable: bool },
    }

    #[derive(Debug, Clone, Copy)]
    enum ResolvedStep {
        Added { token_id: u64, stamp: u64 },
        Enabled { stamp: u64, firable: bool },
    }

    fn stamp_kind_strategy() -> impl Strategy<Value = StampKind> {
        prop_oneof![
            3 => (0u64..=4).prop_map(StampKind::Stale),
            5 => Just(StampKind::Next),
            2 => Just(StampKind::SameAsCur),
            2 => (0u64..=3).prop_map(StampKind::Gap),
        ]
    }

    fn held_step_strategy() -> impl Strategy<Value = HeldStep> {
        prop_oneof![
            3 => stamp_kind_strategy().prop_map(HeldStep::Added),
            2 => (stamp_kind_strategy(), any::<bool>()).prop_map(|(stamp, firable)| {
                HeldStep::Enabled { stamp, firable }
            }),
        ]
    }

    fn enabled_board(stamp: u64, firable: bool) -> String {
        json!({"method": "enabled",
               "params": {"transitions": {"Board Depot": {"enabling_degree": u32::from(firable),
                                                          "waiting_for_free_token": false,
                                                          "firable": firable,
                                                          "waiting_for_thread": false}},
                          "marking_stamp": stamp, "running": false, "running_stamp": 0}})
        .to_string()
    }

    /// The same, enabled and due at `due`.
    fn due_board(stamp: u64, due: &str) -> String {
        json!({"method": "enabled",
               "params": {"transitions": {"Board Depot": {"enabling_degree": 1,
                                                          "waiting_for_free_token": false,
                                                          "firable": false,
                                                          "waiting_for_thread": false,
                                                          "due": due}},
                          "marking_stamp": stamp, "running": false, "running_stamp": 0}})
        .to_string()
    }

    proptest! {
        #![proptest_config(crate::prop::config(64))]

        #[test]
        fn held_replay_matches_contiguous_events_and_short_circuits_on_gap(
            state_stamp in 3u64..=10,
            steps in prop::collection::vec(held_step_strategy(), 0..=25),
        ) {
            let (mut remote, handle) = live_on(transit(1, 3, &[]));
            remote.set_recording(true);
            let req_id = gap(&mut remote, &handle);
            prop_assert!(remote.awaits_state(Scope::Outer));

            let mut cursor = state_stamp;
            let mut resolved = Vec::with_capacity(steps.len());
            for (idx, step) in steps.into_iter().enumerate() {
                let token_id = 100 + idx as u64;
                match step {
                    HeldStep::Added(kind) => {
                        let stamp = match kind {
                            StampKind::Stale(back) => state_stamp.saturating_sub(back),
                            StampKind::Next => {
                                cursor += 1;
                                cursor
                            }
                            StampKind::SameAsCur => cursor,
                            StampKind::Gap(extra) => cursor + 2 + extra,
                        };
                        handle.push(arrives(token_id, stamp));
                        resolved.push(ResolvedStep::Added { token_id, stamp });
                    }
                    HeldStep::Enabled {
                        stamp: kind,
                        firable,
                    } => {
                        let stamp = match kind {
                            StampKind::Stale(back) => state_stamp.saturating_sub(back),
                            StampKind::Next => cursor + 1,
                            StampKind::SameAsCur => cursor,
                            StampKind::Gap(extra) => cursor + 2 + extra,
                        };
                        handle.push(enabled_board(stamp, firable));
                        resolved.push(ResolvedStep::Enabled { stamp, firable });
                    }
                }
            }

            // Pump before `get_state` answers: everything stays buffered, nothing recorded yet.
            remote.pump();
            prop_assert!(remote.awaits_state(Scope::Outer));
            prop_assert!(remote.outer.held.len() <= HELD_EVENTS);
            prop_assert_eq!(remote.outer.held.len(), resolved.len());
            prop_assert!(arrivals(&remote).is_empty());

            // Answer `get_state` at `state_stamp` and replay.
            respond(&handle, &req_id, transit(1, state_stamp, &[]));
            remote.pump();

            let mut expected_stamp = state_stamp;
            let mut expected_tokens = vec![2u64];
            let mut expected_enabled = true;
            let mut expected_arrivals: Vec<usize> = Vec::new();
            let mut hit_gap = false;

            for &item in &resolved {
                if hit_gap {
                    break;
                }
                match item {
                    ResolvedStep::Added { token_id, stamp } => {
                        if stamp == expected_stamp + 1 {
                            expected_stamp = stamp;
                            expected_tokens.push(token_id);
                            expected_arrivals.push(1);
                        } else if stamp > expected_stamp + 1 {
                            hit_gap = true;
                        }
                    }
                    // An enabled set moves no stamp: one at the state's
                    // may be newer than the state, an advance's say.
                    ResolvedStep::Enabled { stamp, firable } => {
                        if stamp >= state_stamp {
                            expected_enabled = firable;
                        }
                    }
                }
            }

            prop_assert!(remote.outer.held.len() <= HELD_EVENTS);
            prop_assert_eq!(remote.outer.mirror.marking_stamp, expected_stamp);
            prop_assert_eq!(platform(&remote), expected_tokens);
            prop_assert_eq!(!remote.outer.mirror.enabled().is_empty(), expected_enabled);
            prop_assert_eq!(arrivals(&remote), expected_arrivals);

            if hit_gap {
                prop_assert_eq!(remote.phase(), &Phase::Syncing);
                prop_assert!(remote.awaits_state(Scope::Outer));
                let sent = handle.sent_requests();
                prop_assert_eq!(sent.len(), 1);
                prop_assert_eq!(sent[0].1.as_str(), "get_state");
            } else {
                prop_assert_eq!(remote.phase(), &Phase::Live);
                prop_assert!(!remote.awaits_state(Scope::Outer));
                prop_assert!(remote.outer.held.is_empty());
                prop_assert!(handle.sent_requests().is_empty());
            }

            // Next frame: each applied event was recorded only once.
            remote.pump();
            prop_assert!(arrivals(&remote).is_empty());
        }

        #[test]
        fn held_bound_enforces_cap_and_triggers_resync(
            room in 0usize..=6,
            incoming in 0usize..=12,
        ) {
            let (mut remote, handle) = live_on(transit(1, 3, &[]));
            let _req_id = gap(&mut remote, &handle);
            remote.outer.held = (0..(HELD_EVENTS - room))
                .map(|_| Held::Enabled {
                    stamp: 3,
                    transitions: BTreeMap::new(),
                    threads: None,
                })
                .collect();

            for i in 0..incoming {
                handle.push(arrives(200 + i as u64, 4 + i as u64));
            }
            remote.pump();

            prop_assert!(remote.outer.held.len() <= HELD_EVENTS);
            let sent = handle.sent_requests();
            if incoming <= room {
                prop_assert!(sent.is_empty());
                prop_assert_eq!(remote.outer.held.len(), HELD_EVENTS - room + incoming);
            } else {
                prop_assert_eq!(sent.len(), 1);
                prop_assert_eq!(sent[0].1.as_str(), "get_state");
                prop_assert_eq!(remote.outer.held.len(), incoming - room - 1);
            }
        }
    }
}
