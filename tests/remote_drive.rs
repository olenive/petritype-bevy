//! A remote net driven from the controls, headless: Step, Repeat Step,
//! Activate and Reset over the protocol, the two-halves playback of a
//! one-piece `fired` (the Python runner's shape until 2026-10-04), and
//! `get_token` for the selected token.
//!
//! The scripted tests play the net process by hand and assert every request
//! the viewer sends and every phase the stepper goes through, which follow
//! the local machine's (`tests/mirror.rs`) wherever the protocol allows.
//! The last ones run the Rust runner's state machine in process to the end
//! of the conformance net. After every update the token entities must be
//! the mirror's tokens.

mod common;

use common::*;
use petritype_bevy::{
    Layout, LayoutRes, PlaceState, PlaceView, ResetNet, RunMode, StepPhase, Stepper, ToBevy,
    TokenValue, Tween, ViewMode,
};

const DISPATCHED: PlaceId = PlaceId::new(3);

// ----- helpers -------------------------------------------------------------------

fn set_mode(app: &mut App, mode: RunMode) {
    *app.world_mut().resource_mut::<RunMode>() = mode;
}

fn mode(app: &App) -> RunMode {
    *app.world().resource::<RunMode>()
}

fn step_phase(app: &App) -> StepPhase {
    app.world().resource::<Stepper>().phase()
}

fn request_step(app: &mut App) {
    app.world_mut().resource_mut::<Stepper>().request_step();
}

fn layout(app: &App) -> &Layout {
    app.world().resource::<LayoutRes>()
}

fn revision(app: &App) -> u64 {
    remote(app).revision()
}

/// Where a token entity is.
fn token_position(app: &App, id: TokenId) -> Vec2 {
    let entity = app.world().resource::<ViewIndex>().tokens[&id];
    app.world()
        .get::<Transform>(entity)
        .expect("a token has a transform")
        .translation
        .truncate()
}

fn count_departing(app: &mut App) -> usize {
    let mut query = app.world_mut().query::<&Departing>();
    query.iter(app.world()).count()
}

fn count_tweens(app: &mut App) -> usize {
    let mut query = app.world_mut().query::<&Tween>();
    query.iter(app.world()).count()
}

fn all_places_idle(app: &mut App) -> bool {
    let mut query = app.world_mut().query::<&PlaceView>();
    query
        .iter(app.world())
        .all(|place| place.state == PlaceState::Idle)
}

/// Slow tweens and long frames, for the tests about timing.
fn pace(app: &mut App, step_tween: Duration, frame: Duration) {
    app.insert_resource(Pace {
        step_tween,
        activate_tween: Duration::ZERO,
    })
    .insert_resource(TimeUpdateStrategy::ManualDuration(frame));
}

