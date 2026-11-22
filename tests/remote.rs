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
use petritype_bevy::{
    ClosedGroups, FiringStats, GroupView, GroupsAtStart, LayoutNode, LayoutRes, NetRes, TokenColour,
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
    assert_eq!(index.transitions.len(), 3);
    assert_eq!(index.edges.len(), 7);
    assert_eq!(index.tokens.len(), 8);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 1
        })
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=8).map(token).collect::<Vec<_>>()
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
    assert_eq!(summary.detachable, None);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Fireable);
    assert_eq!(transition_state(&mut app, STAGE), TransitionState::Idle);
}

#[test]
fn a_remote_net_with_no_name_loads_the_first_net_described() {
    let (mut app, handle) = scripted(None);
    let mut describe = python_describe();
    describe["nets"] = json!([
        {"name": "parcel-intake"},
        {"name": "parcel-distribution"},
    ]);
    let load = connect(&mut app, &handle, describe, python_load(1), python_state(1));
    assert_eq!(load["net"], json!("parcel-intake"));
}

#[test]
fn a_wrong_protocol_version_or_a_failed_load_closes_the_connection() {
    // A runtime of version 1, or of none it says, is refused at `describe`,
    // and the status line says which it speaks and which the viewer needs.
    for (version, says) in [
        (json!(1), "speaks protocol version 1"),
        (json!(3), "speaks protocol version 3"),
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
        assert!(reason.contains("this viewer needs version 2"), "{reason}");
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
    state["protocol_version"] = json!(1);
    respond(&handle, &id, state);
    update(&mut app);
    let Phase::Closed(reason) = phase(&app) else {
        panic!("not closed: {:?}", phase(&app));
    };
    assert_eq!(
        reason,
        "the runtime speaks protocol version 1, and this viewer needs version 2"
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

#[test]
fn a_python_fired_moves_a_token() {
    let (mut app, handle) = live_python();
    let departing = app.world().resource::<ViewIndex>().tokens[&token(1)];
    notify(&handle, "fired", sort_fired(1, 1, 9));
    update(&mut app);

    assert!(
        app.world().get_entity(departing).is_err(),
        "the consumed token travelled to Sort and was absorbed"
    );
    let mut departing = app.world_mut().query::<&Departing>();
    assert_eq!(departing.iter(app.world()).count(), 0);
    let made = token_view(&mut app, token(9)).expect("the produced token has an entity");
    assert_eq!(made.place, SORTING);
    assert_eq!(made.label, parcel(1));
    let seen = &app.world().resource::<Seen>().0;
    assert_eq!(
        seen.as_slice(),
        [Event::Fired {
            transition: SORT,
            consumed: vec![(RECEIVING, token(1))],
            produced: vec![(SORTING, token(9))],
        }]
    );
    assert_eq!(read(&mut app, |view| view.version()), 1);
    assert_eq!(read(&mut app, |view| view.fired_count()), 1);
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 7);
    assert_eq!(read(&mut app, |view| view.count(SORTING)), 1);
    assert_eq!(app.world().resource::<FiringStats>().fired(SORT), 1);
    assert!(take_requests(&handle).is_empty(), "no gap, no request");
}

#[test]
fn a_rust_shaped_firing_runs_between_launched_and_distributed() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "launched",
        json!({"transition": "Sort", "consumed": [["Receiving", "1"]],
               "marking_version": 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Running);
    assert_eq!(read(&mut app, |view| view.in_flight_count()), 1);
    assert!(token_view(&mut app, token(1)).is_none());

    notify(
        &handle,
        "distributed",
        json!({"transition": "Sort", "produced": [["Sorting", "9", "Parcel { id: 1 }"]],
               "duration_ms": 0.5, "marking_version": 2, "running": false}),
    );
    update(&mut app);
    assert_ne!(transition_state(&mut app, SORT), TransitionState::Running);
    assert_eq!(read(&mut app, |view| view.in_flight_count()), 0);
    let made = token_view(&mut app, token(9)).expect("the produced token has an entity");
    assert_eq!(
        (made.place, made.label.as_str()),
        (SORTING, "Parcel { id: 1 }")
    );
    assert_eq!(read(&mut app, |view| view.fired_count()), 1);
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn a_restored_failure_puts_the_tokens_back_at_the_front() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "launched",
        json!({"transition": "Sort", "consumed": [["Receiving", "1"]],
               "marking_version": 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(tokens_of(&mut app, RECEIVING)[0], token(2));

    notify(
        &handle,
        "failed",
        json!({"transition": "Sort", "error": "boom", "restored": true,
               "consumed": [["Receiving", "1"]], "marking_version": 2, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=8).map(token).collect::<Vec<_>>()
    );
    assert_eq!(
        token_view(&mut app, token(1))
            .expect("token 1 is back")
            .label,
        parcel(1),
        "with its label"
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 8);
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Failed);
    assert_eq!(
        app.world().resource::<FiringStats>().last_failure(SORT),
        Some("boom")
    );

    // A one-piece failure (no `launched` before it): the tokens never left.
    notify(
        &handle,
        "failed",
        json!({"transition": "Sort", "error": "boom again", "restored": true,
               "consumed": [["Receiving", "1"]], "marking_version": 3, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=8).map(token).collect::<Vec<_>>()
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 8);
    assert_eq!(read(&mut app, |view| view.version()), 3);
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn added_removed_mutated_toggled_and_fireable_reach_the_view() {
    let (mut app, handle) = live_python();
    notify(
        &handle,
        "added",
        json!({"place": "Sorting", "id": "9", "label": "Parcel(id=9, deferrals=0)",
               "color": "#00ff00", "marking_version": 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        token_view(&mut app, token(9)).expect("added").place,
        SORTING
    );

    notify(
        &handle,
        "removed",
        json!({"place": "Receiving", "id": "8", "marking_version": 2, "running": false}),
    );
    update(&mut app);
    assert!(token_view(&mut app, token(8)).is_none());
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 7);

    notify(
        &handle,
        "mutated",
        json!({"place": "Receiving", "id": "1", "label": "Parcel(id=1, deferrals=1)",
               "marking_version": 3, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        token_view(&mut app, token(1)).expect("mutated").label,
        "Parcel(id=1, deferrals=1)"
    );

    notify(
        &handle,
        "toggled",
        json!({"transition": "Stage", "enabled": false, "marking_version": 4, "running": false}),
    );
    update(&mut app);
    assert_eq!(transition_state(&mut app, STAGE), TransitionState::Disabled);

    notify(
        &handle,
        "fireable",
        json!({"transitions": ["Dispatch Truck"], "marking_version": 4, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        transition_state(&mut app, DISPATCH),
        TransitionState::Fireable
    );
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Idle);
    assert_eq!(transition_state(&mut app, STAGE), TransitionState::Disabled);
    assert_eq!(read(&mut app, |view| view.fireable()), [DISPATCH]);

    let seen = &app.world().resource::<Seen>().0;
    assert_eq!(
        seen.as_slice(),
        [
            Event::Added {
                place: SORTING,
                token: token(9)
            },
            Event::Removed {
                place: RECEIVING,
                token: token(8)
            },
            Event::Mutated {
                place: RECEIVING,
                token: token(1)
            },
            Event::Toggled {
                transition: STAGE,
                enabled: false
            },
        ]
    );
    assert!(take_requests(&handle).is_empty());
}

// ----- gaps --------------------------------------------------------------------------

#[test]
fn a_version_gap_fetches_the_state_and_rebuilds_the_view() {
    let (mut app, handle) = live_python();
    notify(&handle, "fired", sort_fired(2, 1, 9));
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    assert_eq!(read(&mut app, |view| view.version()), 0, "nothing applied");
    assert!(token_view(&mut app, token(9)).is_none());

    // Already reflected in the answer on its way.
    notify(&handle, "fired", sort_fired(3, 2, 10));
    update(&mut app);
    assert_eq!(
        read(&mut app, |view| view.version()),
        0,
        "ignored while syncing"
    );
    assert!(take_requests(&handle).is_empty());

    let mut state = python_state_with(1, 3, 3..=8, 6);
    state["marking"]["places"]["Sorting"] = json!({"count": 2, "tokens": [
        {"id": "9", "label": parcel(1)}, {"id": "10", "label": parcel(2)}]});
    state["progress"]["step_count"] = json!(2);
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
        (3..=8).map(token).collect::<Vec<_>>()
    );
    assert_eq!(tokens_of(&mut app, SORTING), [token(9), token(10)]);
    assert_eq!(
        token_entities(&mut app),
        [3, 4, 5, 6, 7, 8, 9, 10].into_iter().map(token).collect()
    );
    assert_eq!(read(&mut app, |view| view.version()), 3);
    assert_eq!(read(&mut app, |view| view.fired_count()), 2);

    // And it follows on from there.
    notify(&handle, "fired", sort_fired(4, 3, 11));
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.version()), 4);
    assert!(token_view(&mut app, token(11)).is_some());
}

#[test]
fn a_reload_rebuilds_the_view_and_forgets_the_old_net() {
    let (mut app, handle) = live_python();
    notify(&handle, "fired", sort_fired(1, 1, 9));
    update(&mut app);
    assert_eq!(app.world().resource::<FiringStats>().fired(SORT), 1);
    *app.world_mut().resource_mut::<Selection>() = Selection::Place(SORTING);
    update(&mut app);

    notify(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset", "marking_version": 1, "running": false}),
    );
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    assert_eq!(phase(&app), Phase::Syncing);
    respond(&handle, &id, python_state_with(2, 1, 1..=8, 8));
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
        (1..=8).map(token).collect::<Vec<_>>()
    );
    assert!(tokens_of(&mut app, SORTING).is_empty());
}

#[test]
fn a_capped_place_is_paged_when_an_unknown_token_is_named() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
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

    notify(&handle, "fired", sort_fired(1, 250, 301));
    update(&mut app);
    let (id, params) = one_request(&handle, "get_place_tokens");
    assert_eq!(
        params,
        json!({"place": "Receiving", "offset": 0, "limit": 200})
    );
    assert_eq!(
        read(&mut app, |view| view.version()),
        1,
        "the version moved"
    );
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 299);
    assert!(token_view(&mut app, token(301)).is_some());

    // Another unknown in the same place asks nothing more.
    notify(&handle, "fired", sort_fired(2, 260, 302));
    update(&mut app);
    assert!(take_requests(&handle).is_empty());

    let page: Vec<Value> = (3..=202).map(wire_token).collect();
    respond(
        &handle,
        &id,
        json!({"place": "Receiving", "marking_version": 2, "count": 298, "offset": 0,
               "limit": 200, "tokens": page, "has_more": true}),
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
        json!({"marking_version": 1, "running": false}),
    );
    handle.push("this is not JSON");
    handle.push("[1, 2, 3]");
    let mut fired = sort_fired(1, 1, 9);
    fired["something_new"] = json!({"from": "version 1.1"});
    notify(&handle, "fired", fired);
    handle.push_stderr("sorting parcel 1");
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(read(&mut app, |view| view.version()), 1);
    assert!(token_view(&mut app, token(9)).is_some());
    assert_eq!(remote(&app).log().collect::<Vec<_>>(), ["sorting parcel 1"]);

    handle.close();
    update(&mut app);
    assert!(matches!(phase(&app), Phase::Closed(_)), "{:?}", phase(&app));
    // The view stays as it was last seen.
    assert!(token_view(&mut app, token(9)).is_some());
}

// ----- the source check ------------------------------------------------------------

fn tiny_net() -> Net {
    let mut b = NetBuilder::new();
    let a = b.place::<u32>("A");
    let out = b.place::<u32>("Out");
    b.transition("Move", (TakeEdge(a),), (out,), |n: u32| (n,));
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
            index.edges.len()
        ),
        (4, 3, 7)
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (0..8).map(token).collect::<Vec<_>>()
    );
    let detail = read(&mut app, |view| view.transition(SORT).expect("Sort").detail);
    assert!(detail.contains(&("detachable".into(), "true".into())));
}

#[test]
fn the_rust_runner_in_process_steps_resets_and_takes_an_injection() {
    let mut app = live_rust();

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("step", json!({}))
        .expect("sent");
    update(&mut app);
    assert_eq!(read(&mut app, |view| view.fired_count()), 1);
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 7);
    assert_eq!(read(&mut app, |view| view.count(SORTING)), 1);
    assert!(token_view(&mut app, token(0)).is_none());
    let made = tokens_of(&mut app, SORTING);
    assert_eq!(made.len(), 1);
    let seen = &app.world().resource::<Seen>().0;
    assert!(matches!(
        seen.as_slice(),
        [Event::Launched { .. }, Event::Distributed { .. }]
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
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 8);
    assert_eq!(read(&mut app, |view| view.fired_count()), 0);

    app.world_mut()
        .resource_mut::<RemoteNet>()
        .request("inject", json!({"place": "Receiving", "token": {"id": 9}}))
        .expect("sent");
    update(&mut app);
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 9);
    assert_eq!(read(&mut app, |view| view.count(RECEIVING)), 9);
    let newest = *tokens_of(&mut app, RECEIVING).last().expect("a token");
    let label = token_view(&mut app, newest)
        .expect("the injected token")
        .label;
    assert!(label.contains("id: 9"), "{label}");
}

/// The Python-shaped conformance state with `Sorting` and `Stage` in the
/// group `Yard`, and `Dispatched` and `Dispatch Truck` in `Dock`, `Dock`
/// declared first; `Receiving`, `Sort` and `Staging Area` in no group.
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
    assert_eq!(groups, [None, Some("Yard".into()), Some("Dock".into())]);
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
    notify(&handle, "fired", sort_fired(2, 1, 9));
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
        json!({"generation": 2, "reason": "reset", "marking_version": 0, "running": false}),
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

// ----- token colours ---------------------------------------------------------------

/// The colour on a token's entity, if it has one.
fn colour_of(app: &mut App, token: TokenId) -> Option<Color> {
    let mut query = app
        .world_mut()
        .query_filtered::<(&TokenView, Option<&TokenColour>), Without<InPane>>();
    query
        .iter(app.world())
        .find(|(view, _)| view.id == token)
        .and_then(|(_, colour)| colour.map(|colour| colour.0))
}

#[test]
fn a_token_keeps_the_colour_its_runtime_gave_it() {
    let (mut app, handle) = live_python();
    // The state's: parcel 1 is `#d94f4f`, the rest have none.
    assert_eq!(
        colour_of(&mut app, token(1)),
        Some(Color::srgb_u8(0xd9, 0x4f, 0x4f))
    );
    assert_eq!(colour_of(&mut app, token(2)), None);
    // A produced entry's fourth element.
    notify(&handle, "fired", sort_fired(1, 2, 20));
    update(&mut app);
    assert_eq!(
        colour_of(&mut app, token(20)),
        Some(Color::srgb_u8(0x4f, 0x8f, 0xd9))
    );
    // An `added`'s, and one that cannot be read is ignored.
    notify(
        &handle,
        "added",
        json!({"place": "Receiving", "id": "30", "label": parcel(30), "color": "#00ff00",
               "marking_version": 2, "running": false}),
    );
    notify(
        &handle,
        "added",
        json!({"place": "Receiving", "id": "31", "label": parcel(31), "color": "teal",
               "marking_version": 3, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        colour_of(&mut app, token(30)),
        Some(Color::srgb_u8(0, 0xff, 0))
    );
    assert_eq!(colour_of(&mut app, token(31)), None, "not #rrggbb");
    // A `mutated` that carries one keeps it current; one that carries none
    // leaves it.
    notify(
        &handle,
        "mutated",
        json!({"place": "Receiving", "id": "30", "label": parcel(30), "color": "#0000ff",
               "marking_version": 4, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        colour_of(&mut app, token(30)),
        Some(Color::srgb_u8(0, 0, 0xff))
    );
    notify(
        &handle,
        "mutated",
        json!({"place": "Receiving", "id": "30", "label": parcel(30),
               "marking_version": 5, "running": false}),
    );
    update(&mut app);
    assert_eq!(
        colour_of(&mut app, token(30)),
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
        assert_eq!(colour_of(&mut app, token), None);
    }
}
