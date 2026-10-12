//! The two run modes, and the systems that launch, run and distribute
//! firings for them.
//!
//! Both modes use the net's staged API — [`Net::launch`], [`Firing::run`],
//! [`Net::distribute`] — and never [`Net::step`]: the body of a firing runs
//! off the main thread (unless [`Executor::Inline`] says otherwise) and its
//! [`Completed`] comes back over a channel that a system polls every frame,
//! so a slow body never freezes the window.
//!
//! - **Repeat Step** ([`RunMode::RepeatStep`]) is for watching. One firing at
//!   a time, chosen by the net's own selector (`Net::select`), and the net
//!   waits for the animation: the [`Stepper`] launches,
//!   waits for the consumed tokens to reach the transition, runs the body,
//!   distributes, waits for the produced tokens to land, and only then
//!   chooses again.
//! - **Activate** ([`RunMode::Activate`]) is for running. Every frame it
//!   launches everything fireable, as the concurrent driver does, and
//!   distributes completions as they arrive. Animation is cosmetic and
//!   nothing waits for it.
//!
//! The systems here drive a net in process. A remote net is driven by
//! their counterparts in `remote::drive`, which ask the net process to do
//! the same through the protocol and move the same [`Stepper`] through the
//! same phases from what it reports.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use bevy::prelude::*;
use petritype::{Completed, Firing, TransitionId};

use crate::mirror::NetRes;
use crate::view::{Departing, InPane, PlaceFlash, PlaceState, PlaceView, Tween};

/// What the app is doing with the net.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RunMode {
    /// Nothing is launched. Firings already in flight are still distributed
    /// when their bodies finish, and a single step can still be requested
    /// with [`Stepper::request_step`].
    #[default]
    Idle,
    /// One firing at a time, each waiting for its animation. Goes back to
    /// [`Idle`](RunMode::Idle) by itself when nothing is fireable and
    /// nothing is in flight.
    RepeatStep,
    /// Everything fireable, every frame, as fast as the net allows. Goes back
    /// to [`Idle`](RunMode::Idle) by itself when nothing is fireable and
    /// nothing is in flight.
    Activate,
}

impl RunMode {
    /// The mode as the status line names it.
    pub fn label(self) -> &'static str {
        match self {
            RunMode::Idle => "idle",
            RunMode::RepeatStep => "repeat step",
            RunMode::Activate => "activate",
        }
    }
}

/// Whether the view may drive the net.
///
/// The default is [`Interactive`](ViewMode::Interactive). In
/// [`ReadOnly`](ViewMode::ReadOnly) the view only shows the net, whoever
/// runs it: the net is another process's, or the app's own code fires it.
///
/// - The Step, Repeat Step, Activate and Reset buttons are not spawned, and
///   `Space`, `Right` and `R` do nothing. Theme, Fit, Inspector (and the keys
///   `T`, `F`, `I`, `Escape`) stay, and so does the status line, which reads
///   `mode: read-only`.
/// - [`RunMode`] is never changed by the view. An app that sets it anyway is
///   ignored: nothing launches, and for a remote net nothing is sent.
/// - [`Stepper::request_step`] is dropped, not kept for later, so a request
///   made while read-only does not fire when the mode changes back.
/// - A [`ResetNet`](crate::ResetNet) does nothing, locally and remotely.
/// - For a [`RemoteNet`](crate::RemoteNet) the drive systems never send
///   `step`, `start`, `stop` or `reset`; `describe`, `load`, `get_state`
///   and `get_token` (what showing the net takes) still go out. Completions
///   of firings already launched are still distributed.
///
/// The mode may change while the app runs: the bar's four buttons are
/// removed or put back to match. Driving is *paused* by switching to
/// `ReadOnly`, not undone: a step or Activate under way stops where it is
/// and a remote `start` is not followed by `stop`, so choose the mode before
/// the first frame for a viewer that must never drive, and do not rely on
/// switching to stop a run.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ViewMode {
    /// The controls may fire, step, activate and reset the net.
    #[default]
    Interactive,
    /// The view shows the net and never drives it.
    ReadOnly,
}

