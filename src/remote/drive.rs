//! Driving a remote net from the controls: the counterparts of the systems
//! in `run.rs` and `reset.rs`, which ask the net process to do what those
//! do to a net in process (DESIGN §5).
//!
//! - Activate sends `start` on entering the mode and `stop` on leaving it,
//!   and the mode goes idle when the net process stops on its own.
//! - Fire and Repeat Fire send `fire`, and Step sends `step`, and move the
//!   same [`Stepper`] through the same phases as the local machine,
//!   learning from the answer which firings the net process launched and
//!   from the [`PetritypeEvent`]s the mirror emitted when each landed, so
//!   the same animation plays.
//! - Reset sends `reset`; the `reloaded` and the `get_state` that follow
//!   rebuild the view.
//! - A selected token's full value is fetched with `get_token`.
//!
//! Each runs only when a [`RemoteNet`] is present, as the local ones run
//! only when a `NetRes` is.

use bevy::prelude::*;
use petritype::{Event as NetEvent, FailureKind, FiringId, TransitionId};
use serde_json::json;

use super::wire::ErrorBody;
use super::{Outcome, RemoteNet};
use crate::marked::Said;
use crate::mirror::PetritypeEvent;
use crate::reader::NetView;
use crate::reset::ResetNet;
use crate::run::{self, Action, FiringPhase, HeldFailures, RunMode, Stepper};
use crate::selection::Selection;
use crate::view::{Departing, InPane, PlaceView, TakenBy, Tween};
use crate::viewer_log::ViewerLog;

/// Activate: `start` on entering the mode, `stop` on leaving it, and back
/// to idle when the net process stops on its own or refuses to start.
///
/// An `idle` notification leaves the mode alone: a `"24/7"` net keeps
/// running until the user leaves the mode. Nothing is sent unless the
/// connection is live; entering Activate before then goes straight back to
/// idle.
pub(crate) fn activate(
    mut mode: ResMut<RunMode>,
    mut remote: ResMut<RemoteNet>,
    mut log: ResMut<ViewerLog>,
    mut was: Local<RunMode>,
) {
    // Answers to what was sent in earlier frames, read against the mode
    // they were sent in: a stop from a run the user already left is old
    // news.
    let outcomes = remote.take_outcomes(|outcome| {
        matches!(
            outcome,
            Outcome::StartError(_) | Outcome::ExecutionStopped { .. }
        )
    });
    let was_active = *was == RunMode::Activate;
    for outcome in outcomes {
        let stopped = match outcome {
            // An error after the start was made leaves the net running,
            // and the mode with it, until the net says it stopped.
            Outcome::StartError(error) => {
                refused(&mut log, &error);
                !(error.may_stand() && remote.running())
            }
            Outcome::ExecutionStopped { reason, failed } => {
                info!("the net process stopped running: {reason}");
                if failed && was_active && *mode == RunMode::Activate {
                    log.warn(format!("Activate stopped: {reason}"));
                }
                true
            }
            _ => false,
        };
        if stopped && was_active && *mode == RunMode::Activate {
            // The process is not running, so there is nothing to `stop`.
            *mode = RunMode::Idle;
            *was = RunMode::Idle;
        }
    }

    if *mode != *was {
        if *mode == RunMode::Activate {
            if !remote.is_live() {
                let waits = "Activate waits for the connection to the net process to be live";
                warn!("{waits}");
                log.warn(waits);
                *mode = RunMode::Idle;
            } else if remote.request("start", json!({})).is_err() {
                *mode = RunMode::Idle;
            }
        } else if *was == RunMode::Activate && remote.is_live() {
            // A failure closes the connection, which says why.
            let _ = remote.request("stop", json!({}));
        }
    }
    *was = *mode;
}

