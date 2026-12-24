//! The two run modes, and the systems that launch firings for them and
//! land what has returned.
//!
//! Both modes launch with the net's own calls, which return at launch
//! ([`Net::fire`], [`Net::step`]): a firing's transition function starts
//! then, on a thread of its own, inline within the launch, or, for an async
//! function, as a task of the executor the program gave the net, or of
//! Bevy's task pool where it gave none ([`give_spawner`]), and its result
//! waits with the net, so a slow function never freezes the window. Every
//! frame the net lands what has returned and fails what is out of time
//! ([`Net::catch_up`]), and the mirror draws the events, as it does for a
//! net on a runner. [`Executor::Blocking`] waits for each function within
//! the frame instead.
//!
//! - **Fire** ([`Stepper::request_fire`]) launches one firing, the net's
//!   choice ([`Net::fire`] given no transition), which takes turns with the
//!   nets inside it by each place's stepping rule, as the core's sequential
//!   driver and the protocol runner do: a firing inside is launched and
//!   landed in that one call, its events lifted into the outer log.
//!   **Step** ([`Stepper::request_step`]) launches a maximal step of the
//!   net's own transitions ([`Net::step`]): every firing that can start now.
//!   The [`Stepper`] follows what either launched of the net's own: it
//!   waits for the consumed tokens to reach their transitions, for every
//!   firing to land or fail, and for the produced tokens to arrive. The
//!   limit counts from the launch until the transition function returns, so
//!   the animation does not use it.
//! - **Repeat Fire** ([`RunMode::RepeatFire`]) is for watching: Fire, again
//!   and again, each once the last is drawn and nothing is in flight in the
//!   net or any net inside it.
//! - **Activate** ([`RunMode::Activate`]) is for running. Every frame it
//!   fires the net's choice as a step does, and when that is a firing of
//!   the net's own, launches a maximal step of the net's own transitions
//!   beside it ([`Net::step`]), within the thread limit.
//!   Animation is cosmetic and nothing waits for it.
//!
//! The systems here drive a net in process. A remote net is driven by
//! their counterparts in `remote::drive`, which ask the net process to do
//! the same through the protocol and move the same [`Stepper`] through the
//! same phases from what it reports.

use std::time::Duration;

use bevy::prelude::*;
use bevy::tasks::AsyncComputeTaskPool;
use petritype::{
    FailureKind, Firing, FiringFailed, FiringId, FiringTask, KeyRefused, Launch, Net, NetError,
    NetId, SpawnRefused, Spawner, TransitionId,
};

use crate::mirror::NetRes;
use crate::remote::wire::{ErrorBody, may_stand};
use crate::view::{Departing, InPane, PlaceFlash, PlaceState, PlaceView, TakenBy, Tween};
use crate::viewer_log::ViewerLog;

/// What the app is doing with the net.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RunMode {
    /// Nothing is launched. Firings already in flight are still landed
    /// when their transition functions return, and a Fire or a Step can
    /// still be asked for with [`Stepper::request_fire`] or
    /// [`Stepper::request_step`].
    #[default]
    Idle,
    /// Fire, one firing at a time, each waiting for its animation. Goes
    /// back to [`Idle`](RunMode::Idle) by itself when nothing can launch
    /// and nothing is in flight, or when a firing fails, once the failure
    /// is drawn.
    RepeatFire,
    /// Everything firable, every frame, as fast as the net allows. Goes back
    /// to [`Idle`](RunMode::Idle) by itself when nothing can launch and
    /// nothing is in flight, or when a firing fails.
    Activate,
}

impl RunMode {
    /// The mode as the status line names it.
    pub fn label(self) -> &'static str {
        match self {
            RunMode::Idle => "idle",
            RunMode::RepeatFire => "repeat fire",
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
/// - The Fire, Step, Repeat Fire, Activate and Reset buttons are not
///   spawned, and `Right`, `S`, `Space` and `R` do nothing. Speed, Theme, Fit, Inspector (and
///   the keys `-`, `+`, `T`, `F`, `I`, `Escape`) stay, and so does the status
///   line, which reads `mode: read-only`.
/// - [`RunMode`] is never changed by the view. An app that sets it anyway is
///   ignored: nothing launches, and for a remote net nothing is sent.
/// - [`Stepper::request_fire`] and [`Stepper::request_step`] are dropped,
///   not kept for later, so a request made while read-only does not fire
///   when the mode changes back.
/// - A [`ResetNet`](crate::ResetNet) does nothing, locally and remotely.
/// - For a [`RemoteNet`](crate::RemoteNet) the drive systems never send
///   `fire`, `step`, `start`, `stop` or `reset`; `describe`, `load`,
///   `get_state` and `get_token` (what showing the net takes) still go out.
///   Firings already launched still land. The connection itself refuses to
///   send `fire`, `step`, `start`, `stop`, `reset`, `inject`,
///   `switch_on`, `switch_off`, `press` and `set_param`, whoever asks
///   ([`RemoteNet::is_read_only`](crate::RemoteNet::is_read_only)); the
///   reads, `query`, `distinct` and `set_filter` among them, still go.
///
/// The mode may change while the app runs: the bar's five buttons are
/// removed or put back to match. Driving is *paused* by switching to
/// `ReadOnly`, not undone: a Fire, a Step or Activate under way stops where it is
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

/// In a read-only view, forgets a Fire or a Step that was asked for, so it
/// is ignored rather than waiting to launch, and a move of the clock, so
/// that it is never sent.
pub(crate) fn discard_requests(
    mut stepper: ResMut<Stepper>,
    mut clock: MessageReader<ClockRequest>,
) {
    stepper.take_asked();
    clock.clear();
}

/// How long a token takes to travel, in each mode: one move, from a place
/// to a transition or from a transition to a place, takes this long
/// whatever its length (DESIGN §3.8).
///
/// The speed control in the bar sets it, through
/// [`set_step_tween`](Pace::set_step_tween), and shows what it holds, so a
/// change made here by an app shows there too. A change applies to the
/// moves started after it; a move under way keeps its time.
///
/// Set both to [`Duration::ZERO`] and every move completes on the frame it
/// starts, which is how the tests run a whole Repeat Fire in a handful of
/// updates.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pace {
    /// A move under Fire, Step and Repeat Fire, or while idle: slow enough
    /// to follow. 700 ms by default.
    pub step_tween: Duration,
    /// A move under Activate: quick, because nothing waits for it. 200 ms
    /// by default.
    pub activate_tween: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            step_tween: Self::DEFAULT_STEP_TWEEN,
            activate_tween: Self::DEFAULT_ACTIVATE_TWEEN,
        }
    }
}

impl Pace {
    /// [`step_tween`](Pace::step_tween) by default.
    pub const DEFAULT_STEP_TWEEN: Duration = Duration::from_millis(700);
    /// [`activate_tween`](Pace::activate_tween) by default: 2 to the step's
    /// 7, the ratio [`set_step_tween`](Pace::set_step_tween) keeps.
    pub const DEFAULT_ACTIVATE_TWEEN: Duration = Duration::from_millis(200);
    /// The shortest step move [`set_step_tween`](Pace::set_step_tween)
    /// sets.
    pub const MIN_STEP_TWEEN: Duration = Duration::from_millis(100);
    /// The longest step move [`set_step_tween`](Pace::set_step_tween) sets.
    pub const MAX_STEP_TWEEN: Duration = Duration::from_millis(5000);
    /// How much the speed control's `slower` and `faster` buttons, and the
    /// `-` and `+` keys, change the step move: 100 ms. (Its slider snaps to
    /// 10 ms.)
    pub const STEP_TWEEN_NUDGE: Duration = Duration::from_millis(100);

    /// How long a move started now takes.
    pub fn tween_for(&self, mode: RunMode) -> Duration {
        match mode {
            RunMode::Activate => self.activate_tween,
            RunMode::Idle | RunMode::RepeatFire => self.step_tween,
        }
    }

    /// Sets how long a step's move takes, clamped to
    /// [`MIN_STEP_TWEEN`](Pace::MIN_STEP_TWEEN) ..=
    /// [`MAX_STEP_TWEEN`](Pace::MAX_STEP_TWEEN), and Activate's move with
    /// it, at the defaults' ratio (2 : 7): one factor for both.
    pub fn set_step_tween(&mut self, step: Duration) {
        let step = step.clamp(Self::MIN_STEP_TWEEN, Self::MAX_STEP_TWEEN);
        let (activate, default) = (
            Self::DEFAULT_ACTIVATE_TWEEN.as_millis(),
            Self::DEFAULT_STEP_TWEEN.as_millis(),
        );
        self.step_tween = step;
        self.activate_tween = Duration::from_nanos(
            u64::try_from(step.as_nanos() * activate / default).unwrap_or(u64::MAX),
        );
    }
}

/// Whether the frame that launches a firing waits for its transition
/// function. Where the function runs is the library's choice, not the
/// viewer's: on a thread its launch starts, within the launch for a
/// transition declared inline, or, for an async function, as a task of the
/// net's executor ([`give_spawner`]).
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Executor {
    /// The launch returns at once and the frame goes on, so a slow function
    /// never stalls a frame. The net keeps the function's result until a
    /// later frame lands it ([`Net::catch_up`]).
    #[default]
    Threads,
    /// The system that launches a firing, a press of a control that fires
    /// among them, waits for its transition function and lands the firing
    /// within the frame ([`Launch::WAIT`]), until it returns or its time is
    /// up, so the frame-by-frame sequence is exactly reproducible, which is
    /// what a test wants. Where the net's executor runs its tasks on the
    /// thread that draws, as Bevy's task pool does in a browser, a wait for
    /// an async function would never end: the net refuses it, a step before
    /// it launches anything wherever such a function is firable, and the
    /// status line says so.
    Blocking,
}

impl Executor {
    /// How this executor launches.
    pub(crate) fn launch(self) -> Launch {
        match self {
            Executor::Threads => Launch::default(),
            Executor::Blocking => Launch::WAIT,
        }
    }
}

/// The net in process whose spawner the viewer last saw to
/// ([`give_spawner`]): the one in [`NetRes`] until an app swaps another in
/// or a reset builds the net again.
#[derive(Resource, Debug, Default)]
pub(crate) struct SpawnerSeenTo(Option<NetId>);

