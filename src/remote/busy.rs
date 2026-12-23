//! What the connection asks while the server says the net is busy
//! (DESIGN §3.4).
//!
//! The server may answer a request to a net on its worker with `timeout`
//! (the net did not answer in time) or `net_busy`. A read with the same
//! method and params as one the net still owes joins it, so asking the same
//! read again piles nothing up; but each different read waits as a request
//! of its own, and once enough wait the server refuses every request to
//! the net, the owner's `fire` and `step` among them. So from such an
//! answer until the busy time is over (the next answer of the net, or an
//! event of it on the stream other than a `heartbeat`, which counts what is
//! reserved and in flight, whatever it names):
//!
//! - a read the connection made of its own accord and a busy net refused is
//!   owed, and asked again no sooner than [`BUSY_RETRY`] after that refusal
//!   ([`Owed::At`]);
//! - any other read of its own accord waits until the busy time is over
//!   ([`Owed::Free`]): an inner view's state and every recorded inner net's
//!   after a gap in the stream, `distinct` for a net shown anew while the
//!   filter bar is open. The one read that goes at once is the loaded net's
//!   state after a gap, one read whose params never change, since a gap may
//!   have taken the event that would have ended the busy time;
//! - a read asked for a person goes at once: whatever is asked by hand (a
//!   request, a query, a descend, a view opened, a filter changed, the
//!   filter bar opening), and the first ask of the selected token's value
//!   and of a peek into its net, which the inspector repeats every frame;
//!   once refused, those are owed too;
//! - when the busy time is over, every read owed or waiting is asked in
//!   that frame, whatever is left of its five seconds.
//!
//! Every other read the connection makes of its own accord (a page of a
//! place, a count under a projection, a probe of an inner net, a token's
//! nets, a recorded inner net's first state) is made while it handles an
//! event that moves the net, which has ended the busy time already.
//!
//! An answer of the net is a success or a refusal with a code of its own.
//! A refusal a relay could name only by its HTTP status, its body carrying
//! no `reason`, is the word of the control plane or of something in front
//! of it, given without asking the net, the control plane's `409` to a step
//! while another step of the net is in progress among them: it leaves the
//! busy time, every read owed and its five seconds as they were, and begins
//! no busy time.

use std::time::Duration;

use bevy::prelude::*;

use super::{BUSY_RETRY, Followed, RemoteNet, Scope};

/// When a read the connection makes of its own accord is asked again while
/// the net is busy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owed {
    /// A busy net refused it: asked again at this time, by the app's real
    /// clock, or once the busy time is over if that comes first.
    At(Duration),
    /// Wanted while the net is busy and not asked: asked once the busy time
    /// is over.
    Free,
}

impl Owed {
    /// Whether it is asked at `now`, with the net `busy` or not.
    pub(crate) fn due(self, now: Duration, busy: bool) -> bool {
        !busy || matches!(self, Owed::At(at) if at <= now)
    }

    /// Whether it waits for a time still to come, which a frame must be
    /// drawn at.
    fn later(self, now: Duration) -> bool {
        matches!(self, Owed::At(at) if at > now)
    }
}

/// Whether the read a person's selection asks every frame, owed as `owed`,
/// may go now: one not refused goes at once, busy or not; one a busy net
/// refused waits for its time, or for the busy time to be over.
pub(crate) fn may_ask_for_a_person(owed: Option<Owed>, now: Duration, busy: bool) -> bool {
    owed.is_none_or(|owed| owed.due(now, busy))
}

impl RemoteNet {
    /// What a read a busy net refuses now owes: to be asked again no sooner
    /// than five seconds from now.
    pub(crate) fn refused_now(&self) -> Owed {
        Owed::At(self.now.saturating_add(BUSY_RETRY))
    }

    /// Reads one answer of the net for the busy time: an answer that the
    /// net is busy begins it, and any other ends it. A refusal a relay named
    /// by its status alone is no answer of the net, and never comes here.
    pub(crate) fn note_busy(&mut self, busy: bool) {
        if busy && !self.busy {
            self.busy = true;
            self.revision += 1;
        } else if !busy && self.busy {
            self.end_busy();
        }
    }

    /// The busy time is over: every read owed or waiting is due now, and is
    /// asked at the end of this frame's lines ([`ask_owed`](RemoteNet::ask_owed)),
    /// even if another answer in the same frame says the net is busy again;
    /// the reads a person's selection repeats are no longer held back.
    pub(crate) fn end_busy(&mut self) {
        self.busy = false;
        self.revision += 1;
        let now = Some(Owed::At(Duration::ZERO));
        let free = |net: &mut Followed| {
            if net.owed.is_some() {
                net.owed = now;
            }
            for owed in net.distinct_owed.values_mut() {
                *owed = Owed::At(Duration::ZERO);
            }
            net.values_owed.clear();
        };
        free(&mut self.outer);
        for view in self.inner.values_mut() {
            free(&mut view.net);
        }
        for peek in self.peeks.values_mut() {
            peek.owed = None;
        }
        for recorded in self.recorded.values_mut() {
            if recorded.owed.is_some() {
                recorded.owed = now;
            }
        }
    }

