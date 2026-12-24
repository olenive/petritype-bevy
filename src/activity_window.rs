//! The activity settings window: a control per field of
//! [`ActivitySettings`], in a panel like the speed control's.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added with the control
//! bar by [`RenderPlugin`](crate::RenderPlugin). It sits at the canvas's
//! bottom-right corner, above the thumbnail panel, hidden at first; `G` and
//! the cog in the history player, at the bottom-left corner, show and hide
//! it ([`ActivityWindow::open`]).
//!
//! One row per field. A number is a slider, the speed control's track and
//! thumb with the value beside it: linear for a jump, a fraction or a gain,
//! logarithmic for a half-life and a count, so that halving is the same
//! slide wherever the thumb is. A choice is a button lit while on: *Glow
//! adds up* ([`GlowMode::Sum`]), *Decay in the drawing*, then the viewer's
//! *Thumbnails for panes* ([`ThumbnailPanel::thumbnails_for_panes`]), the
//! hue, each layer's clock, the count curve and the staleness dim. Sliding
//! the dim's half-life turns the dim on.
//!
//! Under them, the rows of the [`RecordSettings`]: *Record*, lit while the
//! nets shown are recorded and their events logged; the record's bin, 10 ms
//! to 10 s, its length, 10 s to an hour, and the events the log keeps,
//! 1 000 to 1 000 000, with a note that a new bin, length or count starts
//! anew; the replay speed, 0.1 to 100 bins per bin width; the step, 50 ms
//! to 5 s, how long the history shows each entry of the log; *Drawing
//! follows history*, lit while the canvas's drawing follows the history as
//! the thumbnail does; *Replay moves tokens*, lit while a step by event
//! moves the tokens of the entry stepped over; the *history budget*, 10 MB
//! to 2 000 MB, the memory every net's history takes between them, and the
//! *label cap*, 20 to 1 000 characters of each token's label a history
//! keeps; and *Save record*, which saves the canvas's record and its log
//! ([`SaveRecord`]) and shows where the record went, or why it did not,
//! beside the button for a few seconds. Under it a line says what the
//! histories hold, `histories: 1.2 MB of 100 MB, 7 nets`. The record's
//! directory is set by the app.
//!
//! Last, the rows of the [`LogSettings`]: *Log refusals*, *Log connection*
//! and *Log warnings*, lit while the viewer's log keeps lines of that kind,
//! the *log size*, 0.1 to 50 MB, and what it holds, `log: 0.1 MB of 2 MB, 41
//! lines`.
//!
//! The window's height is capped to the room between the bar and the
//! thumbnail panel, which the panel sets from the primary window's
//! height. Under the title, the rows are in a node of their own that scrolls
//! when they do not fit, under the mouse wheel while the pointer is over
//! the window, as the inspector scrolls.
//!
//! The window edits [`Activities::settings_mut`], [`RecordSettings`],
//! [`LogSettings`] and [`ThumbnailPanel::thumbnails_for_panes`] and nothing else, and
//! everything it shows is read back from there, so a change an app makes
//! shows here too. Nothing else reads the window.

use std::time::Duration;

use bevy::input::mouse::MouseWheel;
use bevy::prelude::*;
use bevy::ui::{FocusPolicy, RelativeCursorPosition};
use petritype_activity::{ActivitySettings, Clock, CountCurve, GlowMode, HueMode};

use crate::histories::Histories;
use crate::inspector::scroll_with_wheel;
use crate::theme::{Paint, Palette, Theme};
use crate::thumbnail::{Activities, LastSave, RecordSettings, SaveRecord};
use crate::thumbnail_panel::ThumbnailPanel;
use crate::viewer_log::{LogSettings, ViewerLog};

/// How wide a row's name is, in logical pixels.
const NAME_WIDTH: f32 = 120.0;
/// How wide a slider's track is.
const TRACK_WIDTH: f32 = 120.0;
/// How high a slider's track is: room to press it, the rail across its
/// middle.
const TRACK_HEIGHT: f32 = 16.0;
/// How wide and high a slider's thumb is.
const THUMB: f32 = 10.0;
/// How wide the value beside a slider is.
const VALUE_WIDTH: f32 = 72.0;
/// The size of the window's text.
const FONT_SIZE: f32 = 12.0;
/// How long the Save record button's note stays.
const SAVE_NOTE: Duration = Duration::from_secs(4);

/// Whether the activity settings window is shown. Hidden at first; `G` and
/// the cog in the history player show and hide it.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ActivityWindow {
    /// Whether the window is shown.
    pub open: bool,
}

/// A number of the settings `S`, set with a slider.
#[derive(Debug)]
struct Slider<S> {
    /// What the row is called.
    name: &'static str,
    /// The left end of the track.
    min: f32,
    /// The right end of the track.
    max: f32,
    /// Whether the track is logarithmic, equal distances equal ratios.
    log: bool,
    /// What follows the number: `s`, `firings`, or nothing.
    unit: &'static str,
    get: fn(&S) -> f32,
    set: fn(&mut S, f32),
}

/// A choice of the settings `S`, set with a button lit while on.
#[derive(Debug)]
struct Flip<S> {
    /// What the button says while off.
    off: &'static str,
    /// What the button says while on.
    on: &'static str,
    get: fn(&S) -> bool,
    flip: fn(&mut S),
}

/// One row of the window, over the settings `S` it edits.
#[derive(Debug)]
enum Row<S> {
    Slider(Slider<S>),
    Flip(Flip<S>),
}

// Copied whatever `S` is: the rows hold names and function pointers.
impl<S> Clone for Slider<S> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<S> Copy for Slider<S> {}
impl<S> Clone for Flip<S> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<S> Copy for Flip<S> {}
impl<S> Clone for Row<S> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<S> Copy for Row<S> {}

/// Which row a control is for: one of [`ROWS`], over the activity's
/// settings, one of [`PANEL_ROWS`], over the thumbnail panel's, one of
/// [`RECORD_ROWS`], over the record's, or one of [`LOG_ROWS`], over the
/// viewer's log's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKey {
    Activity(usize),
    Panel(usize),
    Record(usize),
    Log(usize),
}

/// The fraction sliders' shape: 0 to 1.
const fn fraction(
    name: &'static str,
    get: fn(&ActivitySettings) -> f32,
    set: fn(&mut ActivitySettings, f32),
) -> Row<ActivitySettings> {
    Row::Slider(Slider {
        name,
        min: 0.0,
        max: 1.0,
        log: false,
        unit: "",
        get,
        set,
    })
}

