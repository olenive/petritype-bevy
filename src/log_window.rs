//! What the viewer has to tell, drawn under the bar: the refusal's line,
//! what the net last refused, and the log window, everything
//! [`ViewerLog`] keeps.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added with the control
//! bar by [`RenderPlugin`](crate::RenderPlugin). Both stand under the bar
//! beside the legend, whose rows stay in reach, and off the panels at the
//! right; the activity settings window, which sets what the log keeps, is
//! drawn over the log window where the two meet.
//!
//! The line is as wide as its words and wrapped where they are longer than
//! the canvas's room, so that every reason is read, with an edge in the
//! colour of a failure. It says what [`ViewerLog::refusal`] says, names
//! from the net and Petri net terms each in their own colour, as the status
//! line does, and hovering it shows the library's own sentence where the
//! line was composed in its place. It stands until the next press of a
//! control that drives the net, or a click on it, which opens the log window
//! on the refusals alone.
//!
//! The window is shown and hidden by `J` ([`LogWindow`]). Its first line has
//! a button for every kind of line and for each alone, *Save log*
//! ([`SaveLog`]) and how much is shown and held; under it are the lines,
//! the newest at the bottom, each its time, its word, its net and its
//! sentence, wrapped rather than cut. The wheel over the window goes to
//! older lines and back. Only the rows in view are drawn ([`Shows::page`]), since
//! a log may hold tens of thousands of lines: the bundled font is
//! monospace, so where a line wraps is known from its characters.

use std::collections::VecDeque;
use std::time::SystemTime;

use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::prelude::*;
use bevy::ui::FocusPolicy;
use bevy::window::PrimaryWindow;

use crate::camera::{CanvasEdges, Edges};
use crate::clock::LaunchTime;
use crate::controls::{BAR_FONT_SIZE, BAR_HEIGHT, Tooltip, TooltipText, draw_pieces, show_tooltip};
use crate::legend::LegendRoot;
use crate::theme::{Paint, Palette, Theme};
use crate::viewer_log::{LogKind, LogLine, LogSettings, SaveLog, ViewerLog};

/// The gap between the legend and what stands beside it.
const GAP: f32 = 8.0;
/// The least room beside the legend the line is wrapped into, in logical
/// pixels: in less it stands over the legend.
const LEAST_WIDTH: f32 = 240.0;
/// The longest refusal the line draws before it is cut, in characters: far
/// past what the libraries say, which name three reasons of a kind.
const LINE_CHARS: usize = 4000;

/// The size of the window's text.
const FONT_SIZE: f32 = 12.0;
/// How wide a character of it is: the bundled font is monospace, three
/// fifths of its size across.
const CHAR_WIDTH: f32 = 0.6 * FONT_SIZE;
/// How high a row of it is.
const ROW_HEIGHT: f32 = 15.0;
/// How far the window's edges stand off what is in it.
const PADDING: f32 = 8.0;
/// The share of the window's height the lines take, and the fewest and the
/// most rows of them.
const HEIGHT_SHARE: f32 = 0.4;
const LEAST_ROWS: usize = 4;
const MOST_ROWS: usize = 60;
/// The fewest characters a row is wrapped at, however narrow the canvas.
const LEAST_CHARS: usize = 24;
/// How many rows a line of the wheel goes through.
const WHEEL_ROWS: f32 = 3.0;
/// What a row that goes on from the one above begins with.
const INDENT: &str = "    ";
/// The longest name of a net a line begins with, in characters.
const NET_CHARS: usize = 48;

/// Whether the log window is shown, and which lines it shows. Hidden at
/// first; `J` shows and hides it, and a click on the refusal's line shows
/// it with the refusals alone.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LogWindow {
    /// Whether the window is shown.
    pub open: bool,
    /// The one kind of line it shows; every kind for `None`.
    pub only: Option<LogKind>,
    /// The row at the top, while the window stands at older lines; `None`
    /// while it follows the newest.
    top: Option<RowAt>,
}

impl LogWindow {
    /// Shows the window at the newest lines, with those of `only` alone, or
    /// with every kind for `None`.
    pub fn show(&mut self, only: Option<LogKind>) {
        *self = LogWindow {
            open: true,
            only,
            top: None,
        };
    }
}

/// A row of the log: a line by its number ([`ViewerLog::line`]), and which
/// of the rows it wraps into.
type RowAt = (u64, usize);

/// The window's root.
#[derive(Component, Debug)]
pub(crate) struct LogRoot;

/// One of the buttons that choose which kind of line the window shows, or
/// all of them.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LogShows(pub(crate) Option<LogKind>);

/// The *Save log* button.
#[derive(Component, Debug)]
pub(crate) struct SaveLogButton;

