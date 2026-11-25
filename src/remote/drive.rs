//! Driving a remote net from the controls: the counterparts of the systems
//! in `run.rs` and `reset.rs`, which ask the net process to do what those
//! do to a net in process (DESIGN §5).
//!
//! - Activate sends `start` on entering the mode and `stop` on leaving it,
//!   and the mode goes idle when the net process stops on its own.
//! - Step and Repeat Step send `step` and move the same [`Stepper`] through
//!   the same phases as the local machine, learning from the
//!   [`PetritypeEvent`]s the mirror emitted which transition the net
//!   process chose and when its firing landed, so the same animation plays.
//! - Reset sends `reset`; the `reloaded` and the `get_state` that follow
//!   rebuild the view.
//! - A selected token's full value is fetched with `get_token`.
//!
//! Each runs only when a [`RemoteNet`] is present, as the local ones run
//! only when a `NetRes` is.

use bevy::prelude::*;
use petritype::Event as NetEvent;
use serde_json::json;

use super::{Outcome, RemoteNet};
use crate::mirror::PetritypeEvent;
use crate::reader::NetView;
use crate::reset::ResetNet;
use crate::run::{self, RunMode, StepPhase, Stepper};
use crate::selection::Selection;
use crate::view::{Departing, InPane, PlaceView, Tween};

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
            Outcome::StartError(error) => {
                warn!("the net process would not start: {error}");
                true
            }
            Outcome::ExecutionStopped { reason } => {
                info!("the net process stopped running: {reason}");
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
                warn!("Activate waits for the connection to the net process to be live");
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

/// What the remote step machine remembers between frames about the `step`
/// in the air.
#[derive(Debug, Default)]
pub(crate) struct StepRequest {
    /// The request went out this frame or last: the events read next were
    /// emitted before the net process could have answered it.
    fresh: bool,
    /// Its answer said a transition fired, and how many frames ago. The
    /// events the answer came with are read one frame after it (the mirror
    /// emits them in the frame they arrive, this system reads them the
    /// next), so the machine gives up only once that frame has been read.
    answered: Option<u8>,
}

/// Repeat Step, and single steps, over the protocol: one phase of the
/// state machine per frame at most, as `run::step` does for a net in
/// process.
///
/// `Ready` sends `step` once the animation is over and goes to
/// `Requested`. What the step causes arrives as notifications, which the
/// mirror turns into [`PetritypeEvent`]s in the frame they arrive; this
/// system reads them the frame after. A `launched` (either runner) names the
/// transition and goes to `Absorbing`, then `Running` once the inputs have
/// arrived, then `Settling` on the `distributed`; a one-piece `fired`
/// goes to `Absorbing` already landed, so straight on to `Settling` once
/// the inputs have arrived; a `failed` goes to `Settling`. An answer
/// saying nothing fired is quiescence, as a deep step that finds nothing
/// to fire is locally: back to `Ready` and, under Repeat Step, to idle.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step(
    mut commands: Commands,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
    mut remote: ResMut<RemoteNet>,
    mut messages: MessageReader<PetritypeEvent>,
    mut request: Local<StepRequest>,
    animating: Query<(), (With<Tween>, Without<InPane>)>,
    departing: Query<&Departing, Without<InPane>>,
    mut places: Query<(Entity, &mut PlaceView), Without<InPane>>,
) {
    // Read every frame, so that nothing from before a step is mistaken for
    // what it caused.
    let events: Vec<NetEvent> = messages
        .read()
        .map(|PetritypeEvent(event)| event.clone())
        .collect();
    let outcomes = remote.take_outcomes(|outcome| {
        matches!(
            outcome,
            Outcome::Step { .. } | Outcome::StepError(_) | Outcome::StepBusy(_)
        )
    });

    match stepper.phase() {
        StepPhase::Ready => {
            // The answer to a `step` someone sent by hand.
            for outcome in outcomes {
                match outcome {
                    Outcome::StepError(error) => warn!("`step` failed: {error}"),
                    Outcome::StepBusy(error) => info!("`step` was answered busy: {error}"),
                    _ => {}
                }
            }
            if *mode != RunMode::RepeatStep && !stepper.wants_step() {
                return;
            }
            // One firing at a time: wait out the animation, and anything
            // Activate left in the air.
            if !animating.is_empty() || NetView::of_remote(&remote).in_flight_count() > 0 {
                return;
            }
            stepper.take_single();
            if !remote.is_live() {
                warn!("Step waits for the connection to the net process to be live");
                *mode = RunMode::Idle;
                return;
            }
            if remote.request("step", json!({})).is_err() {
                *mode = RunMode::Idle;
                return;
            }
            *request = StepRequest {
                fresh: true,
                answered: None,
            };
            stepper.set_phase(StepPhase::Requested);
        }
        StepPhase::Requested => {
            for outcome in outcomes {
                match outcome {
                    Outcome::Step { fired: false, .. } => {
                        stepper.set_phase(StepPhase::Ready);
                        if *mode == RunMode::RepeatStep {
                            *mode = RunMode::Idle;
                        }
                        return;
                    }
                    Outcome::StepError(error) => {
                        warn!("`step` failed: {error}");
                        stepper.set_phase(StepPhase::Ready);
                        *mode = RunMode::Idle;
                        return;
                    }
                    // A busy net: nothing waits for an answer that will not
                    // come, and Repeat Step sends no other. A step the net
                    // did not answer in time goes on, and what it does
                    // arrives as from outside; one not sent may be asked
                    // again.
                    Outcome::StepBusy(error) => {
                        info!("`step` was answered busy: {error}");
                        stepper.set_phase(StepPhase::Ready);
                        *mode = RunMode::Idle;
                        return;
                    }
                    // The events say which transition and how it went.
                    _ => request.answered = Some(0),
                }
            }
            if std::mem::take(&mut request.fresh) {
                return;
            }
            for event in &events {
                follow(&mut stepper, event);
            }
            if stepper.phase() != StepPhase::Requested {
                return;
            }
            if remote.is_closed() {
                // No answer is coming.
                stepper.set_phase(StepPhase::Ready);
                *mode = RunMode::Idle;
            } else if let Some(frames) = request.answered.as_mut() {
                if *frames >= 1 {
                    // Answered, and every event it caused has been read,
                    // yet none named a transition: a resync rebuilt the
                    // view and dropped them. There is nothing left to
                    // animate.
                    stepper.set_phase(StepPhase::Ready);
                } else {
                    // The answer came this frame; the events it was written
                    // with are read next frame.
                    *frames += 1;
                }
            }
        }
        StepPhase::Absorbing(transition) => {
            for event in &events {
                follow(&mut stepper, event);
            }
            if departing.iter().any(|d| d.transition == transition) {
                return;
            }
            let next = if stepper.landed() {
                StepPhase::Settling(transition)
            } else {
                StepPhase::Running(transition)
            };
            stepper.set_phase(next);
        }
        StepPhase::Running(transition) => {
            for event in &events {
                follow(&mut stepper, event);
            }
            // The mirror's own flag too, so that a missed message cannot
            // wedge the machine.
            if stepper.phase() == StepPhase::Running(transition)
                && !NetView::of_remote(&remote).is_in_flight(transition)
            {
                stepper.set_phase(StepPhase::Settling(transition));
            }
        }
        StepPhase::Settling(_) => {
            if !animating.is_empty() {
                return;
            }
            run::clear_highlights(&mut commands, &mut places);
            stepper.set_phase(StepPhase::Ready);
        }
    }
}