/// What the remote machine remembers between frames about the `fire` or
/// `step` in the air.
#[derive(Debug, Default)]
pub(crate) struct Asked {
    /// Whether its answer has come.
    answered: bool,
    /// How many frames have been read since the answer came: the events of
    /// the lines written before it are read one frame after they are
    /// applied (the mirror emits them in the frame they arrive, this system
    /// reads them the next).
    frames: u8,
    /// Whether its answer was an error after which what it launched may
    /// stand, naming none of it: the lines alone say what to follow.
    unnamed: bool,
    /// The firings whose `launched` has been read since it was sent, with
    /// their transitions.
    launched: Vec<(FiringId, TransitionId)>,
    /// The firings whose `landed` or `failed` has been read since it was
    /// sent. One that ended before the answer was written is named ended
    /// in the answer too, with how, which is what stops Repeat Fire.
    ended: Vec<FiringId>,
}

/// Fire, Step and Repeat Fire over the protocol: one phase of the
/// [`Stepper`] per frame at most, as `run::step` does for a net in process.
///
/// `Ready` sends `fire` or `step` once the animation is over and goes to
/// `Requested`. The answer comes at launch and names the firings launched
/// (protocol §6.3); their `launched` and `enabled`, and the `landed` or
/// `failed` of any that ended within the request, come before it on a pipe,
/// and on their own stream over a relay. The mirror turns them into
/// [`PetritypeEvent`]s in the frame they arrive, which this system reads
/// the frame after. Once the answer has come and the `launched` of each
/// firing of the net's own it names has been read, or the frame after the
/// answer has been read without them (a resync dropped them, or the answer
/// overtook its stream), it goes
/// to `Absorbing`, then `Running` once the inputs have arrived, then
/// `Settling` once each firing's `landed` or `failed` has been read. An
/// answer naming no firing, launched or reserved, is quiescence, as a Fire
/// that finds nothing to fire is locally: back to `Ready` and, under Repeat
/// Fire, to idle. One that only reserved (`reserved`, protocol §6.3) is
/// not: nothing of it is followed, since a reservation waits for its
/// launch, and it goes back to `Ready`, Repeat Fire firing again.
///
/// An answer that is an error stops Repeat Fire. After a refusal nothing
/// was launched; after an error whose launches may stand, a key's failure or
/// one of the net's own code (protocol §3), the firings whose `launched` came
/// are followed to their ends, as those an answer names are.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step(
    mut commands: Commands,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
    mut remote: ResMut<RemoteNet>,
    (mut log, mut held): (ResMut<ViewerLog>, ResMut<HeldFailures>),
    mut messages: MessageReader<PetritypeEvent>,
    mut asked: Local<Asked>,
    animating: Query<(), (With<Tween>, Without<InPane>)>,
    departing: Query<(&Departing, Option<&TakenBy>), Without<InPane>>,
    mut places: Query<(Entity, &mut PlaceView), Without<InPane>>,
) {
    // Read every frame, so that nothing from before a request is mistaken
    // for what it caused.
    let events: Vec<NetEvent> = messages
        .read()
        .map(|PetritypeEvent(event)| event.clone())
        .collect();
    let outcomes = remote.take_outcomes(|outcome| {
        matches!(
            outcome,
            Outcome::Launched { .. } | Outcome::LaunchError(_) | Outcome::LaunchBusy(_)
        )
    });
    // A firing followed that failed of its own stops Repeat Fire once it
    // is drawn, its tokens in at its transition, as a failure stops a
    // running net: its tokens are back where they were, and the net would
    // choose it again. One a reset or a load cancelled is no failure of the
    // net's own, and one that switched its transition off, which a running
    // net carries on past, stops nothing.
    for event in &events {
        if let NetEvent::Failed {
            firing,
            transition,
            kind,
            error,
            ..
        } = event
            && *kind != FailureKind::Cancelled
            && stepper.follows(*firing)
        {
            let summary = NetView::of_outer(&remote).transition(*transition);
            if summary
                .as_ref()
                .is_some_and(|summary| summary.switched_off_when_failed)
            {
                continue;
            }
            let name = summary.map(|summary| summary.name);
            held.stop_repeat_fire(
                *firing,
                Some(*transition),
                failed_words(name.as_deref(), None, Some(error)),
            );
        }
    }

    match stepper.phase() {
        FiringPhase::Ready => {
            // The answer to a `fire` or `step` someone sent by hand.
            for outcome in outcomes {
                say(&mut log, outcome);
            }
            let Some(action) = run::next_action(*mode, &stepper) else {
                return;
            };
            // One Fire or Step at a time: wait out the animation, and
            // anything Activate left in the air.
            if !animating.is_empty() || NetView::of_remote(&remote).in_flight_count() > 0 {
                return;
            }
            stepper.take_asked();
            let method = match action {
                Action::Fire => "fire",
                Action::Step => "step",
            };
            if !remote.is_live() {
                let waits =
                    format!("{method} waits for the connection to the net process to be live");
                warn!("{waits}");
                log.warn(waits);
                *mode = RunMode::Idle;
                return;
            }
            if remote.request(method, json!({})).is_err() {
                *mode = RunMode::Idle;
                return;
            }
            *asked = Asked::default();
            stepper.begin(action);
            stepper.set_phase(FiringPhase::Requested);
        }
        FiringPhase::Requested => {
            for event in &events {
                note_event(&mut asked, event);
            }
            for outcome in outcomes {
                match outcome {
                    Outcome::Launched {
                        firings, reserved, ..
                    } => {
                        let quiescent = firings.is_empty() && reserved.is_empty();
                        // The canvas draws an inner net: the loaded net's
                        // firings are not on it, and nothing is followed.
                        let drawn = remote.canvas_net().is_none();
                        for answered in firings {
                            let firing = FiringId::new(answered.firing);
                            let failed = answered.status.as_deref() == Some("failed")
                                && answered.kind.as_deref() != Some("cancelled");
                            // A firing inside ended within the request, and
                            // is drawn there, not here.
                            let transition = (!answered.is_inside() && drawn)
                                .then(|| remote.outer_transition(&answered.transition))
                                .flatten();
                            if failed {
                                let within = match (&answered.path, &answered.nested_id) {
                                    (Some(path), _) if !path.is_empty() => {
                                        Some(super::path_text(path))
                                    }
                                    (_, Some(nested_id)) => {
                                        Some(format!("the net with nested_id {nested_id}"))
                                    }
                                    _ => None,
                                };
                                let why = failed_words(
                                    Some(&answered.transition),
                                    within.as_deref(),
                                    answered.error.as_deref(),
                                );
                                held.stop_repeat_fire(firing, transition, why);
                            }
                            let Some(transition) = transition else {
                                continue;
                            };
                            stepper.follow(firing, transition);
                            if answered.status.is_some() {
                                stepper.set_ended(firing);
                            }
                        }
                        asked.answered = true;
                        if stepper.launched().is_empty() {
                            // Nothing of the net's own launched: nothing to
                            // draw here. Nothing at all is quiescence.
                            stepper.set_phase(FiringPhase::Ready);
                            if quiescent && *mode == RunMode::RepeatFire {
                                *mode = RunMode::Idle;
                            }
                            return;
                        }
                    }
                    Outcome::LaunchError(error) => {
                        refused(&mut log, &error);
                        *mode = RunMode::Idle;
                        if !error.may_stand() {
                            stepper.set_phase(FiringPhase::Ready);
                            return;
                        }
                        asked.answered = true;
                        asked.unnamed = true;
                    }
                    // A busy net: nothing waits for an answer that will not
                    // come, and Repeat Fire sends no other. A request the
                    // net did not answer in time goes on, and what it does
                    // arrives as from outside; one not sent may be asked
                    // again.
                    Outcome::LaunchBusy(error) => {
                        info!("the request was answered busy: {error}");
                        stepper.set_phase(FiringPhase::Ready);
                        *mode = RunMode::Idle;
                        return;
                    }
                    _ => {}
                }
            }
            if remote.is_closed() {
                // No answer is coming.
                stepper.set_phase(FiringPhase::Ready);
                *mode = RunMode::Idle;
                return;
            }
            if !asked.answered {
                return;
            }
            if asked.unnamed {
                // The lines written before the answer are read the frame
                // after it.
                if asked.frames == 0 {
                    asked.frames = 1;
                    return;
                }
                // The canvas draws an inner net: what was read is its own.
                if remote.canvas_net().is_none() {
                    for &(firing, transition) in &asked.launched {
                        stepper.follow(firing, transition);
                    }
                }
                if stepper.launched().is_empty() {
                    stepper.set_phase(FiringPhase::Ready);
                    return;
                }
            }
            for &firing in &asked.ended {
                stepper.set_ended(firing);
            }
            let all_read = stepper
                .launched()
                .iter()
                .all(|launched| asked.launched.contains(launched));
            // Every launch read, or the frame after the answer read and
            // still some unread: a resync rebuilt the view and dropped
            // them, or the answer overtook a stream that has not brought
            // them. What was not read is not on the canvas to wait for, and
            // `Running` lets go of a firing the mirror does not have in
            // flight, so nothing can wedge the controls.
            if all_read || asked.frames >= 1 {
                stepper.set_phase(FiringPhase::Absorbing);
            } else {
                asked.frames += 1;
            }
        }
        FiringPhase::Absorbing => {
            for event in &events {
                end(&mut stepper, event);
            }
            if run::absorbing(departing.iter(), stepper.launched()) {
                return;
            }
            let next = if stepper.all_ended() {
                FiringPhase::Settling
            } else {
                FiringPhase::Running
            };
            stepper.set_phase(next);
        }
        FiringPhase::Running => {
            for event in &events {
                end(&mut stepper, event);
            }
            // The mirror's own word too, so that a missed message cannot
            // wedge the machine: a firing it no longer has in flight has
            // ended.
            let view = NetView::of_remote(&remote);
            let in_flight = view.firings_in_flight();
            let gone: Vec<FiringId> = stepper
                .launched()
                .iter()
                .filter(|&&(firing, _)| !in_flight.iter().any(|(id, _, _)| *id == firing))
                .map(|&(firing, _)| firing)
                .collect();
            for firing in gone {
                stepper.set_ended(firing);
            }
            if stepper.all_ended() {
                stepper.set_phase(FiringPhase::Settling);
            }
        }
        FiringPhase::Settling => {
            if !animating.is_empty() {
                return;
            }
            run::clear_highlights(&mut commands, &mut places);
            stepper.set_phase(FiringPhase::Ready);
        }
    }
}