/// A logarithmic slider from `min` to `max`.
const fn ratio<S>(
    name: &'static str,
    (min, max): (f32, f32),
    unit: &'static str,
    get: fn(&S) -> f32,
    set: fn(&mut S, f32),
) -> Row<S> {
    Row::Slider(Slider {
        name,
        min,
        max,
        log: true,
        unit,
        get,
        set,
    })
}

/// Every row of the activity, top to bottom: a control per field of
/// [`ActivitySettings`].
const ROWS: [Row<ActivitySettings>; 19] = [
    Row::Flip(Flip {
        off: "Glow adds up",
        on: "Glow adds up",
        get: |s| s.glow == GlowMode::Sum,
        flip: |s| {
            s.glow = match s.glow {
                GlowMode::Peak => GlowMode::Sum,
                GlowMode::Sum => GlowMode::Peak,
            }
        },
    }),
    Row::Flip(Flip {
        off: "Decay in the drawing",
        on: "Decay in the drawing",
        get: |s| s.decay_in_drawing,
        flip: |s| s.decay_in_drawing = !s.decay_in_drawing,
    }),
    Row::Flip(Flip {
        off: "Hue: kind",
        on: "Hue: flow",
        get: |s| s.hue == HueMode::Flow,
        flip: |s| {
            s.hue = match s.hue {
                HueMode::Kind => HueMode::Flow,
                HueMode::Flow => HueMode::Kind,
            }
        },
    }),
    fraction("pulse jump", |s| s.pulse.jump, |s, v| s.pulse.jump = v),
    Row::Flip(Flip {
        off: "Pulse clock: wall",
        on: "Pulse clock: firings",
        get: |s| s.pulse.clock == Clock::Firings,
        flip: |s| s.pulse.clock = other_clock(s.pulse.clock),
    }),
    ratio(
        "pulse half-life",
        (0.05, 10.0),
        "s",
        |s| s.pulse.half_life_secs,
        |s, v| s.pulse.half_life_secs = v,
    ),
    ratio(
        "pulse half-life",
        (0.5, 100.0),
        "firings",
        |s| s.pulse.half_life_firings,
        |s, v| s.pulse.half_life_firings = v,
    ),
    fraction("ember jump", |s| s.ember.jump, |s, v| s.ember.jump = v),
    Row::Flip(Flip {
        off: "Ember clock: wall",
        on: "Ember clock: firings",
        get: |s| s.ember.clock == Clock::Firings,
        flip: |s| s.ember.clock = other_clock(s.ember.clock),
    }),
    ratio(
        "ember half-life",
        (1.0, 300.0),
        "s",
        |s| s.ember.half_life_secs,
        |s, v| s.ember.half_life_secs = v,
    ),
    ratio(
        "ember half-life",
        (1.0, 1000.0),
        "firings",
        |s| s.ember.half_life_firings,
        |s, v| s.ember.half_life_firings = v,
    ),
    fraction("landing hit", |s| s.landing_hit, |s, v| s.landing_hit = v),
    Row::Flip(Flip {
        off: "Count curve: halving",
        on: "Count curve: log",
        get: |s| s.count_curve == CountCurve::Log,
        flip: |s| {
            s.count_curve = match s.count_curve {
                CountCurve::Halving => CountCurve::Log,
                CountCurve::Log => CountCurve::Halving,
            }
        },
    }),
    ratio(
        "half count",
        (0.25, 32.0),
        "",
        |s| s.half_count,
        |s, v| s.half_count = v,
    ),
    ratio(
        "count cap",
        (1.0, 1024.0),
        "",
        |s| s.count_cap,
        |s, v| s.count_cap = v,
    ),
    fraction("flow gain", |s| s.flow_gain, |s, v| s.flow_gain = v),
    Row::Flip(Flip {
        off: "Staleness dim",
        on: "Staleness dim",
        get: |s| s.stale_half_life_secs.is_some(),
        flip: |s| {
            s.stale_half_life_secs = match s.stale_half_life_secs {
                Some(_) => None,
                None => ActivitySettings::default().stale_half_life_secs,
            }
        },
    }),
    ratio(
        "dim half-life",
        (1.0, 600.0),
        "s",
        |s| {
            s.stale_half_life_secs
                .or(ActivitySettings::default().stale_half_life_secs)
                .unwrap_or(30.0)
        },
        |s, v| s.stale_half_life_secs = Some(v),
    ),
    fraction("dim floor", |s| s.stale_floor, |s, v| s.stale_floor = v),
];

/// The rows of the thumbnail panel's settings, a viewer's own and none of
/// the activity's, under [`PANEL_AFTER`]: *Thumbnails for panes*.
const PANEL_ROWS: [Row<ThumbnailPanel>; 1] = [Row::Flip(Flip {
    off: "Thumbnails for panes",
    on: "Thumbnails for panes",
    get: |s| s.thumbnails_for_panes,
    flip: |s| s.thumbnails_for_panes = !s.thumbnails_for_panes,
})];

/// The activity row the panel's rows follow: *Decay in the drawing*, the
/// other choice about what the viewer draws.
const PANEL_AFTER: RowKey = RowKey::Activity(1);

/// The rows of the viewer's log, under the record's: a control per field of
/// [`LogSettings`].
const LOG_ROWS: [Row<LogSettings>; 4] = [
    Row::Flip(Flip {
        off: "Log refusals",
        on: "Log refusals",
        get: |s| s.refusals,
        flip: |s| s.refusals = !s.refusals,
    }),
    Row::Flip(Flip {
        off: "Log connection",
        on: "Log connection",
        get: |s| s.connection,
        flip: |s| s.connection = !s.connection,
    }),
    Row::Flip(Flip {
        off: "Log warnings",
        on: "Log warnings",
        get: |s| s.warnings,
        flip: |s| s.warnings = !s.warnings,
    }),
    ratio(
        "log size",
        (0.1, 50.0),
        "MB",
        |s| s.limit() as f32 / 1_000_000.0,
        |s, v| s.max_bytes = (v * 1_000_000.0).round() as usize,
    ),
];

