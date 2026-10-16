//! The legend: the controls a net declares, drawn with widgets the viewer
//! already has, in a panel at the canvas's top-left (DESIGN §3.11).
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added with the control
//! bar by [`RenderPlugin`](crate::RenderPlugin), so an app changes nothing.
//! The panel is there only while the net declares a control
//! ([`NetView::controls`]): under the bar, shifted right by the filter
//! bar's width while that is open, so that both stay in sight. Its header,
//! `v Controls (2)`, folds it (`> Controls (2)`) with a click or `L`
//! ([`Legend::open`]); it is open at first. (The bundled font has no glyph
//! past ASCII, so the fold triangle is a `v` and a `>`.)
//!
//! One row per control, in declaration order: its key (`1` to `9` for the
//! first nine), its label and its widget, by kind. A button is a bar
//! button, a toggle a button lit while on, a slider the speed control's
//! track and box, a select the filter bar's tab buttons, one lit, and a
//! text control a box to type in with a `send` button. A button and a
//! toggle carry the label themselves. A press sends `press` through
//! [`NetEvents::press`]: the viewer never executes a control, it names it
//! and carries the value. A digit presses its row: a button is pressed, a
//! toggle flipped, a select moved on to its next option, and a slider's or
//! a text control's box is typed in. While a box is typed in, the keys are
//! its own and the bar's are off, as for the speed control's box: `Enter`
//! sends, `Escape` restores the last value sent, and a click elsewhere
//! stops typing (a text box keeping what was typed, a slider's box
//! dropping it).
//!
//! A `fire` row is lit while its transition is fireable and dim otherwise,
//! and a press while dim is still sent (the net says it did nothing); an
//! `enable` row's toggle shows the transition's enabled flag; every other
//! row is lit. In a read-only view every row is dim and nothing is sent.
//! Resting on a row lights the node it acts on, on the canvas
//! ([`Hovered`], and a ring), and resting on a node lights the rows that
//! act on it. An answer of `nothing`, and an error, is a note on the
//! status line for a few seconds, with the control's label
//! (`Change: Change is not fireable`, [`OuterNotes::press_note`]).
//!
//! The controls are the outer net's: the legend reads them from
//! [`NetReader::outer`], and stays while the canvas shows an inner net, as
//! the bar does (DESIGN §10); the hover links only while the canvas shows
//! the outer net, whose ids they are.

use bevy::ecs::system::SystemParam;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;
use bevy::ui::{FocusPolicy, RelativeCursorPosition};
use petritype::control::{Action, ControlKind, Node as ControlNode, Value};

use crate::controls::{
    BAR_FONT_SIZE, BAR_HEIGHT, ControlButton, button_bundle, label_bundle, truncate,
};
use crate::filter::FilterBar;
use crate::filter_bar::FILTER_BAR_WIDTH;
use crate::inner_views::Hovered;
use crate::layout::Layout;
use crate::mirror::MirrorSystems;
use crate::pane::OuterNotes;
use crate::pane_render::IsInnerWindow;
use crate::reader::{ControlInfo, Epoch, NetEvents, NetReader, NetView, PressAnswer, PressStatus};
use crate::run::ViewMode;
use crate::selection::Selection;
use crate::speed::SpeedDraft;
use crate::theme::{Paint, Palette, Theme};
use crate::view::ViewIndex;

/// How much of a widget's colour a dim row keeps, as the bar's dim buttons.
const DIM: f32 = 0.35;
/// How much of the text colour a text box's placeholder keeps.
const PLACEHOLDER: f32 = 0.5;
/// The longest label a row shows before it is cut.
const LABEL_CHARS: usize = 32;
/// The most characters a text box takes, so that it cannot grow without
/// end.
const TEXT_CHARS: usize = 64;
/// How many characters of a text box are shown: its end while it is typed
/// in, its start otherwise.
const SHOWN_CHARS: usize = 24;
/// How wide a slider's track is, in logical pixels.
const TRACK_WIDTH: f32 = 120.0;
/// How high a slider's track is.
const TRACK_HEIGHT: f32 = 20.0;
/// How wide and high a slider's thumb is.
const THUMB: f32 = 12.0;
/// The digit keys, by row: the top row's and the keypad's.
const DIGITS: [[KeyCode; 2]; 9] = [
    [KeyCode::Digit1, KeyCode::Numpad1],
    [KeyCode::Digit2, KeyCode::Numpad2],
    [KeyCode::Digit3, KeyCode::Numpad3],
    [KeyCode::Digit4, KeyCode::Numpad4],
    [KeyCode::Digit5, KeyCode::Numpad5],
    [KeyCode::Digit6, KeyCode::Numpad6],
    [KeyCode::Digit7, KeyCode::Numpad7],
    [KeyCode::Digit8, KeyCode::Numpad8],
    [KeyCode::Digit9, KeyCode::Numpad9],
];

/// Whether the legend is unfolded, its rows shown under its header. Open
/// at first; its header and `L` fold and unfold it. The legend itself is
/// there only while the net declares a control.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Legend {
    /// Whether the rows are shown.
    pub open: bool,
}

impl Default for Legend {
    fn default() -> Self {
        Self { open: true }
    }
}

/// The legend's panel, its rows' entities and its systems.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct LegendPlugin;

impl Plugin for LegendPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Legend>()
            .init_resource::<LegendRows>()
            .init_resource::<LegendDraft>()
            .add_message::<KeyboardInput>()
            .add_systems(Startup, setup_legend)
            .add_systems(
                Update,
                (
                    // After the bar's keyboard, so that the Enter or Escape
                    // that ends typing in a box is not the bar's too; the
                    // box before the keys and the widgets, so that the digit
                    // that starts typing is not typed.
                    (sync_rows, edit_draft, act_on_legend)
                        .chain()
                        .after(crate::controls::keyboard)
                        .after(MirrorSystems::Build)
                        .before(MirrorSystems::Step),
                    (
                        hover_rows.after(crate::controls::hover),
                        show_legend,
                        style_rows,
                    )
                        .chain()
                        .after(MirrorSystems::Refresh),
                ),
            );
    }
}

/// The rows the legend draws: the outer net's controls, the net they were
/// read from, and what each row holds.
#[derive(Resource, Debug, Default)]
pub(crate) struct LegendRows {
    /// The controls, in declaration order.
    controls: Vec<ControlInfo>,
    /// Which net they were read from: a new one (a reset) starts every row
    /// again from its control's initial value.
    net: Option<Epoch>,
    /// One per control.
    rows: Vec<RowState>,
    /// The node the legend lit on the canvas from the row under the
    /// pointer, put in [`Hovered`] and ringed.
    lit: Option<Selection>,
}

impl LegendRows {
    /// The node the row under the pointer acts on, which the canvas lights.
    pub(crate) fn lit(&self) -> Option<Selection> {
        self.lit
    }
}

/// What one row holds.
#[derive(Debug, Clone, PartialEq)]
struct RowState {
    /// A toggle's state, a slider's number, a select's option, a text
    /// box's last value sent; nothing for a button.
    value: Value,
    /// A text box's text.
    text: String,
    /// A slider's number while its track is pressed, sent on release.
    dragging: Option<f64>,
}

impl RowState {
    /// A row at its control's initial value.
    fn of(control: &ControlInfo) -> Self {
        let value = match (&control.kind, &control.initial) {
            (ControlKind::Toggle, Some(Value::Bool(on))) => Value::Bool(*on),
            (ControlKind::Toggle, _) => Value::Bool(false),
            (ControlKind::Slider { start, stop, step }, initial) => {
                let at = match initial {
                    Some(Value::Number(n)) => *n,
                    _ => *start,
                };
                Value::Number(snap(at, *start, *stop, *step))
            }
            (ControlKind::Select { options }, initial) => match initial {
                Some(Value::Text(option)) => Value::Text(option.clone()),
                _ => Value::Text(options.first().cloned().unwrap_or_default()),
            },
            (ControlKind::Text { .. }, _) => Value::Text(String::new()),
            _ => Value::None,
        };
        Self {
            value,
            text: String::new(),
            dragging: None,
        }
    }
}

/// The box being typed in, if any: its row and what has been typed.
#[derive(Resource, Debug, Default)]
pub(crate) struct LegendDraft {
    row: Option<usize>,
    typed: String,
}

impl LegendDraft {
    /// Whether a row's box is being typed in, which turns the bar's keys,
    /// and the legend's digits, off.
    pub(crate) fn editing(&self) -> bool {
        self.row.is_some()
    }

    fn end(&mut self) {
        self.row = None;
        self.typed.clear();
    }
}

/// The legend's panel.
#[derive(Component, Debug)]
pub(crate) struct LegendRoot;

/// The text on the legend's header: `v Controls (2)`.
#[derive(Component, Debug)]
struct LegendHeaderText;

/// The column the rows sit in, under the header.
#[derive(Component, Debug)]
struct LegendBody;

/// One row, by its index among the controls.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LegendRow(pub(crate) usize);

/// What a widget of a row does when pressed, by its row's index.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LegendWidget {
    /// A button, or a toggle: presses its row.
    Press(usize),
    /// A select's option, by its index among the options.
    Tab(usize, usize),
    /// A slider's track: a click or a drag sets the number, sent on
    /// release.
    Track(usize),
    /// A slider's or a text control's box: a press starts typing in it.
    Box(usize),
    /// A text control's `send` button.
    Send(usize),
}

impl LegendWidget {
    /// The row it belongs to.
    fn row(self) -> usize {
        match self {
            LegendWidget::Press(row)
            | LegendWidget::Tab(row, _)
            | LegendWidget::Track(row)
            | LegendWidget::Box(row)
            | LegendWidget::Send(row) => row,
        }
    }
}

/// A slider's thumb, by its row.
#[derive(Component, Debug)]
struct LegendThumb(usize);

/// The text in a row's box, by its row.
#[derive(Component, Debug)]
struct LegendBoxText(usize);

/// The widget a control is drawn with, by its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Widget {
    Button,
    Toggle,
    Slider,
    Select,
    Text,
    /// A kind a later core may add: a label and no widget.
    Other,
}

