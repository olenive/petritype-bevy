//! A net in another process, headless: the remote source over a scripted
//! transport and over the Rust runner's own state machine in process.
//!
//! Every app here runs `MinimalPlugins` plus [`MirrorPlugin`] with a
//! [`RemoteNet`] in place of a `NetRes`. Python-shaped lines are written by
//! hand from the protocol's examples and pushed through a
//! [`ScriptedHandle`]; Rust-shaped ones come from
//! `petritype_runner::Owner`, driven exactly as its transcript harness
//! drives it. After every update the token entities must be the mirror's
//! tokens, as `tests/mirror.rs` checks for a net in process.

mod common;

use common::*;
use petritype::{Counts, Does, FailureKind, FiringId, InputToken, PlacedToken, Runs};
use petritype_bevy::{
    ClosedGroups, FiringStats, GroupView, GroupsAtStart, LayoutNode, LayoutRes, NetRes, TokenFill,
};

// ----- the handshake -------------------------------------------------------------

#[test]
fn a_remote_net_connects_and_builds_the_view_from_the_state() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    let load = connect(
        &mut app,
        &handle,
        python_describe(),
        python_load(1),
        python_state(1),
    );
    assert_eq!(load, json!({"net": "parcel-distribution", "params": {}}));
    assert!(remote(&app).is_live());
    assert_eq!(remote(&app).runtime(), Some("python"));
    assert_eq!(remote(&app).runtime_version(), Some("0.9.0"));
    assert_eq!(remote(&app).net_name(), Some("parcel-distribution"));

    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.places.len(), 4);
    assert_eq!(index.transitions.len(), 4);
    assert_eq!(index.arcs.len(), 12);
    assert_eq!(index.tokens.len(), 7);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 1
        })
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=7).map(token).collect::<Vec<_>>()
    );
    let label = token_view(&mut app, token(3))
        .expect("token 3 has an entity")
        .label;
    assert_eq!(label, parcel(3));
    let detail = read(&mut app, |view| view.transition(SORT).expect("Sort").detail);
    assert!(detail.contains(&("function_name".into(), "sort".into())));
    let summary = read(&mut app, |view| {
        view.transition(DISPATCH).expect("Dispatch")
    });
    assert_eq!(summary.outputs, [PlaceId::new(3), STAGING]);
    assert_eq!(summary.params, None);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Enabled);
    assert_eq!(transition_state(&mut app, STAGE), TransitionState::Idle);
}

#[test]
fn a_remote_net_with_no_name_loads_the_first_net_described() {
    let (mut app, handle) = scripted(None);
    let mut describe = python_describe();
    describe["nets"] = json!([
        {"name": "shop"},
        {"name": "parcel-distribution"},
    ]);
    let load = connect(&mut app, &handle, describe, python_load(1), python_state(1));
    assert_eq!(load["net"], json!("shop"));
}

#[test]
fn a_wrong_protocol_version_or_a_failed_load_closes_the_connection() {
    // A runtime of version 2, or of none it says, is refused at `describe`,
    // and the status line says which it speaks and which the viewer needs.
    for (version, says) in [
        (json!(3), "speaks protocol version 3"),
        (json!(5), "speaks protocol version 5"),
        (Value::Null, "does not say which protocol version it speaks"),
    ] {
        let (mut app, handle) = scripted(None);
        update(&mut app);
        let (id, _) = one_request(&handle, "describe");
        let mut describe = python_describe();
        describe["protocol_version"] = version;
        respond(&handle, &id, describe);
        update(&mut app);
        let Phase::Closed(reason) = phase(&app) else {
            panic!("not closed: {:?}", phase(&app));
        };
        assert!(reason.contains(says), "{reason}");
        assert!(reason.contains("this viewer needs version 4"), "{reason}");
        assert!(take_requests(&handle).is_empty(), "nothing is loaded");
    }

    // A state of another version is refused as well, whoever described it.
    let (mut app, handle) = scripted(None);
    update(&mut app);
    let (id, _) = one_request(&handle, "describe");
    respond(&handle, &id, python_describe());
    update(&mut app);
    let (id, _) = one_request(&handle, "load");
    respond(&handle, &id, python_load(1));
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    let mut state = python_state(1);
    state["protocol_version"] = json!(2);
    respond(&handle, &id, state);
    update(&mut app);
    let Phase::Closed(reason) = phase(&app) else {
        panic!("not closed: {:?}", phase(&app));
    };
    assert_eq!(
        reason,
        "the runtime speaks protocol version 2, and this viewer needs version 4"
    );
    assert!(
        app.world().resource::<ViewIndex>().places.is_empty(),
        "nothing is drawn"
    );

    let (mut app, handle) = scripted(None);
    update(&mut app);
    let (id, _) = one_request(&handle, "describe");
    respond(&handle, &id, python_describe());
    update(&mut app);
    let (id, _) = one_request(&handle, "load");
    respond_error(&handle, &id, "load_failed", "the factory raised");
    update(&mut app);
    let Phase::Closed(reason) = phase(&app) else {
        panic!("not closed: {:?}", phase(&app));
    };
    assert!(reason.contains("load_failed"), "{reason}");
    assert!(reason.contains("the factory raised"), "{reason}");
    assert!(!remote(&app).is_live());
}

// ----- notifications ---------------------------------------------------------------

