//! What arrives for a net while a whole state of it is on its way
//! (DESIGN §4.1): kept, and applied once the state is in.
//!
//! A net's whole state is read with `get_state`, and until the answer comes
//! its mirror applies nothing of the version rule's (`apply_with`). On a pipe
//! nothing is lost by that: the net process writes every line before the
//! answer that the answer reflects, so all that came meanwhile is at or below
//! the state's version. Over a relay the stream can bring an event the
//! worker made after it read the state, ahead of the read's answer; dropped,
//! it left the mirror behind until the net next moved. So what the version
//! rule would have applied is kept instead ([`Held`]), and once the state is
//! installed it is applied in the order it came, by the same rule: what the
//! state reflects applies nothing, the next version applies, and a jump past
//! it is a gap, which reads the state again and ends the replay, the fresh
//! read reflecting the rest. One rule for every transport: on a pipe each
//! kept event turns out stale and applies nothing.
//!
//! By kind:
//!
//! - **State notifications** of the net (`launched`, `landed`,
//!   `failed`, `added`, `removed`, `mutated`, `hidden`,
//!   `switched`, `param_changed`), its own or a `nested` one unwrapped for an
//!   inner view: kept, and applied by their marking version.
//! - **Changes of its ports another net told** (a subnet's view told by the
//!   net around it, or that net told by the subnet), at the version given
//!   for this net: kept, and applied by that version.
//! - **`enabled`**, which moves no version and is applied to the mirror as
//!   it comes, each transition it names to what it says: kept, and applied
//!   once the state is in only if its version is above the state's, which
//!   reflects the degrees of its own version.
//! - **`reloaded`** is not kept: as before, it asks for a fresh state at
//!   once, which supersedes the read on its way, so what was kept before it
//!   is dropped (the fresh read reflects it), and what comes after it is
//!   kept for the fresh read. Its generation is therefore never weighed.
//! - **A `nested`'s count of the token that holds its net** is not kept,
//!   as before: it moves no version of the net that holds the token, so it
//!   cannot be ordered against that net's state, and it is a hint the state
//!   gives afresh.
//! - **Everything else** is handled as it comes, as before: `idle`,
//!   `execution_stopped` and `load_progress` (logged, the controls told),
//!   `heartbeat` (kept as the last heartbeat across the state), `stream_gap`
//!   and `projection` (the relay's word), and every notification's
//!   `running`, which is the latest word on whether the net runs, and
//!   which over a relay the state's own replaces only when it is at least
//!   as new (`running`).
//!
//! What is kept is dropped when a fresh read is sent (it reflects all of
//! it), when the read is refused or the net is let go, and past
//! [`HELD_EVENTS`], when the net is read afresh as after a gap. The loaded
//! net's notifications take their places on the history's sequence as they
//! are applied, once each: nothing of them was recorded when they came.

use std::collections::BTreeMap;

use bevy::prelude::*;

use super::mirror::Told;
use super::record::{self, NetChange};
use super::wire::{Enabling, Notification};
use super::{Phase, RemoteNet, Scope};

/// The most kept for one net while its state is on its way, half of what
/// the relay's inbox holds unread before it drops for a gap: about a second
/// of the busiest stream a worker sends. Past it, everything kept is
/// dropped and the state is read afresh.
pub(crate) const HELD_EVENTS: usize = 10_000;

/// One thing kept for a net while its whole state is on its way.
#[derive(Debug, Clone)]
pub(crate) enum Held {
    /// A state notification of the net, applied by its marking version;
    /// boxed, as the largest by far.
    Event(Box<Notification>),
    /// Changes of its ports the net on the other side told, at the version
    /// given for this net.
    Told {
        version: u64,
        running: Option<bool>,
        changes: Vec<Told>,
        tell: bool,
    },
    /// An `enabled`'s changes, as of the version it names.
    Enabled {
        version: u64,
        transitions: BTreeMap<String, Enabling>,
        capacity: Option<super::wire::Capacity>,
    },
}