impl ViewMode {
    /// Whether this is [`ReadOnly`](ViewMode::ReadOnly).
    pub fn is_read_only(self) -> bool {
        self == Self::ReadOnly
    }
}

/// Run condition: the view may drive the net.
pub(crate) fn interactive(mode: Res<ViewMode>) -> bool {
    !mode.is_read_only()
}

/// Run condition: the view only shows the net.
pub(crate) fn read_only(mode: Res<ViewMode>) -> bool {
    mode.is_read_only()
}

/// In a read-only view, forgets a single step that was asked for, so it is
/// ignored rather than waiting to fire.
pub(crate) fn discard_step_requests(mut stepper: ResMut<Stepper>) {
    stepper.take_single();
}

/// How long a token takes to travel, in each mode.
///
/// Set both to [`Duration::ZERO`] and every move completes on the frame it
/// starts, which is how the tests run a whole Repeat Step in a handful of
/// updates.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    /// A move under Repeat Step, or while idle: slow enough to follow.
    pub step_tween: Duration,
    /// A move under Activate: quick, because nothing waits for it.
    pub activate_tween: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            step_tween: Duration::from_millis(700),
            activate_tween: Duration::from_millis(200),
        }
    }
}

impl Pace {
    /// How long a move started now takes.
    pub fn tween_for(&self, mode: RunMode) -> Duration {
        match mode {
            RunMode::Activate => self.activate_tween,
            RunMode::Idle | RunMode::RepeatStep => self.step_tween,
        }
    }
}

/// Where a firing's body runs.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Executor {
    /// On a thread of its own, so a slow body never stalls a frame. The
    /// result arrives over a channel on some later frame.
    #[default]
    Threads,
    /// Right there in the system that launched it. The result still goes
    /// through the channel, and is distributed on the next frame, so the
    /// frame-by-frame sequence is the same as with threads — only exactly
    /// reproducible, which is what a test wants.
    Inline,
}

/// Where the Repeat Step state machine is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StepPhase {
    /// Waiting to choose the next transition.
    #[default]
    Ready,
    /// A remote net only: a `step` has been asked of the net process and
    /// it has not yet said which transition it chose.
    Requested,
    /// The transition was launched; its consumed tokens are travelling to
    /// it, and its body has not been run yet.
    Absorbing(TransitionId),
    /// The body is running.
    Running(TransitionId),
    /// The firing was distributed (or failed); its produced (or restored)
    /// tokens are travelling to their places.
    Settling(TransitionId),
}

impl StepPhase {
    /// The transition the step is about, unless it is
    /// [`Ready`](StepPhase::Ready) or no transition has been chosen yet
    /// ([`Requested`](StepPhase::Requested)).
    pub fn transition(self) -> Option<TransitionId> {
        match self {
            StepPhase::Ready | StepPhase::Requested => None,
            StepPhase::Absorbing(t) | StepPhase::Running(t) | StepPhase::Settling(t) => Some(t),
        }
    }
}

/// The Repeat Step state machine: one firing at a time, paced by its
/// animation.
///
/// It also does single steps: [`request_step`](Stepper::request_step) runs
/// the same machine once and leaves the mode alone.
#[derive(Resource, Debug, Default)]
pub struct Stepper {
    phase: StepPhase,
    /// The launched firing, held here between launch and run so that its
    /// body does not start until its inputs have arrived. A `Mutex` only
    /// because a resource must be `Sync` and a `Firing` is merely `Send`;
    /// nothing ever contends for it.
    firing: Mutex<Option<Firing>>,
    single: bool,
    /// A remote step only: the firing has already been reported complete,
    /// as a one-piece `fired`, or a `distributed` or `failed` that came
    /// while its inputs were still travelling. Cleared whenever the phase
    /// returns to [`Ready`](StepPhase::Ready).
    landed: bool,
}

impl Stepper {
    /// Where the machine is.
    pub fn phase(&self) -> StepPhase {
        self.phase
    }