/// Gives the net in process a spawner where it has none
/// ([`Net::has_spawner`]), so that its async functions run as tasks of
/// Bevy's [`AsyncComputeTaskPool`], the pool for work that may span
/// frames; one its program gave it, on a Tokio runtime say, is kept. It
/// runs at startup and in every frame, after a reset, and looks once at
/// each net: the first, one an app swaps into [`NetRes`], and one a reset
/// builds. A spawner the program takes off a net already shown stays off.
pub(crate) fn give_spawner(
    mut net: ResMut<NetRes>,
    mut seen: ResMut<SpawnerSeenTo>,
    mut log: ResMut<ViewerLog>,
) {
    let id = net.0.id();
    if seen.0 == Some(id) {
        return;
    }
    seen.0 = Some(id);
    if net.0.has_spawner() {
        return;
    }
    // A net in a resource is the outermost of its tree, as the call asks.
    if let Err(error) = net.0.set_spawner(bevy_spawner()) {
        warn!("{error}");
        log.warn(error.to_string());
    }
}

/// The spawner on Bevy's task pool. Natively the pool runs its tasks on
/// threads of its own (Bevy's `multi_threaded`, which this crate turns
/// on), so a wait for an async function blocks until it returns.
#[cfg(not(target_arch = "wasm32"))]
fn bevy_spawner() -> Spawner {
    Spawner::on_own_threads(spawn_on_bevy)
}

/// The spawner on Bevy's task pool. In a browser the pool runs its tasks on
/// the page's one thread, between frames, so the net refuses a wait for an
/// async function, which nothing would run meanwhile.
#[cfg(target_arch = "wasm32")]
fn bevy_spawner() -> Spawner {
    Spawner::on_calling_thread(spawn_on_bevy)
}

/// Hands `task` to Bevy's [`AsyncComputeTaskPool`] to run to its end, or
/// refuses it where the app runs no such pool (no `TaskPoolPlugin`): the
/// launch is then refused, saying so.
fn spawn_on_bevy(task: FiringTask) -> Result<(), SpawnRefused> {
    let pool = AsyncComputeTaskPool::try_get().ok_or_else(|| SpawnRefused {
        reason: "Bevy's async compute task pool is not running: the app has no TaskPoolPlugin"
            .to_string(),
    })?;
    pool.spawn(task).detach();
    Ok(())
}

/// What the [`Stepper`] launches: one firing, the net's choice, or a
/// maximal step of the net's own transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Action {
    /// [`Net::fire`] given no transition, or `fire` sent.
    Fire,
    /// [`Net::step`], or `step` sent.
    Step,
}

/// Where the firings the [`Stepper`] follows are: the ones the last Fire or
/// Step launched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FiringPhase {
    /// Waiting for the next Fire or Step.
    #[default]
    Ready,
    /// A remote net only: `fire` or `step` has been asked of the net
    /// process, and the firings it launched have not yet all been read.
    Requested,
    /// The firings were launched and their transition functions started;
    /// their consumed tokens are travelling to them. A firing may land or
    /// fail meanwhile, and its tokens then wait to travel out until these
    /// have arrived.
    Absorbing,
    /// The tokens have arrived; a firing has yet to land or fail.
    Running,
    /// Every firing landed (or failed); the produced tokens (or the
    /// consumed ones, given back) are travelling to their places.
    Settling,
}

/// The machine behind Fire, Step and Repeat Fire: it launches one Fire or
/// one Step, follows the firings of the net's own it launched through
/// their animation ([`FiringPhase`]), and launches nothing more until they
/// are drawn.
///
/// [`request_fire`](Stepper::request_fire) and
/// [`request_step`](Stepper::request_step) run it once and leave the mode
/// alone; [`RunMode::RepeatFire`] runs Fire again each time it is ready.
#[derive(Resource, Debug, Default)]
pub struct Stepper {
    phase: FiringPhase,
    /// A Fire or a Step asked for and not yet taken.
    asked: Option<Action>,
    /// The Fire or Step under way. Cleared whenever the phase returns to
    /// [`Ready`](FiringPhase::Ready).
    under_way: Option<Action>,
    /// A net in process only: the firings launched, which say when each has
    /// landed or failed. Cleared whenever the phase returns to
    /// [`Ready`](FiringPhase::Ready).
    firings: Vec<Firing>,
    /// The ids and transitions of the firings launched: of several firings
    /// of a transition in flight at once, the ones followed. Cleared
    /// whenever the phase returns to [`Ready`](FiringPhase::Ready).
    launched: Vec<(FiringId, TransitionId)>,
    /// A remote net only: the firings among them reported ended, by a
    /// `landed` or `failed` or by the answer itself. Cleared whenever the
    /// phase returns to [`Ready`](FiringPhase::Ready).
    ended: Vec<FiringId>,
    /// How long Repeat Fire rests after a firing inside an inner net, which
    /// is made in one call and may have nothing on the canvas to wait for.
    rest: Duration,
}

impl Stepper {
    /// Where the machine is.
    pub fn phase(&self) -> FiringPhase {
        self.phase
    }

    /// Whether a Fire or a Step is under way.
    pub fn is_busy(&self) -> bool {
        self.phase != FiringPhase::Ready
    }

    /// The transitions of the firings the Fire or Step under way launched,
    /// in the order they were launched, one for each firing; empty while
    /// [`Ready`](FiringPhase::Ready) or
    /// [`Requested`](FiringPhase::Requested).
    pub fn transitions(&self) -> Vec<TransitionId> {
        self.launched
            .iter()
            .map(|&(_, transition)| transition)
            .collect()
    }

    /// Back to [`Ready`](FiringPhase::Ready), forgetting the firings it
    /// followed. Only for a reset, where the net those firings belong to is
    /// being thrown away with them.
    pub(crate) fn reset(&mut self) {
        self.set_phase(FiringPhase::Ready);
        self.asked = None;
        self.rest = Duration::ZERO;
    }

    /// Whether every firing launched in a net in process is over: each has
    /// landed or failed, or its net is no longer `net`, an app having put
    /// another in [`NetRes`].
    fn firings_over(&self, net: &petritype::Net) -> bool {
        self.firings
            .iter()
            .all(|firing| firing.outcome().is_some() || firing.net() != net.id())
    }

    /// Asks for one animated firing, the one the net chooses, as the Fire
    /// button and the `Right` key do. Ignored, not queued, while a Fire or
    /// a Step is under way: a second click during an animation would
    /// otherwise fire a transition the user has not seen chosen yet. Does
    /// nothing if nothing can launch.
    pub fn request_fire(&mut self) {
        if !self.is_busy() {
            self.asked = Some(Action::Fire);
        }
    }

    /// Asks for one animated maximal step, every firing that can start now,
    /// as the Step button and the `S` key do. Ignored, not queued, while a
    /// Fire or a Step is under way. Does nothing if nothing can launch.
    pub fn request_step(&mut self) {
        if !self.is_busy() {
            self.asked = Some(Action::Step);
        }
    }

    /// Moves the machine to `phase`; back at [`Ready`](FiringPhase::Ready),
    /// it forgets the firings it followed.
    pub(crate) fn set_phase(&mut self, phase: FiringPhase) {
        if phase == FiringPhase::Ready {
            self.under_way = None;
            self.launched.clear();
            self.ended.clear();
            self.firings.clear();
        }
        self.phase = phase;
    }

    /// The Fire or Step asked for and not yet taken, if any.
    pub(crate) fn asked(&self) -> Option<Action> {
        self.asked
    }

    /// Takes the Fire or Step asked for, if any.
    pub(crate) fn take_asked(&mut self) -> Option<Action> {
        self.asked.take()
    }

    /// Records that `action` is launching.
    pub(crate) fn begin(&mut self, action: Action) {
        self.under_way = Some(action);
    }

    /// The Fire or Step under way, if any.
    pub(crate) fn under_way(&self) -> Option<Action> {
        self.under_way
    }

    /// The ids and transitions of the firings followed.
    pub(crate) fn launched(&self) -> &[(FiringId, TransitionId)] {
        &self.launched
    }

    /// Follows a firing launched, of `transition`, which its landing or
    /// failure names by `firing`.
    pub(crate) fn follow(&mut self, firing: FiringId, transition: TransitionId) {
        self.launched.push((firing, transition));
    }

    /// Whether `firing` is one the machine follows.
    pub(crate) fn follows(&self, firing: FiringId) -> bool {
        self.launched.iter().any(|&(id, _)| id == firing)
    }

    /// Records that a remote firing followed has been reported ended.
    pub(crate) fn set_ended(&mut self, firing: FiringId) {
        if self.follows(firing) && !self.ended.contains(&firing) {
            self.ended.push(firing);
        }
    }

    /// Whether every remote firing followed has been reported ended.
    pub(crate) fn all_ended(&self) -> bool {
        self.launched.iter().all(|(id, _)| self.ended.contains(id))
    }
}

/// How many resets there have been, and how many firings the nets they
/// threw away still had in flight.
///
/// A transition function on a thread cannot be cancelled, so after a reset
/// it has not returned, and once it does it hands its result to the net it
/// was launched on, which the reset threw away: nothing of it lands in the new net,
/// which launches nothing until it returns. An async function the reset
/// stops runs no more once the step it is in returns.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Generation {
    current: u64,
    discarded: u64,
}

impl Generation {
    /// How many resets there have been.
    pub fn current(&self) -> u64 {
        self.current
    }

    /// How many firings were in flight in a net a reset threw away, their
    /// results never landed in the new one, counted at the reset.
    pub fn discarded(&self) -> u64 {
        self.discarded
    }

    /// Starts a new generation.
    pub(crate) fn bump(&mut self) {
        self.current += 1;
    }

    /// Counts `firings` thrown away at a reset with the net they were in.
    pub(crate) fn discard(&mut self, firings: usize) {
        self.discarded += u64::try_from(firings).unwrap_or(u64::MAX);
    }
}

/// What the viewer launched in a net in process and has not yet seen end:
/// the firings of Fire, Step, Repeat Fire and Activate, and of a launch
/// the inspector asked for, and those of a press of a control that fires
/// or launches, by the control's name. A firing reserved is kept by what
/// launches it, never by what reserved it: it may never be launched.
///
/// [`Net::catch_up`] hands back what it ends, but a launching call lands
/// what has returned before it launches and hands back none of it, so the
/// viewer keeps its own firings to see every failure. Emptied at a reset;
/// a firing of a net an app has taken out of [`NetRes`] is forgotten.
#[derive(Resource, Debug, Default)]
pub(crate) struct Launches {
    own: Vec<Firing>,
    pressed: Vec<(String, Firing)>,
}