/// A firing whose launch and landing come in one frame, as a quick
/// transition function's do, moves its token through its transition.
#[test]
fn a_firing_launched_and_landed_in_one_frame_moves_a_token() {
    let (mut app, handle) = live_python();
    let departing = app.world().resource::<ViewIndex>().tokens[&token(1)];
    sort_fires(&handle, 1, 1, 1, 8);
    update(&mut app);

    assert!(
        app.world().get_entity(departing).is_err(),
        "the taken token travelled to Sort and was absorbed"
    );
    let mut departing = app.world_mut().query::<&Departing>();
    assert_eq!(departing.iter(app.world()).count(), 0);
    let made = token_view(&mut app, token(8)).expect("the produced token has an entity");
    assert_eq!(made.place, SORTING);
    assert_eq!(made.label, parcel(1));
    let seen = &app.world().resource::<Seen>().0;
    assert_eq!(
        seen.as_slice(),
        [
            Event::Launched {
                firing: FiringId::new(1),
                transition: SORT,
                launched_at: std::time::UNIX_EPOCH
                    + std::time::Duration::from_millis(1_796_724_000_000),
                due_at: None,
                deadline_at: None,
                tokens: Some(vec![InputToken {
                    arc: 0,
                    place: RECEIVING,
                    id: token(1),
                    does: Does::Take,
                }]),
                launch_value: petritype::control::Value::None,
                room_reserved: Vec::new(),
                left_behind: Vec::new(),
                times: None,
            },
            Event::Landed {
                firing: FiringId::new(1),
                transition: SORT,
                produced: vec![PlacedToken {
                    arc: 0,
                    place: SORTING,
                    id: token(8),
                }],
                note: None,
            },
        ]
    );
    assert_eq!(read(&mut app, |view| view.version()), 2);
    assert_eq!(read(&mut app, |view| view.counts().landed), 1);
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 6);
    assert_eq!(read(&mut app, |view| view.count(SORTING)), 1);
    assert_eq!(app.world().resource::<FiringStats>().fired(SORT), 1);
    assert!(take_requests(&handle).is_empty(), "no gap, no request");
}

#[test]
fn a_firing_runs_between_launched_and_landed() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Sort",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Receiving", "id": "1", "does": "take"}],
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Running);
    assert_eq!(read(&mut app, |view| view.in_flight_count()), 1);
    assert!(token_view(&mut app, token(1)).is_none());

    notify(
        &handle,
        "landed",
        json!({"firing": 1, "transition": "Sort",
               "produced": [{"arc": "parcel", "place": "Sorting", "id": "8",
                             "label": "Parcel { id: 1 }"}],
               "duration_ms": 0.5, "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_ne!(transition_state(&mut app, SORT), TransitionState::Running);
    assert_eq!(read(&mut app, |view| view.in_flight_count()), 0);
    let made = token_view(&mut app, token(8)).expect("the produced token has an entity");
    assert_eq!(
        (made.place, made.label.as_str()),
        (SORTING, "Parcel { id: 1 }")
    );
    assert_eq!(read(&mut app, |view| view.counts().landed), 1);
    assert!(take_requests(&handle).is_empty());
}

/// A token taken through an arc whose `does` this viewer does not know
/// travels nothing: it leaves its place where it is, with no journey along
/// that arc, while one taken through a take arc travels its arrow. The arc
/// is drawn as unknown, never as a take.
#[test]
fn a_token_taken_by_an_arc_this_viewer_does_not_know_travels_nothing() {
    use petritype::Count;
    use petritype_bevy::{ArcView, ArcViewKind, InputArc, InputDoes, Pace};

    let mut state = python_state(1);
    state["topology"]["transitions"]
        .as_array_mut()
        .expect("transitions")
        .push(wire_transition("Mystery"));
    state["topology"]["arcs"]
        .as_array_mut()
        .expect("arcs")
        .extend([
            json!({"name": "parcel", "place": "Receiving", "transition": "Mystery",
                   "direction": "in", "does": "consume", "count": 1}),
            json!({"name": "done", "place": "Dispatched", "transition": "Mystery",
                   "direction": "out", "count": 1}),
        ]);
    state["transitions"]["Mystery"] = wire_transition_state(true);
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    connect(&mut app, &handle, python_describe(), python_load(1), state);
    // Moves long enough that a token on its way is seen there.
    app.insert_resource(Pace {
        step_tween: Duration::from_secs(1),
        activate_tween: Duration::from_secs(1),
    });
    let unknown = ArcViewKind::Input(InputArc::new(InputDoes::Unknown, Count::Number(1)));
    let mut arcs = app.world_mut().query::<&ArcView>();
    let kinds: Vec<ArcViewKind> = arcs.iter(app.world()).map(|arc| arc.kind).collect();
    assert!(kinds.contains(&unknown), "{kinds:?}");

    let departing = |app: &mut App| {
        let mut query = app.world_mut().query::<&Departing>();
        query.iter(app.world()).count()
    };
    notify(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Mystery",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Receiving", "id": "1", "does": "take"}],
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert!(
        token_view(&mut app, token(1)).is_none(),
        "gone from Receiving"
    );
    assert_eq!(departing(&mut app), 0, "and on no journey");

    notify(
        &handle,
        "launched",
        json!({"firing": 2, "transition": "Sort",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Receiving", "id": "2", "does": "take"}],
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert!(token_view(&mut app, token(2)).is_none());
    assert_eq!(
        departing(&mut app),
        1,
        "the take's token on its way to Sort"
    );
}

/// A failed firing's token, taken from the middle of its place, is back
/// where it stood, with its id and label.
#[test]
fn a_failure_puts_the_tokens_back_where_they_stood() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Sort",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Receiving", "id": "4", "does": "take"}],
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        [1, 2, 3, 5, 6, 7].map(token).to_vec()
    );

    notify(
        &handle,
        "failed",
        json!({"firing": 1, "transition": "Sort", "kind": "transition_function", "error": "boom",
               "put_back": [{"arc": "parcel", "place": "Receiving", "id": "4"}],
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=7).map(token).collect::<Vec<_>>(),
        "back in the middle"
    );
    assert_eq!(
        token_view(&mut app, token(4))
            .expect("token 4 is back")
            .label,
        parcel(4),
        "with its label"
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 7);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Failed);
    assert_eq!(
        app.world().resource::<FiringStats>().last_failure(SORT),
        Some("boom")
    );

    // A launch and its failure in one frame: the token goes and comes
    // back to where it stood. A `restored` member, which protocol 3 no
    // longer has, is read as any member the viewer does not know: ignored.
    notify(
        &handle,
        "launched",
        json!({"firing": 2, "transition": "Sort",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Receiving", "id": "4", "does": "take"}],
               "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    notify(
        &handle,
        "failed",
        json!({"firing": 2, "transition": "Sort", "kind": "transition_function", "error": "boom again",
               "restored": false,
               "put_back": [{"arc": "parcel", "place": "Receiving", "id": "4"}],
               "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=7).map(token).collect::<Vec<_>>()
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 7);
    assert_eq!(read(&mut app, |view| view.version()), 4);
    assert_eq!(
        app.world().resource::<FiringStats>().last_failure(SORT),
        Some("boom again")
    );
    assert!(take_requests(&handle).is_empty());
}

/// The count the status line and the inspector show is the net's landed
/// firings. A firing that fails, of any kind, a cancellation included,
/// counts as launched and failed, on the net and on its transition, and
/// leaves the landed count alone; it reaches the view as of its kind, its
/// token back. A firing that lands raises the landed count by one.
#[test]
fn a_failed_or_cancelled_firing_counts_as_failed_and_not_as_landed() {
    let (mut app, handle) = live_python();
    let counts = |launched, landed, failed| Counts {
        reserved: launched,
        launched,
        landed,
        failed,
    };
    let failed = |version: u64, firing: u64, kind: &str| {
        json!({"firing": firing, "transition": "Sort", "kind": kind, "error": "stopped",
               "put_back": [{"arc": "parcel", "place": "Receiving", "id": "4"}],
               "marking_stamp": version, "running": false, "running_stamp": 0})
    };
    notify(&handle, "launched", sort_launched(1, 1, 4));
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.counts()), counts(1, 0, 0));
    notify(&handle, "failed", failed(2, 1, "transition_function"));
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.counts()), counts(1, 0, 1));
    notify(&handle, "launched", sort_launched(3, 2, 4));
    notify(&handle, "failed", failed(4, 2, "cancelled"));
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.counts()), counts(2, 0, 2));
    notify(&handle, "launched", sort_launched(5, 3, 4));
    notify(&handle, "failed", failed(6, 3, "placement_function"));
    notify(&handle, "launched", sort_launched(7, 4, 4));
    notify(&handle, "failed", failed(8, 4, "net_function"));
    // A copy that failed as a later try launched: of a net parameter, a
    // Rust net's, and of a token, a Python net's.
    notify(&handle, "launched", sort_launched(9, 5, 4));
    notify(&handle, "failed", failed(10, 5, "parameter_copy"));
    notify(&handle, "launched", sort_launched(11, 6, 4));
    notify(&handle, "failed", failed(12, 6, "token_copy"));
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.counts()), counts(6, 0, 6));
    assert_eq!(
        read(&mut app, |view| view.transition_counts(SORT)),
        counts(6, 0, 6)
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 7, "back");
    let kinds: Vec<FailureKind> = app
        .world()
        .resource::<Seen>()
        .0
        .iter()
        .filter_map(|event| match event {
            Event::Failed { kind, .. } => Some(*kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            FailureKind::TransitionFunction,
            FailureKind::Cancelled,
            FailureKind::PlacementFunction,
            FailureKind::NetFunction,
            FailureKind::ParameterCopy,
            FailureKind::TokenCopy,
        ]
    );

    sort_fires(&handle, 13, 7, 4, 8);
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.counts()), counts(7, 1, 6));
    assert_eq!(
        read(&mut app, |view| view.transition_counts(SORT)),
        counts(7, 1, 6)
    );
    assert_eq!(
        read(&mut app, |view| view.transition_counts(STAGE)),
        counts(0, 0, 0),
        "a transition counts its own firings"
    );
}