/// What Repeat Fire's stop logs of a firing that failed, as a net in
/// process logs its failure: its transition by `name`, the inner net it is
/// in, `within`, where it is not the loaded net's, and the runner's `error`
/// whole, two failures of one firing included: `transition "Charge"
/// failed: <error>`.
fn failed_words(name: Option<&str>, within: Option<&str>, error: Option<&str>) -> String {
    let mut words = match name {
        Some(name) => format!("transition {name:?}"),
        None => "a transition".to_string(),
    };
    if let Some(within) = within {
        words.push_str(&format!(" in {within}"));
    }
    words.push_str(" failed");
    if let Some(error) = error {
        words.push_str(&format!(": {error}"));
    }
    words
}

/// What one event read while the request is in the air says: a firing
/// launched, or ended.
fn note_event(asked: &mut Asked, event: &NetEvent) {
    match event {
        NetEvent::Launched {
            firing, transition, ..
        } => asked.launched.push((*firing, *transition)),
        NetEvent::Landed { firing, .. } | NetEvent::Failed { firing, .. } => {
            asked.ended.push(*firing);
        }
        _ => {}
    }
}

/// What one event means for the firings followed: the landing or failure
/// that names one ends it.
fn end(stepper: &mut Stepper, event: &NetEvent) {
    if let NetEvent::Landed { firing, .. } | NetEvent::Failed { firing, .. } = event {
        stepper.set_ended(*firing);
    }
}

