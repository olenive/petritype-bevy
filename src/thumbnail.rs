//! The activity thumbnail's model in the viewer: one [`Activity`] per net
//! shown, fed by the mirrors, and the texture that draws the canvas's.
//!
//! [`ThumbnailPlugin`] keeps [`Activities`]: a [`NetActivity`] for the net
//! the canvas shows, the outer net or an inner net it descended into, and
//! one for each inner view open beside it, in the side panel or a window.
//! Each is built from the net's places and transitions when its view is
//! built, and again whenever the net's [`Epoch`] moves, so a rebuild of the
//! view, a reload, a resync and a reset each start a fresh one. Each holds a
//! whole-net [`Layout`] of its own, computed with the configuration of the
//! viewer's [`LayoutRes`] but never read from it, since that may hold the
//! layout of a filtered part, and the [`Grid`] built from it: the thumbnail
//! is the overview, whatever the [`ViewFilter`](crate::ViewFilter) narrows
//! the drawing to.
//!
//! The canvas's model takes the core events the mirror drains, as
//! [`PetritypeEvent`]s: the log of a net in process, or the events the
//! remote mirror translates wire notifications into. An inner view's takes
//! the events its view applied in the frame. Both then set each place's
//! count and each transition's in-flight state from the state the mirror
//! holds, whenever its version moves, which covers the counts the wire
//! gives with no event. Every model ticks once a frame by the frame's time.
//!
//! Each model is recorded while [`RecordSettings::on`], as it is by
//! default: a [`Recorder`] beside it bins what the model applied each
//! frame, a ring of the last ten minutes at a bin every 100 ms, marking each
//! bin with the running count of events the model took. Beside it an
//! [`EventLog`] keeps what the model took entry by entry, in order, a ring of
//! the last [`RecordSettings::events`], each entry at the position its bin
//! marks. [`SaveRecord`] writes the canvas's record as JSON under
//! [`RecordSettings::directory`], and its log beside it. [`History`] replays
//! the canvas's run: while it is on, the thumbnail shows the record folded
//! to a bin, or in [`HistoryMode::Events`] the log folded to an entry, each
//! entry shown for [`RecordSettings::dwell`], which the thumbnail's controls
//! move, while the recording goes on underneath. While
//! [`RecordSettings::drawing`] is on, as it is by default, the canvas's
//! drawing follows the history too: its colours, its tokens and its counts
//! are the fold's, the history's position on the drawing itself, and while
//! [`RecordSettings::motion`] is on a step by event moves the tokens of the
//! entry stepped over.
//!
//! All of that runs under `MinimalPlugins`. With an `Assets<Image>` in the
//! app, the plugin also keeps one texture ([`ThumbnailImage`]) of the
//! canvas's thumbnail, a pixel per cell, rewritten every frame and resized
//! when the grid changes, which the thumbnail panel draws first in its row.
//! The panel paints each pane's picture beside it with the same painter,
//! from that pane's live model and grid.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use bevy::asset::RenderAssetUsages;
use bevy::ecs::system::SystemParam;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use petritype::style::Rgb;
use petritype::{PlaceId, TransitionId};
use petritype_activity::{
    Activity, ActivitySettings, Entry, EventLog, EventPlayer, Grid, Player, Record, Recorder,
    Thumbnail,
};
use petritype_layout::{Direction, Ghosting, Layout, LayoutNode, LayoutTransition, PlaceKind};

use crate::history_view;
use crate::inner_nets::InnerNets;
use crate::mirror::{LayoutRes, MirrorSystems, PetritypeEvent};
use crate::reader::{Epoch, NetReader, NetView, PlaceSummary, TransitionSummary};
use crate::remote::InnerViewId;
use crate::run::RunMode;
use crate::theme::{NODE_ALPHA, Theme};

/// The activity model for every net shown, and the canvas's thumbnail as a
/// texture. Add it after [`MirrorPlugin`](crate::MirrorPlugin), whose
/// events it reads; [`PetritypePlugin`](crate::PetritypePlugin) adds both.
///
/// It needs no window: under `MinimalPlugins` the models are fed and
/// ticked, and [`Activities`] reads their levels. The texture is kept only
/// when the app has an `Assets<Image>`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ThumbnailPlugin;

impl Plugin for ThumbnailPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Activities>()
            .init_resource::<ThumbnailImage>()
            .init_resource::<RecordSettings>()
            .init_resource::<History>()
            .init_resource::<HistoryFold>()
            .init_resource::<history_view::Replay>()
            .init_resource::<LastSave>()
            .add_message::<SaveRecord>()
            .add_systems(
                Update,
                (
                    tick,
                    feed_canvas,
                    feed_views,
                    observe,
                    save_record,
                    play_history,
                    fold_history,
                    paint.run_if(resource_exists::<Assets<Image>>),
                )
                    .chain()
                    .in_set(ThumbnailSystems)
                    .after(MirrorSystems::Refresh),
            )
            .add_systems(Update, history_view::follow_tokens.after(ThumbnailSystems));
    }
}

/// [`ThumbnailPlugin`]'s systems, after the mirror's: the models tick and
/// take the frame's events, which the logs keep, the recorders take what
/// the models applied, a record asked for is saved, the history's players
/// move and fold, and the texture is painted. Order a system after this set
/// to read the levels of the frame, and before it to move the [`History`]
/// for the frame's picture and drawing.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThumbnailSystems;

/// The activity of every net shown: the one the canvas shows and each inner
/// view open beside it, all run by one [`ActivitySettings`].
///
/// The settings are the one thing to change here: every model takes them
/// at its next tick, keeping its levels. The settings window edits them.
#[derive(Resource, Debug, Default)]
pub struct Activities {
    settings: ActivitySettings,
    canvas: Option<NetActivity>,
    views: BTreeMap<InnerViewId, NetActivity>,
    /// How many recorders have been started, the last one's number.
    recordings: u64,
    /// How many event logs have been started, the last one's number.
    logs: u64,
}

