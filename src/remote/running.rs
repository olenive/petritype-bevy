//! Whether the net process runs, as the viewer believes it (DESIGN §4.1).
//!
//! Every notification says it, one inside a `nested` too, and so does every
//! answer but `describe`'s, with `running_stamp` beside it: how often
//! `running` has changed in that net process (protocol §4). Lines may come
//! in another order than they were written in, since over a relay an answer
//! travels apart from the stream. So the viewer keeps the `running` of the
//! highest stamp it has read, whatever order the lines come in and whichever
//! transport brings them; two lines with the same stamp say the same. Of a
//! line with a lower stamp it leaves `running` alone: the rest of it is
//! ordered by the marking stamp, which no `start` or `stop` moves.
//!
//! It is one word for the whole tree, the process's: a net inside has none
//! of its own.
//!
//! A gap in the stream forgets the stamp held, since a new net process may
//! stand behind the relay, counting from 0 (protocol §9.1). What the net was
//! last said to do stands until the next line that says.

use super::RemoteNet;
use super::wire::Running;

/// What the viewer believes of `running`, and by which line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Believed {
    running: bool,
    /// The highest `running_stamp` read; `None` before any, and after a
    /// gap.
    stamp: Option<u64>,
}

impl RemoteNet {
    /// Whether the net process last said it is running on its own.
    pub fn running(&self) -> bool {
        self.believed.running
    }

    /// A line said whether the net runs: believed if its stamp is above the
    /// one held.
    pub(crate) fn hear_running(&mut self, said: Running) {
        if self
            .believed
            .stamp
            .is_some_and(|held| said.running_stamp <= held)
        {
            return;
        }
        if self.believed.running != said.running {
            self.revision += 1;
        }
        self.believed = Believed {
            running: said.running,
            stamp: Some(said.running_stamp),
        };
    }