    /// Whether a step is under way.
    pub fn is_busy(&self) -> bool {
        self.phase != StepPhase::Ready
    }

    /// Back to [`Ready`](StepPhase::Ready), dropping any launched firing it
    /// was holding. Only for a reset, where the net that firing belongs to
    /// is being thrown away with it.
    pub(crate) fn reset(&mut self) {
        self.phase = StepPhase::Ready;
        self.single = false;
        self.landed = false;
        *self
            .firing
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Asks for one animated step, as the Step button and the `Right` key
    /// do. Ignored, not queued, while a step is under way: a second click
    /// during an animation would otherwise fire a transition the user has
    /// not seen chosen yet. Does nothing if nothing is fireable.
    pub fn request_step(&mut self) {
        if !self.is_busy() {
            self.single = true;
        }
    }

    /// Moves the machine to `phase`; back at [`Ready`](StepPhase::Ready),
    /// it forgets that the last firing had landed.
    pub(crate) fn set_phase(&mut self, phase: StepPhase) {
        if phase == StepPhase::Ready {
            self.landed = false;
        }
        self.phase = phase;
    }

    /// Whether a single step has been asked for and not yet taken.
    pub(crate) fn wants_step(&self) -> bool {
        self.single
    }

    /// Takes the single step asked for, if any.
    pub(crate) fn take_single(&mut self) -> bool {
        std::mem::take(&mut self.single)
    }

    /// Whether the current remote firing has been reported complete.
    pub(crate) fn landed(&self) -> bool {
        self.landed
    }

    /// Records that the current remote firing has been reported complete.
    pub(crate) fn set_landed(&mut self) {
        self.landed = true;
    }
}

/// Which net a firing was launched on, counted in resets.
///
/// A body running on a thread cannot be cancelled, so after a reset it still
/// finishes and posts its result — for a net that no longer exists. Every
/// launch is tagged with the generation current at the time, a reset bumps
/// it, and a completion from an older generation is discarded instead of
/// being handed to the new net.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Generation {
    current: u64,
    discarded: u64,
}

impl Generation {
    /// The generation launches are tagged with now: how many resets there
    /// have been.
    pub fn current(&self) -> u64 {
        self.current
    }

    /// How many completions from an earlier generation have been thrown
    /// away.
    pub fn discarded(&self) -> u64 {
        self.discarded
    }

    /// Starts a new generation, orphaning everything still in flight.
    pub(crate) fn bump(&mut self) {
        self.current += 1;
    }
}

/// The channel completed firings come home on, each tagged with the
/// [`Generation`] it was launched in.
#[derive(Resource, Debug)]
pub(crate) struct Completions {
    tx: Sender<(u64, Completed)>,
    /// A `Mutex` only because a `Receiver` is not `Sync`.
    rx: Mutex<Receiver<(u64, Completed)>>,
}

impl Default for Completions {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx: Mutex::new(rx),
        }
    }
}

/// Runs a launched firing's body where the [`Executor`] says, and posts the
/// result to the channel.
fn start(executor: Executor, completions: &Completions, generation: u64, firing: Firing) {
    let tx = completions.tx.clone();
    match executor {
        // The receiver lives in the same resource as this sender, so a send
        // can only fail while the app is being torn down, and then nothing
        // is left to distribute to.
        Executor::Inline => drop(tx.send((generation, firing.run()))),
        Executor::Threads => {
            std::thread::spawn(move || drop(tx.send((generation, firing.run()))));
        }
    }
}

/// Distributes every firing whose body has finished, whatever the mode:
/// stopping a mode stops launches, never homecomings.
pub(crate) fn collect_completions(
    completions: Res<Completions>,
    mut generation: ResMut<Generation>,
    mut net: ResMut<NetRes>,
) {
    let rx = completions
        .rx
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    for (launched_in, completed) in rx.try_iter() {
        if launched_in != generation.current {
            // Launched on a net a reset threw away. Dropping it strands that
            // transition in flight, but the net it is stranded in is gone.
            generation.discarded += 1;
            debug!("discarded a completion from before a reset");
            continue;
        }
        // A failure is already in the event log, where the mirror shows it.
        if let Err(error) = net.0.distribute(completed) {
            debug!("{error}");
        }
    }
}