impl Activities {
    /// No net yet, run by `settings` once there is one.
    pub fn new(settings: ActivitySettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    /// The settings every model runs by.
    pub fn settings(&self) -> &ActivitySettings {
        &self.settings
    }

    /// The settings, to change: every model takes the change at its next
    /// tick.
    pub fn settings_mut(&mut self) -> &mut ActivitySettings {
        &mut self.settings
    }

    /// The activity of the net the canvas shows, once there is one.
    pub fn canvas(&self) -> Option<&NetActivity> {
        self.canvas.as_ref()
    }

    /// The activity of an inner view open beside the canvas, in the side
    /// panel or a window. The view the canvas shows has none here: its
    /// activity is the [`canvas`](Activities::canvas)'s.
    pub fn view(&self, id: InnerViewId) -> Option<&NetActivity> {
        self.views.get(&id)
    }

    /// Every inner view open beside the canvas with its activity, in the
    /// order the views were opened: the panes' order, which the thumbnail
    /// row follows.
    pub fn views(&self) -> impl Iterator<Item = (InnerViewId, &NetActivity)> {
        self.views.iter().map(|(&id, shown)| (id, shown))
    }
}

/// How the viewer records the activity of each net shown: a viewer
/// resource of its own, beside the model's [`ActivitySettings`].
///
/// Each [`NetActivity`] has a [`Recorder`] and an [`EventLog`] while
/// [`on`](RecordSettings::on): the recorder with bins
/// [`bin`](RecordSettings::bin) wide in a ring of
/// [`capacity`](RecordSettings::capacity) bins, the last
/// [`length`](RecordSettings::length) of time, and the log a ring of the
/// last [`events`](RecordSettings::events) entries. Turning it off drops
/// every recorder and log; a new bin or length starts every recorder
/// afresh, so that a record is always uniform, and a new count of events
/// every log. The settings window edits it.
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct RecordSettings {
    /// Whether the nets shown are recorded: on by default.
    pub on: bool,
    /// How wide a bin is: 100 ms by default, rounded to whole milliseconds.
    pub bin: Duration,
    /// How much time the ring keeps: ten minutes by default.
    pub length: Duration,
    /// Where [`SaveRecord`] writes, relative to the working directory
    /// unless absolute: `records` by default, made when first written to.
    pub directory: PathBuf,
    /// How fast the [`History`] plays its bins: bins per bin width of wall
    /// time, 1 by default, the pace they were recorded at. The entries of
    /// [`HistoryMode::Events`] go at the [`dwell`](RecordSettings::dwell)
    /// instead.
    pub replay_speed: f32,
    /// How many entries each event log keeps, the last so many: 100 000 by
    /// default, at least one. An entry with two short token lists takes on
    /// the order of 150 bytes, so the default takes some 15 MB a net shown,
    /// and the window's most, a million, some 150 MB.
    pub events: usize,
    /// How long the [`History`] shows each entry in
    /// [`HistoryMode::Events`], whatever the real gaps between them: 300 ms
    /// by default. It is the pace that mode plays at.
    pub dwell: Duration,
    /// Whether the canvas's drawing follows the [`History`] while it is on,
    /// as the thumbnail does: on by default. Off, the drawing stays live
    /// while the thumbnail shows the history, for comparing the two.
    pub drawing: bool,
    /// Whether a step of the history by event moves the discs of the entry
    /// stepped over while the drawing follows it: on by default. A step
    /// moves them over [`STEP_MOTION`](crate::STEP_MOTION), play over the
    /// [`dwell`](RecordSettings::dwell). Off, the discs change count at once.
    pub motion: bool,
}

impl Default for RecordSettings {
    fn default() -> Self {
        Self {
            on: true,
            bin: Duration::from_millis(100),
            length: Duration::from_secs(600),
            directory: PathBuf::from("records"),
            replay_speed: 1.0,
            events: 100_000,
            dwell: Duration::from_millis(300),
            drawing: true,
            motion: true,
        }
    }
}

impl RecordSettings {
    /// How many bins the ring keeps: the length over the bin, at least one.
    pub fn capacity(&self) -> usize {
        let bin = self.bin.as_millis().max(1);
        usize::try_from(self.length.as_millis() / bin)
            .unwrap_or(usize::MAX)
            .max(1)
    }

    /// Whether `recorder` was started with these settings' bin and length.
    fn fits(&self, recorder: &Recorder) -> bool {
        let bin = Duration::from_millis(self.bin.as_millis().max(1) as u64);
        recorder.bin_width() == bin && recorder.capacity() == Some(self.capacity())
    }

    /// A recorder by these settings, started now on `activity` as it
    /// stands.
    fn start(&self, activity: &Activity) -> Recorder {
        let mut recorder = Recorder::new(self.bin, Some(self.capacity()), Some(SystemTime::now()));
        recorder.observe(activity.standing(), Duration::ZERO);
        recorder
    }

    /// Whether `log` was started with these settings' count of events.
    fn log_fits(&self, log: &EventLog) -> bool {
        log.capacity() == Some(self.events.max(1))
    }

    /// An event log by these settings, started now on `activity` as it
    /// stands.
    fn start_log(&self, activity: &Activity) -> EventLog {
        EventLog::new(
            Some(self.events),
            Some(SystemTime::now()),
            activity.standing_state(),
        )
    }
}

/// Asks for the canvas's record to be saved, as the settings window's *Save
/// record* button does: written as JSON under
/// [`RecordSettings::directory`], made if need be, named by
/// [`Record::file_name`] after the net, and the canvas's event log beside
/// it under the same stem, `<net>-<YYYYMMDD-HHMMSS>.events.json`. A net in
/// another process is named as it was loaded; a net in process, which has
/// no name, is `net`. With the `serde` feature only; without it the save
/// says so in [`LastSave`].
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SaveRecord;

/// What the last [`SaveRecord`] did, and when, for the settings window to
/// show beside its button.
#[derive(Resource, Debug, Clone, Default)]
pub struct LastSave {
    outcome: Option<Result<PathBuf, String>>,
    events: Option<PathBuf>,
    at: Duration,
}

impl LastSave {
    /// The record's file written, or why none was; `None` before the first
    /// save.
    pub fn outcome(&self) -> Option<&Result<PathBuf, String>> {
        self.outcome.as_ref()
    }

    /// The event log's file written beside the record, when the log was on.
    pub fn events(&self) -> Option<&std::path::Path> {
        self.events.as_deref()
    }

    /// When it was, by the app's clock.
    pub fn at(&self) -> Duration {
        self.at
    }
}

/// What the [`History`] replays: the record's bins by time, or the event
/// log's entries one at a time. `E` and the thumbnail controls' mode button
/// flip it, with the history on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HistoryMode {
    /// The record's bins, each a bin's width of time, at
    /// [`RecordSettings::replay_speed`]: how long things took. The default.
    #[default]
    Bins,
    /// The event log's entries, each shown for [`RecordSettings::dwell`]
    /// whatever the real gaps between them: the order things happened in.
    Events,
}