/// How much the window shows and the log holds, or for a few seconds where
/// a save went.
#[derive(Component, Debug)]
pub(crate) struct LogCount;

/// The node that holds the rows.
#[derive(Component, Debug)]
pub(crate) struct LogRows;

/// A row, from the top: its text is what a line begins with, its time, word
/// and net, and its span the words.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LogRow(usize);

/// What stands under the bar beside the legend, over the canvas: the
/// refusal's line and the log window under it.
#[derive(Component, Debug)]
pub(crate) struct UnderBar;

/// The refusal's line, displayed while there is a refusal to say.
#[derive(Component, Debug)]
pub(crate) struct RefusalLine;

/// The library's own sentence, where the line was composed in its place:
/// what its hover shows.
#[derive(Component, Debug, Default)]
pub(crate) struct RefusalSentence(pub(crate) Option<String>);

/// The words on it.
#[derive(Component, Debug)]
pub(crate) struct RefusalText;

/// The line and the window, and their systems, but for the line's tooltip's, which the bar's own
/// tooltips come before ([`refusal_tip`]).
pub(crate) fn build(app: &mut App) {
    app.init_resource::<LogWindow>()
        .init_resource::<LogShape>()
        .add_message::<MouseWheel>()
        .add_message::<SaveLog>()
        .add_systems(Startup, spawn)
        .add_systems(
            Update,
            (
                press_line,
                press_shows,
                press_save,
                scroll,
                place,
                show_line,
                show_window,
            )
                .chain()
                .after(crate::mirror::MirrorSystems::Refresh),
        );
}

/// Spawns what stands under the bar, nothing of it displayed.
fn spawn(mut commands: Commands, theme: Res<Theme>) {
    let palette = theme.palette();
    commands
        .spawn((
            UnderBar,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(BAR_HEIGHT),
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexStart,
                ..default()
            },
            // Over the history's frame and caption, under what the bar drops
            // down and the key sheet.
            GlobalZIndex(9),
            ZIndex(1),
            // Beside the line the pointer is the canvas's.
            FocusPolicy::Pass,
            Pickable::IGNORE,
            Name::new("petritype under the bar"),
        ))
        .with_children(|under| {
            under
                .spawn((
                    RefusalLine,
                    RefusalSentence::default(),
                    Node {
                        display: Display::None,
                        max_width: Val::Percent(100.0),
                        padding: UiRect::axes(Val::Px(8.0), Val::Px(4.0)),
                        border: UiRect::left(Val::Px(3.0)),
                        ..default()
                    },
                    BackgroundColor(palette.bar),
                    BorderColor::all(edge(&palette)),
                    Interaction::None,
                    FocusPolicy::Block,
                    Name::new("petritype refusal"),
                ))
                .with_children(|line| {
                    line.spawn((
                        RefusalText,
                        Text::new(String::new()),
                        TextFont::from_font_size(BAR_FONT_SIZE),
                        TextColor(palette.text),
                        Paint::Text,
                    ));
                });
            spawn_window(under, &palette);
        });
}

/// A text of the window, on one line.
fn text(words: &str, paint: Paint, palette: &Palette) -> impl Bundle + use<> {
    (
        Text::new(words),
        TextFont::from_font_size(FONT_SIZE),
        TextLayout {
            linebreak: LineBreak::NoWrap,
            ..default()
        },
        TextColor(palette.of(paint)),
        paint,
    )
}

