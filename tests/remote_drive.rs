//! A remote net driven from the controls, headless: Fire, Step, Repeat
//! Fire, Activate and Reset over the protocol, the playback of a firing
//! whose launch and landing are told in one frame, a transition waiting for
//! a thread, a control that fires, and `get_token` for the selected token.
//!
//! The scripted tests play the net process by hand and assert every request
//! the viewer sends and every phase the stepper goes through, which follow
//! the local machine's (`tests/mirror.rs`) wherever the protocol allows.
//! A `fire` or `step` is answered at launch (protocol §6.3): the scripts
//! write a request's `launched` before its answer, and a landing after it
//! unless the transition function ended within the request. The last ones
//! run the Rust runner's state machine in process to the end of the
//! conformance net. After every update the token entities must be the
//! mirror's tokens.

mod common;

use common::*;
use petritype::control::{Action, Value as ControlValue};
use petritype_bevy::{
    FiringStats, Layout, LayoutRes, NetEvents, PlaceState, PlaceView, PressAnswer, PressStatus,
    ResetNet, RunMode, Stepper, ThreadLimit, ToBevy, TokenValue, Tween, ViewMode,
};

const DISPATCHED: PlaceId = PlaceId::new(3);
const DISPATCH_TRUCK: TransitionId = TransitionId::new(2);

// ----- helpers -------------------------------------------------------------------

fn set_mode(app: &mut App, mode: RunMode) {
    *app.world_mut().resource_mut::<RunMode>() = mode;
}

fn mode(app: &App) -> RunMode {
    *app.world().resource::<RunMode>()
}

fn fire_phase(app: &App) -> FirePhase {
    FirePhase::of(app.world().resource::<Stepper>())
}