/// Every row of the record, under the activity's: a control per field of
/// [`RecordSettings`] but the directory, which the app sets.
const RECORD_ROWS: [Row<RecordSettings>; 10] = [
    Row::Flip(Flip {
        off: "Record",
        on: "Record",
        get: |s| s.on,
        flip: |s| s.on = !s.on,
    }),
    ratio(
        "record bin",
        (0.01, 10.0),
        "s",
        |s| s.bin.as_secs_f32(),
        |s, v| s.bin = Duration::from_secs_f32(v),
    ),
    ratio(
        "record length",
        (10.0, 3600.0),
        "s",
        |s| s.length.as_secs_f32(),
        |s, v| s.length = Duration::from_secs_f32(v),
    ),
    ratio(
        "events kept",
        (1000.0, 1_000_000.0),
        "",
        |s| s.events as f32,
        |s, v| s.events = v.round() as usize,
    ),
    ratio(
        "replay speed",
        (0.1, 100.0),
        "x",
        |s| s.replay_speed,
        |s, v| s.replay_speed = v,
    ),
    ratio(
        "event step",
        (0.05, 5.0),
        "s",
        |s| s.dwell.as_secs_f32(),
        |s, v| s.dwell = Duration::from_secs_f32(v),
    ),
    Row::Flip(Flip {
        off: "Drawing follows history",
        on: "Drawing follows history",
        get: |s| s.drawing,
        flip: |s| s.drawing = !s.drawing,
    }),
    Row::Flip(Flip {
        off: "Replay moves tokens",
        on: "Replay moves tokens",
        get: |s| s.motion,
        flip: |s| s.motion = !s.motion,
    }),
    ratio(
        "history budget",
        (10.0, 2000.0),
        "MB",
        |s| s.budget as f32 / 1_000_000.0,
        |s, v| s.budget = (v * 1_000_000.0).round() as usize,
    ),
    ratio(
        "label cap",
        (20.0, 1000.0),
        "chars",
        |s| s.label_cap as f32,
        |s, v| s.label_cap = v.round() as usize,
    ),
];

/// What the histories hold, under their budget: `histories: 1.2 MB of 100
/// MB, 7 nets`, in megabytes to a tenth.
pub(crate) fn histories_use(histories: &Histories, record: &RecordSettings) -> String {
    let megabytes = |bytes: usize| bytes as f64 / 1_000_000.0;
    let nets = histories.len();
    format!(
        "histories: {:.1} MB of {:.0} MB, {nets} {}",
        megabytes(histories.bytes()),
        megabytes(record.budget),
        if nets == 1 { "net" } else { "nets" }
    )
}

/// What the viewer's log holds, under its size: `log: 0.1 MB of 2 MB, 41
/// lines`, in megabytes to a tenth.
pub(crate) fn log_use(log: &ViewerLog, settings: &LogSettings) -> String {
    let megabytes = |bytes: usize| bytes as f64 / 1_000_000.0;
    let lines = log.lines().len();
    format!(
        "log: {:.1} MB of {} MB, {lines} {}",
        megabytes(log.bytes()),
        number_text(megabytes(settings.limit()) as f32),
        if lines == 1 { "line" } else { "lines" }
    )
}

/// The record row the note follows: the events kept.
const CLEARS_AFTER: RowKey = RowKey::Record(3);

/// The note under the events kept: what a change to the bin, the length or
/// the events kept does, a fresh record or a fresh log.
const CLEARS_NOTE: &str = "A new bin, length or events kept starts anew.";

/// What a slider of `rows` at `k` shows for `settings`: where its thumb
/// sits and the value's text.
fn slider_shown<S>(rows: &[Row<S>], k: usize, settings: &S) -> Option<(f32, String)> {
    match rows.get(k)? {
        Row::Slider(slider) => {
            let value = (slider.get)(settings);
            Some((slider.share(value), slider.text(value)))
        }
        Row::Flip(_) => None,
    }
}

/// What a choice of `rows` at `k` shows for `settings`: whether it is on,
/// and its button's words.
fn flip_shown<S>(rows: &[Row<S>], k: usize, settings: &S) -> Option<(bool, &'static str)> {
    match rows.get(k)? {
        Row::Flip(flip) => {
            let on = (flip.get)(settings);
            Some((on, if on { flip.on } else { flip.off }))
        }
        Row::Slider(_) => None,
    }
}

/// The settings the window shows, for a row to read its own from.
#[derive(Debug, Clone, Copy)]
struct Shown<'a> {
    activity: &'a ActivitySettings,
    panel: &'a ThumbnailPanel,
    record: &'a RecordSettings,
    log: &'a LogSettings,
}

impl RowKey {
    /// What its slider shows, from the settings.
    fn slider(self, shown: Shown) -> Option<(f32, String)> {
        match self {
            RowKey::Activity(k) => slider_shown(&ROWS, k, shown.activity),
            RowKey::Panel(k) => slider_shown(&PANEL_ROWS, k, shown.panel),
            RowKey::Record(k) => slider_shown(&RECORD_ROWS, k, shown.record),
            RowKey::Log(k) => slider_shown(&LOG_ROWS, k, shown.log),
        }
    }

    /// What its choice shows, from the settings.
    fn flip(self, shown: Shown) -> Option<(bool, &'static str)> {
        match self {
            RowKey::Activity(k) => flip_shown(&ROWS, k, shown.activity),
            RowKey::Panel(k) => flip_shown(&PANEL_ROWS, k, shown.panel),
            RowKey::Record(k) => flip_shown(&RECORD_ROWS, k, shown.record),
            RowKey::Log(k) => flip_shown(&LOG_ROWS, k, shown.log),
        }
    }
}

/// The other clock.
fn other_clock(clock: Clock) -> Clock {
    match clock {
        Clock::Wall => Clock::Firings,
        Clock::Firings => Clock::Wall,
    }
}