/// Spawns the window, not displayed: its buttons and count, and under them
/// a text for every row it may ever show.
fn spawn_window(under: &mut ChildSpawnerCommands, palette: &Palette) {
    let button = || {
        (
            Button,
            Node {
                padding: UiRect::axes(Val::Px(8.0), Val::Px(2.0)),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(palette.button_idle),
        )
    };
    under
        .spawn((
            LogRoot,
            Node {
                display: Display::None,
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                padding: UiRect::all(Val::Px(PADDING)),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            // So that the pointer over the window is known to be over UI,
            // and no click falls through it.
            Interaction::None,
            FocusPolicy::Block,
            Name::new("petritype log"),
        ))
        .with_children(|window| {
            window
                .spawn(Node {
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(6.0),
                    row_gap: Val::Px(4.0),
                    ..default()
                })
                .with_children(|head| {
                    head.spawn(text("Log (J)", Paint::Text, palette));
                    let kinds = LogKind::ALL.into_iter().map(Some);
                    for only in std::iter::once(None).chain(kinds) {
                        head.spawn((button(), LogShows(only)))
                            .with_children(|button| {
                                button.spawn(text(shows_words(only), Paint::ButtonText, palette));
                            });
                    }
                    // A page has no file to save to, so there the button is
                    // not offered.
                    if cfg!(not(target_arch = "wasm32")) {
                        head.spawn((button(), SaveLogButton))
                            .with_children(|button| {
                                button.spawn(text("Save log", Paint::ButtonText, palette));
                            });
                    }
                    head.spawn((LogCount, text("", Paint::Label, palette)));
                });
            window
                .spawn((
                    LogRows,
                    Node {
                        flex_direction: FlexDirection::Column,
                        overflow: Overflow::clip(),
                        ..default()
                    },
                    Name::new("petritype log lines"),
                ))
                .with_children(|rows| {
                    for at in 0..MOST_ROWS {
                        rows.spawn((
                            LogRow(at),
                            text("", Paint::Label, palette),
                            Node {
                                display: Display::None,
                                height: Val::Px(ROW_HEIGHT),
                                flex_shrink: 0.0,
                                ..default()
                            },
                        ))
                        .with_child((
                            TextSpan::new(""),
                            TextFont::from_font_size(FONT_SIZE),
                            TextColor(palette.text),
                        ));
                    }
                });
        });
}

/// What the button that shows `only` says.
fn shows_words(only: Option<LogKind>) -> &'static str {
    match only {
        None => "All",
        Some(LogKind::Refusal) => "Refusals",
        Some(LogKind::Connection) => "Connection",
        Some(LogKind::Warning) => "Warnings",
    }
}

/// The colour of the line's edge: a failed transition's, opaque.
fn edge(palette: &Palette) -> Color {
    palette.transition_failed.with_alpha(1.0)
}

/// How far what stands under the bar is in from the window's left and right
/// edges, in a window `window` wide: beside the legend, whose right edge is
/// at `legend` while it is displayed, and between the canvas's edges; over
/// the legend where that leaves less than [`LEAST_WIDTH`].
fn room(window: f32, edges: Edges, legend: Option<f32>) -> (f32, f32) {
    let right = edges.right();
    let beside = legend.map_or(edges.left, |legend| legend + GAP);
    let left = if window - right - beside < LEAST_WIDTH {
        edges.left
    } else {
        beside
    };
    (left, right)
}

/// Keeps what stands under the bar beside the legend and off the panels.
fn place(
    edges: CanvasEdges,
    windows: Query<&Window, With<PrimaryWindow>>,
    legend: Query<(&Node, &ComputedNode), With<LegendRoot>>,
    mut under: Query<&mut Node, (With<UnderBar>, Without<LegendRoot>)>,
    mut shape: ResMut<LogShape>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let legend = legend
        .iter()
        .find(|(node, _)| node.display != Display::None)
        .map(|(node, computed)| {
            let left = match node.left {
                Val::Px(left) => left,
                _ => 0.0,
            };
            left + computed.size().x * computed.inverse_scale_factor()
        });
    let (left, right) = room(window.width(), edges.get(), legend);
    let (chars, rows) = fits(window.size(), (left, right));
    shape.set_if_neq(LogShape { chars, rows });
    let (left, right) = (Val::Px(left), Val::Px(right));
    for mut node in &mut under {
        if node.left != left {
            node.left = left;
        }
        if node.right != right {
            node.right = right;
        }
    }
}

/// A click on the line: it goes, and the log window opens on the refusals.
fn press_line(
    lines: Query<&Interaction, (Changed<Interaction>, With<RefusalLine>)>,
    mut log: ResMut<ViewerLog>,
    mut window: ResMut<LogWindow>,
) {
    if lines
        .iter()
        .any(|interaction| *interaction == Interaction::Pressed)
    {
        ViewerLog::clear_refusal(&mut log);
        window.show(Some(LogKind::Refusal));
    }
}

/// A press of a kind's button: the window shows it alone, at the newest.
fn press_shows(
    buttons: Query<(&Interaction, &LogShows), Changed<Interaction>>,
    mut window: ResMut<LogWindow>,
) {
    for (interaction, shows) in &buttons {
        if *interaction == Interaction::Pressed {
            window.show(shows.0);
        }
    }
}

/// A press of *Save log* asks for the log to be saved.
fn press_save(
    buttons: Query<&Interaction, (Changed<Interaction>, With<SaveLogButton>)>,
    mut save: MessageWriter<SaveLog>,
) {
    for interaction in &buttons {
        if *interaction == Interaction::Pressed {
            save.write(SaveLog);
        }
    }
}

/// How many characters across and rows down the window shows its lines in:
/// in a window of the size `window`, between the canvas's edges
/// ([`room`]).
fn fits(window: Vec2, (left, right): (f32, f32)) -> (usize, usize) {
    let across = (window.x - left - right - 2.0 * PADDING) / CHAR_WIDTH;
    let down = window.y * HEIGHT_SHARE / ROW_HEIGHT;
    (
        (across.max(0.0) as usize).max(LEAST_CHARS),
        (down.max(0.0) as usize).clamp(LEAST_ROWS, MOST_ROWS),
    )
}

/// `text` in rows of `chars` characters at most, broken between words where
/// it can be, and at its own line breaks; every row but the first begins
/// with [`INDENT`].
fn wrap(text: &str, chars: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    // Counted in characters, as the font's advance has them.
    let mut len = 0;
    let turn = |rows: &mut Vec<String>, row: &mut String, len: &mut usize| {
        row.truncate(row.trim_end().len());
        rows.push(std::mem::replace(row, INDENT.to_string()));
        *len = INDENT.len();
    };
    for (nth, part) in text.split('\n').enumerate() {
        if nth > 0 {
            turn(&mut rows, &mut row, &mut len);
        }
        for word in part.split_inclusive(' ') {
            let bare = word.trim_end().chars().count();
            let starts = if rows.is_empty() { 0 } else { INDENT.len() };
            if len + bare > chars && len > starts {
                turn(&mut rows, &mut row, &mut len);
            }
            for c in word.chars() {
                // A word longer than a row, broken where the row ends; the
                // space after a word at the row's end stays off it.
                if len >= chars {
                    if c == ' ' {
                        continue;
                    }
                    turn(&mut rows, &mut row, &mut len);
                }
                row.push(c);
                len += 1;
            }
        }
    }
    row.truncate(row.trim_end().len());
    rows.push(row);
    rows
}

/// A row as drawn: what a line begins with, on its first row, and the
/// words.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Drawn {
    lead: String,
    words: String,
}