/// Updates until `done`, at most `max` times, recording each new stepper
/// phase. Panics if `done` never holds.
#[track_caller]
fn run_until(
    app: &mut App,
    max: usize,
    seen: &mut Vec<StepPhase>,
    mut done: impl FnMut(&mut App) -> bool,
) {
    for _ in 0..max {
        update(app);
        let now = step_phase(app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        if done(app) {
            return;
        }
    }
    panic!("not done after {max} updates; phases seen: {seen:?}");
}

fn step_answer(fired: bool, version: u64) -> Value {
    if fired {
        json!({"fired": true, "transition": "Sort", "marking_version": version, "running": false})
    } else {
        json!({"fired": false, "marking_version": version, "running": false})
    }
}

// ----- Step and Repeat Step -----------------------------------------------------------

/// A firing nobody here asked for, told in one piece: a net its own program
/// fires, watched read-only, or one another viewer steps.
#[test]
fn a_firing_nobody_asked_for_plays_in_then_out_too() {
    let (mut app, handle) = live_python();
    pace(&mut app, Duration::from_secs(1), Duration::from_millis(100));

    notify(&handle, "fired", sort_fired(1, 1, 9));
    update(&mut app);
    assert_eq!(step_phase(&app), StepPhase::Ready, "no step was asked for");
    let centre = layout(&app)
        .position_of_transition(SORT)
        .expect("Sort is laid out")
        .to_bevy();
    let slot = layout(&app)
        .position_of_token(SORTING, 0)
        .expect("Sorting has a first slot")
        .to_bevy();
    assert_eq!(count_departing(&mut app), 1);
    assert_eq!(token_position(&app, token(9)), centre);

    let mut held_while_departing = 0;
    let mut moved_after = false;
    for _ in 0..200 {
        update(&mut app);
        let at = token_position(&app, token(9));
        if count_departing(&mut app) > 0 {
            assert_eq!(at, centre, "the output waits for the input");
            held_while_departing += 1;
        } else if at != centre && at != slot {
            moved_after = true;
        }
        if at == slot {
            break;
        }
    }
    assert!(held_while_departing >= 5, "the input took its time");
    assert!(moved_after, "then the output travelled");
    assert_eq!(token_position(&app, token(9)), slot, "and landed");
}

/// A net that fires faster than the view plays: a token is taken again
/// while it is still on the arrow into its place.
#[test]
fn a_token_taken_in_flight_keeps_to_the_arrows() {
    let (mut app, handle) = live_python();
    pace(&mut app, Duration::from_secs(1), Duration::from_millis(100));
    let centre = layout(&app)
        .position_of_transition(SORT)
        .expect("Sort is laid out")
        .to_bevy();
    let slot = layout(&app)
        .position_of_token(SORTING, 0)
        .expect("Sorting has a first slot")
        .to_bevy();
    let stage = layout(&app)
        .position_of_transition(STAGE)
        .expect("Stage is laid out")
        .to_bevy();

    notify(&handle, "fired", sort_fired(1, 1, 9));
    let mut here = centre;
    for _ in 0..200 {
        update(&mut app);
        here = token_position(&app, token(9));
        if here.distance(centre) > 1.0 && here.distance(slot) > 1.0 {
            break;
        }
    }
    assert!(here.distance(centre) > 1.0, "token 9 left Sort");
    assert!(here.distance(slot) > 1.0, "and is not in Sorting yet");

    notify(
        &handle,
        "fired",
        json!({
            "transition": "Stage",
            "consumed": [["Sorting", "9"]],
            "produced": [["Staging Area", "10", parcel(1), "#4f8fd9"]],
            "duration_ms": 1.0,
            "marking_version": 2,
            "running": false,
        }),
    );
    update(&mut app);
    let mut departing = app
        .world_mut()
        .query::<(&petritype_bevy::Departing, &petritype_bevy::Tween)>();
    let (_, tween) = departing
        .iter(app.world())
        .find(|(departing, _)| departing.token == token(9))
        .expect("token 9 is on its way to Stage");
    let path: Vec<Vec2> = tween.points().collect();
    assert!(
        path[0].distance(here) < 30.0,
        "it goes on from where it was, {here}: {path:?}"
    );
    assert!(
        path.iter().any(|point| point.distance(slot) < 0.01),
        "by way of the place it was heading for, {slot}: {path:?}"
    );
    assert!(tween.to.distance(stage) < 0.01, "to Stage: {path:?}");
}

#[test]
fn a_python_step_plays_in_then_out_and_never_runs() {
    let (mut app, handle) = live_python();
    pace(&mut app, Duration::from_secs(1), Duration::from_millis(100));

    request_step(&mut app);
    update(&mut app);
    let (id, params) = one_request(&handle, "step");
    assert_eq!(params, json!({}));
    assert_eq!(step_phase(&app), StepPhase::Requested);

    notify(&handle, "fired", sort_fired(1, 1, 9));
    respond(&handle, &id, step_answer(true, 1));
    update(&mut app);
    // The produced token's entity exists from the frame the event lands,
    // waiting at the transition while the consumed one travels to it.
    let centre = layout(&app)
        .position_of_transition(SORT)
        .expect("Sort is laid out")
        .to_bevy();
    let slot = layout(&app)
        .position_of_token(SORTING, 0)
        .expect("Sorting has a first slot")
        .to_bevy();
    assert!(token_view(&mut app, token(9)).is_some());
    assert_eq!(count_departing(&mut app), 1);
    assert_eq!(token_position(&app, token(9)), centre);

    let mut seen = vec![step_phase(&app)];
    let mut held_while_absorbing = 0;
    let mut moved_after = false;
    run_until(&mut app, 60, &mut seen, |app| {
        let phase = step_phase(app);
        if matches!(phase, StepPhase::Absorbing(_) | StepPhase::Settling(_)) {
            assert_eq!(transition_state(app, SORT), TransitionState::Selected);
        }
        let at = token_position(app, token(9));
        if count_departing(app) > 0 {
            assert_eq!(at, centre, "the output waits for the input");
            held_while_absorbing += 1;
        } else if at != centre && at != slot {
            moved_after = true;
        }
        phase == StepPhase::Ready
    });
    assert_eq!(
        seen,
        [
            StepPhase::Requested,
            StepPhase::Absorbing(SORT),
            StepPhase::Settling(SORT),
            StepPhase::Ready,
        ],
        "a one-piece firing never shows its body running"
    );
    assert!(held_while_absorbing >= 5, "the input took its time");
    assert!(moved_after, "then the output travelled");
    assert_eq!(token_position(&app, token(9)), slot, "and landed");
    assert!(all_places_idle(&mut app), "highlights cleared");
    assert_eq!(mode(&app), RunMode::Idle);

    for _ in 0..10 {
        update(&mut app);
    }
    assert!(take_requests(&handle).is_empty(), "no second step");
}

#[test]
fn a_step_answered_frames_later_with_its_notifications_is_still_followed() {
    // A slow body: the net process says nothing for a while, then writes the
    // firing and the answer in one go, as both runners do.
    let (mut app, handle) = live_python();
    request_step(&mut app);
    update(&mut app);
    let (id, _) = one_request(&handle, "step");
    for _ in 0..5 {
        update(&mut app);
        assert_eq!(
            step_phase(&app),
            StepPhase::Requested,
            "waiting on the body"
        );
    }

    notify(&handle, "fired", sort_fired(1, 1, 9));
    respond(&handle, &id, step_answer(true, 1));
    let mut seen = vec![step_phase(&app)];
    run_until(&mut app, 60, &mut seen, |app| {
        step_phase(app) == StepPhase::Ready
    });
    assert_eq!(
        seen,
        [
            StepPhase::Requested,
            StepPhase::Absorbing(SORT),
            StepPhase::Settling(SORT),
            StepPhase::Ready,
        ],
        "the answer arriving with its notifications must not abandon the step"
    );
    assert!(
        all_places_idle(&mut app),
        "highlights cleared by the step, not left to time out"
    );
}

#[test]
fn repeat_step_sends_the_next_step_after_the_animation_and_stops_at_quiescence() {
    let (mut app, handle) = live_python();
    set_mode(&mut app, RunMode::RepeatStep);
    update(&mut app);
    let (id, _) = one_request(&handle, "step");
    notify(&handle, "fired", sort_fired(1, 1, 9));
    respond(&handle, &id, step_answer(true, 1));

    let mut seen = Vec::new();
    run_until(&mut app, 20, &mut seen, |app| {
        step_phase(app) == StepPhase::Ready
    });
    assert!(seen.contains(&StepPhase::Settling(SORT)));
    assert!(take_requests(&handle).is_empty(), "not before Ready");
    update(&mut app);
    let (id, _) = one_request(&handle, "step");
    assert_eq!(step_phase(&app), StepPhase::Requested);

    respond(&handle, &id, step_answer(false, 1));
    update(&mut app);
    assert_eq!(step_phase(&app), StepPhase::Ready);
    assert_eq!(mode(&app), RunMode::Idle, "nothing fired: quiescence");
    for _ in 0..10 {
        update(&mut app);
    }
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn a_rust_shaped_step_absorbs_runs_and_settles() {
    let (mut app, handle) = live_python();
    pace(
        &mut app,
        Duration::from_millis(300),
        Duration::from_millis(100),
    );
    request_step(&mut app);
    update(&mut app);
    let (id, _) = one_request(&handle, "step");

    notify(
        &handle,
        "launched",
        json!({"transition": "Sort", "consumed": [["Receiving", "1"]],
               "marking_version": 1, "running": false}),
    );
    let mut seen = vec![step_phase(&app)];
    run_until(&mut app, 20, &mut seen, |app| {
        matches!(step_phase(app), StepPhase::Running(_))
    });
    assert_eq!(
        seen,
        [
            StepPhase::Requested,
            StepPhase::Absorbing(SORT),
            StepPhase::Running(SORT)
        ]
    );
    assert_eq!(count_departing(&mut app), 0, "absorbed");
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Running);

    // The body runs until the net process says it landed.
    for _ in 0..5 {
        update(&mut app);
    }
    assert_eq!(step_phase(&app), StepPhase::Running(SORT));

    notify(
        &handle,
        "distributed",
        json!({"transition": "Sort", "produced": [["Sorting", "9", "Parcel { id: 1 }"]],
               "duration_ms": 0.5, "marking_version": 2, "running": false}),
    );
    respond(&handle, &id, step_answer(true, 2));
    run_until(&mut app, 30, &mut seen, |app| {
        step_phase(app) == StepPhase::Ready
    });
    assert_eq!(
        &seen[3..],
        [StepPhase::Settling(SORT), StepPhase::Ready],
        "{seen:?}"
    );
    assert_eq!(read(&mut app, |view| view.fired_count()), 1);
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn a_failed_step_flashes_puts_the_tokens_back_and_repeat_step_carries_on() {
    let (mut app, handle) = live_python();
    set_mode(&mut app, RunMode::RepeatStep);
    update(&mut app);
    let (id, _) = one_request(&handle, "step");
    notify(
        &handle,
        "launched",
        json!({"transition": "Sort", "consumed": [["Receiving", "1"]],
               "marking_version": 1, "running": false}),
    );
    notify(
        &handle,
        "failed",
        json!({"transition": "Sort", "error": "boom", "restored": true,
               "consumed": [["Receiving", "1"]], "marking_version": 2, "running": false}),
    );
    respond(
        &handle,
        &id,
        json!({"fired": true, "transition": "Sort", "failed": true,
               "marking_version": 2, "running": false}),
    );

    let mut seen = Vec::new();
    run_until(&mut app, 20, &mut seen, |app| {
        matches!(step_phase(app), StepPhase::Settling(_))
    });
    assert_eq!(step_phase(&app), StepPhase::Settling(SORT));
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Failed);
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=8).map(token).collect::<Vec<_>>(),
        "the tokens are back"
    );

    run_until(&mut app, 20, &mut seen, |app| {
        step_phase(app) == StepPhase::Ready
    });
    update(&mut app);
    one_request(&handle, "step");
    assert_eq!(
        mode(&app),
        RunMode::RepeatStep,
        "a failure does not stop it"
    );
}