/// A token passed on over the wire keeps its id: a firing's launch names
/// it among the tokens taken and its landing among those produced, under
/// one id, and the view draws it
/// as one disc, the one that stood in Receiving, in along Sort's input arc
/// and on out into Sorting.
#[test]
fn a_token_passed_on_over_the_wire_keeps_its_id_and_its_disc() {
    let (mut app, handle) = live_python();
    app.insert_resource(Pace {
        step_tween: Duration::from_secs(1),
        activate_tween: Duration::from_secs(1),
    });
    let disc = app.world().resource::<ViewIndex>().tokens[&token(1)];
    app.world_mut().resource_mut::<Seen>().0.clear();
    notify(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Sort",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Receiving", "id": "1", "does": "take"}],
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(discs_of(&mut app, token(1)), [disc], "on its way in");
    notify(
        &handle,
        "landed",
        json!({"firing": 1, "transition": "Sort",
               "produced": [{"arc": "parcel", "place": "Sorting", "id": "1", "label": parcel(1)}],
               "duration_ms": 0.5, "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(tokens_of(&mut app, SORTING), [token(1)]);
    assert_eq!(discs_of(&mut app, token(1)), [disc], "on its way out");
    assert_eq!(
        token_view(&mut app, token(1)).map(|view| (view.place, view.label)),
        Some((SORTING, parcel(1)))
    );
    let seen = &app.world().resource::<Seen>().0;
    assert!(
        matches!(
            seen.as_slice(),
            [Event::Launched { tokens: Some(tokens), .. }, Event::Landed { produced, .. }]
                if tokens == &[InputToken {
                    arc: 0,
                    place: RECEIVING,
                    id: token(1),
                    does: Does::Take,
                }] && produced == &[PlacedToken {
                    arc: 0,
                    place: SORTING,
                    id: token(1),
                }]
        ),
        "{seen:?}"
    );
    for _ in 0..100 {
        update(&mut app);
        assert_eq!(discs_of(&mut app, token(1)), [disc]);
    }
}

/// A place lists its tokens in the order the wire gives them, which their
/// ids no longer follow: a state, then a token passed on into the place
/// behind one with a larger id, then a page.
#[test]
fn a_places_tokens_are_listed_in_the_wires_order_not_by_id() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    // Sorting holds three, one of them past what the state lists.
    let mut state = python_state(1);
    state["marking"]["places"]["Sorting"] =
        json!({"count": 3, "tokens": [wire_token(9), wire_token(4)]});
    state["marking"]["places"]["Receiving"] =
        json!({"count": 3, "tokens": [wire_token(1), wire_token(2), wire_token(3)]});
    connect(&mut app, &handle, python_describe(), python_load(1), state);
    assert_eq!(tokens_of(&mut app, SORTING), [token(9), token(4)]);

    notify(
        &handle,
        "launched",
        json!({"firing": 1, "transition": "Sort",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Receiving", "id": "2", "does": "take"}],
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    notify(
        &handle,
        "landed",
        json!({"firing": 1, "transition": "Sort",
               "produced": [{"arc": "parcel", "place": "Sorting", "id": "2", "label": parcel(2)}],
               "duration_ms": 0.5, "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, SORTING),
        [token(9), token(4), token(2)],
        "passed on, the newest"
    );

    // The one past the list leaves: the mirror does not know it, and asks
    // for a page, which lists the place in its own order.
    notify(
        &handle,
        "removed",
        json!({"place": "Sorting", "id": "30", "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    let (id, _) = one_request(&handle, "get_place_tokens");
    respond(
        &handle,
        &id,
        json!({"place": "Sorting", "marking_stamp": 3, "count": 3, "offset": 0,
               "limit": 200, "tokens": [wire_token(9), wire_token(4), wire_token(2)],
               "running": false, "running_stamp": 0, "has_more": false}),
    );
    update(&mut app);
    assert_eq!(tokens_of(&mut app, SORTING), [token(9), token(4), token(2)]);
    assert_eq!(read(&mut app, |view| view.count(SORTING)), 3);
}

/// With Sorting's ids out of its order of arrival (4 passed on into it
/// behind 9, then 10 added), a firing that takes 4 and fails puts it back
/// where it stood, between 9 and 10, where its id would not put it, whatever
/// came in the meantime; and when the token before it left in the
/// meantime, at the front.
#[test]
fn a_failed_firing_puts_a_token_back_in_its_slot_whatever_its_id() {
    let (mut app, handle) = live_python();
    let steps = [
        (
            "added",
            json!({"place": "Sorting", "id": "9", "label": parcel(9)}),
        ),
        (
            "launched",
            json!({"firing": 1, "transition": "Sort",
                   "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Receiving", "id": "4",
                               "does": "take"}]}),
        ),
        (
            "landed",
            json!({"firing": 1, "transition": "Sort",
                   "produced": [{"arc": "parcel", "place": "Sorting", "id": "4",
                                 "label": parcel(4)}],
                   "duration_ms": 0.5}),
        ),
        (
            "added",
            json!({"place": "Sorting", "id": "10", "label": parcel(10)}),
        ),
        (
            "launched",
            json!({"firing": 2, "transition": "Stage",
                   "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Sorting", "id": "4",
                               "does": "take"}]}),
        ),
    ];
    let mut version = 0;
    let mut say = |handle: &ScriptedHandle, method: &str, mut params: Value| {
        version += 1;
        params["marking_stamp"] = json!(version);
        params["running"] = json!(false);
        params["running_stamp"] = json!(0);
        notify(handle, method, params);
    };
    for (method, params) in steps {
        say(&handle, method, params);
    }
    update(&mut app);
    assert_eq!(tokens_of(&mut app, SORTING), [token(9), token(10)]);

    // While it is out, another comes, and the firing fails.
    say(
        &handle,
        "added",
        json!({"place": "Sorting", "id": "11", "label": parcel(11)}),
    );
    let failed = |firing: u64| {
        json!({"firing": firing, "transition": "Stage", "kind": "transition_function", "error": "boom",
               "put_back": [{"arc": "parcel", "place": "Sorting", "id": "4"}]})
    };
    say(&handle, "failed", failed(2));
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, SORTING),
        [token(9), token(4), token(10), token(11)],
        "back between 9 and 10, where it stood"
    );
    assert_eq!(read(&mut app, |view| view.count(SORTING)), 4);
    assert_eq!(
        token_view(&mut app, token(4)).map(|view| view.label),
        Some(parcel(4)),
        "with its label"
    );

    // Out again, while the token before it leaves: back at the front.
    say(
        &handle,
        "launched",
        json!({"firing": 3, "transition": "Stage",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Sorting", "id": "4", "does": "take"}]}),
    );
    say(&handle, "removed", json!({"place": "Sorting", "id": "9"}));
    say(&handle, "failed", failed(3));
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, SORTING),
        [token(4), token(10), token(11)]
    );
    assert!(take_requests(&handle).is_empty(), "nothing read again");
}

#[test]
fn added_removed_mutated_switched_and_enabled_reach_the_view() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "added",
        json!({"place": "Sorting", "id": "8", "label": "Parcel(id=8, deferrals=0)",
               "fill": "#00ff00", "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        token_view(&mut app, token(8)).expect("added").place,
        SORTING
    );

    notify(
        &handle,
        "removed",
        json!({"place": "Receiving", "id": "7", "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert!(token_view(&mut app, token(7)).is_none());
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 6);

    notify(
        &handle,
        "mutated",
        json!({"place": "Receiving", "id": "1", "label": "Parcel(id=1, deferrals=1)",
               "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        token_view(&mut app, token(1)).expect("mutated").label,
        "Parcel(id=1, deferrals=1)"
    );

    notify(
        &handle,
        "switched",
        json!({"transition": "Stage", "switched_on": false, "marking_stamp": 4,
               "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        transition_state(&mut app, STAGE),
        TransitionState::SwitchedOff
    );

    notify(
        &handle,
        "enabled",
        json!({"transitions": {
                   "Sort": {"enabling_degree": 0, "waiting_for_free_token": false,
                            "firable": false, "waiting_for_thread": false},
                   "Dispatch Truck": {"enabling_degree": 1, "waiting_for_free_token": false,
                                      "firable": true, "waiting_for_thread": false}},
               "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        transition_state(&mut app, DISPATCH),
        TransitionState::Enabled
    );
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Idle);
    assert_eq!(
        transition_state(&mut app, STAGE),
        TransitionState::SwitchedOff
    );
    assert_eq!(read(&mut app, |view| view.enabled()), [DISPATCH]);
    assert_eq!(read(&mut app, |view| view.firable()), [DISPATCH]);

    // Still enabled, now held back by a transition of higher priority: drawn
    // waiting, enabled and not launching.
    notify(
        &handle,
        "enabled",
        json!({"transitions": {
                   "Dispatch Truck": {"enabling_degree": 1, "waiting_for_free_token": false,
                                      "firable": false, "waiting_for_thread": false}},
               "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        transition_state(&mut app, DISPATCH),
        TransitionState::Waiting
    );
    assert_eq!(read(&mut app, |view| view.enabled()), [DISPATCH]);
    assert!(read(&mut app, |view| view.firable()).is_empty());

    let seen = &app.world().resource::<Seen>().0;
    assert_eq!(
        seen.as_slice(),
        [
            Event::Added {
                place: SORTING,
                token: token(8),
                firing: None,
            },
            Event::Removed {
                place: RECEIVING,
                token: token(7),
                firing: None,
            },
            Event::Mutated {
                place: RECEIVING,
                token: token(1),
                firing: None,
            },
            Event::Switched {
                transition: STAGE,
                switched_on: false
            },
        ]
    );
    assert!(take_requests(&handle).is_empty());
}

// ----- the real-time limit -------------------------------------------------------------

/// A topology's transition says how its function runs and its real-time
/// limit. A firing out of time is told failed, drawn as any failure, and
/// says whether its function was abandoned: the reader lists it at once,
/// with why and its launch, and nothing is read again. A `fire` refused
/// while the function runs ends the Fire, and Repeat Fire, as any refused
/// one does; `function_returned` moves the version and drops it.
#[test]
fn a_firing_out_of_time_is_read_with_its_abandoned_function_until_it_returns() {
    use petritype::FailureKind;
    use petritype_bevy::{RunMode, Stepper};
    let (mut app, handle) = live_python();
    assert_eq!(
        read(&mut app, |view| view
            .transition(SORT)
            .map(|t| (t.runs, t.real_time_limit))),
        Some((Some(Runs::Thread), Some(Duration::from_secs(300))))
    );
    assert!(read(&mut app, |view| view.abandoned()).is_empty());

    notify(&handle, "launched", sort_launched(1, 1, 1));
    notify(
        &handle,
        "failed",
        json!({"firing": 1, "transition": "Sort", "kind": "timed_out",
               "error": "firing 1 of transition 'Sort' ran out of its real_time_limit of 300 s: its function, abandoned, has not returned, and no net launches beside it until it returns",
               "put_back": [{"arc": "parcel", "place": "Receiving", "id": "1"}],
               "abandoned": true, "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Failed);
    assert!(take_requests(&handle).is_empty(), "nothing read again");
    let abandoned: Vec<_> = read(&mut app, |view| view.abandoned())
        .into_iter()
        .map(|each| (each.firing, each.transition, each.kind, each.launched_at))
        .collect();
    assert_eq!(
        abandoned,
        [(
            FiringId::new(1),
            SORT,
            Some(FailureKind::TimedOut),
            Some(std::time::UNIX_EPOCH + Duration::from_millis(1_796_724_000_000))
        )],
        "listed at once, with why and its launch"
    );

    *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    respond_error(
        &handle,
        &id,
        "function_still_running",
        "the function of firing 1 of transition \"Sort\" has not returned, and neither its net, \
         the nets around it nor the nets inside them launch anything until it returns: it was \
         abandoned when its firing ran out of time",
    );
    update(&mut app);
    assert_eq!(
        FirePhase::of(app.world().resource::<Stepper>()),
        FirePhase::Ready
    );
    assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);

    notify(
        &handle,
        "function_returned",
        json!({"firing": 1, "transition": "Sort", "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert!(read(&mut app, |view| view.abandoned()).is_empty());
    assert_eq!(read(&mut app, |view| view.version()), 3);
    assert!(
        take_requests(&handle).is_empty(),
        "no gap, nothing read again"
    );
}

// ----- gaps --------------------------------------------------------------------------

#[test]
fn a_version_gap_fetches_the_state_and_rebuilds_the_view() {
    let (mut app, handle) = live_python();
    sort_fires(&handle, 2, 1, 1, 8);
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    assert_eq!(read(&mut app, |view| view.version()), 0, "nothing applied");
    assert!(token_view(&mut app, token(8)).is_none());

    // Already reflected in the answer on its way.
    sort_fires(&handle, 4, 2, 2, 9);
    update(&mut app);
    assert_eq!(
        read(&mut app, |view| view.version()),
        0,
        "ignored while syncing"
    );
    assert!(take_requests(&handle).is_empty());

    let mut state = python_state_with(1, 5, 3..=7, 5);
    state["marking"]["places"]["Sorting"] = json!({"count": 2, "tokens": [
        {"id": "8", "label": parcel(1)}, {"id": "9", "label": parcel(2)}]});
    let two = json!({"reserved": 2, "launched": 2, "landed": 2, "failed": 0});
    state["progress"]["counts"] = two.clone();
    state["transitions"]["Sort"]["counts"] = two;
    respond(&handle, &id, state);
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 2
        })
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (3..=7).map(token).collect::<Vec<_>>()
    );
    assert_eq!(tokens_of(&mut app, SORTING), [token(8), token(9)]);
    assert_eq!(
        token_entities(&mut app),
        [3, 4, 5, 6, 7, 8, 9].into_iter().map(token).collect()
    );
    assert_eq!(read(&mut app, |view| view.version()), 5);
    assert_eq!(read(&mut app, |view| view.counts().landed), 2);
    assert_eq!(
        read(&mut app, |view| view.transition_counts(SORT).landed),
        2
    );

    // And it follows on from there.
    sort_fires(&handle, 6, 3, 3, 10);
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.version()), 7);
    assert!(token_view(&mut app, token(10)).is_some());
    let three = Counts {
        reserved: 3,
        launched: 3,
        landed: 3,
        failed: 0,
    };
    assert_eq!(read(&mut app, |view| view.counts()), three);
    assert_eq!(read(&mut app, |view| view.transition_counts(SORT)), three);
}

#[test]
fn a_reload_rebuilds_the_view_and_forgets_the_old_net() {
    let (mut app, handle) = live_python();
    sort_fires(&handle, 1, 1, 1, 8);
    update(&mut app);
    assert_eq!(app.world().resource::<FiringStats>().fired(SORT), 1);
    *app.world_mut().resource_mut::<Selection>() = Selection::Place(SORTING);
    update(&mut app);

    notify(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset", "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    assert_eq!(phase(&app), Phase::Syncing);
    respond(&handle, &id, python_state_with(2, 1, 1..=7, 7));
    update(&mut app);

    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 2,
            sync: 1
        })
    );
    assert_eq!(remote(&app).generation(), 2);
    assert_eq!(*app.world().resource::<Selection>(), Selection::None);
    let stats = app.world().resource::<FiringStats>();
    assert_eq!(stats.fired(SORT), 0);
    assert_eq!(stats.epoch(), epoch(&app));
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=7).map(token).collect::<Vec<_>>()
    );
    assert!(tokens_of(&mut app, SORTING).is_empty());
}

#[test]
fn a_capped_place_is_paged_when_an_unknown_token_is_named() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    // Not the seed: Receiving holds 300 parcels, more than a state lists, so
    // that the place is capped at its first 200.
    connect(
        &mut app,
        &handle,
        python_describe(),
        python_load(1),
        python_state_with(1, 0, 1..=200, 300),
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 300);
    assert_eq!(tokens_of(&mut app, RECEIVING).len(), 200);
    let before = epoch(&app);

    sort_fires(&handle, 1, 1, 250, 301);
    update(&mut app);
    let (id, params) = one_request(&handle, "get_place_tokens");
    assert_eq!(
        params,
        json!({"place": "Receiving", "offset": 0, "limit": 200})
    );
    assert_eq!(
        read(&mut app, |view| view.version()),
        2,
        "the version moved"
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 299);
    assert!(token_view(&mut app, token(301)).is_some());

    // Another unknown in the same place asks nothing more.
    sort_fires(&handle, 3, 2, 260, 302);
    update(&mut app);
    assert!(take_requests(&handle).is_empty());

    let page: Vec<Value> = (3..=202).map(wire_token).collect();
    respond(
        &handle,
        &id,
        json!({"place": "Receiving", "marking_stamp": 4, "count": 298, "offset": 0,
               "limit": 200, "tokens": page, "running": false, "running_stamp": 0, "has_more": true}),
    );
    app.world_mut().resource_mut::<Seen>().0.clear();
    update(&mut app);
    assert_eq!(epoch(&app), before, "no rebuild");
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (3..=202).map(token).collect::<Vec<_>>()
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 298);
    let receiving: HashSet<TokenId> = {
        let mut query = app.world_mut().query::<&TokenView>();
        query
            .iter(app.world())
            .filter(|view| view.place == RECEIVING)
            .map(|view| view.id)
            .collect()
    };
    assert_eq!(receiving, (3..=202).map(token).collect());
    let seen = &app.world().resource::<Seen>().0;
    let removed: HashSet<TokenId> = seen
        .iter()
        .filter_map(|event| match event {
            Event::Removed { token, .. } => Some(*token),
            _ => None,
        })
        .collect();
    let added: HashSet<TokenId> = seen
        .iter()
        .filter_map(|event| match event {
            Event::Added { token, .. } => Some(*token),
            _ => None,
        })
        .collect();
    assert_eq!(removed, [1, 2].into_iter().map(token).collect());
    assert_eq!(added, [201, 202].into_iter().map(token).collect());
}

#[test]
fn lines_the_viewer_cannot_read_are_skipped_until_the_process_goes() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "teleported",
        json!({"marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    handle.push("this is not JSON");
    handle.push("[1, 2, 3]");
    let mut launched = sort_launched(1, 1, 1);
    launched["something_new"] = json!({"from": "version 1.1"});
    notify(&handle, "launched", launched);
    notify(&handle, "landed", sort_landed(2, 1, 8, 1));
    handle.push_stderr("sorting parcel 1");
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(read(&mut app, |view| view.version()), 2);
    assert!(token_view(&mut app, token(8)).is_some());
    assert_eq!(remote(&app).log().collect::<Vec<_>>(), ["sorting parcel 1"]);

    handle.close();
    update(&mut app);
    assert!(matches!(phase(&app), Phase::Closed(_)), "{:?}", phase(&app));
    // The view stays as it was last seen.
    assert!(token_view(&mut app, token(8)).is_some());
}

// ----- the source check ------------------------------------------------------------

fn tiny_net() -> Net {
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let out = b.place::<u32>("Out");
    b.transition(
        "Move",
        (TakeArc::new(a).named("n"),),
        (out.named("out").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    b.build().expect("the net builds")
}

#[test]
#[should_panic(expected = "has two nets to show")]
fn both_sources_at_once_is_refused_at_startup() {
    let (transport, _handle) = ScriptedTransport::new();
    let mut app = headless(RemoteNet::connect(transport, None, json!({})));
    app.insert_resource(NetRes(tiny_net()));
    app.update();
}

#[test]
#[should_panic(expected = "has no net to show")]
fn no_source_is_refused_at_startup() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins).add_plugins(MirrorPlugin);
    app.update();
}

#[test]
fn the_rust_runner_in_process_connects_and_builds_the_view() {
    let mut app = live_rust();
    assert_eq!(remote(&app).runtime(), Some("rust"));
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 1
        })
    );
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(
        (
            index.places.len(),
            index.transitions.len(),
            index.arcs.len()
        ),
        (4, 4, 12)
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (0..7).map(token).collect::<Vec<_>>()
    );
    let detail = read(&mut app, |view| view.transition(SORT).expect("Sort").detail);
    assert_eq!(detail, [("params".to_string(), "[]".to_string())]);
}

#[test]
fn the_rust_runner_in_process_steps_resets_and_takes_an_injection() {
    let mut app = live_rust();

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("step", json!({}))
        .expect("sent");
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.counts().landed), 1);
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 6);
    assert_eq!(read(&mut app, |view| view.count(SORTING)), 1);
    // Sort passed the parcel on: it is in Sorting under the id it had.
    assert_eq!(tokens_of(&mut app, SORTING), [token(0)]);
    assert_eq!(
        token_view(&mut app, token(0)).map(|view| view.place),
        Some(SORTING)
    );
    let seen = &app.world().resource::<Seen>().0;
    assert!(matches!(
        seen.as_slice(),
        [Event::Launched { .. }, Event::Landed { .. }]
    ));
    assert_eq!(read(&mut app, |view| view.version()), 2);

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("reset", json!({}))
        .expect("sent");
    update(&mut app);
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 2,
            sync: 1
        })
    );
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 7);
    assert_eq!(read(&mut app, |view| view.counts().landed), 0);

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("inject", json!({"place": "Receiving", "token": {"id": 8}}))
        .expect("sent");
    update(&mut app);
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 8);
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 8);
    let newest = *tokens_of(&mut app, RECEIVING).last().expect("a token");
    let label = token_view(&mut app, newest)
        .expect("the injected token")
        .label;
    assert!(label.contains("id: 8"), "{label}");
}

