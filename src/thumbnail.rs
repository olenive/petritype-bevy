//! The activity thumbnail's model in the viewer: one [`Activity`] per net
//! shown, fed by the mirrors, and the texture that draws the canvas's.
//!
//! [`ThumbnailPlugin`] keeps [`Activities`]: a [`NetActivity`] for the net
//! the canvas shows, the outer net or an inner net it descended into, and
//! one for each inner view open beside it, in the side panel or a window.
//! Each is built from the net's places and transitions when its view is
//! built, and again whenever the net's [`Epoch`] moves, so a rebuild of the
//! view, a reload, a resync and a reset each start a fresh one. The canvas
//! showing another net is none of those: the activity of the net it leaves
//! is kept, its record and its clocks with it, and taken up again
//! when the canvas shows that net once more, as long as the source shows
//! the same loaded net at the same generation, or the same net in process
//! ([`Activities::kept`], [`RecordSettings::kept_nets`]). Each holds a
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
//! A kept model whose net the source still follows, the loaded net or the
//! net in process while the canvas is inside it, or an inner net a pane
//! still shows, takes that net's events of the frame and ticks and records
//! as the canvas's does; one whose net nobody follows any more waits, and
//! when the canvas shows its net again it decays over the time away, its
//! recorder takes that time as empty bins, and its counts and in-flight
//! state are set from the view.
//!
//! Each model is recorded while [`RecordSettings::on`], as it is by
//! default: a [`Recorder`] beside it bins what the model applied each
//! frame, a ring of the last ten minutes at a bin every 100 ms, marking each
//! bin with the first and last positions on the session's sequence its net
//! took in the frame. The event logs are the [`Histories`]': every net of
//! the session, the loaded net or the net in process and every inner net
//! at any depth, shown or not, has one from its first event, each entry at
//! a position on that one sequence (DESIGN §3.14). [`SaveRecord`] writes
//! the canvas's record as JSON under [`RecordSettings::directory`], and its
//! net's log beside it. [`History`] replays the canvas's run: while it is
//! on, the thumbnail shows the canvas's net's log folded to an entry, as it
//! does when turned on, each entry shown for [`RecordSettings::dwell`], or
//! in [`HistoryMode::Bins`] the record folded to a bin, which the history
//! player at the canvas's bottom-left corner moves, while the recording goes on
//! underneath; going into an inner net and back out, it shows each net at
//! the same moment. While
//! [`RecordSettings::drawing`] is on, as it is by default, the canvas's
//! drawing follows the history too: its colours, its tokens and its counts
//! are the fold's, the history's position on the drawing itself, by event
//! with the places the entry shown took from and put into in the input and
//! the output colour, as a live firing lights them ([`entry_highlights`]),
//! and while [`RecordSettings::motion`] is on a step by event moves the
//! tokens of the entry stepped over.
//!
//! All of that runs under `MinimalPlugins`. With an `Assets<Image>` in the
//! app, the plugin also keeps one texture ([`ThumbnailImage`]) of the
//! canvas's thumbnail, a pixel per cell, rewritten every frame and resized
//! when the grid changes, which the thumbnail panel draws first in its row.
//! The panel paints each pane's picture beside it with the same painter,
//! from that pane's live model and grid.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Duration;

use bevy::asset::RenderAssetUsages;
use bevy::ecs::system::SystemParam;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use petritype::style::Rgb;
use petritype::{PlaceId, TransitionId};
use petritype_activity::{
    Activity, ActivitySettings, Entry, EventPlayer, Grid, Player, Record, Recorder, Roster,
    Thumbnail,
};
use petritype_layout::{Direction, Ghosting, Layout, LayoutNode, LayoutTransition, PlaceKind};

use crate::histories::{Histories, NetName};
use crate::history_view;
use crate::inner_nets::{InnerNets, Inners};
use crate::mirror::{LayoutRes, MirrorSystems, PetritypeEvent};
use crate::reader::{ArcSummary, Epoch, NetReader, NetView, PlaceSummary, TransitionSummary};
use crate::redraw::{DrawOnChange, Redraw};
use crate::remote::InnerViewId;
use crate::run::RunMode;
use crate::theme::{NODE_ALPHA, Theme};
use crate::view::PlaceState;
use crate::viewer_log::ViewerLog;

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
            .init_resource::<Histories>()
            .init_resource::<ThumbnailImage>()
            .init_resource::<RecordSettings>()
            .init_resource::<History>()
            .init_resource::<HistoryFold>()
            .init_resource::<crate::pane_history::PaneFolds>()
            .init_resource::<history_view::Replay>()
            .init_resource::<LastSave>()
            .add_message::<SaveRecord>()
            .add_systems(
                Update,
                (
                    crate::histories::leave_kept_views,
                    crate::histories::steer_recording,
                    crate::histories::record,
                    tick,
                    feed_canvas,
                    feed_views,
                    feed_kept,
                    observe,
                    save_record,
                    play_history,
                    fold_history,
                    crate::pane_history::fold_panes,
                    paint.run_if(resource_exists::<Assets<Image>>),
                )
                    .chain()
                    .in_set(ThumbnailSystems)
                    .after(MirrorSystems::Refresh),
            )
            .add_systems(
                Update,
                (
                    history_view::follow_tokens,
                    crate::pane_history::follow_pane_tokens,
                )
                    .after(ThumbnailSystems),
            );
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
/// view open beside it, all run by one [`ActivitySettings`]; and that of
/// each net the canvas showed and left, kept for when it shows it again.
///
/// The settings are the one thing to change here: every model takes them
/// at its next tick, keeping its levels. The settings window edits them.
///
/// A net the canvas leaves, by a descend, an ascend or a view of it gone,
/// keeps its model, its record, its log and its clocks, by the net it is
/// (the loaded net or the net in process, or an inner net by the id that
/// stays with it while its token moves), for as long as the source shows
/// the same loaded net at the same generation, or the same net in process:
/// a reset, a reload or a new connection drops them, as it starts the
/// canvas's afresh. Turning the recording off drops them too. At most
/// [`RecordSettings::kept_nets`] are kept, the one left longest ago dropped
/// first.
#[derive(Resource, Debug, Default)]
pub struct Activities {
    settings: ActivitySettings,
    canvas: Option<NetActivity>,
    /// Which net the canvas's activity is of.
    canvas_key: Option<NetKey>,
    views: BTreeMap<InnerViewId, NetActivity>,
    /// The nets the canvas left, the one left longest ago first.
    kept: Vec<(NetKey, NetActivity)>,
    /// How many recorders have been started, the last one's number.
    recordings: u64,
}

/// The least level of a glow that is drawn: a step below it changes no
/// pixel of the thumbnail.
const SEEN_LEVEL: f32 = 1.0 / 256.0;

/// How soon `activity` changes by itself, as its levels fade on the wall
/// clock: every frame while a pulse or a failure is seen, slowly while only
/// an ember or a flow is, which fade on the ember's half-life, or while the
/// dim of a stale picture still fades. A transition in flight holds its
/// pulse, which does not fade until it lands.
fn activity_redraw(activity: &Activity) -> Redraw {
    let settings = activity.settings();
    let wall = |clock: petritype_activity::Clock| clock == petritype_activity::Clock::Wall;
    let (mut quick, mut slow) = (0.0_f32, 0.0_f32);
    for index in 0..activity.place_count() {
        if let Some(place) = u32::try_from(index)
            .ok()
            .and_then(|i| activity.place(PlaceId::new(i)))
        {
            quick = quick.max(place.pulse);
            slow = slow.max(place.ember).max(place.flow);
        }
    }
    for index in 0..activity.transition_count() {
        if let Some(transition) = u32::try_from(index)
            .ok()
            .and_then(|i| activity.transition(TransitionId::new(i)))
        {
            if !transition.in_flight {
                quick = quick.max(transition.pulse);
            }
            quick = quick.max(transition.failure);
            slow = slow.max(transition.ember);
        }
    }
    if wall(settings.pulse.clock) && quick >= SEEN_LEVEL {
        return Redraw::EveryFrame;
    }
    let floor = settings.stale_floor.clamp(0.0, 1.0);
    let dimming = settings.stale_dim() && activity.freshness() - floor >= SEEN_LEVEL;
    if (wall(settings.ember.clock) && slow >= SEEN_LEVEL) || dimming {
        return Redraw::Slowly;
    }
    Redraw::Idle
}

impl Activities {
    /// How soon the models of the nets shown change by themselves: the
    /// soonest any of them needs a frame.
    pub(crate) fn redraw(&self) -> Redraw {
        self.canvas
            .iter()
            .chain(self.views.values())
            .map(|shown| activity_redraw(&shown.activity))
            .max()
            .unwrap_or_default()
    }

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

    /// The key of the net the canvas shows in the [`Histories`], once there
    /// is one: `Some(None)` for the loaded net or the net in process, and
    /// `Some(Some(id))` for an inner net, by its nested id or its own net
    /// id.
    pub fn canvas_name(&self) -> Option<NetName> {
        self.canvas_key.as_ref().map(|key| key.inner.clone())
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

    /// The activity of each net the canvas showed and left, kept for when
    /// it shows that net again, the one left longest ago first.
    pub fn kept(&self) -> impl Iterator<Item = &NetActivity> {
        self.kept.iter().map(|(_, shown)| shown)
    }

    /// Keeps `left`, the activity of the net `key` the canvas has just
    /// left, recorded up to `now`, behind the others, and drops the ones
    /// left longest ago past `record`'s bound. While recording is off
    /// nothing is kept.
    fn keep(
        &mut self,
        key: NetKey,
        mut left: NetActivity,
        record: &RecordSettings,
        (now, frame): (Duration, Duration),
        marks: Option<(u64, u64)>,
    ) {
        if !record.on || record.kept_nets == 0 || key.from_history {
            return;
        }
        // Ticked for the frame already, as the canvas's; recorded for it
        // here, so that it stands at `now`.
        left.observe(record, frame, &mut self.recordings, marks);
        left.at = now;
        self.kept.retain(|(kept, _)| *kept != key);
        self.kept.push((key, left));
        let over = self.kept.len().saturating_sub(record.kept_nets);
        self.kept.drain(..over);
    }

    /// The kept activity of the net `key`, taken out, when it still fits
    /// the net `epoch` names with the layout configuration `config` has;
    /// one that does not is dropped.
    fn take_kept(&mut self, key: &NetKey, epoch: Epoch, config: &Layout) -> Option<NetActivity> {
        let at = self.kept.iter().position(|(kept, _)| kept == key)?;
        let (_, shown) = self.kept.remove(at);
        shown.fits_again(epoch, config).then_some(shown)
    }
}

/// Which net the canvas shows, as [`Activities`] keeps the activity of a
/// net it left by: the run the net belongs to and the net within it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NetKey {
    run: Run,
    /// `None` for the loaded net or the net in process; for an inner net
    /// the id that stays with it while its token moves: its nested id, or
    /// for a net in process its own net id.
    inner: Option<String>,
    /// Whether the canvas shows the net from the history rather than live
    /// (DESIGN §3.14): its model is then the canvas's alone, never recorded
    /// and never kept, and the live net's kept model is not taken up for it.
    from_history: bool,
}

