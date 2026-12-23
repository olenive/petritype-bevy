//! Whether the net process runs, as the viewer believes it (DESIGN §4.1).
//!
//! Every line says it: each notification carries `running`, and so do the
//! answers to `start`, `stop` and `step`, and a whole state. On a pipe the
//! lines come in the order the net process wrote them
//! ([`Transport::keeps_order`](super::Transport::keeps_order)), so each is
//! believed as it comes, as before. Over a relay an answer travels apart
//! from the stream, and can come after a notification written later: a
//! `start` answered `running: true` arriving after the stream said the run
//! had stopped, a state read just before a stop arriving after the stop.
//! Believed, such older news would say the net runs for as long as nothing
//! else comes, so over a relay (decided 2026-11-25, on Oleg's word):
//!
//! - A notification's `running` is always believed: the stream's order is
//!   the order the worker wrote it in. It is the latest word, and where it
//!   stands is noted: its marking stamp, and its place on the
//!   connection's sequence of lines heard and requests sent.
//! - An answer's or a state's `running` counts only when it is at least as
//!   new as the word the viewer holds. A higher marking stamp is newer
//!   and a lower one older. At the same version, a word held from before
//!   its request was sent is older; one heard on the stream since is not
//!   older when it says stopped, so the answer counts only if it says
//!   stopped too; and one from the answer to a request sent later is newer.
//! - The word held only moves on: an answer that counts at the same version
//!   only by agreeing with a word heard since its request was sent leaves
//!   that word held. Taking the answer's place on the sequence instead
//!   would make a start sent between the two look newer than the stop.
//! - An answer to a request sent before a `reloaded` the stream has since
//!   brought does not count: it is news of the generation before, or of
//!   none the viewer can tell, since an answer names no generation. A
//!   state names its own, and only the latest read's state is installed,
//!   which is read after any `reloaded`.
//! - A stream gap forgets the word held: what came between is unknown, and
//!   the state read after it counts.
//!
//! At a tie, believing "stopped" is the safe side: if the net does run, its
//! next line says so (both runners write a `launched`, an `idle` for a net
//! that runs for ever, or `execution_stopped` after every start, and a
//! worker sends heartbeats), while a wrong "running" could stand for ever
//! once nothing more comes. A stop of a net that then starts at once,
//! without a firing between, can so read as stopped until the run's next
//! line. Notifications themselves are not weighed: one written before an
//! answer but brought after it is believed. A stale "stopped" lasts until
//! the next line; a stale "running", a line that moves no version (an
//! `enabled`, an `idle`, a heartbeat) written just before a `stop` was read
//! and brought after its answer, lasts until the next heartbeat, since a
//! `stop` writes no line of its own. That is open.
//!
//! Only the loaded net's `running` is shown, and only it is said by
//! answers: `start`, `stop` and `step` act on the loaded net. An inner
//! net's mirror takes `running` from its versioned events and states alone,
//! which the version rule and what is kept during its reads (`held`)
//! already order.

use bevy::prelude::*;

use super::RemoteNet;

/// Where the viewer's belief about `running` last came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunningWord {
    /// Its place on the connection's sequence: when it was heard, for a
    /// notification; when its request was sent, for an answer or a state.
    seq: u64,
    /// The marking stamp it was said at.
    version: u64,
    /// Whether the stream said it, rather than an answer or a state.
    heard: bool,
}