/// The lines as the window shows them: which, how wide, and what their
/// times are said against.
#[derive(Clone, Copy)]
struct Shows<'a> {
    log: &'a ViewerLog,
    only: Option<LogKind>,
    chars: usize,
    now: SystemTime,
}

impl Shows<'_> {
    /// The line numbered `number`, if it is kept and of the kind shown.
    fn line(&self, number: u64) -> Option<&LogLine> {
        self.log
            .line(number)
            .filter(|line| self.only.is_none_or(|only| only == line.kind()))
    }

    /// The numbers of the lines kept, shown or not.
    fn numbers(&self) -> std::ops::Range<u64> {
        let first = self.log.first();
        first..first + self.log.lines().len() as u64
    }

    /// The rows of one line.
    fn rows(&self, line: &LogLine, reading: Option<LaunchTime>) -> Vec<Drawn> {
        let mut lead = format!("{}  {}  ", line.time_words(self.now, reading), line.word());
        if let Some(net) = line.net() {
            lead.push_str(&crate::controls::truncate(net, NET_CHARS));
            lead.push_str("  ");
        }
        let whole = format!("{lead}{}", line.text());
        wrap(&whole, self.chars)
            .into_iter()
            .enumerate()
            .map(|(at, row)| match row.strip_prefix(lead.as_str()) {
                Some(words) if at == 0 => Drawn {
                    lead: lead.clone(),
                    words: words.to_string(),
                },
                _ => Drawn {
                    lead: String::new(),
                    words: row,
                },
            })
            .collect()
    }

    /// Every row of the lines shown from `from` on, the oldest first.
    fn onward(&self, from: RowAt) -> impl Iterator<Item = (RowAt, Drawn)> + '_ {
        let reading = self.log.reading();
        let numbers = self.numbers();
        (from.0.max(numbers.start)..numbers.end)
            .filter_map(move |number| Some((number, self.line(number)?)))
            .flat_map(move |(number, line)| {
                self.rows(line, reading)
                    .into_iter()
                    .enumerate()
                    .map(move |(at, row)| ((number, at), row))
            })
            .skip_while(move |(at, _)| *at < from)
    }

    /// Every row of the lines shown before `before`, or of them all, the
    /// newest first.
    fn backward(&self, before: Option<RowAt>) -> impl Iterator<Item = (RowAt, Drawn)> + '_ {
        let reading = self.log.reading();
        let numbers = self.numbers();
        let end = before.map_or(numbers.end, |(number, _)| (number + 1).min(numbers.end));
        (numbers.start..end)
            .rev()
            .filter_map(move |number| Some((number, self.line(number)?)))
            .flat_map(move |(number, line)| {
                self.rows(line, reading)
                    .into_iter()
                    .enumerate()
                    .rev()
                    .map(move |(at, row)| ((number, at), row))
            })
            .skip_while(move |(at, _)| before.is_some_and(|before| *at >= before))
    }

    /// The `rows` rows in view, with where the first stands: those from
    /// `top` on, or the newest for `None`, and where there are too few after
    /// `top` to fill the window.
    fn page(&self, top: Option<RowAt>, rows: usize) -> VecDeque<(RowAt, Drawn)> {
        if let Some(top) = top {
            let from: VecDeque<_> = self.onward(top).take(rows).collect();
            if from.len() == rows {
                return from;
            }
        }
        let mut newest = VecDeque::new();
        for row in self.backward(None).take(rows) {
            newest.push_front(row);
        }
        newest
    }

    /// Where the top row stands once the window, `rows` rows high with `top`
    /// at its top, has gone `older` rows back, or on where that is less than
    /// none: `None` at the newest.
    fn moved(&self, top: Option<RowAt>, rows: usize, older: i64) -> Option<RowAt> {
        let (at, _) = self.page(top, rows).front().cloned()?;
        let by = usize::try_from(older.unsigned_abs()).unwrap_or(usize::MAX);
        let to = if older > 0 {
            let back = self.backward(Some(at)).take(by).last();
            back.map_or(at, |(to, _)| to)
        } else {
            self.onward(at).nth(by)?.0
        };
        // Within a page of the newest, the window follows it.
        (self.onward(to).nth(rows).is_some()).then_some(to)
    }
}