fn request_fire(app: &mut App) {
    app.world_mut().resource_mut::<Stepper>().request_fire();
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
    seen: &mut Vec<FirePhase>,
    mut done: impl FnMut(&mut App) -> bool,
) {
    for _ in 0..max {
        update(app);
        let now = fire_phase(app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        if done(app) {
            return;
        }
    }
    panic!("not done after {max} updates; phases seen: {seen:?}");
}

/// The answer to a `fire` or `step`, written at launch (protocol §6.3):
/// the firings of Sort it launched, by id, none of them ended yet; none
/// when nothing could launch.
fn launch_answer(firings: &[u64], version: u64) -> Value {
    let firings: Vec<Value> = firings
        .iter()
        .map(|firing| json!({"firing": firing, "transition": "Sort"}))
        .collect();
    json!({"firings": firings, "marking_stamp": version, "running": false, "running_stamp": 0})
}

/// The answer to a `fire` whose firing of Sort, `firing`, ended within the
/// request, as an inline transition function's does: landed, with what its
/// `landed` produced, parcel `taken` passed on as `made`, at `version`.
fn landed_answer(firing: u64, made: u64, taken: u64, version: u64) -> Value {
    let produced = sort_landed(version, firing, made, taken)["produced"].clone();
    json!({"firings": [{"firing": firing, "transition": "Sort", "status": "landed",
                        "produced": produced}],
           "marking_stamp": version, "running": false, "running_stamp": 0})
}

// ----- Fire, Step and Repeat Fire --------------------------------------------------------

/// A firing nobody here asked for, its launch and landing told in one
/// frame: a net its own program fires, watched read-only, or one another
/// viewer steps.
#[test]
fn a_firing_nobody_asked_for_plays_in_then_out_too() {
    let (mut app, handle) = live_python();
    pace(&mut app, Duration::from_secs(1), Duration::from_millis(100));

    sort_fires(&handle, 1, 1, 1, 8);
    update(&mut app);
    assert_eq!(fire_phase(&app), FirePhase::Ready, "no Fire was asked for");
    let centre = layout(&app)
        .position_of_transition(SORT)
        .expect("Sort is laid out")
        .to_bevy();
    let slot = layout(&app)
        .position_of_token(SORTING, 0)
        .expect("Sorting has a first slot")
        .to_bevy();
    assert_eq!(count_departing(&mut app), 1);
    assert_eq!(token_position(&app, token(8)), centre);

    let mut held_while_departing = 0;
    let mut moved_after = false;
    for _ in 0..200 {
        update(&mut app);
        let at = token_position(&app, token(8));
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
    assert_eq!(token_position(&app, token(8)), slot, "and landed");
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

    sort_fires(&handle, 1, 1, 1, 8);
    let mut here = centre;
    for _ in 0..200 {
        update(&mut app);
        here = token_position(&app, token(8));
        if here.distance(centre) > 1.0 && here.distance(slot) > 1.0 {
            break;
        }
    }
    assert!(here.distance(centre) > 1.0, "token 8 left Sort");
    assert!(here.distance(slot) > 1.0, "and is not in Sorting yet");

    notify(
        &handle,
        "launched",
        json!({
            "firing": 2,
            "transition": "Stage",
            "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Sorting", "id": "8", "does": "take"}],
            "marking_stamp": 3,
            "running": false, "running_stamp": 0,
        }),
    );
    notify(
        &handle,
        "landed",
        json!({
            "firing": 2,
            "transition": "Stage",
            "produced": [{"arc": "parcel", "place": "Staging Area", "id": "9",
                          "label": parcel(1), "fill": "#4f8fd9"}],
            "duration_ms": 1.0,
            "marking_stamp": 4,
            "running": false, "running_stamp": 0,
        }),
    );
    update(&mut app);
    let mut departing = app
        .world_mut()
        .query::<(&petritype_bevy::Departing, &petritype_bevy::Tween)>();
    let (_, tween) = departing
        .iter(app.world())
        .find(|(departing, _)| departing.token == token(8))
        .expect("token 8 is on its way to Stage");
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

/// Only a landing told in the frame of its own launch, paired by the
/// firing's id, waits for its inputs' travel: one whose launch came a
/// frame earlier sends its tokens out at once, while nothing here asked
/// for it, even beside a new launch of its transition.
#[test]
fn a_landing_told_after_its_launch_sends_its_tokens_out_at_once() {
    let (mut app, handle) = live_python();
    pace(&mut app, Duration::from_secs(1), Duration::from_millis(100));
    let centre = layout(&app)
        .position_of_transition(SORT)
        .expect("Sort is laid out")
        .to_bevy();

    notify(&handle, "launched", sort_launched(1, 1, 1));
    update(&mut app);
    assert_eq!(count_departing(&mut app), 1, "parcel 1 is on its way in");

    notify(&handle, "landed", sort_landed(2, 1, 8, 1));
    notify(&handle, "launched", sort_launched(3, 2, 2));
    update(&mut app);
    assert_eq!(fire_phase(&app), FirePhase::Ready, "no Fire was asked for");
    assert!(
        count_departing(&mut app) > 0,
        "the inputs are still travelling"
    );
    assert_ne!(
        token_position(&app, token(8)),
        centre,
        "yet parcel 8 is already on its way out of Sort"
    );
}

/// A Python-shaped Fire whose transition function, on a thread, returns
/// before the viewer reads a line: the launch, the answer written at it,
/// and the landing come in one frame. The firing plays in, then out, and is
/// never drawn running.
#[test]
fn a_python_fire_plays_in_then_out_and_never_runs() {
    let (mut app, handle) = live_python();
    pace(&mut app, Duration::from_secs(1), Duration::from_millis(100));

    request_fire(&mut app);
    update(&mut app);
    let (id, params) = one_request(&handle, "fire");
    assert_eq!(params, json!({}));
    assert_eq!(fire_phase(&app), FirePhase::Requested);

    notify(&handle, "launched", sort_launched(1, 1, 1));
    respond(&handle, &id, launch_answer(&[1], 1));
    notify(&handle, "landed", sort_landed(2, 1, 8, 1));
    update(&mut app);
    // The produced token's entity exists from the frame the landing comes,
    // waiting at the transition while the taken one travels to it.
    let centre = layout(&app)
        .position_of_transition(SORT)
        .expect("Sort is laid out")
        .to_bevy();
    let slot = layout(&app)
        .position_of_token(SORTING, 0)
        .expect("Sorting has a first slot")
        .to_bevy();
    assert!(token_view(&mut app, token(8)).is_some());
    assert_eq!(count_departing(&mut app), 1);
    assert_eq!(token_position(&app, token(8)), centre);

    let mut seen = vec![fire_phase(&app)];
    let mut held_while_absorbing = 0;
    let mut moved_after = false;
    run_until(&mut app, 60, &mut seen, |app| {
        let phase = fire_phase(app);
        if matches!(phase, FirePhase::Absorbing(_) | FirePhase::Settling(_)) {
            assert_eq!(transition_state(app, SORT), TransitionState::Selected);
        }
        let at = token_position(app, token(8));
        if count_departing(app) > 0 {
            assert_eq!(at, centre, "the output waits for the input");
            held_while_absorbing += 1;
        } else if at != centre && at != slot {
            moved_after = true;
        }
        phase == FirePhase::Ready
    });
    assert_eq!(
        seen,
        [
            FirePhase::Requested,
            FirePhase::Absorbing(SORT),
            FirePhase::Settling(SORT),
            FirePhase::Ready,
        ],
        "a firing landed in the frame of its launch never shows its transition function running"
    );
    assert!(held_while_absorbing >= 5, "the input took its time");
    assert!(moved_after, "then the output travelled");
    assert_eq!(token_position(&app, token(8)), slot, "and landed");
    assert!(all_places_idle(&mut app), "highlights cleared");
    assert_eq!(mode(&app), RunMode::Idle);

    for _ in 0..10 {
        update(&mut app);
    }
    assert!(take_requests(&handle).is_empty(), "no second fire");
}

/// An inline transition function holds the runner, which reads nothing
/// until it lands (protocol §6.3): the net process says nothing for a
/// while, then writes the launch, the landing and the answer, which carries
/// the firing's end, in one go. The Fire is still followed, and never drawn
/// running.
#[test]
fn a_fire_answered_frames_later_with_its_notifications_is_still_followed() {
    let (mut app, handle) = live_python();
    request_fire(&mut app);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    for _ in 0..5 {
        update(&mut app);
        assert_eq!(
            fire_phase(&app),
            FirePhase::Requested,
            "waiting on the transition function"
        );
    }

    sort_fires(&handle, 1, 1, 1, 8);
    respond(&handle, &id, landed_answer(1, 8, 1, 2));
    let mut seen = vec![fire_phase(&app)];
    run_until(&mut app, 60, &mut seen, |app| {
        fire_phase(app) == FirePhase::Ready
    });
    assert_eq!(
        seen,
        [
            FirePhase::Requested,
            FirePhase::Absorbing(SORT),
            FirePhase::Settling(SORT),
            FirePhase::Ready,
        ],
        "the answer arriving with its notifications must not abandon the Fire"
    );
    assert!(
        all_places_idle(&mut app),
        "highlights cleared by the Fire, not left to time out"
    );
}

#[test]
fn repeat_fire_sends_the_next_fire_after_the_animation_and_stops_at_quiescence() {
    let (mut app, handle) = live_python();
    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    notify(&handle, "launched", sort_launched(1, 1, 1));
    respond(&handle, &id, launch_answer(&[1], 1));
    notify(&handle, "landed", sort_landed(2, 1, 8, 1));

    let mut seen = Vec::new();
    run_until(&mut app, 20, &mut seen, |app| {
        fire_phase(app) == FirePhase::Ready
    });
    assert!(seen.contains(&FirePhase::Settling(SORT)));
    assert!(take_requests(&handle).is_empty(), "not before Ready");
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    assert_eq!(fire_phase(&app), FirePhase::Requested);

    respond(&handle, &id, launch_answer(&[], 2));
    update(&mut app);
    assert_eq!(fire_phase(&app), FirePhase::Ready);
    assert_eq!(mode(&app), RunMode::Idle, "nothing launched: quiescence");
    for _ in 0..10 {
        update(&mut app);
    }
    assert!(take_requests(&handle).is_empty());
}

/// A `fire` answered with nothing launched and a firing reserved
/// (protocol §6.3) is no quiescence: nothing of it is followed, since a
/// reservation waits for its launch, the stepper is ready at once, and
/// Repeat Fire sends the next `fire`. An answer with neither is
/// quiescence.
#[test]
fn a_fire_that_only_reserved_follows_nothing_and_repeat_fire_goes_on() {
    let (mut app, handle) = live_python();
    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    respond(
        &handle,
        &id,
        json!({"firings": [], "reserved": [{"firing": 1, "transition": "Sort"}],
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(fire_phase(&app), FirePhase::Ready, "nothing followed");
    assert_eq!(
        mode(&app),
        RunMode::RepeatFire,
        "a reservation is no quiescence"
    );
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    respond(&handle, &id, launch_answer(&[], 1));
    update(&mut app);
    assert_eq!(fire_phase(&app), FirePhase::Ready);
    assert_eq!(
        mode(&app),
        RunMode::Idle,
        "nothing launched or reserved: quiescence"
    );
}

/// A Rust-shaped Fire: the launch and the answer written at it, then the
/// landing frames later, once the transition function returns. Absorbed,
/// drawn running until the landing, then settled.
#[test]
fn a_rust_shaped_fire_absorbs_runs_and_settles() {
    let (mut app, handle) = live_python();
    pace(
        &mut app,
        Duration::from_millis(300),
        Duration::from_millis(100),
    );
    request_fire(&mut app);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");

    notify(&handle, "launched", sort_launched(1, 1, 1));
    respond(&handle, &id, launch_answer(&[1], 1));
    let mut seen = vec![fire_phase(&app)];
    run_until(&mut app, 20, &mut seen, |app| {
        matches!(fire_phase(app), FirePhase::Running(_))
    });
    assert_eq!(
        seen,
        [
            FirePhase::Requested,
            FirePhase::Absorbing(SORT),
            FirePhase::Running(SORT)
        ]
    );
    assert_eq!(count_departing(&mut app), 0, "absorbed");
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Running);

    // The transition function runs until the net process says it landed.
    for _ in 0..5 {
        update(&mut app);
    }
    assert_eq!(fire_phase(&app), FirePhase::Running(SORT));

    notify(
        &handle,
        "landed",
        json!({"firing": 1, "transition": "Sort",
               "produced": [{"arc": "parcel", "place": "Sorting", "id": "8",
                             "label": "Parcel { id: 1 }"}],
               "duration_ms": 0.5, "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    run_until(&mut app, 30, &mut seen, |app| {
        fire_phase(app) == FirePhase::Ready
    });
    assert_eq!(
        &seen[3..],
        [FirePhase::Settling(SORT), FirePhase::Ready],
        "{seen:?}"
    );
    assert_eq!(read(&mut app, |view| view.counts().landed), 1);
    assert!(take_requests(&handle).is_empty());
}

/// A Fire is ended by the landing of its own firing, the one its answer
/// names, paired by the firing's id: other firings of its transition,
/// launched and landed while it is under way, as when another viewer fires
/// the net too, end nothing.
#[test]
fn a_fire_ends_only_with_the_landing_of_its_own_firing() {
    let (mut app, handle) = live_python();
    pace(
        &mut app,
        Duration::from_millis(300),
        Duration::from_millis(100),
    );
    request_fire(&mut app);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");

    // The Fire's firing, and another of Sort while its inputs travel.
    notify(&handle, "launched", sort_launched(1, 1, 1));
    respond(&handle, &id, launch_answer(&[1], 1));
    sort_fires(&handle, 2, 2, 2, 9);
    let mut seen = vec![fire_phase(&app)];
    run_until(&mut app, 20, &mut seen, |app| {
        !matches!(
            fire_phase(app),
            FirePhase::Requested | FirePhase::Absorbing(_)
        )
    });
    assert_eq!(
        seen,
        [
            FirePhase::Requested,
            FirePhase::Absorbing(SORT),
            FirePhase::Running(SORT)
        ],
        "the other landing did not end the Fire's firing"
    );

    // And another while its transition function runs.
    sort_fires(&handle, 4, 3, 3, 10);
    for _ in 0..5 {
        update(&mut app);
        assert_eq!(
            fire_phase(&app),
            FirePhase::Running(SORT),
            "the Fire's transition function still runs"
        );
    }
    assert!(read(&mut app, |view| view.is_in_flight(SORT)));

    notify(&handle, "landed", sort_landed(6, 1, 8, 1));
    run_until(&mut app, 30, &mut seen, |app| {
        fire_phase(app) == FirePhase::Ready
    });
    assert_eq!(
        &seen[3..],
        [FirePhase::Settling(SORT), FirePhase::Ready],
        "{seen:?}"
    );
    assert_eq!(read(&mut app, |view| view.counts().landed), 3);
    let mut sorting = tokens_of(&mut app, SORTING);
    sorting.sort();
    assert_eq!(sorting, [8, 9, 10].map(token));
}

/// A Fire absorbs its own firing's tokens alone: another firing of its
/// transition, launched three frames after it and still in flight, sends
/// its token on its way later, and the Fire's firing runs once its own
/// token has arrived, that one still travelling.
#[test]
fn a_fire_absorbs_its_own_firings_tokens_alone() {
    let (mut app, handle) = live_python();
    pace(&mut app, Duration::from_secs(1), Duration::from_millis(100));
    request_fire(&mut app);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");

    notify(&handle, "launched", sort_launched(1, 1, 1));
    respond(&handle, &id, launch_answer(&[1], 1));
    let mut seen = vec![fire_phase(&app)];
    run_until(&mut app, 20, &mut seen, |app| {
        matches!(fire_phase(app), FirePhase::Absorbing(_))
    });
    update(&mut app);
    update(&mut app);
    notify(&handle, "launched", sort_launched(2, 2, 2));
    run_until(&mut app, 20, &mut seen, |app| {
        !matches!(fire_phase(app), FirePhase::Absorbing(_))
    });
    assert_eq!(
        seen,
        [
            FirePhase::Requested,
            FirePhase::Absorbing(SORT),
            FirePhase::Running(SORT)
        ]
    );
    assert_eq!(
        count_departing(&mut app),
        1,
        "the other firing's token still on its way"
    );

    notify(&handle, "landed", sort_landed(3, 1, 8, 1));
    run_until(&mut app, 30, &mut seen, |app| {
        fire_phase(app) == FirePhase::Ready
    });
    assert!(read(&mut app, |view| view.is_in_flight(SORT)), "firing 2");
}

/// Step sends `step`, a maximal step (protocol §6.3), not `fire`, and the
/// stepper follows every firing its answer names, here Sort's and Stage's,
/// both chosen while their tokens travel in; the Step is over only once
/// each has landed, Stage's first. It leaves the mode alone.
#[test]
fn a_step_sends_step_and_follows_every_firing_it_launched_until_each_has_landed() {
    let mut state = python_state(1);
    state["marking"]["places"]["Sorting"] = json!({"count": 1, "tokens": [wire_token(8)]});
    state["transitions"]["Stage"] = wire_transition_state(true);
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    connect(&mut app, &handle, python_describe(), python_load(1), state);
    pace(
        &mut app,
        Duration::from_millis(300),
        Duration::from_millis(100),
    );
    let phase = |app: &App| app.world().resource::<Stepper>().phase();
    let followed = |app: &App| app.world().resource::<Stepper>().transitions();

    request_step(&mut app);
    update(&mut app);
    let (id, params) = one_request(&handle, "step");
    assert_eq!(params, json!({}));
    assert_eq!(phase(&app), FiringPhase::Requested);

    notify(&handle, "launched", sort_launched(1, 1, 1));
    notify(
        &handle,
        "launched",
        json!({"firing": 2, "transition": "Stage",
               "launched_at": "2026-12-08T10:00:00.000Z", "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Sorting", "id": "8", "does": "take"}],
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    respond(
        &handle,
        &id,
        json!({"firings": [{"firing": 1, "transition": "Sort"},
                           {"firing": 2, "transition": "Stage"}],
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    let mut seen = vec![phase(&app)];
    let mut absorbing = 0;
    for _ in 0..30 {
        update(&mut app);
        let now = phase(&app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        if now == FiringPhase::Absorbing {
            absorbing += 1;
            assert_eq!(followed(&app), [SORT, STAGE], "both followed");
            for transition in [SORT, STAGE] {
                assert_eq!(
                    transition_state(&mut app, transition),
                    TransitionState::Selected,
                    "{transition:?} chosen"
                );
            }
        }
        if now == FiringPhase::Running {
            break;
        }
    }
    assert_eq!(
        seen,
        [
            FiringPhase::Requested,
            FiringPhase::Absorbing,
            FiringPhase::Running
        ]
    );
    assert!(absorbing > 0);

    // Stage's transition function returns first: Sort's still runs, and the
    // Step goes on.
    notify(
        &handle,
        "landed",
        json!({"firing": 2, "transition": "Stage",
               "produced": [{"arc": "parcel", "place": "Staging Area", "id": "9",
                             "label": parcel(8)}],
               "duration_ms": 0.5, "marking_stamp": 3, "running": false, "running_stamp": 0}),
    );
    for _ in 0..5 {
        update(&mut app);
        assert_eq!(
            phase(&app),
            FiringPhase::Running,
            "Sort's transition function still runs"
        );
        assert_eq!(followed(&app), [SORT, STAGE]);
    }
    assert_eq!(tokens_of(&mut app, STAGING), [token(9)]);

    notify(&handle, "landed", sort_landed(4, 1, 10, 1));
    for _ in 0..30 {
        update(&mut app);
        let now = phase(&app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        if now == FiringPhase::Ready {
            break;
        }
    }
    assert_eq!(
        &seen[3..],
        [FiringPhase::Settling, FiringPhase::Ready],
        "{seen:?}"
    );
    assert_eq!(read(&mut app, |view| view.counts().landed), 2);
    assert_eq!(tokens_of(&mut app, SORTING), [token(10)]);
    assert_eq!(mode(&app), RunMode::Idle);
    for _ in 0..10 {
        update(&mut app);
    }
    assert!(take_requests(&handle).is_empty(), "one Step, and no more");
}

/// What the canvas showed of a failure of the firing Repeat Fire follows.
struct FailureSeen {
    app: App,
    handle: ScriptedHandle,
    /// The stepper's phases, from the request on.
    phases: Vec<FirePhase>,
    /// Whether Sort was drawn failed in any frame from the failure until
    /// the Fire was over.
    flashed: bool,
    /// Where parcel 3's disc stood in each of those frames.
    path: Vec<Vec2>,
    /// Sort's centre, and parcel 3's slot in Receiving, the third.
    centre: Vec2,
    slot: Vec2,
}

/// Repeat Fire's firing of Sort, taking parcel 3 from the middle of
/// Receiving, its transition function on a thread, told `failed` of `kind`
/// once it is drawn running; and what the canvas showed until the Fire was
/// over.
fn fail_the_firing_repeat_fire_follows(kind: &str, error: &str) -> FailureSeen {
    let (mut app, handle) = live_python();
    pace(
        &mut app,
        Duration::from_millis(300),
        Duration::from_millis(100),
    );
    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    notify(&handle, "launched", sort_launched(1, 1, 3));
    respond(&handle, &id, launch_answer(&[1], 1));
    let mut phases = vec![FirePhase::Requested];
    run_until(&mut app, 30, &mut phases, |app| {
        fire_phase(app) == FirePhase::Running(SORT)
    });
    let centre = layout(&app)
        .position_of_transition(SORT)
        .expect("Sort is laid out")
        .to_bevy();
    let slot = layout(&app)
        .position_of_token(RECEIVING, 2)
        .expect("Receiving has a third slot")
        .to_bevy();

    notify(
        &handle,
        "failed",
        json!({"firing": 1, "transition": "Sort", "kind": kind, "error": error,
               "put_back": [{"arc": "parcel", "place": "Receiving", "id": "3"}],
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    let mut flashed = false;
    let mut path = Vec::new();
    run_until(&mut app, 30, &mut phases, |app| {
        flashed |= transition_state(app, SORT) == TransitionState::Failed;
        path.push(token_position(app, token(3)));
        fire_phase(app) == FirePhase::Ready
    });
    FailureSeen {
        app,
        handle,
        phases,
        flashed,
        path,
        centre,
        slot,
    }
}

/// The disc of a token put back is drawn travelling from its transition to
/// the slot it stood in: it starts away from the slot, passes through
/// points between, and ends in it.
#[track_caller]
fn assert_drawn_going_back(seen: &FailureSeen) {
    let path = &seen.path;
    let at = |point: Vec2, to: Vec2| point.distance(to) < 0.01;
    assert!(!at(path[0], seen.slot), "not put straight back: {path:?}");
    assert!(
        path[0].distance(seen.centre) < path[0].distance(seen.slot),
        "it sets off from Sort: {path:?}"
    );
    let between = path
        .iter()
        .filter(|point| !at(**point, seen.slot) && !at(**point, seen.centre))
        .count();
    assert!(between >= 2, "it travels: {path:?}");
    let last = *path.last().expect("drawn");
    assert!(at(last, seen.slot), "back where it stood: {path:?}");
}

/// A failed Fire flashes, its token taken from the middle of its place is
/// drawn going back to where it stood, and the failure stops Repeat Fire,
/// as it stops a running net: the net would choose the same firing again.
/// The transition function, the placement function and a function the net
/// is given failing are alike in this.
#[test]
fn a_failed_fire_flashes_puts_the_tokens_back_and_stops_repeat_fire() {
    for kind in ["transition_function", "placement_function", "net_function"] {
        let mut seen = fail_the_firing_repeat_fire_follows(kind, "boom");
        assert!(
            seen.phases.contains(&FirePhase::Settling(SORT)),
            "{kind}: {:?}",
            seen.phases
        );
        assert!(seen.flashed, "{kind}: the failure flashes");
        assert_drawn_going_back(&seen);
        assert_eq!(
            tokens_of(&mut seen.app, RECEIVING),
            (1..=7).map(token).collect::<Vec<_>>(),
            "{kind}: the tokens are back, where they stood"
        );
        for _ in 0..5 {
            update(&mut seen.app);
        }
        assert_eq!(
            mode(&seen.app),
            RunMode::Idle,
            "{kind}: the failure stopped it"
        );
        assert!(
            take_requests(&seen.handle).is_empty(),
            "{kind}: and no fire followed"
        );
    }
}

/// A firing cancelled, as a reset or a load made elsewhere tells it before
/// its `reloaded` (left out here, as it rebuilds the view), is no failure
/// of the net's own: nothing flashes, its token is drawn going back to
/// where it stood as a failure's is, and Repeat Fire goes on, sending the
/// next `fire` once the token is back.
#[test]
fn a_cancelled_firing_goes_back_unflashed_and_repeat_fire_goes_on() {
    let mut seen = fail_the_firing_repeat_fire_follows("cancelled", "cancelled by a reset");
    assert!(
        seen.phases.contains(&FirePhase::Settling(SORT)),
        "{:?}",
        seen.phases
    );
    assert!(!seen.flashed, "a cancelled firing does not flash");
    assert_drawn_going_back(&seen);
    assert_eq!(
        tokens_of(&mut seen.app, RECEIVING),
        (1..=7).map(token).collect::<Vec<_>>(),
        "the tokens are back, where they stood"
    );
    assert_eq!(mode(&seen.app), RunMode::RepeatFire, "not stopped");
    assert!(take_requests(&seen.handle).is_empty(), "not before Ready");
    update(&mut seen.app);
    one_request(&seen.handle, "fire");
    assert_eq!(fire_phase(&seen.app), FirePhase::Requested);
}

/// What the canvas showed of a failure told with its launch, from the
/// frame its token was in at its transition.
struct InThenBack {
    /// From that frame until the Fire was over.
    seen: FailureSeen,
    /// How many frames the token's disc was on its way in.
    going_in: usize,
    /// What the inspector kept of Sort's last failure in that frame.
    kept: Option<String>,
    /// The mode in that frame.
    mode: RunMode,
}

/// Repeat Fire's firing of Sort, taking parcel 3 from the middle of
/// Receiving, told `failed` of `kind` with its launch, ended within the
/// request as a transition function that fails at once does. While its disc
/// is on its way in, the parcel waits unseen at Sort to come back, Sort is
/// not drawn failed, the inspector keeps no failure and Repeat Fire is
/// still on.
fn fail_at_launch_the_firing_repeat_fire_follows(kind: &str, error: &str) -> InThenBack {
    let (mut app, handle) = live_python();
    pace(
        &mut app,
        Duration::from_millis(300),
        Duration::from_millis(50),
    );
    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    let centre = layout(&app)
        .position_of_transition(SORT)
        .expect("Sort is laid out")
        .to_bevy();
    let slot = layout(&app)
        .position_of_token(RECEIVING, 2)
        .expect("Receiving has a third slot")
        .to_bevy();
    let last_failure = |app: &App| {
        app.world()
            .resource::<FiringStats>()
            .last_failure(SORT)
            .map(str::to_string)
    };
    let waiting = |app: &App| {
        let entity = app.world().resource::<ViewIndex>().tokens[&token(3)];
        app.world()
            .get::<Tween>(entity)
            .is_some_and(|tween| tween.is_waiting() && tween.from == centre)
    };

    notify(&handle, "launched", sort_launched(1, 1, 3));
    notify(
        &handle,
        "failed",
        json!({"firing": 1, "transition": "Sort", "kind": kind, "error": error,
               "put_back": [{"arc": "parcel", "place": "Receiving", "id": "3"}],
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    respond(
        &handle,
        &id,
        json!({"firings": [{"firing": 1, "transition": "Sort", "status": "failed",
                            "kind": kind, "error": error}],
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    let mut phases = vec![FirePhase::Requested];
    update(&mut app);
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=7).map(token).collect::<Vec<_>>(),
        "the parcel is back in the mirror at once"
    );
    let mut going_in = 0;
    loop {
        let mut discs = app.world_mut().query::<(&Departing, &Tween)>();
        let Some((departing, tween)) = discs.iter(app.world()).next() else {
            break;
        };
        assert_eq!(
            (departing.token, departing.transition, tween.to),
            (token(3), SORT, centre),
            "on its way in to Sort, frame {going_in}"
        );
        assert_ne!(
            transition_state(&mut app, SORT),
            TransitionState::Failed,
            "no flash before it is in, frame {going_in}"
        );
        assert_eq!(last_failure(&app), None, "frame {going_in}");
        assert_eq!(mode(&app), RunMode::RepeatFire, "frame {going_in}");
        assert!(waiting(&app), "the parcel waits at Sort, frame {going_in}");
        run_until(&mut app, 1, &mut phases, |_| true);
        going_in += 1;
        assert!(going_in < 20, "the parcel gets in");
    }
    let kept = last_failure(&app);
    let in_mode = mode(&app);
    let mut flashed = transition_state(&mut app, SORT) == TransitionState::Failed;
    assert!(!waiting(&app), "the parcel comes back out");
    let mut path = vec![token_position(&app, token(3))];
    run_until(&mut app, 30, &mut phases, |app| {
        flashed |= transition_state(app, SORT) == TransitionState::Failed;
        path.push(token_position(app, token(3)));
        fire_phase(app) == FirePhase::Ready
    });
    let seen = FailureSeen {
        app,
        handle,
        phases,
        flashed,
        path,
        centre,
        slot,
    };
    InThenBack {
        seen,
        going_in,
        kept,
        mode: in_mode,
    }
}

/// A Fire whose transition function fails at once, while its token is still
/// on its way in, is drawn in, then back: the token goes on in to Sort, and
/// only once it is in does Sort flash, the inspector keep the failure and
/// Repeat Fire stop; then the token travels back to where it stood.
#[test]
fn a_fire_failing_at_once_is_drawn_in_then_back_and_marked_once_its_token_is_in() {
    let InThenBack {
        mut seen,
        going_in,
        kept,
        mode: in_mode,
    } = fail_at_launch_the_firing_repeat_fire_follows("transition_function", "boom");
    assert!(going_in >= 4, "it took its move to get in: {going_in}");
    assert!(seen.flashed, "in: Sort flashes");
    assert_eq!(kept.as_deref(), Some("boom"), "the inspector keeps it then");
    assert_eq!(in_mode, RunMode::Idle, "and Repeat Fire stops then");
    assert_drawn_going_back(&seen);
    assert_eq!(mode(&seen.app), RunMode::Idle);
    for _ in 0..5 {
        update(&mut seen.app);
    }
    assert!(
        take_requests(&seen.handle).is_empty(),
        "and no fire followed"
    );
}

/// A firing cancelled while its token is still on its way in is drawn in,
/// then back, as a failure is, and nothing flashes, the inspector keeps
/// nothing and Repeat Fire goes on once the token is back.
#[test]
fn a_firing_cancelled_at_once_is_drawn_in_then_back_unflashed() {
    let InThenBack {
        mut seen,
        going_in,
        kept,
        mode: in_mode,
    } = fail_at_launch_the_firing_repeat_fire_follows("cancelled", "cancelled by a reset");
    assert!(going_in >= 4, "it took its move to get in: {going_in}");
    assert!(!seen.flashed, "a cancelled firing does not flash");
    assert_eq!(kept, None, "and is no failure to keep");
    assert_eq!(in_mode, RunMode::RepeatFire);
    assert_drawn_going_back(&seen);
    assert_eq!(mode(&seen.app), RunMode::RepeatFire, "not stopped");
    assert!(take_requests(&seen.handle).is_empty(), "not before Ready");
    update(&mut seen.app);
    one_request(&seen.handle, "fire");
}

/// A move in of 300 ms and a transition function that fails 100 ms into it:
/// the token keeps its own move and reaches Sort when that move ends, Sort
/// flashes in that frame and not before, and the token then travels back.
#[test]
fn a_failure_told_part_way_through_the_move_in_shows_when_the_move_ends() {
    let (mut app, handle) = live_python();
    pace(
        &mut app,
        Duration::from_millis(300),
        Duration::from_millis(50),
    );
    request_fire(&mut app);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    notify(&handle, "launched", sort_launched(1, 1, 3));
    respond(&handle, &id, launch_answer(&[1], 1));
    let move_in = |app: &mut App| {
        let mut discs = app.world_mut().query::<(&Departing, &Tween)>();
        discs.iter(app.world()).next().map(|(_, tween)| *tween)
    };
    update(&mut app);
    update(&mut app);
    let before = move_in(&mut app).expect("on its way in");
    assert_eq!(before.elapsed, Duration::from_millis(100));

    notify(
        &handle,
        "failed",
        json!({"firing": 1, "transition": "Sort", "kind": "transition_function", "error": "boom",
               "put_back": [{"arc": "parcel", "place": "Receiving", "id": "3"}],
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    let mut frames = 0;
    while let Some(tween) = {
        update(&mut app);
        move_in(&mut app)
    } {
        frames += 1;
        assert_eq!(
            (tween.points().collect::<Vec<_>>(), tween.duration),
            (before.points().collect(), before.duration),
            "its own move goes on"
        );
        assert_ne!(
            transition_state(&mut app, SORT),
            TransitionState::Failed,
            "not before it is in, frame {frames}"
        );
    }
    assert_eq!(frames, 3, "in as its move ends, 300 ms after the launch");
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Failed);
    let centre = layout(&app)
        .position_of_transition(SORT)
        .expect("Sort is laid out")
        .to_bevy();
    let entity = app.world().resource::<ViewIndex>().tokens[&token(3)];
    let back = *app.world().get::<Tween>(entity).expect("its way back");
    assert_eq!(back.from, centre, "back out of Sort");
    assert!(!back.is_waiting(), "from now");
}

#[test]
fn an_error_answering_fire_goes_idle() {
    let (mut app, handle) = live_python();
    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    respond_error(&handle, &id, "not_loaded", "no net is loaded");
    update(&mut app);
    assert_eq!(fire_phase(&app), FirePhase::Ready);
    assert_eq!(mode(&app), RunMode::Idle);
    for _ in 0..5 {
        update(&mut app);
    }
    assert!(take_requests(&handle).is_empty());
}

/// What a key that failed is named by, beside `code: "key_failed"`.
fn failed_key() -> Value {
    json!({"key": "zone", "place": "Receiving", "token": "3"})
}

/// Answers `id` with an error of `code`, a key's failure with its `data`.
fn respond_failed(handle: &ScriptedHandle, id: &str, code: &str) {
    let mut error = json!({"code": code, "message": "it went wrong after the launch"});
    if code == "key_failed" {
        error["data"] = failed_key();
    }
    handle.push(json!({"id": id, "error": error}).to_string());
}

/// An answer that is an error may come after what was asked was done
/// (protocol §3): a key that failed, the net's own code after a launch, or
/// anything else after the change. The stepper follows the firing the lines
/// told to its landing, though the answer names none, and Repeat Fire stops;
/// after a refusal, which launched nothing, a firing told meanwhile is
/// another viewer's, and is not followed.
#[test]
fn a_firing_launched_before_an_error_is_followed_to_its_landing() {
    for code in [
        "key_failed",
        "net_function_failed",
        "internal",
        "not_enabled",
    ] {
        let follows = code != "not_enabled";
        let (mut app, handle) = live_python();
        pace(&mut app, Duration::from_secs(1), Duration::from_millis(100));
        set_mode(&mut app, RunMode::RepeatFire);
        update(&mut app);
        let (id, _) = one_request(&handle, "fire");
        notify(&handle, "launched", sort_launched(1, 1, 1));
        respond_failed(&handle, &id, code);
        update(&mut app);
        assert_eq!(mode(&app), RunMode::Idle, "{code}");
        update(&mut app);
        update(&mut app);
        let expected = if follows {
            FirePhase::Absorbing(SORT)
        } else {
            FirePhase::Ready
        };
        assert_eq!(fire_phase(&app), expected, "{code}");
        notify(&handle, "landed", sort_landed(2, 1, 8, 1));
        let mut seen = Vec::new();
        run_until(&mut app, 60, &mut seen, |app| {
            fire_phase(app) == FirePhase::Ready
        });
        assert_eq!(
            seen.contains(&FirePhase::Settling(SORT)),
            follows,
            "{code}: {seen:?}"
        );
        assert_eq!(mode(&app), RunMode::Idle, "{code}");
        assert!(take_requests(&handle).is_empty(), "{code}: nothing more");
    }
}

/// An error after which nothing was told launched leaves the controls free.
#[test]
fn an_error_with_no_launch_told_leaves_the_stepper_ready() {
    let (mut app, handle) = live_python();
    request_step(&mut app);
    update(&mut app);
    let (id, _) = one_request(&handle, "step");
    respond_failed(&handle, &id, "net_function_failed");
    let mut seen = Vec::new();
    run_until(&mut app, 4, &mut seen, |app| {
        fire_phase(app) == FirePhase::Ready
    });
    request_fire(&mut app);
    update(&mut app);
    one_request(&handle, "fire");
}

/// A `start` answered with an error after it was made leaves the net
/// running: Activate stays on until the stop, which a run may put after
/// answers and lines of its own, each saying `running: true`.
#[test]
fn a_start_that_failed_and_left_the_net_running_keeps_activate_until_the_stop() {
    let (mut app, handle) = live_python();
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let (id, _) = one_request(&handle, "start");
    let mut launched = sort_launched(1, 1, 1);
    launched["running"] = json!(true);
    launched["running_stamp"] = json!(1);
    notify(&handle, "launched", launched);
    respond_failed(&handle, &id, "internal");
    update(&mut app);
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Activate, "the net runs");
    let mut landed = sort_landed(2, 1, 8, 1);
    landed["running"] = json!(true);
    landed["running_stamp"] = json!(1);
    notify(&handle, "landed", landed);
    update(&mut app);
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Activate, "before the stop");
    notify(
        &handle,
        "execution_stopped",
        json!({"reason": "key_failed", "error_type": "KeyRefused", "message": "no zone",
               "data": failed_key(), "marking_stamp": 2, "running": false, "running_stamp": 2}),
    );
    update(&mut app);
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Idle);
    assert!(take_requests(&handle).is_empty(), "nothing to stop");
}

#[test]
fn a_step_before_the_connection_is_live_sends_nothing() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    update(&mut app);
    one_request(&handle, "describe");
    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    assert!(take_requests(&handle).is_empty());
    assert_eq!(mode(&app), RunMode::Idle);
    assert_eq!(fire_phase(&app), FirePhase::Ready);
}

// ----- the thread limit ----------------------------------------------------------------

/// The conformance net on a thread limit of one, Stage's transition
/// function taking half of one (`per_thread` 2, auto-concurrency 2), read
/// as Sort fired twice and Stage launched on both parcels (firings 3 and
/// 4): Stage's two calls fill the thread, and Sort, firable, waits for a
/// thread.
fn sort_waiting_for_a_thread() -> Value {
    let counts = |launched: u64, landed: u64| json!({"reserved": launched, "launched": launched, "landed": landed, "failed": 0});
    let mut state = python_state_with(1, 6, 3..=7, 5);
    let stage = &mut state["topology"]["transitions"][1];
    stage["per_thread"] = json!(2);
    stage["auto_concurrency"] = json!(2);
    state["transitions"]["Sort"]["waiting_for_thread"] = json!(true);
    state["transitions"]["Sort"]["counts"] = counts(2, 2);
    state["transitions"]["Stage"] = json!({
        "switched_on": true, "enabled": false,
        "reserved": [], "between_tries": [], "in_flight": [{"firing": 3, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": []},
                      {"firing": 4, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": []}],
        "enabling_degree": 0,
        "waiting_for_free_token": false, "firable": false, "waiting_for_thread": false,
        "counts": counts(2, 0)});
    state["progress"] = json!({"counts": counts(4, 2), "last_landed": "Sort",
                               "last_progress_at": "2026-12-08T10:00:00Z"});
    state["threads"] = json!({"limit": 1, "in_use": [[2, 2]]});
    state
}

/// An `enabled` at `version` with `transitions`' entries and the thread
/// limit of one with `in_use` in use.
fn enabled_with(version: u64, transitions: Value, in_use: Value) -> Value {
    json!({"transitions": transitions, "threads": {"limit": 1, "in_use": in_use},
           "marking_stamp": version, "running": false, "running_stamp": 0})
}

/// An `enabled` entry: enabled at degree 1 and firable, waiting for a
/// thread or not; or neither.
fn entry(firable: bool, waiting_for_thread: bool) -> Value {
    json!({"enabling_degree": u32::from(firable), "waiting_for_free_token": false,
           "firable": firable, "waiting_for_thread": waiting_for_thread})
}

/// Stage's landing of `firing`: parcel `from` into Staging Area as `made`.
fn stage_landed(version: u64, firing: u64, made: u64, from: u64) -> Value {
    json!({"firing": firing, "transition": "Stage",
           "produced": [{"arc": "parcel", "place": "Staging Area", "id": made.to_string(),
                         "label": parcel(from)}],
           "duration_ms": 0.5, "marking_stamp": version, "running": false, "running_stamp": 0})
}

/// A transition the wire says waits for a thread, first in the state and
/// then by an `enabled` entry, is drawn waiting, waiting for a thread and
/// not for a token, while firable. The thread limit and the threads in use
/// are read from the state's `threads` and from each `enabled` that carries
/// them, one whose `transitions` is empty among them.
#[test]
fn a_transition_waiting_for_a_thread_is_drawn_waiting_and_the_thread_limit_is_read() {
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    connect(
        &mut app,
        &handle,
        python_describe(),
        python_load(1),
        sort_waiting_for_a_thread(),
    );
    let threads = |app: &mut App| read(app, |view| view.thread_limit());
    let waits = |app: &mut App| {
        read(app, |view| {
            (
                view.is_waiting_for_thread(SORT),
                view.is_waiting_for_free_token(SORT),
            )
        })
    };

    // The state says Sort waits for a thread.
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Waiting);
    assert_eq!(waits(&mut app), (true, false), "for a thread, not a token");
    assert_eq!(read(&mut app, |view| view.firable()), [SORT]);
    assert_eq!(threads(&mut app), Some(ThreadLimit::new(1, vec![(2, 2)])));

    // One of Stage's calls returns: half the thread is free, which Sort's
    // function does not fit. No entry changed, so `transitions` is empty.
    notify(&handle, "landed", stage_landed(7, 3, 10, 1));
    notify(
        &handle,
        "enabled",
        enabled_with(7, json!({}), json!([[2, 1]])),
    );
    update(&mut app);
    assert_eq!(threads(&mut app), Some(ThreadLimit::new(1, vec![(2, 1)])));
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Waiting);
    assert_eq!(waits(&mut app), (true, false));

    // The other returns: the thread is free, and Sort no longer waits.
    notify(&handle, "landed", stage_landed(8, 4, 11, 2));
    notify(
        &handle,
        "enabled",
        enabled_with(
            8,
            json!({"Sort": entry(true, false), "Dispatch Truck": entry(true, false)}),
            json!([]),
        ),
    );
    update(&mut app);
    assert_eq!(threads(&mut app), Some(ThreadLimit::new(1, Vec::new())));
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Enabled);
    assert_eq!(waits(&mut app), (false, false));

    // Another viewer launches Dispatch Truck, whose transition function
    // takes the thread: an `enabled` entry says Sort waits again.
    notify(
        &handle,
        "launched",
        json!({"firing": 5, "transition": "Dispatch Truck",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcels", "place": "Staging Area", "id": "10", "does": "take"},
                          {"arc": "parcels", "place": "Staging Area", "id": "11", "does": "take"}],
               "marking_stamp": 9, "running": false, "running_stamp": 0}),
    );
    notify(
        &handle,
        "enabled",
        enabled_with(
            9,
            json!({"Sort": entry(true, true), "Dispatch Truck": entry(false, false)}),
            json!([[1, 1]]),
        ),
    );
    update(&mut app);
    assert_eq!(threads(&mut app), Some(ThreadLimit::new(1, vec![(1, 1)])));
    assert_eq!(transition_state(&mut app, SORT), TransitionState::Waiting);
    assert_eq!(waits(&mut app), (true, false));
    assert_eq!(
        transition_state(&mut app, DISPATCH_TRUCK),
        TransitionState::Running
    );
}

// ----- a control that fires ----------------------------------------------------------

/// Presses the button `control` through `NetEvents::press`, as the legend
/// does, and the request it sent.
#[track_caller]
fn press(app: &mut App, handle: &ScriptedHandle, control: &'static str) -> (String, Value) {
    let at_once = app
        .world_mut()
        .run_system_once(move |mut net: NetEvents| net.press(control, ControlValue::None))
        .expect("the press runs");
    assert_eq!(at_once, None, "a remote net answers later");
    one_request(handle, "press")
}

/// The answers to presses come since the last call, as `(control, status,
/// reason)`.
fn press_answers(app: &mut App) -> Vec<(String, PressStatus, Option<String>)> {
    app.world_mut()
        .run_system_once(|mut net: NetEvents| net.press_answers())
        .expect("the answers are read")
        .into_iter()
        .map(|answer: PressAnswer| (answer.control, answer.status, answer.reason))
        .collect()
}

/// A press of a control that fires is a `fire` of its transition (protocol
/// §6.6), answered at the launch: `pressed`, naming the firing, whose
/// launch is told before the answer. One that cannot launch is refused
/// with the reason's code and the net's words, `not_enabled` here, never
/// answered `nothing`: the error's message is what the status line says
/// after the control's label. Neither moves the stepper.
#[test]
fn a_press_of_a_control_that_fires_is_answered_at_launch_or_refused_with_the_reason() {
    let mut state = python_state(1);
    state["topology"]["controls"] = json!([{"name": "sort", "label": "Sort one",
                                            "kind": "button", "node": "Sort",
                                            "action": "fire"}]);
    let (mut app, handle) = scripted(Some("parcel-distribution"));
    connect(&mut app, &handle, python_describe(), python_load(1), state);
    let controls = read(&mut app, |view| view.controls());
    let declared: Vec<(&str, &str, Option<Action>)> = controls
        .iter()
        .map(|control| {
            (
                control.name.as_str(),
                control.label.as_str(),
                control.action,
            )
        })
        .collect();
    assert_eq!(declared, [("sort", "Sort one", Some(Action::Fire))]);

    let (id, params) = press(&mut app, &handle, "sort");
    assert_eq!(params, json!({"control": "sort"}), "a button has no value");
    notify(&handle, "launched", sort_launched(1, 1, 1));
    respond(
        &handle,
        &id,
        json!({"status": "pressed", "firings": [{"firing": 1, "transition": "Sort"}],
               "running": false, "running_stamp": 0,
               "marking_stamp": 1}),
    );
    update(&mut app);
    assert_eq!(
        press_answers(&mut app),
        [("sort".to_string(), PressStatus::Pressed, None)]
    );
    assert!(read(&mut app, |view| view.is_in_flight(SORT)));
    assert_eq!(
        fire_phase(&app),
        FirePhase::Ready,
        "no Fire of the stepper's"
    );

    // Pressed again while firing 1 is in flight, which reaches Sort's
    // auto-concurrency.
    let (id, _) = press(&mut app, &handle, "sort");
    let words = "transition \"Sort\" is not enabled: its auto-concurrency, 1, is reached";
    respond_error(&handle, &id, "not_enabled", words);
    update(&mut app);
    assert_eq!(
        press_answers(&mut app),
        [(
            "sort".to_string(),
            PressStatus::Error("not_enabled".into()),
            Some(words.to_string())
        )]
    );
    assert_eq!(fire_phase(&app), FirePhase::Ready);
    assert_eq!(mode(&app), RunMode::Idle);
}

// ----- Read-only ---------------------------------------------------------------------

#[test]
fn a_read_only_remote_net_sends_no_firing_request_whatever_asks() {
    let (mut app, handle) = live_python();
    *app.world_mut().resource_mut::<ViewMode>() = ViewMode::ReadOnly;
    for run_mode in [RunMode::RepeatFire, RunMode::Activate, RunMode::Idle] {
        set_mode(&mut app, run_mode);
        request_fire(&mut app);
        app.world_mut().write_message(ResetNet);
        update(&mut app);
        request_step(&mut app);
        update(&mut app);
    }
    let methods: Vec<String> = take_requests(&handle)
        .into_iter()
        .map(|(_, method, _)| method)
        .collect();
    for sent in ["fire", "step", "start", "stop", "reset"] {
        assert!(!methods.iter().any(|m| m == sent), "sent `{sent}`");
    }
    assert_eq!(fire_phase(&app), FirePhase::Ready);

    // Interactive again: nothing from the read-only time fires now, and a
    // Fire and then a Step go.
    *app.world_mut().resource_mut::<ViewMode>() = ViewMode::Interactive;
    set_mode(&mut app, RunMode::Idle);
    update(&mut app);
    update(&mut app);
    assert!(take_requests(&handle).is_empty());
    request_fire(&mut app);
    update(&mut app);
    let (id, _) = one_request(&handle, "fire");
    respond(&handle, &id, launch_answer(&[], 0));
    update(&mut app);
    assert_eq!(fire_phase(&app), FirePhase::Ready);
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
        ("fire", json!({})),
        ("step", json!({})),
        ("start", json!({})),
        ("stop", json!({})),
        ("reset", json!({})),
        ("inject", json!({"place": "Receiving", "token": "p9"})),
        ("switch_on", json!({"transition": "Sort"})),
        ("switch_off", json!({"transition": "Sort"})),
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
    // Each start and each end of a run changes `running` once.
    let started = |stamp: u64| json!({"status": "started", "marking_stamp": 0, "running": true, "running_stamp": stamp});
    let stopped = |stamp: u64| json!({"status": "stopped", "marking_stamp": 0, "running": false, "running_stamp": stamp});

    // The process runs to quiescence and stops on its own.
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let (id, params) = one_request(&handle, "start");
    assert_eq!(params, json!({}));
    respond(&handle, &id, started(1));
    notify(
        &handle,
        "execution_stopped",
        json!({"reason": "no_enabled_transitions", "marking_stamp": 0, "running": false, "running_stamp": 2}),
    );
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Idle);
    update(&mut app);
    assert!(take_requests(&handle).is_empty(), "nothing to stop");

    // Leaving the mode by hand stops it.
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let (id, _) = one_request(&handle, "start");
    respond(&handle, &id, started(3));
    set_mode(&mut app, RunMode::Idle);
    update(&mut app);
    let (id, _) = one_request(&handle, "stop");
    respond(&handle, &id, stopped(4));
    update(&mut app);

    // A "24/7" net idles and keeps running.
    set_mode(&mut app, RunMode::Activate);
    update(&mut app);
    let (id, _) = one_request(&handle, "start");
    respond(&handle, &id, started(5));
    notify(
        &handle,
        "idle",
        json!({"idle_since": "2026-10-04T10:00:00Z", "marking_stamp": 0,
               "running": true, "running_stamp": 5}),
    );
    update(&mut app);
    update(&mut app);
    assert_eq!(mode(&app), RunMode::Activate);
    assert!(remote(&app).running());
    set_mode(&mut app, RunMode::Idle);
    update(&mut app);
    let (id, _) = one_request(&handle, "stop");
    respond(&handle, &id, stopped(6));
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

    sort_fires(&handle, 1, 1, 1, 8);
    set_mode(&mut app, RunMode::RepeatFire);
    update(&mut app);
    let (fire, _) = one_request(&handle, "fire");
    assert_eq!(fire_phase(&app), FirePhase::Requested);

    app.world_mut().write_message(ResetNet);
    update(&mut app);
    let (id, params) = one_request(&handle, "reset");
    assert_eq!(params, json!({}));
    assert_eq!(mode(&app), RunMode::Idle);
    assert_eq!(fire_phase(&app), FirePhase::Ready);

    // The runner read the `fire` first: answered at the launch, whose
    // firing the `reset` then cancels before it reloads the net.
    notify(&handle, "launched", sort_launched(3, 2, 2));
    respond(&handle, &fire, launch_answer(&[2], 3));
    notify(
        &handle,
        "failed",
        json!({"firing": 2, "transition": "Sort", "kind": "cancelled",
               "error": "cancelled by a reset",
               "put_back": [{"arc": "parcel", "place": "Receiving", "id": "2"}],
               "marking_stamp": 4, "running": false, "running_stamp": 0}),
    );
    notify(
        &handle,
        "reloaded",
        json!({"generation": 2, "reason": "reset", "marking_stamp": 0, "running": false, "running_stamp": 0}),
    );
    respond(
        &handle,
        &id,
        json!({"status": "reset", "generation": 2, "marking_stamp": 0, "running": false, "running_stamp": 0}),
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
        (1..=7).map(token).collect::<Vec<_>>()
    );
    assert!(tokens_of(&mut app, SORTING).is_empty());
    assert_eq!(fire_phase(&app), FirePhase::Ready);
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
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 7);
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
               "marking_stamp": 0, "running": false, "running_stamp": 0, "kind": "json", "value": value}),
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
        json!({"generation": 2, "reason": "reset", "marking_stamp": 0, "running": false, "running_stamp": 0}),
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
               "marking_stamp": 0, "running": false, "running_stamp": 0, "kind": "text", "text": "Parcel(id=1, deferrals=0)"}),
    );
    update(&mut app);
    assert_eq!(
        remote(&app).token_value(token(1)),
        Some(&TokenValue::Text("Parcel(id=1, deferrals=0)".into()))
    );
}

/// A `mutated` of the selected token: the value read before it is
/// forgotten in the frame it is heard, and the selection reads the token
/// again, so the inspector never shows the old value as current.
#[test]
fn the_selected_tokens_value_is_read_again_after_it_is_changed_in_place() {
    let (mut app, handle) = live_python();
    *app.world_mut().resource_mut::<Selection>() = Selection::Token {
        place: RECEIVING,
        token: token(1),
    };
    let parcel = |deferrals: u64| {
        json!({"id": "1", "place": "Receiving", "type_name": "Parcel",
               "marking_stamp": 0, "running": false, "running_stamp": 0, "kind": "json",
               "value": {"id": 1, "deferrals": deferrals}})
    };
    update(&mut app);
    let (id, _) = one_request(&handle, "get_token");
    respond(&handle, &id, parcel(0));
    update(&mut app);
    assert_eq!(
        remote(&app).token_value(token(1)),
        Some(&TokenValue::Json(json!({"id": 1, "deferrals": 0})))
    );

    // A caller defers parcel 1, replacing it in place.
    notify(
        &handle,
        "mutated",
        json!({"place": "Receiving", "id": "1", "label": "Parcel(id=1, deferrals=1)",
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert_eq!(
        remote(&app).token_value(token(1)),
        None,
        "the value from before the change is not kept"
    );
    let (id, params) = one_request(&handle, "get_token");
    assert_eq!(params, json!({"id": "1"}), "asked again");
    respond(&handle, &id, parcel(1));
    update(&mut app);
    assert_eq!(
        remote(&app).token_value(token(1)),
        Some(&TokenValue::Json(json!({"id": 1, "deferrals": 1})))
    );
    assert!(take_requests(&handle).is_empty(), "asked once");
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
        json!({"reserved": 0, "in_flight": 0, "between_tries": 0, "abandoned": 0, "marking_stamp": 0,
               "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    let after_heartbeat = revision(&app);
    assert!(after_heartbeat > before, "a heartbeat");
    let beat = remote(&app).heartbeat().expect("kept");
    assert_eq!(
        (beat.in_flight, beat.abandoned, &beat.longest),
        (0, 0, &None)
    );

    sort_fires(&handle, 1, 1, 1, 8);
    update(&mut app);
    assert_eq!(revision(&app), after_heartbeat, "not a firing");

    remote_mut(&mut app).fetch_token(token(8));
    let (id, _) = one_request(&handle, "get_token");
    respond(
        &handle,
        &id,
        json!({"id": "8", "place": "Sorting", "type_name": "Parcel",
               "marking_stamp": 0, "running": false, "running_stamp": 0, "kind": "json",
               "value": {"id": 1}}),
    );
    update(&mut app);
    let after_value = revision(&app);
    assert!(after_value > after_heartbeat, "a token value");

    notify(
        &handle,
        "reloaded",
        json!({"generation": 1, "reason": "resync", "marking_stamp": 2,
               "running": false, "running_stamp": 0}),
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

/// The conformance net's end: all seven parcels dispatched.
fn assert_finished(app: &mut App) {
    assert_eq!(read(app, |view| view.count(DISPATCHED)), 7);
    for place in [RECEIVING, SORTING, STAGING] {
        assert!(tokens_of(app, place).is_empty(), "{place:?} is empty");
    }
    let landed = app
        .world()
        .resource::<Seen>()
        .0
        .iter()
        .filter(|event| matches!(event, Event::Landed { .. }))
        .count() as u64;
    assert_eq!(read(app, |view| view.counts().landed), landed);
}

#[test]
fn repeat_fire_runs_the_rust_runner_to_the_end_and_reset_starts_again() {
    let (mut app, methods) = live_recorded_rust();
    set_mode(&mut app, RunMode::RepeatFire);
    let mut seen = Vec::new();
    run_until(&mut app, 1000, &mut seen, |app| mode(app) == RunMode::Idle);
    assert_finished(&mut app);
    assert_eq!(fire_phase(&app), FirePhase::Ready);
    let fired = read(&mut app, |view| view.counts().landed) as usize;
    assert_eq!(
        sent(&methods, "fire"),
        fired + 1,
        "one fire per firing and one that found nothing"
    );
    assert_eq!(sent(&methods, "step"), 0, "Repeat Fire never steps");
    assert_eq!(
        seen.iter()
            .filter(|p| matches!(p, FirePhase::Absorbing(_)))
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
    assert_eq!(app.world().resource::<ViewIndex>().tokens.len(), 7);
    assert_eq!(tokens_of(&mut app, RECEIVING).len(), 7);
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

// ----- what the wire tells of a firing -------------------------------------------

/// A heartbeat whose counts disagree with the mirror's, written at its
/// version, of a net with no net inside it, has the state read again; one
/// that agrees reads nothing.
#[test]
fn a_heartbeat_that_disagrees_with_the_mirror_reads_the_state_again() {
    let (mut app, handle) = live_python();
    take_requests(&handle);
    notify(
        &handle,
        "heartbeat",
        json!({"reserved": 0, "in_flight": 0, "between_tries": 0, "abandoned": 0, "marking_stamp": 0,
               "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    assert!(take_requests(&handle).is_empty(), "it agrees");
    notify(
        &handle,
        "heartbeat",
        json!({"reserved": 0, "in_flight": 1, "between_tries": 0, "abandoned": 0,
               "longest": {"firing": 1, "transition": "Sort",
                           "launched_at": "2026-12-08T10:00:00.000Z"},
               "marking_stamp": 0, "running": false, "running_stamp": 0}),
    );
    update(&mut app);
    let (_, params) = one_request(&handle, "get_state");
    assert_eq!(params.get("nested_id"), None, "the loaded net's");
}

/// A change the net refused is noted `refused`; one answered with an error
/// after which it stands, or may, is noted `failed` (protocol §3).
#[test]
fn a_change_refused_and_one_that_failed_after_it_are_noted_apart() {
    let (mut app, handle) = live_python();
    take_requests(&handle);
    let mut note = |method: &str, params: Value, code: &str| {
        remote_mut(&mut app).request(method, params).expect("sent");
        let (id, _) = one_request(&handle, method);
        respond_failed(&handle, &id, code);
        update(&mut app);
        remote(&app).log().last().map(str::to_string)
    };
    let words = "it went wrong after the launch";
    for (code, became) in [
        ("key_failed", "failed"),
        ("net_function_failed", "failed"),
        ("internal", "failed"),
        ("held_by_firing", "refused"),
        ("thread_unavailable", "refused"),
    ] {
        assert_eq!(
            note("inject", json!({"place": "Receiving", "token": 4}), code),
            Some(format!("`inject` {became}: {code}: {words}")),
        );
    }
    // A request that waited for its firings may be answered so after they
    // launched, a later try refused a thread or an executor (protocol §6.3).
    for code in ["thread_unavailable", "no_spawner"] {
        assert_eq!(
            note("launch", json!({"transition": "Sort", "wait": true}), code),
            Some(format!("`launch` failed: {code}: {words}")),
        );
    }
}

/// A reset's lines before its `reloaded` may be more than a `failed`
/// (protocol §6.3): the switch of a transition whose firing it ended, an
/// `enabled` and a key's failure, all of a net at rest; and a due try may be
/// told after a run has stopped. Neither upsets what is drawn.
#[test]
fn what_comes_before_a_reload_and_after_a_stop_is_read_as_any_line() {
    let (mut app, handle) = live_python();
    let at = |mut params: Value, stamp: u64, running: bool, running_stamp: u64| {
        params["marking_stamp"] = json!(stamp);
        params["running"] = json!(running);
        params["running_stamp"] = json!(running_stamp);
        params
    };
    let mut launched = sort_launched(1, 1, 1);
    launched["running"] = json!(true);
    launched["running_stamp"] = json!(1);
    notify(&handle, "launched", launched);
    let tried = json!({"firing": 1, "transition": "Sort", "try_number": 1,
                       "kind": "transition_function", "error": "no zone",
                       "next_try_at": "2026-12-08T10:00:01.000Z"});
    notify(&handle, "try_failed", at(tried, 2, true, 1));
    let stop = json!({"reason": "until_reached"});
    notify(&handle, "execution_stopped", at(stop, 2, false, 2));
    let again = json!({"firing": 1, "transition": "Sort", "try_number": 2,
                       "launched_at": "2026-12-08T10:00:01.000Z"});
    notify(&handle, "try_launched", at(again, 3, false, 2));
    update(&mut app);
    assert!(!remote(&app).running());
    assert!(
        read(&mut app, |view| view.is_in_flight(SORT)),
        "a due try launches once the run has stopped"
    );

    let ended = json!({"firing": 1, "transition": "Sort", "kind": "timed_out", "error": "too slow",
                       "put_back": [{"arc": "parcel", "place": "Receiving", "id": "1"}]});
    notify(&handle, "failed", at(ended, 4, false, 2));
    let switched = json!({"transition": "Sort", "switched_on": false});
    notify(&handle, "switched", at(switched, 5, false, 2));
    let idle = json!({"enabling_degree": 0, "waiting_for_free_token": false, "firable": false,
                      "waiting_for_thread": false});
    let enabled = json!({"transitions": {"Sort": idle}});
    notify(&handle, "enabled", at(enabled, 5, false, 2));
    let key = json!({"data": failed_key(), "error_type": "KeyRefused", "message": "no zone"});
    notify(&handle, "key_failed", at(key, 5, false, 2));
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live, "no gap");
    assert!(!read(&mut app, |view| view.is_switched_on(SORT)));
    take_requests(&handle);
    let reloaded = json!({"generation": 2, "reason": "reset"});
    notify(&handle, "reloaded", at(reloaded, 5, false, 2));
    update(&mut app);
    let (id, _) = one_request(&handle, "get_state");
    let mut state = python_state(2);
    state["marking_stamp"] = json!(5);
    state["running_stamp"] = json!(2);
    respond(&handle, &id, state);
    update(&mut app);
    assert_eq!(phase(&app), Phase::Live);
    assert!(read(&mut app, |view| view.is_switched_on(SORT)));
}

/// A change refused because a firing holds the net it was addressed into
/// (`held_by_firing`) keeps the runner's words in the connection's notes,
/// where a program that sent it reads them.
#[test]
fn an_inject_refused_as_held_by_a_firing_keeps_the_runners_words() {
    let (mut app, handle) = live_python();
    take_requests(&handle);
    remote_mut(&mut app)
        .request(
            "inject",
            json!({"place": "In", "token": 4, "nested_id": "5"}),
        )
        .expect("sent");
    let (id, _) = one_request(&handle, "inject");
    let words = "an inject into the net with nested_id 5 is refused: firing 1 of \"Watch\" \
                 holds it; the change can be made once it has landed";
    respond_error(&handle, &id, "held_by_firing", words);
    update(&mut app);
    let notes: Vec<&str> = remote(&app).log().collect();
    assert_eq!(
        notes,
        [format!("`inject` refused: held_by_firing: {words}").as_str()]
    );
}