impl<S> Slider<S> {
    /// Where along the track, 0 to 1, `value` sits, clamped to the track.
    fn share(&self, value: f32) -> f32 {
        let value = value.clamp(self.min, self.max);
        let share = if self.log {
            (value / self.min).ln() / (self.max / self.min).ln()
        } else {
            (value - self.min) / (self.max - self.min)
        };
        if share.is_finite() {
            share.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The value a point `share` of the way along the track stands for,
    /// snapped: to a twentieth on a linear track, to two significant
    /// figures on a logarithmic one.
    fn value(&self, share: f32) -> f32 {
        let share = share.clamp(0.0, 1.0);
        let value = if self.log {
            round_figures(self.min * (self.max / self.min).powf(share))
        } else {
            ((self.min + share * (self.max - self.min)) * 20.0).round() / 20.0
        };
        value.clamp(self.min, self.max)
    }

    /// What the value beside the track says: `0.3 s`, `50 firings`, `0.25`.
    fn text(&self, value: f32) -> String {
        let number = number_text(value);
        if self.unit.is_empty() {
            number
        } else {
            format!("{number} {}", self.unit)
        }
    }
}

/// `value` to two significant figures.
fn round_figures(value: f32) -> f32 {
    if value <= 0.0 || !value.is_finite() {
        return value;
    }
    let scale = 10f32.powi(1 - value.log10().floor() as i32);
    (value * scale).round() / scale
}

/// A number as the window shows it: at most two decimals, none trailing.
fn number_text(value: f32) -> String {
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    text.to_string()
}

/// The window's root, the first child of the thumbnail stack.
#[derive(Component, Debug)]
pub(crate) struct ActivityWindowRoot;

/// The node under the window's title that holds the rows and scrolls them.
#[derive(Component, Debug)]
pub(crate) struct SettingRows;

/// A slider's track, by its row.
#[derive(Component, Debug, Clone, Copy)]
struct SettingTrack(RowKey);

/// The line along a track.
#[derive(Component, Debug)]
struct SettingRail;

/// A slider's thumb, by its row.
#[derive(Component, Debug, Clone, Copy)]
struct SettingThumb(RowKey);

/// The value beside a slider, by its row.
#[derive(Component, Debug, Clone, Copy)]
struct SettingValue(RowKey);

/// A choice's button, by its row.
#[derive(Component, Debug, Clone, Copy)]
pub(crate) struct SettingFlip(RowKey);

/// The text on a choice's button, by its row.
#[derive(Component, Debug, Clone, Copy)]
struct SettingFlipText(RowKey);

/// The Save record button.
#[derive(Component, Debug)]
struct SaveButton;

/// The note beside the Save record button: where the record went, or why
/// it did not, for a few seconds.
#[derive(Component, Debug)]
struct SaveNote;

/// The line saying what the histories hold under their budget
/// ([`histories_use`]).
#[derive(Component, Debug)]
struct HistoriesUse;

/// The line saying what the viewer's log holds under its size
/// ([`log_use`]).
#[derive(Component, Debug)]
struct LogUse;

/// The window's resource and systems: the controls set the settings before
/// the activity ticks, and the window shows them once everything else has
/// moved.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<ActivityWindow>()
        .init_resource::<RecordSettings>()
        .init_resource::<LogSettings>()
        .init_resource::<ViewerLog>()
        .init_resource::<LastSave>()
        .add_message::<SaveRecord>()
        .add_message::<MouseWheel>()
        .add_systems(
            Update,
            (
                (drag_sliders, press_flips, press_save).before(crate::thumbnail::ThumbnailSystems),
                (
                    show_window,
                    show_settings,
                    show_save,
                    show_use,
                    show_log_use,
                )
                    .after(crate::thumbnail::ThumbnailSystems),
                scroll_window,
            ),
        );
}

/// Spawns the window, hidden, as a child of the stack being built: a
/// title, then, in a node that scrolls them, a row per field, showing
/// `settings`, `record` and `panel`, the note, and the Save record button.
pub(crate) fn spawn_window(
    stack: &mut ChildSpawnerCommands,
    palette: &Palette,
    settings: &ActivitySettings,
    record: &RecordSettings,
    panel: &ThumbnailPanel,
    log: &LogSettings,
) {
    let text = |words: String| {
        (
            Text::new(words),
            TextFont::from_font_size(FONT_SIZE),
            TextLayout {
                linebreak: LineBreak::NoWrap,
                ..default()
            },
            TextColor(palette.text),
            Paint::Text,
        )
    };
    stack
        .spawn((
            ActivityWindowRoot,
            Node {
                display: Display::None,
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(3.0),
                padding: UiRect::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            // So that the pointer over the window is known to be over UI,
            // and no click falls through it.
            Interaction::None,
            FocusPolicy::Block,
            // Over the log window, whose settings are among the rows, where
            // the two meet.
            GlobalZIndex(9),
            ZIndex(2),
            Name::new("petritype activity settings"),
        ))
        .with_children(|window| {
            window.spawn(text("Activity settings".to_string()));
            window
                .spawn((
                    SettingRows,
                    Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: Val::Px(3.0),
                        min_height: Val::Px(0.0),
                        overflow: Overflow::scroll_y(),
                        ..default()
                    },
                    ScrollPosition::default(),
                    Name::new("petritype activity settings rows"),
                ))
                .with_children(|rows| {
                    let shown = Shown {
                        activity: settings,
                        panel,
                        record,
                        log,
                    };
                    spawn_rows(rows, palette, shown);
                });
        });
}

/// Spawns the rows of the window being built, showing `shown`: a row per
/// field, the panel's rows after [`PANEL_AFTER`], the note after the events
/// kept, and the Save record button with its note.
fn spawn_rows(window: &mut ChildSpawnerCommands, palette: &Palette, shown: Shown) {
    let text = |words: String| {
        (
            Text::new(words),
            TextFont::from_font_size(FONT_SIZE),
            TextLayout {
                linebreak: LineBreak::NoWrap,
                ..default()
            },
            TextColor(palette.text),
            Paint::Text,
        )
    };
    let keys = (0..ROWS.len())
        .map(RowKey::Activity)
        .chain((0..RECORD_ROWS.len()).map(RowKey::Record));
    for key in keys {
        spawn_row(window, palette, key, shown);
        if key == PANEL_AFTER {
            for k in 0..PANEL_ROWS.len() {
                spawn_row(window, palette, RowKey::Panel(k), shown);
            }
        }
        if key == CLEARS_AFTER {
            window.spawn(text(CLEARS_NOTE.to_string()));
        }
    }
    // A page has no file to save to, so there the button is not offered.
    if cfg!(not(target_arch = "wasm32")) {
        window
            .spawn(Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0),
                min_height: Val::Px(TRACK_HEIGHT),
                ..default()
            })
            .with_children(|line| {
                line.spawn((
                    Button,
                    SaveButton,
                    Node {
                        padding: UiRect::axes(Val::Px(8.0), Val::Px(2.0)),
                        ..default()
                    },
                    BackgroundColor(palette.button_idle),
                    Name::new("petritype save record"),
                ))
                .with_children(|button| {
                    button.spawn((
                        Text::new("Save record"),
                        TextFont::from_font_size(FONT_SIZE),
                        TextLayout {
                            linebreak: LineBreak::NoWrap,
                            ..default()
                        },
                        TextColor(palette.button_text),
                        Paint::ButtonText,
                    ));
                });
                line.spawn((SaveNote, text(String::new())));
            });
    }
    window.spawn((HistoriesUse, text(String::new())));
    for k in 0..LOG_ROWS.len() {
        spawn_row(window, palette, RowKey::Log(k), shown);
    }
    window.spawn((LogUse, text(String::new())));
}