impl Widget {
    fn of(kind: &ControlKind) -> Self {
        match kind {
            ControlKind::Button => Widget::Button,
            ControlKind::Toggle => Widget::Toggle,
            ControlKind::Slider { .. } => Widget::Slider,
            ControlKind::Select { .. } => Widget::Select,
            ControlKind::Text { .. } => Widget::Text,
            _ => Widget::Other,
        }
    }
}

/// `n` snapped to a slider's steps from `start` and clamped to its bounds,
/// rounded to nine places so that `0.1 * 3` reads `0.3`.
fn snap(n: f64, start: f64, stop: f64, step: f64) -> f64 {
    let n = if n.is_finite() { n } else { start };
    let mut snapped = n.clamp(start, stop.max(start));
    if step > 0.0 && step.is_finite() {
        snapped = start + ((snapped - start) / step).round() * step;
    }
    ((snapped * 1e9).round() / 1e9).clamp(start, stop.max(start))
}

/// A slider's number as its box shows it: a whole number without a point,
/// anything else to at most six places.
pub(crate) fn number_text(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        let text = format!("{n:.6}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// The node a control acts on, as what the canvas lights.
fn node_selection(node: ControlNode) -> Option<Selection> {
    Some(match node {
        ControlNode::Place(place) => Selection::Place(place),
        ControlNode::Transition(transition) => Selection::Transition(transition),
    })
}

/// Which net a set of controls was read from, for [`LegendRows::net`]:
/// the epoch, a remote one without its count of whole states, which a
/// resync moves without the net being new.
fn net_of(epoch: Epoch) -> Epoch {
    match epoch {
        Epoch::Remote { generation, .. } => Epoch::Remote {
            generation,
            sync: 0,
        },
        local => local,
    }
}

/// Spawns the panel, hidden, with its header and an empty body.
fn setup_legend(mut commands: Commands, theme: Res<Theme>) {
    let palette = theme.palette();
    commands
        .spawn((
            LegendRoot,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(BAR_HEIGHT),
                left: Val::Px(0.0),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::FlexStart,
                row_gap: Val::Px(6.0),
                padding: UiRect::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            // So that the pointer over the legend is known to be over UI,
            // and no click falls through it to the canvas.
            Interaction::None,
            FocusPolicy::Block,
            // Above the canvas, below the speed control and the tooltip.
            GlobalZIndex(5),
            Name::new("petritype legend"),
        ))
        .with_children(|legend| {
            legend
                .spawn(button_bundle(ControlButton::Legend, &palette))
                .with_children(|b| {
                    b.spawn((label_bundle("v Controls (0)", &palette), LegendHeaderText));
                });
            legend.spawn((
                LegendBody,
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(4.0),
                    ..default()
                },
            ));
        });
}

/// Rebuilds the rows when the outer net's controls change, and starts
/// every row again from its control's initial value when the net is a new
/// one (a load or a reset). A box being typed in goes with its row. The
/// controls are read again only when the outer net's epoch moves: they are
/// part of its shape.
fn sync_rows(
    mut commands: Commands,
    net: NetReader,
    theme: Res<Theme>,
    mut rows: ResMut<LegendRows>,
    mut draft: ResMut<LegendDraft>,
    body: Query<(Entity, Option<&Children>), With<LegendBody>>,
    mut seen: Local<Option<Epoch>>,
) {
    let outer = net.outer();
    let epoch = outer.epoch();
    if *seen == Some(epoch) {
        return;
    }
    *seen = Some(epoch);
    let controls = outer.controls();
    let which = net_of(epoch);
    if rows.controls == controls && rows.net == Some(which) {
        return;
    }
    rows.rows = controls.iter().map(RowState::of).collect();
    rows.controls = controls;
    rows.net = Some(which);
    draft.end();
    let Ok((body, children)) = body.single() else {
        return;
    };
    for child in children.into_iter().flatten() {
        commands.entity(*child).despawn();
    }
    let palette = theme.palette();
    for (row, control) in rows.controls.iter().enumerate() {
        spawn_row(&mut commands, body, row, control, &palette);
    }
}

/// One row: its key, its label and its widget.
fn spawn_row(
    commands: &mut Commands,
    body: Entity,
    row: usize,
    control: &ControlInfo,
    palette: &Palette,
) {
    let text = |text: String| {
        (
            Text::new(text),
            TextFont::from_font_size(BAR_FONT_SIZE),
            TextLayout {
                linebreak: LineBreak::NoWrap,
                ..default()
            },
            TextColor(palette.text),
            Paint::Text,
        )
    };
    let entity = commands
        .spawn((
            LegendRow(row),
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0),
                padding: UiRect::axes(Val::Px(4.0), Val::Px(2.0)),
                ..default()
            },
            BackgroundColor(Color::NONE),
            Interaction::None,
            FocusPolicy::Pass,
            ChildOf(body),
            Name::new(format!("legend row {}", control.name)),
        ))
        .id();
    let key = if row < DIGITS.len() {
        (row + 1).to_string()
    } else {
        " ".to_string()
    };
    commands.spawn((
        text(key),
        Node {
            width: Val::Px(10.0),
            ..default()
        },
        ChildOf(entity),
    ));
    let label = truncate(&control.label, LABEL_CHARS);
    match (Widget::of(&control.kind), &control.kind) {
        (Widget::Button | Widget::Toggle, _) => {
            spawn_widget(commands, entity, LegendWidget::Press(row), &label, palette);
        }
        (_, ControlKind::Slider { .. }) => {
            commands.spawn((text(label), ChildOf(entity)));
            spawn_track(commands, entity, row, palette);
            spawn_box(commands, entity, row, 56.0, palette);
        }
        (_, ControlKind::Select { options }) => {
            commands.spawn((text(label), ChildOf(entity)));
            for (k, option) in options.iter().enumerate() {
                spawn_widget(
                    commands,
                    entity,
                    LegendWidget::Tab(row, k),
                    &truncate(option, LABEL_CHARS),
                    palette,
                );
            }
        }
        (Widget::Text, _) => {
            commands.spawn((text(label), ChildOf(entity)));
            spawn_box(commands, entity, row, 140.0, palette);
            spawn_widget(commands, entity, LegendWidget::Send(row), "send", palette);
        }
        _ => {
            commands.spawn((text(label), ChildOf(entity)));
        }
    }
}

/// A button of a row, in the bar's style.
fn spawn_widget(
    commands: &mut Commands,
    row: Entity,
    widget: LegendWidget,
    label: &str,
    palette: &Palette,
) {
    commands
        .spawn((
            Button,
            widget,
            Node {
                padding: UiRect::axes(Val::Px(8.0), Val::Px(3.0)),
                ..default()
            },
            BackgroundColor(palette.button_idle),
            ChildOf(row),
        ))
        .with_children(|b| {
            b.spawn(label_bundle(label, palette));
        });
}

/// A slider's track, the speed control's: a rail with a thumb.
fn spawn_track(commands: &mut Commands, row: Entity, index: usize, palette: &Palette) {
    commands
        .spawn((
            LegendWidget::Track(index),
            Node {
                width: Val::Px(TRACK_WIDTH),
                height: Val::Px(TRACK_HEIGHT),
                align_items: AlignItems::Center,
                ..default()
            },
            Interaction::None,
            RelativeCursorPosition::default(),
            FocusPolicy::Block,
            ChildOf(row),
        ))
        .with_children(|track| {
            track.spawn((
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Px(4.0),
                    ..default()
                },
                BackgroundColor(palette.button_idle),
            ));
            track.spawn((
                LegendThumb(index),
                Node {
                    position_type: PositionType::Absolute,
                    top: Val::Px((TRACK_HEIGHT - THUMB) / 2.0),
                    left: Val::Percent(0.0),
                    margin: UiRect::left(Val::Px(-THUMB / 2.0)),
                    width: Val::Px(THUMB),
                    height: Val::Px(THUMB),
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                BackgroundColor(palette.button_active),
            ));
        });
}