/// The error of a transition function that always fails.
#[derive(Debug)]
struct Boom;

impl std::fmt::Display for Boom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("boom")
    }
}

impl std::error::Error for Boom {}

/// `Yard -Move-> Bay` passes its token on, and `Bay -Boom-> Out` takes the
/// token worth 1 and always fails. The yard is seeded first, so the token
/// worth 1 has a smaller id than the one worth 5 already in the bay: once
/// moved, the bay's ids are out of its order of arrival. The bay is a port
/// whose tokens have a JSON form, where one is injected.
fn bay(_: &Params) -> Result<Net, LoadError> {
    let mut b = NetBuilder::new();
    let yard = b.place::<u32>("Yard");
    let bay = b.place::<u32>("Bay");
    let out = b.place::<u32>("Out");
    b.serializable(bay);
    b.port(bay);
    b.seed(yard, [1]);
    b.seed(bay, [5]);
    b.transition(
        "Move",
        (TakeArc::new(yard).named("n"),),
        (bay.named("bay").passing_on("n"),),
        |n: Lent<u32>| (n.pass_on(),),
    );
    b.transition(
        "Boom",
        (TakeArc::new(bay)
            .filter(petritype::Filter::function("one", |n: &u32| *n == 1))
            .named("n"),),
        (out.named("out"),),
        |_n: Lent<u32>| Err::<(u32,), Boom>(Boom),
    );
    Ok(b.build()?)
}