/// What a reset, a reload or a new connection moves on: the net in process
/// by its id, or the loaded net by its generation, which is 0 before a
/// connection's first state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Run {
    Local(petritype::NetId),
    Remote(u64),
}

impl Run {
    /// The run the source `inner` gives is at.
    pub(crate) fn of(inner: Inners) -> Self {
        match inner {
            Inners::Remote(remote) => Run::Remote(remote.outer().mirror.generation),
            Inners::Local { net, .. } => Run::Local(net.id()),
        }
    }
}

impl NetKey {
    /// The net the canvas shows, as `view` reads it, of the source `inner`
    /// gives.
    fn of(inner: Inners, view: &NetView) -> Self {
        let net = match inner {
            Inners::Remote(remote) => remote
                .canvas_net()
                .and_then(|id| remote.inner_address(id))
                .map(|address| address.nested_id.clone()),
            Inners::Local { net, .. } => match view.epoch() {
                Epoch::Local { net: shown, .. } if shown != net.id() => {
                    Some(shown.get().to_string())
                }
                _ => None,
            },
        };
        NetKey {
            run: Run::of(inner),
            inner: net,
            from_history: inner.canvas_is_kept(),
        }
    }

    /// A view of the net this names and the events it applied in this
    /// frame, while the source follows it beside the canvas: the loaded net
    /// while the connection is live, the net in process, or an inner net
    /// while a view of it is open, a pane's. `None` for a net nothing
    /// follows any more, and for another run's.
    fn followed<'a>(&self, inner: Inners<'a>) -> Option<(NetView<'a>, &'a [petritype::Event])> {
        if self.run != Run::of(inner) || self.from_history {
            return None;
        }
        match (inner, &self.inner) {
            (Inners::Remote(remote), None) => remote
                .is_live()
                .then(|| (NetView::of_outer(remote), &remote.outer().mirror.events[..])),
            (Inners::Remote(remote), Some(nested)) => {
                let id = remote.view_of(nested)?;
                Some((remote.inner_net_view(id)?, remote.inner_events(id)))
            }
            (Inners::Local { views, net }, None) => {
                Some((NetView::of_local(net), views.outer_events()))
            }
            (Inners::Local { views, net }, Some(id)) => {
                let id = views.view_of(id.parse().ok()?)?;
                Some((views.net_view(net, id)?, views.events(id)))
            }
        }
    }
}

/// How the viewer records the activity of each net shown and the history of
/// every net: a viewer resource of its own, beside the model's
/// [`ActivitySettings`].
///
/// Each [`NetActivity`] has a [`Recorder`] while [`on`](RecordSettings::on),
/// with bins [`bin`](RecordSettings::bin) wide in a ring of
/// [`bin_limit`](RecordSettings::bin_limit) bins, the last
/// [`length`](RecordSettings::length) of time; and every net of the session,
/// shown or not, has an [`EventLog`](petritype_activity::EventLog) in the [`Histories`] from its first
/// event, a ring of the last [`events`](RecordSettings::events) entries,
/// each token's label kept to [`label_cap`](RecordSettings::label_cap)
/// characters, all of them within one [`budget`](RecordSettings::budget)
/// of memory. Turning it off drops every recorder and log, and the
/// activity kept of every net the canvas left; a new bin or length starts
/// every recorder afresh, so that a record is always uniform. The settings
/// window edits it.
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
    /// default, at least one. It bounds one net's log, the canvas's
    /// among them, which the [`budget`](RecordSettings::budget) never takes:
    /// an entry with two short token lists takes on the order of 150 bytes,
    /// so the default takes some 15 MB a net, and the window's most, a
    /// million, some 150 MB. A new count starts every log afresh.
    pub events: usize,
    /// How much memory the histories of every net of the session take
    /// between them, counted in bytes, labels included: 100 MB by default.
    /// Past it, the net whose last event is oldest loses its history first,
    /// whole, and begins a fresh one at its next event; the net the canvas
    /// shows never does.
    pub budget: usize,
    /// How many characters of a token's label each history keeps, cut with
    /// `...` as the wire cuts one: 200 by default. A token's full value is
    /// never kept: it is shown only for a token that is alive now.
    pub label_cap: usize,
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
    /// How many nets the canvas has left keep their activity model and
    /// record for when it shows them again ([`Activities::kept`]): 8 by
    /// default, the one left longest ago dropped first; 0 keeps none. Each
    /// record is bounded as a net shown is, by its
    /// [`length`](RecordSettings::length). Their logs are the
    /// [`Histories`]', kept whatever this says and bounded by the
    /// [`budget`](RecordSettings::budget).
    pub kept_nets: usize,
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
            kept_nets: 8,
            label_cap: 200,
            budget: 100_000_000,
        }
    }
}

impl RecordSettings {
    /// The most bins the ring keeps, its bin limit
    /// ([`Recorder::bin_limit`]): the length over the bin, at least one.
    pub fn bin_limit(&self) -> usize {
        let bin = self.bin.as_millis().max(1);
        usize::try_from(self.length.as_millis() / bin)
            .unwrap_or(usize::MAX)
            .max(1)
    }

    /// Whether `recorder` was started with these settings' bin and length.
    fn fits(&self, recorder: &Recorder) -> bool {
        let bin = Duration::from_millis(self.bin.as_millis().max(1) as u64);
        recorder.bin_width() == bin && recorder.bin_limit() == Some(self.bin_limit())
    }

    /// A recorder by these settings, started now on `activity` as it
    /// stands.
    fn start(&self, activity: &Activity) -> Recorder {
        let mut recorder =
            Recorder::new(self.bin, Some(self.bin_limit()), Some(crate::clock::now()));
        recorder.observe(activity.standing(), Duration::ZERO);
        recorder
    }
}

/// Asks for the canvas's record to be saved, as the settings window's *Save
/// record* button does: written as JSON under
/// [`RecordSettings::directory`], made if need be, named by
/// [`Record::file_name`] after the net, and the canvas's event log beside
/// it under the same stem, `<net>-<YYYYMMDD-HHMMSS>.events.json`. A net in
/// another process is named as it was loaded; a net in process, which has
/// no name, is `net`. With the `serde` feature only, and not in a browser,
/// which has no files to write; otherwise the save says why not in
/// [`LastSave`].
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
/// log's entries one at a time. `E` and the history player's mode button
/// flip it, with the history on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HistoryMode {
    /// The record's bins, each a bin's width of time, at
    /// [`RecordSettings::replay_speed`]: how long things took.
    Bins,
    /// The event log's entries, each shown for [`RecordSettings::dwell`]
    /// whatever the real gaps between them: the order things happened in.
    /// The default: the history turns on by event, however it is turned on,
    /// until `E` or the mode button flips it to by time.
    #[default]
    Events,
}

/// The replay of the canvas's run, toggled with `H` or the history
/// player's `History` button and moved by the player: while it is on, the
/// thumbnail shows the event log of the canvas's net folded to an entry, as
/// it does when turned on, or in [`HistoryMode::Bins`] the record folded to
/// a bin, rather than the live model, and the recording goes on underneath,
/// so the range grows and the ring drops behind it.
///
/// The position is an entry's absolute index, as the canvas's net's
/// [`EventLog`](petritype_activity::EventLog) in the [`Histories`] counts
/// them, or in [`HistoryMode::Bins`] a bin's absolute index, as the
/// canvas's [`Recorder`] counts them, so it
/// holds still while bins or entries drop behind it and moves to the oldest
/// kept when it falls off. Turning it on puts it at the newest. While it is
/// on with nothing kept in the mode shown, no bin closed yet or no entry
/// logged yet, it has no position: it says so
/// ([`time_text`](History::time_text)), the steps, the jumps to the oldest,
/// play and a seek do nothing, and the first bin or entry kept puts it at
/// the newest. Playing moves it on [`RecordSettings::replay_speed`] bins per
/// bin width of wall time, or one entry per [`RecordSettings::dwell`], and
/// stops at the newest. A recorder or log started afresh, for new settings
/// or a reset, puts it at the newest again.
///
/// The position is a **moment** on the session's one sequence
/// ([`moment`](History::moment)): the entry's position, or the last a bin
/// marks. When the canvas goes into an inner net or back out while the
/// history is on, the history shows the net it then shows at the same
/// moment: by event the last entry at or before it, or the log's base when
/// every entry is after it, where it stands before its first entry
/// ([`at_base`](History::at_base)); by time the last bin whose events start
/// at or before it. A step inside moves the moment, and going in and coming
/// out never moves it. A step back from the oldest entry by event goes to
/// the base, the moment just before that entry, and one forward from the
/// base to the oldest entry; one forward from the newest holds, and so does
/// the moment, which may stand past it when the canvas came from a later
/// one. By time, a net whose bins do not reach back to the moment, an inner
/// net never shown before among them, which has none from before it was
/// shown, is shown by its log at the moment instead
/// ([`by_log`](History::by_log)): its counts then, and its glow folded from
/// its entries, until the history is moved. A net the canvas shows from the
/// history (DESIGN §3.14) has no bins at all: by time it stays shown by its
/// log, a step moving it an entry along the log, and `E` keeps its moment.
///
/// `E` flips the mode, the position going from a bin to the first entry of
/// its log range (for a bin with no event, of the next bin's that has one),
/// or from an entry to the bin whose range holds it, and to the newest when
/// there is none; flipped while the history is off, the mode holds until it
/// is turned on, at the newest. While [`RecordSettings::drawing`] is on, the
/// canvas's drawing follows it as the thumbnail does, the net as it stood
/// at the position: each place's count in discs and in its count text, and
/// the places' and transitions' colours from the fold; the inner views in
/// panes follow the same moment, each from its own net's history (DESIGN
/// §3.14).
#[derive(Resource, Debug, Default)]
pub struct History {
    on: bool,
    playing: bool,
    mode: HistoryMode,
    position: u64,
    /// By event: the net stands at its log's base, before the entry at the
    /// position, the oldest kept.
    base: bool,
    /// By time: landed at a moment the recorder's bins do not reach back
    /// to, the net shown by its log at the moment.
    by_log: bool,
    /// Whether the position goes to the newest as soon as there is one: for
    /// a player just made, or a flip of the mode that found no match.
    to_newest: bool,
    /// The bins or entries played toward the next, while playing.
    progress: f32,
    /// The net the players follow, by its key in the [`Histories`]:
    /// another is the canvas gone into or out of a net.
    net: Option<NetName>,
    /// The moment shown, on the session's sequence, once there is one.
    moment: Option<u64>,
    /// The moment to stand at once the players follow the canvas's new net.
    landing: Option<u64>,
    /// The player of the canvas's record, and the number of the recording
    /// it follows.
    player: Option<(u64, Player)>,
    /// The player of the canvas's net's event log, and the number of the
    /// log it follows.
    events: Option<(u64, EventPlayer)>,
}

impl History {
    /// Whether the replay is on.
    pub fn is_on(&self) -> bool {
        self.on
    }

    /// Whether the replay is on with nothing to show yet: no bin kept in
    /// [`HistoryMode::Bins`], no entry in [`HistoryMode::Events`]. It then
    /// names no position, and what would move it does nothing.
    pub fn has_nothing_to_show(&self) -> bool {
        self.on && self.range().is_none() && !(self.by_log && self.events.is_some())
    }