/// A box to type in, the speed control's: a border and a line of text.
fn spawn_box(commands: &mut Commands, row: Entity, index: usize, width: f32, palette: &Palette) {
    commands
        .spawn((
            LegendWidget::Box(index),
            Node {
                min_width: Val::Px(width),
                padding: UiRect::axes(Val::Px(6.0), Val::Px(2.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(3.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            BorderColor::all(palette.button_idle),
            Interaction::None,
            FocusPolicy::Block,
            ChildOf(row),
        ))
        .with_children(|b| {
            b.spawn((
                LegendBoxText(index),
                Text::new(String::new()),
                TextFont::from_font_size(BAR_FONT_SIZE),
                TextLayout {
                    linebreak: LineBreak::NoWrap,
                    ..default()
                },
                TextColor(palette.text),
            ));
        });
}

/// What the legend's keys, widgets and boxes act on: the net, through
/// [`NetEvents::press`], the rows and the box being typed in. Every press
/// goes through [`send`](LegendActions::send), which a read-only view
/// refuses.
#[derive(SystemParam)]
pub(crate) struct LegendActions<'w> {
    net: NetEvents<'w>,
    rows: ResMut<'w, LegendRows>,
    draft: ResMut<'w, LegendDraft>,
    notes: ResMut<'w, OuterNotes>,
    view_mode: Res<'w, ViewMode>,
}

impl LegendActions<'_> {
    fn read_only(&self) -> bool {
        self.view_mode.is_read_only()
    }

    fn control(&self, row: usize) -> Option<&ControlInfo> {
        self.rows.controls.get(row)
    }

    /// Asks the net to press the control of `row` with `value`, and notes
    /// an answer that comes at once. Nothing in a read-only view.
    fn send(&mut self, row: usize, value: Value) {
        if self.read_only() {
            return;
        }
        let Some(name) = self.control(row).map(|control| control.name.clone()) else {
            return;
        };
        if let Some(answer) = self.net.press(&name, value) {
            self.note(answer);
        }
    }

    /// Puts an answer of `nothing`, or an error, on the status line, with
    /// the control's label: `Change: Change is not fireable`.
    fn note(&mut self, answer: PressAnswer) {
        if answer.status == PressStatus::Pressed {
            return;
        }
        let label = self
            .rows
            .controls
            .iter()
            .find(|control| control.name == answer.control)
            .map_or_else(|| answer.control.clone(), |control| control.label.clone());
        let reason = match (answer.reason, &answer.status) {
            (Some(reason), _) if !reason.is_empty() => reason,
            (_, PressStatus::Error(code)) => code.clone(),
            _ => "nothing to do".to_string(),
        };
        self.notes.note_press(format!("{label}: {reason}"));
    }

    /// Whether a toggle row is on: an `enable` row's transition's switch,
    /// read from the net, any other's last value.
    fn toggle_on(&self, row: usize) -> bool {
        match self
            .control(row)
            .and_then(|control| control.action.zip(control.node))
        {
            Some((Action::Enable, ControlNode::Transition(transition))) => {
                self.net.outer().is_enabled(transition)
            }
            _ => self.rows.rows.get(row).map(|state| &state.value) == Some(&Value::Bool(true)),
        }
    }

    /// A digit for `row`: a button pressed, a toggle flipped, a select
    /// moved on to its next option, a slider's or a text box's box typed in.
    fn press_row(&mut self, row: usize) {
        let Some(kind) = self.control(row).map(|control| control.kind.clone()) else {
            return;
        };
        match (Widget::of(&kind), &kind) {
            (Widget::Button, _) => self.send(row, Value::None),
            (Widget::Toggle, _) => self.flip(row),
            (_, ControlKind::Select { options }) => {
                let at = options
                    .iter()
                    .position(|option| Some(&Value::Text(option.clone())) == self.value(row));
                let next = at.map_or(0, |at| (at + 1) % options.len().max(1));
                self.choose(row, next);
            }
            (Widget::Slider | Widget::Text, _) => self.begin(row),
            _ => {}
        }
    }

    fn value(&self, row: usize) -> Option<&Value> {
        self.rows.rows.get(row).map(|state| &state.value)
    }

    /// What a press of `widget` does.
    fn press_widget(&mut self, widget: LegendWidget) {
        match widget {
            LegendWidget::Press(row) => match self.control(row).map(|c| Widget::of(&c.kind)) {
                Some(Widget::Toggle) => self.flip(row),
                Some(_) => self.send(row, Value::None),
                None => {}
            },
            LegendWidget::Tab(row, option) => self.choose(row, option),
            LegendWidget::Box(row) => self.begin(row),
            LegendWidget::Send(row) => {
                let Some(text) = self.rows.rows.get(row).map(|state| state.text.clone()) else {
                    return;
                };
                if self.read_only() {
                    return;
                }
                if let Some(state) = self.rows.rows.get_mut(row) {
                    state.value = Value::Text(text.clone());
                }
                self.send(row, Value::Text(text));
            }
            // The track is followed while it is pressed.
            LegendWidget::Track(_) => {}
        }
    }

    /// Flips a toggle and sends its new state.
    fn flip(&mut self, row: usize) {
        if self.read_only() {
            return;
        }
        let on = !self.toggle_on(row);
        if let Some(state) = self.rows.rows.get_mut(row) {
            state.value = Value::Bool(on);
        }
        self.send(row, Value::Bool(on));
    }

    /// Chooses a select's option `option` and sends it.
    fn choose(&mut self, row: usize, option: usize) {
        if self.read_only() {
            return;
        }
        let Some(ControlKind::Select { options }) = self.control(row).map(|c| &c.kind) else {
            return;
        };
        let Some(option) = options.get(option).cloned() else {
            return;
        };
        if let Some(state) = self.rows.rows.get_mut(row) {
            state.value = Value::Text(option.clone());
        }
        self.send(row, Value::Text(option));
    }

    /// Starts typing in `row`'s box, from what it shows: a text box's text,
    /// a slider's number. Not in a read-only view.
    fn begin(&mut self, row: usize) {
        if self.read_only() || self.draft.row == Some(row) {
            return;
        }
        let Some(state) = self.rows.rows.get(row) else {
            return;
        };
        let typed = match &state.value {
            Value::Number(n) => number_text(*n),
            _ => state.text.clone(),
        };
        self.draft.row = Some(row);
        self.draft.typed = typed;
    }

    /// `Enter` in `row`'s box: a text box sends its text, which stays in
    /// the box; a slider's sends the number typed, snapped to its steps and
    /// bounds, or nothing when what was typed is not a number.
    fn submit(&mut self, row: usize) {
        let typed = std::mem::take(&mut self.draft.typed);
        self.draft.end();
        let Some(kind) = self.control(row).map(|control| control.kind.clone()) else {
            return;
        };
        match kind {
            ControlKind::Slider { start, stop, step } => {
                let Ok(n) = typed.trim().parse::<f64>() else {
                    return;
                };
                let n = snap(n, start, stop, step);
                if let Some(state) = self.rows.rows.get_mut(row) {
                    state.value = Value::Number(n);
                }
                self.send(row, Value::Number(n));
            }
            ControlKind::Text { .. } => {
                if let Some(state) = self.rows.rows.get_mut(row) {
                    state.text.clone_from(&typed);
                    state.value = Value::Text(typed.clone());
                }
                self.send(row, Value::Text(typed));
            }
            _ => {}
        }
    }

    /// `Escape` in `row`'s box: a text box goes back to the last value
    /// sent, a slider's to its number.
    fn restore(&mut self, row: usize) {
        self.draft.end();
        if let Some(state) = self.rows.rows.get_mut(row)
            && let Value::Text(sent) = &state.value
        {
            state.text = sent.clone();
        }
    }

    /// A click away from `row`'s box: a text box keeps what was typed, for
    /// its `send` button; a slider's drops it.
    fn leave(&mut self, row: usize) {
        let typed = std::mem::take(&mut self.draft.typed);
        self.draft.end();
        let text = self.control(row).map(|c| Widget::of(&c.kind)) == Some(Widget::Text);
        if let Some(state) = self.rows.rows.get_mut(row).filter(|_| text) {
            state.text = typed;
        }
    }
}

/// While a row's box is typed in: a printable character is added (for a
/// slider's box, a digit, a point or a minus), `Backspace` takes the last
/// one off, `Enter` sends and `Escape` restores; a press of a mouse button
/// anywhere but on the box stops typing. Read every frame, so that nothing
/// typed before the box was pressed lands in it.
fn edit_draft(
    mut typed: MessageReader<KeyboardInput>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    boxes: Query<(&Interaction, &LegendWidget)>,
    mut act: LegendActions,
) {
    let typed: Vec<Key> = typed
        .read()
        .filter(|input| input.state == ButtonState::Pressed)
        .map(|input| input.logical_key.clone())
        .collect();
    let Some(row) = act.draft.row else {
        return;
    };
    let widget = act.control(row).map(|control| Widget::of(&control.kind));
    if act.read_only() || !matches!(widget, Some(Widget::Slider | Widget::Text)) {
        act.draft.end();
        return;
    }
    let text = widget == Some(Widget::Text);
    let accepts = |c: char| {
        if text {
            !c.is_control()
        } else {
            c.is_ascii_digit() || c == '.' || c == '-'
        }
    };
    for key in typed {
        match key {
            Key::Character(chars) => {
                for c in chars.chars().filter(|c| accepts(*c)) {
                    if act.draft.typed.chars().count() < TEXT_CHARS {
                        act.draft.typed.push(c);
                    }
                }
            }
            Key::Space if text && act.draft.typed.chars().count() < TEXT_CHARS => {
                act.draft.typed.push(' ');
            }
            Key::Backspace => {
                act.draft.typed.pop();
            }
            Key::Enter => return act.submit(row),
            Key::Escape => return act.restore(row),
            _ => {}
        }
    }
    let pressed = mouse.is_some_and(|mouse| mouse.get_just_pressed().next().is_some());
    let on_box = boxes.iter().any(|(interaction, widget)| {
        *widget == LegendWidget::Box(row) && *interaction != Interaction::None
    });
    if pressed && !on_box {
        act.leave(row);
    }
}

/// Answers, digits and presses: the answers to remote presses go to the
/// status line; a digit presses its row, unless a box is typed in, an
/// inner window has the focus or the view is read-only; and a press of a
/// widget does what it does. A slider's track follows the pointer while it
/// is pressed and sends the number on release.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn act_on_legend(
    keys: Res<ButtonInput<KeyCode>>,
    speed: Option<Res<SpeedDraft>>,
    inner_windows: Query<&Window, With<IsInnerWindow>>,
    widgets: Query<(&Interaction, &LegendWidget), Changed<Interaction>>,
    tracks: Query<(&Interaction, &RelativeCursorPosition, &LegendWidget)>,
    mut act: LegendActions,
) {
    for answer in act.net.press_answers() {
        act.note(answer);
    }
    let typing = act.draft.editing() || speed.is_some_and(|speed| speed.editing());
    let elsewhere = inner_windows.iter().any(|window| window.focused);
    if !typing && !elsewhere && !act.read_only() {
        for (row, codes) in DIGITS.iter().enumerate() {
            if keys.any_just_pressed(codes.iter().copied()) && row < act.rows.rows.len() {
                act.press_row(row);
            }
        }
    }
    for (interaction, widget) in &widgets {
        if *interaction == Interaction::Pressed && !act.read_only() {
            act.press_widget(*widget);
        }
    }
    for (interaction, cursor, widget) in &tracks {
        let LegendWidget::Track(row) = *widget else {
            continue;
        };
        let Some(ControlKind::Slider { start, stop, step }) =
            act.control(row).map(|control| control.kind.clone())
        else {
            continue;
        };
        if *interaction == Interaction::Pressed && !act.read_only() {
            // From the left end, 0, to the right, 1: Bevy measures it from
            // the node's centre.
            if let Some(at) = cursor.normalized {
                let share = f64::from((at.x + 0.5).clamp(0.0, 1.0));
                let n = snap(start + share * (stop - start), start, stop, step);
                if let Some(state) = act.rows.rows.get_mut(row) {
                    state.dragging = Some(n);
                }
            }
        } else if let Some(n) = act.rows.rows.get(row).and_then(|state| state.dragging) {
            // Released: the number under the pointer is sent.
            if let Some(state) = act.rows.rows.get_mut(row) {
                state.dragging = None;
                state.value = Value::Number(n);
            }
            act.send(row, Value::Number(n));
        }
    }
}

/// Resting on a row lights the node it acts on: [`Hovered`] names it, so
/// that whatever lights a hovered node does, and the canvas rings it.
/// Only while the canvas shows the outer net, whose ids the controls name.
/// Runs after the canvas's hover, which would otherwise say the pointer is
/// over nothing; puts back nothing it did not light.
fn hover_rows(
    net: NetReader,
    mut rows: ResMut<LegendRows>,
    mut hovered: ResMut<Hovered>,
    parts: Query<(&Interaction, AnyOf<(&LegendRow, &LegendWidget)>)>,
) {
    let row = parts
        .iter()
        .filter(|(interaction, _)| **interaction != Interaction::None)
        .find_map(|(_, (row, widget))| row.map(|row| row.0).or(widget.map(|w| w.row())));
    let wanted = row
        .filter(|_| net.shows_outer())
        .and_then(|row| rows.controls.get(row)?.node)
        .and_then(node_selection);
    if let Some(node) = wanted {
        hovered.set_if_neq(Hovered(node));
    } else if let Some(lit) = rows.lit
        && hovered.0 == lit
    {
        hovered.set_if_neq(Hovered(Selection::None));
    }
    if rows.lit != wanted {
        rows.lit = wanted;
    }
}

/// Shows the legend while the net declares a control, under the bar and
/// right of the filter bar while that is open; its rows while it is
/// unfolded; and its header: `v Controls (2)`, or `> Controls (2)` folded.
fn show_legend(
    legend: Res<Legend>,
    rows: Res<LegendRows>,
    filter_bar: Res<FilterBar>,
    mut root: Query<&mut Node, (With<LegendRoot>, Without<LegendBody>)>,
    mut body: Query<&mut Node, (With<LegendBody>, Without<LegendRoot>)>,
    mut header: Query<&mut Text, With<LegendHeaderText>>,
) {
    let count = rows.controls.len();
    let shown = if count > 0 {
        Display::Flex
    } else {
        Display::None
    };
    let left = Val::Px(if filter_bar.open {
        FILTER_BAR_WIDTH
    } else {
        0.0
    });
    for mut node in &mut root {
        if node.display != shown {
            node.display = shown;
        }
        if node.left != left {
            node.left = left;
        }
    }
    let unfolded = if legend.open {
        Display::Flex
    } else {
        Display::None
    };
    for mut node in &mut body {
        if node.display != unfolded {
            node.display = unfolded;
        }
    }
    let wanted = header_text(legend.open, count);
    for mut text in &mut header {
        if text.0 != wanted {
            text.0.clone_from(&wanted);
        }
    }
}

/// The legend's header: `v Controls (2)` unfolded, `> Controls (2)`
/// folded.
pub(crate) fn header_text(open: bool, count: usize) -> String {
    format!("{} Controls ({count})", if open { "v" } else { ">" })
}

/// How a row is lit: dim (a `fire` row whose transition cannot fire now, a
/// toggle that is off, every row of a read-only view), and whether its
/// toggle is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowLight {
    dim: bool,
    on: bool,
}