/// The wheel over the window goes to older lines, or back to newer ones,
/// whatever in it the pointer is over. The wheel's messages are read every
/// frame, as the inspector reads them.
#[allow(clippy::too_many_arguments)]
fn scroll(
    mut wheel: MessageReader<MouseWheel>,
    hovered: Query<(Entity, &Interaction)>,
    parents: Query<&ChildOf>,
    roots: Query<(), With<LogRoot>>,
    log: Res<ViewerLog>,
    mut window: ResMut<LogWindow>,
    shape: Res<LogShape>,
    mut part: Local<f32>,
) {
    let delta: f32 = wheel
        .read()
        .map(|e| match e.unit {
            MouseScrollUnit::Line => e.y * WHEEL_ROWS,
            MouseScrollUnit::Pixel => e.y / ROW_HEIGHT,
        })
        .sum();
    if delta == 0.0 || !window.open {
        return;
    }
    let over = hovered
        .iter()
        .filter(|(_, interaction)| **interaction != Interaction::None)
        .any(|(entity, _)| {
            std::iter::successors(Some(entity), |e| parents.get(*e).ok().map(ChildOf::parent))
                .any(|e| roots.contains(e))
        });
    if !over {
        return;
    }
    // Part of a row, as a trackpad sends, waits for the rest of it.
    *part += delta;
    let rows = part.trunc();
    *part -= rows;
    if rows == 0.0 {
        return;
    }
    let shows = Shows {
        log: &log,
        only: window.only,
        chars: shape.chars,
        now: crate::clock::now(),
    };
    let top = shows.moved(window.top, shape.rows, rows as i64);
    if window.top != top {
        window.top = top;
    }
}

/// How many characters across and rows down the window's lines have.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LogShape {
    chars: usize,
    rows: usize,
}

impl Default for LogShape {
    fn default() -> Self {
        LogShape {
            chars: LEAST_CHARS,
            rows: LEAST_ROWS,
        }
    }
}

/// What the window's count says: how many of the lines are shown, how much
/// the log holds of its size, and how many newer lines are out of view.
fn count_words(shows: Shows, settings: &LogSettings, newer: usize) -> String {
    let all = shows.log.lines().len();
    let of_kind = match shows.only {
        None => String::new(),
        Some(only) => {
            let some = shows.log.lines().filter(|line| line.kind() == only).count();
            format!("{some} of ")
        }
    };
    let held = crate::activity_window::log_use(shows.log, settings);
    let held = held.strip_prefix("log: ").unwrap_or(&held);
    let size = held.split(',').next().unwrap_or(held);
    let mut words = format!(
        "{of_kind}{all} {}, {size}",
        if all == 1 { "line" } else { "lines" }
    );
    if newer > 0 {
        words.push_str(&format!(", {newer} newer below"));
    }
    words
}

/// What the window says where it has no line to show.
fn nothing_words(only: Option<LogKind>, settings: &LogSettings) -> &'static str {
    match only {
        Some(kind) if !settings.keeps(kind) => "not logged: the activity settings (G) turn it on",
        None => "nothing logged yet",
        Some(LogKind::Refusal) => "nothing refused yet",
        Some(LogKind::Connection) => "nothing of a connection yet",
        Some(LogKind::Warning) => "no warning yet",
    }
}