/// The replay of the canvas's run, toggled with `H` and moved by the
/// thumbnail's controls: while it is on, the thumbnail shows the record
/// folded to a bin, or in [`HistoryMode::Events`] the event log folded to an
/// entry, rather than the live model, and the recording goes on underneath,
/// so the range grows and the ring drops behind it.
///
/// The position is a bin's absolute index, as the canvas's [`Recorder`]
/// counts them, or in [`HistoryMode::Events`] an entry's absolute index, as
/// its [`EventLog`] counts them, so it holds still while bins or entries drop
/// behind it and moves to the oldest kept when it falls off. Turning it on
/// puts it at the newest. Playing moves it on
/// [`RecordSettings::replay_speed`] bins per bin width of wall time, or one
/// entry per [`RecordSettings::dwell`], and stops at the newest. A recorder
/// or log started afresh, for a new net or new settings, puts it at the
/// newest again. `E` flips the mode, the position going from a bin to the
/// first entry of its log range (for a bin with no event, of the next bin's
/// that has one), or from an entry to the bin whose range holds it, and to
/// the newest when there is none; flipped while the history is off, the mode
/// holds until it is turned on, at the newest. While
/// [`RecordSettings::drawing`] is on, the canvas's drawing follows it as the
/// thumbnail does, the net as it stood at the position: each place's count
/// in discs and in its count text, and the places' and transitions' colours
/// from the fold; the inner views in panes stay live.
#[derive(Resource, Debug, Default)]
pub struct History {
    on: bool,
    playing: bool,
    mode: HistoryMode,
    position: u64,
    /// Whether the position goes to the newest as soon as there is one: for
    /// a player just made, or a flip of the mode that found no match.
    to_newest: bool,
    /// The bins or entries played toward the next, while playing.
    progress: f32,
    /// The player of the canvas's record, and the number of the recording
    /// it follows.
    player: Option<(u64, Player)>,
    /// The player of the canvas's event log, and the number of the log it
    /// follows.
    events: Option<(u64, EventPlayer)>,
}

impl History {
    /// Whether the replay is on.
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Turns the replay on, at the newest, or off, back to the live
    /// thumbnail.
    pub fn toggle(&mut self) {
        self.on = !self.on;
        self.playing = false;
        self.progress = 0.0;
        self.player = None;
        self.events = None;
    }

    /// Turns the replay on at the newest, if it is off, with its players
    /// made at once on the canvas's recorder and event log in `activities`,
    /// so that a step, a jump or a seek right after it has the range kept to
    /// act on. On already, it does nothing.
    pub fn turn_on_at_newest(&mut self, activities: &Activities, settings: &RecordSettings) {
        if self.on {
            return;
        }
        self.toggle();
        self.follow(activities, settings);
    }

    /// To the oldest bin or entry kept, while on.
    pub fn jump_oldest(&mut self) {
        if let Some((first, _)) = self.range().filter(|_| self.on) {
            self.position = first;
        }
    }

    /// To the newest, which is the live thumbnail: turns the replay off, and
    /// playing stops. Off already, it does nothing.
    pub fn jump_newest(&mut self) {
        if self.on {
            self.toggle();
        }
    }

    /// What it replays: the record's bins or the event log's entries.
    pub fn mode(&self) -> HistoryMode {
        self.mode
    }

    /// Flips between the record's bins and the event log's entries. While
    /// on, the position goes from a bin to the first entry of its log range
    /// (for a bin with no event, of the next bin's that has one), or from an
    /// entry to the bin whose range holds it, and to the newest when there
    /// is none, and playing stops. While off, the mode alone flips, and the
    /// replay turned on starts at the newest.
    pub fn toggle_mode(&mut self) {
        if !self.on {
            self.mode = match self.mode {
                HistoryMode::Bins => HistoryMode::Events,
                HistoryMode::Events => HistoryMode::Bins,
            };
            return;
        }
        let (mode, mapped) = match self.mode {
            HistoryMode::Bins => (HistoryMode::Events, self.entry_of_bin(self.position)),
            HistoryMode::Events => (HistoryMode::Bins, self.bin_of_entry(self.position)),
        };
        self.mode = mode;
        self.playing = false;
        self.progress = 0.0;
        match mapped {
            Some(position) => {
                self.position = position;
                self.to_newest = false;
            }
            None => self.to_newest = true,
        }
    }

    /// Whether it is playing.
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Plays from where it stands, or pauses.
    pub fn toggle_play(&mut self) {
        self.playing = self.on && !self.playing;
        self.progress = 0.0;
    }

    /// The bin or entry shown, by its absolute index.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// The absolute indices of the oldest and the newest bin kept, or entry
    /// in [`HistoryMode::Events`], once there is one.
    pub fn range(&self) -> Option<(u64, u64)> {
        match self.mode {
            HistoryMode::Bins => {
                let (_, player) = self.player.as_ref()?;
                let first = player.first();
                (!player.is_empty()).then(|| (first, first + player.len() as u64 - 1))
            }
            HistoryMode::Events => {
                let (_, player) = self.events.as_ref()?;
                let first = player.first();
                (!player.is_empty()).then(|| (first, first + player.len() as u64 - 1))
            }
        }
    }

    /// Shows the bin or entry at absolute index `position`, clamped to the
    /// range kept.
    pub fn seek(&mut self, position: u64) {
        self.position = match self.range() {
            Some((first, last)) => position.clamp(first, last),
            None => position,
        };
    }

    /// One bin or entry back, while on.
    pub fn step_back(&mut self) {
        if self.on {
            self.seek(self.position.saturating_sub(1));
        }
    }

    /// One bin or entry on, while on.
    pub fn step_forward(&mut self) {
        if self.on {
            self.seek(self.position + 1);
        }
    }

    /// The record played, while on and recording.
    pub fn record(&self) -> Option<&Record> {
        self.player.as_ref().map(|(_, player)| player.record())
    }

    /// The event log's player, while on and logging: its entries and their
    /// positions.
    pub fn events(&self) -> Option<&EventPlayer> {
        self.events.as_ref().map(|(_, player)| player)
    }

    /// The model after the bin or entry shown, while on and with one to
    /// show.
    pub fn fold(&mut self) -> Option<&Activity> {
        let (first, _) = self.range()?;
        match self.mode {
            HistoryMode::Bins => {
                let index = usize::try_from(self.position - first).ok()?;
                let (_, player) = self.player.as_mut()?;
                Some(player.at(index))
            }
            HistoryMode::Events => {
                let (_, player) = self.events.as_mut()?;
                Some(player.at(self.position))
            }
        }
    }