#[test]
fn an_error_answering_step_goes_idle() {
    let (mut app, handle) = live_python();
    set_mode(&mut app, RunMode::RepeatStep);
    update(&mut app);
    let (id, _) = one_request(&handle, "step");
    respond_error(&handle, &id, "not_loaded", "no net is loaded");
    update(&mut app);
    assert_eq!(step_phase(&app), StepPhase::Ready);
    assert_eq!(mode(&app), RunMode::Idle);
    for _ in 0..5 {
        update(&mut app);
    }
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn a_step_before_the_connection_is_live_sends_nothing() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    update(&mut app);
    one_request(&handle, "describe");
    set_mode(&mut app, RunMode::RepeatStep);
    update(&mut app);
    assert!(take_requests(&handle).is_empty());
    assert_eq!(mode(&app), RunMode::Idle);
    assert_eq!(step_phase(&app), StepPhase::Ready);
}

// ----- Read-only ---------------------------------------------------------------------

#[test]
fn a_read_only_remote_net_sends_no_firing_request_whatever_asks() {
    let (mut app, handle) = live_python();
    *app.world_mut().resource_mut::<ViewMode>() = ViewMode::ReadOnly;
    for run_mode in [RunMode::RepeatStep, RunMode::Activate, RunMode::Idle] {
        set_mode(&mut app, run_mode);
        request_step(&mut app);
        app.world_mut().write_message(ResetNet);
        update(&mut app);
        update(&mut app);
    }
    let methods: Vec<String> = take_requests(&handle)
        .into_iter()
        .map(|(_, method, _)| method)
        .collect();
    for sent in ["step", "start", "stop", "reset"] {
        assert!(!methods.iter().any(|m| m == sent), "sent `{sent}`");
    }
    assert_eq!(step_phase(&app), StepPhase::Ready);

    // Interactive again: nothing from the read-only time fires now.
    *app.world_mut().resource_mut::<ViewMode>() = ViewMode::Interactive;
    set_mode(&mut app, RunMode::Idle);
    update(&mut app);
    update(&mut app);
    assert!(take_requests(&handle).is_empty());
    request_step(&mut app);
    update(&mut app);
    one_request(&handle, "step");
}