/// Shows or hides the window, and while it is shown keeps its buttons, its
/// count and its rows. The rows are worked out again only when the lines,
/// what is shown of them, the window's size or the theme changed.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn show_window(
    window: Res<LogWindow>,
    (log, settings): (Res<ViewerLog>, Res<LogSettings>),
    shape: Res<LogShape>,
    theme: Res<Theme>,
    time: Res<Time>,
    mut roots: Query<&mut Node, (With<LogRoot>, Without<LogRow>)>,
    mut buttons: Query<
        (&Interaction, &mut BackgroundColor, Option<&LogShows>),
        Or<(With<LogShows>, With<SaveLogButton>)>,
    >,
    mut counts: Query<&mut Text, (With<LogCount>, Without<LogRow>)>,
    mut rows: Query<(&LogRow, &mut Node, &mut Text, &Children), Without<LogRoot>>,
    mut spans: Query<(&mut TextSpan, &mut TextColor)>,
    mut drawn: Local<Option<(u64, LogWindow, LogShape, LogSettings, Theme)>>,
    mut counted: Local<String>,
) {
    let display = if window.open {
        Display::Flex
    } else {
        Display::None
    };
    for mut node in &mut roots {
        if node.display != display {
            node.display = display;
        }
    }
    if !window.open {
        *drawn = None;
        return;
    }
    let palette = theme.palette();
    for (interaction, mut background, shows) in &mut buttons {
        let lit = shows.is_some_and(|shows| shows.0 == window.only);
        let colour = match interaction {
            Interaction::Pressed => palette.button_active,
            _ if lit => palette.button_active,
            Interaction::Hovered => palette.button_hover,
            Interaction::None => palette.button_idle,
        };
        if background.0 != colour {
            background.0 = colour;
        }
    }
    let key = (log.revision(), *window, *shape, settings.clone(), *theme);
    if drawn.as_ref() != Some(&key) {
        let shows = Shows {
            log: &log,
            only: window.only,
            chars: shape.chars,
            now: crate::clock::now(),
        };
        let mut page = shows.page(window.top, shape.rows);
        let newer = match (window.top, page.back()) {
            // Counted in lines: the last row's own is in view.
            (Some(_), Some(((last, _), _))) => (last + 1..shows.numbers().end)
                .filter(|&number| shows.line(number).is_some())
                .count(),
            _ => 0,
        };
        if page.is_empty() {
            let nothing = nothing_words(window.only, &settings).to_string();
            page.push_back((
                (0, 0),
                Drawn {
                    lead: nothing,
                    words: String::new(),
                },
            ));
        }
        *counted = count_words(shows, &settings, newer);
        for (&LogRow(at), mut node, mut lead, children) in &mut rows {
            let row = page.get(at).map(|(_, row)| row);
            // As high as its lines need, up to its share of the window, so
            // that a short log covers little of the net.
            let display = if row.is_some() {
                Display::Flex
            } else {
                Display::None
            };
            if node.display != display {
                node.display = display;
            }
            let row = row.cloned().unwrap_or_default();
            if lead.0 != row.lead {
                lead.0 = row.lead;
            }
            for child in children {
                if let Ok((mut words, mut colour)) = spans.get_mut(*child) {
                    if words.0 != row.words {
                        words.0.clone_from(&row.words);
                    }
                    if colour.0 != palette.text {
                        colour.0 = palette.text;
                    }
                }
            }
        }
        *drawn = Some(key);
    }
    let said = match log.save_note(time.elapsed()) {
        Some(Ok(path)) => format!("saved {}", path.display()),
        Some(Err(why)) => format!("not saved: {why}"),
        None => counted.clone(),
    };
    for mut text in &mut counts {
        if text.0 != said {
            text.0.clone_from(&said);
        }
    }
}

/// Says the last refusal on the line, while there is one.
#[allow(clippy::type_complexity)]
fn show_line(
    mut commands: Commands,
    log: Res<ViewerLog>,
    theme: Res<Theme>,
    mut lines: Query<
        (
            &Interaction,
            &mut Node,
            &mut BackgroundColor,
            &mut BorderColor,
            &mut RefusalSentence,
        ),
        With<RefusalLine>,
    >,
    texts: Query<(Entity, Option<&Children>), With<RefusalText>>,
    mut spans: Query<(&mut TextSpan, &mut TextColor)>,
) {
    let palette = theme.palette();
    let said = log.refusal_said();
    let display = if said.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    for (interaction, mut node, mut background, mut border, mut sentence) in &mut lines {
        if node.display != display {
            node.display = display;
        }
        let colour = match interaction {
            Interaction::None => palette.bar,
            _ => palette.button_hover,
        };
        if background.0 != colour {
            background.0 = colour;
        }
        let edge = BorderColor::all(edge(&palette));
        if *border != edge {
            *border = edge;
        }
        let behind = said.and_then(|said| said.sentence.as_deref());
        if sentence.0.as_deref() != behind {
            sentence.0 = behind.map(str::to_string);
        }
    }
    let Some(said) = said else {
        return;
    };
    let line = said.line.clone().cut(LINE_CHARS);
    for (entity, children) in &texts {
        draw_pieces(
            &mut commands,
            entity,
            children,
            &mut spans,
            line.pieces(),
            &palette,
        );
    }
}