/// Through the Rust runner in process: `Move` passes its token on into the
/// bay under the id it had, drawn as the disc it had; then, with the bay's
/// ids out of its order of arrival and another token injected behind it,
/// `Boom` takes it and fails, and it is back where it stood, in the middle
/// of the bay. `Boom` is drawn failed once the token is in, not before.
#[test]
fn the_rust_runner_in_process_passes_a_token_on_and_puts_a_failed_firings_token_back() {
    let mut app = headless(RemoteNet::connect(
        OwnerTransport::carrying(vec![NetEntry::new("bay", bay)]),
        Some("bay"),
        json!({}),
    ));
    app.insert_resource(Pace {
        step_tween: Duration::from_secs(1),
        activate_tween: Duration::from_secs(1),
    });
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    let (yard, bay, boom) = (PlaceId::new(0), PlaceId::new(1), TransitionId::new(1));
    let [one] = <[TokenId; 1]>::try_from(tokens_in(&mut app, yard)).expect("one");
    let [five] = <[TokenId; 1]>::try_from(tokens_in(&mut app, bay)).expect("one");
    assert!(one < five, "the yard's token has the smaller id");
    let disc = app.world().resource::<ViewIndex>().tokens[&one];

    let step = |app: &mut App| {
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .request("step", json!({}))
            .expect("sent");
        update(app);
    };
    step(&mut app);
    assert_eq!(
        tokens_in(&mut app, bay),
        [five, one],
        "passed on, the newest"
    );
    assert_eq!(discs_of(&mut app, one), [disc], "drawn as the disc it had");

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("inject", json!({"place": "Bay", "token": 7}))
        .expect("sent");
    update(&mut app);
    let order = tokens_in(&mut app, bay);
    assert_eq!(order[..2], [five, one]);
    assert_eq!(order.len(), 3);

    step(&mut app);
    assert_eq!(tokens_in(&mut app, bay), order, "back where it stood");
    assert_eq!(read(&mut app, |view| view.count(PlaceId::new(1))), 3);
    let mut frames = 0;
    while app
        .world_mut()
        .query::<&Departing>()
        .iter(app.world())
        .next()
        .is_some()
    {
        assert_ne!(
            transition_state(&mut app, boom),
            TransitionState::Failed,
            "not while the token is on its way in, frame {frames}"
        );
        update(&mut app);
        frames += 1;
        assert!(frames < 200, "the token gets in");
    }
    assert!(frames > 0, "it was on its way in");
    assert_eq!(
        transition_state(&mut app, boom),
        TransitionState::Failed,
        "once it is in"
    );
}