impl Launches {
    /// Keeps the firing a press of the control `control` launched.
    pub(crate) fn pressed(&mut self, control: &str, firing: Firing) {
        self.pressed.push((control.to_string(), firing));
    }

    /// Keeps the firing a launch of a reservation the inspector asked for
    /// launched, as Fire's are kept.
    pub(crate) fn launched(&mut self, firing: Firing) {
        self.own.push(firing);
    }

    /// Forgets every firing kept: they belong to a net a reset throws away.
    pub(crate) fn clear(&mut self) {
        self.own.clear();
        self.pressed.clear();
    }
}

/// What a failed firing does to Repeat Fire and the refusal's line, held
/// until the tokens it took are in at its transition on the canvas, as its
/// flash is (DESIGN §4.4): a failure is drawn in, then back, and said once
/// it is in. For either source.
#[derive(Resource, Debug, Default)]
pub(crate) struct HeldFailures(Vec<HeldFailure>);

/// One failure held: its firing, its transition on the canvas (`None` for
/// one not drawn there, which nothing holds), and what it does.
#[derive(Debug)]
struct HeldFailure {
    firing: FiringId,
    transition: Option<TransitionId>,
    then: Then,
}

/// What a failure does once its tokens are in.
#[derive(Debug)]
enum Then {
    /// Repeat Fire stops, if it is still on, saying why in the log.
    StopRepeatFire(String),
    /// The refusal's line says this, of a press.
    TellPress(String),
}

impl HeldFailures {
    /// Repeat Fire stops on the failure of `firing`, of `transition` on the
    /// canvas, once its tokens are in.
    pub(crate) fn stop_repeat_fire(
        &mut self,
        firing: FiringId,
        transition: Option<TransitionId>,
        why: String,
    ) {
        self.0.push(HeldFailure {
            firing,
            transition,
            then: Then::StopRepeatFire(why),
        });
    }

    /// The refusal's line says `text` of a press whose firing `firing`, of
    /// `transition`, failed, once its tokens are in.
    fn tell_press(&mut self, firing: FiringId, transition: TransitionId, text: String) {
        self.0.push(HeldFailure {
            firing,
            transition: Some(transition),
            then: Then::TellPress(text),
        });
    }
}

/// Does what each failure held does once no token its firing took is still
/// on its way in on the canvas: the frame its flash starts.
pub(crate) fn release_failures(
    mut held: ResMut<HeldFailures>,
    mut mode: ResMut<RunMode>,
    mut log: ResMut<ViewerLog>,
    departing: Query<(&Departing, Option<&TakenBy>), Without<InPane>>,
) {
    held.0.retain(|each| {
        if let Some(transition) = each.transition
            && absorbing(departing.iter(), &[(each.firing, transition)])
        {
            return true;
        }
        match &each.then {
            Then::StopRepeatFire(why) if *mode == RunMode::RepeatFire => {
                info!("Repeat Fire stopped: {why}");
                log.warn(format!("Repeat Fire stopped: {why}"));
                *mode = RunMode::Idle;
            }
            Then::StopRepeatFire(why) => debug!("{why}"),
            Then::TellPress(text) => log.fail(text.clone()),
        }
        false
    });
}

/// The failure a firing ended with, if it has ended so, of its own: one
/// cancelled is none.
fn failure(firing: &Firing) -> Option<FiringFailed> {
    firing
        .outcome()?
        .failure()
        .filter(|failed| failed.kind != FailureKind::Cancelled)
        .cloned()
}

/// The [`failure`] of a firing that stops a mode, as one ends the core's
/// runs: one that switched its transition off does not, the net carrying
/// on without it.
fn stopping(firing: &Firing) -> Option<FiringFailed> {
    failure(firing).filter(|failed| !failed.switched_off)
}

/// Lands every firing whose transition function has returned and fails
/// every one out of its time, and launches every try that is due, in the
/// net and in every net inside it ([`Net::catch_up_deep`]), whatever the
/// mode: stopping a mode stops launches, never homecomings. A function the
/// net abandoned that has returned is logged. A firing that fails stops the
/// mode, as a failure stops the core's drivers: its tokens are back where
/// they were, and the net would choose it again; but not one whose failure
/// switched its transition off. A press's firing that fails leaves the mode
/// as it is and says so on the refusal's line, with the control's label and
/// its failure in the words a runner sends ([`refusal`](crate::said::refusal)),
/// as a press refused does. The note, and Repeat Fire's stop, wait until the
/// failure is drawn, once the tokens its firing took are in
/// ([`HeldFailures`]); Activate stops at once.
///
/// What the catch-up itself meets is said on the refusal's line as a launch
/// refused is, and stops the mode, as it stops the library's runs: a try due
/// that the system gives no thread or that no executor takes, which stays
/// due and is asked for again in every frame, and said once while it is
/// refused in the same words; a key of a token that failed as a landing
/// changed a net the token carries, the landing standing; and a panic of
/// the net's own code, an observer's say ([`without_panic`]). What landed
/// beside it is in the event log, and the viewer's own firings say their
/// own ends.
pub(crate) fn catch_up(
    mut mode: ResMut<RunMode>,
    mut net: ResMut<NetRes>,
    mut launches: ResMut<Launches>,
    mut held: ResMut<HeldFailures>,
    mut log: ResMut<ViewerLog>,
    mut refused_last: Local<Option<String>>,
) {
    // A failure is already in the event log, where the mirror shows it.
    let (ended, met) = match without_panic(|| net.0.catch_up_deep()) {
        Ok(Ok(ended)) => (ended, None),
        Ok(Err(error)) => (Vec::new(), Some(Ok(error))),
        Err(payload) => (Vec::new(), Some(Err(payload))),
    };
    let last = refused_last.take();
    match met {
        None => {}
        Some(Ok(error)) => {
            let words = error.to_string();
            if *mode != RunMode::Idle || last.as_ref() != Some(&words) {
                refused(
                    &mut mode,
                    &mut log,
                    &net.0,
                    &error,
                    "a landing met an error",
                );
            }
            *refused_last = Some(words);
        }
        Some(Err(payload)) => {
            let said = crate::said::landing_panicked(payload.as_ref());
            panicked(&mut mode, &mut log, &said);
        }
    }
    let here = net.0.id();
    let launches = &mut *launches;
    let mut pressed = Vec::new();
    launches.pressed.retain(|(control, firing)| {
        if firing.net() != here {
            return false;
        }
        if firing.outcome().is_none() {
            return true;
        }
        pressed.push(firing.clone());
        if let Some(failed) = failure(firing) {
            let label = net
                .0
                .controls()
                .iter()
                .find(|known| known.name() == control)
                .map_or(control.as_str(), |known| known.label());
            held.tell_press(
                firing.id(),
                firing.transition(),
                format!(
                    "{label}: {}",
                    crate::said::refusal(&net.0, &net.0, &NetError::FiringFailed(failed))
                ),
            );
        }
        false
    });
    let mut failed: Vec<(Firing, FiringFailed)> = ended
        .iter()
        .filter(|firing| !pressed.contains(firing))
        .filter_map(|firing| Some((firing.clone(), stopping(firing)?)))
        .collect();
    // Ended by a call that launched, which hands back none of it.
    launches.own.retain(|firing| {
        if firing.net() != here {
            return false;
        }
        let Some(outcome) = firing.outcome() else {
            return true;
        };
        if !ended.contains(firing)
            && outcome.failure().is_some()
            && let Some(failure) = stopping(firing)
        {
            failed.push((firing.clone(), failure));
        }
        false
    });
    for (firing, failure) in failed {
        if *mode == RunMode::RepeatFire && firing.path().is_empty() {
            held.stop_repeat_fire(firing.id(), Some(firing.transition()), failure.to_string());
        } else {
            stop_on_failure(&mut mode, &mut log, &failure);
        }
    }
}

/// Whether Activate, on a net in process, sleeps where the library's run
/// sleeps: nothing can launch, nothing is in flight in the net or any net
/// inside it, and on a clock that moves something a run wakes for is due
/// later ([`sleeps_for_the_clock`]), a firing reserved beside it or not.
/// Meanwhile no frame is asked for it
/// ([`DrawOnChangePlugin`](crate::DrawOnChangePlugin) wakes at the clock's
/// next due instant, that one or sooner).
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClockSleep(pub(crate) bool);