/// An error a `fire`, a `step`, a `start` or a move of the clock was
/// answered with: said on the refusal's line, composed where the error's fields
/// give a line ([`error_line`](crate::marked::error_line)) and else in the
/// net's words, as a net in process says it, and logged, one that refuses
/// every launch, while a function the engine abandoned has not returned or
/// no thread can be had, as news and any other as a warning, `refused` or,
/// where what was asked may have been done, `failed`.
pub(crate) fn refused(log: &mut ViewerLog, error: &ErrorBody) {
    if matches!(
        error.code.as_str(),
        "function_still_running" | "thread_unavailable"
    ) {
        info!("{}", error.message);
    } else {
        warn!("{}: {error}", error.became());
    }
    let said = Said::composed(crate::marked::error_line(error), error.message.clone())
        .in_full(error.in_full());
    log.tell(said, error.may_stand(), None);
}

/// Says what an answer no request of the machine waits for came to.
fn say(log: &mut ViewerLog, outcome: Outcome) {
    match outcome {
        Outcome::LaunchError(error) => refused(log, &error),
        Outcome::LaunchBusy(error) => info!("the request was answered busy: {error}"),
        _ => {}
    }
}

/// Reset: on a [`ResetNet`] while the connection is live, the mode drops
/// to idle, the stepper to `Ready`, and `reset` is sent. The `reloaded`
/// and `get_state` that follow rebuild the view. Ignored otherwise, as the
/// Reset button's tooltip says.
pub(crate) fn reset(
    mut requests: MessageReader<ResetNet>,
    mut remote: ResMut<RemoteNet>,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
) {
    for outcome in remote.take_outcomes(|outcome| matches!(outcome, Outcome::ResetError(_))) {
        if let Outcome::ResetError(error) = outcome {
            warn!("`reset` failed: {error}");
        }
    }
    if requests.read().count() == 0 || !remote.is_live() {
        return;
    }
    *mode = RunMode::Idle;
    stepper.reset();
    // A failure closes the connection, which says why.
    let _ = remote.request("reset", json!({}));
}

