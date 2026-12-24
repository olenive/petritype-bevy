//! Drawing only on change: [`DrawOnChangePlugin`].
//!
//! By default Bevy draws a frame as often as the display shows one, which
//! for a net that does nothing is a fifth of a core in a browser. With this
//! plugin the windowing library's loop waits instead, and a frame is drawn
//! only when something changed or is still moving: an input on the window
//! (the pointer, a key, a resize), a line from the net's connection, which
//! the transport wakes the loop for ([`Transport::set_wake`]), or one of the
//! viewer's own animations and waits, which keep the frames coming while
//! they run and one frame after ([`DrawOnChange::reasons`] names them). A
//! slow glow asks for a frame a quarter of a second at a time, and an idle
//! net is drawn once a second, a safety tick, and no more. A net whose
//! clock moves is drawn again when its reading reaches the next instant
//! something is due, a timed transition coming due with no event to say so,
//! and not before for that.
//!
//! [`Transport::set_wake`]: crate::Transport::set_wake

use std::time::Duration;

use bevy::app::AppExit;
use bevy::app::RunFixedMainLoopSystems;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::RequestRedraw;
use bevy::winit::{EventLoopProxyWrapper, UpdateMode, WinitSettings, WinitUserEvent};

use crate::abandoned::Abandoned;
use crate::activity_window::save_note_showing;
use crate::controls::KeyTipRest;
use crate::history_view::Motion;
use crate::mirror::{DirtyPlaces, NetRes, Unplaced};
use crate::pane::{OuterFlash, OuterNotes};
use crate::reader::NetView;
use crate::remote::{RemoteNet, Wake};
use crate::run::{ClockSleep, RunMode, Stepper, ViewMode};
use crate::theme::Theme;
use crate::thumbnail::{Activities, History, HistoryMode, LastSave, RecordSettings};
use crate::thumbnail_panel::ThumbnailPanel;
use crate::view::{Flash, GroupFlash, PlaceFlash, SubnetFlash, Tween};
use crate::viewer_log::ViewerLog;

/// How often a frame is drawn while only a slow glow moves: the activity's
/// ember, the dim of a stale picture, the history's newest bin, a note
/// waiting to go. A quarter of a second moves none of them by a visible
/// step.
pub const SLOW_FRAME: Duration = Duration::from_millis(250);

/// The longest frame the first frame after a wait is given: one frame at
/// sixty a second. An animation that starts in that frame starts from its
/// beginning, where the whole wait would have carried it part of the way,
/// or to its end.
pub const EASED_FRAME: Duration = Duration::from_micros(16_667);

/// Draws a frame only when something changed; off unless added. Add it
/// after `DefaultPlugins` and [`PetritypePlugin`](crate::PetritypePlugin):
///
/// ```no_run
/// use bevy::prelude::*;
/// use petritype_bevy::{DrawOnChangePlugin, PetritypePlugin};
///
/// App::new()
///     .add_plugins((DefaultPlugins, PetritypePlugin, DrawOnChangePlugin::default()));
/// ```
///
/// It sets Bevy's [`WinitSettings`] to a reactive mode that wakes for the
/// window's events and the loop's own wake-ups, not for the pointer moving
/// elsewhere on the screen, and that waits at most
/// [`safety_tick`](DrawOnChangePlugin::safety_tick) between frames. Each
/// frame it asks for the next one while anything still moves, as
/// [`DrawOnChange`] says; hands every [`RemoteNet`] it finds a [`Wake`] made
/// from the windowing library's event loop, so that a line arriving draws
/// the frame that reads it; lets the virtual clock count a wait whole, up to
/// twice the safety tick, so that a double-click is told from two clicks a
/// second apart; and gives the frame after a wait at most [`EASED_FRAME`] of
/// that clock, so that an animation it starts begins at its start.
#[derive(Debug, Clone, Copy)]
pub struct DrawOnChangePlugin {
    /// The longest wait between two frames: an idle net is drawn this
    /// often. One second unless set.
    pub safety_tick: Duration,
}

impl Default for DrawOnChangePlugin {
    fn default() -> Self {
        DrawOnChangePlugin {
            safety_tick: Duration::from_secs(1),
        }
    }
}

impl Plugin for DrawOnChangePlugin {
    fn build(&self, app: &mut App) {
        let mut state = DrawOnChange::new(self.safety_tick);
        state.wake = app
            .world()
            .get_resource::<EventLoopProxyWrapper>()
            .map(wake_of);
        app.insert_resource(state)
            .insert_resource(WinitSettings {
                focused_mode: reactive(self.safety_tick),
                unfocused_mode: reactive(self.safety_tick),
            })
            .add_message::<RequestRedraw>()
            .add_systems(Startup, count_waits_whole)
            .add_systems(
                RunFixedMainLoop,
                ease_first_frame.in_set(RunFixedMainLoopSystems::AfterFixedMainLoop),
            )
            .add_systems(PreUpdate, hand_out_wake)
            .add_systems(Last, ask_for_frames);
    }

    fn finish(&self, app: &mut App) {
        // The event loop's proxy, should the windowing library's plugin
        // have been added after this one.
        if app.world().resource::<DrawOnChange>().wake.is_none()
            && let Some(wake) = app
                .world()
                .get_resource::<EventLoopProxyWrapper>()
                .map(wake_of)
        {
            app.world_mut().resource_mut::<DrawOnChange>().wake = Some(wake);
        }
    }
}