impl RemoteNet {
    /// Whether a whole state of the net `scope` is on its way: what the
    /// version rule would apply to it waits for it.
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
        self.resync(scope);
    }

    /// Applies what was kept for the net `scope` while its whole state, now
    /// installed at `version`, was on its way, in the order it came: state
    /// notifications and told changes by the version rule, an enabled set
    /// only if newer than the state. A gap among them reads the state again
    /// and ends it; so does the net's view closing.
    pub(crate) fn replay_held(&mut self, scope: Scope, held: Vec<Held>, version: u64) {
        if held.is_empty() {
            return;
        }
        debug!(
            "applying {} lines that came while the state was read",
            held.len()
        );
        let was_running = self.outer.mirror.running;
        for item in held {
            if self.awaits_state(scope) || !self.holds_state(scope) {
                break;
            }
            match item {
                Held::Event(notification) if scope == Scope::Outer => {
                    self.replay_outer(*notification);
                }
                Held::Event(notification) => {
                    self.apply_state(scope, *notification);
                    self.follow_released_holders(scope);
                }
                Held::Told {
                    version,
                    running,
                    changes,
                    tell,
                } => {
                    self.apply_told(scope, version, running, &changes, tell);
                    self.follow_released_holders(scope);
                }
                Held::Enabled {
                    version: at,
                    transitions,
                    capacity,
                } => {
                    if at > version
                        && let Some(net) = self.followed_mut(scope)
                    {
                        net.mirror.apply_enabled(&transitions, capacity.as_ref());
                    }
                }
            }
        }
        if self.outer.mirror.running != was_running {
            self.revision += 1;
        }
    }

    /// One state notification of the loaded net kept while its state was
    /// read, applied now as it would have been when it came (what else it
    /// did was done then): the records of its subnets told, the mirror moved
    /// by the version rule, and what it did put on the history's sequence,
    /// one arrival for it.
    fn replay_outer(&mut self, notification: Notification) {
        self.arriving = None;
        let queued = self.outer.mirror.events.len();
        let live = self.phase == Phase::Live;
        let looks = if live && notification.state_version().is_some() {
            record::looks_of(&self.outer.mirror, &notification)
        } else {
            Vec::new()
        };
        let ahead = notification
            .state_version()
            .is_some_and(|version| version > self.outer.mirror.marking_version);
        if live && ahead && notification.subnet_versions().is_some() {
            self.record_outer_told(&notification);
        }
        self.apply_state(Scope::Outer, notification);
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
    use petritype::{PlaceId, TokenId};
    use serde_json::{Value, json};

    use super::HELD_EVENTS;
    use crate::remote::testing::{CABIN, cabin, cabin_path, city, live_on};
    use crate::remote::{Phase, RemoteNet, ScriptedHandle, Taped};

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

    /// A passenger `id` arriving on the platform, at `version`.
    fn arrives(id: u64, version: u64) -> String {
        json!({"method": "added", "params": {"place": "Platform@Depot", "id": id.to_string(),
                                               "label": format!("\"P{id}\""),
                                               "marking_version": version, "running": false}})
        .to_string()
    }

    /// The transit net at `version` of `generation`, with these
    /// passengers on the platform besides Dan (token 2).
    fn transit(generation: u64, version: u64, passengers: &[u64]) -> Value {
        let mut state = city(2);
        state["generation"] = json!(generation);
        state["marking_version"] = json!(version);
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
        assert_eq!(remote.outer.mirror.marking_version, 5);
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
                              "marking_version": 5, "running": false}})
            .to_string(),
        );
        respond(&handle, &id, transit(1, 4, &[9]));
        remote.pump();
        assert_eq!(remote.phase(), &Phase::Live);
        assert_eq!(remote.outer.mirror.marking_version, 5);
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
    fn a_jump_among_what_was_kept_is_a_gap_and_the_state_is_read_again() {
        let (mut remote, handle) = live_on(transit(1, 3, &[]));
        let id = gap(&mut remote, &handle);
        // Version 5 came, version 4 was lost.
        handle.push(arrives(10, 5));
        respond(&handle, &id, transit(1, 3, &[]));
        remote.pump();
        assert_eq!(remote.phase(), &Phase::Syncing);
        let again = read_sent(&handle, json!({}));
        respond(&handle, &again, transit(1, 5, &[9, 10]));
        remote.pump();
        assert_eq!(remote.outer.mirror.marking_version, 5);
        assert_eq!(platform(&remote), [2, 9, 10]);
    }

    #[test]
    fn past_the_bound_what_was_kept_is_dropped_and_the_state_read_afresh() {
        let (mut remote, handle) = live_on(transit(1, 3, &[]));
        let id = gap(&mut remote, &handle);
        let switched = |version: u64| {
            json!({"method": "switched", "params": {"transition": "Board Depot", "switched_on": true,
                                                     "marking_version": version, "running": false}})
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
        assert_eq!(remote.outer.mirror.marking_version, last);
        assert!(handle.sent_requests().is_empty());
    }

    #[test]
    fn a_reloaded_while_the_state_is_read_reads_the_new_generation_and_keeps_what_follows() {
        let (mut remote, handle) = live_on(transit(1, 3, &[]));
        let first = gap(&mut remote, &handle);
        // Before the reset, then the reset (a Python net keeps its version
        // across it), then an event of the new generation the fresh read
        // misses.
        handle.push(arrives(9, 4));
        handle.push(
            json!({"method": "reloaded",
                   "params": {"generation": 2, "reason": "reset", "marking_version": 4, "running": false}})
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
        assert_eq!(remote.outer.mirror.marking_version, 5);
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
        // its version is the cabin's own.
        let nested = |id: u64, version: u64| {
            json!({"method": "nested", "params": {
                "path": cabin_path(), "nested_id": CABIN,
                "event": {"method": "added", "params": {"place": "Door", "id": id.to_string(),
                                                        "label": "\"Q\"", "marking_version": version,
                                                        "running": false}},
                "marking_version": 3, "running": false}})
            .to_string()
        };
        handle.push(nested(2, 5));
        handle.push(nested(3, 6));
        respond(&handle, &id, {
            let mut state = cabin(2);
            state["marking_version"] = json!(5);
            state
        });
        remote.pump();
        assert_eq!(
            remote.marking_version(),
            6,
            "the cabin's newer event applied"
        );
        let door: Vec<u64> = remote
            .canvas_net()
            .and_then(|view| remote.inner.get(&view))
            .and_then(|view| view.net.mirror.place(PlaceId::new(0)))
            .map(|place| place.tokens.iter().map(|token| token.get()).collect())
            .unwrap_or_default();
        assert_eq!(door, [1, 2, 3], "each passenger once");
    }
}