/// What one event means for the step under way.
fn follow(stepper: &mut Stepper, event: &NetEvent) {
    match (stepper.phase(), event) {
        (StepPhase::Requested, NetEvent::Launched { transition, .. }) => {
            stepper.set_phase(StepPhase::Absorbing(*transition));
        }
        (StepPhase::Requested, NetEvent::Fired { transition, .. }) => {
            stepper.set_phase(StepPhase::Absorbing(*transition));
            stepper.set_landed();
        }
        (StepPhase::Requested, NetEvent::Failed { transition, .. }) => {
            stepper.set_phase(StepPhase::Settling(*transition));
        }
        // A body that landed while its inputs were still travelling: a fast
        // Rust body reported in the same frame as its launch.
        (
            StepPhase::Absorbing(t),
            NetEvent::Distributed { transition, .. } | NetEvent::Failed { transition, .. },
        ) if t == *transition => stepper.set_landed(),
        (
            StepPhase::Running(t),
            NetEvent::Distributed { transition, .. } | NetEvent::Failed { transition, .. },
        ) if t == *transition => stepper.set_phase(StepPhase::Settling(t)),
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

/// Fetches the selected token's full value with `get_token`, once per
/// token and generation.
pub(crate) fn fetch_selected_token(selection: Res<Selection>, mut remote: ResMut<RemoteNet>) {
    if let Selection::Token { token, .. } = *selection
        && remote.is_live()
    {
        remote.fetch_token(token);
    }
}