    /// The mode, the position and the moment shown: `bin 1234, 0:12.3`, the
    /// moment the bin ends from the start of the recording, or `event 5678,
    /// 0:12.3`, when the entry came from the start of the log, as `m:ss.t`.
    pub fn time_text(&self) -> String {
        match self.mode {
            HistoryMode::Bins => {
                let width = self.record().map_or(0, |record| record.bin_width_ms);
                let end = self.position.saturating_add(1).saturating_mul(width);
                format!(
                    "bin {}, {}",
                    self.position,
                    clock_text(Duration::from_millis(end))
                )
            }
            HistoryMode::Events => {
                let at = self
                    .events()
                    .and_then(|player| player.get(self.position))
                    .map_or(0, |logged| logged.at_ms);
                format!(
                    "event {}, {}",
                    self.position,
                    clock_text(Duration::from_millis(at))
                )
            }
        }
    }

    /// Keeps the players on the canvas's recorder and event log in
    /// `activities`: each made when there is none or its recorder or log was
    /// started afresh, the one of the mode shown then at the newest, brought
    /// up to what they keep and run by the settings; then the position kept
    /// in the range. With nothing to show, playing stops.
    fn follow(&mut self, activities: &Activities, settings: &RecordSettings) {
        let shown = activities.canvas();
        match shown.and_then(|shown| shown.recorder.as_ref().map(|(n, r)| (*n, r, shown))) {
            None => self.player = None,
            Some((number, recorder, shown)) => match self.player.as_mut() {
                Some((following, player)) if *following == number => {
                    player.follow(recorder);
                    player.set_settings(activities.settings().clone());
                }
                _ => {
                    let player = Player::following(
                        recorder,
                        shown.grid(),
                        activities.settings().clone(),
                        Player::CHECKPOINT_EVERY,
                    );
                    self.player = Some((number, player));
                    if self.mode == HistoryMode::Bins {
                        self.to_newest = true;
                        self.playing = false;
                    }
                }
            },
        }
        match shown.and_then(|shown| shown.log.as_ref().map(|(n, log)| (*n, log, shown))) {
            None => self.events = None,
            Some((number, log, shown)) => match self.events.as_mut() {
                Some((following, player)) if *following == number => {
                    player.follow(log);
                    player.set_settings(activities.settings().clone());
                    player.set_dwell(settings.dwell);
                }
                _ => {
                    let player = EventPlayer::new(
                        log,
                        shown.grid(),
                        activities.settings().clone(),
                        settings.dwell,
                        EventPlayer::CHECKPOINT_EVERY,
                    );
                    self.events = Some((number, player));
                    if self.mode == HistoryMode::Events {
                        self.to_newest = true;
                        self.playing = false;
                    }
                }
            },
        }
        let Some((first, last)) = self.range() else {
            self.playing = false;
            return;
        };
        self.position = if self.to_newest {
            last
        } else {
            self.position.clamp(first, last)
        };
        self.to_newest = false;
    }

    /// The first entry at or after the log range of the bin at `bin`, or of
    /// the first bin after it that has one, when a bin holds no event.
    fn entry_of_bin(&self, bin: u64) -> Option<u64> {
        let (_, player) = self.player.as_ref()?;
        let (_, events) = self.events.as_ref()?;
        let from = usize::try_from(bin.checked_sub(player.first())?).ok()?;
        let seq = player
            .record()
            .bins
            .get(from..)?
            .iter()
            .find_map(|bin| bin.log.map(|(first, _)| first))?;
        events.position_at(seq)
    }

    /// The bin whose log range holds the position of the entry at `entry`.
    fn bin_of_entry(&self, entry: u64) -> Option<u64> {
        let (_, events) = self.events.as_ref()?;
        let seq = events.get(entry)?.seq;
        let (_, player) = self.player.as_ref()?;
        let at = player.record().bins.iter().position(|bin| {
            bin.log
                .is_some_and(|(first, last)| first <= seq && seq <= last)
        })?;
        Some(player.first() + at as u64)
    }
}

/// A time as `m:ss.t`: minutes, seconds and tenths.
pub(crate) fn clock_text(time: Duration) -> String {
    let tenths = time.as_millis() / 100;
    let (minutes, rest) = (tenths / 600, tenths % 600);
    format!("{minutes}:{:02}.{}", rest / 10, rest % 10)
}

/// The layout configuration a grid depends on: a change to any of these
/// moves cells, so the model's whole-net layout is computed again. Which
/// groups a view draws closed is not among them: the grid packs every
/// group open, as the net declares them (DESIGN §3.13).
#[derive(Debug, Clone, PartialEq)]
struct Shape {
    direction: Direction,
    ghosting: Ghosting,
}

impl Shape {
    fn of(layout: &Layout) -> Self {
        Self {
            direction: layout.direction,
            ghosting: layout.ghosting.clone(),
        }
    }
}

/// One shown net's activity: the model, the whole-net layout and the grid
/// of its thumbnail, and the [`Epoch`] whose ids they hold.
#[derive(Debug)]
pub struct NetActivity {
    activity: Activity,
    layout: Layout,
    grid: Grid,
    /// The subnet place of each port of a subnet place, by the place the
    /// net has for the port: whose cell a change at the port lights.
    windows: HashMap<PlaceId, PlaceId>,
    epoch: Epoch,
    shape: Shape,
    /// The view's version when the counts were last read from it.
    version: u64,
    /// The recorder, while recording is on, and its number.
    recorder: Option<(u64, Recorder)>,
    /// The event log, while recording is on, and its number.
    log: Option<(u64, EventLog)>,
    /// When the log began, by the app's clock: an entry's time is from here.
    log_began: Duration,
    /// How many positions the model has taken: one per event, and one per
    /// correction from the view's state while the log is on. The position
    /// the recorder marks and the log's entries carry.
    applied: u64,
    /// How many of them have been marked.
    marked: u64,
}