/// The Python-shaped conformance state with `Sorting` and `Stage` in the
/// group `Yard`, and `Dispatched` and `Dispatch Truck` in `Dock`, `Dock`
/// declared first; `Receiving`, `Sort`, `Staging Area` and `Dispatch Last
/// Truck` in no group.
fn python_state_in_groups(generation: u64) -> Value {
    let mut state = python_state(generation);
    let topology = &mut state["topology"];
    topology["groups"] = json!(["Dock", "Yard"]);
    topology["places"][1]["group"] = json!("Yard");
    topology["places"][3]["group"] = json!("Dock");
    topology["transitions"][1]["group"] = json!("Yard");
    topology["transitions"][2]["group"] = json!("Dock");
    state
}

#[test]
fn a_remote_nets_groups_are_read_from_its_topology_and_framed() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    // The open drawing: each group in its frame.
    app.insert_resource(GroupsAtStart::Open);
    // The first frames build a view from the empty state: no groups yet.
    update(&mut app);
    assert!(app.world().resource::<ViewIndex>().groups.is_empty());
    connect(
        &mut app,
        &handle,
        python_describe(),
        python_load(1),
        python_state_in_groups(1),
    );
    assert_eq!(read(&mut app, |view| view.groups()), ["Dock", "Yard"]);
    let groups: Vec<Option<String>> = read(&mut app, |view| {
        view.places().into_iter().map(|place| place.group).collect()
    });
    assert_eq!(
        groups,
        [None, Some("Yard".into()), None, Some("Dock".into())]
    );
    let groups: Vec<Option<String>> = read(&mut app, |view| {
        view.transitions()
            .into_iter()
            .map(|transition| transition.group)
            .collect()
    });
    assert_eq!(
        groups,
        [None, Some("Yard".into()), Some("Dock".into()), None]
    );
    let index = app.world().resource::<ViewIndex>();
    assert_eq!(index.places.len(), 4);
    let names: Vec<String> = index
        .groups
        .iter()
        .map(|&entity| app.world().get::<GroupView>(entity).unwrap().name.clone())
        .collect();
    assert_eq!(names, ["Dock", "Yard"], "a frame each, in declared order");
    let layout = app.world().resource::<LayoutRes>();
    assert_eq!(layout.group_of(LayoutNode::Place(SORTING)), Some("Yard"));
    assert_eq!(layout.group_of(LayoutNode::Transition(STAGE)), Some("Yard"));
    assert_eq!(layout.group_of(LayoutNode::Place(RECEIVING)), None);
    assert_eq!(
        layout.group_of(LayoutNode::Transition(DISPATCH)),
        Some("Dock")
    );
}