/// Over the line, at once, the tooltip shows the library's own sentence
/// where the line was composed in its place, and says what a click does.
/// After the bar's tooltips, the first of which hides what none shows.
pub(crate) fn refusal_tip(
    windows: Query<&Window, With<PrimaryWindow>>,
    log: Res<ViewerLog>,
    lines: Query<(&Interaction, &RefusalSentence), With<RefusalLine>>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    if log.refusal().is_none() {
        return;
    }
    for (interaction, sentence) in &lines {
        if *interaction == Interaction::None {
            continue;
        }
        let text: Vec<&str> = sentence
            .0
            .as_deref()
            .into_iter()
            .chain([CLICK_TIP])
            .collect();
        show_tooltip(&windows, &mut tooltip, &mut tooltip_text, &text.join("\n"));
    }
}

/// What the line's tooltip says a click does.
const CLICK_TIP: &str = "a click opens the log on every refusal (J)";

/// What the line says as drawn, for a test: the pieces of its text, or
/// nothing while it is not displayed.
#[cfg(test)]
pub(crate) fn refusal_drawn(app: &mut App) -> String {
    let world = app.world_mut();
    let shown = world
        .query_filtered::<&Node, With<RefusalLine>>()
        .iter(world)
        .any(|node| node.display == Display::Flex);
    shown
        .then(|| crate::controls::drawn_text::<RefusalText>(world))
        .flatten()
        .unwrap_or_default()
}