impl RemoteNet {
    /// The next place on the connection's sequence of lines heard and
    /// requests sent.
    fn next_on_sequence(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    /// A request whose answer says `running` has gone: its place on the
    /// sequence, which its answer is weighed by.
    pub(crate) fn note_asked(&mut self, id: &str) {
        let seq = self.next_on_sequence();
        self.asked_at.insert(id.to_string(), seq);
    }

    /// The place on the sequence of the request `id`, once it is answered.
    pub(crate) fn asked_at(&mut self, id: &str) -> Option<u64> {
        self.asked_at.remove(id)
    }

    /// A notification of the loaded net said `running` at `version`:
    /// believed, and noted as the latest word.
    pub(crate) fn heard_running(&mut self, version: u64, running: bool, reloaded: bool) {
        let seq = self.next_on_sequence();
        if reloaded {
            self.reloaded_at = seq;
        }
        self.running_word = Some(RunningWord {
            seq,
            version,
            heard: true,
        });
        self.outer.mirror.set_running(running);
    }

    /// An answer or a state at `version`, its request at `sent` on the
    /// sequence, counted: it is the word held now, unless the word held is
    /// at the same version and later on the sequence, a word heard since
    /// the request was sent, which the answer only agreed with.
    pub(crate) fn note_answered(&mut self, sent: Option<u64>, version: u64) {
        let Some(seq) = sent else {
            return;
        };
        let later = self
            .running_word
            .is_some_and(|word| word.version == version && word.seq > seq);
        if !later {
            self.running_word = Some(RunningWord {
                seq,
                version,
                heard: false,
            });
        }
    }

    /// A gap in the stream: the word held is forgotten.
    pub(crate) fn forget_running_word(&mut self) {
        self.running_word = None;
    }

    /// Whether an answer, or a state when `state`, saying `running` at
    /// `version`, its request at `sent` on the sequence, counts against the
    /// word the viewer holds (see the module).
    pub(crate) fn running_counts(
        &self,
        sent: Option<u64>,
        version: u64,
        running: bool,
        state: bool,
    ) -> bool {
        if self.transport.keeps_order() {
            return true;
        }
        let Some(sent) = sent else {
            return true;
        };
        if !state && self.reloaded_at > sent {
            return false;
        }
        let Some(word) = self.running_word else {
            return true;
        };
        if version != word.version {
            return version > word.version;
        }
        if word.seq < sent {
            return true;
        }
        word.heard && !running
    }

    /// An answer, or a state when `state`, said `running` at `version`, its
    /// request at `sent` on the sequence: believed if it counts, and then
    /// the word held; whether it counted.
    pub(crate) fn answered_running(
        &mut self,
        sent: Option<u64>,
        version: u64,
        running: bool,
        state: bool,
    ) -> bool {
        if !self.running_counts(sent, version, running, state) {
            debug!(
                "an answer saying running is {running} at version {version} is older than what the viewer holds"
            );
            return false;
        }
        self.note_answered(sent, version);
        if self.outer.mirror.running != running {
            self.outer.mirror.set_running(running);
            self.revision += 1;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::RunningWord;
    use crate::remote::testing::city;
    use crate::remote::{Outcome, RemoteNet, ScriptedHandle, ScriptedTransport};

    /// A connection live on `state`, through a scripted transport playing a
    /// relay, or a pipe when `pipe`.
    fn live(state: Value, pipe: bool) -> (RemoteNet, ScriptedHandle) {
        let (transport, handle) = ScriptedTransport::new();
        let transport = if pipe {
            transport
        } else {
            transport.out_of_order()
        };
        let mut remote = RemoteNet::connect(transport, None, json!({}));
        remote.pump();
        let answer = |handle: &ScriptedHandle, result: Value| {
            let (id, _, _) = handle.sent_requests().pop().expect("a request");
            handle.take_sent();
            handle.push(json!({ "id": id, "result": result }).to_string());
        };
        answer(
            &handle,
            json!({"protocol_version": 4, "runtime": "python", "runtime_version": "0.9.0",
                   "nets": [{"name": "transit"}]}),
        );
        remote.pump();
        answer(
            &handle,
            json!({"status": "loaded", "generation": 1, "marking_stamp": 3}),
        );
        remote.pump();
        answer(&handle, state);
        remote.pump();
        assert!(remote.is_live());
        handle.take_sent();
        (remote, handle)
    }

    /// The transit net at `version` of `generation`, running or not.
    fn transit(generation: u64, version: u64, running: bool) -> Value {
        let mut state = city(2);
        state["generation"] = json!(generation);
        state["marking_stamp"] = json!(version);
        state["running"] = json!(running);
        state
    }

    fn respond(handle: &ScriptedHandle, id: &str, result: Value) {
        handle.push(json!({ "id": id, "result": result }).to_string());
    }

    fn started(version: u64) -> Value {
        json!({"status": "started", "marking_stamp": version, "running": true, "running_stamp": 1})
    }

    fn stopped(version: u64) -> Value {
        json!({"status": "stopped", "marking_stamp": version, "running": false, "running_stamp": 0})
    }

    /// The run's end: nothing more to fire, at `version`.
    fn ran_dry(version: u64) -> String {
        json!({"method": "execution_stopped",
               "params": {"reason": "no_enabled_transitions", "marking_stamp": version,
                          "running": false, "running_stamp": 0}})
        .to_string()
    }

    /// A passenger arriving on the platform while the net runs, at `version`.
    fn arrives(id: u64, version: u64) -> String {
        json!({"method": "added", "params": {"place": "Platform@Depot", "id": id.to_string(),
                                               "label": "\"P\"", "marking_stamp": version,
                                               "running": true, "running_stamp": 1}})
        .to_string()
    }

    fn ask(remote: &mut RemoteNet, handle: &ScriptedHandle, method: &str) -> String {
        let id = remote.request(method, json!({})).expect("sent");
        handle.take_sent();
        id
    }

    /// A gap: the loaded net's state is asked again; the request's id.
    fn gap(remote: &mut RemoteNet, handle: &ScriptedHandle) -> String {
        handle
            .push(json!({"method": "stream_gap", "params": {"reason": "reconnected"}}).to_string());
        remote.pump();
        let (id, method, _) = handle.sent_requests().pop().expect("a read");
        handle.take_sent();
        assert_eq!(method, "get_state");
        id
    }

    #[test]
    fn a_start_answered_after_its_run_has_ended_does_not_say_the_net_runs() {
        // Case 1: the run ends within a frame or two, and its end comes
        // before the answer to `start`, which says running at the version
        // it started at.
        let (mut remote, handle) = live(transit(1, 3, false), false);
        let start = ask(&mut remote, &handle, "start");
        handle.push(arrives(9, 4));
        handle.push(arrives(10, 5));
        handle.push(ran_dry(5));
        respond(&handle, &start, started(3));
        remote.pump();
        assert!(!remote.running(), "the run has ended");
        // The controls are told it stopped, so the next Activate sends
        // `start` (the app's systems; tests/remote_http.rs presses it).
        let stops =
            remote.take_outcomes(|outcome| matches!(outcome, Outcome::ExecutionStopped { .. }));
        assert_eq!(stops.len(), 1);
    }

    #[test]
    fn a_state_read_before_a_stop_and_answered_after_it_does_not_say_the_net_runs() {
        // Case 2.
        let (mut remote, handle) = live(transit(1, 3, true), false);
        assert!(remote.running());
        let read = gap(&mut remote, &handle);
        handle.push(ran_dry(3));
        respond(&handle, &read, transit(1, 3, true));
        remote.pump();
        assert!(remote.is_live());
        assert!(!remote.running(), "the stop came after the state was read");
    }

    #[test]
    fn at_a_tie_a_stop_heard_since_the_start_was_sent_wins() {
        // Case 3: nothing to fire, so the net stops at once, at the version
        // the answer gives, and the stop comes first.
        let (mut remote, handle) = live(transit(1, 3, false), false);
        let start = ask(&mut remote, &handle, "start");
        handle.push(ran_dry(3));
        respond(&handle, &start, started(3));
        remote.pump();
        assert!(!remote.running());
    }

    #[test]
    fn an_ordinary_start_says_the_net_runs_at_once() {
        // Case 4, a guard: an idle net, the answer at the mirror's own
        // version before any event; a stop heard before it was sent is
        // older.
        let (mut remote, handle) = live(transit(1, 3, false), false);
        handle.push(ran_dry(3));
        remote.pump();
        let start = ask(&mut remote, &handle, "start");
        respond(&handle, &start, started(3));
        remote.pump();
        assert!(remote.running(), "running at once");
        handle.push(arrives(9, 4));
        remote.pump();
        assert!(remote.running());
    }

    #[test]
    fn a_stop_then_a_start_in_quick_succession() {
        // Case 5. The stop answered first, then the start sent, then the
        // stop's event, then the start's answer: the event is not older than
        // the answer, so stopped stands until the run's next line.
        let (mut remote, handle) = live(transit(1, 3, true), false);
        let stop = ask(&mut remote, &handle, "stop");
        respond(&handle, &stop, stopped(3));
        remote.pump();
        assert!(!remote.running());
        let start = ask(&mut remote, &handle, "start");
        handle.push(ran_dry(3));
        respond(&handle, &start, started(3));
        remote.pump();
        assert!(!remote.running(), "briefly stopped");
        handle.push(arrives(9, 4));
        remote.pump();
        assert!(remote.running(), "the run's next line corrects it");

        // Both sent before the run's end is heard, then both answered. A
        // `stop` writes no `execution_stopped`, so the end may be that of
        // the run the start began: stopped stands, though the stop was
        // sent first, until the run's next line.
        let (mut remote, handle) = live(transit(1, 3, true), false);
        let stop = ask(&mut remote, &handle, "stop");
        let start = ask(&mut remote, &handle, "start");
        handle.push(ran_dry(3));
        respond(&handle, &stop, stopped(3));
        respond(&handle, &start, started(3));
        remote.pump();
        assert!(
            !remote.running(),
            "the end was heard after the start was sent"
        );
        handle.push(arrives(9, 4));
        remote.pump();
        assert!(remote.running(), "the run's next line corrects it");
    }

    #[test]
    fn a_stop_answer_agreeing_with_a_stop_heard_since_leaves_that_stop_the_latest_word() {
        // The property test's sequence: three starts and a stop sent, the
        // run's end heard, then the stop's answer, agreeing, then the answer
        // to the start sent after the stop and before the end was heard. The
        // start may have been read before the run ended: it does not count.
        let (mut remote, handle) = live(transit(1, 3, false), false);
        let first = ask(&mut remote, &handle, "start");
        let stop = ask(&mut remote, &handle, "stop");
        let second = ask(&mut remote, &handle, "start");
        let _third = ask(&mut remote, &handle, "start");
        respond(&handle, &first, started(1));
        remote.pump();
        handle.push(ran_dry(3));
        remote.pump();
        respond(&handle, &stop, stopped(3));
        remote.pump();
        assert!(!remote.running());
        respond(&handle, &second, started(3));
        remote.pump();
        assert!(
            !remote.running(),
            "the start was sent before the end was heard"
        );
    }

    #[test]
    fn a_state_agreeing_with_a_stop_heard_since_leaves_that_stop_the_latest_word() {
        // As both runners send it: a state read after a gap and a start
        // sent before the run's end is heard; the worker reads the state,
        // starts the net and finds nothing to fire. The state, agreeing,
        // must not make the start look newer than the end.
        let (mut remote, handle) = live(transit(1, 3, false), false);
        let read = gap(&mut remote, &handle);
        let start = ask(&mut remote, &handle, "start");
        handle.push(ran_dry(3));
        respond(&handle, &read, transit(1, 3, false));
        remote.pump();
        assert!(remote.is_live());
        respond(&handle, &start, started(3));
        remote.pump();
        assert!(!remote.running(), "the run ended after the start");
    }

    #[test]
    fn a_stop_answered_after_a_later_start_does_not_say_the_net_is_stopped() {
        // The mirror image: two requests answered out of their order, as two
        // requests over a relay can be.
        let (mut remote, handle) = live(transit(1, 3, true), false);
        let stop = ask(&mut remote, &handle, "stop");
        let start = ask(&mut remote, &handle, "start");
        respond(&handle, &start, started(3));
        respond(&handle, &stop, stopped(3));
        remote.pump();
        assert!(remote.running(), "the stop was sent first");
    }

    #[test]
    fn news_of_a_generation_before_a_reset_does_not_count_and_of_the_new_one_does() {
        // Case 6: a Python net keeps its version across a reset.
        let (mut remote, handle) = live(transit(1, 3, false), false);
        let early = ask(&mut remote, &handle, "start");
        handle.push(
            json!({"method": "reloaded",
                   "params": {"generation": 2, "reason": "reset", "marking_stamp": 3,
                              "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        let (read, method, _) = handle.sent_requests().pop().expect("the new state");
        handle.take_sent();
        assert_eq!(method, "get_state");
        respond(&handle, &read, transit(2, 3, false));
        remote.pump();
        assert_eq!(remote.generation(), 2);
        // The start sent before the reset, answered now.
        respond(&handle, &early, started(3));
        remote.pump();
        assert!(!remote.running(), "news of the generation before");
        // A start of the new generation.
        let start = ask(&mut remote, &handle, "start");
        respond(&handle, &start, started(3));
        remote.pump();
        assert!(remote.running(), "news of the new one");

        // A net whose versions start over at a reset: the late answer's
        // version is above the new generation's, and still does not count.
        let (mut remote, handle) = live(transit(1, 40, false), false);
        let early = ask(&mut remote, &handle, "start");
        handle.push(
            json!({"method": "reloaded",
                   "params": {"generation": 2, "reason": "reset", "marking_stamp": 0,
                              "running": false, "running_stamp": 0}})
            .to_string(),
        );
        respond(&handle, &early, started(40));
        remote.pump();
        assert!(!remote.running());
    }

    #[test]
    fn on_a_pipe_the_order_of_arrival_is_the_truth() {
        // Case 7, a guard: case 1's lines in the same order mean, on a pipe,
        // that the net stopped and was then started: running.
        let (mut remote, handle) = live(transit(1, 3, false), true);
        let start = ask(&mut remote, &handle, "start");
        handle.push(ran_dry(3));
        respond(&handle, &start, started(3));
        remote.pump();
        assert!(remote.running(), "as it came");
        // And a state answered after a stop is the newer.
        let read = gap(&mut remote, &handle);
        handle.push(ran_dry(3));
        respond(&handle, &read, transit(1, 3, true));
        remote.pump();
        assert!(remote.running());
    }

    fn seq_or_version() -> impl Strategy<Value = u64> {
        prop_oneof![0u64..=4, Just(u64::MAX - 1), Just(u64::MAX)]
    }

    fn running_word_strategy() -> impl Strategy<Value = Option<RunningWord>> {
        prop::option::of(
            (seq_or_version(), seq_or_version(), any::<bool>()).prop_map(
                |(seq, version, heard)| RunningWord {
                    seq,
                    version,
                    heard,
                },
            ),
        )
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ReqKind {
        Start,
        Stop,
        GetState,
    }

    #[derive(Debug, Clone)]
    struct InFlightReq {
        id: String,
        kind: ReqKind,
        sent_step: usize,
        generation: u64,
    }

    #[derive(Debug, Clone)]
    enum RunOp {
        AskStart,
        AskStop,
        AskState,
        Answer {
            pick: usize,
            version: u64,
            running: bool,
        },
        NotifyRunning {
            version: u64,
        },
        NotifyStopped {
            version: u64,
        },
        Reloaded {
            version: u64,
        },
        StreamGap,
    }

    fn run_op_strategy() -> impl Strategy<Value = RunOp> {
        prop_oneof![
            2 => Just(RunOp::AskStart),
            2 => Just(RunOp::AskStop),
            2 => Just(RunOp::AskState),
            5 => (any::<usize>(), 1u64..=8, any::<bool>()).prop_map(|(pick, version, running)| {
                RunOp::Answer {
                    pick,
                    version,
                    running,
                }
            }),
            2 => (1u64..=8).prop_map(|version| RunOp::NotifyRunning { version }),
            3 => (1u64..=8).prop_map(|version| RunOp::NotifyStopped { version }),
            2 => (1u64..=8).prop_map(|version| RunOp::Reloaded { version }),
            1 => Just(RunOp::StreamGap),
        ]
    }

    fn idle_running(version: u64) -> String {
        json!({"method": "idle",
               "params": {"idle_since": null, "marking_stamp": version, "running": true, "running_stamp": 1}})
        .to_string()
    }

    proptest! {
        #![proptest_config(crate::prop::config(128))]

        #[test]
        fn running_counts_truth_table(
            keeps_order in any::<bool>(),
            sent in prop::option::of(seq_or_version()),
            reloaded_at in seq_or_version(),
            word in running_word_strategy(),
            is_state in any::<bool>(),
            version in seq_or_version(),
            running in any::<bool>(),
        ) {
            let (transport, _handle) = ScriptedTransport::new();
            let transport = if keeps_order {
                transport
            } else {
                transport.out_of_order()
            };
            let mut remote = RemoteNet::connect(transport, None, json!({}));
            remote.reloaded_at = reloaded_at;
            remote.running_word = word;

            let got = remote.running_counts(sent, version, running, is_state);
            let expected = if keeps_order {
                true
            } else if let Some(sent_seq) = sent {
                if !is_state && reloaded_at > sent_seq {
                    false
                } else if let Some(held) = word {
                    if version != held.version {
                        version > held.version
                    } else if held.seq < sent_seq {
                        true
                    } else {
                        held.heard && !running
                    }
                } else {
                    true
                }
            } else {
                true
            };
            prop_assert_eq!(got, expected);

            // Key safety properties on out-of-order transports.
            if keeps_order {
                prop_assert!(got);
            } else if let Some(sent_seq) = sent {
                if !is_state && reloaded_at > sent_seq {
                    prop_assert!(!got);
                }
                if let Some(held) = word {
                    if version < held.version {
                        prop_assert!(!got);
                    }
                    if version == held.version && held.seq >= sent_seq && running {
                        prop_assert!(!got);
                    }
                    if (is_state || reloaded_at <= sent_seq)
                        && held.heard
                        && version == held.version
                        && held.seq >= sent_seq
                        && !running
                    {
                        prop_assert!(got);
                    }
                }
            }
        }
    }

    proptest! {
        #![proptest_config(crate::prop::config(64))]

        #[test]
        fn out_of_order_answers_never_leave_running_after_newer_or_tie_stop(
            ops in prop::collection::vec(run_op_strategy(), 1..=40),
        ) {
            let (mut remote, handle) = live(transit(1, 3, false), false);
            let mut pending: Vec<InFlightReq> = Vec::new();
            let mut generation: u64 = 1;
            let mut last_reload_step: Option<usize> = None;
            let mut active_stop: Option<(usize, u64)> = None;

            for (step, op) in ops.into_iter().enumerate() {
                match op {
                    RunOp::AskStart => {
                        let id = ask(&mut remote, &handle, "start");
                        pending.push(InFlightReq {
                            id,
                            kind: ReqKind::Start,
                            sent_step: step,
                            generation,
                        });
                    }
                    RunOp::AskStop => {
                        let id = ask(&mut remote, &handle, "stop");
                        pending.push(InFlightReq {
                            id,
                            kind: ReqKind::Stop,
                            sent_step: step,
                            generation,
                        });
                    }
                    RunOp::AskState => {
                        let id = ask(&mut remote, &handle, "get_state");
                        pending.push(InFlightReq {
                            id,
                            kind: ReqKind::GetState,
                            sent_step: step,
                            generation,
                        });
                    }
                    RunOp::Answer {
                        pick,
                        version,
                        running,
                    } => {
                        if pending.is_empty() {
                            continue;
                        }
                        let req = pending.remove(pick % pending.len());
                        let before = remote.running();
                        match req.kind {
                            ReqKind::Start => respond(&handle, &req.id, started(version)),
                            ReqKind::Stop => respond(&handle, &req.id, stopped(version)),
                            ReqKind::GetState => {
                                respond(&handle, &req.id, transit(req.generation, version, running));
                            }
                        }
                        remote.pump();
                        for (id, method, _) in handle.sent_requests() {
                            if method == "get_state" {
                                pending.push(InFlightReq {
                                    id,
                                    kind: ReqKind::GetState,
                                    sent_step: step,
                                    generation,
                                });
                            }
                        }
                        handle.take_sent();

                        // A start/stop sent before the latest reload never changes `running`.
                        if req.kind != ReqKind::GetState
                            && last_reload_step.is_some_and(|r| req.sent_step < r)
                        {
                            prop_assert_eq!(remote.running(), before);
                        }
                        // A stale or tie answer sent before an active `execution_stopped`
                        // never flips `running` back to `true`.
                        if let Some((stop_step, stop_ver)) = active_stop {
                            if req.sent_step < stop_step && version <= stop_ver {
                                prop_assert!(!remote.running());
                            } else if remote.running() {
                                active_stop = None;
                            }
                        }
                    }
                    RunOp::NotifyRunning { version } => {
                        handle.push(idle_running(version));
                        remote.pump();
                        handle.take_sent();
                        prop_assert!(remote.running());
                        active_stop = None;
                    }
                    RunOp::NotifyStopped { version } => {
                        handle.push(ran_dry(version));
                        remote.pump();
                        handle.take_sent();
                        prop_assert!(!remote.running());
                        active_stop = Some((step, version));
                    }
                    RunOp::Reloaded { version } => {
                        generation += 1;
                        handle.push(
                            json!({"method": "reloaded",
                                   "params": {"generation": generation, "reason": "reset",
                                              "marking_stamp": version,
                                              "running": false, "running_stamp": 0}})
                            .to_string(),
                        );
                        remote.pump();
                        for (id, method, _) in handle.sent_requests() {
                            if method == "get_state" {
                                pending.push(InFlightReq {
                                    id,
                                    kind: ReqKind::GetState,
                                    sent_step: step,
                                    generation,
                                });
                            }
                        }
                        handle.take_sent();
                        prop_assert!(!remote.running());
                        last_reload_step = Some(step);
                        active_stop = Some((step, version));
                    }
                    RunOp::StreamGap => {
                        let id = gap(&mut remote, &handle);
                        pending.push(InFlightReq {
                            id,
                            kind: ReqKind::GetState,
                            sent_step: step,
                            generation,
                        });
                        prop_assert!(remote.running_word.is_none());
                        active_stop = None;
                    }
                }
            }
        }
    }
}
