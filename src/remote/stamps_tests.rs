//! The marking stamps of nets inside (protocol §12.2, §12.7): what a token
//! or a subnet place lists of its nets says as of which stamp, so that no
//! line is counted twice or missed whatever order an answer and the stream
//! come in, a read of a token is weighed against the changes heard of it,
//! and a net inside is read again only where it has moved.

use petritype::{PlaceId, TokenId};
use proptest::prelude::*;
use serde_json::{Value, json};

use super::testing::{CABIN, answer, cabin, cabin_path, city, live_on, relay_on};
use super::{InnerStatus, RemoteNet, ScriptedHandle, TokenValue};

const DEPOT: PlaceId = PlaceId::new(0);
const BUS: TokenId = TokenId::new(1);
const DAN: TokenId = TokenId::new(2);

/// The running fields every line carries, of a net at rest.
fn at_rest(mut params: Value) -> Value {
    params["running"] = json!(false);
    params["running_stamp"] = json!(0);
    params
}

fn respond(handle: &ScriptedHandle, id: &str, result: Value) {
    let result = at_rest(result);
    handle.push(json!({"id": id, "result": result}).to_string());
}

/// A line of the cabin at `stamp`, the city at 3.
fn in_cabin(handle: &ScriptedHandle, method: &str, params: Value, stamp: u64) {
    let mut params = at_rest(params);
    params["marking_stamp"] = json!(stamp);
    let nested = json!({"path": cabin_path(), "nested_id": CABIN, "marking_stamp": 3,
                        "event": {"method": method, "params": params}});
    handle.push(json!({"method": "nested", "params": at_rest(nested)}).to_string());
}

/// A passenger `id` boards the cabin, which that brings to `stamp`.
fn boards(handle: &ScriptedHandle, id: u64, stamp: u64) {
    let passenger = json!({"place": "Door", "id": id.to_string(), "label": "\"P\""});
    in_cabin(handle, "added", passenger, stamp);
}

/// What `get_token` answers of the bus as the city's stamp 3, its cabin
/// holding `aboard` as of `stamp`.
fn bus_read(aboard: usize, stamp: u64) -> Value {
    json!({"id": "1", "place": "Depot", "type_name": "Vehicle", "marking_stamp": 3,
           "kind": "text", "text": aboard_text(aboard),
           "nets": [{"name": "cabin", "nested_id": CABIN, "path": cabin_path(),
                     "template": "Cabin", "marking_stamp": stamp, "count": aboard}]})
}

fn aboard_text(aboard: usize) -> String {
    format!("Vehicle {{ aboard: {aboard} }}")
}

/// [`city`] at `marking_stamp`, its bus's cabin holding `aboard` as of
/// `stamp`.
fn city_at(marking_stamp: u64, aboard: usize, stamp: u64) -> Value {
    let mut state = city(aboard);
    state["marking_stamp"] = json!(marking_stamp);
    state["marking"]["places"]["Depot"]["tokens"][0]["nets"][0]["marking_stamp"] = json!(stamp);
    state
}

/// The one request sent since the last look: its id, method and params.
#[track_caller]
fn one_sent(handle: &ScriptedHandle) -> (String, String, Value) {
    let mut sent = handle.sent_requests();
    handle.take_sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    sent.remove(0)
}

/// How many the bus's badge counts aboard.
fn aboard(remote: &RemoteNet) -> Option<usize> {
    remote.outer.mirror.inner_count(DEPOT, BUS)
}

fn text(aboard: usize) -> Option<TokenValue> {
    Some(TokenValue::Text(aboard_text(aboard)))
}

fn gap(remote: &mut RemoteNet, handle: &ScriptedHandle) -> String {
    let reason = json!({"method": "stream_gap", "params": {"reason": "reconnected"}});
    handle.push(reason.to_string());
    remote.pump();
    let (id, method, params) = one_sent(handle);
    assert_eq!((method.as_str(), params), ("get_state", json!({})));
    id
}