/// How each row is lit, from the outer net and the rows.
fn row_lights(outer: &NetView, rows: &LegendRows, read_only: bool) -> Vec<RowLight> {
    let fireable = outer.fireable();
    rows.controls
        .iter()
        .zip(&rows.rows)
        .map(|(control, state)| {
            let toggle = Widget::of(&control.kind) == Widget::Toggle;
            let on = match control.action.zip(control.node) {
                Some((Action::Enable, ControlNode::Transition(transition))) => {
                    outer.is_enabled(transition)
                }
                _ => state.value == Value::Bool(true),
            };
            let cannot_fire = match control.action.zip(control.node) {
                Some((Action::Fire, ControlNode::Transition(transition))) => {
                    !fireable.contains(&transition)
                }
                _ => false,
            };
            RowLight {
                dim: read_only || cannot_fire || (toggle && !on),
                on: toggle && on,
            }
        })
        .collect()
}

/// Colours every widget by its row's light and where the pointer is, a
/// row whose node the pointer rests on lit behind; puts each slider's thumb
/// at its number and shows each box's text.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn style_rows(
    net: NetReader,
    rows: Res<LegendRows>,
    draft: Res<LegendDraft>,
    view_mode: Res<ViewMode>,
    hovered: Res<Hovered>,
    theme: Res<Theme>,
    mut row_nodes: Query<(&LegendRow, &Interaction, &mut BackgroundColor), Without<LegendWidget>>,
    mut buttons: Query<(&LegendWidget, &Interaction, &mut BackgroundColor), Without<LegendRow>>,
    mut borders: Query<(&LegendWidget, &Interaction, &mut BorderColor)>,
    mut thumbs: Query<(&LegendThumb, &mut Node)>,
    mut texts: Query<(&LegendBoxText, &mut Text, &mut TextColor)>,
    mut lit: Local<Option<((u64, u64), Vec<RowLight>)>>,
) {
    let palette = theme.palette();
    let outer = net.outer();
    // Worked out again only when what they read may have moved: the
    // fireable set and the switches, the rows, the mode.
    let key = outer.fireable_key();
    if rows.is_changed() || view_mode.is_changed() || lit.as_ref().is_none_or(|(at, _)| *at != key)
    {
        *lit = Some((key, row_lights(&outer, &rows, view_mode.is_read_only())));
    }
    let lights: &[RowLight] = lit.as_ref().map_or(&[], |(_, lights)| lights);
    let shows_outer = net.shows_outer();
    let linked = |row: usize| {
        shows_outer
            && rows
                .controls
                .get(row)
                .and_then(|control| control.node)
                .and_then(node_selection)
                .is_some_and(|node| node == hovered.0)
    };
    for (row, interaction, mut background) in &mut row_nodes {
        let wanted = if linked(row.0) || *interaction != Interaction::None {
            palette.button_hover.with_alpha(0.5)
        } else {
            Color::NONE
        };
        if background.0 != wanted {
            background.0 = wanted;
        }
    }
    for (widget, interaction, mut background) in &mut buttons {
        let row = widget.row();
        let Some(light) = lights.get(row) else {
            continue;
        };
        let lit = match *widget {
            LegendWidget::Press(_) => light.on,
            LegendWidget::Tab(_, option) => match (rows.controls.get(row), rows.rows.get(row)) {
                (Some(control), Some(state)) => match &control.kind {
                    ControlKind::Select { options } => options
                        .get(option)
                        .is_some_and(|option| state.value == Value::Text(option.clone())),
                    _ => false,
                },
                _ => false,
            },
            _ => false,
        };
        let wanted = match interaction {
            _ if light.dim && !lit => palette.button_idle.with_alpha(DIM),
            Interaction::Pressed => palette.button_active,
            _ if lit && view_mode.is_read_only() => palette.button_active.with_alpha(DIM),
            _ if lit => palette.button_active,
            Interaction::Hovered => palette.button_hover,
            Interaction::None => palette.button_idle,
        };
        if background.0 != wanted {
            background.0 = wanted;
        }
    }
    for (widget, interaction, mut border) in &mut borders {
        let LegendWidget::Box(row) = *widget else {
            continue;
        };
        let dim = lights.get(row).is_some_and(|light| light.dim);
        let colour = match interaction {
            _ if draft.row == Some(row) => palette.button_active,
            _ if dim => palette.button_idle.with_alpha(DIM),
            Interaction::None => palette.button_idle,
            Interaction::Hovered | Interaction::Pressed => palette.button_hover,
        };
        let wanted = BorderColor::all(colour);
        if *border != wanted {
            *border = wanted;
        }
    }
    for (thumb, mut node) in &mut thumbs {
        let (Some(control), Some(state)) = (rows.controls.get(thumb.0), rows.rows.get(thumb.0))
        else {
            continue;
        };
        let ControlKind::Slider { start, stop, .. } = control.kind else {
            continue;
        };
        let n = state.dragging.or(match state.value {
            Value::Number(n) => Some(n),
            _ => None,
        });
        let share = match n {
            Some(n) if stop > start => ((n - start) / (stop - start)).clamp(0.0, 1.0),
            _ => 0.0,
        };
        let left = Val::Percent(100.0 * share as f32);
        if node.left != left {
            node.left = left;
        }
    }
    for (text, mut shown, mut colour) in &mut texts {
        let (wanted, faint) = box_text(&rows, &draft, text.0);
        if shown.0 != wanted {
            shown.0 = wanted;
        }
        let wanted = if faint {
            palette.text.with_alpha(PLACEHOLDER)
        } else {
            palette.text
        };
        if colour.0 != wanted {
            colour.0 = wanted;
        }
    }
}

/// What a row's box shows, and whether faintly: while it is typed in, the
/// end of what was typed and a caret, `Taxi|`; a slider's number, or while
/// its track is pressed the number under the pointer; a text box's text,
/// or its placeholder, faint, while it is empty.
fn box_text(rows: &LegendRows, draft: &LegendDraft, row: usize) -> (String, bool) {
    if draft.row == Some(row) {
        let count = draft.typed.chars().count();
        let tail: String = if count > SHOWN_CHARS {
            let skip = count - SHOWN_CHARS;
            format!("...{}", draft.typed.chars().skip(skip).collect::<String>())
        } else {
            draft.typed.clone()
        };
        return (format!("{tail}|"), false);
    }
    let (Some(control), Some(state)) = (rows.controls.get(row), rows.rows.get(row)) else {
        return (String::new(), false);
    };
    match (&control.kind, &state.value) {
        (ControlKind::Slider { .. }, Value::Number(n)) => {
            (number_text(state.dragging.unwrap_or(*n)), false)
        }
        (ControlKind::Text { placeholder }, _) if state.text.is_empty() => {
            (placeholder.clone().unwrap_or_default(), true)
        }
        _ => (truncate(&state.text, SHOWN_CHARS), false),
    }
}