#[test]
fn a_read_only_connection_refuses_to_send_what_changes_the_net_whoever_asks_and_reads_go_out() {
    let (mut app, handle) = live_python();
    *app.world_mut().resource_mut::<ViewMode>() = ViewMode::ReadOnly;
    update(&mut app);
    take_requests(&handle);
    let changes = [
        ("step", json!({})),
        ("start", json!({})),
        ("stop", json!({})),
        ("reset", json!({})),
        ("inject", json!({"place": "Receiving", "token": "p9"})),
        ("enable", json!({"transition": "Sort"})),
        ("disable", json!({"transition": "Sort"})),
        ("press", json!({"control": "serve"})),
        ("set_param", json!({"name": "rate", "value": 2})),
    ];
    let mut remote = app.world_mut().resource_mut::<RemoteNet>();
    assert!(remote.is_read_only());
    for (method, params) in changes {
        let refused = remote.request(method, params).expect_err(method);
        assert!(refused.0.contains("read-only"), "{method}: {}", refused.0);
    }
    // Reads, those that go by POST among them, still go out, and the
    // connection is as it was.
    for (method, params) in [
        ("get_state", json!({})),
        ("query", json!({"token_limit": 5})),
        ("distinct", json!({"key": "class"})),
        ("set_filter", json!({"filter": null})),
    ] {
        remote.request(method, params).expect(method);
    }
    assert!(remote.is_live());
    let sent: Vec<String> = take_requests(&handle)
        .into_iter()
        .map(|(_, method, _)| method)
        .collect();
    assert_eq!(sent, ["get_state", "query", "distinct", "set_filter"]);

    // Interactive again, from the next frame: a step goes.
    *app.world_mut().resource_mut::<ViewMode>() = ViewMode::Interactive;
    update(&mut app);
    let mut remote = app.world_mut().resource_mut::<RemoteNet>();
    assert!(!remote.is_read_only());
    remote.request("step", json!({})).expect("sent");
    one_request(&handle, "step");
}