/// Keeps the line of what the viewer's log holds under its size.
fn show_log_use(
    log: Res<ViewerLog>,
    settings: Res<LogSettings>,
    mut lines: Query<&mut Text, With<LogUse>>,
) {
    if !log.is_changed() && !settings.is_changed() {
        return;
    }
    let wanted = log_use(&log, &settings);
    for mut text in &mut lines {
        if text.0 != wanted {
            text.0.clone_from(&wanted);
        }
    }
}

/// Keeps the line of what the histories hold under their budget.
fn show_use(
    histories: Option<Res<Histories>>,
    record: Option<Res<RecordSettings>>,
    mut lines: Query<&mut Text, With<HistoriesUse>>,
) {
    let (Some(histories), Some(record)) = (histories, record) else {
        return;
    };
    let wanted = histories_use(&histories, &record);
    for mut text in &mut lines {
        if text.0 != wanted {
            text.0.clone_from(&wanted);
        }
    }
}

/// Spawns the row `key` stands for, showing `shown`: a slider's name,
/// track and value, or a choice's button. Each row is at least a track's
/// height.
fn spawn_row(window: &mut ChildSpawnerCommands, palette: &Palette, key: RowKey, shown: Shown) {
    let text = |words: String| {
        (
            Text::new(words),
            TextFont::from_font_size(FONT_SIZE),
            TextLayout {
                linebreak: LineBreak::NoWrap,
                ..default()
            },
            TextColor(palette.text),
            Paint::Text,
        )
    };
    let name = match key {
        RowKey::Activity(k) => match ROWS[k] {
            Row::Slider(slider) => Some(slider.name),
            Row::Flip(_) => None,
        },
        RowKey::Panel(k) => match PANEL_ROWS[k] {
            Row::Slider(slider) => Some(slider.name),
            Row::Flip(_) => None,
        },
        RowKey::Record(k) => match RECORD_ROWS[k] {
            Row::Slider(slider) => Some(slider.name),
            Row::Flip(_) => None,
        },
        RowKey::Log(k) => match LOG_ROWS[k] {
            Row::Slider(slider) => Some(slider.name),
            Row::Flip(_) => None,
        },
    };
    window
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(6.0),
            min_height: Val::Px(TRACK_HEIGHT),
            ..default()
        })
        .with_children(|line| {
            if let (Some(name), Some((share, value))) = (name, key.slider(shown)) {
                line.spawn((
                    text(name.to_string()),
                    Node {
                        width: Val::Px(NAME_WIDTH),
                        ..default()
                    },
                ));
                line.spawn((
                    SettingTrack(key),
                    Node {
                        width: Val::Px(TRACK_WIDTH),
                        height: Val::Px(TRACK_HEIGHT),
                        align_items: AlignItems::Center,
                        ..default()
                    },
                    Interaction::None,
                    RelativeCursorPosition::default(),
                    FocusPolicy::Block,
                    Name::new(format!("petritype setting {name}")),
                ))
                .with_children(|track| {
                    track.spawn((
                        SettingRail,
                        Node {
                            width: Val::Percent(100.0),
                            height: Val::Px(3.0),
                            ..default()
                        },
                        BackgroundColor(palette.button_idle),
                    ));
                    track.spawn((
                        SettingThumb(key),
                        Node {
                            position_type: PositionType::Absolute,
                            top: Val::Px((TRACK_HEIGHT - THUMB) / 2.0),
                            left: Val::Percent(100.0 * share),
                            margin: UiRect::left(Val::Px(-THUMB / 2.0)),
                            width: Val::Px(THUMB),
                            height: Val::Px(THUMB),
                            border_radius: BorderRadius::MAX,
                            ..default()
                        },
                        BackgroundColor(palette.button_active),
                    ));
                });
                line.spawn((
                    SettingValue(key),
                    text(value),
                    Node {
                        width: Val::Px(VALUE_WIDTH),
                        ..default()
                    },
                ));
            } else if let Some((on, words)) = key.flip(shown) {
                line.spawn((
                    Button,
                    SettingFlip(key),
                    Node {
                        padding: UiRect::axes(Val::Px(8.0), Val::Px(2.0)),
                        ..default()
                    },
                    BackgroundColor(if on {
                        palette.button_active
                    } else {
                        palette.button_idle
                    }),
                ))
                .with_children(|button| {
                    button.spawn((
                        SettingFlipText(key),
                        Text::new(words),
                        TextFont::from_font_size(FONT_SIZE),
                        TextLayout {
                            linebreak: LineBreak::NoWrap,
                            ..default()
                        },
                        TextColor(palette.button_text),
                        Paint::ButtonText,
                    ));
                });
            }
        });
}

/// The value a press `share` of the way along the slider of `rows` at `k`
/// asks for, and the slider, when it is one.
fn slid<S>(rows: &[Row<S>], k: usize, share: f32) -> Option<(Slider<S>, f32)> {
    match rows.get(k)? {
        Row::Slider(slider) => Some((*slider, slider.value(share))),
        Row::Flip(_) => None,
    }
}