/// Over a relay the answer to `get_token` overtakes a line it already
/// counts: the passenger is counted once, the value stays, and nothing is
/// asked again; the next line counts.
#[test]
fn an_inner_line_that_a_token_answer_counts_is_not_counted_twice() {
    let (mut remote, handle) = relay_on(city(3));
    remote.fetch_token(BUS);
    let (read, ..) = one_sent(&handle);
    respond(&handle, &read, bus_read(4, 6));
    remote.pump();
    assert_eq!(aboard(&remote), Some(4));
    boards(&handle, 9, 6);
    remote.pump();
    assert_eq!(aboard(&remote), Some(4), "counted by the answer");
    assert_eq!(
        remote.token_value(BUS).cloned(),
        text(4),
        "it holds the passenger"
    );
    assert!(handle.sent_requests().is_empty(), "nothing to read again");
    boards(&handle, 10, 7);
    remote.pump();
    assert_eq!(aboard(&remote), Some(5));
    assert_eq!(remote.token_value(BUS), None, "read before that boarding");
}

/// The same for a whole state that overtakes the lines it reflects; and a
/// line made after the state was read, brought before its answer, is
/// counted once the state is in.
#[test]
fn lines_around_a_states_answer_are_each_counted_once() {
    let (mut remote, handle) = relay_on(city(3));
    let read = gap(&mut remote, &handle);
    boards(&handle, 9, 6);
    boards(&handle, 10, 7);
    boards(&handle, 11, 8);
    respond(&handle, &read, city_at(3, 5, 7));
    remote.pump();
    assert!(remote.is_live());
    assert_eq!(
        aboard(&remote),
        Some(6),
        "the state's five, and the one after it"
    );
    let read = gap(&mut remote, &handle);
    respond(&handle, &read, city_at(3, 7, 9));
    boards(&handle, 12, 9);
    remote.pump();
    assert_eq!(aboard(&remote), Some(7));
}

/// A listing read before lines heard since does not put the count back: a
/// page of the bus's place, at the city's own stamp, which a boarding does
/// not move.
#[test]
fn an_older_listing_does_not_put_a_count_back() {
    let (mut remote, handle) = relay_on(city(3));
    let read = remote
        .request("get_place_tokens", json!({"place": "Depot"}))
        .expect("sent");
    boards(&handle, 9, 6);
    let bus = city(3)["marking"]["places"]["Depot"]["tokens"][0].clone();
    respond(
        &handle,
        &read,
        json!({"place": "Depot", "marking_stamp": 3, "count": 1, "offset": 0, "limit": 200,
               "tokens": [bus], "has_more": false}),
    );
    remote.pump();
    assert_eq!(aboard(&remote), Some(4));
}

/// A line of a net inside that moves no stamp, its `enabled` say, changes
/// nothing a token holds: its value stays.
#[test]
fn a_line_that_moves_no_inner_stamp_leaves_the_tokens_value() {
    let (mut remote, handle) = relay_on(city(3));
    remote.fetch_token(BUS);
    let (read, ..) = one_sent(&handle);
    respond(&handle, &read, bus_read(3, 5));
    in_cabin(&handle, "enabled", json!({"transitions": {}}), 5);
    remote.pump();
    assert_eq!(remote.token_value(BUS).cloned(), text(3));
}

/// The answer to `get_token` says the stamp of the token's net it was read
/// at: one that reflects a change heard while it was in the air is kept,
/// and a change it reflects, heard after it, does not forget it.
#[test]
fn an_answer_that_reflects_the_change_heard_is_kept() {
    for answer_first in [false, true] {
        let (mut remote, handle) = relay_on(city(3));
        remote.fetch_token(DAN);
        let (read, ..) = one_sent(&handle);
        let renamed = |stamp: u64| {
            let params = json!({"place": "Platform@Depot", "id": "2", "label": "\"Daniel\"",
                                "marking_stamp": stamp});
            json!({"method": "mutated", "params": at_rest(params)}).to_string()
        };
        let daniel = json!({"id": "2", "place": "Platform@Depot", "type_name": "String",
                            "marking_stamp": 4, "kind": "json", "value": "Daniel"});
        if answer_first {
            respond(&handle, &read, daniel);
            handle.push(renamed(4));
        } else {
            handle.push(renamed(4));
            respond(&handle, &read, daniel);
        }
        remote.pump();
        assert_eq!(
            remote.token_value(DAN),
            Some(&TokenValue::Json(json!("Daniel"))),
            "answered first: {answer_first}"
        );
        assert!(handle.sent_requests().is_empty(), "nothing asked again");
        handle.push(renamed(5));
        remote.pump();
        assert_eq!(remote.token_value(DAN), None, "a change after it");
    }
}