/// Activate: every frame, the net's choice, which takes turns with the
/// nets inside it as a step does; when that is a firing of the net's own,
/// a maximal step of its own transitions beside it, as one step of the
/// core's concurrent run launches. Both are held to the thread limit
/// ([`Launch`]). It goes idle when nothing can launch and nothing
/// is in flight in the net or any net inside it, at quiescence or short of
/// it, where the status line says what the net waits for; but where the
/// library's run sleeps for a clock that moves, Activate sleeps until what
/// is due ([`ClockSleep`]): a timed transition, or the next try or the
/// net-time deadline of a firing between tries, a passive place's net
/// included for those. There it carries on as the run does: the frame's
/// [`catch_up`] launches the tries due and fails what is out of time, and
/// Activate fires what that enables. And beside a function the engine
/// abandoned, which keeps the net from launching, it stays on and waits for
/// the return, as the run does, where the transition of every such function
/// is one a failure switches off ([`Net::function_ending_runs`]).
///
/// A firing inside is launched and landed in the one call, and is that
/// frame's. The maximal step's members are those firable when it starts,
/// which share one priority, and a launch in it lets no other in. A
/// refusal of every launch is said on the refusal's line and stops the mode
/// ([`refuses_every_launch`]), and so does, with a warning, a choice the
/// net cannot make (a priority that is not a finite number, a selector
/// that declines or answers what it was not offered), or a guard, a filter
/// or a priority function that panics, said in the words the Rust runner's
/// run stops with ([`caught`]).
pub(crate) fn activate(
    mut mode: ResMut<RunMode>,
    executor: Res<Executor>,
    mut net: ResMut<NetRes>,
    mut launches: ResMut<Launches>,
    mut log: ResMut<ViewerLog>,
    mut sleep: ResMut<ClockSleep>,
) {
    if *mode != RunMode::Activate {
        sleep.0 = false;
        return;
    }
    // The catch-up of the frame it returns in tells the return, and the net
    // launches again.
    if net.0.function_still_running().is_some() && net.0.function_ending_runs().is_none() {
        sleep.0 = false;
        return;
    }
    let launch = executor.launch();
    let chosen = match caught(RUN_ACT, || net.0.fire_with(None, launch)) {
        Ok(chosen) => chosen,
        Err(said) => {
            panicked(&mut mode, &mut log, &said);
            return;
        }
    };
    let firing = match chosen {
        Ok(Some(firing)) => {
            sleep.0 = false;
            firing
        }
        // Nothing that can launch anywhere: the mode goes idle once nothing
        // is in flight either, in the net or any net inside it, as a run
        // waits for every firing in flight in its tree, a try the catch-up
        // launched among them; unless the net waits for a clock that moves,
        // when it sleeps until what is due. What is enabled may still wait,
        // for a launch say, where a run ends short of quiescence; the
        // status line says so.
        Ok(None) => {
            let in_flight = net.0.in_flight_summary().in_flight > 0;
            sleep.0 = !in_flight && sleeps_for_the_clock(&net.0);
            if !in_flight && !sleep.0 {
                *mode = RunMode::Idle;
            }
            return;
        }
        Err(error) => {
            refused(&mut mode, &mut log, &net.0, &error, "Activate stopped");
            return;
        }
    };
    if !firing.path().is_empty() {
        // A firing inside, launched and landed in the call: this frame's.
        if let Some(failed) = stopping(&firing) {
            stop_on_failure(&mut mode, &mut log, &failed);
        }
        return;
    }
    // A firing reserved waits for its launch, and is kept by what launches
    // it.
    let launched =
        std::iter::once(firing).chain(match caught(STEP_ACT, || net.0.step_with(launch)) {
            Ok(Ok(firings)) => firings,
            Ok(Err(error)) => {
                refused(&mut mode, &mut log, &net.0, &error, "Activate stopped");
                Vec::new()
            }
            Err(said) => {
                panicked(&mut mode, &mut log, &said);
                Vec::new()
            }
        });
    launches
        .own
        .extend(launched.filter(|firing| !firing.is_reserved()));
}

/// Fire, Step and Repeat Fire: one phase of the [`Stepper`] per frame at
/// most. Fire and Step wait for the net's own firings in flight, Repeat Fire
/// for those of every net inside as well. A launch refused, or a guard, a filter or a priority function
/// that panics ([`caught`]), is said on the refusal's line and stops Repeat
/// Fire.
#[allow(clippy::too_many_arguments)]
pub(crate) fn step(
    mut commands: Commands,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
    (executor, pace, time): (Res<Executor>, Res<Pace>, Res<Time>),
    mut net: ResMut<NetRes>,
    (mut launches, mut log): (ResMut<Launches>, ResMut<ViewerLog>),
    animating: Query<(), With<Tween>>,
    departing: Query<(&Departing, Option<&TakenBy>)>,
    mut places: Query<(Entity, &mut PlaceView), Without<InPane>>,
) {
    match stepper.phase {
        FiringPhase::Ready => {
            let Some(action) = next_action(*mode, &stepper) else {
                return;
            };
            // One Fire or Step at a time: wait out the animation, and
            // anything Activate left in the air. Repeat Fire waits for what
            // is in flight in a net inside too, whose landing may let the
            // net fire again, where it would else find nothing and stop.
            let in_flight = if *mode == RunMode::RepeatFire {
                net.0.in_flight_summary().in_flight > 0
            } else {
                !net.0.in_flight().is_empty()
            };
            if !animating.is_empty() || in_flight {
                return;
            }
            if !stepper.rest.is_zero() {
                stepper.rest = stepper.rest.saturating_sub(time.delta());
                return;
            }
            stepper.take_asked();
            let launch = executor.launch();
            let act = match action {
                Action::Fire => FIRE_ACT,
                Action::Step => STEP_ACT,
            };
            let firings = caught(act, || match action {
                // One firing, the net's choice, which takes turns with the
                // nets inside it by its places' stepping rules (DESIGN §5).
                Action::Fire => net
                    .0
                    .fire_with(None, launch)
                    .map(|fired| fired.into_iter().collect()),
                // Every firing of the net's own that can start now.
                Action::Step => net.0.step_with(launch),
            });
            let firings: Vec<Firing> = match firings {
                Ok(Ok(firings)) => firings,
                // The net's own code panicked: said as a runner's answer
                // is, and Repeat Fire stops.
                Err(said) => {
                    panicked(&mut mode, &mut log, &said);
                    return;
                }
                // Refused whatever it would launch, or a choice the net
                // cannot make: Repeat Fire stops, as a runner's `fire`
                // refused or answered with an error stops it.
                Ok(Err(error)) => {
                    let what = match action {
                        Action::Fire => "Fire fired nothing",
                        Action::Step => "Step fired nothing",
                    };
                    refused(&mut mode, &mut log, &net.0, &error, what);
                    return;
                }
            };
            // With nothing that can launch anywhere, there is nothing to
            // do; what is firable may wait for a firing in flight
            // elsewhere, or for a thread, which the status line says.
            if firings.is_empty() {
                if *mode == RunMode::RepeatFire {
                    *mode = RunMode::Idle;
                }
                return;
            }
            for firing in firings {
                // A firing inside, launched and landed in the call, which
                // may have nothing on the canvas to wait for: Repeat Fire
                // rests a step's move before the next. A failure there is in
                // the event log, where the mirror shows it, and stops Repeat
                // Fire.
                if !firing.path().is_empty() {
                    if let Some(failed) = stopping(&firing) {
                        stop_on_failure(&mut mode, &mut log, &failed);
                    }
                    stepper.rest = pace.step_tween;
                    continue;
                }
                // A firing reserved is no quiescence, and nothing to follow:
                // its tokens stay drawn where they stood until its launch,
                // which may never come. Repeat Fire fires again.
                if firing.is_reserved() {
                    continue;
                }
                stepper.follow(firing.id(), firing.transition());
                stepper.firings.push(firing.clone());
                launches.own.push(firing);
            }
            if stepper.launched.is_empty() {
                stepper.set_phase(FiringPhase::Ready);
            } else {
                stepper.begin(action);
                stepper.set_phase(FiringPhase::Absorbing);
            }
        }
        // Only the remote machine asks a net process and waits to hear what
        // it launched; a net in process launches on the spot.
        FiringPhase::Requested => {}
        FiringPhase::Absorbing => {
            if absorbing(departing.iter(), stepper.launched()) {
                return;
            }
            let next = if stepper.firings_over(&net.0) {
                FiringPhase::Settling
            } else {
                FiringPhase::Running
            };
            stepper.set_phase(next);
        }
        // A firing ends when the net lands it or fails it, in this frame's
        // catch-up or any call of the net, or goes with its net when an app
        // puts another in its place. Another firing of the same transition,
        // which Activate may have launched beside it, is not waited for.
        FiringPhase::Running => {
            if stepper.firings_over(&net.0) {
                stepper.set_phase(FiringPhase::Settling);
            }
        }
        FiringPhase::Settling => {
            if !animating.is_empty() {
                return;
            }
            clear_highlights(&mut commands, &mut places);
            stepper.set_phase(FiringPhase::Ready);
        }
    }
}

/// What the [`Stepper`] launches next while it is ready: Fire under Repeat
/// Fire, else the Fire or Step asked for, if any.
pub(crate) fn next_action(mode: RunMode, stepper: &Stepper) -> Option<Action> {
    if mode == RunMode::RepeatFire {
        Some(Action::Fire)
    } else {
        stepper.asked()
    }
}

/// Whether a token one of the firings `firings` took is still on its way
/// to its transition, which [`FiringPhase::Absorbing`] waits for. A token
/// another firing of the same transition took, which its auto-concurrency
/// lets be in flight beside them, does not hold it.
pub(crate) fn absorbing<'a>(
    departing: impl IntoIterator<Item = (&'a Departing, Option<&'a TakenBy>)>,
    firings: &[(FiringId, TransitionId)],
) -> bool {
    departing.into_iter().any(|(token, taken_by)| {
        firings.iter().any(|&(firing, transition)| {
            token.transition == transition && taken_by.is_none_or(|by| by.0 == firing)
        })
    })
}

/// What the controls of a simulated clock ask of it (DESIGN §5): Advance,
/// to the next instant something is due; the clock rate's `slower` and
/// `faster`, the next rate of [`CLOCK_RATES`] down or up; `stand still`,
/// rate 0; and a rate typed. A net in process does it at once
/// ([`move_clock`]), a remote net is sent `advance` or `set_clock_rate`
/// ([`drive::move_clock`](crate::remote::drive::move_clock)); a read-only
/// view does neither.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub(crate) enum ClockRequest {
    Advance,
    Slower,
    Faster,
    StandStill,
    Rate(f64),
}

/// The rates the clock rate's `slower` and `faster` step through: 0, a
/// clock that stands still, then from half of real time to an hour a
/// second. A rate typed may be any other.
pub(crate) const CLOCK_RATES: [f64; 12] = [
    0.0, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0, 3600.0,
];

/// The rate a request asks for, given the clock's rate now, `None` for
/// the real clock: `None` for Advance, and for `slower` or `faster` on the
/// real clock or past either end of [`CLOCK_RATES`].
pub(crate) fn wanted_rate(request: ClockRequest, rate: Option<f64>) -> Option<f64> {
    match request {
        ClockRequest::Advance => None,
        ClockRequest::StandStill => Some(0.0),
        ClockRequest::Rate(rate) => Some(rate),
        ClockRequest::Faster => {
            let rate = rate?;
            CLOCK_RATES.into_iter().find(|step| *step > rate)
        }
        ClockRequest::Slower => {
            let rate = rate?;
            CLOCK_RATES.into_iter().rev().find(|step| *step < rate)
        }
    }
}