    /// Whether, by time, the net is shown by its log at the moment, its
    /// bins not reaching back to it: an inner net never shown before has
    /// none from then. Its counts are the log's at the moment, and its glow
    /// is folded from the log's entries. Moving the history goes back to
    /// the bins.
    pub fn by_log(&self) -> bool {
        self.on && self.by_log && self.mode == HistoryMode::Bins && self.events.is_some()
    }

    /// Turns the replay on, at the newest, or off, back to the live
    /// thumbnail.
    pub fn toggle(&mut self) {
        self.on = !self.on;
        self.playing = false;
        self.progress = 0.0;
        self.player = None;
        self.events = None;
        self.net = None;
        self.base = false;
        self.by_log = false;
        self.landing = None;
        if !self.on {
            self.moment = None;
        }
    }

    /// Turns the replay on at the newest, if it is off, with its players
    /// made at once on the canvas's recorder and event log, so that a step,
    /// a jump or a seek right after it has the range kept to act on. On
    /// already, it does nothing.
    pub fn turn_on_at_newest(
        &mut self,
        activities: &Activities,
        histories: &Histories,
        settings: &RecordSettings,
    ) {
        if self.on {
            return;
        }
        self.toggle();
        self.follow(activities, histories, settings);
    }

    /// To the oldest bin or entry kept, while on and with one kept.
    pub fn jump_oldest(&mut self) {
        if let Some((first, _)) = self.range().filter(|_| self.on) {
            self.position = first;
            self.base = false;
            self.by_log = false;
            self.to_newest = false;
            self.note_moment();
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
        if self.player.is_none() && self.events.is_some() {
            // A net with a log and no bins, one the canvas shows from the
            // history: by time it is shown by its log at the moment, and
            // back by event at the entry then.
            self.mode = match self.mode {
                HistoryMode::Bins => HistoryMode::Events,
                HistoryMode::Events => HistoryMode::Bins,
            };
            self.playing = false;
            self.progress = 0.0;
            if let Some(moment) = self.moment {
                self.land(moment);
            }
            return;
        }
        let at = self.position();
        let (mode, mapped) = match self.mode {
            HistoryMode::Bins => (HistoryMode::Events, at.and_then(|at| self.entry_of_bin(at))),
            HistoryMode::Events => (HistoryMode::Bins, at.and_then(|at| self.bin_of_entry(at))),
        };
        self.mode = mode;
        self.playing = false;
        self.progress = 0.0;
        self.base = false;
        self.by_log = false;
        match mapped {
            Some(position) => {
                self.position = position;
                self.to_newest = false;
                self.note_moment();
            }
            None => self.to_newest = true,
        }
    }

    /// Whether it is playing.
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// Plays from where it stands, or pauses. With nothing to show it does
    /// nothing.
    pub fn toggle_play(&mut self) {
        self.playing = self.on && self.range().is_some() && !self.playing;
        self.progress = 0.0;
    }

    /// The bin or entry shown, by its absolute index: `None` while the
    /// replay is off, and while it has nothing to show
    /// ([`has_nothing_to_show`](History::has_nothing_to_show)). At the
    /// log's base ([`at_base`](History::at_base)) it is the oldest entry
    /// kept, which the net then stands before.
    pub fn position(&self) -> Option<u64> {
        if self.by_log() {
            return Some(self.position);
        }
        let (first, last) = self.range().filter(|_| self.on)?;
        Some(if self.to_newest {
            last
        } else {
            self.position.clamp(first, last)
        })
    }

    /// Whether, by event, the net stands at its log's base, before its
    /// oldest entry kept: where a moment before every entry shows it.
    pub fn at_base(&self) -> bool {
        self.base
            && self.mode == HistoryMode::Events
            && !self.to_newest
            && self
                .range()
                .is_some_and(|(first, _)| self.position <= first)
    }

    /// The moment shown on the session's one sequence ([`Histories`]):
    /// the position of the entry shown, the last position the bin shown
    /// marks, or the moment the history stood at when it went to a log's
    /// base or to a bin with no event. `None` while the replay is off and
    /// before it shows anything.
    pub fn moment(&self) -> Option<u64> {
        self.moment.filter(|_| self.on)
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
    /// range kept. With nothing kept it does nothing.
    pub fn seek(&mut self, position: u64) {
        self.by_log = false;
        if let Some((first, last)) = self.range() {
            self.position = position.clamp(first, last);
            self.base = false;
            self.to_newest = false;
            self.note_moment();
        }
    }

    /// One bin or entry back, while on and with one to show; by event, from
    /// the oldest entry kept to the log's base.
    pub fn step_back(&mut self) {
        if self.by_log() {
            if self.player.is_none() {
                self.step_log(false);
                return;
            }
            self.by_log = false;
            self.note_moment();
            return;
        }
        let Some(at) = self.position() else {
            return;
        };
        if self.at_base() {
            return;
        }
        match self.range() {
            Some((first, _)) if self.mode == HistoryMode::Events && at <= first => {
                self.position = first;
                self.to_newest = false;
                self.base = true;
                self.note_moment();
            }
            _ => self.seek(at.saturating_sub(1)),
        }
    }

    /// One bin or entry on, while on and with one to show; by event, from
    /// the log's base to the oldest entry kept.
    pub fn step_forward(&mut self) {
        if self.by_log() {
            if self.player.is_none() {
                self.step_log(true);
                return;
            }
            self.by_log = false;
            self.note_moment();
            return;
        }
        let Some(at) = self.position() else {
            return;
        };
        if self.at_base() {
            self.base = false;
            self.note_moment();
            return;
        }
        // At the newest kept, a step on holds, and so does the moment,
        // which may stand past it when the canvas came here from a later
        // one: a net that did nothing more since, or one that is gone.
        if self.range().is_some_and(|(_, last)| at >= last) {
            return;
        }
        self.seek(at.saturating_add(1));
    }

    /// By time, shown by its log with no bins to go to, as a net the canvas
    /// shows from the history is (DESIGN §3.14): the moment moves to the
    /// entry of its log after or before the one it shows, and from its
    /// oldest back to its base, the moment just before it; at either end it
    /// holds.
    fn step_log(&mut self, forward: bool) {
        let (Some(moment), Some((_, player))) = (self.moment, self.events.as_ref()) else {
            return;
        };
        if player.is_empty() {
            return;
        }
        let first = player.first();
        let last = first + player.len() as u64 - 1;
        let seq = |index: u64| player.get(index).map(|logged| logged.seq);
        let moved = match (player.index_at(moment), forward) {
            (Some(index), true) if index < last => seq(index + 1),
            (Some(index), false) if index > first => seq(index - 1),
            (Some(_), false) => seq(first).map(|at| at.saturating_sub(1)),
            (None, true) => seq(first),
            _ => None,
        };
        if moved.is_some() {
            self.moment = moved;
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

    /// The tokens the canvas's net's history names in each place at the
    /// moment shown, with how each looked then: by event after the entry
    /// shown, or at the log's base; by time at the bin's moment. `None`
    /// while off, with nothing to show, or with no log of the net.
    pub fn tokens(&mut self) -> Option<&Roster> {
        let position = self.position()?;
        let base = self.at_base();
        let moment = self.moment;
        let mode = self.mode;
        let (_, player) = self.events.as_mut()?;
        Some(match mode {
            HistoryMode::Events if base => player.tokens_before_first(),
            HistoryMode::Events => player.tokens_at(position),
            HistoryMode::Bins => match moment.and_then(|moment| player.index_at(moment)) {
                Some(index) => player.tokens_at(index),
                None => player.tokens_before_first(),
            },
        })
    }

    /// The model after the bin or entry shown, while on and with one to
    /// show: by event at the log's base, the model on the base.
    pub fn fold(&mut self) -> Option<&Activity> {
        if self.by_log() {
            let moment = self.moment?;
            let (_, player) = self.events.as_mut()?;
            return Some(match player.index_at(moment) {
                Some(index) => player.at(index),
                None => player.before_first(),
            });
        }
        let (first, _) = self.range()?;
        let position = self.position()?;
        let base = self.at_base();
        match self.mode {
            HistoryMode::Bins => {
                let index = usize::try_from(position - first).ok()?;
                let (_, player) = self.player.as_mut()?;
                Some(player.at(index))
            }
            HistoryMode::Events => {
                let (_, player) = self.events.as_mut()?;
                Some(if base {
                    player.before_first()
                } else {
                    player.at(position)
                })
            }
        }
    }

    /// The mode, the position and the moment shown, while on: `bin 1234,
    /// 0:12.3`, the moment the bin ends from the start of the recording, or
    /// `net event 5678, 0:12.3`, when the entry came from the start of the log,
    /// as `m:ss.t`; at a log's base `before net event 5678`. With nothing to
    /// show it says so in the mode shown, `no bin recorded yet` or `no event
    /// recorded yet`, and names no position.
    pub fn time_text(&self) -> String {
        let Some(position) = self.position() else {
            return match self.mode {
                HistoryMode::Bins => NO_BIN_YET,
                HistoryMode::Events => NO_EVENT_YET,
            }
            .to_string();
        };
        if self.by_log() {
            let index = self
                .moment
                .and_then(|moment| self.events().and_then(|player| player.index_at(moment)));
            return match index {
                Some(index) => format!("by its log, net event {index}"),
                None => "by its log, before its first event".to_string(),
            };
        }
        match self.mode {
            HistoryMode::Bins => {
                let width = self.record().map_or(0, |record| record.bin_width_ms());
                let end = position.saturating_add(1).saturating_mul(width);
                format!("bin {position}, {}", clock_text(Duration::from_millis(end)))
            }
            HistoryMode::Events if self.at_base() => format!("before net event {position}"),
            HistoryMode::Events => {
                let at = self
                    .events()
                    .and_then(|player| player.get(position))
                    .map_or(0, |logged| logged.at_ms);
                format!(
                    "net event {position}, {}",
                    clock_text(Duration::from_millis(at))
                )
            }
        }
    }

    /// The moment the position shows, kept as the history's: the entry's
    /// position, or the last position the bin marks; at a log's base the
    /// position just before its oldest entry; a bin with no event keeps the
    /// moment there was.
    fn note_moment(&mut self) {
        let Some(position) = self.position() else {
            return;
        };
        let moment = match self.mode {
            HistoryMode::Events if self.at_base() => self
                .events()
                .and_then(|player| player.get(position))
                .map(|logged| logged.seq.saturating_sub(1)),
            HistoryMode::Events => self
                .events()
                .and_then(|player| player.get(position))
                .map(|logged| logged.seq),
            HistoryMode::Bins => self.player.as_ref().and_then(|(_, player)| {
                let index = usize::try_from(position.checked_sub(player.first())?).ok()?;
                player.record().bins.get(index)?.log.map(|(_, last)| last)
            }),
        };
        if moment.is_some() {
            self.moment = moment;
        }
    }

    /// Stands at `moment` in the players as they follow now: by event the
    /// last entry at or before it, or the base before every entry; by time
    /// the last bin whose events start at or before it. With nothing kept
    /// it stands nowhere until there is.
    fn land(&mut self, moment: u64) {
        self.moment = Some(moment);
        self.to_newest = false;
        self.base = false;
        self.by_log = false;
        match self.mode {
            HistoryMode::Events => {
                let Some((_, player)) = self.events.as_ref() else {
                    return;
                };
                match player.index_at(moment) {
                    Some(index) => self.position = index,
                    None => {
                        self.position = player.first();
                        self.base = true;
                    }
                }
            }
            HistoryMode::Bins => {
                let bins = self.player.as_ref().map(|(_, player)| {
                    let found = player
                        .record()
                        .bins
                        .iter()
                        .rposition(|bin| bin.log.is_some_and(|(first, _)| first <= moment));
                    (player.first(), found)
                });
                match bins {
                    Some((first, Some(at))) => self.position = first + at as u64,
                    // Its bins do not reach back to the moment: by its log.
                    Some((first, None)) => {
                        self.position = first;
                        self.by_log = true;
                    }
                    None => self.by_log = true,
                }
            }
        }
    }

    /// Keeps the players on the canvas's recorder and its net's event log:
    /// each made when there is none or its recorder or log was started
    /// afresh, the one of the mode shown then at the newest, brought up to
    /// what they keep and run by the settings; then the position kept in
    /// the range. When the canvas shows another net than the players
    /// followed, the history stands at the moment it showed. With nothing to
    /// show, playing stops, and the first bin or entry kept puts the
    /// position at the newest.
    fn follow(
        &mut self,
        activities: &Activities,
        histories: &Histories,
        settings: &RecordSettings,
    ) {
        let shown = activities.canvas();
        let name = activities.canvas_name();
        if name != self.net {
            if self.net.is_some() && self.moment.is_some() {
                self.landing = self.moment;
            }
            self.net = name.clone();
            self.player = None;
            self.events = None;
            self.playing = false;
        }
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
                    if self.mode == HistoryMode::Bins && self.landing.is_none() {
                        self.to_newest = true;
                        self.playing = false;
                    }
                }
            },
        }
        let history = name
            .as_ref()
            .and_then(|name| histories.get(name.as_deref()));
        match shown.zip(history) {
            None => self.events = None,
            Some((shown, history)) => match self.events.as_mut() {
                Some((following, player)) if *following == history.number() => {
                    player.follow(history.log());
                    player.set_settings(activities.settings().clone());
                    player.set_dwell(settings.dwell);
                }
                _ => {
                    let player = EventPlayer::new(
                        history.log(),
                        shown.grid(),
                        activities.settings().clone(),
                        settings.dwell,
                        EventPlayer::CHECKPOINT_EVERY,
                    );
                    self.events = Some((history.number(), player));
                    if self.mode == HistoryMode::Events && self.landing.is_none() {
                        self.to_newest = true;
                        self.playing = false;
                        self.base = false;
                    }
                }
            },
        }
        // Gone into a net or come out of one: the history stands at the
        // moment it showed, which holds; nothing kept yet in the mode shown
        // holds it too.
        let landed = match self.landing.take() {
            Some(moment) => {
                self.land(moment);
                true
            }
            None => false,
        };
        if self.by_log() {
            // Shown by its log at the moment until the history is moved.
            return;
        }
        let Some((first, last)) = self.range() else {
            self.playing = false;
            self.to_newest = !landed;
            return;
        };
        let was = (self.position, self.to_newest);
        if self.to_newest {
            self.base = false;
        }
        self.position = if self.to_newest {
            last
        } else {
            self.position.clamp(first, last)
        };
        self.to_newest = false;
        // The moment follows the position where this moved it: to the
        // newest, or onto the oldest kept as the ring dropped behind it.
        if !landed && (was.1 || was.0 != self.position || self.moment.is_none()) {
            self.note_moment();
        }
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

    /// Moves the playback position forward by `delta` while playing, at
    /// `replay_speed` bins per bin width in [`HistoryMode::Bins`] or one
    /// entry per `dwell` in [`HistoryMode::Events`]. Non-finite or
    /// non-positive speed, pace or progress never poisons the progress
    /// accumulator with `NaN`.
    pub(crate) fn advance_play(&mut self, delta: Duration, replay_speed: f32, dwell: Duration) {
        if !self.on || !self.playing {
            return;
        }
        let Some((first, last)) = self.range() else {
            self.playing = false;
            self.progress = 0.0;
            return;
        };
        if self.to_newest {
            self.position = last;
            self.to_newest = false;
            self.base = false;
        } else {
            self.position = self.position.clamp(first, last);
        }
        if !self.progress.is_finite() || self.progress < 0.0 {
            self.progress = 0.0;
        }
        // A bin per bin width over the replay speed, or an entry per dwell.
        let (speed, pace) = match self.mode {
            HistoryMode::Bins => (
                replay_speed,
                self.record()
                    .map_or(0.0, |record| record.bin_width().as_secs_f32()),
            ),
            HistoryMode::Events => (1.0, dwell.as_secs_f32()),
        };
        let mut steps: u64 = 0;
        let mut moved = false;
        if speed.is_finite() && speed > 0.0 && pace.is_finite() && pace > 0.0 {
            let next =
                f64::from(self.progress) + f64::from(speed) * delta.as_secs_f64() / f64::from(pace);
            if next.is_finite() && next >= 0.0 {
                let whole = next.floor();
                let frac = (next - whole) as f32;
                self.progress = if frac.is_finite() && frac >= 0.0 {
                    frac.min(1.0)
                } else {
                    0.0
                };
                steps = if whole >= u64::MAX as f64 {
                    u64::MAX
                } else {
                    whole as u64
                };
                moved = whole >= 1.0;
            } else {
                self.progress = 0.0;
                steps = u64::MAX;
                moved = true;
            }
        }
        if steps > 0 && self.at_base() {
            self.base = false;
            steps -= 1;
        }
        self.position = self.position.saturating_add(steps).min(last);
        if moved {
            self.note_moment();
        }
        if self.position == last && !self.at_base() {
            self.playing = false;
            self.progress = 0.0;
        }
    }
}

/// What the history says by time while no bin is kept yet.
pub(crate) const NO_BIN_YET: &str = "no bin recorded yet";
/// What the history says by event while no entry is logged yet.
pub(crate) const NO_EVENT_YET: &str = "no event recorded yet";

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
    /// When the recorder last took a frame, by the app's clock, and for a
    /// model the canvas left the time its levels stand at too.
    at: Duration,
    /// Built for a net the canvas shows from the history (DESIGN §3.14):
    /// nothing live feeds it, so it has no recorder, and by time the net is
    /// shown by its log ([`History::by_log`]).
    from_history: bool,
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
            view.arcs().iter().map(ArcSummary::layout_arc),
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
            at: Duration::ZERO,
            from_history: false,
        };
        shown.read_state(view);
        shown
    }

    /// Whether this was built for the net `epoch` names, with the layout
    /// configuration `config` has.
    fn fits(&self, epoch: Epoch, config: &Layout) -> bool {
        self.epoch == epoch && self.shape == Shape::of(config)
    }

    /// Whether this, kept while the canvas showed another net, still fits
    /// the net `epoch` names with `config`'s layout configuration: the same
    /// net in process at the same topology, or the same remote net at the
    /// same generation, whatever whole states the canvas read meanwhile,
    /// since leaving a net and coming back moves the canvas's count of them
    /// with nothing read again.
    fn fits_again(&self, epoch: Epoch, config: &Layout) -> bool {
        let same = match (self.epoch, epoch) {
            (
                Epoch::Remote {
                    generation: was, ..
                },
                Epoch::Remote { generation, .. },
            ) => was == generation,
            (was, now) => was == now,
        };
        same && self.shape == Shape::of(config)
    }

    /// Brings a model the canvas left up to `now`, a frame `frame` long:
    /// its levels decay over the time since it was last recorded, and the
    /// part of that time before this frame goes to its recorder at once,
    /// as empty bins, so that a time it was not followed shows as a gap and
    /// what it takes next lands at `now`. It then stands one frame short
    /// of `now`, which its frame's recording makes up.
    fn catch_up(&mut self, now: Duration, frame: Duration) {
        let away = now.saturating_sub(self.at);
        self.activity.tick(away);
        let gap = away.saturating_sub(frame);
        if gap.is_zero() {
            return;
        }
        if let Some((_, recorder)) = self.recorder.as_mut() {
            recorder.observe(self.activity.take_delta(), gap);
        }
        self.at += gap;
    }

    /// Takes a model the canvas left up again as the canvas's, at `now`,
    /// for the net `view` shows: caught up over the time away, under
    /// `settings`, and its counts and in-flight state set from the view.
    fn resume(
        &mut self,
        view: &NetView,
        settings: &ActivitySettings,
        (now, frame): (Duration, Duration),
    ) {
        if self.activity.settings() != settings {
            self.activity.set_settings(settings.clone());
        }
        self.catch_up(now, frame);
        self.epoch = view.epoch();
        self.read_state(view);
    }

    /// A frame of a model the canvas left whose net is still followed,
    /// `view` showing it: caught up to `now`, under `settings`, it takes
    /// the frame's `events` and the view's state, as the canvas's does,
    /// and records the frame, its bin marked with `marks`, the positions
    /// its net's history took.
    #[allow(clippy::too_many_arguments)]
    fn keep_up<'a>(
        &mut self,
        events: impl IntoIterator<Item = &'a petritype::Event>,
        view: &NetView,
        settings: &ActivitySettings,
        record: &RecordSettings,
        (now, frame): (Duration, Duration),
        recordings: &mut u64,
        marks: Option<(u64, u64)>,
    ) {
        if self.activity.settings() != settings {
            self.activity.set_settings(settings.clone());
        }
        self.catch_up(now, frame);
        self.feed(events, view);
        self.observe(record, now.saturating_sub(self.at), recordings, marks);
        self.at = now;
    }

    /// Every place's count and every transition's in-flight state, as the
    /// view holds them: no hit. The net's history corrects itself to the
    /// same view ([`Histories`]).
    fn read_state(&mut self, view: &NetView) {
        for place in view.places() {
            if self
                .activity
                .place(place.id)
                .is_some_and(|p| p.count != place.count)
            {
                self.activity.set_count(place.id, place.count);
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
            }
        }
        self.version = view.version();
    }

    /// Takes a frame's events, then the counts and in-flight state from the
    /// view if its version moved since they were last read.
    fn feed<'a>(&mut self, events: impl IntoIterator<Item = &'a petritype::Event>, view: &NetView) {
        for event in events {
            self.activity.apply(event);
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
            self.read_state(view);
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
            Event::Reserved { tokens, .. }
            | Event::Launched {
                tokens: Some(tokens),
                ..
            } => crate::mirror::taken(tokens)
                .into_iter()
                .map(|(p, _)| p)
                .collect(),
            Event::Failed { put_back, .. } => put_back.iter().map(|token| token.place).collect(),
            Event::Landed { produced, .. } => produced.iter().map(|token| token.place).collect(),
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

    /// The frame's record: what the model applied goes to the recorder,
    /// started or started afresh to fit `settings`, its bin marked with
    /// `marks`, the first and last positions on the session's sequence the
    /// net's history took in the frame. Off, the recorder is dropped and
    /// what the model applied with it.
    fn observe(
        &mut self,
        settings: &RecordSettings,
        elapsed: Duration,
        recordings: &mut u64,
        marks: Option<(u64, u64)>,
    ) {
        if !settings.on || self.from_history {
            self.recorder = None;
            self.activity.take_delta();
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
        if let Some((first, last)) = marks {
            recorder.mark(first);
            recorder.mark(last);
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
/// enabled green, so that the resting cells tell a place from a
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
/// the history is off or has nothing to show. Beside it, by event, the
/// highlight the entry shown gives each place it touched, as a live firing
/// lights them ([`entry_highlights`]); none by time.
#[derive(Resource, Debug, Default)]
pub(crate) struct HistoryFold(
    Option<Activity>,
    HashMap<PlaceId, PlaceState>,
    /// The tokens the history names at the moment shown, with their looks.
    Option<Roster>,
    /// Whether the canvas shows a net from the history (DESIGN §3.14),
    /// whose drawing follows the history whatever
    /// [`RecordSettings::drawing`] says, there being no live net to draw.
    bool,
    /// Whether the history is on and the canvas follows it: a descent then
    /// opens the net as it stood at the moment shown.
    bool,
);

/// The highlight an entry of the log gives the places it touched, as the
/// live drawing lights them for the same event (`Apply::event`): a
/// `Launched` entry its places taken from in the input colour (not those
/// it only reads), a `Landed` entry its places put into in the output
/// colour; and a failure, an `Added`, a `Removed`, a `Mutated` and a
/// correction none, as live.
pub(crate) fn entry_highlights(entry: &Entry) -> HashMap<PlaceId, PlaceState> {
    let mut lit = HashMap::new();
    match entry {
        Entry::Launched {
            tokens: Some(tokens),
            ..
        } => {
            for (place, _) in crate::mirror::taken(tokens) {
                lit.insert(place, PlaceState::InputSelected);
            }
        }
        Entry::Landed { produced, .. } => {
            for token in produced {
                lit.insert(token.place, PlaceState::OutputSelected);
            }
        }
        _ => {}
    }
    lit
}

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
        let follows = self.record.as_deref().is_none_or(|record| record.drawing)
            || self.fold.as_deref().is_some_and(|fold| fold.3);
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

    /// Whether the history is on and the canvas follows it, its drawing or
    /// the net it shows being the history's: a descent then opens a net as
    /// it stood at the moment shown (DESIGN §3.14). True before the first
    /// fold too.
    pub(crate) fn descends_from_history(&self) -> bool {
        self.fold.as_deref().is_some_and(|fold| fold.4)
    }

    /// Whether the canvas shows a net from the history rather than live.
    pub(crate) fn canvas_is_kept(&self) -> bool {
        self.fold.as_deref().is_some_and(|fold| fold.3)
    }

    /// The tokens the history names in each place at the moment shown,
    /// with their looks, while the drawing follows it.
    pub(crate) fn tokens(&self) -> Option<&Roster> {
        self.history()?;
        self.fold.as_deref()?.2.as_ref()
    }

    /// The highlight the history gives `place` this frame while the drawing
    /// follows it by event: the input or the output colour for a place the
    /// entry shown took from or put into, as a live firing lights it;
    /// `None` for every other place, by time, and while the drawing does
    /// not follow the history.
    pub(crate) fn highlight(&self, place: PlaceId) -> Option<PlaceState> {
        self.history()?;
        self.fold.as_deref()?.1.get(&place).copied()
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

/// The time a frame after a wait was not given of the clock, which the
/// models count as well, so that they fade and record by the whole time
/// ([`DrawOnChange::eased`]); none unless the app draws only on change.
fn eased(draw: Option<&DrawOnChange>) -> Duration {
    draw.map_or(Duration::ZERO, DrawOnChange::eased)
}

/// Ticks every model by the frame's time, giving it the settings first if
/// they changed.
fn tick(time: Res<Time>, draw: Option<Res<DrawOnChange>>, mut activities: ResMut<Activities>) {
    let frame = time.delta() + eased(draw.as_deref());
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
        shown.activity.tick(frame);
    }
}

/// Feeds the canvas's model the frame's events; or, when the canvas shows
/// another net than the model is of, keeps the model of the net it left
/// ([`Activities::keep`]) and takes up the one kept of the net it shows, if
/// there is one that still fits, or builds a fresh one; or, for another
/// state of the same net (a resync, a reload, a reset, a new topology or
/// layout), builds a fresh one. A model taken up or built is read from the
/// state as it stands, so the frame's events, which may be the old net's,
/// are dropped. The models kept for another run of the source, a reset, a
/// reload or a new connection, are dropped, and every one kept while
/// recording is off.
#[allow(clippy::too_many_arguments)]
fn feed_canvas(
    net: NetReader,
    inner: InnerNets,
    layout: Res<LayoutRes>,
    time: Res<Time>,
    record: Res<RecordSettings>,
    histories: Res<Histories>,
    mut events: MessageReader<PetritypeEvent>,
    mut activities: ResMut<Activities>,
) {
    let view = net.view();
    let key = inner.get().map(|inner| NetKey::of(inner, &view));
    let activities = &mut *activities;
    activities
        .kept
        .retain(|(kept, _)| record.on && key.as_ref().is_some_and(|key| key.run == kept.run));
    let over = activities.kept.len().saturating_sub(record.kept_nets);
    activities.kept.drain(..over);
    let same_net = activities.canvas_key == key;
    match activities.canvas.as_mut() {
        Some(shown) if same_net && shown.fits(view.epoch(), &layout) => {
            shown.feed(events.read().map(|PetritypeEvent(event)| event), &view);
        }
        _ => {
            events.clear();
            let clock = (time.elapsed(), time.delta());
            // The net shown taken back first, so that keeping the one left
            // never drops it for the bound.
            let back = key
                .as_ref()
                .filter(|key| !key.from_history)
                .and_then(|key| activities.take_kept(key, view.epoch(), &layout));
            let left = activities.canvas.take().zip(activities.canvas_key.take());
            if let (Some((left, left_key)), Some(key)) = (left, key.as_ref())
                && left_key != *key
                && left_key.run == key.run
            {
                let marks = histories
                    .get(left_key.inner.as_deref())
                    .and_then(|history| history.frame());
                activities.keep(left_key, left, &record, clock, marks);
            }
            activities.canvas = Some(match back {
                Some(mut back) => {
                    back.resume(&view, &activities.settings, clock);
                    back
                }
                None => {
                    let mut built = NetActivity::build(&view, &layout, activities.settings.clone());
                    built.from_history = key.as_ref().is_some_and(|key| key.from_history);
                    built
                }
            });
            activities.canvas_key = key;
        }
    }
}

/// Feeds each inner view's model the events its view applied in the
/// frame, builds one for a view newly open or rebuilt, and forgets the
/// views closed. The view the canvas shows is the canvas's.
fn feed_views(inner: InnerNets, layout: Res<LayoutRes>, mut activities: ResMut<Activities>) {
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
                shown.feed(inner.events(id), &view);
            }
            _ => {
                // A view shown from the history (DESIGN §3.14): nothing live
                // feeds it, so its model is never recorded, and its picture
                // is its fold at the moment (`PaneFolds`).
                let mut built = NetActivity::build(&view, &layout, activities.settings.clone());
                built.from_history = inner.is_kept(id);
                activities.views.insert(id, built);
            }
        }
    }
    activities.views.retain(|id, _| open.contains(id));
}

/// Keeps up each model kept of a net the canvas left whose net the source
/// still follows ([`NetKey::followed`]): the loaded net or the net in
/// process while the canvas shows an inner net, or an inner net a pane
/// still shows. Each takes the frame's events of its net, ticks and
/// records as the canvas's does ([`NetActivity::keep_up`]); a model whose
/// net nothing follows waits until the canvas shows its net again.
fn feed_kept(
    inner: InnerNets,
    time: Res<Time>,
    record: Res<RecordSettings>,
    histories: Res<Histories>,
    mut activities: ResMut<Activities>,
) {
    let Some(inner) = inner.get() else {
        return;
    };
    let Activities {
        settings,
        kept,
        recordings,
        ..
    } = &mut *activities;
    let clock = (time.elapsed(), time.delta());
    for (key, shown) in kept.iter_mut() {
        if let Some((view, events)) = key.followed(inner) {
            let marks = histories
                .get(key.inner.as_deref())
                .and_then(|history| history.frame());
            shown.keep_up(events, &view, settings, &record, clock, recordings, marks);
        }
    }
}

/// Gives every recorder what its model applied in the frame, with the
/// frame's time, its bin marked with the positions its net's history took
/// in the frame: [`NetActivity::observe`].
fn observe(
    time: Res<Time>,
    draw: Option<Res<DrawOnChange>>,
    settings: Res<RecordSettings>,
    inner: InnerNets,
    histories: Res<Histories>,
    mut activities: ResMut<Activities>,
) {
    let frame = time.delta() + eased(draw.as_deref());
    let canvas_name = activities.canvas_name();
    let Activities {
        canvas,
        views,
        recordings,
        ..
    } = &mut *activities;
    let marks = |name: Option<&NetName>| {
        name.and_then(|name| histories.get(name.as_deref()))
            .and_then(|history| history.frame())
    };
    if let Some(shown) = canvas.as_mut() {
        shown.observe(&settings, frame, recordings, marks(canvas_name.as_ref()));
        shown.at = time.elapsed();
    }
    for (&id, shown) in views.iter_mut() {
        let name = inner.get().and_then(|inner| {
            let view = inner.net_view(id)?;
            Some(crate::histories::view_name(inner, &view, id))
        });
        shown.observe(&settings, frame, recordings, marks(name.as_ref()));
        shown.at = time.elapsed();
    }
}

/// Saves the canvas's record when asked, and keeps what came of it in
/// [`LastSave`], with a line in the log.
#[allow(clippy::too_many_arguments)]
fn save_record(
    mut asked: MessageReader<SaveRecord>,
    activities: Res<Activities>,
    histories: Res<Histories>,
    settings: Res<RecordSettings>,
    net: NetReader,
    time: Res<Time>,
    mut last: ResMut<LastSave>,
    mut log: ResMut<ViewerLog>,
) {
    if asked.read().count() == 0 {
        return;
    }
    let view = net.view();
    let name = view
        .remote()
        .and_then(|remote| remote.net_name())
        .unwrap_or("net");
    let (outcome, events) = match save(&activities, &histories, &settings, name) {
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
        (Err(why), _) => {
            let said = format!("the activity record was not saved: {why}");
            warn!("{said}");
            log.warn(said);
        }
    }
    *last = LastSave {
        outcome: Some(outcome),
        events,
        at: time.elapsed(),
    };
}

/// The name of the event log's file beside a record's file named
/// `record`: the same stem, `.events.json` in place of `.record.json`.
#[cfg(all(feature = "serde", not(target_arch = "wasm32")))]
fn events_name(record: &str) -> String {
    let stem = record.strip_suffix(".record.json").unwrap_or(record);
    format!("{stem}.events.json")
}

/// Writes the canvas's record under the settings' directory, named after
/// `net`, and its event log beside it while the log is on: the paths
/// written, or why not.
#[cfg(all(feature = "serde", not(target_arch = "wasm32")))]
fn save(
    activities: &Activities,
    histories: &Histories,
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
    let Some(log) = activities
        .canvas_name()
        .and_then(|name| histories.log(name.as_deref()))
    else {
        return Ok((path, None));
    };
    let events = settings.directory.join(events_name(&name));
    let file = std::fs::File::create(&events).map_err(|e| format!("{}: {e}", events.display()))?;
    log.write_json(file)
        .map_err(|e| format!("{}: {e}", events.display()))?;
    Ok((path, Some(events)))
}

/// Without the `serde` feature there is no JSON to write.
#[cfg(all(not(feature = "serde"), not(target_arch = "wasm32")))]
fn save(
    _: &Activities,
    _: &Histories,
    _: &RecordSettings,
    _: &str,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    Err("saving a record needs the serde feature".to_owned())
}

/// A browser has no files to write.
#[cfg(target_arch = "wasm32")]
fn save(
    _: &Activities,
    _: &Histories,
    _: &RecordSettings,
    _: &str,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    Err("saving a record to a file is not available in a browser".to_owned())
}

/// Keeps the [`History`]'s players on the canvas's recorder and event log
/// while it is on ([`History::follow`]), and moves the position on while
/// playing, by the replay speed in bins or by the dwell in entries.
fn play_history(
    time: Res<Time>,
    activities: Res<Activities>,
    histories: Res<Histories>,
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
    history.follow(&activities, &histories, &settings);
    history.advance_play(time.delta(), settings.replay_speed, settings.dwell);
}

/// Copies the history's fold for the frame into [`HistoryFold`], or clears
/// it while the history is off or has nothing to show: the one call of
/// [`History::fold`] in a frame, which everything that draws the fold
/// reads. By event, the highlights of the entry shown go beside it.
fn fold_history(
    mut history: ResMut<History>,
    mut kept: ResMut<HistoryFold>,
    inner: InnerNets,
    record: Res<RecordSettings>,
) {
    let kept_canvas = inner.get().is_some_and(Inners::canvas_is_kept);
    kept.3 = kept_canvas;
    kept.4 = history.on && (record.drawing || kept_canvas);
    let fold = if history.on { history.fold() } else { None };
    let folded = fold.is_some();
    match (fold, &mut kept.0) {
        (Some(fold), Some(kept)) => kept.clone_from(fold),
        (fold, kept) => *kept = fold.cloned(),
    }
    let tokens = if folded { history.tokens() } else { None };
    match (tokens, &mut kept.2) {
        (Some(tokens), Some(kept)) => kept.clone_from(tokens),
        (tokens, kept) => *kept = tokens.cloned(),
    }
    let entry = history
        .position()
        .filter(|_| folded && history.mode == HistoryMode::Events && !history.at_base())
        .and_then(|at| history.events().and_then(|events| events.get(at)));
    kept.1 = entry.map_or_else(HashMap::new, |logged| entry_highlights(&logged.entry));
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

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::time::TimeUpdateStrategy;
    use petritype::{
        BuildError, Does, FailureKind, FiringId, InputToken, Lent, Net, NetBuilder, NetId,
        Stepping, TakeArc, TokenId,
    };
    use petritype_activity::{Logged, Standing};

    use super::*;
    use crate::history_view::HistoryDisc;
    use crate::inner_nets::InnerNetsMut;
    use crate::mirror::{MirrorPlugin, NetRes};
    use crate::mirror::{puts, takes};
    use crate::reset::{NetFactory, ResetNet};
    use crate::run::{Executor, FiringPhase, Pace, Stepper};

    /// How much time one update takes, as far as the app is concerned.
    const FRAME: Duration = Duration::from_millis(16);

    const QUEUE: PlaceId = PlaceId::new(0);
    const GONE: PlaceId = PlaceId::new(1);
    const LOT: PlaceId = PlaceId::new(2);

    /// A cabin: `aboard` passengers at its `Door`, which `Sit` seats.
    fn cabin(aboard: u32) -> Net {
        let mut b = NetBuilder::new();
        let door = b.place::<u32>("Door");
        let seats = b.place::<u32>("Seats");
        b.seed(door, 1..=aboard);
        b.transition(
            "Sit",
            (TakeArc::new(door).named("n"),),
            (seats.named("seats").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        b.build().expect("the cabin builds")
    }

    /// A yard, resettable: eight riders in `Queue`, whom `Board` takes to
    /// `Gone` one a step, and four cabins parked in `Lot`, which no step
    /// fires inside (it is passive).
    fn yard() -> Result<Net, BuildError> {
        let mut b = NetBuilder::new();
        b.resettable();
        let queue = b.place::<u32>("Queue");
        let gone = b.place::<u32>("Gone");
        let lot = b.place_nested::<Net>("Lot");
        b.stepping(lot, Stepping::Passive);
        b.seed(queue, 1..=8);
        b.seed(lot, (1..=4).map(cabin));
        b.transition(
            "Board",
            (TakeArc::new(queue).named("n"),),
            (gone.named("gone").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        b.build()
    }

    /// `Level 1` of the conformance net `levels`, whose `Enter` takes Ada,
    /// Bram and Cato in turn from the `Door` (place 0) into its lobby; the
    /// world's `Outside` is place 7.
    const LEVEL: PlaceId = PlaceId::new(1);

    /// The mirror and the thumbnail's model on `net` in process, each frame
    /// waiting for its transition functions, moves instant, and a step of
    /// the history changing the discs at once.
    fn app_on(net: Net) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(net))
            .insert_resource(NetFactory::new(yard))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            });
        app.world_mut().resource_mut::<RecordSettings>().motion = false;
        app.update();
        app
    }

    /// One step, played out: a firing of the net or of a net inside it.
    fn step(app: &mut App) {
        app.world_mut().resource_mut::<Stepper>().request_fire();
        for _ in 0..8 {
            app.update();
        }
        assert_eq!(
            app.world().resource::<Stepper>().phase(),
            FiringPhase::Ready,
            "the step is over"
        );
    }

    fn frames(app: &mut App, n: usize) {
        for _ in 0..n {
            app.update();
        }
    }

    /// The canvas one level down: into the first net of `token` in
    /// `place`, or into the subnet of `place`.
    fn descend(app: &mut App, place: PlaceId, token: Option<TokenId>) {
        let went = app
            .world_mut()
            .run_system_once(move |mut inner: InnerNetsMut| {
                let mut inner = inner.get().expect("a source");
                match token {
                    Some(token) => inner.descend(place, token, 0),
                    None => inner.descend_subnet(place),
                }
            })
            .expect("the system runs");
        assert!(went, "descended");
        app.update();
    }

    /// The canvas one level back up.
    fn ascend(app: &mut App) {
        let went = app
            .world_mut()
            .run_system_once(|mut inner: InnerNetsMut| inner.get().expect("a source").ascend())
            .expect("the system runs");
        assert!(went, "ascended");
        app.update();
    }

    /// The cabins in the yard's lot, and each one's own net id.
    fn cabins(app: &App) -> Vec<(TokenId, NetId)> {
        let net = &app.world().resource::<NetRes>().0;
        net.tokens(LOT)
            .map(|(token, _)| {
                let nets = net.nested(LOT, token).expect("a cabin");
                (token, nets[0].1.id())
            })
            .collect()
    }

    fn shown(app: &App) -> &NetActivity {
        app.world()
            .resource::<Activities>()
            .canvas()
            .expect("the canvas's activity")
    }

    /// The log of the net the canvas shows.
    fn canvas_log(app: &App) -> &petritype_activity::EventLog {
        let name = app
            .world()
            .resource::<Activities>()
            .canvas_name()
            .expect("a net on the canvas");
        app.world()
            .resource::<Histories>()
            .log(name.as_deref())
            .expect("logging")
    }

    /// The canvas's log, entry by entry with its absolute index.
    fn entries(app: &App) -> Vec<(u64, Logged)> {
        let log = canvas_log(app);
        (log.first()..).zip(log.iter().cloned()).collect()
    }

    fn history(app: &mut App) -> Mut<'_, History> {
        app.world_mut().resource_mut::<History>()
    }

    /// The history on by event, as it stands.
    fn by_event(app: &mut App) {
        if app.world().resource::<History>().mode() != HistoryMode::Events {
            history(app).toggle_mode();
        }
        if !app.world().resource::<History>().is_on() {
            history(app).toggle();
        }
        app.update();
    }

    /// The counts the canvas's log leads to from its base through the entry
    /// at `at`, of each of `places`.
    fn standing_at(app: &App, at: u64, places: &[PlaceId]) -> Vec<usize> {
        let log = canvas_log(app);
        let mut standing: Standing = log.base().clone();
        for (index, logged) in (log.first()..).zip(log.iter()) {
            if index > at {
                break;
            }
            standing.advance(&logged.entry);
        }
        places.iter().map(|&place| standing.count(place)).collect()
    }

    /// The history's fold's count of each of `places`.
    fn fold_counts(app: &mut App, places: &[PlaceId]) -> Vec<usize> {
        let mut history = history(app);
        let fold = history.fold().expect("a fold");
        places
            .iter()
            .map(|&place| fold.place(place).map_or(0, |p| p.count))
            .collect()
    }

    /// How many history discs each of `places` holds on the canvas.
    fn disc_counts(app: &mut App, places: &[PlaceId]) -> Vec<usize> {
        let mut query = app.world_mut().query::<&HistoryDisc>();
        let discs: Vec<PlaceId> = query.iter(app.world()).map(|disc| disc.place).collect();
        places
            .iter()
            .map(|place| discs.iter().filter(|disc| *disc == place).count())
            .collect()
    }

    /// Steps the history back by event from `from` to `to`, an entry at a
    /// time: at each, the position is the entry's and the fold's counts and
    /// the drawing's discs of `places` are those the log leads to there; and
    /// the counts change on the way.
    #[track_caller]
    fn step_back_through(app: &mut App, from: u64, to: u64, places: &[PlaceId]) {
        history(app).seek(from);
        app.update();
        let mut seen: Vec<Vec<usize>> = Vec::new();
        for at in (to..=from).rev() {
            if at != from {
                history(app).step_back();
                app.update();
            }
            assert_eq!(app.world().resource::<History>().position(), Some(at));
            let wanted = standing_at(app, at, places);
            assert_eq!(fold_counts(app, places), wanted, "the fold at {at}");
            assert_eq!(disc_counts(app, places), wanted, "the drawing at {at}");
            seen.push(wanted);
        }
        seen.dedup();
        assert!(seen.len() >= 2, "the counts change on the way: {seen:?}");
    }

    #[test]
    fn an_entry_lights_its_places_as_the_live_drawing_lights_them_for_its_event() {
        use PlaceState::{InputSelected as In, OutputSelected as Out};
        let (a, b, c) = (PlaceId::new(0), PlaceId::new(1), PlaceId::new(2));
        let t = TokenId::new;
        let transition = petritype::TransitionId::new(0);
        let lit = |entry: Entry| {
            let mut lit: Vec<(PlaceId, PlaceState)> =
                entry_highlights(&entry).into_iter().collect();
            lit.sort_by_key(|(place, _)| *place);
            lit
        };
        let firing = FiringId::new(1);
        // A launch: the places taken from in the input colour, not one
        // only read; a landing: the places put into in the output colour,
        // as live.
        let mut tokens = takes(&[(a, t(1)), (b, t(2))]);
        tokens.push(InputToken {
            arc: 1,
            place: c,
            id: t(5),
            does: Does::Read,
        });
        assert_eq!(
            lit(Entry::Launched {
                firing,
                transition,
                tokens: Some(tokens),
                times: None,
            }),
            [(a, In), (b, In)]
        );
        assert_eq!(
            lit(Entry::Landed {
                firing,
                transition,
                produced: puts(&[(b, t(3)), (c, t(4))]),
                note: None,
            }),
            [(b, Out), (c, Out)]
        );
        // A failure, a token added, removed or changed from outside, and a
        // correction light nothing, as live.
        for entry in [
            Entry::Failed {
                firing,
                transition,
                kind: FailureKind::TransitionFunction,
                error: String::new(),
                put_back: puts(&[(a, t(1))]),
            },
            Entry::Added {
                place: a,
                token: t(1),
            },
            Entry::Removed {
                place: a,
                token: t(1),
            },
            Entry::Mutated {
                place: a,
                token: t(1),
            },
            Entry::Count { place: a, count: 2 },
            Entry::InFlight {
                transition,
                on: true,
            },
        ] {
            assert_eq!(lit(entry.clone()), [], "{entry:?}");
        }
    }

    #[test]
    fn a_trip_inside_a_cabin_and_back_keeps_the_yards_history_with_its_times_and_it_goes_on_from_there()
     {
        let mut app = app_on(yard().expect("the yard builds"));
        step(&mut app);
        step(&mut app);
        frames(&mut app, 10);
        let yard_epoch = shown(&app).epoch();
        let before = entries(&app);
        assert!(before.len() >= 2, "a step's entries: {before:?}");
        by_event(&mut app);
        let (first, last) = app.world().resource::<History>().range().expect("a range");
        let at_last = app
            .world()
            .resource::<History>()
            .events()
            .and_then(|events| events.get(last))
            .map(|logged| logged.at_ms)
            .expect("the newest entry");
        history(&mut app).toggle();
        app.update();

        // Inside the first cabin, the yard steps on: its events still come,
        // and its kept activity takes them.
        let (cabin, cabin_net) = cabins(&app)[0];
        descend(&mut app, LOT, Some(cabin));
        assert!(
            matches!(shown(&app).epoch(), Epoch::Local { net, .. } if net == cabin_net),
            "the canvas shows the cabin"
        );
        let kept: Vec<Epoch> = app
            .world()
            .resource::<Activities>()
            .kept()
            .map(NetActivity::epoch)
            .collect();
        assert_eq!(kept, [yard_epoch], "the yard's kept");
        step(&mut app);
        frames(&mut app, 30);
        ascend(&mut app);
        assert_eq!(shown(&app).epoch(), yard_epoch, "the yard again");

        // The same entries at the same positions with the same times, the
        // step made inside after them, and nothing corrected.
        let after = entries(&app);
        assert_eq!(&after[..before.len()], &before[..]);
        assert!(after.len() > before.len(), "the step made inside is kept");
        assert!(
            after[before.len()..]
                .iter()
                .all(|(_, logged)| logged.at_ms >= at_last
                    && !matches!(logged.entry, Entry::Count { .. } | Entry::InFlight { .. })),
            "{after:?}"
        );
        // The history on by event: the range from the same oldest, at the
        // newest, the old entries with their times.
        by_event(&mut app);
        let (again, newest) = app.world().resource::<History>().range().expect("a range");
        assert_eq!(again, first);
        assert!(newest > last);
        assert_eq!(
            app.world().resource::<History>().position(),
            Some(newest),
            "on at the newest"
        );
        for (at, logged) in &before {
            assert_eq!(
                app.world()
                    .resource::<History>()
                    .events()
                    .and_then(|events| events.get(*at)),
                Some(logged)
            );
        }

        // A step after the trip adds entries after them, the history
        // holding still.
        step(&mut app);
        let (_, later) = app.world().resource::<History>().range().expect("a range");
        assert!(later > newest);
        assert_eq!(app.world().resource::<History>().position(), Some(newest));
        // And back from the newest across the trip, entry by entry.
        step_back_through(&mut app, later, first, &[QUEUE, GONE]);
    }

    #[test]
    fn the_history_on_as_the_canvas_goes_into_a_net_and_back_stands_at_the_same_moment() {
        let mut app = app_on(yard().expect("the yard builds"));
        step(&mut app);
        step(&mut app);
        by_event(&mut app);
        let (first, last) = app.world().resource::<History>().range().expect("a range");
        history(&mut app).seek(first);
        app.update();
        assert_eq!(app.world().resource::<History>().position(), Some(first));
        let moment = app.world().resource::<History>().moment();
        assert_eq!(
            moment,
            canvas_log(&app).get(first).map(|logged| logged.seq),
            "the moment is the entry's position"
        );
        // The cabin has fired nothing: by event, nothing to show, and the
        // moment holds.
        let (cabin, _) = cabins(&app)[1];
        descend(&mut app, LOT, Some(cabin));
        app.update();
        let history_now = app.world().resource::<History>();
        assert!(history_now.is_on() && history_now.has_nothing_to_show());
        assert_eq!(history_now.time_text(), "no event recorded yet");
        assert_eq!(history_now.moment(), moment);
        // Up comes back to the yard at the same moment, not the newest.
        ascend(&mut app);
        app.update();
        let history_now = app.world().resource::<History>();
        assert_eq!(history_now.range(), Some((first, last)));
        assert_eq!(history_now.position(), Some(first), "at the moment");
        assert_eq!(history_now.moment(), moment);
    }

    #[test]
    fn a_trip_inside_a_subnet_place_keeps_the_worlds_history_and_the_levels_which_goes_on_unseen() {
        let mut app = app_on(crate::levels_net::build_levels().expect("the levels build"));
        step(&mut app);
        frames(&mut app, 10);
        let before = entries(&app);
        assert!(!before.is_empty());
        descend(&mut app, LEVEL, None);
        let level_epoch = shown(&app).epoch();
        // Inside the level, the world steps on: Ada walks in, fights and
        // wins in there, inner first, and then the world fires a transition
        // of its own, Bram's `Enter`.
        for _ in 0..4 {
            step(&mut app);
        }
        frames(&mut app, 10);
        let level_before = entries(&app);
        assert!(!level_before.is_empty(), "the level logged its own firings");
        ascend(&mut app);
        let after = entries(&app);
        assert_eq!(&after[..before.len()], &before[..]);
        assert!(
            after[before.len()..].iter().any(|(_, logged)| matches!(
                logged.entry,
                Entry::Launched { .. } | Entry::Landed { .. }
            )),
            "the world's own firing meanwhile, taken as it came: {after:?}"
        );
        by_event(&mut app);
        let (first, newest) = app.world().resource::<History>().range().expect("a range");
        step_back_through(&mut app, newest, first, &[PlaceId::new(0), PlaceId::new(7)]);
        history(&mut app).toggle();
        app.update();

        // The level, unseen, fires on, and is recorded as it does: back
        // inside, its log is the one it had and what it did meanwhile, each
        // as it came, and no correction.
        step(&mut app);
        step(&mut app);
        frames(&mut app, 20);
        descend(&mut app, LEVEL, None);
        assert_eq!(shown(&app).epoch(), level_epoch, "the level again");
        let level_after = entries(&app);
        assert_eq!(&level_after[..level_before.len()], &level_before[..]);
        let meanwhile: Vec<&Entry> = level_after[level_before.len()..]
            .iter()
            .map(|(_, logged)| &logged.entry)
            .collect();
        assert!(
            meanwhile
                .iter()
                .any(|entry| matches!(entry, Entry::Launched { .. } | Entry::Landed { .. }))
                && !meanwhile
                    .iter()
                    .any(|entry| matches!(entry, Entry::Count { .. } | Entry::InFlight { .. })),
            "the level's own firings, as they came: {meanwhile:?}"
        );
        // The counts are the level's own.
        let places: Vec<PlaceId> = (0..3).map(PlaceId::new).collect();
        let counts: Vec<usize> = places
            .iter()
            .map(|&place| shown(&app).activity().place(place).map_or(0, |p| p.count))
            .collect();
        let live: Vec<usize> = app
            .world_mut()
            .run_system_once(move |net: NetReader| {
                let view = net.view();
                (0..3)
                    .map(|n| view.count(PlaceId::new(n)))
                    .collect::<Vec<_>>()
            })
            .expect("the reader runs");
        assert_eq!(counts, live);
        assert_eq!(
            standing_at(&app, u64::MAX, &places),
            live,
            "the log leads to them"
        );
    }

    #[test]
    fn a_reset_starts_the_recording_afresh_and_drops_every_net_kept() {
        let mut app = app_on(yard().expect("the yard builds"));
        step(&mut app);
        let (cabin, _) = cabins(&app)[0];
        descend(&mut app, LOT, Some(cabin));
        frames(&mut app, 5);
        ascend(&mut app);
        descend(&mut app, LOT, Some(cabin));
        assert_eq!(app.world().resource::<Activities>().kept().count(), 1);
        let old = shown(&app).epoch();
        app.world_mut().write_message(ResetNet);
        frames(&mut app, 3);
        let activities = app.world().resource::<Activities>();
        assert_eq!(activities.kept().count(), 0, "every net kept dropped");
        let fresh = activities.canvas().expect("the canvas's activity");
        assert_ne!(fresh.epoch(), old);
        assert!(
            matches!(fresh.epoch(), Epoch::Local { net, .. } if net == app.world().resource::<NetRes>().0.id()),
            "the canvas back on the new yard"
        );
        let histories = app.world().resource::<Histories>();
        assert_eq!(histories.len(), 1, "the new yard's alone");
        assert!(histories.log(None).is_some_and(|log| log.is_empty()));
    }

    #[test]
    fn at_most_the_bound_of_nets_are_kept_the_one_left_longest_ago_dropped_first() {
        let mut app = app_on(yard().expect("the yard builds"));
        app.world_mut().resource_mut::<RecordSettings>().kept_nets = 2;
        let yard_net = app.world().resource::<NetRes>().0.id();
        let all = cabins(&app);
        let kept = |app: &App| -> Vec<NetId> {
            app.world()
                .resource::<Activities>()
                .kept()
                .filter_map(|shown| match shown.epoch() {
                    Epoch::Local { net, .. } => Some(net),
                    Epoch::Remote { .. } => None,
                })
                .collect()
        };
        let mut bins = Vec::new();
        for &(cabin, _) in &all[..3] {
            descend(&mut app, LOT, Some(cabin));
            frames(&mut app, 30);
            bins.push(shown(&app).recorder().map_or(0, Recorder::len));
            ascend(&mut app);
            assert!(kept(&app).len() <= 2, "{:?}", kept(&app));
        }
        // Inside the third, the first was dropped for the yard; back up,
        // the second and the third are kept.
        assert_eq!(kept(&app), [all[1].1, all[2].1]);
        descend(&mut app, LOT, Some(all[3].0));
        assert_eq!(kept(&app), [all[2].1, yard_net], "the second dropped");
        ascend(&mut app);
        assert_eq!(kept(&app), [all[2].1, all[3].1]);

        // The third comes back with its record and the time away as empty
        // bins; the first, dropped, starts afresh.
        descend(&mut app, LOT, Some(all[2].0));
        let resumed = shown(&app).recorder().map_or(0, Recorder::len);
        assert!(resumed > bins[2], "{resumed} bins, {} before", bins[2]);
        ascend(&mut app);
        descend(&mut app, LOT, Some(all[0].0));
        assert!(
            shown(&app).recorder().map_or(0, Recorder::len) < bins[0],
            "afresh"
        );
        // None kept: nothing is kept.
        ascend(&mut app);
        app.world_mut().resource_mut::<RecordSettings>().kept_nets = 0;
        descend(&mut app, LOT, Some(all[1].0));
        assert!(kept(&app).is_empty());
    }

    mod prop_tests {
        use petritype_activity::{Delta, EventLog};
        use proptest::prelude::*;

        use super::*;

        fn duration_strategy() -> impl Strategy<Value = Duration> {
            prop_oneof![
                1 => Just(Duration::ZERO),
                1 => Just(Duration::MAX),
                2 => (1u64..1_000_000).prop_map(Duration::from_nanos),
                3 => (1u64..600_000).prop_map(Duration::from_millis),
                2 => (0u64..1_000_000_000).prop_map(Duration::from_secs),
            ]
        }

        fn speed_strategy() -> impl Strategy<Value = f32> {
            prop_oneof![
                3 => 0.0f32..=10.0f32,
                2 => any::<f32>(),
                2 => prop::sample::select(vec![
                    f32::NAN,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    0.0,
                    -0.0,
                    -1.0,
                    1.0,
                    f32::MAX,
                ]),
            ]
        }

        #[derive(Debug, Clone)]
        enum HistoryOp {
            Toggle,
            ToggleMode,
            TogglePlay,
            Seek(u64),
            StepBack,
            StepForward,
            RoundtripStep,
            JumpOldest,
            JumpNewest,
            Push {
                events: u8,
                bins: u8,
            },
            AdvancePlay {
                delta: Duration,
                replay_speed: f32,
                dwell: Duration,
            },
        }

        fn history_op_strategy() -> impl Strategy<Value = HistoryOp> {
            prop_oneof![
                2 => Just(HistoryOp::Toggle),
                2 => Just(HistoryOp::ToggleMode),
                2 => Just(HistoryOp::TogglePlay),
                3 => prop_oneof![0u64..40, any::<u64>()].prop_map(HistoryOp::Seek),
                3 => Just(HistoryOp::StepBack),
                3 => Just(HistoryOp::StepForward),
                2 => Just(HistoryOp::RoundtripStep),
                2 => Just(HistoryOp::JumpOldest),
                1 => Just(HistoryOp::JumpNewest),
                3 => (0u8..=4, 0u8..=4).prop_map(|(events, bins)| HistoryOp::Push { events, bins }),
                3 => (duration_strategy(), speed_strategy(), duration_strategy()).prop_map(
                    |(delta, replay_speed, dwell)| HistoryOp::AdvancePlay {
                        delta,
                        replay_speed,
                        dwell,
                    },
                ),
            ]
        }

        fn tiny_grid() -> Grid {
            let mut layout = Layout::default();
            let a = PlaceId::new(0);
            let b = PlaceId::new(1);
            let t = TransitionId::new(0);
            layout.compute_named(
                [(a, "A".to_string()), (b, "B".to_string())],
                [(t, "T".to_string())],
                std::iter::empty::<petritype::ArcInfo>(),
                &[],
            );
            Grid::from_layout_named(
                &layout,
                [(a, "A".to_string()), (b, "B".to_string())],
                [(t, "T".to_string())],
            )
        }

        fn sync_history(
            history: &mut History,
            recorder: &Recorder,
            log: &EventLog,
            grid: &Grid,
            dwell: Duration,
        ) {
            if !history.on {
                history.player = None;
                history.events = None;
                return;
            }
            match history.player.as_mut() {
                Some((_, player)) => player.follow(recorder),
                None => {
                    let player = Player::following(
                        recorder,
                        grid,
                        ActivitySettings::default(),
                        Player::CHECKPOINT_EVERY,
                    );
                    history.player = Some((1, player));
                    if history.mode == HistoryMode::Bins && history.landing.is_none() {
                        history.to_newest = true;
                        history.playing = false;
                    }
                }
            }
            match history.events.as_mut() {
                Some((_, player)) => {
                    player.follow(log);
                    player.set_dwell(dwell);
                }
                None => {
                    let player = EventPlayer::new(
                        log,
                        grid,
                        ActivitySettings::default(),
                        dwell,
                        EventPlayer::CHECKPOINT_EVERY,
                    );
                    history.events = Some((1, player));
                    if history.mode == HistoryMode::Events && history.landing.is_none() {
                        history.to_newest = true;
                        history.playing = false;
                        history.base = false;
                    }
                }
            }
            let Some((first, last)) = history.range() else {
                history.playing = false;
                history.to_newest = true;
                return;
            };
            let was = (history.position, history.to_newest);
            if history.to_newest {
                history.base = false;
            }
            history.position = if history.to_newest {
                last
            } else {
                history.position.clamp(first, last)
            };
            history.to_newest = false;
            if was.1 || was.0 != history.position || history.moment.is_none() {
                history.note_moment();
            }
        }

        fn assert_history_invariants(history: &History) -> Result<(), TestCaseError> {
            prop_assert!(history.progress.is_finite() && history.progress >= 0.0);
            if !history.is_on() {
                prop_assert_eq!(history.position(), None);
                prop_assert_eq!(history.moment(), None);
                prop_assert!(!history.is_playing());
                return Ok(());
            }
            if history.mode() == HistoryMode::Bins {
                prop_assert!(!history.at_base());
            }
            if !history.by_log() {
                match history.range() {
                    Some((first, last)) => {
                        let pos = history.position();
                        prop_assert!(pos.is_some());
                        let p = pos.unwrap();
                        prop_assert!(first <= p && p <= last);
                        if history.at_base() {
                            prop_assert_eq!(history.mode(), HistoryMode::Events);
                            prop_assert!(!history.to_newest);
                            prop_assert_eq!(p, first);
                        }
                    }
                    None => {
                        prop_assert_eq!(history.position(), None);
                        prop_assert!(history.has_nothing_to_show());
                        prop_assert!(!history.at_base());
                    }
                }
            }
            Ok(())
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn history_state_machine_preserves_bounds_invertibility_and_finite_progress(
                event_cap in 2usize..=8,
                bin_cap in 2usize..=8,
                ops in prop::collection::vec(history_op_strategy(), 1..=45),
            ) {
                let grid = tiny_grid();
                let mut recorder = Recorder::new(Duration::from_millis(100), Some(bin_cap), None);
                let mut log = EventLog::new(Some(event_cap), None, Standing::default());
                let mut history = History::default();
                let mut seq = 0u64;
                let default_dwell = Duration::from_millis(300);

                for op in ops {
                    match op {
                        HistoryOp::Toggle => {
                            history.toggle();
                            sync_history(&mut history, &recorder, &log, &grid, default_dwell);
                        }
                        HistoryOp::ToggleMode => {
                            history.toggle_mode();
                        }
                        HistoryOp::TogglePlay => {
                            history.toggle_play();
                        }
                        HistoryOp::Seek(target) => {
                            let range = history.range();
                            history.seek(target);
                            if history.is_on()
                                && let Some((first, last)) = range
                            {
                                let expected = target.clamp(first, last);
                                prop_assert_eq!(history.position(), Some(expected));
                                prop_assert!(!history.at_base());
                                let m1 = history.moment();
                                history.seek(target);
                                prop_assert_eq!(history.position(), Some(expected));
                                prop_assert_eq!(history.moment(), m1);
                                prop_assert!(!history.at_base());
                            }
                        }
                        HistoryOp::StepBack => {
                            history.step_back();
                        }
                        HistoryOp::StepForward => {
                            history.step_forward();
                        }
                        HistoryOp::RoundtripStep => {
                            if history.is_on()
                                && history.mode() == HistoryMode::Events
                                && !history.by_log()
                                && let Some((_, last)) = history.range()
                            {
                                let was_pos = history.position().unwrap();
                                let was_base = history.at_base();
                                if !was_base {
                                    history.step_back();
                                    history.step_forward();
                                    prop_assert_eq!(history.position(), Some(was_pos));
                                    prop_assert!(!history.at_base());
                                }
                                if was_base || was_pos < last {
                                    history.step_forward();
                                    history.step_back();
                                    prop_assert_eq!(history.position(), Some(was_pos));
                                    prop_assert_eq!(history.at_base(), was_base);
                                }
                            }
                        }
                        HistoryOp::JumpOldest => {
                            history.jump_oldest();
                            if history.is_on()
                                && let Some((first, _)) = history.range()
                            {
                                prop_assert_eq!(history.position(), Some(first));
                                prop_assert!(!history.at_base());
                            }
                        }
                        HistoryOp::JumpNewest => {
                            history.jump_newest();
                            prop_assert!(!history.is_on());
                        }
                        HistoryOp::Push { events, bins } => {
                            for _ in 0..events {
                                seq += 1;
                                log.push(
                                    Entry::Added {
                                        place: PlaceId::new(0),
                                        token: TokenId::new(seq),
                                    },
                                    seq,
                                    Duration::from_millis(seq * 10),
                                );
                                recorder.mark(seq);
                            }
                            for _ in 0..bins {
                                recorder.observe(Delta::default(), Duration::from_millis(100));
                            }
                            sync_history(&mut history, &recorder, &log, &grid, default_dwell);
                        }
                        HistoryOp::AdvancePlay {
                            delta,
                            replay_speed,
                            dwell,
                        } => {
                            history.advance_play(delta, replay_speed, dwell);
                        }
                    }
                    assert_history_invariants(&history)?;
                }
            }

            #[test]
            fn record_settings_bin_limit_is_at_least_one_and_monotone(
                bin1 in duration_strategy(),
                bin2 in duration_strategy(),
                len1 in duration_strategy(),
                len2 in duration_strategy(),
            ) {
                let bins = |bin: Duration, length: Duration| {
                    RecordSettings {
                        bin,
                        length,
                        ..RecordSettings::default()
                    }
                    .bin_limit()
                };
                prop_assert!(bins(bin1, len1) >= 1);
                let (len_lo, len_hi) = (len1.min(len2), len1.max(len2));
                prop_assert!(bins(bin1, len_lo) <= bins(bin1, len_hi));
                let (bin_lo, bin_hi) = (bin1.min(bin2), bin1.max(bin2));
                prop_assert!(bins(bin_lo, len1) >= bins(bin_hi, len1));
            }

            #[test]
            fn clock_text_formats_minutes_seconds_and_tenths(time in duration_strategy()) {
                let text = clock_text(time);
                let parts: Vec<&str> = text.split(':').collect();
                prop_assert_eq!(parts.len(), 2);
                let sub: Vec<&str> = parts[1].split('.').collect();
                prop_assert_eq!(sub.len(), 2);
                prop_assert_eq!(sub[0].len(), 2);
                prop_assert_eq!(sub[1].len(), 1);

                let mins: u128 = parts[0].parse().expect("minutes");
                let secs: u128 = sub[0].parse().expect("seconds");
                let tenths: u128 = sub[1].parse().expect("tenths");
                let ms = time.as_millis();
                prop_assert_eq!(mins, ms / 60_000);
                prop_assert_eq!(secs, (ms / 1_000) % 60);
                prop_assert_eq!(tenths, (ms / 100) % 10);
                prop_assert!(secs < 60);
                prop_assert!(tenths < 10);
            }
        }
    }
}