// ----- Activate --------------------------------------------------------------------

#[test]
fn activate_sends_start_and_stop_and_follows_the_process() {
    let (mut app, handle) = live_python();
    let started = json!({"status": "started", "marking_version": 0, "running": true});
    let stopped = json!({"status": "stopped", "marking_version": 0, "running": false});

    // The process runs to quiescence and stops on its own.
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let (id, params) = one_request(&handle, "start");
    assert_eq!(params, json!({}));
    respond(&handle, &id, started.clone());
    notify(
        &handle,
        "execution_stopped",
        json!({"reason": "no_fireable_transitions", "marking_version": 0, "running": false}),
    );
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Idle);
    update(&mut app);
    assert!(take_requests(&handle).is_empty(), "nothing to stop");

    // Leaving the mode by hand stops it.
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let (id, _) = one_request(&handle, "start");
    respond(&handle, &id, started.clone());
    set_mode(&mut app, RunMode::Idle);
    update(&mut app);
    let (id, _) = one_request(&handle, "stop");
    respond(&handle, &id, stopped.clone());
    update(&mut app);

    // A "24/7" net idles and keeps running.
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let (id, _) = one_request(&handle, "start");
    respond(&handle, &id, started);
    notify(
        &handle,
        "idle",
        json!({"idle_since": "2026-10-04T10:00:00Z", "marking_version": 0, "running": true}),
    );
    update(&mut app);
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Activate);
    assert!(remote(&app).running());
    set_mode(&mut app, RunMode::Idle);
    update(&mut app);
    let (id, _) = one_request(&handle, "stop");
    respond(&handle, &id, stopped);
    update(&mut app);
    assert!(!remote(&app).running());

    // A refusal to start goes idle.
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let (id, _) = one_request(&handle, "start");
    respond_error(&handle, &id, "internal", "cannot start");
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Idle);
    update(&mut app);
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn activate_before_the_connection_is_live_goes_back_to_idle() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    update(&mut app);
    one_request(&handle, "describe");
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Idle);
    assert!(take_requests(&handle).is_empty());
}