/// Does what the controls of a simulated clock ask of a net in process:
/// [`Net::advance`], or [`Net::set_clock_rate`]. A refusal is said on the
/// refusal's line, as a launch refused is, in the library's words with each net
/// they name named as a runner names it ([`refusal`](crate::said::refusal)),
/// `due_first` and `clock_not_simulated` among them.
pub(crate) fn move_clock(
    mut requests: MessageReader<ClockRequest>,
    mut net: ResMut<NetRes>,
    mut log: ResMut<ViewerLog>,
) {
    for &request in requests.read() {
        let done = match request {
            ClockRequest::Advance => net.0.advance().map(|_| ()),
            other => match wanted_rate(other, net.0.clock_rate()) {
                Some(rate) => net.0.set_clock_rate(rate),
                None => Ok(()),
            },
        };
        if let Err(error) = done {
            info!("{error}");
            log.refuse(crate::marked::refusal_said(&net.0, &net.0, &error));
        }
    }
}

/// Whether a run of the net at rest would sleep for its clock: on the real
/// clock or a simulated one at a rate above 0, with something a run wakes
/// for due later ([`Net::due_later`], which the library's run and the
/// runner's go by), a firing reserved beside it or not. What has come due in
/// a net a firing holds is no such thing, since the clock brings nothing
/// about there: the run ends, saying it waits for it. A guard that panics as
/// the net is asked says so where the net next chooses.
pub(crate) fn sleeps_for_the_clock(net: &Net) -> bool {
    let due_later = std::panic::AssertUnwindSafe(|| net.due_later());
    net.clock_rate() != Some(0.0)
        && std::panic::catch_unwind(due_later).is_ok_and(|due| due.is_some())
}

/// A launch of the net's choice that the net refused, which it would
/// refuse again next frame, so the mode stops, as a runner's running net
/// stops. Every refusal of `net` is said on the refusal's line in the
/// library's words as a runner sends them ([`refusal`](crate::said::refusal)),
/// and logged: one that refuses every launch ([`refuses_every_launch`]) as
/// news; any other as a warning, after `what`, or, where what the call did
/// stands or may ([`may_stand`]), a key's failure or a choice the net cannot
/// make (`NetError::SelectionFailed`) among them, as `failed`.
fn refused(mode: &mut RunMode, log: &mut ViewerLog, net: &Net, error: &NetError, what: &str) {
    if refuses_every_launch(error) {
        info!("{error}");
    } else if may_stand(crate::reader::net_code(error)) {
        // What the call launched or landed stands.
        warn!("failed: {error}");
    } else {
        warn!("{what}: {error}");
    }
    let said = crate::marked::refusal_said(net, net, error);
    log.tell(said, may_stand(crate::reader::net_code(error)), None);
    *mode = RunMode::Idle;
}

/// What the Rust runner names Fire's call in its words for a panic the call
/// meets: its `fire`.
const FIRE_ACT: &str = "a firing";
/// The same of Step's call, its `step`, and of the maximal step Activate
/// launches beside a firing.
const STEP_ACT: &str = "a step";
/// The same of Activate's choice, a turn of its run.
const RUN_ACT: &str = "the run's next firing";

/// `call`, a launching call on a net in process, with a panic of the net's
/// own code caught, a guard's, a filter's or a priority function's, which
/// the library lets go on, as the Rust runner catches it: `Err` with the
/// runner's words for it, `act` naming the call
/// ([`panicked`](crate::said::panicked)). A key that failed as what the call
/// landed changed a net its token carries is the call's error
/// ([`without_panic`]). The net is left as the library leaves it.
fn caught<T>(
    act: &str,
    call: impl FnOnce() -> Result<T, NetError>,
) -> Result<Result<T, NetError>, String> {
    without_panic(call).map_err(|payload| crate::said::panicked(act, payload.as_ref()))
}

/// What a panic goes on with.
pub(crate) type Payload = Box<dyn std::any::Any + Send>;

/// `call`, a call on a net in process, with a panic that would go on out of
/// it, and stop the viewer, caught. A key that failed as a net its token
/// carries changed, by what the call landed say, the library tells by a
/// panic too, its payload the [`KeyRefused`], the call having done all it
/// would have done: it is the call's error, [`NetError::KeyRefused`]. Any
/// other panic is the net's own code's: `Err` with its payload.
pub(crate) fn without_panic<T>(
    call: impl FnOnce() -> Result<T, NetError>,
) -> Result<Result<T, NetError>, Payload> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)) {
        Ok(came_to) => Ok(came_to),
        Err(payload) => payload.downcast::<KeyRefused>().map(|refused| {
            Err(NetError::KeyRefused {
                refused,
                also: Box::default(),
            })
        }),
    }
}

/// A launching call that the net's own code panicked in, `said` in the
/// Rust runner's words: said on the refusal's line and logged as that
/// runner's `net_function_failed` is ([`refused`](crate::remote::drive::refused)),
/// and the mode stops, as a runner's running net stops.
fn panicked(mode: &mut RunMode, log: &mut ViewerLog, said: &str) {
    crate::remote::drive::refused(log, &ErrorBody::of("net_function_failed", said));
    *mode = RunMode::Idle;
}

/// Whether the net refuses every launch, whatever would be chosen: while a
/// function the engine abandoned has not returned, in the net or a net inside
/// it, or a net it replaced at a reset (`NetError::FunctionStillRunning`),
/// or when no thread can be had for a transition function
/// (`NetError::ThreadUnavailable`).
fn refuses_every_launch(error: &NetError) -> bool {
    matches!(
        error,
        NetError::FunctionStillRunning(_) | NetError::ThreadUnavailable(_)
    )
}

/// Stops Repeat Fire or Activate on a failed firing, as a failure stops
/// the core's drivers and a runner's running net; a single Fire or Step
/// leaves the mode as it was.
fn stop_on_failure(mode: &mut RunMode, log: &mut ViewerLog, failure: &dyn std::fmt::Display) {
    if *mode == RunMode::Idle {
        debug!("{failure}");
    } else {
        let button = match mode {
            RunMode::RepeatFire => "Repeat Fire",
            _ => "Activate",
        };
        let stopped = format!("{button} stopped: {failure}");
        info!("{stopped}");
        log.warn(stopped);
        *mode = RunMode::Idle;
    }
}