/// A reactive mode that waits at most `wait`, woken by the window's events
/// and the loop's own wake-ups and not by raw device events, which a
/// browser sends for the pointer anywhere on the page.
fn reactive(wait: Duration) -> UpdateMode {
    UpdateMode::Reactive {
        wait,
        react_to_device_events: false,
        react_to_user_events: true,
        react_to_window_events: true,
    }
}

/// A [`Wake`] that wakes the windowing library's event loop.
fn wake_of(proxy: &EventLoopProxyWrapper) -> Wake {
    let proxy = (**proxy).clone();
    Wake::new(move || {
        // An event loop that has ended wakes for nothing.
        let _ = proxy.send_event(WinitUserEvent::WakeUp);
    })
}

/// The reason of the one frame drawn after the last one anything moved in.
const SETTLING: &str = "settling";

/// How soon the viewer wants its next frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Redraw {
    /// Nothing moves: the next frame waits for an input, a line or the
    /// safety tick.
    #[default]
    Idle,
    /// Only a slow glow moves: a frame every [`SLOW_FRAME`].
    Slowly,
    /// Something moves: the next frame as soon as the display shows one.
    EveryFrame,
}

/// What [`DrawOnChangePlugin`] decided for the frame, and why.
#[derive(Resource, Debug)]
pub struct DrawOnChange {
    safety_tick: Duration,
    asked: Redraw,
    reasons: Vec<&'static str>,
    /// Whether something moved in the last frame that needs every frame:
    /// the frame after the last such asks for one more.
    moved: bool,
    eased: Duration,
    /// How many frames asked for the next at once.
    frames_asked: u64,
    /// How long the loop may wait for the next frame.
    wait: Duration,
    wake: Option<Wake>,
}

impl DrawOnChange {
    fn new(safety_tick: Duration) -> DrawOnChange {
        DrawOnChange {
            safety_tick,
            asked: Redraw::EveryFrame,
            reasons: Vec::new(),
            moved: false,
            eased: Duration::ZERO,
            frames_asked: 0,
            wait: safety_tick,
            wake: None,
        }
    }

    /// What the last frame asked for its next.
    pub fn asked(&self) -> Redraw {
        self.asked
    }

    /// Why: one word for each thing that moves or waits, `tween`, `flash`,
    /// `run`, `request`, `glow` and so on, or none while idle. A frame after
    /// the last one something moved in asks for one more, `settling`.
    pub fn reasons(&self) -> &[&'static str] {
        &self.reasons
    }

    /// How much of its clock the frame was not given: the time a wait took
    /// beyond [`EASED_FRAME`], when the frame before asked for no frame or a
    /// slow one. The activity's models count it, so that their glows fade
    /// and their recorders record by the whole time.
    pub fn eased(&self) -> Duration {
        self.eased
    }

    /// How many frames have asked for the next one at once.
    pub fn frames_asked(&self) -> u64 {
        self.frames_asked
    }

    /// The longest wait between two frames.
    pub fn safety_tick(&self) -> Duration {
        self.safety_tick
    }

    /// How long the loop may wait for the next frame, as the last frame
    /// decided: the safety tick, a slow frame, or less, until the net's
    /// clock reaches the next instant something is due.
    pub fn wait(&self) -> Duration {
        self.wait
    }

    /// What wakes the windowing library's event loop, once its plugin is
    /// in the app: for a page's functions, whose orders a frame carries out.
    pub fn wake(&self) -> Option<&Wake> {
        self.wake.as_ref()
    }