    /// Asks again every read owed or waiting whose time has come, by the
    /// time the frame was given: whole states first, then `distinct`, then
    /// the recorded inner nets'.
    pub(crate) fn ask_owed(&mut self) {
        let (now, busy) = (self.now, self.busy);
        let due = |owed: Option<Owed>| owed.is_some_and(|owed| owed.due(now, busy));
        let mut scopes: Vec<Scope> = Vec::new();
        if due(self.outer.owed) {
            scopes.push(Scope::Outer);
        }
        scopes.extend(
            self.inner
                .iter()
                .filter(|(_, view)| due(view.net.owed))
                .map(|(&id, _)| Scope::Inner(id)),
        );
        for scope in scopes {
            if let Some(net) = self.followed_mut(scope) {
                net.owed = None;
            }
            debug!("asking again for a state a busy net owes");
            self.fetch_state(scope);
        }
        let mut distinct: Vec<(Scope, String)> = Vec::new();
        let nets = std::iter::once((Scope::Outer, &self.outer)).chain(
            self.inner
                .iter()
                .filter(|(_, view)| view.live)
                .map(|(&id, view)| (Scope::Inner(id), &view.net)),
        );
        for (scope, net) in nets {
            distinct.extend(
                net.distinct_owed
                    .iter()
                    .filter(|(_, owed)| due(Some(**owed)))
                    .map(|(key, _)| (scope, key.clone())),
            );
        }
        for (scope, key) in distinct {
            self.send_distinct(scope, &key);
        }
        let recorded: Vec<String> = self
            .recorded
            .iter()
            .filter(|(_, recorded)| due(recorded.owed))
            .map(|(id, _)| id.clone())
            .collect();
        for nested_id in recorded {
            if let Some(recorded) = self.recorded.get_mut(&nested_id) {
                recorded.owed = None;
            }
            self.ask_recorded(&nested_id);
        }
    }

    /// A whole state of one net was refused by a busy net: it is owed, and
    /// the net is syncing until it comes, its mirror kept as it was. What
    /// came while it was asked for the read owed reflects.
    pub(crate) fn owe_state(&mut self, scope: Scope) {
        let owed = self.refused_now();
        if let Some(net) = self.followed_mut(scope) {
            net.drop_held();
            net.owed = Some(owed);
        }
    }

    /// Reads a net's whole state again of the connection's own accord, as a
    /// gap or a relay's word on its filters asks: the loaded net's at once,
    /// an inner view's at once unless the net is busy, when it waits until
    /// the busy time is over, the view syncing meanwhile.
    pub(crate) fn resync_of_its_own(&mut self, scope: Scope) {
        if scope == Scope::Outer || !self.busy {
            return self.resync(scope);
        }
        if let Some(net) = self.followed_mut(scope) {
            // An answer to a read made before is let go: the one asked
            // later is after the gap.
            net.awaiting_state = None;
            net.drop_held();
            net.owed.get_or_insert(Owed::Free);
        }
    }