#[test]
fn a_remote_net_with_no_groups_is_drawn_with_no_frame() {
    let (mut app, _handle) = live_python();
    assert!(read(&mut app, |view| view.groups()).is_empty());
    assert!(app.world().resource::<ViewIndex>().groups.is_empty());
    assert_eq!(app.world().resource::<LayoutRes>().group_names().count(), 0);
    assert!(app.world().resource::<ClosedGroups>().groups().is_empty());
}

/// The canvas's groups, each by its name and whether it is closed.
fn drawn_groups(app: &App) -> Vec<(String, bool)> {
    app.world()
        .resource::<ViewIndex>()
        .groups
        .iter()
        .map(|&entity| {
            let view = app.world().get::<GroupView>(entity).unwrap();
            (view.name.clone(), view.closed)
        })
        .collect()
}

#[test]
fn a_remote_nets_groups_start_closed_a_refetch_keeps_what_was_opened_and_a_reload_closes_them() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    // The first frames build a view from the empty state, with no groups:
    // the groups the state brings are new, and start closed.
    update(&mut app);
    connect(
        &mut app,
        &handle,
        python_describe(),
        python_load(1),
        python_state_in_groups(1),
    );
    let closed = app.world().resource::<ClosedGroups>();
    assert_eq!(closed.groups(), ["Dock", "Yard"]);
    assert_eq!(closed.closed().len(), 2);
    assert_eq!(
        drawn_groups(&app),
        [("Dock".to_string(), true), ("Yard".to_string(), true)]
    );
    let mut places: Vec<PlaceId> = app
        .world()
        .resource::<ViewIndex>()
        .places
        .keys()
        .copied()
        .collect();
    places.sort();
    assert_eq!(places, [RECEIVING, STAGING], "the places in no group");

    // `Yard` opened, then a gap: the whole state again, of the same net,
    // which keeps it open.
    app.world_mut().resource_mut::<ClosedGroups>().open("Yard");
    update(&mut app);
    notify(&handle, "launched", sort_launched(2, 1, 1));
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    respond(&handle, &id, python_state_in_groups(1));
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 2
        })
    );
    assert_eq!(
        drawn_groups(&app),
        [("Dock".to_string(), true), ("Yard".to_string(), false)]
    );

    // A reload is a new net: every group closed again.
    notify(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset", "marking_stamp": 0, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    respond(&handle, &id, python_state_in_groups(2));
    update(&mut app);
    assert_eq!(remote(&app).generation(), 2);
    assert_eq!(
        drawn_groups(&app),
        [("Dock".to_string(), true), ("Yard".to_string(), true)]
    );
}