    /// A gap in the stream: the stamp held is forgotten.
    pub(crate) fn forget_running_stamp(&mut self) {
        self.believed.stamp = None;
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::{Value, json};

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
            respond(handle, &id, result);
        };
        answer(
            &handle,
            json!({"protocol_version": 4, "runtime": "python", "runtime_version": "0.9.0",
                   "nets": [{"name": "transit"}]}),
        );
        remote.pump();
        answer(
            &handle,
            json!({"status": "loaded", "generation": 1, "marking_stamp": 3,
                   "running": false, "running_stamp": 0}),
        );
        remote.pump();
        answer(&handle, state);
        remote.pump();
        assert!(remote.is_live());
        handle.take_sent();
        (remote, handle)
    }

    /// Whether a net that began at rest runs once `running` has changed
    /// `running_stamp` times.
    fn runs(running_stamp: u64) -> bool {
        running_stamp % 2 == 1
    }

    /// The transit net at `marking_stamp` of `generation`, `running` changed
    /// `running_stamp` times.
    fn transit(generation: u64, marking_stamp: u64, running_stamp: u64) -> Value {
        let mut state = city(2);
        state["generation"] = json!(generation);
        state["marking_stamp"] = json!(marking_stamp);
        state["running"] = json!(runs(running_stamp));
        state["running_stamp"] = json!(running_stamp);
        state
    }

    fn respond(handle: &ScriptedHandle, id: &str, result: Value) {
        handle.push(json!({ "id": id, "result": result }).to_string());
    }

    /// The answer to a `start` or a `stop` that left `running` changed
    /// `running_stamp` times.
    fn answered(running_stamp: u64) -> Value {
        json!({"status": if runs(running_stamp) { "started" } else { "stopped" },
               "marking_stamp": 3, "running": runs(running_stamp),
               "running_stamp": running_stamp})
    }

    /// The notification `method` of the loaded net, `params` beside the
    /// stamps, at `marking_stamp`.
    fn line(method: &str, mut params: Value, marking_stamp: u64, running_stamp: u64) -> String {
        params["marking_stamp"] = json!(marking_stamp);
        params["running"] = json!(runs(running_stamp));
        params["running_stamp"] = json!(running_stamp);
        json!({"method": method, "params": params}).to_string()
    }

    /// The run's end: nothing more to fire.
    fn ran_dry(marking_stamp: u64, running_stamp: u64) -> String {
        let reason = json!({"reason": "no_enabled_transitions"});
        line("execution_stopped", reason, marking_stamp, running_stamp)
    }

    /// A net that runs for ever finding nothing to fire: a line that moves
    /// no marking stamp.
    fn idle(running_stamp: u64) -> String {
        line("idle", json!({"idle_since": null}), 3, running_stamp)
    }

    /// A passenger `id` arriving on the platform.
    fn arrives(id: u64, marking_stamp: u64, running_stamp: u64) -> String {
        let passenger = json!({"place": "Platform@Depot", "id": id.to_string(), "label": "\"P\""});
        line("added", passenger, marking_stamp, running_stamp)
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

    /// A line that moves no marking stamp, written just before a `stop` was
    /// read and brought after its answer, says running at a lower stamp than
    /// the answer: the net is stopped, over a relay and on a pipe alike.
    #[test]
    fn a_line_from_before_a_stop_brought_after_its_answer_is_not_believed() {
        for pipe in [false, true] {
            let (mut remote, handle) = live(transit(1, 3, 1), pipe);
            assert!(remote.running());
            let stop = ask(&mut remote, &handle, "stop");
            respond(&handle, &stop, answered(2));
            remote.pump();
            assert!(!remote.running());
            handle.push(idle(1));
            remote.pump();
            assert!(!remote.running(), "the stop came after the line");
            handle.push(idle(3));
            remote.pump();
            assert!(remote.running(), "started since, by another viewer");
        }
    }

    /// A run ends within a frame or two, and its end comes before the
    /// answer to the `start` that began it; the controls are told it
    /// stopped, so that the next Activate sends `start` (the app's systems;
    /// `tests/remote_http.rs` presses it).
    #[test]
    fn a_start_answered_after_its_run_has_ended_does_not_say_the_net_runs() {
        for ends_at in [3, 5] {
            let (mut remote, handle) = live(transit(1, 3, 0), false);
            let start = ask(&mut remote, &handle, "start");
            for passenger in 4..=ends_at {
                handle.push(arrives(passenger + 5, passenger, 1));
            }
            handle.push(ran_dry(ends_at, 2));
            respond(&handle, &start, answered(1));
            remote.pump();
            assert!(!remote.running(), "the run has ended");
            let stops =
                remote.take_outcomes(|outcome| matches!(outcome, Outcome::ExecutionStopped { .. }));
            assert_eq!(stops.len(), 1);
        }
    }

    /// A state read before a stop and answered after it is installed, its
    /// `running` not believed.
    #[test]
    fn a_state_read_before_a_stop_and_answered_after_it_does_not_say_the_net_runs() {
        let (mut remote, handle) = live(transit(1, 3, 1), false);
        let read = ask(&mut remote, &handle, "get_state");
        handle.push(ran_dry(3, 2));
        respond(&handle, &read, transit(1, 3, 1));
        remote.pump();
        assert!(remote.is_live());
        assert!(!remote.running(), "the stop came after the state was read");
    }

    /// Two requests answered out of their order, as two over a relay can
    /// be: the later of the two is the net's, whichever was sent first.
    #[test]
    fn a_stop_and_a_start_answered_out_of_order_leave_the_later_word() {
        let (mut remote, handle) = live(transit(1, 3, 1), false);
        let stop = ask(&mut remote, &handle, "stop");
        let start = ask(&mut remote, &handle, "start");
        respond(&handle, &start, answered(3));
        respond(&handle, &stop, answered(2));
        remote.pump();
        assert!(remote.running(), "started after the stop");

        // The run before ends by itself as the two are sent: the stop finds
        // the net at rest, and leaves the stamp; the start is read last.
        let (mut remote, handle) = live(transit(1, 3, 1), false);
        let stop = ask(&mut remote, &handle, "stop");
        let start = ask(&mut remote, &handle, "start");
        handle.push(ran_dry(3, 2));
        respond(&handle, &stop, answered(2));
        remote.pump();
        assert!(!remote.running());
        respond(&handle, &start, answered(3));
        remote.pump();
        assert!(remote.running(), "running at once");
    }

    /// `running_stamp` goes on through a reset: an answer from before one
    /// says nothing of the net after it, and one after it does.
    #[test]
    fn news_from_before_a_reset_does_not_count_and_from_after_it_does() {
        let (mut remote, handle) = live(transit(1, 3, 0), false);
        let early = ask(&mut remote, &handle, "start");
        let reloaded = json!({"generation": 2, "reason": "reset"});
        handle.push(line("reloaded", reloaded, 3, 2));
        remote.pump();
        let (read, method, _) = handle.sent_requests().pop().expect("the new state");
        handle.take_sent();
        assert_eq!(method, "get_state");
        respond(&handle, &read, transit(2, 3, 2));
        remote.pump();
        assert_eq!(remote.generation(), 2);
        respond(&handle, &early, answered(1));
        remote.pump();
        assert!(!remote.running(), "the reset ended that run");
        let start = ask(&mut remote, &handle, "start");
        respond(&handle, &start, answered(3));
        remote.pump();
        assert!(remote.running(), "started since");
    }

    /// Every answer says whether the net runs, whatever was asked, a
    /// refused read's aside, and so does a line of a net inside, by the
    /// wrapper around it.
    #[test]
    fn every_answer_and_a_net_insides_line_say_whether_the_net_runs() {
        let (mut remote, handle) = live(transit(1, 3, 0), false);
        let asked = remote
            .request("get_place_tokens", json!({"place": "Platform@Depot"}))
            .expect("sent");
        respond(
            &handle,
            &asked,
            json!({"place": "Platform@Depot", "marking_stamp": 3, "count": 1, "offset": 0,
                   "limit": 200, "has_more": false,
                   "tokens": [{"id": "2", "label": "\"Dan\""}],
                   "running": true, "running_stamp": 1}),
        );
        remote.pump();
        assert!(remote.running(), "by a page of a place");
        let asked = ask(&mut remote, &handle, "set_param");
        let result = json!({"marking_stamp": 3, "running": false, "running_stamp": 2});
        respond(&handle, &asked, result);
        remote.pump();
        assert!(!remote.running(), "by an answer nothing else reads");
        let inner = json!({"method": "param_changed", "params": {"param": "seats",
                           "marking_stamp": 9, "running": true, "running_stamp": 3}});
        handle.push(line(
            "nested",
            json!({"path": [], "nested_id": "elsewhere", "event": inner}),
            3,
            3,
        ));
        remote.pump();
        assert!(remote.running(), "by a net inside");
    }

    /// A gap forgets the stamp held, since a new net process counts from 0
    /// (protocol §9.1): what the net was last said to do stands until
    /// the state read after the gap says, whatever its stamp.
    #[test]
    fn a_gap_forgets_the_stamp_and_the_state_after_it_says() {
        let (mut remote, handle) = live(transit(1, 3, 9), false);
        assert!(remote.running());
        let read = gap(&mut remote, &handle);
        assert!(remote.running(), "as last said");
        respond(&handle, &read, transit(1, 0, 0));
        remote.pump();
        assert!(remote.is_live());
        assert!(!remote.running(), "a new net process, at rest");
        let start = ask(&mut remote, &handle, "start");
        respond(&handle, &start, answered(1));
        remote.pump();
        assert!(remote.running());
    }

    /// A change of whether the net runs is a change of what is shown.
    #[test]
    fn a_change_of_running_moves_the_revision_and_an_older_line_does_not() {
        let (mut remote, handle) = live(transit(1, 3, 1), false);
        let stop = ask(&mut remote, &handle, "stop");
        let before = remote.revision();
        respond(&handle, &stop, answered(2));
        remote.pump();
        assert!(remote.revision() > before);
        let again = ask(&mut remote, &handle, "stop");
        let before = remote.revision();
        respond(&handle, &again, answered(1));
        remote.pump();
        assert_eq!(remote.revision(), before, "older");
    }

    /// One line that says whether the net runs, as a net process, or the
    /// answers to what a viewer asked, may write it.
    #[derive(Debug, Clone, Copy)]
    enum Says {
        Idle,
        Heartbeat,
        Stopped,
        Enabled,
        Nested,
        Start,
        Stop,
        State,
        Other,
    }

    fn says() -> impl Strategy<Value = Says> {
        prop_oneof![
            Just(Says::Idle),
            Just(Says::Heartbeat),
            Just(Says::Stopped),
            Just(Says::Enabled),
            Just(Says::Nested),
            Just(Says::Start),
            Just(Says::Stop),
            Just(Says::State),
            Just(Says::Other),
        ]
    }

    /// Some lines, each with its stamp.
    type Lines = Vec<(Says, u64)>;

    /// Some lines in the order they were drawn and in another.
    fn in_two_orders() -> impl Strategy<Value = (Lines, Lines)> {
        prop::collection::vec((says(), 0u64..=9), 1..=12)
            .prop_flat_map(|lines| (Just(lines.clone()), Just(lines).prop_shuffle()))
    }

    /// Brings `lines` to a connection that has asked for every answer among
    /// them, one a frame or all in one, and what it believes after each
    /// frame.
    fn bring(lines: &[(Says, u64)], pipe: bool, at_once: bool) -> Vec<bool> {
        let (mut remote, handle) = live(transit(1, 3, 0), pipe);
        let asked: Vec<Option<String>> = lines
            .iter()
            .map(|(says, _)| {
                let method = match says {
                    Says::Start => "start",
                    Says::Stop => "stop",
                    Says::State => "get_state",
                    Says::Other => "set_param",
                    _ => return None,
                };
                Some(ask(&mut remote, &handle, method))
            })
            .collect();
        let mut believed = Vec::new();
        for ((says, stamp), asked) in lines.iter().zip(&asked) {
            match (says, asked) {
                (Says::State, Some(id)) => respond(&handle, id, transit(1, 3, *stamp)),
                (_, Some(id)) => respond(&handle, id, answered(*stamp)),
                (Says::Heartbeat, _) => {
                    // Its one bus in flight counted wrong would read again.
                    let counts = json!({"reserved": 0, "in_flight": 0, "between_tries": 0,
                                        "abandoned": 0});
                    handle.push(line("heartbeat", counts, 2, *stamp));
                }
                (Says::Stopped, _) => handle.push(ran_dry(3, *stamp)),
                (Says::Enabled, _) => {
                    handle.push(line("enabled", json!({"transitions": {}}), 3, *stamp));
                }
                (Says::Nested, _) => {
                    let inner = json!({"method": "param_changed", "params": {"param": "seats",
                                       "marking_stamp": 9, "running": runs(*stamp),
                                       "running_stamp": stamp}});
                    let nested = json!({"path": [], "nested_id": "elsewhere", "event": inner});
                    handle.push(line("nested", nested, 3, *stamp));
                }
                _ => handle.push(idle(*stamp)),
            }
            if !at_once {
                remote.pump();
                believed.push(remote.running());
            }
        }
        remote.pump();
        believed.push(remote.running());
        believed
    }

    proptest! {
        #![proptest_config(crate::prop::config(256))]

        /// Whatever order the lines come in, and however they fall into
        /// frames, the viewer believes the one of the highest stamp it has
        /// read, so that every order of a set of lines ends the same.
        #[test]
        fn every_order_of_a_set_of_lines_gives_one_result(
            (lines, shuffled) in in_two_orders(),
            pipe in any::<bool>(),
            at_once in any::<bool>(),
        ) {
            let highest = |lines: &[(Says, u64)]| {
                lines.iter().map(|(_, stamp)| *stamp).max().unwrap_or(0)
            };
            for order in [&lines, &shuffled] {
                let believed = bring(order, pipe, at_once);
                prop_assert_eq!(believed.last(), Some(&runs(highest(&lines))));
                if !at_once {
                    for (read, said) in believed.iter().enumerate().take(order.len()) {
                        prop_assert_eq!(*said, runs(highest(&order[..=read])), "{:?}", order);
                    }
                }
            }
        }
    }
}