/// While a track is pressed, its number follows the pointer along it: a
/// click sets it, and a drag moves it.
fn drag_sliders(
    tracks: Query<(&Interaction, &RelativeCursorPosition, &SettingTrack)>,
    mut activities: Option<ResMut<Activities>>,
    mut panel: Option<ResMut<ThumbnailPanel>>,
    mut record: Option<ResMut<RecordSettings>>,
    mut log: ResMut<LogSettings>,
) {
    for (interaction, cursor, &SettingTrack(key)) in &tracks {
        if *interaction != Interaction::Pressed {
            continue;
        }
        // From the left end, 0, to the right, 1: Bevy measures it from the
        // node's centre.
        let Some(at) = cursor.normalized.map(|at| at.x + 0.5) else {
            continue;
        };
        match key {
            RowKey::Activity(k) => {
                if let (Some(activities), Some((slider, wanted))) =
                    (activities.as_mut(), slid(&ROWS, k, at))
                    && (slider.get)(activities.settings()) != wanted
                {
                    (slider.set)(activities.settings_mut(), wanted);
                }
            }
            RowKey::Panel(k) => {
                if let (Some(panel), Some((slider, wanted))) =
                    (panel.as_mut(), slid(&PANEL_ROWS, k, at))
                    && (slider.get)(panel) != wanted
                {
                    (slider.set)(panel, wanted);
                }
            }
            RowKey::Record(k) => {
                if let (Some(record), Some((slider, wanted))) =
                    (record.as_mut(), slid(&RECORD_ROWS, k, at))
                    && (slider.get)(record) != wanted
                {
                    (slider.set)(record, wanted);
                }
            }
            RowKey::Log(k) => {
                if let Some((slider, wanted)) = slid(&LOG_ROWS, k, at)
                    && (slider.get)(&log) != wanted
                {
                    (slider.set)(&mut log, wanted);
                }
            }
        }
    }
}

/// A press on a choice's button flips it.
fn press_flips(
    buttons: Query<(&Interaction, &SettingFlip), Changed<Interaction>>,
    mut activities: Option<ResMut<Activities>>,
    mut panel: Option<ResMut<ThumbnailPanel>>,
    mut record: Option<ResMut<RecordSettings>>,
    mut log: ResMut<LogSettings>,
) {
    for (interaction, &SettingFlip(key)) in &buttons {
        if *interaction != Interaction::Pressed {
            continue;
        }
        match key {
            RowKey::Activity(k) => {
                if let (Some(activities), Row::Flip(flip)) = (activities.as_mut(), ROWS[k]) {
                    (flip.flip)(activities.settings_mut());
                }
            }
            RowKey::Panel(k) => {
                if let (Some(panel), Row::Flip(flip)) = (panel.as_mut(), PANEL_ROWS[k]) {
                    (flip.flip)(panel);
                }
            }
            RowKey::Record(k) => {
                if let (Some(record), Row::Flip(flip)) = (record.as_mut(), RECORD_ROWS[k]) {
                    (flip.flip)(record);
                }
            }
            RowKey::Log(k) => {
                if let Row::Flip(flip) = LOG_ROWS[k] {
                    (flip.flip)(&mut log);
                }
            }
        }
    }
}

/// A press on Save record asks for the canvas's record to be saved.
fn press_save(
    buttons: Query<&Interaction, (Changed<Interaction>, With<SaveButton>)>,
    mut save: MessageWriter<SaveRecord>,
) {
    for interaction in &buttons {
        if *interaction == Interaction::Pressed {
            save.write(SaveRecord);
        }
    }
}

/// Whether the note beside the Save record button shows at `now`: for
/// [`SAVE_NOTE`] after a save.
pub(crate) fn save_note_showing(last: &LastSave, now: Duration) -> bool {
    last.outcome().is_some() && now.saturating_sub(last.at()) < SAVE_NOTE
}

/// The Save record button in the theme's colours, and its note: the file
/// the last save wrote, or why it wrote none, for [`SAVE_NOTE`] after it.
#[allow(clippy::type_complexity)]
fn show_save(
    last: Option<Res<LastSave>>,
    time: Res<Time>,
    theme: Res<Theme>,
    mut buttons: Query<(&Interaction, &mut BackgroundColor), With<SaveButton>>,
    mut notes: Query<&mut Text, With<SaveNote>>,
) {
    let palette = theme.palette();
    for (interaction, mut colour) in &mut buttons {
        let wanted = match interaction {
            Interaction::Pressed => palette.button_active,
            Interaction::Hovered => palette.button_hover,
            Interaction::None => palette.button_idle,
        };
        if colour.0 != wanted {
            colour.0 = wanted;
        }
    }
    let note = last
        .as_deref()
        .filter(|last| save_note_showing(last, time.elapsed()))
        .and_then(LastSave::outcome)
        .map(|outcome| match outcome {
            Ok(path) => format!("saved {}", path.display()),
            Err(why) => format!("not saved: {why}"),
        })
        .unwrap_or_default();
    for mut text in &mut notes {
        if text.0 != note {
            text.0.clone_from(&note);
        }
    }
}

/// The wheel scrolls the window's rows while the pointer is over the
/// window: its root or anything in it, a slider or a button, as Bevy UI's
/// `Interaction` on each says. The wheel's messages are read every frame,
/// as the inspector reads them.
fn scroll_window(
    mut wheel: MessageReader<MouseWheel>,
    hovered: Query<(Entity, &Interaction)>,
    parents: Query<&ChildOf>,
    windows: Query<(), With<ActivityWindowRoot>>,
    mut rows: Query<(&mut ScrollPosition, &ComputedNode), With<SettingRows>>,
) {
    // Asked only when the wheel moved.
    let over = || {
        hovered
            .iter()
            .filter(|(_, interaction)| **interaction != Interaction::None)
            .any(|(entity, _)| {
                std::iter::successors(Some(entity), |e| parents.get(*e).ok().map(ChildOf::parent))
                    .any(|e| windows.contains(e))
            })
    };
    scroll_with_wheel(&mut wheel, rows.iter_mut().filter(|_| over()));
}

/// Shows or hides the window to match [`ActivityWindow::open`].
fn show_window(window: Res<ActivityWindow>, mut root: Query<&mut Node, With<ActivityWindowRoot>>) {
    let wanted = if window.open {
        Display::Flex
    } else {
        Display::None
    };
    for mut node in &mut root {
        if node.display != wanted {
            node.display = wanted;
        }
    }
}