/// A line of the luggage inside the cabin gives the luggage's stamp, which
/// the bus's answer does not: over a relay the answer to a read in the air
/// may be from before it, and the bus is asked again; on a pipe it was read
/// after it, and is kept.
#[test]
fn a_line_deeper_inside_is_ordered_against_a_read_by_the_transport_alone() {
    for relay in [false, true] {
        let (mut remote, handle) = if relay {
            relay_on(city(3))
        } else {
            live_on(city(3))
        };
        handle.take_sent();
        remote.fetch_token(BUS);
        let (read, ..) = one_sent(&handle);
        let mut path = cabin_path();
        path.as_array_mut()
            .expect("steps")
            .push(json!({"place": "Racks", "token": "3", "net": "luggage"}));
        let packed = json!({"place": "Bags", "id": "1", "label": "Bag", "marking_stamp": 2});
        let nested = json!({"path": path, "nested_id": "9", "marking_stamp": 3,
                            "event": {"method": "added", "params": at_rest(packed)}});
        handle.push(json!({"method": "nested", "params": at_rest(nested)}).to_string());
        respond(&handle, &read, bus_read(3, 5));
        remote.pump();
        let kept = remote.token_value(BUS).is_some();
        assert_eq!(kept, !relay, "over a relay: {relay}");
        assert_eq!(handle.sent_requests().len(), usize::from(relay));
    }
}

/// The cabin's peek is read once and stays current while the cabin does not
/// move, through a state of the city read again after a skipped stamp; and
/// is read again where that state lists the cabin at a higher stamp, the
/// lines of it lost with the rest.
#[test]
fn a_peek_is_read_again_only_where_the_state_lists_its_net_above_it() {
    for moved in [false, true] {
        let (mut remote, handle) = live_on(city(3));
        handle.take_sent();
        remote.peek(CABIN);
        let (read, _, params) = one_sent(&handle);
        assert_eq!(params, json!({"nested_id": CABIN, "token_limit": 0}));
        respond(&handle, &read, cabin(3));
        remote.pump();
        assert!(remote.peek_is_current(CABIN));
        skip_a_stamp(&mut remote, &handle, moved);
        assert_eq!(remote.peek_is_current(CABIN), !moved);
        remote.peek(CABIN);
        assert_eq!(handle.sent_requests().len(), usize::from(moved));
    }
}

/// The city tells stamp 5 where 4 was next, and its state, read again,
/// lists the cabin at 8, or at 5 as it was.
fn skip_a_stamp(remote: &mut RemoteNet, handle: &ScriptedHandle, moved: bool) {
    let params = json!({"param": "fare", "marking_stamp": 5});
    handle.push(json!({"method": "param_changed", "params": at_rest(params)}).to_string());
    remote.pump();
    let (read, method, params) = one_sent(handle);
    assert_eq!((method.as_str(), params), ("get_state", json!({})));
    let (aboard, stamp) = if moved { (4, 8) } else { (3, 5) };
    respond(handle, &read, city_at(5, aboard, stamp));
    remote.pump();
    assert!(remote.outer.mirror.marking_stamp == 5);
}

/// A view of the cabin, and its record for the history, are read again
/// after a state of the city that lists the cabin above them, whose lines
/// they missed; one that lists it as they have it reads neither. Over a
/// relay the listing may only be ahead of the stream, whose losses are told
/// by a gap, and reads neither.
#[test]
fn a_view_and_a_record_are_read_again_only_where_the_state_lists_their_net_above_them() {
    for (moved, relay) in [(false, false), (true, false), (true, true)] {
        let (mut remote, handle) = if relay {
            relay_on(city(3))
        } else {
            live_on(city(3))
        };
        remote.set_recording(true);
        let view = remote.open_inner(DEPOT, BUS).expect("opens");
        answer(&handle, cabin(3));
        remote.pump();
        assert_eq!(remote.inner_status(view), Some(InnerStatus::Live));
        handle.take_sent();
        // Recorded from the view, at its stamp.
        boards(&handle, 9, 6);
        remote.pump();
        assert!(handle.sent_requests().is_empty());
        let params = json!({"param": "fare", "marking_stamp": 5});
        handle.push(json!({"method": "param_changed", "params": at_rest(params)}).to_string());
        remote.pump();
        let (read, ..) = one_sent(&handle);
        respond(
            &handle,
            &read,
            if moved {
                city_at(5, 6, 8)
            } else {
                city_at(5, 4, 6)
            },
        );
        remote.pump();
        let sent = handle.sent_requests();
        let whole = json!({"nested_id": CABIN});
        let reads = if moved && !relay { 2 } else { 0 };
        assert_eq!(
            sent.iter()
                .filter(|(_, method, params)| method == "get_state" && *params == whole)
                .count(),
            reads,
            "moved {moved}, over a relay {relay}: {sent:?}"
        );
        assert_eq!(sent.len(), reads, "{sent:?}");
    }
}