// ----- Reset -----------------------------------------------------------------------

#[test]
fn reset_sends_reset_while_live_and_the_reload_rebuilds_the_view() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    update(&mut app);
    let (id, _) = one_request(&handle, "describe");
    assert!(
        !read(&mut app, |view| view.is_resettable()),
        "off until live"
    );
    app.world_mut().write_message(ResetNet);
    update(&mut app);
    assert!(
        take_requests(&handle).is_empty(),
        "nothing sent while not live"
    );

    // The rest of the handshake, by hand.
    respond(&handle, &id, python_describe());
    update(&mut app);
    let (id, _) = one_request(&handle, "load");
    respond(&handle, &id, python_load(1));
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    respond(&handle, &id, python_state(1));
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert!(read(&mut app, |view| view.is_resettable()), "on when live");

    notify(&handle, "fired", sort_fired(1, 1, 9));
    set_mode(&mut app, RunMode::RepeatStep);
    update(&mut app);
    let (step, _) = one_request(&handle, "step");
    assert_eq!(step_phase(&app), StepPhase::Requested);

    app.world_mut().write_message(ResetNet);
    update(&mut app);
    let (id, params) = one_request(&handle, "reset");
    assert_eq!(params, json!({}));
    assert_eq!(mode(&app), RunMode::Idle);
    assert_eq!(step_phase(&app), StepPhase::Ready);

    respond(&handle, &step, step_answer(false, 1));
    notify(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset", "marking_version": 0, "running": false}),
    );
    respond(
        &handle,
        &id,
        json!({"status": "reset", "generation": 2, "marking_version": 0}),
    );
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    assert_eq!(phase(&app), Phase::Syncing);
    respond(&handle, &id, python_state(2));
    update(&mut app);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 2,
            sync: 1
        })
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=8).map(token).collect::<Vec<_>>()
    );
    assert!(tokens_of(&mut app, SORTING).is_empty());
    assert_eq!(step_phase(&app), StepPhase::Ready);
    assert!(take_requests(&handle).is_empty());
}

#[test]
fn an_error_answering_reset_keeps_the_net() {
    let (mut app, handle) = live_python();
    app.world_mut().write_message(ResetNet);
    update(&mut app);
    let (id, _) = one_request(&handle, "reset");
    respond_error(&handle, &id, "load_failed", "the factory raised");
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 8);
}

// ----- get_token -------------------------------------------------------------------