/// What the controls of a simulated clock ask of a remote net, while the
/// connection is live and can move a clock ([`RemoteNet::moves_clock`]):
/// `advance {}`, or `set_clock_rate {rate}` with the rate asked for, from
/// the rate the clock has now ([`run::wanted_rate`]). The `clock` and
/// `enabled` that follow redraw the net; a refusal, `due_first` or
/// `clock_not_simulated` among them, is said on the refusal's line in the
/// net's words.
pub(crate) fn move_clock(
    mut requests: MessageReader<run::ClockRequest>,
    mut remote: ResMut<RemoteNet>,
    mut log: ResMut<ViewerLog>,
) {
    for outcome in remote.take_outcomes(|outcome| matches!(outcome, Outcome::ClockError(_))) {
        if let Outcome::ClockError(error) = outcome {
            refused(&mut log, &error);
        }
    }
    for &request in requests.read() {
        if !remote.is_live() || !remote.moves_clock() {
            continue;
        }
        let (method, params) = match request {
            run::ClockRequest::Advance => ("advance", json!({})),
            other => {
                let rate = remote.clock().and_then(|clock| clock.rate);
                match run::wanted_rate(other, rate) {
                    Some(rate) => ("set_clock_rate", json!({ "rate": rate })),
                    None => continue,
                }
            }
        };
        // A failure closes the connection, which says why.
        let _ = remote.request(method, params);
    }
}

/// Fetches the selected token's full value with `get_token`, once per
/// token and generation.
pub(crate) fn fetch_selected_token(selection: Res<Selection>, mut remote: ResMut<RemoteNet>) {
    if let Selection::Token { token, .. } = *selection
        && remote.is_live()
    {
        remote.fetch_token(token);
    }
}