impl NetActivity {
    /// A fresh model of the net `view` shows, every level at 0, its counts
    /// and in-flight transitions read from the view, its layout computed
    /// whole with `config`'s configuration and every group of the net open,
    /// packed in the order the net declares them.
    fn build(view: &NetView, config: &Layout, settings: ActivitySettings) -> Self {
        let summaries = view.places();
        let places: Vec<(PlaceId, String)> = summaries
            .iter()
            .map(|info| (info.id, info.name.clone()))
            .collect();
        // The subnet place of each port: a closed subnet place is one cell,
        // and its ports have none of their own (DESIGN §3.12).
        let windows: HashMap<PlaceId, PlaceId> = summaries
            .iter()
            .filter_map(|info| match info.kind {
                PlaceKind::Port(subnet) => Some((info.id, subnet)),
                _ => None,
            })
            .collect();
        let laid: Vec<LayoutTransition> = view
            .transitions()
            .iter()
            .map(TransitionSummary::layout_transition)
            .collect();
        let transitions: Vec<(TransitionId, String)> = laid
            .iter()
            .map(|transition| (transition.id, transition.name.clone()))
            .collect();
        let groups = view.groups();
        let groups: Vec<&str> = groups.iter().map(String::as_str).collect();
        let mut layout = config.clone();
        // The overview, whatever a view closes.
        layout.closed.clear();
        layout.compute_named(
            summaries.iter().map(PlaceSummary::layout_place),
            laid,
            view.edges(),
            &groups,
        );
        let grid =
            Grid::from_layout_named(&layout, places.iter().cloned(), transitions.iter().cloned());
        let mut shown = Self {
            activity: Activity::named(places, transitions, settings),
            layout,
            grid,
            windows,
            epoch: view.epoch(),
            shape: Shape::of(config),
            version: view.version(),
            recorder: None,
            log: None,
            log_began: Duration::ZERO,
            applied: 0,
            marked: 0,
        };
        shown.read_state(view, Duration::ZERO);
        shown
    }

    /// Whether this was built for the net `epoch` names, with the layout
    /// configuration `config` has.
    fn fits(&self, epoch: Epoch, config: &Layout) -> bool {
        self.epoch == epoch && self.shape == Shape::of(config)
    }

    /// Every place's count and every transition's in-flight state, as the
    /// view holds them: no hit. Each that changes the model is logged as a
    /// correction, `at` after the log began, while the log is on; one that
    /// changes nothing logs nothing.
    fn read_state(&mut self, view: &NetView, at: Duration) {
        for place in view.places() {
            if self
                .activity
                .place(place.id)
                .is_some_and(|p| p.count != place.count)
            {
                self.activity.set_count(place.id, place.count);
                let (place, count) = (place.id, place.count);
                self.correct(Entry::Count { place, count }, at);
            }
        }
        for transition in view.transitions() {
            if self
                .activity
                .transition(transition.id)
                .is_some_and(|t| t.in_flight != transition.in_flight)
            {
                self.activity
                    .set_in_flight(transition.id, transition.in_flight);
                let (transition, on) = (transition.id, transition.in_flight);
                self.correct(Entry::InFlight { transition, on }, at);
            }
        }
        self.version = view.version();
    }

    /// A correction the model took from the view's state, logged at the
    /// next position while the log is on.
    fn correct(&mut self, entry: Entry, at: Duration) {
        if let Some((_, log)) = self.log.as_mut() {
            log.push(entry, self.applied, at);
            self.applied += 1;
        }
    }

    /// Takes a frame's events, then the counts and in-flight state from the
    /// view if its version moved since they were last read. The log, kept
    /// or started afresh to fit `settings` first, takes an entry for each
    /// event the model acts on, at the position the recorder marks for it,
    /// with the time `now` on the app's clock from the log's start.
    fn feed<'a>(
        &mut self,
        events: impl IntoIterator<Item = &'a petritype::Event>,
        view: &NetView,
        settings: &RecordSettings,
        now: Duration,
        logs: &mut u64,
    ) {
        self.keep_log(settings, now, logs);
        let at = now.saturating_sub(self.log_began);
        for event in events {
            self.activity.apply(event);
            if let Some((_, log)) = self.log.as_mut()
                && let Some(entry) = Entry::from_event(event)
            {
                log.push(entry, self.applied, at);
            }
            self.applied += 1;
            // A closed subnet place's one cell is lit by what happens at its
            // ports and inside it, in the live model.
            for subnet in self.subnets_touched(event) {
                self.activity.mutated(subnet, 1);
            }
        }
        // A remote net's subnets tell what they did in their own `nested`
        // notifications, which its mirror keeps for the frame: one light
        // each, as a lifted event of a net in process gives.
        for inside in view.subnet_activity() {
            self.activity.mutated(inside.place, 1);
        }
        if view.version() != self.version {
            self.read_state(view, at);
        }
    }

    /// The subnet places an event touched (DESIGN §3.12): the one a
    /// subnet's own event is lifted from, and the one of each port its
    /// tokens went into or out of, once each.
    fn subnets_touched(&self, event: &petritype::Event) -> Vec<PlaceId> {
        use petritype::Event;
        let mut touched: Vec<PlaceId> = Vec::new();
        let mut add = |subnet: PlaceId| {
            if !touched.contains(&subnet) {
                touched.push(subnet);
            }
        };
        let entries: Vec<PlaceId> = match event {
            Event::Subnet { place, .. } => {
                add(*place);
                Vec::new()
            }
            Event::Fired {
                consumed, produced, ..
            } => consumed.iter().chain(produced).map(|(p, _)| *p).collect(),
            Event::Launched { consumed, .. } | Event::Failed { consumed, .. } => {
                consumed.iter().map(|(p, _)| *p).collect()
            }
            Event::Distributed { produced, .. } => produced.iter().map(|(p, _)| *p).collect(),
            Event::Added { place, .. }
            | Event::Removed { place, .. }
            | Event::Mutated { place, .. } => vec![*place],
            _ => Vec::new(),
        };
        for place in entries {
            if let Some(&subnet) = self.windows.get(&place) {
                add(subnet);
            }
        }
        touched
    }

    /// The log while recording is on, started on the model as it stands,
    /// at `now`, when there is none or it keeps another count of events
    /// than `settings` asks for. Off, it is dropped.
    fn keep_log(&mut self, settings: &RecordSettings, now: Duration, logs: &mut u64) {
        if !settings.on {
            self.log = None;
            return;
        }
        if !self
            .log
            .as_ref()
            .is_some_and(|(_, log)| settings.log_fits(log))
        {
            *logs += 1;
            self.log = Some((*logs, settings.start_log(&self.activity)));
            self.log_began = now;
        }
    }

    /// The frame's record: what the model applied goes to the recorder,
    /// started or started afresh to fit `settings`, the events it took
    /// marked as the positions of the frame. Off, the recorder is dropped
    /// and what the model applied with it.
    fn observe(&mut self, settings: &RecordSettings, elapsed: Duration, recordings: &mut u64) {
        if !settings.on {
            self.recorder = None;
            self.activity.take_delta();
            self.marked = self.applied;
            return;
        }
        if !self
            .recorder
            .as_ref()
            .is_some_and(|(_, recorder)| settings.fits(recorder))
        {
            *recordings += 1;
            self.recorder = Some((*recordings, settings.start(&self.activity)));
        }
        let Some((_, recorder)) = self.recorder.as_mut() else {
            return;
        };
        if self.applied > self.marked {
            recorder.mark(self.marked);
            recorder.mark(self.applied - 1);
            self.marked = self.applied;
        }
        recorder.observe(self.activity.take_delta(), elapsed);
    }

    /// The recorder, while recording is on.
    pub fn recorder(&self) -> Option<&Recorder> {
        self.recorder.as_ref().map(|(_, recorder)| recorder)
    }

    /// The record of what the recorder keeps, on the grid, with the
    /// settings in force: `None` while recording is off.
    pub fn record(&self) -> Option<Record> {
        self.recorder()
            .map(|recorder| recorder.record(&self.grid, Some(self.activity.settings())))
    }

    /// How many positions the model has taken, the numbers the record's
    /// bins mark and the log's entries carry, from 0: one per event, and one
    /// per correction from the view's state while the log is on.
    pub fn events_applied(&self) -> u64 {
        self.applied
    }

    /// The event log, while recording is on: the entries the model took, in
    /// order, each at the position the record's bins mark.
    pub fn log(&self) -> Option<&EventLog> {
        self.log.as_ref().map(|(_, log)| log)
    }

    /// The model: levels, flow and counts by node.
    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    /// Where each node's cell goes.
    pub fn grid(&self) -> &Grid {
        &self.grid
    }

    /// The whole net's layout the grid was built from.
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The net the model's ids belong to.
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// The thumbnail as it stands, in `theme`'s colours.
    pub fn thumbnail(&self, theme: Theme) -> Thumbnail {
        Thumbnail::new(
            &self.activity,
            &self.grid,
            self.activity.settings().hue,
            &cell_palette(theme),
        )
    }
}