#[test]
fn the_selected_token_is_fetched_once_per_generation() {
    let (mut app, handle) = live_python();
    let select = |app: &mut App, selection: Selection| {
        *app.world_mut().resource_mut::<Selection>() = selection;
    };
    let one = Selection::Token {
        place: RECEIVING,
        token: token(1),
    };

    select(&mut app, one.clone());
    update(&mut app);
    let (id, params) = one_request(&handle, "get_token");
    assert_eq!(params, json!({"id": "1"}));
    update(&mut app);
    assert!(take_requests(&handle).is_empty(), "not asked twice");
    assert_eq!(remote(&app).token_value(token(1)), None);

    let value = json!({"id": 1, "deferrals": 0});
    respond(
        &handle,
        &id,
        json!({"id": "1", "place": "Receiving", "type_name": "Parcel",
               "kind": "json", "value": value}),
    );
    update(&mut app);
    assert_eq!(
        remote(&app).token_value(token(1)),
        Some(&TokenValue::Json(value))
    );

    select(&mut app, Selection::None);
    update(&mut app);
    select(&mut app, one.clone());
    update(&mut app);
    assert!(take_requests(&handle).is_empty(), "known already");

    // A reload is a new generation, where the id may be another token.
    notify(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset", "marking_version": 0, "running": false}),
    );
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    respond(&handle, &id, python_state(2));
    update(&mut app);
    assert_eq!(remote(&app).token_value(token(1)), None, "forgotten");

    select(&mut app, one);
    update(&mut app);
    let (id, params) = one_request(&handle, "get_token");
    assert_eq!(params, json!({"id": "1"}));
    respond(
        &handle,
        &id,
        json!({"id": "1", "place": "Receiving", "type_name": "Parcel",
               "kind": "text", "text": "Parcel(id=1, deferrals=0)"}),
    );
    update(&mut app);
    assert_eq!(
        remote(&app).token_value(token(1)),
        Some(&TokenValue::Text("Parcel(id=1, deferrals=0)".into()))
    );
}

#[test]
fn a_failed_get_token_is_not_asked_again_in_the_generation() {
    let (mut app, handle) = live_python();
    *app.world_mut().resource_mut::<Selection>() = Selection::Token {
        place: RECEIVING,
        token: token(2),
    };
    update(&mut app);
    let (id, _) = one_request(&handle, "get_token");
    respond_error(&handle, &id, "internal", "repr raised");
    for _ in 0..5 {
        update(&mut app);
    }
    assert!(
        take_requests(&handle).is_empty(),
        "still selected, and not asked every frame"
    );
    assert_eq!(remote(&app).token_value(token(2)), None);
}

// ----- revision --------------------------------------------------------------------

#[test]
fn the_revision_moves_with_what_the_version_does_not_say() {
    let (mut app, handle) = live_python();
    let before = revision(&app);

    notify(
        &handle,
        "heartbeat",
        json!({"step_started_at": "2026-10-04T10:00:00Z", "executing_transition": "Sort",
               "marking_version": 0, "running": false}),
    );
    update(&mut app);
    let after_heartbeat = revision(&app);
    assert!(after_heartbeat > before, "a heartbeat");
    assert_eq!(
        remote(&app).heartbeat(),
        Some((Some("2026-10-04T10:00:00Z"), Some("Sort")))
    );

    notify(&handle, "fired", sort_fired(1, 1, 9));
    update(&mut app);
    assert_eq!(revision(&app), after_heartbeat, "not a firing");

    remote_mut(&mut app).fetch_token(token(9));
    let (id, _) = one_request(&handle, "get_token");
    respond(
        &handle,
        &id,
        json!({"id": "9", "place": "Sorting", "kind": "json", "value": {"id": 1}}),
    );
    update(&mut app);
    let after_value = revision(&app);
    assert!(after_value > after_heartbeat, "a token value");

    notify(
        &handle,
        "reloaded",
        json!({"generation": 1, "reason": "resync", "marking_version": 1, "running": false}),
    );
    update(&mut app);
    assert_eq!(phase(&app), Phase::Syncing);
    assert!(revision(&app) > after_value, "a phase change");
}