/// What a net process may do to the cabin, and what the viewer may do
/// beside it, one after another.
#[derive(Debug, Clone, Copy)]
enum Step {
    Boards,
    Leaves,
    /// The viewer asks for the bus, or for the city's whole state after a
    /// gap that loses nothing, and the process answers at once: the answer
    /// waits to be brought.
    ReadsBus,
    ReadsCity,
    /// The next line of the stream is brought, or the oldest answer.
    BringsLine,
    BringsAnswer,
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        4 => Just(Step::Boards),
        2 => Just(Step::Leaves),
        2 => Just(Step::ReadsBus),
        1 => Just(Step::ReadsCity),
        5 => Just(Step::BringsLine),
        3 => Just(Step::BringsAnswer),
    ];
    prop::collection::vec(step, 1..=60)
}

proptest! {
    #![proptest_config(crate::prop::config(256))]

    /// Over a relay, however the stream and the answers fall among each
    /// other, once everything has been brought the badge counts who is
    /// aboard, and a value shown is of the cabin as it is.
    #[test]
    fn whatever_order_lines_and_answers_come_in_the_count_ends_true(steps in steps()) {
        let (mut remote, handle) = relay_on(city(3));
        let (mut stamp, mut inside, mut next) = (5u64, 3usize, 10u64);
        let mut stream: std::collections::VecDeque<(bool, u64, u64)> = Default::default();
        let mut answers: std::collections::VecDeque<(String, Value)> = Default::default();
        let brings = |remote: &mut RemoteNet, (on, id, stamp): (bool, u64, u64)| {
            if on {
                boards(&handle, id, stamp);
            } else {
                in_cabin(&handle, "removed", json!({"place": "Door", "id": id.to_string()}), stamp);
            }
            remote.pump();
        };
        let mut aboard_ids: Vec<u64> = vec![1, 2, 3];
        for step in steps {
            match step {
                Step::Boards => {
                    stamp += 1;
                    inside += 1;
                    next += 1;
                    aboard_ids.push(next);
                    stream.push_back((true, next, stamp));
                }
                Step::Leaves => {
                    if let Some(id) = aboard_ids.pop() {
                        stamp += 1;
                        inside -= 1;
                        stream.push_back((false, id, stamp));
                    }
                }
                Step::ReadsBus => remote.fetch_token(BUS),
                Step::ReadsCity => {
                    let reason = json!({"method": "stream_gap", "params": {"reason": "test"}});
                    handle.push(reason.to_string());
                    remote.pump();
                }
                Step::BringsLine => {
                    if let Some(line) = stream.pop_front() {
                        brings(&mut remote, line);
                    }
                }
                Step::BringsAnswer => {
                    if let Some((id, result)) = answers.pop_front() {
                        respond(&handle, &id, result);
                        remote.pump();
                    }
                }
            }
            // The process answers what it has been asked, as it stands.
            for (id, method, _) in handle.sent_requests() {
                let result = match method.as_str() {
                    "get_token" => bus_read(inside, stamp),
                    _ => city_at(3, inside, stamp),
                };
                answers.push_back((id, result));
            }
            handle.take_sent();
        }
        for _ in 0..200 {
            if let Some(line) = stream.pop_front() {
                brings(&mut remote, line);
            } else if let Some((id, result)) = answers.pop_front() {
                respond(&handle, &id, result);
                remote.pump();
            } else {
                break;
            }
            for (id, method, _) in handle.sent_requests() {
                let result = match method.as_str() {
                    "get_token" => bus_read(inside, stamp),
                    _ => city_at(3, inside, stamp),
                };
                answers.push_back((id, result));
            }
            handle.take_sent();
        }
        prop_assert!(stream.is_empty() && answers.is_empty(), "the reads come to an end");
        prop_assert_eq!(aboard(&remote), Some(inside));
        if let Some(value) = remote.token_value(BUS) {
            prop_assert_eq!(Some(value.clone()), text(inside));
        }
    }
}