/// The thumbnail's palette for a theme: the activity crate's, whose two
/// palettes mirror the viewer's two themes. A transition at rest is the
/// fireable green, so that the resting cells tell a place from a
/// transition.
pub(crate) fn cell_palette(theme: Theme) -> petritype_activity::Palette {
    match theme {
        Theme::Light => petritype_activity::Palette::LIGHT,
        Theme::Dark => petritype_activity::Palette::DARK,
    }
}

/// The drawing's palette for a theme, under the decay: the
/// [cell palette](cell_palette) with a transition at rest in the theme's
/// idle colour, so that a transition flashes green when it fires and fades
/// back to the idle grey. A place at rest is the theme's place fill in
/// both.
pub(crate) fn drawing_palette(theme: Theme) -> petritype_activity::Palette {
    let [red, green, blue, _] = theme.palette().transition_idle.to_srgba().to_u8_array();
    petritype_activity::Palette {
        transition_dim: Rgb(red, green, blue),
        ..cell_palette(theme)
    }
}

/// A cell colour as a node's fill, as see-through as the theme's.
fn fill(Rgb(red, green, blue): Rgb) -> Color {
    Color::srgba_u8(red, green, blue, NODE_ALPHA)
}

/// The [`History`]'s fold for the frame: the model after the bin or entry
/// shown, copied once a frame, after the history moves, by the one call of
/// [`History::fold`] in it. The thumbnail paints it, and the canvas's
/// drawing follows it while [`RecordSettings::drawing`] is on. `None` while
/// the history is off or has nothing to show.
#[derive(Resource, Debug, Default)]
pub(crate) struct HistoryFold(Option<Activity>);

/// What the canvas's drawing takes its levels from this frame, and the one
/// place that decides it: the [`History`]'s fold while the history shows
/// one and [`RecordSettings::drawing`] is on; else the live model under
/// Activate with [`decay_in_drawing`](ActivitySettings::decay_in_drawing)
/// on; else nothing, and the drawing shows the net's own state alone. The
/// colour systems, the history discs, the count texts, the panes, the
/// tooltip and the inspector all ask it; the history's frame goes by
/// [`History::is_on`] and [`RecordSettings::drawing`] alone, so that it
/// shows before the first fold.
#[derive(SystemParam)]
pub(crate) struct DrawingSource<'w> {
    activities: Option<Res<'w, Activities>>,
    fold: Option<Res<'w, HistoryFold>>,
    record: Option<Res<'w, RecordSettings>>,
    mode: Option<Res<'w, RunMode>>,
}

impl DrawingSource<'_> {
    /// The levels the drawing takes this frame, and where from.
    pub(crate) fn get(&self) -> Option<Drawing<'_>> {
        let follows = self.record.as_deref().is_none_or(|record| record.drawing);
        if let Some(fold) = self.fold.as_deref().and_then(|fold| fold.0.as_ref())
            && follows
        {
            return Some(Drawing::History(fold));
        }
        let activities = self.activities.as_deref()?;
        let decays = self.mode.as_deref() == Some(&RunMode::Activate)
            && activities.settings.decay_in_drawing;
        decays
            .then_some(activities.canvas.as_ref())
            .flatten()
            .map(|shown| Drawing::Decay(&shown.activity))
    }

    /// The fold, while the drawing follows the history.
    pub(crate) fn history(&self) -> Option<&Activity> {
        match self.get()? {
            Drawing::History(fold) => Some(fold),
            Drawing::Decay(_) => None,
        }
    }

    /// Whether the drawing follows the history this frame.
    pub(crate) fn follows_history(&self) -> bool {
        self.history().is_some()
    }
}