/// Activate: launch everything fireable, start every body, and go idle at
/// quiescence.
///
/// The selector is not consulted, exactly as in the core's concurrent
/// driver: there is no choice to make when everything is launched.
pub(crate) fn activate(
    mut mode: ResMut<RunMode>,
    executor: Res<Executor>,
    completions: Res<Completions>,
    generation: Res<Generation>,
    mut net: ResMut<NetRes>,
) {
    if *mode != RunMode::Activate {
        return;
    }
    let fireable = net.0.fireable();
    if fireable.is_empty() {
        if net.0.in_flight().is_empty() {
            *mode = RunMode::Idle;
        }
        return;
    }
    for transition in fireable {
        // An earlier launch in this sweep may have taken the tokens this one
        // wanted: that is the conflict being resolved, not an error.
        if let Ok(firing) = net.0.launch(transition) {
            start(*executor, &completions, generation.current, firing);
        }
    }
}

/// Repeat Step, and single steps: one phase of the state machine per frame
/// at most.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step(
    mut commands: Commands,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
    executor: Res<Executor>,
    completions: Res<Completions>,
    generation: Res<Generation>,
    mut net: ResMut<NetRes>,
    animating: Query<(), With<Tween>>,
    departing: Query<&Departing>,
    mut places: Query<(Entity, &mut PlaceView), Without<InPane>>,
) {
    match stepper.phase {
        StepPhase::Ready => {
            if *mode != RunMode::RepeatStep && !stepper.single {
                return;
            }
            // One firing at a time: wait out the animation, and anything
            // Activate left in the air.
            if !animating.is_empty() || !net.0.in_flight().is_empty() {
                return;
            }
            stepper.take_single();
            // The net's own choice — its installed selector, or the default
            // rule — so a step here is the firing `Net::step` would make.
            // `None` means nothing is fireable or the selector declined;
            // either way, as for `step`, there is nothing to do.
            let Some(transition) = net.0.select() else {
                if *mode == RunMode::RepeatStep {
                    *mode = RunMode::Idle;
                }
                return;
            };
            match net.0.launch(transition) {
                Ok(firing) => {
                    *stepper
                        .firing
                        .get_mut()
                        .unwrap_or_else(PoisonError::into_inner) = Some(firing);
                    stepper.set_phase(StepPhase::Absorbing(transition));
                }
                Err(error) => warn!("{error}"),
            }
        }
        // Only the remote step asks a net process and waits to hear which
        // transition it chose; a net in process chooses on the spot.
        StepPhase::Requested => {}
        StepPhase::Absorbing(transition) => {
            if departing.iter().any(|d| d.transition == transition) {
                return;
            }
            let firing = stepper
                .firing
                .get_mut()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(firing) = firing {
                start(*executor, &completions, generation.current, firing);
            }
            stepper.set_phase(StepPhase::Running(transition));
        }
        StepPhase::Running(transition) => {
            if !net.0.is_in_flight(transition) {
                stepper.set_phase(StepPhase::Settling(transition));
            }
        }
        StepPhase::Settling(_) => {
            if !animating.is_empty() {
                return;
            }
            clear_highlights(&mut commands, &mut places);
            stepper.set_phase(StepPhase::Ready);
        }
    }
}

/// Puts every place back to [`PlaceState::Idle`] and drops its
/// [`PlaceFlash`]: what a Repeat Step firing does when its animation is
/// over, for either source.
pub(crate) fn clear_highlights(
    commands: &mut Commands,
    places: &mut Query<(Entity, &mut PlaceView), Without<InPane>>,
) {
    for (entity, mut place) in places.iter_mut() {
        if place.state != PlaceState::Idle {
            place.state = PlaceState::Idle;
        }
        commands.entity(entity).remove::<PlaceFlash>();
    }
}