    /// Decides what the frame asks for its next from what moved (`found`),
    /// whether the app is exiting, and how long until the net's clock
    /// reaches what is next due. Returns whether a redraw is requested at
    /// once.
    fn decide(
        &mut self,
        found: &[(Redraw, &'static str)],
        exiting: bool,
        until_due: Option<Duration>,
    ) -> bool {
        let mut asked = found
            .iter()
            .map(|(redraw, _)| *redraw)
            .max()
            .unwrap_or_default();
        let mut reasons: Vec<&'static str> = found.iter().map(|(_, why)| *why).collect();
        let moved = asked == Redraw::EveryFrame;
        if !moved && self.moved {
            // What ended in this frame may be drawn in the next: a token that
            // arrived is put in its slot, a flash taken off is restyled.
            asked = Redraw::EveryFrame;
            reasons.push(SETTLING);
        }
        if exiting {
            asked = Redraw::Idle;
            reasons.clear();
        }
        self.moved = moved;
        self.asked = asked;
        self.reasons = reasons;
        let request = asked == Redraw::EveryFrame;
        if request {
            self.frames_asked += 1;
        }
        let wait = if asked == Redraw::Slowly {
            SLOW_FRAME.min(self.safety_tick)
        } else {
            self.safety_tick
        };
        // Drawn again when the net's clock reaches what is next due.
        self.wait = match until_due {
            Some(until) => wait.min(until),
            None => wait,
        };
        request
    }
}

/// The virtual clock counts a wait whole up to twice the safety tick, so
/// that the time between two inputs reads as it was.
fn count_waits_whole(state: Res<DrawOnChange>, time: Option<ResMut<Time<Virtual>>>) {
    if let Some(mut time) = time {
        let longest = (state.safety_tick * 2).max(time.max_delta());
        time.set_max_delta(longest);
    }
}

/// Caps `time`'s delta to [`EASED_FRAME`] when the frame before asked for
/// no frame or a slow one, keeping `time.elapsed()` unchanged; returns how
/// much of the delta was held back.
fn ease_time(asked: Redraw, time: &mut Time) -> Duration {
    if asked == Redraw::EveryFrame || time.delta() <= EASED_FRAME {
        return Duration::ZERO;
    }
    let elapsed = time.elapsed();
    let Some(start) = elapsed.checked_sub(EASED_FRAME) else {
        return Duration::ZERO;
    };
    let held = time.delta() - EASED_FRAME;
    let mut eased = Time::<()>::default();
    eased.set_wrap_period(time.wrap_period());
    eased.advance_to(start);
    eased.advance_to(elapsed);
    *time = eased;
    held
}

/// Gives the frame after a wait at most [`EASED_FRAME`] of the clock the
/// viewer reads, `Time`, its elapsed time kept as it is: an animation
/// started in it begins at its start, and the time between two inputs reads
/// as it was.
fn ease_first_frame(mut state: ResMut<DrawOnChange>, mut time: ResMut<Time>) {
    state.eased = ease_time(state.asked, &mut time);
}

/// Hands every connection without one the wake of the event loop.
fn hand_out_wake(state: Res<DrawOnChange>, remote: Option<ResMut<RemoteNet>>) {
    if let (Some(wake), Some(mut remote)) = (state.wake.as_ref(), remote)
        && !remote.has_wake()
    {
        remote.set_wake(wake.clone());
    }
}

/// A token moving, or waiting to be put in its slot.
type Moves = Or<(With<Tween>, With<Unplaced>)>;
/// A node or a box flashing.
type Flashes = Or<(
    With<Flash>,
    With<PlaceFlash>,
    With<SubnetFlash>,
    With<GroupFlash>,
    With<OuterFlash>,
)>;

/// What the frame reads to decide.
#[derive(SystemParam)]
struct Moving<'w, 's> {
    tweens: Query<'w, 's, (), Moves>,
    flashes: Query<'w, 's, (), Flashes>,
    motions: Query<'w, 's, (), With<Motion>>,
    dirty: Option<Res<'w, DirtyPlaces>>,
    mode: Option<Res<'w, RunMode>>,
    sleep: Option<Res<'w, ClockSleep>>,
    stepper: Option<Res<'w, Stepper>>,
    net: Option<Res<'w, NetRes>>,
    views: Option<Res<'w, crate::local_views::LocalViews>>,
    remote: Option<Res<'w, RemoteNet>>,
    history: Option<Res<'w, History>>,
    record: Option<Res<'w, RecordSettings>>,
    notes: Option<Res<'w, OuterNotes>>,
    log: Option<Res<'w, ViewerLog>>,
    abandoned: Option<Res<'w, Abandoned>>,
    key_tip: Option<Res<'w, KeyTipRest>>,
    last_save: Option<Res<'w, LastSave>>,
    activities: Option<Res<'w, Activities>>,
    panel: Option<Res<'w, ThumbnailPanel>>,
    theme: Option<Res<'w, Theme>>,
    view_mode: Option<Res<'w, ViewMode>>,
    time: Res<'w, Time>,
}

/// The connection as last drawn: what a line arriving moves.
type Shown = Option<(u64, u64, u64, String)>;

impl Moving<'_, '_> {
    /// What moves or waits, each with how soon it needs a frame.
    fn read(&self, shown: &mut Shown) -> Vec<(Redraw, &'static str)> {
        use Redraw::{EveryFrame, Slowly};
        let mut moving = Vec::new();
        let mut note = |on: bool, redraw: Redraw, why: &'static str| {
            if on {
                moving.push((redraw, why));
            }
        };
        note(
            !self.tweens.is_empty() || self.dirty.as_ref().is_some_and(|d| !d.0.is_empty()),
            EveryFrame,
            "tween",
        );
        note(!self.flashes.is_empty(), EveryFrame, "flash");
        note(!self.motions.is_empty(), EveryFrame, "motion");
        // Activate asleep until the clock's next due instant asks for none.
        let asleep = self.sleep.as_ref().is_some_and(|sleep| sleep.0);
        note(
            self.mode
                .as_ref()
                .is_some_and(|mode| **mode != RunMode::Idle && !asleep)
                || self
                    .stepper
                    .as_ref()
                    .is_some_and(|stepper| stepper.is_busy()),
            EveryFrame,
            "run",
        );
        // A transition function running on a thread of the app's is polled
        // for every frame; a remote one's landing comes as a line, which
        // wakes the loop by itself.
        note(
            self.net
                .as_ref()
                .is_some_and(|net| !net.0.in_flight().is_empty()),
            EveryFrame,
            "firing",
        );
        if let Some(remote) = &self.remote {
            note(remote.is_waiting(), EveryFrame, "request");
            let now = Some((
                remote.generation(),
                remote.marking_stamp(),
                remote.revision(),
                remote.status(),
            ));
            note(*shown != now, EveryFrame, "line");
            *shown = now;
        }
        note(
            self.history
                .as_ref()
                .is_some_and(|history| history.is_playing()),
            EveryFrame,
            "play",
        );
        note(
            self.history
                .as_ref()
                .is_some_and(|history| history.is_on() && history.mode() == HistoryMode::Bins)
                && self.record.as_ref().is_some_and(|record| record.on),
            Slowly,
            "newest bin",
        );
        note(
            self.notes.as_ref().is_some_and(|notes| notes.is_running())
                || self.log.as_ref().is_some_and(|log| log.is_changed())
                || self
                    .abandoned
                    .as_ref()
                    .is_some_and(|abandoned| abandoned.note_running()),
            EveryFrame,
            "note",
        );
        // While a function the engine abandoned has not returned, the status
        // line counts its time, and a net in process notices its return only at
        // a frame.
        note(
            self.abandoned
                .as_ref()
                .is_some_and(|abandoned| abandoned.refusing()),
            Slowly,
            "abandoned function",
        );
        note(
            self.key_tip.as_ref().is_some_and(|tip| tip.waiting()),
            EveryFrame,
            "key tip",
        );
        note(
            self.last_save
                .as_ref()
                .is_some_and(|last| save_note_showing(last, self.time.elapsed()))
                || self
                    .log
                    .as_ref()
                    .is_some_and(|log| log.save_note(self.time.elapsed()).is_some()),
            Slowly,
            "save note",
        );
        let thumbnails_shown = self.panel.as_ref().is_some_and(|panel| panel.open);
        if let (true, Some(activities)) = (thumbnails_shown, &self.activities) {
            let glow = activities.redraw();
            note(glow != Redraw::Idle, glow, "glow");
        }
        note(
            self.theme.as_ref().is_some_and(|theme| theme.is_changed())
                || self
                    .view_mode
                    .as_ref()
                    .is_some_and(|mode| mode.is_changed()),
            EveryFrame,
            "setting",
        );
        moving
    }

    /// How long, by the viewer's own time `now`, until the clock of the
    /// net shown reaches the next instant after its reading that something
    /// is due: a timed transition's due instant, or the earliest the net
    /// tells. `None` on a clock that stands still, or with nothing due
    /// ahead.
    fn until_due(&self, now: std::time::SystemTime) -> Option<Duration> {
        let view = match (&self.net, &self.remote) {
            (Some(net), _) => match &self.views {
                Some(views) => views.outer_view(&net.0),
                None => NetView::of_local(&net.0),
            },
            (None, Some(remote)) => NetView::of_remote(remote),
            (None, None) => return None,
        };
        let clock = view.clock()?;
        let reading = clock.reading(now);
        // Over the wire, the instant last told though a line since may have
        // changed it: something of a net inside may come due then.
        let told = match view.remote() {
            Some(remote) => remote.next_due_told(),
            None => clock.next_due,
        };
        let next = view
            .waiting_for_clock(now)
            .into_iter()
            .map(|(_, due)| due)
            .chain(told.filter(|due| *due > reading))
            .min()?;
        clock.until(next, now)
    }
}

/// Decides what the frame asks for its next: every frame while anything
/// moves, and one frame after; a slow frame while only a slow glow moves;
/// otherwise nothing, and the loop waits for an input, a line or the
/// safety tick.
fn ask_for_frames(
    mut state: ResMut<DrawOnChange>,
    moving: Moving,
    mut shown: Local<Shown>,
    exiting: MessageReader<AppExit>,
    mut redraw: MessageWriter<RequestRedraw>,
    settings: Option<ResMut<WinitSettings>>,
) {
    let found = moving.read(&mut shown);
    let until_due = moving.until_due(crate::clock::now());
    if state.decide(&found, !exiting.is_empty(), until_due) {
        redraw.write(RequestRedraw);
    }
    let wait = state.wait;
    if let Some(mut settings) = settings
        && settings.focused_mode != reactive(wait)
    {
        settings.focused_mode = reactive(wait);
        settings.unfocused_mode = reactive(wait);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use bevy::ecs::system::RunSystemOnce;
    use bevy::time::TimeUpdateStrategy;
    use petritype::{Lent, NetBuilder, TakeArc};
    use serde_json::json;

    use super::*;
    use crate::mirror::MirrorPlugin;
    use crate::remote::testing::live_city;
    use crate::run::{Executor, Pace};
    use crate::thumbnail::ThumbnailPlugin;

    /// A frame of the headless app, as far as its clock is concerned.
    const FRAME: Duration = Duration::from_millis(16);

    /// Three tokens in `Inbox`, and `Move` taking one at a time to `Out`.
    fn chain() -> petritype::Net {
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let out = b.place::<u32>("Out");
        b.seed(inbox, [1, 2, 3]);
        b.transition(
            "Move",
            (TakeArc::new(inbox).named("n"),),
            (out.named("out").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        b.build().expect("the net builds")
    }

    /// The mirror and the thumbnail's models, headless, drawing only on
    /// change, on `source`, its tokens moving for 160 ms a step.
    fn app_on(source: impl FnOnce(&mut App)) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
            .add_plugins((MirrorPlugin, ThumbnailPlugin));
        source(&mut app);
        app.insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::from_millis(160),
                activate_tween: Duration::from_millis(160),
            })
            .insert_resource(ThumbnailPanel::default())
            .add_plugins(DrawOnChangePlugin::default());
        app
    }

    /// One token in `Wheel`, and `Spin` putting it back: a net that never
    /// runs dry.
    fn cycle() -> petritype::Net {
        let mut b = NetBuilder::new();
        let wheel = b.place::<u32>("Wheel");
        b.seed(wheel, [1]);
        b.transition(
            "Spin",
            (TakeArc::new(wheel).named("n"),),
            (wheel.named("wheel").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        b.build().expect("the net builds")
    }

    fn local() -> App {
        app_on(|app| {
            app.insert_resource(NetRes(chain()));
        })
    }

    fn state(app: &App) -> &DrawOnChange {
        app.world().resource::<DrawOnChange>()
    }

    /// Runs frames until one asks for nothing, at most `frames`: how many
    /// ran.
    fn until_idle(app: &mut App, frames: usize) -> usize {
        for ran in 1..=frames {
            app.update();
            if state(app).asked() == Redraw::Idle {
                return ran;
            }
        }
        panic!(
            "still asking after {frames} frames: {:?}",
            state(app).reasons()
        );
    }

    /// Each frame's ask and reasons, for `frames` frames.
    fn watch(app: &mut App, frames: usize) -> Vec<(Redraw, Vec<&'static str>)> {
        (0..frames)
            .map(|_| {
                app.update();
                let state = state(app);
                (state.asked(), state.reasons().to_vec())
            })
            .collect()
    }

    fn asked_for(seen: &[(Redraw, Vec<&'static str>)], reason: &str) -> bool {
        seen.iter().any(|(_, reasons)| reasons.contains(&reason))
    }

    /// C5, D5, D6: a net whose clock moves is drawn again when its reading
    /// reaches what is next due, and the loop waits for nothing else
    /// meanwhile: no frame is asked, and Activate asleep until then asks
    /// for none. A clock that stands still sets no wait. The viewer's own
    /// time, which its animations go by, does not jump when the net's
    /// clock does.
    #[test]
    fn a_moving_clock_draws_again_at_what_is_next_due_and_asks_no_frame_meanwhile() {
        use petritype::{Clock, ManualTime};

        use crate::remote::testing::{bakery_net, six};
        use crate::run::ClockSleep;

        // At 3600 the net's ten minutes to 06:10 are a sixth of a second.
        let mut net = bakery_net(0.0);
        net.set_clock(
            Clock::simulated(six())
                .rate(3_600.0)
                .source(ManualTime::new(six())),
        )
        .expect("a clock that moves");
        let mut app = app_on(|app| {
            app.insert_resource(NetRes(net));
        });
        until_idle(&mut app, 30);
        let wait = state(&app).wait();
        assert!(
            wait > Duration::from_millis(160) && wait <= Duration::from_millis(167),
            "{wait:?}"
        );
        assert_eq!(
            app.world().resource::<WinitSettings>().focused_mode,
            reactive(wait)
        );
        *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
        app.world_mut().resource_mut::<ClockSleep>().0 = true;
        let seen = watch(&mut app, 3);
        assert!(!asked_for(&seen, "run"), "asleep: {seen:?}");

        let mut app = app_on(|app| {
            app.insert_resource(NetRes(bakery_net(0.0)));
        });
        until_idle(&mut app, 30);
        assert_eq!(state(&app).wait(), Duration::from_secs(1), "stands still");
        let before = app.world().resource::<Time>().elapsed();
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .advance()
            .expect("ten minutes on, to 06:10");
        app.update();
        assert_eq!(app.world().resource::<Time>().elapsed(), before + FRAME);
    }

    /// The frame loop still wakes at the instant a remote net last told is
    /// next due once a line may have changed it, though the status line says
    /// none then: something of a net inside may come due at it.
    #[test]
    fn the_loop_wakes_at_a_due_instant_a_line_has_put_in_doubt() {
        let mut state = crate::remote::testing::city(2);
        state["clock"] = json!({"kind": "simulated", "now": "2026-12-08T10:00:00.000Z",
                                "rate": 1.0, "next_due": "2126-12-08T10:00:00.000Z"});
        let (mut remote, handle) = crate::remote::testing::live_on(state);
        handle.push(
            json!({"method": "switched",
                   "params": {"transition": "Board Depot", "switched_on": false,
                              "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(remote.clock().and_then(|clock| clock.next_due), None);
        let mut app = app_on(|app| {
            app.insert_resource(remote);
        });
        let until = app
            .world_mut()
            .run_system_once(|moving: Moving| moving.until_due(crate::clock::now()))
            .expect("it runs");
        assert!(until.is_some(), "a century on");
    }

    #[test]
    fn an_idle_net_asks_for_no_frame_and_the_frame_after_a_wait_is_eased() {
        let mut app = local();
        until_idle(&mut app, 30);
        let asked = state(&app).frames_asked();
        let seen = watch(&mut app, 20);
        assert!(
            seen.iter().all(|(redraw, _)| *redraw == Redraw::Idle),
            "{seen:?}"
        );
        assert_eq!(state(&app).frames_asked(), asked, "no frame asked for");
        let settings = app.world().resource::<WinitSettings>();
        assert_eq!(settings.focused_mode, reactive(Duration::from_secs(1)));
        assert_eq!(
            app.world().resource::<Time<Virtual>>().max_delta(),
            Duration::from_secs(2),
            "a wait of up to two safety ticks counts whole"
        );

        // A wait of a second: the frame after it is given one frame of the
        // clock, and its elapsed time is whole.
        let before = app.world().resource::<Time>().elapsed();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs(1)));
        app.update();
        let time = app.world().resource::<Time>();
        assert_eq!(time.delta(), EASED_FRAME);
        assert_eq!(time.elapsed(), before + Duration::from_secs(1));
        assert_eq!(state(&app).eased(), Duration::from_secs(1) - EASED_FRAME);
    }

    #[test]
    fn a_step_asks_for_every_frame_while_its_tokens_move_and_its_places_flash_and_then_none() {
        let mut app = local();
        // The thumbnail's glow, which outlasts the move, is another test's.
        app.world_mut().resource_mut::<ThumbnailPanel>().open = false;
        until_idle(&mut app, 30);
        app.world_mut().resource_mut::<Stepper>().request_fire();
        let mut seen = Vec::new();
        let mut tween_frames = 0;
        for _ in 0..120 {
            app.update();
            let tweening = app
                .world_mut()
                .query_filtered::<(), With<Tween>>()
                .iter(app.world())
                .count()
                > 0;
            let state = state(&app);
            if tweening {
                tween_frames += 1;
                assert_eq!(state.asked(), Redraw::EveryFrame, "{:?}", state.reasons());
            }
            seen.push((state.asked(), state.reasons().to_vec()));
            if state.asked() == Redraw::Idle {
                break;
            }
        }
        assert!(
            tween_frames > 3,
            "the tokens moved over frames: {tween_frames}"
        );
        for reason in ["run", "tween", "flash", "settling"] {
            assert!(asked_for(&seen, reason), "no `{reason}` in {seen:?}");
        }
        assert_eq!(seen.last().map(|(redraw, _)| *redraw), Some(Redraw::Idle));
        let seen = watch(&mut app, 20);
        assert!(
            seen.iter().all(|(redraw, _)| *redraw == Redraw::Idle),
            "{seen:?}"
        );
    }

    #[test]
    fn the_glow_of_a_firing_asks_for_every_frame_then_slowly_then_for_none() {
        let mut app = local();
        until_idle(&mut app, 30);
        app.world_mut().resource_mut::<Stepper>().request_fire();
        let mut order: Vec<Redraw> = Vec::new();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            100,
        )));
        for _ in 0..2000 {
            app.update();
            let asked = state(&app).asked();

            if order.last() != Some(&asked) {
                order.push(asked);
            }
            if asked == Redraw::Idle {
                break;
            }
        }
        assert_eq!(
            order,
            [Redraw::EveryFrame, Redraw::Slowly, Redraw::Idle],
            "a pulse, then the ember, then nothing"
        );
        // Closed, the thumbnail shows no glow, and nothing is asked for it.
        app.world_mut().resource_mut::<ThumbnailPanel>().open = false;
        app.world_mut().resource_mut::<Stepper>().request_fire();
        let seen = watch(&mut app, 60);
        assert!(!asked_for(&seen, "glow"), "{seen:?}");
    }

    #[test]
    fn repeat_step_and_activate_ask_for_every_frame_until_they_end() {
        for mode in [RunMode::RepeatFire, RunMode::Activate] {
            let mut app = app_on(|app| {
                app.insert_resource(NetRes(cycle()));
            });
            app.world_mut().resource_mut::<ThumbnailPanel>().open = false;
            until_idle(&mut app, 30);
            *app.world_mut().resource_mut::<RunMode>() = mode;
            let seen = watch(&mut app, 40);
            assert!(
                seen.iter()
                    .all(|(redraw, reasons)| *redraw == Redraw::EveryFrame
                        && reasons.contains(&"run")),
                "{mode:?}: {seen:?}"
            );
            *app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
            until_idle(&mut app, 400);
        }
    }

    /// A refusal is drawn as it comes and as it goes, and while it stands
    /// the loop waits: no timer takes it away.
    #[test]
    fn a_refusal_asks_for_the_frame_that_draws_it_and_none_while_it_stands() {
        let mut app = local();
        app.world_mut().resource_mut::<ThumbnailPanel>().open = false;
        until_idle(&mut app, 30);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            100,
        )));
        app.world_mut()
            .resource_mut::<ViewerLog>()
            .refuse("Change: Change is not enabled".to_string());
        let seen = watch(&mut app, 100);
        assert!(asked_for(&seen[..1], "note"), "{:?}", seen[0]);
        assert!(!asked_for(&seen[2..], "note"), "ten seconds of it");
        assert_eq!(
            app.world().resource::<ViewerLog>().refusal(),
            Some("Change: Change is not enabled")
        );
        let mut log = app.world_mut().resource_mut::<ViewerLog>();
        *log = ViewerLog::default();
        assert!(asked_for(&watch(&mut app, 1), "note"), "drawn away");
    }

    /// While a function the engine abandoned has not returned, the status line
    /// counts its time and the net must notice its return: slow frames, and
    /// none once it has returned and the note of its return has gone.
    #[test]
    fn an_abandoned_function_asks_for_slow_frames_until_it_returns() {
        use crate::abandoned::Abandoned;
        use crate::gate::Gate;
        use crate::run::Stepper;
        let gate = Gate::default();
        let held = gate.clone();
        let mut b = NetBuilder::new();
        let rack = b.place::<u32>("Rack");
        let shelf = b.place::<u32>("Shelf");
        b.seed(rack, [1]);
        b.transition(
            "Dry",
            (TakeArc::new(rack).named("pot"),),
            (shelf.named("pot").passing_on("pot"),),
            move |pot: Lent<u32>| {
                held.wait();
                (pot.pass_on(),)
            },
        )
        .real_time_limit(Duration::from_millis(20));
        let net = b.build().expect("the net builds");
        let mut app = app_on(|app| {
            app.insert_resource(NetRes(net));
        });
        app.insert_resource(Executor::Threads);
        app.world_mut().resource_mut::<ThumbnailPanel>().open = false;
        until_idle(&mut app, 30);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            100,
        )));
        let refusing = |app: &App| app.world().resource::<Abandoned>().refusing();
        app.world_mut().resource_mut::<Stepper>().request_fire();
        let started = std::time::Instant::now();
        while !refusing(&app) {
            assert!(started.elapsed() < Duration::from_secs(10), "no time-out");
            app.update();
            std::thread::sleep(Duration::from_millis(2));
        }
        let seen = watch(&mut app, 20);
        assert_eq!(
            seen.last(),
            Some(&(Redraw::Slowly, vec!["abandoned function"])),
            "{seen:?}"
        );

        gate.open();
        let started = std::time::Instant::now();
        while refusing(&app) {
            assert!(started.elapsed() < Duration::from_secs(10), "no return");
            app.update();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(asked_for(&watch(&mut app, 1), "note"), "its return said");
        until_idle(&mut app, 40);
    }

    #[test]
    fn the_history_playing_asks_for_every_frame_until_it_stops() {
        let mut app = local();
        app.world_mut().resource_mut::<ThumbnailPanel>().open = false;
        for _ in 0..2 {
            app.world_mut().resource_mut::<Stepper>().request_fire();
            until_idle(&mut app, 120);
        }
        app.world_mut()
            .run_system_once(
                |mut history: ResMut<History>,
                 activities: Res<Activities>,
                 histories: Res<crate::histories::Histories>,
                 record: Res<RecordSettings>| {
                    history.turn_on_at_newest(&activities, &histories, &record);
                    history.step_back();
                    history.step_back();
                    history.toggle_play();
                },
            )
            .expect("the history turns on");
        assert!(app.world().resource::<History>().is_playing());
        let seen = watch(&mut app, 400);
        assert!(asked_for(&seen, "play"), "{seen:?}");
        assert!(
            !app.world().resource::<History>().is_playing(),
            "it reached the newest"
        );
        let last = &seen[seen.len() - 20..];
        assert!(!asked_for(last, "play"), "{last:?}");
        assert!(
            seen.iter()
                .take_while(|(_, reasons)| reasons.contains(&"play"))
                .all(|(redraw, _)| *redraw == Redraw::EveryFrame),
            "{seen:?}"
        );
    }

    #[test]
    fn a_change_of_theme_or_mode_asks_for_a_frame() {
        let mut app = local();
        until_idle(&mut app, 30);
        app.insert_resource(Theme::Light);
        let seen = watch(&mut app, 3);
        assert!(asked_for(&seen, "setting"), "{seen:?}");
        until_idle(&mut app, 5);
        app.insert_resource(ViewMode::ReadOnly);
        let seen = watch(&mut app, 3);
        assert!(asked_for(&seen, "setting"), "{seen:?}");
        until_idle(&mut app, 5);
    }

    #[test]
    fn a_connection_asks_while_a_request_waits_and_for_the_frame_a_line_arrives() {
        let (mut remote, handle) = live_city(2);
        let woken = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&woken);
        remote.set_wake(Wake::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        let mut app = app_on(|app| {
            app.insert_resource(remote);
        });
        until_idle(&mut app, 30);

        // A line arriving wakes the loop once until it is read, and the
        // frame that reads it asks for the frames that follow.
        let gap = json!({"method": "stream_gap", "params": {"reason": "a test"}}).to_string();
        handle.push(gap.clone());
        handle.push(gap);
        assert_eq!(woken.load(Ordering::SeqCst), 1, "one wake until the read");
        let seen = watch(&mut app, 3);
        assert!(asked_for(&seen, "line"), "{seen:?}");
        // The gap asks for the state, which waits for its answer.
        assert!(asked_for(&seen, "request"), "{seen:?}");
        let seen = watch(&mut app, 10);
        assert!(
            seen.iter().all(|(redraw, _)| *redraw == Redraw::EveryFrame),
            "while the state is asked for: {seen:?}"
        );
        handle.push(json!({"method": "stream_gap", "params": {"reason": "again"}}).to_string());
        assert_eq!(
            woken.load(Ordering::SeqCst),
            2,
            "read, so the next line wakes again"
        );
        handle.close();
        until_idle(&mut app, 30);
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::*;

        #[derive(Debug, Clone)]
        struct FrameEvent {
            found: Vec<(Redraw, &'static str)>,
            exiting: bool,
            until_due: Option<Duration>,
        }

        fn reason_strategy() -> impl Strategy<Value = (Redraw, &'static str)> {
            prop::sample::select(vec![
                (Redraw::Idle, "idle"),
                (Redraw::Slowly, "glow"),
                (Redraw::Slowly, "save note"),
                (Redraw::Slowly, "abandoned function"),
                (Redraw::Slowly, "newest bin"),
                (Redraw::EveryFrame, "tween"),
                (Redraw::EveryFrame, "flash"),
                (Redraw::EveryFrame, "run"),
                (Redraw::EveryFrame, "line"),
                (Redraw::EveryFrame, "setting"),
            ])
        }

        fn frame_event_strategy() -> impl Strategy<Value = FrameEvent> {
            let found = prop_oneof![
                3 => Just(Vec::new()),
                5 => prop::collection::vec(reason_strategy(), 1..=4),
            ];
            let exiting = prop_oneof![11 => Just(false), 1 => Just(true)];
            let until_due = prop::option::of((0u64..=3_000).prop_map(Duration::from_millis));
            (found, exiting, until_due).prop_map(|(found, exiting, until_due)| FrameEvent {
                found,
                exiting,
                until_due,
            })
        }

        fn redraw_strategy() -> impl Strategy<Value = Redraw> {
            prop_oneof![
                Just(Redraw::Idle),
                Just(Redraw::Slowly),
                Just(Redraw::EveryFrame),
            ]
        }

        proptest! {
            #![proptest_config(crate::prop::config(256))]

            #[test]
            fn decide_stateful_sequences_obey_settling_exit_wait_and_counter_invariants(
                safety_ms in 10u64..=2_000,
                events in prop::collection::vec(frame_event_strategy(), 1..=60),
            ) {
                let safety_tick = Duration::from_millis(safety_ms);
                let mut state = DrawOnChange::new(safety_tick);
                let mut prev_moved = false;
                let mut expected_asked_count = 0u64;
                let mut quiet_streak = 0usize;

                for event in &events {
                    let has_every = event
                        .found
                        .iter()
                        .any(|(redraw, _)| *redraw == Redraw::EveryFrame);
                    let has_slow = event
                        .found
                        .iter()
                        .any(|(redraw, _)| *redraw == Redraw::Slowly);
                    let before_count = state.frames_asked();

                    let requested = state.decide(&event.found, event.exiting, event.until_due);

                    if event.exiting {
                        prop_assert_eq!(state.asked(), Redraw::Idle);
                        prop_assert!(state.reasons().is_empty());
                        prop_assert!(!requested);
                        prop_assert_eq!(state.frames_asked(), before_count);
                        quiet_streak = 0;
                    } else if has_every {
                        prop_assert_eq!(state.asked(), Redraw::EveryFrame);
                        prop_assert!(requested);
                        prop_assert!(!state.reasons().contains(&SETTLING));
                        quiet_streak = 0;
                    } else {
                        quiet_streak += 1;
                        if prev_moved {
                            prop_assert_eq!(state.asked(), Redraw::EveryFrame);
                            prop_assert!(requested);
                            prop_assert!(state.reasons().contains(&SETTLING));
                            prop_assert_eq!(quiet_streak, 1);
                        } else {
                            let expected_redraw = if has_slow {
                                Redraw::Slowly
                            } else {
                                Redraw::Idle
                            };
                            prop_assert_eq!(state.asked(), expected_redraw);
                            prop_assert!(!requested);
                            prop_assert!(!state.reasons().contains(&SETTLING));
                        }
                    }

                    prop_assert_eq!(requested, state.asked() == Redraw::EveryFrame);
                    if requested {
                        expected_asked_count += 1;
                    }
                    prop_assert_eq!(state.frames_asked(), expected_asked_count);

                    prop_assert!(state.wait() <= safety_tick);
                    if state.asked() == Redraw::Slowly {
                        prop_assert!(state.wait() <= SLOW_FRAME);
                    }
                    if let Some(until) = event.until_due {
                        prop_assert!(state.wait() <= until);
                    }
                    let base_wait = if state.asked() == Redraw::Slowly {
                        SLOW_FRAME.min(safety_tick)
                    } else {
                        safety_tick
                    };
                    let expected_wait = event
                        .until_due
                        .map_or(base_wait, |until| base_wait.min(until));
                    prop_assert_eq!(state.wait(), expected_wait);

                    prev_moved = has_every;
                }

                // Once activity stops, at most one settling frame is requested
                // before the loop returns to Idle.
                let first_quiet = state.decide(&[], false, None);
                if prev_moved {
                    prop_assert!(first_quiet);
                    prop_assert_eq!(state.asked(), Redraw::EveryFrame);
                    prop_assert_eq!(state.reasons(), [SETTLING].as_slice());
                    expected_asked_count += 1;
                } else {
                    prop_assert!(!first_quiet);
                    prop_assert_eq!(state.asked(), Redraw::Idle);
                    prop_assert!(state.reasons().is_empty());
                }
                prop_assert_eq!(state.frames_asked(), expected_asked_count);

                let second_quiet = state.decide(&[], false, None);
                prop_assert!(!second_quiet);
                prop_assert_eq!(state.asked(), Redraw::Idle);
                prop_assert!(state.reasons().is_empty());
                prop_assert_eq!(state.frames_asked(), expected_asked_count);
                prop_assert_eq!(state.wait(), safety_tick);
            }

            #[test]
            fn app_exit_always_overrides_continuous_requests(
                safety_ms in 10u64..=2_000,
                found in prop::collection::vec(reason_strategy(), 0..=6),
                until_due in prop::option::of((0u64..=3_000).prop_map(Duration::from_millis)),
                had_motion in any::<bool>(),
            ) {
                let mut state = DrawOnChange::new(Duration::from_millis(safety_ms));
                if had_motion {
                    let _ = state.decide(&[(Redraw::EveryFrame, "tween")], false, None);
                }
                let before = state.frames_asked();
                for _ in 0..3 {
                    let requested = state.decide(&found, true, until_due);
                    prop_assert!(!requested);
                    prop_assert_eq!(state.asked(), Redraw::Idle);
                    prop_assert!(state.reasons().is_empty());
                    prop_assert_eq!(state.frames_asked(), before);
                }
            }

            #[test]
            fn ease_time_conserves_delta_and_caps_after_a_wait(
                asked in redraw_strategy(),
                prior_us in 0u64..=10_000_000,
                delta_us in 0u64..=5_000_000,
                wrap_secs in 1u64..=3_600,
            ) {
                let mut time = Time::<()>::default();
                let wrap = Duration::from_secs(wrap_secs);
                time.set_wrap_period(wrap);
                let t0 = Duration::from_micros(prior_us);
                let delta = Duration::from_micros(delta_us);
                let t1 = t0 + delta;
                time.advance_to(t0);
                time.advance_to(t1);

                let held = ease_time(asked, &mut time);

                prop_assert_eq!(time.elapsed(), t1);
                prop_assert_eq!(time.delta() + held, delta);
                prop_assert_eq!(time.wrap_period(), wrap);

                if asked == Redraw::EveryFrame || delta <= EASED_FRAME {
                    prop_assert_eq!(held, Duration::ZERO);
                    prop_assert_eq!(time.delta(), delta);
                } else {
                    prop_assert_eq!(time.delta(), EASED_FRAME);
                    prop_assert_eq!(held, delta - EASED_FRAME);
                }
            }
        }
    }
}