fn remote_mut(app: &mut App) -> Mut<'_, RemoteNet> {
    app.world_mut().resource_mut::<RemoteNet>()
}

// ----- the Rust runner, in process -------------------------------------------------

/// The Rust runner in process, recording the method of every request.
struct Recording {
    inner: OwnerTransport,
    methods: Arc<Mutex<Vec<String>>>,
}

impl Transport for Recording {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        let request: Value = serde_json::from_str(line).expect("a request is JSON");
        if let Some(method) = request["method"].as_str() {
            self.methods
                .lock()
                .expect("not poisoned")
                .push(method.to_string());
        }
        self.inner.send(line)
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        self.inner.receive()
    }
}

/// An app live on the Rust runner's conformance net, and the methods it
/// has sent.
fn live_recorded_rust() -> (App, Arc<Mutex<Vec<String>>>) {
    let methods = Arc::new(Mutex::new(Vec::new()));
    let transport = Recording {
        inner: OwnerTransport::new(),
        methods: Arc::clone(&methods),
    };
    let mut app = headless(RemoteNet::connect(
        transport,
        Some("parcel-distribution"),
        json!({}),
    ));
    for _ in 0..4 {
        update(&mut app);
    }
    assert_eq!(phase(&app), Phase::Live);
    methods.lock().expect("not poisoned").clear();
    (app, methods)
}

fn sent(methods: &Arc<Mutex<Vec<String>>>, method: &str) -> usize {
    methods
        .lock()
        .expect("not poisoned")
        .iter()
        .filter(|m| m.as_str() == method)
        .count()
}

/// The conformance net's end: all eight parcels dispatched.
fn assert_finished(app: &mut App) {
    assert_eq!(read(app, |view| view.count(DISPATCHED)), 8);
    for place in [RECEIVING, SORTING, STAGING] {
        assert!(tokens_of(app, place).is_empty(), "{place:?} is empty");
    }
    let distributed = app
        .world()
        .resource::<Seen>()
        .0
        .iter()
        .filter(|event| matches!(event, Event::Distributed { .. }))
        .count() as u64;
    assert_eq!(read(app, |view| view.fired_count()), distributed);
}

#[test]
fn repeat_step_runs_the_rust_runner_to_the_end_and_reset_starts_again() {
    let (mut app, methods) = live_recorded_rust();
    set_mode(&mut app, RunMode::RepeatStep);
    let mut seen = Vec::new();
    run_until(&mut app, 1000, &mut seen, |app| mode(app) == RunMode::Idle);
    assert_finished(&mut app);
    assert_eq!(step_phase(&app), StepPhase::Ready);
    let fired = read(&mut app, |view| view.fired_count()) as usize;
    assert_eq!(
        sent(&methods, "step"),
        fired + 1,
        "one step per firing and one that found nothing"
    );
    assert_eq!(
        seen.iter()
            .filter(|p| matches!(p, StepPhase::Absorbing(_)))
            .count(),
        fired,
        "every firing absorbed"
    );
    assert_eq!(count_tweens(&mut app), 0);

    app.world_mut().write_message(ResetNet);
    for _ in 0..3 {
        update(&mut app);
    }
    assert_eq!(sent(&methods, "reset"), 1);
    assert_eq!(phase(&app), Phase::Live);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 2,
            sync: 1
        })
    );
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 8);
    assert_eq!(tokens_of(&mut app, RECEIVING).len(), 8);
}

#[test]
fn activate_runs_the_rust_runner_to_the_end() {
    let (mut app, methods) = live_recorded_rust();
    set_mode(&mut app, RunMode::Activate);
    for _ in 0..50 {
        update(&mut app);
        if mode(&app) == RunMode::Idle {
            break;
        }
    }
    assert_eq!(mode(&app), RunMode::Idle, "the process stopped on its own");
    assert_eq!(sent(&methods, "start"), 1);
    assert_eq!(sent(&methods, "stop"), 0, "nothing left to stop");
    assert_finished(&mut app);
    assert!(!remote(&app).running());
}