/// The rows the window shows, for a test: each row in view that says
/// anything, what a line begins with and its words together, and what its
/// count says; nothing while the window is not displayed.
#[cfg(test)]
pub(crate) fn window_drawn(app: &mut App) -> Option<(Vec<String>, String)> {
    let world = app.world_mut();
    let shown = world
        .query_filtered::<&Node, With<LogRoot>>()
        .iter(world)
        .any(|node| node.display == Display::Flex);
    if !shown {
        return None;
    }
    let mut rows: Vec<(usize, String, Entity)> = world
        .query::<(&LogRow, &Node, &Text, &Children)>()
        .iter(world)
        .filter(|(_, node, ..)| node.display == Display::Flex)
        .map(|(row, _, lead, children)| (row.0, lead.0.clone(), children[0]))
        .collect();
    rows.sort();
    let mut spans = world.query::<&TextSpan>();
    let rows = rows
        .into_iter()
        .map(|(_, lead, span)| lead + spans.get(world, span).map_or("", |words| &words.0))
        .filter(|row| !row.is_empty())
        .collect();
    let mut counts = world.query_filtered::<&Text, With<LogCount>>();
    let count = counts.iter(world).next().map(|text| text.0.clone());
    Some((rows, count.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::viewer_log::keep_lines;
    use bevy::ecs::system::RunSystemOnce;

    /// A log of warnings, each `text`, and of refusals where one begins with
    /// `!`, stamped as they come with no net shown.
    fn log_of(texts: &[&str]) -> ViewerLog {
        let mut world = World::new();
        world.init_resource::<ViewerLog>();
        world.init_resource::<LogSettings>();
        let mut log = world.resource_mut::<ViewerLog>();
        for text in texts {
            match text.strip_prefix('!') {
                Some(refused) => log.refuse(refused.to_string()),
                None => log.warn(*text),
            }
        }
        world.run_system_once(keep_lines).expect("it runs");
        std::mem::take(&mut *world.resource_mut::<ViewerLog>())
    }

    fn shows(log: &ViewerLog, only: Option<LogKind>, chars: usize) -> Shows<'_> {
        Shows {
            log,
            only,
            chars,
            now: crate::clock::now(),
        }
    }

    /// The words of a page's rows, what they begin with left out.
    fn words(page: &VecDeque<(RowAt, Drawn)>) -> Vec<&str> {
        page.iter().map(|(_, row)| row.words.as_str()).collect()
    }

    #[test]
    fn a_text_wraps_between_words_and_breaks_one_longer_than_a_row() {
        assert_eq!(wrap("a line", 20), ["a line"]);
        assert_eq!(wrap("one two three", 9), ["one two", "    three"]);
        assert_eq!(wrap("one two", 7), ["one two"], "whole at the edge");
        assert_eq!(wrap("one two six", 7), ["one two", "    six"]);
        assert_eq!(
            wrap("abcdefghijkl", 8),
            ["abcdefgh", "    ijkl"],
            "a long word broken"
        );
        assert_eq!(wrap("one\ntwo", 20), ["one", "    two"], "its own break");
        assert_eq!(wrap("", 20), [""]);
    }

    /// The window stands at the newest lines, which it follows, until it is
    /// taken to older ones; there it holds still as lines come, and it
    /// follows again once it is back.
    #[test]
    fn the_window_follows_the_newest_until_it_is_taken_to_older_lines() {
        let texts: Vec<String> = (0..10).map(|nth| format!("line {nth}")).collect();
        let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        let log = log_of(&texts);
        let all = shows(&log, None, 60);
        assert_eq!(words(&all.page(None, 3)), ["line 7", "line 8", "line 9"]);
        let top = all.moved(None, 3, 2);
        assert_eq!(top, Some((5, 0)));
        assert_eq!(words(&all.page(top, 3)), ["line 5", "line 6", "line 7"]);
        assert_eq!(all.moved(top, 3, 100), Some((0, 0)), "the oldest at most");
        assert_eq!(all.moved(top, 3, -1), Some((6, 0)));
        assert_eq!(all.moved(top, 3, -2), None, "the newest again");
        assert_eq!(all.moved(top, 3, -100), None);
        assert_eq!(all.moved(None, 20, 5), None, "all in view already");
        // A top whose line was dropped for the size stands at the oldest.
        assert_eq!(all.page(Some((0, 0)), 3).len(), 3);
    }

    /// One kind alone, and a line's rows in the order they are read in.
    #[test]
    fn the_window_shows_one_kind_alone_and_wraps_a_long_line() {
        let log = log_of(&["saved", "!no", "read", "!not that either"]);
        let refused = shows(&log, Some(LogKind::Refusal), 60);
        let page = refused.page(None, 10);
        assert_eq!(words(&page), ["no", "not that either"]);
        assert!(page[0].1.lead.contains("  refused  "), "{:?}", page[0]);
        assert!(
            shows(&log, Some(LogKind::Connection), 60)
                .page(None, 10)
                .is_empty()
        );

        let narrow = shows(&log, Some(LogKind::Refusal), 28);
        let page = narrow.page(None, 2);
        let whole: String = page
            .iter()
            .flat_map(|(_, r)| [&*r.lead, &*r.words])
            .collect();
        assert!(
            whole.contains("not that") && whole.ends_with("either"),
            "{whole}"
        );
    }

    #[test]
    fn the_window_stands_beside_the_legend_where_there_is_room() {
        let edges = |inspector| {
            Edges::new(
                crate::PanelWidths::default(),
                Some(1280.0),
                false,
                inspector,
                false,
            )
        };
        assert_eq!(room(1280.0, edges(false), None), (0.0, 0.0));
        assert_eq!(room(1280.0, edges(false), Some(200.0)), (208.0, 0.0));
        let right = edges(true).right();
        assert_eq!(room(1280.0, edges(true), Some(200.0)), (208.0, right));
        assert_eq!(
            room(1280.0, edges(true), Some(1200.0 - right)),
            (0.0, right),
            "over the legend where it leaves too little"
        );
        assert_eq!(fits(Vec2::new(1280.0, 720.0), (208.0, 0.0)), (146, 19));
        assert_eq!(fits(Vec2::new(100.0, 50.0), (0.0, 0.0)), (24, 4));
    }

    proptest! {
        #![proptest_config(crate::prop::config(64))]

        /// No row is longer than the window is wide, and no word is lost.
        #[test]
        fn wrapping_loses_nothing_and_keeps_to_the_width(
            text in "[a-zé]{0,30}( [a-z]{1,30}){0,12}(\n[a-z ]{0,40})?",
            chars in 8usize..60,
        ) {
            let rows = wrap(&text, chars);
            for row in &rows {
                prop_assert!(row.chars().count() <= chars, "{:?}", rows);
            }
            let bare = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
            prop_assert_eq!(bare(&rows.concat()), bare(&text));
        }

        /// However it is scrolled, the window shows a whole page of rows in
        /// the order they stand in, or all there are.
        #[test]
        fn every_scroll_leaves_a_whole_page_in_order(
            lengths in prop::collection::vec(0usize..200, 0..40),
            rows in 1usize..12,
            steps in prop::collection::vec(-30i64..30, 0..12),
        ) {
            let texts: Vec<String> = lengths.iter().map(|&n| "word ".repeat(n / 5)).collect();
            let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
            let log = log_of(&texts);
            let shows = shows(&log, None, 40);
            let every: Vec<RowAt> = shows.onward((0, 0)).map(|(at, _)| at).collect();
            let mut top = None;
            for step in steps {
                top = shows.moved(top, rows, step);
                let page: Vec<RowAt> = shows.page(top, rows).iter().map(|(at, _)| *at).collect();
                prop_assert_eq!(page.len(), rows.min(every.len()));
                if let Some(first) = page.first() {
                    let at = every.iter().position(|at| at == first).expect("a row");
                    prop_assert_eq!(&every[at..at + page.len()], &page[..]);
                }
            }
        }
    }
}