/// Puts every place back to [`PlaceState::Idle`] and drops its
/// [`PlaceFlash`]: what a Fire or a Step does when its animation is over,
/// for either source.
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A launch the net refuses is noted for the refusal's line in the
    /// library's words as a runner sends them, a net inside named as the
    /// wire names it, and stops the mode.
    #[test]
    fn a_launch_refused_is_noted_as_a_runner_sends_it_and_stops_the_mode() {
        use petritype::{Lent, Net, NetBuilder, Priority, TakeArc};
        let mut wheel = NetBuilder::new();
        let spokes = wheel.place::<u32>("Spokes");
        wheel.seed(spokes, [1]);
        wheel
            .transition(
                "Turn",
                (TakeArc::new(spokes).named("spokes"),),
                (),
                |_: Lent<u32>| (),
            )
            .priority(Priority::function("wobble", ("spokes",), |_: &u32| {
                f64::NAN
            }));
        let mut b = NetBuilder::new();
        let wheels = b.place_nested::<Net>("Wheels");
        b.seed(wheels, [wheel.build().expect("a wheel")]);
        let mut cart = b.build().expect("a cart");
        let token = cart.tokens(wheels.id()).next().expect("the wheel").0;
        let wheel = cart.nested(wheels.id(), token).expect("its net")[0].1.id();
        let error = cart.fire(None).expect_err("no choice can be made");
        let (mut mode, mut log) = (RunMode::Activate, ViewerLog::default());
        refused(&mut mode, &mut log, &cart, &error, "Activate stopped");
        assert_eq!(mode, RunMode::Idle);
        assert_eq!(
            log.refusal().map(str::to_string),
            Some(format!(
                "the priority of transition \"Turn\" inside the net with nested_id {wheel} is \
                 NaN, which ranks neither above nor below any other, so no transition can be \
                 chosen by it. A priority is a finite number"
            ))
        );
    }

    /// The firings the viewer keeps go when they end, and so do those of a
    /// net an app has taken out of `NetRes`, which nothing will end.
    #[test]
    fn the_firings_kept_go_with_a_net_taken_away() {
        use bevy::ecs::system::RunSystemOnce;
        use petritype::{Lent, Net, NetBuilder, TakeArc};

        use crate::gate::Gate;
        let net = |gate: &Gate| -> (Net, TransitionId) {
            let moving = gate.clone();
            let mut b = NetBuilder::new();
            let a = b.place::<u32>("A");
            let out = b.place::<u32>("B");
            b.seed(a, [1]);
            let t = b
                .transition(
                    "Move",
                    (TakeArc::new(a).named("n"),),
                    (out.named("out").passing_on("n"),),
                    move |n: Lent<u32>| {
                        moving.wait();
                        (n.pass_on(),)
                    },
                )
                .id();
            (b.build().expect("the net builds"), t)
        };
        let gate = Gate::default();
        let (mut first, t) = net(&gate);
        let firing = first.fire(t).expect("Move launches").expect("named");
        let mut world = World::new();
        world.insert_resource(NetRes(first));
        world.init_resource::<RunMode>();
        world.init_resource::<HeldFailures>();
        world.init_resource::<ViewerLog>();
        world.init_resource::<Launches>();
        world.resource_mut::<Launches>().own.push(firing);
        world.run_system_once(catch_up).expect("the system runs");
        assert_eq!(world.resource::<Launches>().own.len(), 1, "in flight");

        world.insert_resource(NetRes(net(&Gate::opened()).0));
        world.run_system_once(catch_up).expect("the system runs");
        assert!(world.resource::<Launches>().own.is_empty(), "gone with it");
        gate.open();
    }

    /// A Fire or a Step whose firing was reserved follows nothing: the
    /// firing waits for its launch, which may never come, so the stepper is
    /// ready again at once. Under Repeat Fire a reservation is no
    /// quiescence: Fire goes on, reserving the new job, and stops only when
    /// nothing can be fired. Activate keeps no reservation among the
    /// firings it launched, and goes idle with only reservations left.
    #[test]
    fn a_fire_or_a_step_that_only_reserved_leaves_the_stepper_ready() {
        use petritype::{Lent, NetBuilder, TakeArc};

        use crate::mirror::MirrorPlugin;
        use bevy::time::TimeUpdateStrategy;

        let mut b = NetBuilder::new();
        // Exposed, so that the test puts a new job in from outside.
        b.exposed();
        let jobs = b.place::<u32>("Jobs");
        b.seed(jobs, [1, 2, 3]);
        let approve = b
            .transition(
                "Approve",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .auto_concurrency(3)
            .waits_for_launch()
            .id();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(b.build().expect("the net builds")))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            });
        app.update();
        let reserved = |app: &App| app.world().resource::<NetRes>().0.firings_reserved().len();

        app.world_mut().resource_mut::<Stepper>().request_fire();
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(reserved(&app), 1, "Fire reserved one");
        assert!(
            !app.world().resource::<Stepper>().is_busy(),
            "Fire follows no reservation"
        );
        app.world_mut().resource_mut::<Stepper>().request_step();
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(reserved(&app), 3, "Step reserved the other two");
        assert!(
            !app.world().resource::<Stepper>().is_busy(),
            "Step follows no reservation"
        );

        // Two launched and landed: their jobs are gone, and one is reserved.
        let world = app.world_mut();
        for _ in 0..2 {
            let firing = world
                .resource_mut::<NetRes>()
                .0
                .launch_with(approve, petritype::control::Value::None, Launch::WAIT)
                .expect("launched");
            assert!(firing.outcome().is_some_and(petritype::Outcome::landed));
        }
        world.resource_mut::<NetRes>().0.put(jobs, 4);
        *world.resource_mut::<RunMode>() = RunMode::RepeatFire;
        for _ in 0..6 {
            app.update();
        }
        assert_eq!(reserved(&app), 2, "Repeat Fire reserved the new job");
        assert_eq!(
            *app.world().resource::<RunMode>(),
            RunMode::Idle,
            "and stopped with nothing left to fire"
        );
        assert!(!app.world().resource::<Stepper>().is_busy());
        assert!(
            app.world().resource::<Launches>().own.is_empty(),
            "a reservation is kept by what launches it"
        );

        // Activate reserves the last job, keeps nothing, and goes idle.
        let world = app.world_mut();
        for _ in 0..2 {
            world
                .resource_mut::<NetRes>()
                .0
                .launch_with(approve, petritype::control::Value::None, Launch::WAIT)
                .expect("launched");
        }
        world.resource_mut::<NetRes>().0.put(jobs, 5);
        *world.resource_mut::<RunMode>() = RunMode::Activate;
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(reserved(&app), 1, "Activate reserved the new job");
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        assert!(
            app.world().resource::<Launches>().own.is_empty(),
            "Activate keeps no reservation"
        );
    }

    /// A launch the inspector asked for is kept as Fire's firings are: under
    /// the blocking executor it fails within the launch call, which hands
    /// back none of it to the next catch-up, and its failure still stops
    /// Activate, as any firing's does. The press of the fire control that
    /// reserved it keeps nothing: its failure is not said as that press's.
    #[test]
    fn a_launch_from_the_inspector_is_kept_and_its_failure_stops_activate() {
        use bevy::ecs::system::RunSystemOnce;
        use petritype::control::{Control, Value};
        use petritype::{Lent, NetBuilder, TakeArc};

        use crate::reader::NetEvents;

        let mut b = NetBuilder::new();
        let jobs = b.place::<u32>("Jobs");
        b.seed(jobs, [1]);
        let approve = b
            .transition(
                "Approve",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| Err::<(), _>(std::io::Error::other("the desk is shut")),
            )
            .waits_for_launch()
            .id();
        b.control(Control::fire("reserve", "Reserve", approve));
        let mut world = World::new();
        world.insert_resource(NetRes(b.build().expect("the net builds")));
        world.insert_resource(Executor::Blocking);
        world.insert_resource(RunMode::Activate);
        world.init_resource::<HeldFailures>();
        world.init_resource::<ViewerLog>();
        world.init_resource::<Launches>();
        world.init_resource::<ViewerLog>();
        world
            .run_system_once(|mut net: NetEvents| net.press("reserve", Value::None))
            .expect("the system runs");
        assert_eq!(world.resource::<NetRes>().0.firings_reserved().len(), 1);
        let refused = world
            .run_system_once(move |mut net: NetEvents| net.launch(None, approve))
            .expect("the system runs");
        assert_eq!(refused, None, "launched");
        assert_eq!(
            world.resource::<NetRes>().0.counts().failed,
            1,
            "failed in the call"
        );
        world.run_system_once(catch_up).expect("the system runs");
        world
            .run_system_once(release_failures)
            .expect("the system runs");
        assert_eq!(*world.resource::<RunMode>(), RunMode::Idle);
        assert_eq!(
            world.resource::<ViewerLog>().refusal(),
            None,
            "not said as the press that reserved it"
        );
    }

    /// `Double`, whose async function waits at `gate`, then doubles the
    /// number it takes from `Inbox` into `Out`, on a resettable net that
    /// calls `returned` as a function returns, and is given no spawner.
    fn doubling(
        gate: &crate::gate::AsyncGate,
        returned: std::sync::mpsc::Sender<()>,
    ) -> (Net, TransitionId, petritype::PlaceRef<u32>) {
        use petritype::{Loan, NetBuilder, TakeArc};
        let gate = gate.clone();
        let mut b = NetBuilder::new();
        b.resettable();
        let inbox = b.place::<u32>("Inbox");
        let out = b.place::<u32>("Out");
        b.seed(inbox, [21]);
        let double = b
            .transition_async(
                "Double",
                (TakeArc::new(inbox).named("n"),),
                (out.named("out"),),
                move |n: Loan<u32>| {
                    let gate = gate.clone();
                    async move {
                        gate.passed().await;
                        (*n * 2,)
                    }
                },
            )
            .id();
        let mut net = b.build().expect("the net builds");
        let returned = std::sync::Mutex::new(returned);
        net.wake_on_return(move || {
            let _ = returned
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send(());
        });
        (net, double, out)
    }

    /// An app with the mirror on `net`, launching without waiting, its
    /// moves taking no time, one frame in.
    fn async_app(net: Net) -> App {
        use crate::mirror::MirrorPlugin;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Threads)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            });
        app.update();
        app
    }

    /// The viewer gives a net in process that has no spawner one on Bevy's
    /// task pool: a Fire launches an async function there, which takes no
    /// thread of the net's and waits at its gate across frames, the firing
    /// in flight; once it has returned, the next frame's catch-up lands it,
    /// and the mirror draws its token. Nothing waits on the machine's
    /// speed: the test waits for the function's return itself.
    #[test]
    fn an_async_function_on_bevys_task_pool_lands_at_a_frames_catch_up() {
        let gate = crate::gate::AsyncGate::default();
        let (returned, came) = std::sync::mpsc::channel();
        let (net, double, out) = doubling(&gate, returned);
        let mut app = async_app(net);

        app.world_mut().resource_mut::<Stepper>().request_fire();
        for _ in 0..3 {
            app.update();
        }
        let net = &app.world().resource::<NetRes>().0;
        assert_eq!(net.counts().launched, 1, "launched on the pool");
        assert_eq!(net.counts().landed, 0, "waiting at its gate");
        assert!(net.threads_in_use().is_empty(), "it takes no thread");
        assert!(net.in_flight().contains(&double));
        assert!(came.try_recv().is_err(), "not returned");

        gate.open();
        came.recv_timeout(Duration::from_secs(60))
            .expect("the function returns on the pool");
        app.update();
        let net = &app.world().resource::<NetRes>().0;
        assert_eq!(net.counts().landed, 1, "landed at that frame's catch-up");
        let doubled: Vec<u32> = net
            .tokens(out.id())
            .filter_map(|(_, value)| value.downcast_ref::<u32>().copied())
            .collect();
        assert_eq!(doubled, [42]);
        let mut drawn = app.world_mut().query::<&crate::view::TokenView>();
        assert_eq!(
            drawn
                .iter(app.world())
                .filter(|token| token.place == out.id())
                .count(),
            1,
            "the mirror draws it"
        );
    }

    /// `Pack`, whose async function sends `ran_on` the thread it runs on and
    /// passes a box from `Boxes` to `Packed`, on a resettable net given no
    /// spawner.
    fn reporting(ran_on: std::sync::mpsc::Sender<std::thread::Thread>) -> Net {
        use petritype::{Loan, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        b.resettable();
        let boxes = b.place::<u32>("Boxes");
        let packed = b.place::<u32>("Packed");
        b.seed(boxes, [1, 2]);
        b.transition_async(
            "Pack",
            (TakeArc::new(boxes).named("box"),),
            (packed.named("box").passing_on("box"),),
            move |boxed: Loan<u32>| {
                let ran_on = ran_on.clone();
                async move {
                    let _ = ran_on.send(std::thread::current());
                    (boxed.pass_on(),)
                }
            },
        );
        b.build().expect("the net builds")
    }

    /// A net handed over with no spawner is given one on Bevy's task pool,
    /// at the first frame that holds it: its async function runs on a
    /// thread of the pool for async work.
    #[test]
    fn a_net_handed_over_with_no_spawner_is_given_bevys() {
        let (ran_on, came) = std::sync::mpsc::channel();
        let net = reporting(ran_on);
        assert!(!net.has_spawner());
        let mut app = async_app(net);
        app.world_mut().resource_mut::<Stepper>().request_fire();
        app.update();
        let thread = came
            .recv_timeout(Duration::from_secs(60))
            .expect("the function runs on the pool");
        assert!(
            thread
                .name()
                .is_some_and(|name| name.starts_with("Async Compute Task Pool")),
            "{thread:?}"
        );
    }

    /// A net handed over with a spawner of its program's keeps it, the
    /// first, one swapped into `NetRes` and one a reset builds alike: its
    /// async function is handed to that executor, here a queue the test
    /// runs on its own thread, never to Bevy's task pool.
    #[test]
    fn a_net_handed_over_with_a_spawner_keeps_it() {
        use crate::reset::{NetFactory, ResetNet};
        let queue = crate::gate::TaskQueue::default();
        let (ran_on, came) = std::sync::mpsc::channel();
        let on_queue = {
            let queue = queue.clone();
            move |ran_on| {
                let mut net = reporting(ran_on);
                net.set_spawner(queue.spawner()).expect("the outermost net");
                net
            }
        };
        let mut app = async_app(on_queue(ran_on.clone()));
        let (factory, sender) = (on_queue.clone(), std::sync::Mutex::new(ran_on.clone()));
        app.insert_resource(NetFactory::new(move || {
            let ran_on = sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            Ok::<_, petritype::BuildError>(factory(ran_on))
        }));
        // What the queue was handed, the thread the function ran on, and
        // whether it landed.
        let fire_and_run = |app: &mut App| {
            app.world_mut().resource_mut::<Stepper>().request_fire();
            app.update();
            let handed = queue.run();
            app.update();
            let ran = came.try_recv().ok().map(|thread| thread.id());
            let landed = app.world().resource::<NetRes>().0.counts().landed;
            (handed, ran, landed)
        };
        let here = Some(std::thread::current().id());
        assert_eq!(fire_and_run(&mut app), (1, here, 1), "the first net");

        app.insert_resource(NetRes(on_queue(ran_on)));
        app.update();
        assert_eq!(fire_and_run(&mut app), (1, here, 1), "a net swapped in");

        app.world_mut().write_message(ResetNet);
        app.update();
        assert_eq!(fire_and_run(&mut app), (1, here, 1), "a net a reset built");
    }

    /// A net swapped into `NetRes`, and one a reset builds, with no spawner
    /// is given Bevy's too: once each, at the first frame that holds it.
    #[test]
    fn a_net_swapped_in_or_built_by_a_reset_is_given_the_spawner() {
        use crate::reset::{NetFactory, ResetNet};
        let gate = crate::gate::AsyncGate::default();
        gate.open();
        let (returned, came) = std::sync::mpsc::channel();
        let (first, ..) = doubling(&gate, returned.clone());
        let mut app = async_app(first);
        let built = gate.clone();
        let sender = std::sync::Mutex::new(returned.clone());
        app.insert_resource(NetFactory::new(move || {
            let returned = sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            Ok::<_, petritype::BuildError>(doubling(&built, returned).0)
        }));
        let fire_and_land = |app: &mut App, came: &std::sync::mpsc::Receiver<()>| {
            app.world_mut().resource_mut::<Stepper>().request_fire();
            app.update();
            came.recv_timeout(Duration::from_secs(60))
                .expect("the function returns on the pool");
            app.update();
            let net = &app.world().resource::<NetRes>().0;
            (net.counts().launched, net.counts().landed)
        };
        assert_eq!(fire_and_land(&mut app, &came), (1, 1), "the first net");

        app.insert_resource(NetRes(doubling(&gate, returned).0));
        app.update();
        assert_eq!(fire_and_land(&mut app, &came), (1, 1), "a net swapped in");

        app.world_mut().write_message(ResetNet);
        app.update();
        assert_eq!(
            fire_and_land(&mut app, &came),
            (1, 1),
            "a net a reset built"
        );
    }

    /// A reset stops an async function the old net has in flight, waiting
    /// for what never comes, rather than leaving it to keep the new net
    /// from launching: the old net cancels its firings, its future is
    /// dropped, and the new net launches.
    #[test]
    fn a_reset_stops_an_async_function_that_waits() {
        use crate::reset::{NetFactory, ResetNet};
        /// Says when the future that holds it is dropped.
        struct Dropped(std::sync::mpsc::Sender<()>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let never = crate::gate::AsyncGate::default();
        let (polled, first_poll) = std::sync::mpsc::channel::<()>();
        let (dropped, gone) = std::sync::mpsc::channel::<()>();
        let (polled, dropped) = (
            std::sync::Mutex::new(polled),
            std::sync::Mutex::new(dropped),
        );
        let build = move || {
            let lock = |sender: &std::sync::Mutex<std::sync::mpsc::Sender<()>>| {
                sender
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone()
            };
            let (never, polled, dropped) = (never.clone(), lock(&polled), lock(&dropped));
            let mut b = petritype::NetBuilder::new();
            b.resettable();
            let inbox = b.place::<u32>("Inbox");
            b.seed(inbox, [1]);
            b.transition_async(
                "Wait",
                (petritype::TakeArc::new(inbox).named("n"),),
                (),
                move |_: petritype::Loan<u32>| {
                    let (never, polled) = (never.clone(), polled.clone());
                    let guard = Dropped(dropped.clone());
                    async move {
                        let _guard = guard;
                        let _ = polled.send(());
                        never.passed().await;
                    }
                },
            );
            b.build()
        };
        let build = std::sync::Arc::new(build);
        let mut app = async_app(build().expect("the net builds"));
        let factory = std::sync::Arc::clone(&build);
        app.insert_resource(NetFactory::new(move || factory()));
        app.world_mut().resource_mut::<Stepper>().request_fire();
        app.update();
        first_poll
            .recv_timeout(Duration::from_secs(60))
            .expect("the function begins on the pool");

        app.world_mut().write_message(ResetNet);
        app.update();
        gone.recv_timeout(Duration::from_secs(60))
            .expect("the reset stops the function");
        app.update();
        let net = &mut app.world_mut().resource_mut::<NetRes>().0;
        assert!(net.abandoned().is_empty(), "nothing runs on");
        assert!(
            net.fire(None).expect("the new net launches").is_some(),
            "the new net launches"
        );
    }

    #[test]
    fn setting_the_step_move_keeps_activates_at_the_default_ratio_and_clamps() {
        let mut pace = Pace::default();
        assert_eq!(
            (pace.step_tween, pace.activate_tween),
            (Duration::from_millis(700), Duration::from_millis(200))
        );
        pace.set_step_tween(Duration::from_millis(1400));
        assert_eq!(
            (pace.step_tween, pace.activate_tween),
            (Duration::from_millis(1400), Duration::from_millis(400))
        );
        pace.set_step_tween(Duration::from_millis(3500));
        assert_eq!(pace.activate_tween, Duration::from_millis(1000));
        pace.set_step_tween(Duration::from_millis(30));
        assert_eq!(pace.step_tween, Pace::MIN_STEP_TWEEN);
        assert_eq!(
            pace.activate_tween,
            Duration::from_nanos(28_571_428),
            "100 ms * 2 / 7"
        );
        pace.set_step_tween(Duration::from_secs(60));
        assert_eq!(pace.step_tween, Pace::MAX_STEP_TWEEN);
        assert_eq!(pace.activate_tween, Duration::from_nanos(1_428_571_428));
        assert_eq!(pace.tween_for(RunMode::Activate), pace.activate_tween);
        assert_eq!(pace.tween_for(RunMode::RepeatFire), pace.step_tween);
    }

    mod props {
        use super::*;
        use petritype::TokenId;
        use proptest::prelude::*;

        #[derive(Debug, Clone)]
        enum StepperOp {
            RequestFire,
            RequestStep,
            TakeAsked,
            Begin { action: Action, phase: FiringPhase },
            Follow { firing: u64, transition: u32 },
            SetEnded { firing: u64 },
            SetPhase(FiringPhase),
            Reset,
        }

        fn action_strategy() -> BoxedStrategy<Action> {
            prop_oneof![Just(Action::Fire), Just(Action::Step)].boxed()
        }

        fn busy_phase_strategy() -> BoxedStrategy<FiringPhase> {
            prop_oneof![
                Just(FiringPhase::Requested),
                Just(FiringPhase::Absorbing),
                Just(FiringPhase::Running),
                Just(FiringPhase::Settling),
            ]
            .boxed()
        }

        fn any_phase_strategy() -> BoxedStrategy<FiringPhase> {
            prop_oneof![
                Just(FiringPhase::Ready),
                Just(FiringPhase::Requested),
                Just(FiringPhase::Absorbing),
                Just(FiringPhase::Running),
                Just(FiringPhase::Settling),
            ]
            .boxed()
        }

        fn stepper_op_strategy() -> BoxedStrategy<StepperOp> {
            prop_oneof![
                2 => Just(StepperOp::RequestFire),
                2 => Just(StepperOp::RequestStep),
                2 => Just(StepperOp::TakeAsked),
                2 => (action_strategy(), busy_phase_strategy())
                    .prop_map(|(action, phase)| StepperOp::Begin { action, phase }),
                3 => (1u64..=6, 0u32..=4)
                    .prop_map(|(firing, transition)| StepperOp::Follow { firing, transition }),
                3 => (1u64..=8).prop_map(|firing| StepperOp::SetEnded { firing }),
                2 => any_phase_strategy().prop_map(StepperOp::SetPhase),
                1 => Just(StepperOp::Reset),
            ]
            .boxed()
        }

        fn duration_strategy() -> BoxedStrategy<Duration> {
            prop_oneof![
                1 => Just(Duration::ZERO),
                1 => Just(Duration::MAX),
                1 => Just(Pace::MIN_STEP_TWEEN),
                1 => Just(Pace::MAX_STEP_TWEEN),
                1 => Just(Duration::from_nanos(1)),
                4 => (0u64..=10_000).prop_map(Duration::from_millis),
                3 => (any::<u64>(), 0u32..1_000_000_000)
                    .prop_map(|(secs, nanos)| Duration::new(secs, nanos)),
            ]
            .boxed()
        }

        fn rate_opt_strategy() -> BoxedStrategy<Option<f64>> {
            prop_oneof![
                2 => Just(None),
                2 => prop::sample::select(CLOCK_RATES.to_vec()).prop_map(Some),
                2 => prop::sample::select(vec![
                    -0.0,
                    f64::NAN,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    -1.0,
                    -1e9,
                    3600.001,
                    1e9,
                ])
                .prop_map(Some),
                3 => (0.0f64..=3600.0).prop_map(Some),
                2 => (-1000.0f64..=10_000.0).prop_map(Some),
                2 => any::<f64>().prop_map(Some),
            ]
            .boxed()
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn stepper_stateful_invariants(
                ops in prop::collection::vec(stepper_op_strategy(), 1..=50),
            ) {
                let mut stepper = Stepper::default();

                for op in ops {
                    match op {
                        StepperOp::RequestFire => {
                            let busy = stepper.is_busy();
                            let prev_asked = stepper.asked();
                            stepper.request_fire();
                            if busy {
                                prop_assert_eq!(stepper.asked(), prev_asked);
                            } else {
                                prop_assert_eq!(stepper.asked(), Some(Action::Fire));
                            }
                        }
                        StepperOp::RequestStep => {
                            let busy = stepper.is_busy();
                            let prev_asked = stepper.asked();
                            stepper.request_step();
                            if busy {
                                prop_assert_eq!(stepper.asked(), prev_asked);
                            } else {
                                prop_assert_eq!(stepper.asked(), Some(Action::Step));
                            }
                        }
                        StepperOp::TakeAsked => {
                            let prev = stepper.asked();
                            let taken = stepper.take_asked();
                            prop_assert_eq!(taken, prev);
                            prop_assert_eq!(stepper.asked(), None);
                        }
                        StepperOp::Begin { action, phase } => {
                            stepper.begin(action);
                            stepper.set_phase(phase);
                            prop_assert_eq!(stepper.under_way(), Some(action));
                            prop_assert_eq!(stepper.phase(), phase);
                        }
                        StepperOp::Follow { firing, transition } => {
                            if stepper.is_busy() {
                                let fid = FiringId::new(firing);
                                let tid = TransitionId::new(transition);
                                stepper.follow(fid, tid);
                                prop_assert!(stepper.follows(fid));
                            }
                        }
                        StepperOp::SetEnded { firing } => {
                            let fid = FiringId::new(firing);
                            let before = stepper.ended.clone();
                            let followed = stepper.follows(fid);
                            stepper.set_ended(fid);
                            if !followed {
                                prop_assert_eq!(&stepper.ended, &before);
                            } else {
                                let contains = stepper.ended.contains(&fid);
                                prop_assert!(contains);
                            }
                            let once = stepper.ended.clone();
                            stepper.set_ended(fid);
                            prop_assert_eq!(&stepper.ended, &once);
                        }
                        StepperOp::SetPhase(phase) => {
                            stepper.set_phase(phase);
                            prop_assert_eq!(stepper.phase(), phase);
                        }
                        StepperOp::Reset => {
                            stepper.reset();
                            prop_assert_eq!(stepper.phase(), FiringPhase::Ready);
                            prop_assert_eq!(stepper.asked(), None);
                            prop_assert_eq!(stepper.rest, Duration::ZERO);
                        }
                    }

                    // Universal invariants after every operation.
                    prop_assert_eq!(stepper.is_busy(), stepper.phase() != FiringPhase::Ready);

                    if stepper.phase() == FiringPhase::Ready {
                        prop_assert_eq!(stepper.under_way(), None);
                        prop_assert!(stepper.launched().is_empty());
                        prop_assert!(stepper.ended.is_empty());
                        prop_assert!(stepper.firings.is_empty());
                        prop_assert!(stepper.transitions().is_empty());
                        prop_assert!(stepper.all_ended());
                    }

                    // `ended` contains no duplicates and only followed firings.
                    let mut unique_ended = std::collections::HashSet::new();
                    for &fid in &stepper.ended {
                        prop_assert!(stepper.follows(fid));
                        let inserted = unique_ended.insert(fid);
                        prop_assert!(inserted);
                    }

                    // `all_ended()` iff every launched firing is in `ended`.
                    let launched_subset_ended = stepper
                        .launched()
                        .iter()
                        .all(|(id, _)| stepper.ended.contains(id));
                    prop_assert_eq!(stepper.all_ended(), launched_subset_ended);

                    // `transitions()` mirrors `launched()`.
                    let expected_transitions: Vec<TransitionId> = stepper
                        .launched()
                        .iter()
                        .map(|&(_, t)| t)
                        .collect();
                    prop_assert_eq!(stepper.transitions(), expected_transitions);

                    // `next_action` respects mode vs asked.
                    prop_assert_eq!(next_action(RunMode::RepeatFire, &stepper), Some(Action::Fire));
                    prop_assert_eq!(next_action(RunMode::Idle, &stepper), stepper.asked());
                    prop_assert_eq!(next_action(RunMode::Activate, &stepper), stepper.asked());
                }
            }

            #[test]
            fn pace_set_step_tween_clamps_and_keeps_ratio(
                d1 in duration_strategy(),
                d2 in duration_strategy(),
            ) {
                let mut p1 = Pace::default();
                p1.set_step_tween(d1);

                prop_assert!(p1.step_tween >= Pace::MIN_STEP_TWEEN);
                prop_assert!(p1.step_tween <= Pace::MAX_STEP_TWEEN);
                prop_assert_eq!(
                    p1.step_tween,
                    d1.clamp(Pace::MIN_STEP_TWEEN, Pace::MAX_STEP_TWEEN)
                );
                prop_assert_eq!(
                    p1.activate_tween.as_nanos(),
                    p1.step_tween.as_nanos() * 2 / 7
                );
                prop_assert_eq!(p1.tween_for(RunMode::Activate), p1.activate_tween);
                prop_assert_eq!(p1.tween_for(RunMode::Idle), p1.step_tween);
                prop_assert_eq!(p1.tween_for(RunMode::RepeatFire), p1.step_tween);

                let mut p2 = Pace::default();
                p2.set_step_tween(d2);
                if d1 <= d2 {
                    prop_assert!(p1.step_tween <= p2.step_tween);
                    prop_assert!(p1.activate_tween <= p2.activate_tween);
                } else {
                    prop_assert!(p1.step_tween >= p2.step_tween);
                    prop_assert!(p1.activate_tween >= p2.activate_tween);
                }
            }

            #[test]
            fn wanted_rate_invariants(
                rate in rate_opt_strategy(),
                typed in any::<f64>(),
            ) {
                prop_assert_eq!(wanted_rate(ClockRequest::Advance, rate), None);
                prop_assert_eq!(wanted_rate(ClockRequest::StandStill, rate), Some(0.0));

                let got_typed = wanted_rate(ClockRequest::Rate(typed), rate);
                prop_assert!(got_typed.is_some());
                let got_typed = got_typed.unwrap();
                if typed.is_nan() {
                    prop_assert!(got_typed.is_nan());
                } else {
                    prop_assert_eq!(got_typed.to_bits(), typed.to_bits());
                }

                let faster = wanted_rate(ClockRequest::Faster, rate);
                match rate {
                    None => prop_assert_eq!(faster, None),
                    Some(r) if r.is_nan() || r >= CLOCK_RATES[CLOCK_RATES.len() - 1] => {
                        prop_assert_eq!(faster, None);
                    }
                    Some(r) => {
                        prop_assert!(faster.is_some());
                        let next = faster.unwrap();
                        let in_table = CLOCK_RATES.contains(&next);
                        prop_assert!(in_table);
                        prop_assert!(next > r);
                        for step in CLOCK_RATES {
                            if step > r {
                                prop_assert!(next <= step);
                            }
                        }
                    }
                }

                let slower = wanted_rate(ClockRequest::Slower, rate);
                match rate {
                    None => prop_assert_eq!(slower, None),
                    Some(r) if r.is_nan() || r <= CLOCK_RATES[0] => {
                        prop_assert_eq!(slower, None);
                    }
                    Some(r) => {
                        prop_assert!(slower.is_some());
                        let prev = slower.unwrap();
                        let in_table = CLOCK_RATES.contains(&prev);
                        prop_assert!(in_table);
                        prop_assert!(prev < r);
                        for step in CLOCK_RATES {
                            if step < r {
                                prop_assert!(prev >= step);
                            }
                        }
                    }
                }

                // Exact table step adjacency.
                for (i, &step) in CLOCK_RATES.iter().enumerate() {
                    prop_assert_eq!(
                        wanted_rate(ClockRequest::Faster, Some(step)),
                        CLOCK_RATES.get(i + 1).copied()
                    );
                    let expected_prev = i.checked_sub(1).map(|j| CLOCK_RATES[j]);
                    prop_assert_eq!(
                        wanted_rate(ClockRequest::Slower, Some(step)),
                        expected_prev
                    );
                }
            }

            #[test]
            fn absorbing_matches_specification_and_is_monotonic(
                raw_departing in prop::collection::vec(
                    (0u32..4, 0u64..8, prop::option::of(1u64..=4)),
                    0..=8,
                ),
                raw_firings in prop::collection::vec((1u64..=4, 0u32..4), 0..=6),
                extra_dep in (0u32..4, 0u64..8, prop::option::of(1u64..=4)),
                extra_fire in (1u64..=4, 0u32..4),
            ) {
                let departing: Vec<(Departing, Option<TakenBy>)> = raw_departing
                    .iter()
                    .map(|&(t, tok, by)| {
                        (
                            Departing {
                                transition: TransitionId::new(t),
                                token: TokenId::new(tok),
                            },
                            by.map(|f| TakenBy(FiringId::new(f))),
                        )
                    })
                    .collect();
                let firings: Vec<(FiringId, TransitionId)> = raw_firings
                    .iter()
                    .map(|&(f, t)| (FiringId::new(f), TransitionId::new(t)))
                    .collect();

                fn refs(
                    items: &[(Departing, Option<TakenBy>)],
                ) -> impl Iterator<Item = (&Departing, Option<&TakenBy>)> {
                    items.iter().map(|(d, tb)| (d, tb.as_ref()))
                }

                let result = absorbing(refs(&departing), &firings);
                let expected = departing.iter().any(|(d, tb)| {
                    firings.iter().any(|&(f, t)| {
                        d.transition == t && tb.is_none_or(|by| by.0 == f)
                    })
                });
                prop_assert_eq!(result, expected);

                // Empty inputs always return false.
                prop_assert!(!absorbing(std::iter::empty(), &firings));
                prop_assert!(!absorbing(refs(&departing), &[]));

                // Monotonicity when adding a departing token or a followed firing.
                let mut more_dep = departing.clone();
                more_dep.push((
                    Departing {
                        transition: TransitionId::new(extra_dep.0),
                        token: TokenId::new(extra_dep.1),
                    },
                    extra_dep.2.map(|f| TakenBy(FiringId::new(f))),
                ));
                if result {
                    prop_assert!(absorbing(refs(&more_dep), &firings));
                }

                let mut more_firings = firings.clone();
                more_firings.push((
                    FiringId::new(extra_fire.0),
                    TransitionId::new(extra_fire.1),
                ));
                if result {
                    prop_assert!(absorbing(refs(&departing), &more_firings));
                }

                // A departing token taken by a different firing of the same transition does not hold it.
                let t = TransitionId::new(extra_fire.1);
                let f1 = FiringId::new(extra_fire.0);
                let f2 = FiringId::new(extra_fire.0 + 100);
                let other_firing = [(
                    Departing {
                        transition: t,
                        token: TokenId::new(0),
                    },
                    Some(TakenBy(f2)),
                )];
                prop_assert!(!absorbing(refs(&other_firing), &[(f1, t)]));

                // A departing token without TakenBy holds any firing of that transition.
                let untagged = [(
                    Departing {
                        transition: t,
                        token: TokenId::new(0),
                    },
                    None,
                )];
                prop_assert!(absorbing(refs(&untagged), &[(f1, t)]));
            }
        }
    }
}