    /// Whether a read is owed at a time still to come, which a frame must
    /// be drawn at. One waiting for the busy time to end waits for a line,
    /// whose arrival wakes the app.
    pub(crate) fn owes_later(&self) -> bool {
        let now = self.now;
        let later = |owed: Option<Owed>| owed.is_some_and(|owed| owed.later(now));
        let net_owes = |net: &Followed| {
            later(net.owed)
                || net.distinct_owed.values().any(|owed| owed.later(now))
                || net.values_owed.values().any(|owed| owed.later(now))
        };
        net_owes(&self.outer)
            || self.inner.values().any(|view| net_owes(&view.net))
            || self.peeks.values().any(|peek| later(peek.owed))
            || self.recorded.values().any(|recorded| later(recorded.owed))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::time::Duration;

    use petritype::{PlaceId, TokenId};
    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::{Owed, may_ask_for_a_person};
    use crate::remote::testing::{live_on, no_progress, place, transition, transition_state};
    use crate::remote::{BUSY_RETRY, RemoteNet, ScriptedHandle};

    /// How many buses the garage holds, each with a cabin of its own.
    const BUSES: usize = 4;

    /// The nested id of bus `n`'s cabin.
    fn cabin_id(n: usize) -> String {
        format!("c{n}")
    }

    /// The path of bus `n`'s cabin.
    fn cabin_path(n: usize) -> Value {
        json!([{"place": "Depot", "token": n.to_string(), "net": "cabin"}])
    }

    /// The loaded net: `Depot`, a nested place holding the buses, each with
    /// a cabin of its own, and `Gate`, holding one token.
    fn garage() -> Value {
        let buses: Vec<Value> = (1..=BUSES)
            .map(|n| {
                json!({"id": n.to_string(), "label": format!("Bus {n}"),
                       "nets": [{"name": "cabin", "nested_id": cabin_id(n), "path": cabin_path(n),
                                 "template": "Cabin", "marking_stamp": 5, "count": 1}]})
            })
            .collect();
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "garage", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Depot", "type_name": "Vehicle", "serializable": true, "nested": true,
                     "stepping": "inner_first"},
                    {"name": "Gate", "type_name": "String", "serializable": true},
                ],
                "tie_break": "first_declared",
                "transitions": [transition("Leave")],
                "arcs": [{"name": "depot", "place": "Depot", "transition": "Leave",
                          "direction": "in", "does": "take"}],
            },
            "transitions": {"Leave": transition_state(1)},
            "marking": {"places": {
                "Depot": {"count": BUSES, "tokens": buses},
                "Gate": {"count": 1, "tokens": [{"id": "9", "label": "\"open\""}]},
            }},
            "progress": no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    /// Bus `n`'s cabin, with one passenger at its door.
    fn cabin(n: usize) -> Value {
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "cabin", "generation": 1,
            "marking_stamp": 5, "running": false, "running_stamp": 0,
            "path": cabin_path(n), "nested_id": cabin_id(n), "template": "Cabin",
            "topology": {
                "places": [place("Door"), place("Seats")],
                "tie_break": "first_declared",
                "transitions": [transition("Sit")],
                "arcs": [
                    {"name": "passenger", "place": "Door", "transition": "Sit", "direction": "in",
                     "does": "take"},
                    {"name": "seats", "place": "Seats", "transition": "Sit", "direction": "out", "count": 1},
                ],
            },
            "transitions": {"Sit": transition_state(1)},
            "marking": {"places": {"Door": {"count": 1, "tokens": [{"id": "1", "label": "\"P\""}]}}},
            "progress": no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    /// An event of bus `n`'s cabin, at the cabin's version `version`.
    fn cabin_event(n: usize, version: u64) -> String {
        json!({"method": "nested", "params": {
            "path": cabin_path(n), "nested_id": cabin_id(n),
            "event": {"method": "added", "params": {"place": "Seats", "id": format!("{}", 10 + version),
                                                    "label": "\"Q\"", "marking_stamp": version,
                                                    "running": false, "running_stamp": 0}},
            "marking_stamp": 3, "running": false, "running_stamp": 0}})
        .to_string()
    }

    /// A request as the far end reads it: its id, and its method with its
    /// params, the pair a relay tells reads apart by.
    struct Sent {
        id: String,
        read: String,
        params: Value,
    }

    /// A connection live on the garage, and a clock of its own.
    struct Rig {
        remote: RemoteNet,
        handle: ScriptedHandle,
    }

    impl Rig {
        fn new() -> Rig {
            let (remote, handle) = live_on(garage());
            handle.take_sent();
            Rig { remote, handle }
        }

        /// One frame, `step` after the last.
        fn frame(&mut self, step: Duration) {
            self.remote.now += step;
            self.remote.pump();
        }

        /// The requests sent since the last call.
        fn sent(&self) -> Vec<Sent> {
            self.handle
                .take_sent()
                .iter()
                .map(|line| {
                    let request: Value = serde_json::from_str(line).expect("a JSON line");
                    Sent {
                        id: request["id"].as_str().unwrap_or_default().to_string(),
                        read: format!(
                            "{} {}",
                            request["method"].as_str().unwrap_or_default(),
                            request["params"]
                        ),
                        params: request["params"].clone(),
                    }
                })
                .collect()
        }

        fn answer(&self, id: &str, result: Value) {
            self.handle
                .push(json!({ "id": id, "result": result }).to_string());
        }

        fn refuse(&self, id: &str, code: &str) {
            let error = json!({"code": code, "message": "the net runs a transition function"});
            self.handle
                .push(json!({ "id": id, "error": error }).to_string());
        }

        /// Refuses `id` as a relay words a refusal whose body carried no
        /// `reason`: by its status alone, as the control plane refuses a
        /// step while another step of the net is in progress.
        fn refuse_by_status(&self, id: &str) {
            let error = json!({"code": "http_409",
                               "message": "409 Conflict: {\"detail\": \"A step is already in progress for this net\"}",
                               "by_status": true});
            self.handle
                .push(json!({ "id": id, "error": error }).to_string());
        }

        fn push(&self, line: impl Into<String>) {
            self.handle.push(line);
        }
    }

    /// A rig recording the garage's inner nets, every cabin's record begun,
    /// a view of the first cabin live, and a peek into the second answered.
    fn recording() -> Rig {
        let mut rig = Rig::new();
        rig.remote.set_recording(true);
        for n in 1..=BUSES {
            rig.push(cabin_event(n, 6));
        }
        rig.frame(Duration::from_millis(16));
        let asked = rig.sent();
        assert_eq!(asked.len(), BUSES, "one read of each cabin for its record");
        for (sent, n) in asked.iter().zip(1..) {
            assert_eq!(sent.params["nested_id"], cabin_id(n));
            rig.answer(&sent.id, cabin(n));
        }
        rig.frame(Duration::from_millis(16));
        rig.remote
            .open_inner(PlaceId::new(0), TokenId::new(1))
            .expect("a view of the first cabin");
        rig.remote.peek(&cabin_id(2));
        for sent in rig.sent() {
            match sent.params.get("token_limit") {
                Some(_) => rig.answer(&sent.id, cabin(2)),
                None => rig.answer(&sent.id, cabin(1)),
            }
        }
        rig.frame(Duration::from_millis(16));
        assert!(rig.sent().is_empty());
        assert!(rig.remote.busy().is_none());
        rig
    }

    /// The test's own request by hand, refused as a busy net refuses it:
    /// the busy time begins.
    fn begin_busy(rig: &mut Rig) {
        rig.remote.request("step", json!({})).expect("sent");
        for sent in rig.sent() {
            rig.refuse(&sent.id, "timeout");
        }
        rig.frame(Duration::from_millis(16));
        assert_eq!(rig.remote.busy(), Some("the net is busy"));
    }

    /// A busy spell of a minute, at ten frames a second: a stream gap every
    /// ten seconds, as a page hidden and shown again has, and every request
    /// refused `net_busy` at once. A second in, a person selects the third
    /// bus.
    /// Returns every read sent, by method and params, with the times it was
    /// sent, and the reads asked by hand.
    fn busy_minute(rig: &mut Rig) -> (BTreeMap<String, Vec<Duration>>, BTreeSet<String>) {
        let mut sent: BTreeMap<String, Vec<Duration>> = BTreeMap::new();
        let mut by_hand = BTreeSet::new();
        let tick = Duration::from_millis(100);
        for frame in 0..600 {
            if frame % 100 == 0 {
                rig.push(
                    json!({"method": "stream_gap", "params": {"reason": "the page was hidden"}})
                        .to_string(),
                );
            }
            rig.frame(tick);
            // A person selects the third bus, a second after the spell
            // began: the inspector asks for its value and peeks into its
            // cabin every frame from then on.
            if frame >= 10 {
                rig.remote.fetch_token(TokenId::new(3));
                rig.remote.peek(&cabin_id(3));
            }
            for request in rig.sent() {
                if frame == 10 {
                    by_hand.insert(request.read.clone());
                }
                sent.entry(request.read).or_default().push(rig.remote.now);
                rig.refuse(&request.id, "net_busy");
            }
            assert!(rig.remote.busy().is_some(), "busy all minute");
        }
        (sent, by_hand)
    }

    #[test]
    fn a_busy_spell_asks_no_growing_set_of_different_reads() {
        let mut rig = recording();
        begin_busy(&mut rig);
        let (sent, by_hand) = busy_minute(&mut rig);
        for (read, times) in &sent {
            eprintln!("{} times: {read}", times.len());
        }
        let different = sent.len();
        let total: usize = sent.values().map(Vec::len).sum();
        eprintln!("{different} different reads, {total} requests in a minute");
        // What is sent while the net is busy: the loaded net's state, the
        // one read whose params never change, which a gap needs, and the
        // read a person asked for, each asked again no sooner than five
        // seconds after its refusal; nothing of the cabins.
        let outer = format!("get_state {}", json!({}));
        let allowed: BTreeSet<String> = by_hand.iter().cloned().chain([outer]).collect();
        let others: Vec<&String> = sent
            .keys()
            .filter(|read| !allowed.contains(*read))
            .collect();
        assert!(others.is_empty(), "reads begun while busy: {others:?}");
        assert!(different <= allowed.len());
        floor_kept(&sent);
    }

    /// Every read asked again no sooner than five seconds after the last.
    #[track_caller]
    fn floor_kept(sent: &BTreeMap<String, Vec<Duration>>) {
        for (read, times) in sent {
            for pair in times.windows(2) {
                assert!(
                    pair[1] - pair[0] >= Duration::from_secs(5),
                    "{read} asked again {:?} after a refusal",
                    pair[1] - pair[0]
                );
            }
        }
    }

    #[test]
    fn what_a_person_selects_while_the_net_is_busy_is_asked_at_once_and_then_each_five_seconds() {
        let mut rig = recording();
        begin_busy(&mut rig);
        assert!(rig.remote.is_live());
        // Twenty seconds at sixty frames a second, the third bus selected
        // from the first: its value and a peek into its cabin are asked
        // every frame, as the inspector asks them, and refused at once.
        let mut sent: BTreeMap<String, Vec<Duration>> = BTreeMap::new();
        let mut first = BTreeSet::new();
        for frame in 0..1200 {
            rig.frame(Duration::from_micros(16_667));
            rig.remote.fetch_token(TokenId::new(3));
            rig.remote.peek(&cabin_id(3));
            for request in rig.sent() {
                if frame == 0 {
                    first.insert(request.read.clone());
                }
                sent.entry(request.read).or_default().push(rig.remote.now);
                rig.refuse(&request.id, "net_busy");
            }
        }
        for (read, times) in &sent {
            eprintln!("{} times: {read}", times.len());
        }
        let value = format!("get_token {}", json!({"id": "3"}));
        let peek = format!(
            "get_state {}",
            json!({"nested_id": cabin_id(3), "token_limit": 0})
        );
        // Each goes in the frame it is first asked for, the net busy or not.
        assert_eq!(first, BTreeSet::from([value.clone(), peek.clone()]));
        assert_eq!(sent.keys().cloned().collect::<BTreeSet<_>>(), first);
        // And is asked again once each five seconds after its refusal.
        for read in [&value, &peek] {
            let times = sent[read].len();
            assert!((4..=5).contains(&times), "{read} asked {times} times");
        }
        floor_kept(&sent);
    }

    /// The reads every frame of `rig` sent, by method and params, with the
    /// ones of the frame that `then` comes before.
    fn frame_after(rig: &mut Rig, then: impl FnOnce(&mut Rig)) -> BTreeSet<String> {
        then(rig);
        rig.frame(Duration::from_millis(16));
        rig.sent().into_iter().map(|request| request.read).collect()
    }

    #[test]
    fn when_an_event_of_the_net_lands_every_read_owed_or_waiting_goes_in_that_frame() {
        let mut rig = recording();
        // A cabin first heard of: its record's read is in the air when the
        // busy time begins, and is refused.
        let late = 9;
        rig.push(cabin_event(late, 6));
        rig.frame(Duration::from_millis(16));
        let record = rig.sent();
        assert_eq!(record.len(), 1);
        begin_busy(&mut rig);
        rig.refuse(&record[0].id, "timeout");
        // A gap: the loaded net's state goes, and is refused; the view of
        // the first cabin and the cabins' records wait.
        rig.push(json!({"method": "stream_gap", "params": {"reason": "reconnected"}}).to_string());
        rig.frame(Duration::from_millis(16));
        let asked = rig.sent();
        let reads: Vec<&str> = asked.iter().map(|request| request.read.as_str()).collect();
        assert_eq!(reads, [format!("get_state {}", json!({}))]);
        rig.refuse(&asked[0].id, "net_busy");
        rig.frame(Duration::from_millis(16));
        let refused = rig.remote.now;
        // A second of frames: nothing more is asked.
        for _ in 0..60 {
            rig.frame(Duration::from_micros(16_667));
            assert!(rig.sent().is_empty());
        }
        assert_eq!(rig.remote.status(), "syncing, the net is busy");
        // An event of the net: the busy time is over, and every read owed
        // or waiting goes in that frame, not five seconds after the refusal.
        let went = frame_after(&mut rig, |rig| {
            rig.push(
                json!({"method": "enabled",
                            "params": {"transitions": {"Leave": {"enabling_degree": 1,
                                                                 "waiting_for_free_token": false,
                                                                 "firable": true, "waiting_for_thread": false}},
                                       "marking_stamp": 3, "running": false, "running_stamp": 0}})
                .to_string(),
            );
        });
        assert!(rig.remote.now - refused < Duration::from_secs(5));
        assert_eq!(rig.remote.busy(), None);
        let state = |nested: Option<String>| match nested {
            None => format!("get_state {}", json!({})),
            Some(id) => format!("get_state {}", json!({ "nested_id": id })),
        };
        let mut wanted: BTreeSet<String> = (1..=BUSES).map(|n| state(Some(cabin_id(n)))).collect();
        wanted.insert(state(None));
        wanted.insert(state(Some(cabin_id(late))));
        assert_eq!(went, wanted);
    }

    /// A heartbeat of the loaded net, as the worker sends one: naming the
    /// transition of the firing that has run longest, or none in flight.
    fn heartbeat(transition: Option<&str>) -> String {
        let mut params = json!({"reserved": 0, "in_flight": u64::from(transition.is_some()), "between_tries": 0, "abandoned": 0,
                                "marking_stamp": 3, "running": false, "running_stamp": 0});
        if let Some(transition) = transition {
            params["longest"] = json!({"firing": 1, "transition": transition,
                                       "launched_at": "2026-11-25T10:00:00.000Z"});
        }
        json!({"method": "heartbeat", "params": params}).to_string()
    }

    #[test]
    fn a_heartbeat_leaves_the_busy_time_as_it_was_and_the_next_event_ends_it() {
        let mut rig = recording();
        begin_busy(&mut rig);
        // A gap: the loaded net's state goes, and is refused, and is owed;
        // the view of the first cabin and the cabins' records wait.
        rig.push(json!({"method": "stream_gap", "params": {"reason": "reconnected"}}).to_string());
        rig.frame(Duration::from_millis(16));
        let asked = rig.sent();
        assert_eq!(asked.len(), 1);
        rig.refuse(&asked[0].id, "net_busy");
        rig.frame(Duration::from_millis(16));
        assert_eq!(rig.remote.status(), "syncing, the net is busy");
        // Heartbeats, naming no transition and then the one whose
        // transition function runs: each is kept as the last heartbeat, the
        // words stay, and nothing owed or waiting is let go.
        for transition in [None, Some("Leave")] {
            let went = frame_after(&mut rig, |rig| rig.push(heartbeat(transition)));
            assert!(went.is_empty(), "let go by a heartbeat: {went:?}");
            assert_eq!(rig.remote.busy(), Some("the net is busy"));
            assert_eq!(rig.remote.status(), "syncing, the net is busy");
            let beat = rig.remote.heartbeat().expect("kept");
            assert_eq!(
                beat.longest
                    .as_ref()
                    .map(|longest| longest.transition.as_str()),
                transition
            );
        }
        // So is one wrapped in a `nested`, which no net process sends.
        let nested = |event: &str| match crate::remote::wire::parse_line(event) {
            Some(crate::remote::wire::Line::Notification(notification)) => {
                crate::remote::ends_busy(&notification)
            }
            _ => panic!("not a notification: {event}"),
        };
        let wrapped = |event: Value| {
            json!({"method": "nested", "params": {"path": cabin_path(1), "nested_id": cabin_id(1),
                                                  "event": event, "marking_stamp": 3,
                                                  "running": false, "running_stamp": 0}})
            .to_string()
        };
        let beat: Value = serde_json::from_str(&heartbeat(Some("Sit"))).expect("JSON");
        assert!(!nested(&wrapped(beat)));
        let added: Value = serde_json::from_str(&cabin_event(1, 7)).expect("JSON");
        assert!(nested(&wrapped(added["params"]["event"].clone())));
        // An event of the net ends it: everything owed or waiting goes in
        // that frame.
        let went = frame_after(&mut rig, |rig| {
            rig.push(
                json!({"method": "enabled",
                            "params": {"transitions": {"Leave": {"enabling_degree": 1,
                                                                 "waiting_for_free_token": false,
                                                                 "firable": true, "waiting_for_thread": false}},
                                       "marking_stamp": 3, "running": false, "running_stamp": 0}})
                .to_string(),
            );
        });
        assert_eq!(rig.remote.busy(), None);
        assert!(
            went.contains(&format!("get_state {}", json!({}))),
            "{went:?}"
        );
        assert_eq!(went.len(), BUSES + 1, "{went:?}");
    }

    /// A rig busy since its step was refused `timeout`, with the value of
    /// the token a person selected refused `net_busy` and owed: the time of
    /// that refusal.
    fn owing_a_value(rig: &mut Rig) -> Duration {
        begin_busy(rig);
        rig.remote.fetch_token(TokenId::new(3));
        let asked = rig.sent();
        assert_eq!(asked.len(), 1, "the person's read goes at once");
        rig.refuse(&asked[0].id, "net_busy");
        rig.frame(Duration::from_millis(16));
        rig.remote.now
    }

    /// The test's own step by hand, as a person presses Step again: its
    /// request's id.
    fn step_again(rig: &mut Rig) -> String {
        rig.remote.request("step", json!({})).expect("sent");
        let asked = rig.sent();
        assert_eq!(asked.len(), 1);
        asked[0].id.clone()
    }

    #[test]
    fn a_refusal_named_only_by_its_status_leaves_the_busy_time_and_the_owed_reads_as_they_were() {
        let mut rig = Rig::new();
        let refused = owing_a_value(&mut rig);
        let value = format!("get_token {}", json!({"id": "3"}));
        // A second and a half on, at sixty frames a second, the inspector
        // asking for the value every frame: nothing goes.
        for _ in 0..90 {
            rig.frame(Duration::from_micros(16_667));
            rig.remote.fetch_token(TokenId::new(3));
            assert!(rig.sent().is_empty());
        }
        // Step pressed again, and refused at once by the control plane, by
        // its status alone: no word of the net.
        let step = step_again(&mut rig);
        rig.refuse_by_status(&step);
        rig.frame(Duration::from_micros(16_667));
        assert_eq!(rig.remote.busy(), Some("the net is busy"));
        assert_eq!(rig.remote.status(), "live, the net is busy");
        // The owed value waits out its five seconds, and goes in the first
        // frame after them.
        let mut went = None;
        while went.is_none() {
            rig.frame(Duration::from_micros(16_667));
            rig.remote.fetch_token(TokenId::new(3));
            let asked: Vec<String> = rig.sent().into_iter().map(|sent| sent.read).collect();
            if !asked.is_empty() {
                assert_eq!(asked, [value.as_str()]);
                went = Some(rig.remote.now);
            }
            assert_eq!(rig.remote.status(), "live, the net is busy");
            assert!(
                rig.remote.now - refused < Duration::from_secs(6),
                "never asked again"
            );
        }
        let waited = went.expect("asked again") - refused;
        assert!(
            waited >= Duration::from_secs(5),
            "asked again {waited:?} after its refusal"
        );
        assert!(
            waited < Duration::from_secs(5) + Duration::from_millis(20),
            "{waited:?}"
        );
    }

    #[test]
    fn a_refusal_with_a_reason_of_the_nets_ends_the_busy_time() {
        let mut rig = Rig::new();
        owing_a_value(&mut rig);
        // A press of a control the net does not know: refused by the net,
        // in its own words.
        rig.remote
            .request("press", json!({"control": "Bell"}))
            .expect("sent");
        let asked = rig.sent();
        assert_eq!(asked.len(), 1);
        rig.refuse(&asked[0].id, "unknown_control");
        rig.frame(Duration::from_micros(16_667));
        assert_eq!(rig.remote.busy(), None);
        assert_eq!(rig.remote.status(), "live");
        // The value goes again at once, its five seconds not out.
        rig.remote.fetch_token(TokenId::new(3));
        let went: Vec<String> = rig.sent().into_iter().map(|sent| sent.read).collect();
        assert_eq!(went, [format!("get_token {}", json!({"id": "3"}))]);
    }

    #[test]
    fn a_set_filter_answer_is_the_relays_own_and_leaves_the_busy_time_as_it_was() {
        let mut rig = recording();
        begin_busy(&mut rig);
        let filter = petritype::Query::new().in_places([PlaceId::new(1)]);
        // A change of the filter by hand: `set_filter`, then the state read
        // through it.
        rig.remote.project(Some(&filter));
        rig.frame(Duration::from_millis(16));
        let asked = rig.sent();
        let methods: Vec<&str> = asked
            .iter()
            .map(|request| request.read.split(' ').next().unwrap_or_default())
            .collect();
        assert_eq!(methods, ["set_filter", "get_state"]);
        rig.answer(&asked[0].id, json!({"projected": true}));
        rig.frame(Duration::from_millis(16));
        assert_eq!(rig.remote.busy(), Some("the net is busy"));
        rig.refuse(&asked[1].id, "net_busy");
        rig.frame(Duration::from_millis(16));
        assert_eq!(rig.remote.status(), "syncing, the net is busy");
    }

    #[test]
    fn a_distinct_a_busy_net_refused_is_asked_again_once_the_busy_time_ends() {
        let mut rig = recording();
        begin_busy(&mut rig);
        // By hand, the filter bar opening: at once, and refused.
        rig.remote.fetch_distinct("class");
        rig.frame(Duration::from_millis(16));
        let asked = rig.sent();
        assert_eq!(asked.len(), 1);
        rig.refuse(&asked[0].id, "net_busy");
        // Of its own accord, the net shown changing under the open bar:
        // it waits.
        rig.remote.ask_distinct("colour", false);
        for _ in 0..120 {
            rig.frame(Duration::from_micros(16_667));
            rig.remote.fetch_distinct("class");
            assert!(rig.sent().is_empty());
        }
        let went = frame_after(&mut rig, |rig| {
            rig.push(
                json!({"method": "enabled",
                            "params": {"transitions": {"Leave": {"enabling_degree": 0,
                                                                 "waiting_for_free_token": false,
                                                                 "firable": false, "waiting_for_thread": false}},
                                       "marking_stamp": 3, "running": false, "running_stamp": 0}})
                .to_string(),
            );
        });
        let keys: BTreeSet<String> = ["class", "colour"]
            .into_iter()
            .map(|key| format!("distinct {}", json!({ "key": key })))
            .collect();
        assert_eq!(went, keys);
    }

    fn duration_strategy() -> impl Strategy<Value = Duration> {
        prop_oneof![
            Just(Duration::ZERO),
            Just(Duration::from_nanos(1)),
            Just(BUSY_RETRY),
            Just(Duration::MAX.saturating_sub(BUSY_RETRY)),
            Just(Duration::MAX.saturating_sub(Duration::from_nanos(1))),
            Just(Duration::MAX),
            (any::<u64>(), 0u32..1_000_000_000)
                .prop_map(|(secs, nanos)| Duration::new(secs, nanos)),
        ]
    }

    fn owed_strategy() -> impl Strategy<Value = Owed> {
        prop_oneof![Just(Owed::Free), duration_strategy().prop_map(Owed::At),]
    }

    #[derive(Debug, Clone)]
    enum BusyOp {
        RefuseTimeout,
        RefuseNetBusy,
        RefuseByStatus,
        RefuseNormal,
        AnswerStepOk,
        Heartbeat { with_transition: bool },
        StreamGap,
        Projection,
        SetFilter { enable: bool },
        EnabledEvent,
        EndThenBusySameFrame,
        AskPersonReads,
        Advance { millis: u64 },
    }

    fn busy_op_strategy() -> impl Strategy<Value = BusyOp> {
        prop_oneof![
            2 => Just(BusyOp::RefuseTimeout),
            2 => Just(BusyOp::RefuseNetBusy),
            2 => Just(BusyOp::RefuseByStatus),
            2 => Just(BusyOp::RefuseNormal),
            2 => Just(BusyOp::AnswerStepOk),
            2 => any::<bool>().prop_map(|with_transition| BusyOp::Heartbeat { with_transition }),
            2 => Just(BusyOp::StreamGap),
            1 => Just(BusyOp::Projection),
            2 => any::<bool>().prop_map(|enable| BusyOp::SetFilter { enable }),
            2 => Just(BusyOp::EnabledEvent),
            2 => Just(BusyOp::EndThenBusySameFrame),
            2 => Just(BusyOp::AskPersonReads),
            2 => (1u64..=6_000).prop_map(|millis| BusyOp::Advance { millis }),
        ]
    }

    fn enabled_event() -> String {
        json!({"method": "enabled",
               "params": {"transitions": {"Leave": {"enabling_degree": 1,
                                                    "waiting_for_free_token": false,
                                                    "firable": true, "waiting_for_thread": false}},
                          "marking_stamp": 3, "running": false, "running_stamp": 0}})
        .to_string()
    }

    proptest! {
        #![proptest_config(crate::prop::config(128))]

        #[test]
        fn owed_due_later_and_person_predicates_hold(
            owed in owed_strategy(),
            opt_owed in prop::option::of(owed_strategy()),
            now in duration_strategy(),
            now2 in duration_strategy(),
            busy in any::<bool>(),
        ) {
            // When not busy, every owed read is due immediately.
            prop_assert!(owed.due(now, false));
            match owed {
                Owed::Free => {
                    prop_assert!(!owed.due(now, true));
                    prop_assert!(!owed.later(now));
                }
                Owed::At(at) => {
                    prop_assert_eq!(owed.due(now, true), at <= now);
                    prop_assert_eq!(owed.later(now), at > now);
                    // When busy, `At` is either due now or waiting for later.
                    prop_assert_ne!(owed.due(now, true), owed.later(now));
                }
            }

            // Monotonicity in `now`.
            let (earlier, later) = if now <= now2 { (now, now2) } else { (now2, now) };
            if owed.due(earlier, busy) {
                prop_assert!(owed.due(later, busy));
            }

            // Person reads: unrefused goes immediately even when busy; refused follows `due`.
            prop_assert!(may_ask_for_a_person(None, now, busy));
            prop_assert_eq!(
                may_ask_for_a_person(opt_owed, now, busy),
                opt_owed.is_none_or(|o| o.due(now, busy))
            );
        }

        #[test]
        fn refused_now_saturates_without_overflow(now in duration_strategy()) {
            let (transport, _handle) = crate::remote::ScriptedTransport::new();
            let mut remote = RemoteNet::connect(transport, None, json!({}));
            remote.now = now;
            let owed = remote.refused_now();
            prop_assert_eq!(owed, Owed::At(now.saturating_add(BUSY_RETRY)));
            if now < Duration::MAX {
                prop_assert!(!owed.due(now, true));
                prop_assert!(owed.later(now));
            }
        }
    }

    proptest! {
        #![proptest_config(crate::prop::config(64))]

        #[test]
        fn busy_state_machine_invariants_over_arbitrary_sequences(
            ops in prop::collection::vec(busy_op_strategy(), 1..=35),
        ) {
            let mut rig = recording();
            let mut expected_busy = false;
            let outer_get_state = format!("get_state {}", json!({}));

            for op in ops {
                match op {
                    BusyOp::RefuseTimeout => {
                        let id = step_again(&mut rig);
                        rig.refuse(&id, "timeout");
                        rig.frame(Duration::from_millis(16));
                        rig.sent();
                        expected_busy = true;
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                    }
                    BusyOp::RefuseNetBusy => {
                        let id = step_again(&mut rig);
                        rig.refuse(&id, "net_busy");
                        rig.frame(Duration::from_millis(16));
                        rig.sent();
                        expected_busy = true;
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                    }
                    BusyOp::RefuseByStatus => {
                        let id = step_again(&mut rig);
                        rig.refuse_by_status(&id);
                        rig.frame(Duration::from_millis(16));
                        rig.sent();
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                    }
                    BusyOp::RefuseNormal => {
                        rig.remote
                            .request("press", json!({"control": "Bell"}))
                            .expect("sent");
                        let asked = rig.sent();
                        for req in asked {
                            rig.refuse(&req.id, "unknown_control");
                        }
                        rig.frame(Duration::from_millis(16));
                        rig.sent();
                        expected_busy = false;
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                        prop_assert!(!rig.remote.owes_later());
                    }
                    BusyOp::AnswerStepOk => {
                        let id = step_again(&mut rig);
                        rig.answer(
                            &id,
                            json!({"firings": [], "marking_stamp": 3, "running": false, "running_stamp": 0}),
                        );
                        rig.frame(Duration::from_millis(16));
                        rig.sent();
                        expected_busy = false;
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                        prop_assert!(!rig.remote.owes_later());
                    }
                    BusyOp::Heartbeat { with_transition } => {
                        rig.push(heartbeat(with_transition.then_some("Leave")));
                        rig.frame(Duration::from_millis(16));
                        rig.sent();
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                    }
                    BusyOp::StreamGap => {
                        rig.push(
                            json!({"method": "stream_gap", "params": {"reason": "reconnected"}})
                                .to_string(),
                        );
                        rig.frame(Duration::from_millis(16));
                        let asked = rig.sent();
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                        if expected_busy {
                            for req in asked {
                                if req.read == outer_get_state {
                                    rig.refuse(&req.id, "net_busy");
                                }
                            }
                            rig.frame(Duration::from_millis(1));
                            rig.sent();
                            prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                        }
                    }
                    BusyOp::Projection => {
                        rig.push(
                            json!({"method": "projection", "params": {"filters": []}}).to_string(),
                        );
                        rig.frame(Duration::from_millis(16));
                        rig.sent();
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                    }
                    BusyOp::SetFilter { enable } => {
                        let filter = petritype::Query::new().in_places([PlaceId::new(1)]);
                        rig.remote.project(enable.then_some(&filter));
                        let asked = rig.sent();
                        for req in asked {
                            if req.read.starts_with("set_filter ") {
                                rig.answer(&req.id, json!({"projected": enable}));
                            }
                        }
                        rig.frame(Duration::from_millis(16));
                        rig.sent();
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                    }
                    BusyOp::EnabledEvent => {
                        rig.push(enabled_event());
                        rig.frame(Duration::from_millis(16));
                        rig.sent();
                        expected_busy = false;
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                        prop_assert!(!rig.remote.owes_later());
                    }
                    BusyOp::EndThenBusySameFrame => {
                        let id = step_again(&mut rig);
                        let outer_was_owed = rig.remote.outer.owed.is_some();
                        let was_busy = expected_busy;
                        rig.push(enabled_event());
                        rig.refuse(&id, "net_busy");
                        rig.frame(Duration::from_millis(16));
                        let went: BTreeSet<String> =
                            rig.sent().into_iter().map(|req| req.read).collect();
                        expected_busy = true;
                        prop_assert_eq!(rig.remote.busy(), Some("the net is busy"));
                        if was_busy && outer_was_owed {
                            prop_assert!(
                                went.contains(&outer_get_state),
                                "owed outer state must go in the frame end_busy ran, even if net_busy followed: {went:?}"
                            );
                        }
                    }
                    BusyOp::AskPersonReads => {
                        rig.remote.fetch_token(TokenId::new(3));
                        rig.remote.peek(&cabin_id(3));
                        let asked = rig.sent();
                        if expected_busy && !asked.is_empty() {
                            for req in asked {
                                rig.refuse(&req.id, "net_busy");
                            }
                            rig.frame(Duration::from_millis(1));
                            rig.sent();
                        }
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                    }
                    BusyOp::Advance { millis } => {
                        rig.frame(Duration::from_millis(millis));
                        let asked = rig.sent();
                        if expected_busy && !asked.is_empty() {
                            for req in asked {
                                rig.refuse(&req.id, "net_busy");
                            }
                            rig.frame(Duration::from_millis(1));
                            rig.sent();
                        }
                        prop_assert_eq!(rig.remote.busy().is_some(), expected_busy);
                    }
                }
            }
        }
    }
}