/// A ring around the node the row under the pointer acts on, in the
/// theme's active colour, so that the canvas lights it. Drawn by
/// [`RenderPlugin`](crate::RenderPlugin), which has gizmos.
pub(crate) fn draw_lit_node(
    mut gizmos: Gizmos,
    rows: Res<LegendRows>,
    index: Res<ViewIndex>,
    layout: Res<Layout>,
    theme: Res<Theme>,
    nodes: Query<&GlobalTransform>,
) {
    let Some(lit) = rows.lit() else {
        return;
    };
    let colour = theme.palette().button_active;
    let entity = match lit {
        Selection::Place(place) => index.places.get(&place),
        Selection::Transition(transition) => index.transitions.get(&transition),
        _ => None,
    };
    let Some(at) = entity.and_then(|&entity| nodes.get(entity).ok()) else {
        return;
    };
    let centre = at.translation().truncate();
    for k in 0..2 {
        let k = k as f32;
        match lit {
            Selection::Place(_) => {
                gizmos
                    .circle_2d(centre, layout.place_radius + 5.0 + k, colour)
                    .resolution(64);
            }
            Selection::Transition(_) => {
                gizmos.rect_2d(
                    centre,
                    layout.transition_size + Vec2::splat(10.0 + 2.0 * k),
                    colour,
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::ecs::system::RunSystemOnce;
    use bevy::time::TimeUpdateStrategy;
    use petritype::control::Control;
    use petritype::style::{PlaceStyle, Rgb, Style};
    use petritype::{NetBuilder, PlaceId, TakeEdge, TransitionId};
    use serde_json::{Value as Json, json};

    use super::*;
    use crate::camera::{UiPointer, ViewCamera};
    use crate::controls::StatusText;
    use crate::mirror::{MirrorPlugin, NetRes};
    use crate::remote::testing::{answer, live_city, live_on};
    use crate::remote::{RemoteNet, ScriptedHandle};
    use crate::run::{Executor, Pace};
    use crate::selection::Inspector;

    /// A traffic light declaring a control of every kind, in this order: a
    /// `fire` button on `Change`, an `enable` toggle on `Go`, a slider, a
    /// select and a text `inject` into `Waiting`; then two this viewer
    /// cannot read, a kind and an action it does not know. `Light` is
    /// filled with its token's colour, and holds red.
    fn five_kinds() -> Json {
        json!({
            "protocol_version": 1, "runtime": "python", "net": "traffic-light",
            "generation": 1, "marking_version": 3, "running": false,
            "topology": {
                "places": [
                    {"name": "Light", "type_name": "Colour", "serializable": true,
                     "style": {"fill": "token"}},
                    {"name": "Waiting", "type_name": "str", "serializable": true},
                    {"name": "Passed", "type_name": "str", "serializable": true},
                ],
                "transitions": [{"name": "Go"}, {"name": "Change"}],
                "edges": [
                    {"place": "Waiting", "transition": "Go", "direction": "in", "kind": "drain"},
                    {"place": "Light", "transition": "Go", "direction": "in", "kind": "snapshot"},
                    {"place": "Passed", "transition": "Go", "direction": "out"},
                    {"place": "Light", "transition": "Change", "direction": "in", "kind": "take"},
                    {"place": "Light", "transition": "Change", "direction": "out"},
                ],
                "controls": [
                    {"name": "change", "label": "Change", "kind": "button", "node": "Change",
                     "action": "fire"},
                    {"name": "go", "label": "Go on", "kind": "toggle", "node": "Go",
                     "action": "enable", "config": {"value": true}},
                    {"name": "speed", "label": "Speed", "kind": "slider",
                     "config": {"start": 0, "stop": 10, "step": 1, "value": 3}},
                    {"name": "mode", "label": "Mode", "kind": "select",
                     "config": {"options": ["calm", "busy"], "value": "calm"}},
                    {"name": "car", "label": "+ Car", "kind": "text", "node": "Waiting",
                     "action": "inject", "config": {"placeholder": "name"}},
                    {"name": "dial", "label": "Dial", "kind": "dial"},
                    {"name": "honk", "label": "Honk", "kind": "button", "action": "honk"},
                ],
            },
            "transitions": {
                "Go": {"enabled": true, "fireable": false, "in_flight": false},
                "Change": {"enabled": true, "fireable": true, "in_flight": false},
            },
            "marking": {"places": {
                "Light": {"count": 1, "tokens": [{"id": "1", "label": "'red'", "color": "#ff6347"}]},
                "Waiting": {"count": 0, "tokens": []},
                "Passed": {"count": 0, "tokens": []},
            }},
        })
    }

    const LIGHT: PlaceId = PlaceId::new(0);
    const WAITING: PlaceId = PlaceId::new(1);
    const GO: TransitionId = TransitionId::new(0);
    const CHANGE: TransitionId = TransitionId::new(1);

    /// The mirror, the bar, its keyboard and the legend, headless, on
    /// `source` (a `NetRes` or a `RemoteNet`), one frame in.
    fn legend_app(source: impl FnOnce(&mut App), view_mode: ViewMode) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_plugins(MirrorPlugin);
        source(&mut app);
        app.insert_resource(view_mode)
            .insert_resource(Executor::Inline)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Theme>()
            .init_resource::<Inspector>()
            .init_resource::<ViewCamera>()
            .init_resource::<UiPointer>();
        crate::controls::build(&mut app);
        app.add_plugins(LegendPlugin);
        app.update();
        app.update();
        app
    }

    fn remote_legend(state: Json, view_mode: ViewMode) -> (App, ScriptedHandle) {
        let (remote, handle) = live_on(state);
        handle.take_sent();
        let app = legend_app(
            move |app| {
                app.insert_resource(remote);
            },
            view_mode,
        );
        (app, handle)
    }

    /// Presses a key for one frame, as a window does: the key for the
    /// keyboards, and what it types for a box.
    fn key(app: &mut App, code: KeyCode, typed: Key) {
        app.world_mut().write_message(KeyboardInput {
            key_code: code,
            logical_key: typed,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(code);
        app.update();
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.release(code);
        keys.clear();
    }

    /// The digit key for row `row`, counted from zero.
    fn digit(app: &mut App, row: usize) {
        let code = DIGITS[row][0];
        key(app, code, Key::Character((row + 1).to_string().into()));
    }

    /// Types `text`, one character a frame.
    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            let typed = if c == ' ' {
                Key::Space
            } else {
                Key::Character(c.to_string().into())
            };
            key(app, KeyCode::KeyA, typed);
        }
    }

    /// Presses the widget `widget` for one frame, with a click of the
    /// mouse, as the pointer does.
    fn press(app: &mut App, widget: LegendWidget) {
        set_widget(app, widget, Interaction::Pressed);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
        mouse.release(MouseButton::Left);
        mouse.clear();
        set_widget(app, widget, Interaction::None);
    }

    fn set_widget(app: &mut App, widget: LegendWidget, to: Interaction) {
        let mut query = app.world_mut().query::<(&LegendWidget, &mut Interaction)>();
        let mut found = false;
        for (shown, mut interaction) in query.iter_mut(app.world_mut()) {
            if *shown == widget {
                interaction.set_if_neq(to);
                found = true;
            }
        }
        assert!(found, "no {widget:?} is drawn");
    }

    /// The params of every `press` sent since the last call.
    fn presses(handle: &ScriptedHandle) -> Vec<Json> {
        handle
            .take_sent()
            .iter()
            .filter_map(|line| serde_json::from_str::<Json>(line).ok())
            .filter(|line| line["method"] == "press")
            .map(|line| line["params"].clone())
            .collect()
    }

    /// The colour a widget is drawn in.
    fn colour_of(app: &mut App, widget: LegendWidget) -> Color {
        let mut query = app.world_mut().query::<(&LegendWidget, &BackgroundColor)>();
        query
            .iter(app.world())
            .find(|(shown, _)| **shown == widget)
            .map(|(_, colour)| colour.0)
            .expect("the widget is drawn")
    }

    /// What row `row`'s box shows.
    fn box_of(app: &mut App, row: usize) -> String {
        let mut query = app.world_mut().query::<(&LegendBoxText, &Text)>();
        query
            .iter(app.world())
            .find(|(text, _)| text.0 == row)
            .map(|(_, text)| text.0.clone())
            .expect("the row has a box")
    }

    fn editing(app: &App) -> Option<usize> {
        app.world().resource::<LegendDraft>().row
    }

    fn note(app: &App) -> Option<String> {
        app.world()
            .resource::<OuterNotes>()
            .press_note()
            .map(str::to_string)
    }

    fn status(app: &mut App) -> String {
        let mut query = app.world_mut().query_filtered::<&Text, With<StatusText>>();
        query
            .iter(app.world())
            .next()
            .map(|text| text.0.clone())
            .unwrap_or_default()
    }

    /// The panel's `display` and `left`, the rows' `display`, and the
    /// header.
    fn panel(app: &mut App) -> (Display, Val, Display, String) {
        let mut root = app.world_mut().query_filtered::<&Node, With<LegendRoot>>();
        let root = root.single(app.world()).expect("one legend");
        let (display, left) = (root.display, root.left);
        let mut body = app.world_mut().query_filtered::<&Node, With<LegendBody>>();
        let rows = body.single(app.world()).expect("one body").display;
        let mut header = app
            .world_mut()
            .query_filtered::<&Text, With<LegendHeaderText>>();
        let header = header.single(app.world()).expect("one header").0.clone();
        (display, left, rows, header)
    }

    #[test]
    fn controls_and_the_place_style_are_read_from_get_state_in_declaration_order() {
        let (mut app, _handle) = remote_legend(five_kinds(), ViewMode::Interactive);
        let (controls, style, plain, colour) = app
            .world_mut()
            .run_system_once(|net: NetReader| {
                let view = net.view();
                let token = view.tokens(LIGHT)[0];
                (
                    view.controls(),
                    view.place_style(LIGHT),
                    view.place_style(WAITING),
                    view.colour(LIGHT, token),
                )
            })
            .expect("the reader runs");
        let names: Vec<&str> = controls.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["change", "go", "speed", "mode", "car"],
            "in declaration order, an unknown kind and an unknown action dropped"
        );
        let change = &controls[0];
        assert_eq!(
            (
                change.label.as_str(),
                &change.kind,
                change.node,
                change.action
            ),
            (
                "Change",
                &ControlKind::Button,
                Some(ControlNode::Transition(CHANGE)),
                Some(Action::Fire)
            )
        );
        assert_eq!(controls[1].node, Some(ControlNode::Transition(GO)));
        assert_eq!(controls[1].initial, Some(Value::Bool(true)));
        assert_eq!(
            controls[2].kind,
            ControlKind::Slider {
                start: 0.0,
                stop: 10.0,
                step: 1.0
            }
        );
        assert_eq!(controls[2].initial, Some(Value::Number(3.0)));
        assert_eq!(
            controls[3].kind,
            ControlKind::Select {
                options: vec!["calm".into(), "busy".into()]
            }
        );
        assert_eq!(controls[3].initial, Some(Value::Text("calm".into())));
        assert_eq!(
            (&controls[4].kind, controls[4].node, controls[4].action),
            (
                &ControlKind::Text {
                    placeholder: Some("name".into())
                },
                Some(ControlNode::Place(WAITING)),
                Some(Action::Inject)
            )
        );
        assert_eq!(style, Some(PlaceStyle::fill_token()));
        assert_eq!(plain, None);
        assert_eq!(colour, Some(Color::srgb_u8(0xff, 0x63, 0x47)));

        // The legend draws them, in order, each with its widget, and keys
        // for all five.
        let (display, left, rows, header) = panel(&mut app);
        assert_eq!(
            (display, left, rows, header.as_str()),
            (Display::Flex, Val::Px(0.0), Display::Flex, "v Controls (5)")
        );
        assert_eq!(box_of(&mut app, 2), "3", "the slider's number");
        assert_eq!(box_of(&mut app, 4), "name", "the text box's placeholder");
    }

    #[test]
    fn every_kind_sends_its_press_by_its_widget_and_by_its_key() {
        let (mut app, handle) = remote_legend(five_kinds(), ViewMode::Interactive);

        // A button sends no value, by its widget and by `1`.
        press(&mut app, LegendWidget::Press(0));
        digit(&mut app, 0);
        assert_eq!(
            presses(&handle),
            [json!({"control": "change"}), json!({"control": "change"})]
        );

        // An `enable` toggle sends the flipped switch of its transition,
        // as the net says it is, not as it was last sent.
        press(&mut app, LegendWidget::Press(1));
        digit(&mut app, 1);
        assert_eq!(
            presses(&handle),
            [
                json!({"control": "go", "value": false}),
                json!({"control": "go", "value": false})
            ]
        );
        handle.push(
            json!({"method": "toggled", "params": {"transition": "Go", "enabled": false,
                   "marking_version": 4, "running": false}})
            .to_string(),
        );
        app.update();
        digit(&mut app, 1);
        assert_eq!(presses(&handle), [json!({"control": "go", "value": true})]);

        // A slider: the track sends where it is released, snapped to the
        // steps; `3` types in its box, `Enter` sends what was typed.
        let mut tracks =
            app.world_mut()
                .query::<(&LegendWidget, &mut Interaction, &mut RelativeCursorPosition)>();
        for (widget, mut interaction, mut cursor) in tracks.iter_mut(app.world_mut()) {
            if *widget == LegendWidget::Track(2) {
                *interaction = Interaction::Pressed;
                cursor.normalized = Some(Vec2::new(0.24, 0.0));
            }
        }
        app.update();
        assert!(presses(&handle).is_empty(), "nothing while it is pressed");
        assert_eq!(box_of(&mut app, 2), "7", "the number under the pointer");
        set_widget(&mut app, LegendWidget::Track(2), Interaction::Hovered);
        app.update();
        assert_eq!(presses(&handle), [json!({"control": "speed", "value": 7})]);
        digit(&mut app, 2);
        assert_eq!(editing(&app), Some(2));
        assert_eq!(box_of(&mut app, 2), "7|");
        key(&mut app, KeyCode::Backspace, Key::Backspace);
        type_text(&mut app, "4.5");
        assert_eq!(box_of(&mut app, 2), "4.5|");
        key(&mut app, KeyCode::Enter, Key::Enter);
        assert_eq!(
            presses(&handle),
            [json!({"control": "speed", "value": 5})],
            "snapped to the slider's steps"
        );
        assert_eq!(editing(&app), None);

        // A select sends the option chosen, by its tab and by `4`, which
        // moves on to the next.
        press(&mut app, LegendWidget::Tab(3, 1));
        digit(&mut app, 3);
        assert_eq!(
            presses(&handle),
            [
                json!({"control": "mode", "value": "busy"}),
                json!({"control": "mode", "value": "calm"})
            ]
        );

        // A text box: `5` types in it, and the keys are its own, the bar's
        // `T` and the legend's digits among them; `Enter` sends, and the
        // text stays.
        digit(&mut app, 4);
        assert_eq!(editing(&app), Some(4));
        let theme = *app.world().resource::<Theme>();
        type_text(&mut app, "Taxi 1");
        key(&mut app, KeyCode::KeyT, Key::Character("t".into()));
        digit(&mut app, 0);
        assert_eq!(
            *app.world().resource::<Theme>(),
            theme,
            "T typed, not pressed"
        );
        assert_eq!(box_of(&mut app, 4), "Taxi 1t1|");
        key(&mut app, KeyCode::Backspace, Key::Backspace);
        key(&mut app, KeyCode::Backspace, Key::Backspace);
        key(&mut app, KeyCode::Enter, Key::Enter);
        assert_eq!(
            presses(&handle),
            [json!({"control": "car", "value": "Taxi 1"})],
            "the digit was typed, not pressed"
        );
        assert_eq!(box_of(&mut app, 4), "Taxi 1");
        // Its `send` button sends it again; `Escape` gives back the last
        // value sent; a click elsewhere keeps what was typed, for `send`.
        press(&mut app, LegendWidget::Send(4));
        assert_eq!(
            presses(&handle),
            [json!({"control": "car", "value": "Taxi 1"})]
        );
        press(&mut app, LegendWidget::Box(4));
        type_text(&mut app, "!");
        key(&mut app, KeyCode::Escape, Key::Escape);
        assert_eq!(box_of(&mut app, 4), "Taxi 1");
        press(&mut app, LegendWidget::Box(4));
        key(&mut app, KeyCode::Backspace, Key::Backspace);
        press(&mut app, LegendWidget::Press(0));
        assert_eq!(editing(&app), None, "a click elsewhere stops typing");
        assert_eq!(box_of(&mut app, 4), "Taxi ");
        press(&mut app, LegendWidget::Send(4));
        assert_eq!(
            presses(&handle),
            [
                json!({"control": "change"}),
                json!({"control": "car", "value": "Taxi "})
            ]
        );
        assert!(presses(&handle).is_empty(), "nothing more");
    }

    #[test]
    fn an_answer_of_nothing_and_an_error_are_noted_on_the_status_line_with_the_label() {
        let (mut app, handle) = remote_legend(five_kinds(), ViewMode::Interactive);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            100,
        )));
        press(&mut app, LegendWidget::Press(0));
        answer(
            &handle,
            json!({"status": "nothing", "reason": "Change is not fireable", "marking_version": 3}),
        );
        app.update();
        assert_eq!(
            note(&app).as_deref(),
            Some("Change: Change is not fireable")
        );
        app.update();
        assert!(
            status(&mut app).starts_with("Change: Change is not fireable   fired: 0"),
            "{}",
            status(&mut app)
        );

        // An error, its message with the control's label; a later
        // `pressed` leaves it.
        digit(&mut app, 4);
        key(&mut app, KeyCode::Enter, Key::Enter);
        let (id, _, params) = handle.sent_requests().pop().expect("a press");
        assert_eq!(params, json!({"control": "car", "value": ""}));
        handle.take_sent();
        handle.push(
            json!({"id": id, "error": {"code": "invalid_params", "message": "a name, please"}})
                .to_string(),
        );
        app.update();
        assert_eq!(note(&app).as_deref(), Some("+ Car: a name, please"));
        press(&mut app, LegendWidget::Press(0));
        answer(&handle, json!({"status": "pressed", "marking_version": 4}));
        app.update();
        assert_eq!(note(&app).as_deref(), Some("+ Car: a name, please"));
        // Gone after three seconds.
        for _ in 0..31 {
            app.update();
        }
        assert_eq!(note(&app), None);
        assert!(status(&mut app).starts_with("fired: 0"));
    }

    #[test]
    fn a_fire_row_is_lit_while_its_transition_can_fire_and_read_only_dims_and_sends_nothing() {
        let (mut app, handle) = remote_legend(five_kinds(), ViewMode::Interactive);
        let palette = app.world().resource::<Theme>().palette();
        let dim = palette.button_idle.with_alpha(DIM);
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            palette.button_idle
        );
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(1)),
            palette.button_active,
            "the `enable` toggle on, Go being switched on"
        );
        assert_eq!(
            colour_of(&mut app, LegendWidget::Tab(3, 0)),
            palette.button_active
        );
        assert_eq!(
            colour_of(&mut app, LegendWidget::Tab(3, 1)),
            palette.button_idle
        );

        handle.push(
            json!({"method": "fireable", "params": {"transitions": ["Go"],
                   "marking_version": 3, "running": false}})
            .to_string(),
        );
        app.update();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            dim,
            "Change cannot fire"
        );
        assert_eq!(
            colour_of(&mut app, LegendWidget::Send(4)),
            palette.button_idle
        );
        press(&mut app, LegendWidget::Press(0));
        assert_eq!(
            presses(&handle),
            [json!({"control": "change"})],
            "a dim row still sends: the net says it did nothing"
        );
        handle.push(
            json!({"method": "fireable", "params": {"transitions": ["Change"],
                   "marking_version": 3, "running": false}})
            .to_string(),
        );
        app.update();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            palette.button_idle
        );

        // Read-only: every row dim, and nothing sent, by key or widget.
        *app.world_mut().resource_mut::<ViewMode>() = ViewMode::ReadOnly;
        app.update();
        for widget in [
            LegendWidget::Press(0),
            LegendWidget::Press(1),
            LegendWidget::Tab(3, 1),
            LegendWidget::Send(4),
        ] {
            assert_ne!(colour_of(&mut app, widget).alpha(), 1.0, "{widget:?} dim");
            press(&mut app, widget);
        }
        for row in 0..5 {
            digit(&mut app, row);
        }
        press(&mut app, LegendWidget::Box(4));
        assert_eq!(editing(&app), None, "no typing either");
        assert!(presses(&handle).is_empty());
    }

    #[test]
    fn a_row_lights_its_node_and_a_node_its_rows() {
        let (mut app, _handle) = remote_legend(five_kinds(), ViewMode::Interactive);
        set_widget(&mut app, LegendWidget::Press(0), Interaction::Hovered);
        app.update();
        assert_eq!(
            app.world().resource::<Hovered>().0,
            Selection::Transition(CHANGE)
        );
        assert_eq!(
            app.world().resource::<LegendRows>().lit(),
            Some(Selection::Transition(CHANGE))
        );
        set_widget(&mut app, LegendWidget::Press(0), Interaction::None);
        app.update();
        assert_eq!(app.world().resource::<Hovered>().0, Selection::None);
        assert_eq!(app.world().resource::<LegendRows>().lit(), None);

        // The canvas's hover on `Waiting` lights the row of `+ Car` alone.
        app.world_mut().resource_mut::<Hovered>().0 = Selection::Place(WAITING);
        app.update();
        let mut rows = app.world_mut().query::<(&LegendRow, &BackgroundColor)>();
        let lit: Vec<usize> = rows
            .iter(app.world())
            .filter(|(_, colour)| colour.0 != Color::NONE)
            .map(|(row, _)| row.0)
            .collect();
        assert_eq!(lit, [4]);
        assert_eq!(
            app.world().resource::<Hovered>().0,
            Selection::Place(WAITING),
            "the canvas's hover is the canvas's"
        );
    }

    #[test]
    fn the_legend_keeps_the_outer_nets_controls_while_the_canvas_shows_an_inner_net() {
        use crate::remote::testing::{CABIN, cabin, city};
        let mut state = city(3);
        state["topology"]["controls"] = json!([
            {"name": "board", "label": "Board", "kind": "button", "node": "Board Depot",
             "action": "fire"},
        ]);
        let (mut app, handle) = remote_legend(state, ViewMode::Interactive);
        assert_eq!(panel(&mut app).3, "v Controls (1)");
        let (depot, bus) = (PlaceId::new(0), petritype::TokenId::new(1));
        assert!(
            app.world_mut()
                .resource_mut::<RemoteNet>()
                .descend(depot, bus)
        );
        app.update();
        let (id, _, params) = handle.sent_requests().pop().expect("the cabin asked for");
        assert_eq!(params, json!({"nested_id": CABIN}));
        handle.take_sent();
        handle.push(json!({"id": id, "result": cabin(2)}).to_string());
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<RemoteNet>().net_name(),
            Some("cabin")
        );
        assert_eq!(
            panel(&mut app).3,
            "v Controls (1)",
            "the outer net's, as the bar stays"
        );
        // Its node is the outer net's: nothing on the inner canvas is lit.
        set_widget(&mut app, LegendWidget::Press(0), Interaction::Hovered);
        app.update();
        assert_eq!(app.world().resource::<Hovered>().0, Selection::None);
        assert_eq!(app.world().resource::<LegendRows>().lit(), None);
        // And a press goes to the outer net, which `press` always names.
        press(&mut app, LegendWidget::Press(0));
        assert_eq!(presses(&handle), [json!({"control": "board"})]);
    }

    #[test]
    fn a_net_without_controls_shows_no_legend() {
        let (remote, _handle) = live_city(3);
        let mut app = legend_app(
            move |app| {
                app.insert_resource(remote);
            },
            ViewMode::Interactive,
        );
        assert_eq!(panel(&mut app).0, Display::None);
        assert!(app.world().resource::<LegendRows>().controls.is_empty());
    }

    // ----- a net in process ---------------------------------------------------

    /// A lamp, red or green, a queue that `Serve` empties into `Served`,
    /// and a log: the lamp coloured and filling its place, and a control
    /// of every kind. `Change` turns the lamp; `serve` fires `Serve`; `lamp`
    /// switches `Change` on and off; `speed` and `mode` write to the log;
    /// `car` puts a car in the queue, named as typed.
    fn lamp_net() -> petritype::Net {
        let mut b = NetBuilder::new();
        let lamp = b.place::<String>("Lamp");
        let queue = b.place::<String>("Queue");
        let served = b.place::<String>("Served");
        let log = b.place::<String>("Log");
        b.seed(lamp, ["red".to_string()]);
        b.style(lamp, |colour: &String| {
            Style::default().with_colour(match colour.as_str() {
                "red" => Rgb(0xff, 0x63, 0x47),
                _ => Rgb(0x32, 0xcd, 0x32),
            })
        });
        b.place_style(lamp, PlaceStyle::fill_token());
        let change = b
            .transition("Change", (TakeEdge(lamp),), (lamp,), |colour: String| {
                (if colour == "red" { "green" } else { "red" }.to_string(),)
            })
            .id();
        let serve = b
            .transition("Serve", (TakeEdge(queue),), (served,), |car: String| (car,))
            .id();
        b.control(Control::fire("serve", "Serve", serve));
        b.control(Control::enable("lamp", "Lamp on", change));
        b.control(Control::slider(
            "speed",
            "Speed",
            0.0,
            10.0,
            1.0,
            3.0,
            move |net, value| {
                if let Value::Number(n) = value {
                    net.put(log, format!("speed {n}"));
                }
                Ok(petritype::control::Pressed::Applied)
            },
        ));
        b.control(Control::select(
            "mode",
            "Mode",
            ["calm", "busy"],
            "calm",
            move |net, value| {
                if let Value::Text(mode) = value {
                    net.put(log, format!("mode {mode}"));
                }
                Ok(petritype::control::Pressed::Applied)
            },
        ));
        b.control(
            Control::inject("car", "+ Car", queue, |value, _| match value {
                Value::Text(name) => name,
                _ => String::new(),
            })
            .with_kind(ControlKind::Text {
                placeholder: Some("name".into()),
            }),
        );
        b.build().expect("the lamp builds")
    }

    const LAMP: PlaceId = PlaceId::new(0);
    const QUEUE: PlaceId = PlaceId::new(1);
    const LOG: PlaceId = PlaceId::new(3);
    const LAMP_CHANGE: TransitionId = TransitionId::new(0);

    fn local_legend(view_mode: ViewMode) -> App {
        legend_app(
            |app| {
                app.insert_resource(NetRes(lamp_net()));
            },
            view_mode,
        )
    }

    /// The labels of `place`'s tokens, as the view reads them.
    fn labels(app: &mut App, place: PlaceId) -> Vec<String> {
        app.world_mut()
            .run_system_once(move |net: NetReader| {
                let view = net.view();
                view.tokens(place)
                    .into_iter()
                    .filter_map(|token| view.label(place, token))
                    .collect::<Vec<String>>()
            })
            .expect("the reader runs")
    }

    fn lamp_colour(app: &mut App) -> Option<Color> {
        app.world_mut()
            .run_system_once(|net: NetReader| {
                let view = net.view();
                let token = *view.tokens(LAMP).first()?;
                view.colour(LAMP, token)
            })
            .expect("the reader runs")
    }

    /// How many token entities the view has in `place`.
    fn drawn(app: &mut App, place: PlaceId) -> usize {
        let mut query = app.world_mut().query::<&crate::view::TokenView>();
        query
            .iter(app.world())
            .filter(|view| view.place == place)
            .count()
    }

    #[test]
    fn a_net_in_process_is_pressed_through_its_legend_by_widget_and_by_key() {
        let mut app = local_legend(ViewMode::Interactive);
        assert_eq!(
            lamp_colour(&mut app),
            Some(Color::srgb_u8(0xff, 0x63, 0x47)),
            "a local token coloured by its place's style"
        );
        assert_eq!(panel(&mut app).3, "v Controls (5)");

        // `serve`, a fire button: nothing to serve, so nothing, said on the
        // status line with its label.
        press(&mut app, LegendWidget::Press(0));
        assert_eq!(note(&app).as_deref(), Some("Serve: Serve is not fireable"));

        // `car`, a text inject: `5`, a name, `Enter`; the queue holds it,
        // and the view draws it.
        digit(&mut app, 4);
        type_text(&mut app, "Ada");
        key(&mut app, KeyCode::Enter, Key::Enter);
        app.update();
        assert_eq!(labels(&mut app, QUEUE), ["\"Ada\""]);
        assert_eq!(drawn(&mut app, QUEUE), 1);
        press(&mut app, LegendWidget::Send(4));
        app.update();
        assert_eq!(labels(&mut app, QUEUE), ["\"Ada\"", "\"Ada\""]);

        // `serve` again, by `1`: Serve fires now, and the view follows.
        digit(&mut app, 0);
        app.update();
        assert_eq!(labels(&mut app, QUEUE), ["\"Ada\""]);
        assert_eq!(drawn(&mut app, QUEUE), 1);

        // `lamp`, an enable toggle: `2` switches Change off, and the row
        // shows it off; the widget switches it on again.
        digit(&mut app, 1);
        let enabled = |app: &mut App| {
            app.world_mut()
                .run_system_once(|net: NetReader| net.view().is_enabled(LAMP_CHANGE))
                .expect("the reader runs")
        };
        assert!(!enabled(&mut app));
        let palette = app.world().resource::<Theme>().palette();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(1)),
            palette.button_idle.with_alpha(DIM)
        );
        press(&mut app, LegendWidget::Press(1));
        assert!(enabled(&mut app));

        // `speed` and `mode`: the slider's box by `3`, the select by its
        // tab and by `4`.
        digit(&mut app, 2);
        key(&mut app, KeyCode::Backspace, Key::Backspace);
        type_text(&mut app, "9");
        key(&mut app, KeyCode::Enter, Key::Enter);
        press(&mut app, LegendWidget::Tab(3, 1));
        digit(&mut app, 3);
        app.update();
        assert_eq!(
            labels(&mut app, LOG),
            ["\"speed 9\"", "\"mode busy\"", "\"mode calm\""]
        );

        // Step fires Change, and the new colour is read on the new token.
        app.world_mut()
            .resource_mut::<crate::run::Stepper>()
            .request_step();
        for _ in 0..6 {
            app.update();
        }
        assert_eq!(labels(&mut app, LAMP), ["\"green\""]);
        assert_eq!(
            lamp_colour(&mut app),
            Some(Color::srgb_u8(0x32, 0xcd, 0x32))
        );
    }

    #[test]
    fn l_and_the_header_fold_the_legend_which_moves_right_of_the_open_filter_bar() {
        let mut app = local_legend(ViewMode::ReadOnly);
        assert_eq!(
            panel(&mut app),
            (
                Display::Flex,
                Val::Px(0.0),
                Display::Flex,
                "v Controls (5)".to_string()
            ),
            "open at first, under the bar"
        );
        key(&mut app, KeyCode::KeyL, Key::Character("l".into()));
        app.update();
        assert!(!app.world().resource::<Legend>().open);
        assert_eq!(
            panel(&mut app),
            (
                Display::Flex,
                Val::Px(0.0),
                Display::None,
                "> Controls (5)".to_string()
            ),
            "folded to its header, read-only too"
        );
        let mut header = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in header.iter_mut(app.world_mut()) {
            if *button == ControlButton::Legend {
                *interaction = Interaction::Pressed;
            }
        }
        app.update();
        app.update();
        assert!(
            app.world().resource::<Legend>().open,
            "the header unfolds it"
        );
        assert_eq!(panel(&mut app).2, Display::Flex);

        app.world_mut().resource_mut::<FilterBar>().open = true;
        app.update();
        assert_eq!(
            panel(&mut app).1,
            Val::Px(FILTER_BAR_WIDTH),
            "beside the filter bar"
        );
        app.world_mut().resource_mut::<FilterBar>().open = false;
        app.update();
        assert_eq!(panel(&mut app).1, Val::Px(0.0));
    }

    #[test]
    fn a_slider_snaps_to_its_steps_and_its_number_reads_plainly() {
        assert_eq!(snap(7.4, 0.0, 10.0, 1.0), 7.0);
        assert_eq!(snap(0.30000000000000004, 0.0, 1.0, 0.1), 0.3);
        assert_eq!(snap(12.0, 0.0, 10.0, 1.0), 10.0);
        assert_eq!(snap(-3.0, 0.0, 10.0, 1.0), 0.0);
        assert_eq!(snap(f64::NAN, 2.0, 10.0, 1.0), 2.0);
        assert_eq!(number_text(7.0), "7");
        assert_eq!(number_text(0.25), "0.25");
        assert_eq!(number_text(-1.5), "-1.5");
        assert_eq!(header_text(true, 2), "v Controls (2)");
        assert_eq!(header_text(false, 2), "> Controls (2)");
    }

    // ----- what Bevy UI makes of the panels -----------------------------------

    /// Bevy UI's layout and clipping, headless, on a 1280 by 720 target, as
    /// `bevy_ui`'s own layout tests set it up: where each node is, how big,
    /// and what clips it. (No text is measured: a text node has no size.)
    fn with_ui_layout(app: &mut App) {
        use bevy::app::{HierarchyPropagatePlugin, PropagateSet};
        use bevy::camera::{ComputedCameraValues, RenderTargetInfo, Viewport};
        use bevy::ui::update::{propagate_ui_target_cameras, update_clipping_system};
        use bevy::ui::{
            ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiScale, ui_layout_system,
        };
        app.add_plugins(HierarchyPropagatePlugin::<ComputedUiTargetCamera>::new(
            PostUpdate,
        ))
        .add_plugins(HierarchyPropagatePlugin::<ComputedUiRenderTargetInfo>::new(
            PostUpdate,
        ))
        .init_resource::<UiScale>()
        .init_resource::<bevy::ui::ui_surface::UiSurface>()
        .init_resource::<bevy::text::TextPipeline>()
        .init_resource::<bevy::text::FontCx>()
        .init_resource::<bevy::text::ScaleCx>()
        .add_systems(
            PostUpdate,
            (
                ApplyDeferred,
                propagate_ui_target_cameras,
                ui_layout_system,
                update_clipping_system,
            )
                .chain(),
        )
        .configure_sets(
            PostUpdate,
            PropagateSet::<ComputedUiTargetCamera>::default()
                .after(propagate_ui_target_cameras)
                .before(ui_layout_system),
        )
        .configure_sets(
            PostUpdate,
            PropagateSet::<ComputedUiRenderTargetInfo>::default()
                .after(propagate_ui_target_cameras)
                .before(ui_layout_system),
        );
        let size = UVec2::new(1280, 720);
        app.world_mut().spawn((
            Camera2d,
            Camera {
                computed: ComputedCameraValues {
                    target_info: Some(RenderTargetInfo {
                        physical_size: size,
                        scale_factor: 1.0,
                    }),
                    ..default()
                },
                viewport: Some(Viewport {
                    physical_size: size,
                    ..default()
                }),
                ..default()
            },
        ));
    }

    /// Whether `entity` and every ancestor are displayed.
    fn displayed(world: &World, entity: Entity) -> bool {
        std::iter::successors(Some(entity), |e| {
            world.get::<ChildOf>(*e).map(ChildOf::parent)
        })
        .all(|e| {
            world
                .get::<Node>(e)
                .is_none_or(|node| node.display != Display::None)
        })
    }

    /// The global stacking context a node is drawn in: its own or its
    /// nearest ancestor's `GlobalZIndex`, 0 without one.
    fn global_z(world: &World, entity: Entity) -> i32 {
        std::iter::successors(Some(entity), |e| {
            world.get::<ChildOf>(*e).map(ChildOf::parent)
        })
        .find_map(|e| world.get::<GlobalZIndex>(e).map(|z| z.0))
        .unwrap_or(0)
    }

    /// Where a node is laid out, in the target's pixels.
    fn laid_out(world: &World, entity: Entity) -> Option<Rect> {
        let computed = world.get::<bevy::ui::ComputedNode>(entity)?;
        let at = world.get::<bevy::ui::UiGlobalTransform>(entity)?;
        Some(Rect::from_center_size(at.translation, computed.size))
    }

    /// Whether a node is shown whole: displayed, laid out at a size, cut by
    /// no clip it inherits, and with nothing displayed over it, that is, no
    /// node outside it, overlapping it, drawn in a higher global stacking
    /// context. Says what is wrong otherwise.
    fn shown_whole(app: &mut App, entity: Entity) -> Result<Rect, String> {
        let world = app.world_mut();
        if !displayed(world, entity) {
            return Err("not displayed".into());
        }
        let rect = laid_out(world, entity).ok_or("not laid out")?;
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return Err(format!("laid out at no size: {rect:?}"));
        }
        if let Some(clip) = world.get::<bevy::ui::CalculatedClip>(entity)
            && clip.clip.intersect(rect) != rect
        {
            return Err(format!("{rect:?} clipped to {:?}", clip.clip));
        }
        let z = global_z(world, entity);
        let mut nodes = world.query_filtered::<Entity, With<Node>>();
        let others: Vec<Entity> = nodes.iter(world).collect();
        let over: Vec<String> = others
            .into_iter()
            .filter(|&other| {
                !std::iter::successors(Some(other), |e| {
                    world.get::<ChildOf>(*e).map(ChildOf::parent)
                })
                .any(|e| e == entity)
                    && displayed(world, other)
                    && global_z(world, other) > z
                    && laid_out(world, other).is_some_and(|r| !r.intersect(rect).is_empty())
            })
            .map(|other| {
                world
                    .get::<Name>(other)
                    .map_or(format!("{other:?}"), Name::to_string)
            })
            .collect();
        if over.is_empty() {
            Ok(rect)
        } else {
            Err(format!("covered by {over:?}"))
        }
    }

    #[test]
    fn the_speed_panel_drops_down_whole_below_the_bar_with_the_legend_there() {
        use crate::speed::{SpeedPanel, SpeedPanelRoot};
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout(&mut app);
        app.update();
        let legend = app
            .world_mut()
            .query_filtered::<Entity, With<LegendRoot>>()
            .single(app.world())
            .expect("one legend");
        shown_whole(&mut app, legend).expect("the legend is there");

        let mut buttons = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in buttons.iter_mut(app.world_mut()) {
            if *button == ControlButton::Speed {
                *interaction = Interaction::Pressed;
            }
        }
        app.update();
        app.update();
        assert!(app.world().resource::<SpeedPanel>().open);
        let panel = app
            .world_mut()
            .query_filtered::<Entity, With<SpeedPanelRoot>>()
            .single(app.world())
            .expect("one speed panel");
        let rect = shown_whole(&mut app, panel).unwrap_or_else(|why| panic!("the panel: {why}"));
        let speed = app
            .world_mut()
            .query::<(Entity, &ControlButton)>()
            .iter(app.world())
            .find(|(_, button)| **button == ControlButton::Speed)
            .map(|(entity, _)| entity)
            .expect("the Speed button");
        let button = laid_out(app.world(), speed).expect("the button is laid out");
        assert!(
            rect.min.y >= button.max.y,
            "under the Speed button: {rect:?}, the button {button:?}"
        );
    }
}