/// Puts every thumb, value and button where the settings say, in the
/// theme's colours: a button lit while on, and under the pointer.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn show_settings(
    activities: Option<Res<Activities>>,
    panel: Option<Res<ThumbnailPanel>>,
    record: Option<Res<RecordSettings>>,
    log: Res<LogSettings>,
    theme: Res<Theme>,
    mut thumbs: Query<(&SettingThumb, &mut Node, &mut BackgroundColor)>,
    mut rails: Query<&mut BackgroundColor, (With<SettingRail>, Without<SettingThumb>)>,
    mut values: Query<(&SettingValue, &mut Text), Without<SettingFlipText>>,
    mut flips: Query<
        (&SettingFlip, &Interaction, &mut BackgroundColor),
        (Without<SettingThumb>, Without<SettingRail>),
    >,
    mut flip_texts: Query<(&SettingFlipText, &mut Text), Without<SettingValue>>,
) {
    let fallback = ActivitySettings::default();
    let settings = activities
        .as_deref()
        .map_or(&fallback, Activities::settings);
    let record_fallback = RecordSettings::default();
    let record = record.as_deref().unwrap_or(&record_fallback);
    let panel_fallback = ThumbnailPanel::default();
    let panel = panel.as_deref().unwrap_or(&panel_fallback);
    let shown = Shown {
        activity: settings,
        panel,
        record,
        log: &log,
    };
    let palette = theme.palette();
    for (&SettingThumb(key), mut node, mut colour) in &mut thumbs {
        if let Some((share, _)) = key.slider(shown) {
            let left = Val::Percent(100.0 * share);
            if node.left != left {
                node.left = left;
            }
        }
        if colour.0 != palette.button_active {
            colour.0 = palette.button_active;
        }
    }
    for mut colour in &mut rails {
        if colour.0 != palette.button_idle {
            colour.0 = palette.button_idle;
        }
    }
    for (&SettingValue(key), mut text) in &mut values {
        if let Some((_, wanted)) = key.slider(shown)
            && text.0 != wanted
        {
            text.0 = wanted;
        }
    }
    for (&SettingFlip(key), interaction, mut colour) in &mut flips {
        let Some((on, _)) = key.flip(shown) else {
            continue;
        };
        let wanted = match interaction {
            Interaction::Pressed => palette.button_active,
            _ if on => palette.button_active,
            Interaction::Hovered => palette.button_hover,
            Interaction::None => palette.button_idle,
        };
        if colour.0 != wanted {
            colour.0 = wanted;
        }
    }
    for (&SettingFlipText(key), mut text) in &mut flip_texts {
        if let Some((_, wanted)) = key.flip(shown)
            && text.0 != wanted
        {
            text.0 = wanted.to_string();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slider(k: usize) -> Slider<ActivitySettings> {
        match ROWS[k] {
            Row::Slider(slider) => slider,
            Row::Flip(_) => panic!("row {k} is a choice"),
        }
    }

    #[test]
    fn every_field_has_a_row_and_each_row_moves_its_field() {
        let defaults = ActivitySettings::default();
        for (k, row) in ROWS.iter().enumerate() {
            let mut moved = defaults.clone();
            match row {
                Row::Slider(slider) => {
                    let now = (slider.get)(&moved);
                    let other = if slider.share(now) < 0.5 {
                        slider.max
                    } else {
                        slider.min
                    };
                    (slider.set)(&mut moved, other);
                    assert_eq!((slider.get)(&moved), other, "row {k}");
                }
                Row::Flip(flip) => {
                    let was = (flip.get)(&moved);
                    (flip.flip)(&mut moved);
                    assert_ne!((flip.get)(&moved), was, "row {k}");
                    (flip.flip)(&mut moved);
                    assert_eq!((flip.get)(&moved), was, "row {k} flips back");
                    (flip.flip)(&mut moved);
                }
            }
            assert_ne!(moved, defaults, "row {k} changes the settings");
        }
        // Each field has its own row: moving every row once changes every
        // field. Each layer's two half-lives, the dim's on-off and its
        // half-life are rows of their own.
        let mut all = defaults.clone();
        for row in &ROWS {
            match row {
                Row::Slider(slider) => {
                    let now = (slider.get)(&all);
                    let other = if slider.share(now) < 0.5 {
                        slider.max
                    } else {
                        slider.min
                    };
                    (slider.set)(&mut all, other);
                }
                Row::Flip(flip) => (flip.flip)(&mut all),
            }
        }
        let d = &defaults;
        assert_ne!(all.pulse.jump, d.pulse.jump);
        assert_ne!(all.pulse.clock, d.pulse.clock);
        assert_ne!(all.pulse.half_life_secs, d.pulse.half_life_secs);
        assert_ne!(all.pulse.half_life_firings, d.pulse.half_life_firings);
        assert_ne!(all.ember.jump, d.ember.jump);
        assert_ne!(all.ember.clock, d.ember.clock);
        assert_ne!(all.ember.half_life_secs, d.ember.half_life_secs);
        assert_ne!(all.ember.half_life_firings, d.ember.half_life_firings);
        assert_ne!(all.landing_hit, d.landing_hit);
        assert_ne!(all.stale_floor, d.stale_floor);
        assert_ne!(all.glow, d.glow);
        assert_ne!(all.count_curve, d.count_curve);
        assert_ne!(all.half_count, d.half_count);
        assert_ne!(all.count_cap, d.count_cap);
        assert_ne!(all.flow_gain, d.flow_gain);
        assert_ne!(all.hue, d.hue);
        assert_ne!(all.decay_in_drawing, d.decay_in_drawing);
        // The dim was flipped off and then its half-life slid, which turns
        // it on again at the slid value.
        assert_ne!(all.stale_half_life_secs, d.stale_half_life_secs);
    }

    /// Moves `row` of `settings` once: a slider to the far end from where
    /// it sits, a choice flipped.
    fn move_row<S>(row: &Row<S>, settings: &mut S) {
        match row {
            Row::Slider(slider) => {
                let now = (slider.get)(settings);
                let other = if slider.share(now) < 0.5 {
                    slider.max
                } else {
                    slider.min
                };
                (slider.set)(settings, other);
                assert!(
                    ((slider.get)(settings) - other).abs() <= other * 1e-6,
                    "{} reads back what was set",
                    slider.name
                );
            }
            Row::Flip(flip) => (flip.flip)(settings),
        }
    }

    #[test]
    fn every_record_field_but_the_directory_has_a_row_and_each_row_moves_its_field() {
        let defaults = RecordSettings::default();
        for (k, row) in RECORD_ROWS.iter().enumerate() {
            let mut moved = defaults.clone();
            move_row(row, &mut moved);
            assert_ne!(moved, defaults, "record row {k} changes the settings");
            assert_eq!(moved.directory, defaults.directory, "the app sets that");
        }
        let mut all = defaults.clone();
        for row in &RECORD_ROWS {
            move_row(row, &mut all);
        }
        assert_ne!(all.on, defaults.on);
        assert_ne!(all.bin, defaults.bin);
        assert_ne!(all.length, defaults.length);
        assert_ne!(all.events, defaults.events);
        assert_ne!(all.replay_speed, defaults.replay_speed);
        assert_ne!(all.dwell, defaults.dwell);
        assert_ne!(all.drawing, defaults.drawing);
        assert_ne!(all.motion, defaults.motion);
        // The ends the brief gives each slider.
        let ends = |k: usize| match RECORD_ROWS[k] {
            Row::Slider(slider) => (slider.name, slider.min, slider.max, slider.log),
            Row::Flip(_) => panic!("record row {k} is a choice"),
        };
        assert_eq!(ends(1), ("record bin", 0.01, 10.0, true));
        assert_eq!(ends(2), ("record length", 10.0, 3600.0, true));
        assert_eq!(ends(3), ("events kept", 1000.0, 1_000_000.0, true));
        assert_eq!(ends(4), ("replay speed", 0.1, 100.0, true));
        assert_eq!(ends(5), ("event step", 0.05, 5.0, true));
        assert_eq!(
            CLEARS_AFTER,
            RowKey::Record(3),
            "the note follows the events kept"
        );
        let record = RecordSettings::default();
        let (activity, panel) = (ActivitySettings::default(), ThumbnailPanel::default());
        let log = LogSettings::default();
        let shown = Shown {
            activity: &activity,
            panel: &panel,
            record: &record,
            log: &log,
        };
        assert_eq!(
            RowKey::Record(1).slider(shown).map(|s| s.1),
            Some("0.1 s".to_owned())
        );
        assert_eq!(RowKey::Record(0).flip(shown), Some((true, "Record")));
        assert_eq!(
            RowKey::Record(6).flip(shown),
            Some((true, "Drawing follows history")),
            "under the history's rows, on by default"
        );
        assert_eq!(
            RowKey::Record(7).flip(shown),
            Some((true, "Replay moves tokens")),
            "under the drawing's row, on by default"
        );
        assert_eq!(record.bin_limit(), 6000, "ten minutes of 100 ms bins");
        assert_eq!(
            RowKey::Record(3).slider(shown).map(|s| s.1),
            Some("100000".to_owned())
        );
        assert_eq!(
            RowKey::Record(5).slider(shown).map(|s| s.1),
            Some("0.3 s".to_owned())
        );
    }

    /// Each kind of line of the viewer's log, and its size, has a row, and a
    /// line under them says how much it holds: 2 MB unless set, 50 at most
    /// by the slider.
    #[test]
    fn every_setting_of_the_log_has_a_row_and_each_row_moves_its_field() {
        let defaults = LogSettings::default();
        let mut all = defaults.clone();
        for (k, row) in LOG_ROWS.iter().enumerate() {
            let mut moved = defaults.clone();
            move_row(row, &mut moved);
            assert_ne!(moved, defaults, "log row {k} changes the settings");
            move_row(row, &mut all);
        }
        assert_eq!(
            (all.refusals, all.connection, all.warnings, all.max_bytes),
            (false, false, false, 50_000_000)
        );
        let (activity, panel) = (ActivitySettings::default(), ThumbnailPanel::default());
        let record = RecordSettings::default();
        let shown = Shown {
            activity: &activity,
            panel: &panel,
            record: &record,
            log: &defaults,
        };
        assert_eq!(RowKey::Log(0).flip(shown), Some((true, "Log refusals")));
        assert_eq!(
            RowKey::Log(3).slider(shown).map(|s| s.1),
            Some("2 MB".into())
        );
        assert_eq!(
            log_use(&ViewerLog::default(), &defaults),
            "log: 0.0 MB of 2 MB, 0 lines"
        );
    }

    #[test]
    fn thumbnails_for_panes_is_a_viewer_choice_under_the_decay_on_by_default() {
        let defaults = ThumbnailPanel::default();
        assert!(defaults.thumbnails_for_panes, "on by default");
        let mut moved = defaults;
        move_row(&PANEL_ROWS[0], &mut moved);
        assert!(!moved.thumbnails_for_panes, "the row flips it");
        assert_eq!(
            (moved.open, moved.fit),
            (defaults.open, defaults.fit),
            "and nothing else"
        );
        let (activity, record) = (ActivitySettings::default(), RecordSettings::default());
        let log = LogSettings::default();
        let shown = |panel| Shown {
            activity: &activity,
            panel,
            record: &record,
            log: &log,
        };
        assert_eq!(
            RowKey::Panel(0).flip(shown(&defaults)),
            Some((true, "Thumbnails for panes"))
        );
        assert_eq!(
            RowKey::Panel(0).flip(shown(&moved)),
            Some((false, "Thumbnails for panes"))
        );
        assert_eq!(
            PANEL_AFTER.flip(shown(&defaults)),
            Some((true, "Decay in the drawing")),
            "beside the decay in the drawing"
        );
    }

    #[test]
    fn a_track_maps_its_ends_and_snaps() {
        let jump = slider(3);
        assert_eq!(jump.name, "pulse jump");
        assert_eq!(jump.value(0.0), 0.0);
        assert_eq!(jump.value(1.0), 1.0);
        assert_eq!(jump.value(0.51), 0.5, "to a twentieth");
        assert_eq!(jump.share(0.25), 0.25);
        let half_life = slider(5);
        assert_eq!(half_life.unit, "s");
        assert_eq!(half_life.value(0.0), 0.05);
        assert_eq!(half_life.value(1.0), 10.0);
        // Equal distances are equal ratios: the middle is the geometric
        // mean, about 0.71, to two figures.
        assert_eq!(half_life.value(0.5), 0.71);
        assert!((half_life.share(half_life.value(0.3)) - 0.3).abs() < 0.01);
        assert_eq!(half_life.share(100.0), 1.0, "clamped to the track");
        assert_eq!(half_life.text(0.3), "0.3 s");
        assert_eq!(slider(6).text(3.0), "3 firings");
        assert_eq!(slider(15).text(0.25), "0.25");
        assert_eq!(round_figures(1234.0), 1200.0);
        assert_eq!(round_figures(0.0456), 0.046);
    }
}