/// The levels the canvas's drawing is coloured by, and where they come
/// from: what [`DrawingSource::get`] answers.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Drawing<'a> {
    /// The history's fold: the drawing shows the net as it stood at the
    /// history's position, its colours, its tokens and its counts, and
    /// nothing of the live net's state.
    History(&'a Activity),
    /// The live model, under Activate with the decay in the drawing on: the
    /// places' colours, and the colours of the transitions at rest.
    Decay(&'a Activity),
}

impl<'a> Drawing<'a> {
    /// The model drawn from.
    pub(crate) fn activity(self) -> &'a Activity {
        match self {
            Drawing::History(activity) | Drawing::Decay(activity) => activity,
        }
    }

    /// The colour the drawing fills a place with: its glow and, under the
    /// flow hue, its flow, in `palette`'s colours (the
    /// [drawing palette](drawing_palette)), as see-through as the theme's
    /// place fill.
    pub(crate) fn place_colour(
        self,
        place: PlaceId,
        palette: &petritype_activity::Palette,
    ) -> Color {
        let activity = self.activity();
        let flow = activity.place(place).map_or(0.0, |p| p.flow);
        let glow = activity.glow(LayoutNode::Place(place));
        fill(palette.place(glow, flow, activity.settings().hue))
    }

    /// The colour the drawing fills a transition with, in `palette`'s
    /// colours (the [drawing palette](drawing_palette)), as see-through as
    /// the theme's fills: its glow, toward the failed colour while its
    /// failure lasts. One in flight in the history's fold takes the running
    /// colour; a live one's flight is its state's to draw.
    pub(crate) fn transition_colour(
        self,
        transition: TransitionId,
        palette: &petritype_activity::Palette,
    ) -> Color {
        let activity = self.activity();
        let level = activity.transition(transition);
        let failure = level.map_or(0.0, |t| t.failure) * activity.freshness();
        let glow = activity.glow(LayoutNode::Transition(transition));
        let in_flight = matches!(self, Drawing::History(_)) && level.is_some_and(|t| t.in_flight);
        fill(palette.transition(glow, failure, in_flight))
    }

    /// The colour the drawing fills the box of the closed group called
    /// `group` in `layout` with (DESIGN §3.13): as it fills the transitions
    /// hidden in the box, by their brightest glow and freshest failure, and
    /// in the running colour while the history's fold has one of them in
    /// flight; at rest, a place's colour at rest, since a box is filled as
    /// a place is. So a box whose transition fired flashes and fades as the
    /// transition would.
    pub(crate) fn group_colour(
        self,
        group: &str,
        layout: &Layout,
        palette: &petritype_activity::Palette,
    ) -> Color {
        let activity = self.activity();
        let (mut glow, mut failure, mut in_flight) = (0.0_f32, 0.0_f32, false);
        let transitions = (0..activity.transition_count())
            .filter_map(|k| u32::try_from(k).ok())
            .map(TransitionId::new);
        for transition in transitions {
            let node = LayoutNode::Transition(transition);
            if layout.hidden_in(node) != Some(group) {
                continue;
            }
            let level = activity.transition(transition).unwrap_or_default();
            glow = glow.max(activity.glow(node));
            failure = failure.max(level.failure);
            in_flight |= matches!(self, Drawing::History(_)) && level.in_flight;
        }
        let palette = petritype_activity::Palette {
            transition_dim: palette.place_dim,
            ..*palette
        };
        fill(palette.transition(glow, failure * activity.freshness(), in_flight))
    }
}

/// The canvas's thumbnail as a texture, a pixel per cell, once
/// [`ThumbnailPlugin`] has made it: it needs an `Assets<Image>`. Its size
/// is the grid's, at least one pixel each way.
#[derive(Resource, Debug, Clone, Default)]
pub struct ThumbnailImage(Option<Handle<Image>>);

impl ThumbnailImage {
    /// The texture, once there is one.
    pub fn handle(&self) -> Option<&Handle<Image>> {
        self.0.as_ref()
    }
}

/// Ticks every model by the frame's time, giving it the settings first if
/// they changed.
fn tick(time: Res<Time>, mut activities: ResMut<Activities>) {
    let Activities {
        settings,
        canvas,
        views,
        ..
    } = &mut *activities;
    for shown in canvas.iter_mut().chain(views.values_mut()) {
        if shown.activity.settings() != settings {
            shown.activity.set_settings(settings.clone());
        }
        shown.activity.tick(time.delta());
    }
}

/// Feeds the canvas's model the frame's events, or builds a fresh one when
/// the canvas shows another net, or another state of it, than the model
/// was built for. A fresh model is read from the state as it stands, so the
/// frame's events, which may be the old net's, are dropped.
fn feed_canvas(
    net: NetReader,
    layout: Res<LayoutRes>,
    time: Res<Time>,
    record: Res<RecordSettings>,
    mut events: MessageReader<PetritypeEvent>,
    mut activities: ResMut<Activities>,
) {
    let view = net.view();
    let activities = &mut *activities;
    match activities.canvas.as_mut() {
        Some(shown) if shown.fits(view.epoch(), &layout) => {
            shown.feed(
                events.read().map(|PetritypeEvent(event)| event),
                &view,
                &record,
                time.elapsed(),
                &mut activities.logs,
            );
        }
        _ => {
            events.clear();
            activities.canvas = Some(NetActivity::build(
                &view,
                &layout,
                activities.settings.clone(),
            ));
        }
    }
}

/// Feeds each inner view's model the events its view applied in the
/// frame, builds one for a view newly open or rebuilt, and forgets the
/// views closed. The view the canvas shows is the canvas's.
fn feed_views(
    inner: InnerNets,
    layout: Res<LayoutRes>,
    time: Res<Time>,
    record: Res<RecordSettings>,
    mut activities: ResMut<Activities>,
) {
    let activities = &mut *activities;
    let Some(inner) = inner.get() else {
        activities.views.clear();
        return;
    };
    let canvas = inner.canvas_view();
    let mut open = Vec::new();
    for id in inner.views() {
        if Some(id) == canvas {
            continue;
        }
        let Some(view) = inner.net_view(id) else {
            continue;
        };
        open.push(id);
        match activities.views.get_mut(&id) {
            Some(shown) if shown.fits(view.epoch(), &layout) => {
                shown.feed(
                    inner.events(id),
                    &view,
                    &record,
                    time.elapsed(),
                    &mut activities.logs,
                );
            }
            _ => {
                activities.views.insert(
                    id,
                    NetActivity::build(&view, &layout, activities.settings.clone()),
                );
            }
        }
    }
    activities.views.retain(|id, _| open.contains(id));
}

/// Gives every recorder what its model applied in the frame, with the
/// frame's time: [`NetActivity::observe`].
fn observe(time: Res<Time>, settings: Res<RecordSettings>, mut activities: ResMut<Activities>) {
    let Activities {
        canvas,
        views,
        recordings,
        ..
    } = &mut *activities;
    for shown in canvas.iter_mut().chain(views.values_mut()) {
        shown.observe(&settings, time.delta(), recordings);
    }
}

/// Saves the canvas's record when asked, and keeps what came of it in
/// [`LastSave`], with a line in the log.
fn save_record(
    mut asked: MessageReader<SaveRecord>,
    activities: Res<Activities>,
    settings: Res<RecordSettings>,
    net: NetReader,
    time: Res<Time>,
    mut last: ResMut<LastSave>,
) {
    if asked.read().count() == 0 {
        return;
    }
    let view = net.view();
    let name = view
        .remote()
        .and_then(|remote| remote.net_name())
        .unwrap_or("net");
    let (outcome, events) = match save(&activities, &settings, name) {
        Ok((path, events)) => (Ok(path), events),
        Err(why) => (Err(why), None),
    };
    match (&outcome, &events) {
        (Ok(path), Some(events)) => info!(
            "saved the activity record to {} and its event log to {}",
            path.display(),
            events.display()
        ),
        (Ok(path), None) => info!("saved the activity record to {}", path.display()),
        (Err(why), _) => warn!("the activity record was not saved: {why}"),
    }
    *last = LastSave {
        outcome: Some(outcome),
        events,
        at: time.elapsed(),
    };
}