// ----- token fills
// -----------------------------------------------------------------

/// The fill on a token's entity, if it has one.
fn fill_of(app: &mut App, token: TokenId) -> Option<Color> {
    let mut query = app
        .world_mut()
        .query_filtered::<(&TokenView, Option<&TokenFill>), Without<InPane>>();
    query
        .iter(app.world())
        .find(|(view, _)| view.id == token)
        .and_then(|(_, colour)| colour.map(|colour| colour.0))
}

#[test]
fn a_token_keeps_the_fill_its_runtime_gave_it() {
    let (mut app, handle) = live_python();
    // The state's: parcel 1 is `#d94f4f`, the rest have none.
    assert_eq!(
        fill_of(&mut app, token(1)),
        Some(Color::srgb_u8(0xd9, 0x4f, 0x4f))
    );
    assert_eq!(fill_of(&mut app, token(2)), None);
    // A produced token's `fill`.
    sort_fires(&handle, 1, 1, 2, 20);
    update(&mut app);
    assert_eq!(
        fill_of(&mut app, token(20)),
        Some(Color::srgb_u8(0x4f, 0x8f, 0xd9))
    );
    // An `added`'s, and one that cannot be read is ignored.
    notify(
        &handle,
        "added",
        json!({"place": "Receiving", "id": "30", "label": parcel(30), "fill": "#00ff00",
               "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    notify(
        &handle,
        "added",
        json!({"place": "Receiving", "id": "31", "label": parcel(31), "fill": "teal",
               "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        fill_of(&mut app, token(30)),
        Some(Color::srgb_u8(0, 0xff, 0))
    );
    assert_eq!(fill_of(&mut app, token(31)), None, "not #rrggbb");
    // A `mutated` that carries one keeps it current; one that carries none
    // leaves it.
    notify(
        &handle,
        "mutated",
        json!({"place": "Receiving", "id": "30", "label": parcel(30), "fill": "#0000ff",
               "marking_stamp": 5, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        fill_of(&mut app, token(30)),
        Some(Color::srgb_u8(0, 0, 0xff))
    );
    notify(
        &handle,
        "mutated",
        json!({"place": "Receiving", "id": "30", "label": parcel(30),
               "marking_stamp": 6, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        fill_of(&mut app, token(30)),
        Some(Color::srgb_u8(0, 0, 0xff))
    );
}

#[test]
fn a_token_in_process_keeps_the_themes_colour() {
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    b.seed(a, [1, 2]);
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins(MirrorPlugin)
        .insert_resource(NetRes(b.build().expect("the net builds")));
    app.update();
    let tokens: Vec<TokenId> = read(&mut app, |view| view.tokens(PlaceId::new(0)));
    assert!(!tokens.is_empty());
    for token in tokens {
        assert_eq!(fill_of(&mut app, token), None);
    }
}