/// The name of the event log's file beside a record's file named
/// `record`: the same stem, `.events.json` in place of `.record.json`.
#[cfg(feature = "serde")]
fn events_name(record: &str) -> String {
    let stem = record.strip_suffix(".record.json").unwrap_or(record);
    format!("{stem}.events.json")
}

/// Writes the canvas's record under the settings' directory, named after
/// `net`, and its event log beside it while the log is on: the paths
/// written, or why not.
#[cfg(feature = "serde")]
fn save(
    activities: &Activities,
    settings: &RecordSettings,
    net: &str,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    let shown = activities.canvas().ok_or("no net is shown")?;
    let record = shown.record().ok_or("recording is off")?;
    std::fs::create_dir_all(&settings.directory)
        .map_err(|e| format!("{}: {e}", settings.directory.display()))?;
    let name = record.file_name(net);
    let path = settings.directory.join(&name);
    let file = std::fs::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    record
        .write_json(file)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let Some(log) = shown.log() else {
        return Ok((path, None));
    };
    let events = settings.directory.join(events_name(&name));
    let file = std::fs::File::create(&events).map_err(|e| format!("{}: {e}", events.display()))?;
    log.write_json(file)
        .map_err(|e| format!("{}: {e}", events.display()))?;
    Ok((path, Some(events)))
}

/// Without the `serde` feature there is no JSON to write.
#[cfg(not(feature = "serde"))]
fn save(_: &Activities, _: &RecordSettings, _: &str) -> Result<(PathBuf, Option<PathBuf>), String> {
    Err("saving a record needs the serde feature".to_owned())
}

/// Keeps the [`History`]'s players on the canvas's recorder and event log
/// while it is on ([`History::follow`]), and moves the position on while
/// playing, by the replay speed in bins or by the dwell in entries.
fn play_history(
    time: Res<Time>,
    activities: Res<Activities>,
    settings: Res<RecordSettings>,
    mut history: ResMut<History>,
) {
    if !history.on {
        if history.player.is_some() {
            history.player = None;
        }
        if history.events.is_some() {
            history.events = None;
        }
        return;
    }
    let history = &mut *history;
    history.follow(&activities, &settings);
    let Some((_, last)) = history.range() else {
        return;
    };
    if history.playing {
        // A bin per bin width over the replay speed, or an entry per dwell.
        let (speed, pace) = match history.mode {
            HistoryMode::Bins => (
                settings.replay_speed.max(0.0),
                history
                    .record()
                    .map_or(0.0, |record| record.bin_width().as_secs_f32()),
            ),
            HistoryMode::Events => (1.0, settings.dwell.as_secs_f32()),
        };
        if pace > 0.0 {
            history.progress += speed * time.delta_secs() / pace;
        }
        let whole = history.progress.floor();
        history.progress -= whole;
        history.position = history.position.saturating_add(whole as u64).min(last);
        if history.position == last {
            history.playing = false;
            history.progress = 0.0;
        }
    }
}

/// Copies the history's fold for the frame into [`HistoryFold`], or clears
/// it while the history is off or has nothing to show: the one call of
/// [`History::fold`] in a frame, which everything that draws the fold
/// reads.
fn fold_history(mut history: ResMut<History>, mut kept: ResMut<HistoryFold>) {
    let fold = if history.on { history.fold() } else { None };
    match (fold, &mut kept.0) {
        (Some(fold), Some(kept)) => kept.clone_from(fold),
        (fold, kept) => *kept = fold.cloned(),
    }
}

/// Paints the canvas's thumbnail into the texture, a pixel per cell,
/// making the texture first if there is none: the history's fold while it
/// has one to show, else the live model, by [`paint_picture`].
fn paint(
    activities: Res<Activities>,
    fold: Res<HistoryFold>,
    theme: Option<Res<Theme>>,
    mut image: ResMut<ThumbnailImage>,
    mut images: ResMut<Assets<Image>>,
) {
    let theme = theme.map_or_else(Theme::default, |theme| *theme);
    let Some(shown) = activities.canvas() else {
        return;
    };
    let handle = match image.0.as_ref().filter(|handle| images.contains(*handle)) {
        Some(handle) => handle.clone(),
        None => {
            let handle = images.add(blank_picture(theme));
            image.0 = Some(handle.clone());
            handle
        }
    };
    let Some(mut texture) = images.get_mut(&handle) else {
        return;
    };
    let activity = fold.0.as_ref().unwrap_or(&shown.activity);
    paint_picture(activity, shown.grid(), theme, &mut texture);
}

/// A picture's texture before its first painting: a pixel of `theme`'s
/// page colour, sampled nearest, so that a cell scaled up stays a crisp
/// square.
pub(crate) fn blank_picture(theme: Theme) -> Image {
    let page = cell_palette(theme).page;
    let mut fresh = Image::new_fill(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[page.0, page.1, page.2, 255],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    fresh.sampler = ImageSampler::nearest();
    fresh
}

/// The painter of every picture in the thumbnail row: `activity` on
/// `grid`, a pixel per cell in `theme`'s colours and the page colour
/// between cells, into `image`, resized to the grid and at least a pixel
/// each way.
pub(crate) fn paint_picture(activity: &Activity, grid: &Grid, theme: Theme, image: &mut Image) {
    let palette = cell_palette(theme);
    let thumbnail = Thumbnail::new(activity, grid, activity.settings().hue, &palette);
    let (columns, rows) = (thumbnail.columns().max(1), thumbnail.rows().max(1));
    let size = Extent3d {
        width: columns as u32,
        height: rows as u32,
        depth_or_array_layers: 1,
    };
    let page = palette.page;
    let mut bytes = vec![0; columns * rows * 4];
    for pixel in bytes.as_chunks_mut::<4>().0 {
        *pixel = [page.0, page.1, page.2, 255];
    }
    for (column, row, Rgb(red, green, blue)) in thumbnail.cells() {
        let at = (row * columns + column) * 4;
        bytes[at..at + 4].copy_from_slice(&[red, green, blue, 255]);
    }
    if image.texture_descriptor.size != size {
        image.resize(size);
    }
    image.data = Some(bytes);
}
