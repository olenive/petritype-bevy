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

use crate::camera::canvas_left_inset;
use crate::controls::{
    BAR_FONT_SIZE, BAR_HEIGHT, ControlButton, button_bundle, label_bundle, truncate,
};
use crate::convert::ToBevy;
use crate::filter::FilterBar;
use crate::inner_views::Hovered;
use crate::mirror::{LayoutRes, MirrorSystems};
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
        self.lit.clone()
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
    if let Some(node) = &wanted {
        hovered.set_if_neq(Hovered(node.clone()));
    } else if let Some(lit) = &rows.lit
        && hovered.0 == *lit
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
    // The canvas's left edge, as the history's frame takes it.
    let left = Val::Px(canvas_left_inset(filter_bar.open));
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
/// theme's active colour, so that the canvas lights it; around the box of
/// the closed group hiding it, when one does (DESIGN §3.13). Drawn by
/// [`RenderPlugin`](crate::RenderPlugin), which has gizmos.
pub(crate) fn draw_lit_node(
    mut gizmos: Gizmos,
    rows: Res<LegendRows>,
    index: Res<ViewIndex>,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    nodes: Query<&GlobalTransform>,
) {
    let Some(lit) = rows.lit() else {
        return;
    };
    let colour = theme.palette().button_active;
    let node = match lit {
        Selection::Place(place) => Some(crate::LayoutNode::Place(place)),
        Selection::Transition(transition) => Some(crate::LayoutNode::Transition(transition)),
        _ => None,
    };
    if let Some(group) = node.and_then(|node| layout.hidden_in(node)) {
        for k in 0..2 {
            crate::render::group_outline(
                &mut gizmos,
                &layout,
                group,
                Vec2::ZERO,
                5.0 + k as f32,
                colour,
            );
        }
        return;
    }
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
            Selection::Place(place) => {
                crate::render::place_outline(&mut gizmos, &layout, place, centre, 5.0 + k, colour);
            }
            Selection::Transition(_) => {
                gizmos.rect_2d(
                    centre,
                    layout.transition_size.to_bevy() + Vec2::splat(10.0 + 2.0 * k),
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
    use crate::LayoutNode;
    use crate::camera::{UiPointer, ViewCamera};
    use crate::controls::StatusText;
    use crate::filter_bar::FILTER_BAR_WIDTH;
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
            "protocol_version": 2, "runtime": "python", "net": "traffic-light",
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

    /// The mirror, the thumbnail's model, the bar, its keyboard and the
    /// legend, headless, on `source` (a `NetRes` or a `RemoteNet`), one
    /// frame in.
    fn legend_app(source: impl FnOnce(&mut App), view_mode: ViewMode) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins((MirrorPlugin, crate::thumbnail::ThumbnailPlugin));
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

    /// The entity named `name`, the first there is.
    fn named(app: &mut App, name: &str) -> Entity {
        app.world_mut()
            .query::<(Entity, &Name)>()
            .iter(app.world())
            .find(|(_, n)| n.as_str() == name)
            .map(|(entity, _)| entity)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    /// Sets `entity`'s `Interaction` as Bevy UI would for the pointer where
    /// it is.
    fn set_interaction(app: &mut App, entity: Entity, interaction: Interaction) {
        app.world_mut()
            .get_mut::<Interaction>(entity)
            .expect("an interaction")
            .set_if_neq(interaction);
    }

    /// A primary window of 1280 by 720, the size of [`with_ui_layout`]'s
    /// target, whose height caps the settings window.
    fn primary_window(app: &mut App) {
        app.world_mut()
            .spawn((Window::default(), bevy::window::PrimaryWindow));
    }

    /// The canvas's grid, columns by rows.
    fn grid_size(app: &App) -> (usize, usize) {
        app.world()
            .resource::<crate::thumbnail::Activities>()
            .canvas()
            .map(|shown| (shown.grid().columns(), shown.grid().rows()))
            .expect("the canvas's activity")
    }

    #[test]
    fn the_thumbnail_panel_its_controls_and_the_settings_window_sit_whole_at_the_bottom_right_clear_of_the_bar_and_the_legend()
     {
        use crate::activity_window::{ActivityWindow, ActivityWindowRoot};
        use crate::camera::INSPECTOR_WIDTH;
        use crate::thumbnail_panel::{
            CONTROLS_GAP, CONTROLS_HEIGHT, CONTROLS_WIDTH, CellSize, ControlsBox, ControlsRoot,
            LABEL_GAP, LINE_HEIGHT, MIN_HEIGHT, MIN_WIDTH, PADDING, PictureLabel,
            ThumbnailPanelRoot, ThumbnailPicture,
        };
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout(&mut app);
        primary_window(&mut app);
        app.world_mut().resource_mut::<ActivityWindow>().open = true;
        app.update();
        let bar = named(&mut app, "petritype control bar");
        let bar = laid_out(app.world(), bar).expect("the bar is laid out");
        let legend = only::<LegendRoot>(&mut app);
        let legend = shown_whole(&mut app, legend).expect("the legend is there");
        let (panel, picture, label, window, controls, boxed) = (
            only::<ThumbnailPanelRoot>(&mut app),
            only::<ThumbnailPicture>(&mut app),
            only::<PictureLabel>(&mut app),
            only::<ActivityWindowRoot>(&mut app),
            only::<ControlsRoot>(&mut app),
            only::<ControlsBox>(&mut app),
        );
        let clear = |what: &str, at: Rect| {
            assert!(
                at.intersect(bar).is_empty(),
                "{what} {at:?} clear of the bar {bar:?}"
            );
            assert!(
                at.intersect(legend).is_empty(),
                "{what} {at:?} clear of the legend {legend:?}"
            );
            assert!(
                at.min.x >= 0.0 && at.min.y >= 0.0 && at.max.x <= 1280.0 && at.max.y <= 720.0,
                "{what} on the target: {at:?}"
            );
        };
        let panel_at =
            shown_whole(&mut app, panel).unwrap_or_else(|why| panic!("the panel: {why}"));
        let window_at =
            shown_whole(&mut app, window).unwrap_or_else(|why| panic!("the window: {why}"));
        clear("the panel", panel_at);
        clear("the window", window_at);
        assert!(
            panel_at.intersect(window_at).is_empty() && window_at.max.y <= panel_at.min.y,
            "the window {window_at:?} above the panel {panel_at:?}"
        );
        assert!(
            panel_at.max.x >= 1280.0 - 16.0 && panel_at.max.y >= 720.0 - 16.0,
            "at the bottom-right corner: {panel_at:?}"
        );

        // Nothing hovers: the controls are not displayed and take no room.
        // The panel is the thumbnail and its padding, at least its floors,
        // with the thumbnail centred. With the panes' pictures on, the row
        // is the canvas's picture and its label under it, a gap between,
        // the two centred on each other, and the panel is the row and its
        // padding with the row centred; with them off, the picture alone.
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let labelled = |app: &mut App| shown_whole(app, label).ok();
        let fits = |panel: Rect, picture: Rect, label: Option<Rect>| {
            let row = match label {
                Some(label) => Rect::from_corners(
                    Vec2::new(picture.min.x.min(label.min.x), picture.min.y),
                    Vec2::new(picture.max.x.max(label.max.x), label.max.y),
                ),
                None => picture,
            };
            let under = label.is_none_or(|label| {
                near(label.min.y, picture.max.y + LABEL_GAP)
                    && near(label.height(), LINE_HEIGHT)
                    && (label.center().x - picture.center().x).abs() <= 0.5
            });
            let width = MIN_WIDTH.max(row.width() + 2.0 * PADDING);
            let height = MIN_HEIGHT.max(row.height() + 2.0 * PADDING);
            // Centred to the pixel: the layout rounds to whole pixels.
            let off = (panel.center() - row.center()).abs().max_element();
            under && near(panel.width(), width) && near(panel.height(), height) && off <= 0.5
        };
        let at = |app: &mut App| {
            let panel_at = shown_whole(app, panel).unwrap_or_else(|why| panic!("the panel: {why}"));
            let picture_at =
                shown_whole(app, picture).unwrap_or_else(|why| panic!("the thumbnail: {why}"));
            (panel_at, picture_at)
        };
        let hover = |app: &mut App, over: Interaction| {
            set_interaction(app, panel, over);
            app.update();
        };
        let displayed_as = |app: &App| app.world().get::<Node>(controls).map(|node| node.display);
        let (columns, rows) = grid_size(&app);
        // A thumbnail wider than the box, which is centred on the panel; the
        // default fit; and a pixel a cell, the panel at its floors, where the
        // box centred would cross the canvas's right edge.
        let wide = (CONTROLS_WIDTH as u32).div_ceil(columns as u32);
        // As before the row with the panes' pictures off, and with them on
        // and no pane open, the canvas's picture labelled.
        for panes in [false, true] {
            app.world_mut()
                .resource_mut::<crate::ThumbnailPanel>()
                .thumbnails_for_panes = panes;
            for (fit, what) in [
                (CellSize::Fixed(wide), "wider than the box"),
                (CellSize::default(), "the default fit"),
                (CellSize::Fixed(1), "a pixel a cell"),
            ] {
                app.world_mut().resource_mut::<crate::ThumbnailPanel>().fit = fit;
                hover(&mut app, Interaction::None);
                assert_eq!(
                    displayed_as(&app),
                    Some(Display::None),
                    "{what}: nothing hovers"
                );
                assert!(shown_whole(&mut app, boxed).is_err(), "{what}: no room");
                let (panel_at, picture_at) = at(&mut app);
                let label_at = labelled(&mut app);
                assert_eq!(label_at.is_some(), panes, "{what}: labelled while on");
                assert!(
                    fits(panel_at, picture_at, label_at),
                    "{what}: the panel {panel_at:?} round the thumbnail {picture_at:?} and its label {label_at:?}"
                );
                // Over the panel, the controls show above it, their box's bottom
                // the gap above the panel's top, clear of the thumbnail, and the
                // panel keeps its size.
                hover(&mut app, Interaction::Hovered);
                let box_at = shown_whole(&mut app, boxed)
                    .unwrap_or_else(|why| panic!("{what}: the box: {why}"));
                let window_at = shown_whole(&mut app, window)
                    .unwrap_or_else(|why| panic!("{what}: the window: {why}"));
                assert_eq!(
                    at(&mut app),
                    (panel_at, picture_at),
                    "{what}: no room taken"
                );
                assert!(
                    near(box_at.width(), CONTROLS_WIDTH) && near(box_at.height(), CONTROLS_HEIGHT),
                    "{what}: the box {box_at:?} {CONTROLS_WIDTH} by {CONTROLS_HEIGHT}"
                );
                assert!(
                    near(box_at.max.y, panel_at.min.y - CONTROLS_GAP),
                    "{what}: the box {box_at:?} {CONTROLS_GAP} above the panel {panel_at:?}"
                );
                assert!(
                    box_at.intersect(panel_at).is_empty()
                        && box_at.intersect(picture_at).is_empty(),
                    "{what}: the box {box_at:?} clear of the thumbnail {picture_at:?}"
                );
                // Centred on the panel to the pixel while that keeps it on the
                // canvas, the gap inside its right edge otherwise.
                let centred_right = panel_at.center().x + CONTROLS_WIDTH / 2.0;
                if centred_right <= 1280.0 - CONTROLS_GAP + 0.5 {
                    assert!(
                        (box_at.center().x - panel_at.center().x).abs() <= 0.5,
                        "{what}: the box {box_at:?} centred on the panel {panel_at:?}"
                    );
                } else {
                    assert!(
                        near(box_at.max.x, 1280.0 - CONTROLS_GAP),
                        "{what}: the box {box_at:?} the gap inside the canvas's right edge"
                    );
                }
                clear("the controls", box_at);
                clear("the window", window_at);
                assert!(
                    window_at.max.y <= box_at.min.y,
                    "{what}: the window {window_at:?} above the controls {box_at:?}"
                );
                match what {
                    "wider than the box" => assert!(
                        panel_at.width() > CONTROLS_WIDTH
                            && (box_at.center().x - panel_at.center().x).abs() <= 0.5,
                        "the panel {panel_at:?} wider than the box {box_at:?}, centred"
                    ),
                    "a pixel a cell" => assert!(
                        panel_at.width() < CONTROLS_WIDTH && box_at.min.x < panel_at.min.x,
                        "the box {box_at:?} overhangs the panel {panel_at:?}"
                    ),
                    _ => {}
                }
            }
            let tiny = at(&mut app);
            let label_height = if panes { LABEL_GAP + LINE_HEIGHT } else { 0.0 };
            assert!(
                near(tiny.0.width(), MIN_WIDTH)
                    && near(
                        tiny.0.height(),
                        MIN_HEIGHT.max(tiny.1.height() + label_height + 2.0 * PADDING)
                    ),
                "a pixel a cell: the floors, {tiny:?}"
            );

            // A thumbnail past the floors both ways: the panel is the thumbnail
            // and its padding, and its label while on, no wider, and the
            // controls stand above it.
            let cell = (MIN_WIDTH / columns as f32).max(MIN_HEIGHT / rows as f32) as u32 + 1;
            app.world_mut().resource_mut::<crate::ThumbnailPanel>().fit = CellSize::Fixed(cell);
            hover(&mut app, Interaction::None);
            let (panel_at, picture_at) = at(&mut app);
            assert!(
                picture_at.width() > MIN_WIDTH && picture_at.height() > MIN_HEIGHT,
                "past the floors: {picture_at:?}"
            );
            assert!(
                near(panel_at.width(), picture_at.width() + 2.0 * PADDING)
                    && near(
                        panel_at.height(),
                        picture_at.height() + label_height + 2.0 * PADDING
                    ),
                "the panel {panel_at:?} the thumbnail {picture_at:?} and its padding"
            );
            hover(&mut app, Interaction::Hovered);
            let box_at =
                shown_whole(&mut app, boxed).unwrap_or_else(|why| panic!("the box: {why}"));
            assert_eq!(at(&mut app), (panel_at, picture_at), "no room taken");
            assert!(
                near(box_at.max.y, picture_at.min.y - PADDING - CONTROLS_GAP),
                "the box {box_at:?} above the thumbnail {picture_at:?}"
            );
            app.world_mut().resource_mut::<crate::ThumbnailPanel>().fit = CellSize::default();
            app.update();
        }

        // The inspector open, all three move left of it, and stay whole.
        app.world_mut().resource_mut::<Inspector>().open = true;
        app.update();
        for (what, entity) in [
            ("the panel", panel),
            ("the window", window),
            ("the controls", boxed),
        ] {
            let at = shown_whole(&mut app, entity).unwrap_or_else(|why| panic!("{what}: {why}"));
            assert!(
                at.max.x <= 1280.0 - INSPECTOR_WIDTH + 0.5,
                "{what} left of the inspector: {at:?}"
            );
        }
        // `M` hides the panel and its controls, and the window stays.
        app.world_mut().resource_mut::<crate::ThumbnailPanel>().open = false;
        app.update();
        assert!(shown_whole(&mut app, panel).is_err(), "hidden");
        assert!(
            shown_whole(&mut app, boxed).is_err(),
            "the controls with it"
        );
        shown_whole(&mut app, window).expect("the window stays");
    }

    /// Writes a wheel message of `lines`, positive up.
    fn wheel(app: &mut App, lines: f32) {
        use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
        use bevy::input::touch::TouchPhase;
        app.world_mut().write_message(MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: lines,
            window: Entity::PLACEHOLDER,
            phase: TouchPhase::Moved,
        });
    }

    #[test]
    fn at_720_pixels_over_a_100_pixel_thumbnail_the_settings_window_is_capped_clear_of_the_bar_and_the_wheel_over_it_scrolls_its_rows()
     {
        use crate::activity_window::{ActivityWindow, ActivityWindowRoot, SettingRows};
        use crate::thumbnail_panel::{
            CONTROLS_GAP, CONTROLS_HEIGHT, CellSize, ControlsBox, LABEL_GAP, LINE_HEIGHT, PADDING,
            ThumbnailPanelRoot, ThumbnailPicture, settings_cap,
        };
        // A chain of ten ranks, a grid of 1 by 10, which the default fit
        // draws 10 pixels a cell: a thumbnail 100 pixels high.
        let mut b = NetBuilder::new();
        let chain: Vec<_> = (0..5).map(|i| b.place::<u32>(&format!("P{i}"))).collect();
        for (i, pair) in chain.windows(2).enumerate() {
            b.transition(
                format!("T{i}"),
                (TakeEdge(pair[0]),),
                (pair[1],),
                |n: u32| (n,),
            );
        }
        b.transition("T4", (TakeEdge(chain[4]),), (), |_: u32| {});
        let net = b.build().expect("the net builds");
        let mut app = legend_app(
            |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        with_ui_layout(&mut app);
        primary_window(&mut app);
        app.world_mut().resource_mut::<ActivityWindow>().open = true;
        // The panel as it was before the row: the canvas's picture alone,
        // unlabelled.
        app.world_mut()
            .resource_mut::<crate::ThumbnailPanel>()
            .thumbnails_for_panes = false;
        assert_eq!(grid_size(&app), (1, 10));
        assert_eq!(
            app.world().resource::<crate::ThumbnailPanel>().fit,
            CellSize::default()
        );
        app.update();
        app.update();
        let bar = named(&mut app, "petritype control bar");
        let bar = laid_out(app.world(), bar).expect("the bar is laid out");
        let (panel, picture, window, settings, boxed) = (
            only::<ThumbnailPanelRoot>(&mut app),
            only::<ThumbnailPicture>(&mut app),
            only::<ActivityWindowRoot>(&mut app),
            only::<SettingRows>(&mut app),
            only::<ControlsBox>(&mut app),
        );
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let picture_at = shown_whole(&mut app, picture).expect("the thumbnail");
        assert!(near(picture_at.height(), 100.0), "100 high: {picture_at:?}");
        let panel_at = shown_whole(&mut app, panel).expect("the panel");
        let cap = settings_cap(720.0, Some(panel_at.height()));
        assert_eq!(cap, 479.0, "the room over a 100 pixel thumbnail at 720");
        assert_eq!(
            app.world().get::<Node>(window).map(|node| node.max_height),
            Some(Val::Px(cap)),
            "capped from the window's height"
        );
        let window_at = shown_whole(&mut app, window).expect("the window");
        assert!(
            near(window_at.height(), cap)
                && window_at.intersect(bar).is_empty()
                && window_at.min.y >= bar.max.y,
            "the window {window_at:?} {cap} high, clear of the bar {bar:?}"
        );
        // With the controls shown, the window stands whole above them.
        set_interaction(&mut app, panel, Interaction::Hovered);
        app.update();
        let box_at = shown_whole(&mut app, boxed).expect("the controls");
        assert!(
            near(
                box_at.min.y,
                panel_at.min.y - CONTROLS_GAP - CONTROLS_HEIGHT
            ) && window_at.max.y <= box_at.min.y,
            "the window {window_at:?} above the controls {box_at:?}"
        );
        set_interaction(&mut app, panel, Interaction::None);
        // Its rows do not fit, so they scroll.
        let computed = app
            .world()
            .get::<bevy::ui::ComputedNode>(settings)
            .expect("the rows are laid out");
        assert!(
            computed.content_size().y > computed.size().y,
            "the rows {} past their room {}",
            computed.content_size().y,
            computed.size().y
        );
        let scroll = |app: &App| {
            app.world()
                .get::<ScrollPosition>(settings)
                .map(|scroll| scroll.y)
                .expect("a scroll position")
        };
        assert_eq!(scroll(&app), 0.0, "at the top");
        // The wheel down over the window scrolls the rows down.
        set_interaction(&mut app, window, Interaction::Hovered);
        wheel(&mut app, -1.0);
        app.update();
        let down = scroll(&app);
        assert!(down > 0.0, "scrolled down: {down}");
        // Away from the window, the wheel leaves it.
        set_interaction(&mut app, window, Interaction::None);
        wheel(&mut app, 1.0);
        app.update();
        assert_eq!(scroll(&app), down, "the pointer elsewhere");
        // Over a slider in it, which the pointer hovers rather than the
        // window's root, the wheel up scrolls back.
        let track = named(&mut app, "petritype setting pulse jump");
        set_interaction(&mut app, track, Interaction::Hovered);
        wheel(&mut app, 1.0);
        app.update();
        assert!(scroll(&app) < down, "scrolled back up: {}", scroll(&app));
        set_interaction(&mut app, track, Interaction::None);

        // The panes' pictures on: the canvas's picture has its label under
        // it, the panel is that much higher, and the cap that much lower.
        app.world_mut()
            .resource_mut::<crate::ThumbnailPanel>()
            .thumbnails_for_panes = true;
        app.update();
        app.update();
        let labelled = shown_whole(&mut app, panel).expect("the panel");
        assert!(
            near(
                labelled.height(),
                100.0 + LABEL_GAP + LINE_HEIGHT + 2.0 * PADDING
            ),
            "the picture, the gap, the label and the padding: {labelled:?}"
        );
        let cap = settings_cap(720.0, Some(labelled.height()));
        assert_eq!(cap, 466.0);
        assert_eq!(
            app.world().get::<Node>(window).map(|node| node.max_height),
            Some(Val::Px(cap)),
            "capped over the labelled panel"
        );
    }

    #[test]
    fn a_net_too_large_for_the_box_shows_whole_at_a_pixel_a_cell_in_a_panel_past_the_box() {
        use crate::thumbnail::Activities;
        use crate::thumbnail_panel::{
            CellSize, MIN_HEIGHT, PADDING, ThumbnailPanelRoot, ThumbnailPicture,
        };
        // A chain of ten ranks, and 399 lone places beside its head in the
        // first: a grid of 400 by 10.
        let mut b = NetBuilder::new();
        let chain: Vec<_> = (0..5).map(|i| b.place::<u32>(&format!("P{i}"))).collect();
        for (i, pair) in chain.windows(2).enumerate() {
            b.transition(
                format!("T{i}"),
                (TakeEdge(pair[0]),),
                (pair[1],),
                |n: u32| (n,),
            );
        }
        b.transition("T4", (TakeEdge(chain[4]),), (), |_: u32| {});
        for i in 0..399 {
            let _ = b.place::<u32>(&format!("Lone{i}"));
        }
        let net = b.build().expect("the net builds");
        let mut app = legend_app(
            |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        with_ui_layout(&mut app);
        app.update();
        let (columns, rows) = app
            .world()
            .resource::<Activities>()
            .canvas()
            .map(|shown| (shown.grid().columns(), shown.grid().rows()))
            .expect("the canvas's activity");
        assert_eq!((columns, rows), (400, 10));
        let fit = app.world().resource::<crate::ThumbnailPanel>().fit;
        assert_eq!(fit, CellSize::default());
        let CellSize::Fit {
            width: box_width, ..
        } = fit
        else {
            unreachable!("the default fits a box");
        };
        let one =
            |app: &mut App, entity| shown_whole(app, entity).unwrap_or_else(|why| panic!("{why}"));
        let panel = app
            .world_mut()
            .query_filtered::<Entity, With<ThumbnailPanelRoot>>()
            .single(app.world())
            .expect("one thumbnail panel");
        let picture = app
            .world_mut()
            .query_filtered::<Entity, With<ThumbnailPicture>>()
            .single(app.world())
            .expect("one thumbnail");
        let (panel_at, picture_at) = (one(&mut app, panel), one(&mut app, picture));
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        assert!(
            near(picture_at.width(), 400.0) && near(picture_at.height(), 10.0),
            "whole, a pixel a cell: {picture_at:?}"
        );
        assert!(
            panel_at.width() > box_width as f32
                && near(panel_at.width(), 400.0 + 2.0 * PADDING)
                && near(panel_at.height(), MIN_HEIGHT),
            "the panel {panel_at:?} past the box, round the thumbnail"
        );
    }

    #[test]
    fn the_controls_show_while_the_pointer_is_over_the_panel_or_them_or_drags_the_slider_and_g_works_regardless()
     {
        use Interaction::{Hovered, None as Away, Pressed};

        use crate::activity_window::ActivityWindow;
        use crate::thumbnail::History;
        use crate::thumbnail_panel::{
            ControlsBox, ControlsRoot, HistoryTrack, ThumbnailPanelRoot, ThumbnailPicture,
        };
        let mut app = local_legend(ViewMode::Interactive);
        let root = named(&mut app, "petritype thumbnail panel");
        let picture = named(&mut app, "petritype thumbnail");
        let controls = named(&mut app, "petritype thumbnail controls");
        let boxed = named(&mut app, "petritype thumbnail controls box");
        let track = named(&mut app, "petritype history track");
        let cog = named(&mut app, "petritype thumbnail settings");
        assert!(app.world().get::<ThumbnailPanelRoot>(root).is_some());
        assert!(app.world().get::<ThumbnailPicture>(picture).is_some());
        assert!(app.world().get::<ControlsRoot>(controls).is_some());
        assert!(app.world().get::<ControlsBox>(boxed).is_some());
        assert!(app.world().get::<HistoryTrack>(track).is_some());
        assert_eq!(
            app.world().get::<ControlButton>(cog),
            Some(&ControlButton::ActivityWindow)
        );
        // Sets each node's `Interaction` as Bevy UI would for the pointer
        // where it is, runs a frame, and says how the controls are displayed.
        let hover = |app: &mut App, over: [Interaction; 6]| {
            for (entity, interaction) in [root, picture, controls, boxed, track, cog]
                .into_iter()
                .zip(over)
            {
                set_interaction(app, entity, interaction);
            }
            app.update();
            app.world().get::<Node>(controls).expect("a node").display
        };
        let window_open = |app: &App| app.world().resource::<ActivityWindow>().open;

        assert_eq!(hover(&mut app, [Away; 6]), Display::None, "nothing hovers");
        assert_eq!(
            hover(&mut app, [Hovered, Away, Away, Away, Away, Away]),
            Display::Flex,
            "over the panel's padding"
        );
        assert_eq!(
            hover(&mut app, [Away, Hovered, Away, Away, Away, Away]),
            Display::Flex,
            "over the thumbnail"
        );
        assert_eq!(
            hover(&mut app, [Away, Away, Away, Hovered, Away, Away]),
            Display::Flex,
            "over the controls alone"
        );
        assert_eq!(
            hover(&mut app, [Away, Away, Away, Away, Away, Hovered]),
            Display::Flex,
            "over a button"
        );
        assert_eq!(
            hover(&mut app, [Away, Away, Hovered, Away, Away, Away]),
            Display::Flex,
            "in the gap under the box"
        );
        assert_eq!(hover(&mut app, [Away; 6]), Display::None, "away");

        // The slider pressed and dragged with the pointer anywhere keeps
        // them, and the press turns the history on.
        assert!(!app.world().resource::<History>().is_on());
        assert_eq!(
            hover(&mut app, [Away, Away, Away, Away, Pressed, Away]),
            Display::Flex,
            "dragging the slider, the pointer away"
        );
        assert!(
            app.world().resource::<History>().is_on(),
            "the press turns it on"
        );
        assert_eq!(
            hover(&mut app, [Away, Away, Away, Away, Pressed, Away]),
            Display::Flex,
            "and still dragging"
        );
        assert_eq!(hover(&mut app, [Away; 6]), Display::None, "released away");

        // The cog opens the window, which stays when the controls go.
        assert!(!window_open(&app));
        assert_eq!(
            hover(&mut app, [Away, Away, Away, Away, Away, Pressed]),
            Display::Flex,
            "pressed"
        );
        assert!(window_open(&app), "the cog opens the window");
        assert_eq!(
            hover(&mut app, [Away; 6]),
            Display::None,
            "the pointer gone, the controls go"
        );
        assert!(window_open(&app), "and the window stays");

        // `G` with the controls hidden: the window closes and opens again.
        key(&mut app, KeyCode::KeyG, Key::Character("g".into()));
        assert!(!window_open(&app), "G closes it");
        key(&mut app, KeyCode::KeyG, Key::Character("g".into()));
        assert!(window_open(&app), "and opens it");
        assert_eq!(
            app.world().get::<Node>(controls).map(|node| node.display),
            Some(Display::None),
            "the controls still hidden"
        );
    }
    /// The entity with a component `C`, the only one.
    fn only<C: Component>(app: &mut App) -> Entity {
        app.world_mut()
            .query_filtered::<Entity, With<C>>()
            .single(app.world())
            .expect("one of them")
    }

    /// The entity of the bar button `button`.
    fn bar_button(app: &mut App, button: ControlButton) -> Entity {
        app.world_mut()
            .query::<(Entity, &ControlButton)>()
            .iter(app.world())
            .find(|(_, b)| **b == button)
            .map(|(entity, _)| entity)
            .unwrap_or_else(|| panic!("no {button:?}"))
    }

    #[test]
    fn h_turns_the_history_on_outlined_whose_newest_fold_is_the_live_picture_within_a_bin_and_comma_steps_back()
     {
        use bevy::time::TimeUpdateStrategy;
        use petritype_activity::{Clock, Thumbnail};

        use crate::run::Stepper;
        use crate::thumbnail::{Activities, History, ThumbnailImage, cell_palette};
        use crate::thumbnail_panel::{
            ControlsRoot, MIN_HEIGHT, ThumbnailPanelRoot, ThumbnailPicture,
        };
        let mut app = local_legend(ViewMode::Interactive);
        app.init_resource::<Assets<Image>>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )));
        app.world_mut().resource_mut::<Stepper>().request_step();
        // The step, and the bins after it closed.
        for _ in 0..30 {
            app.update();
        }
        assert_eq!(app.world().resource::<NetRes>().0.fired_count(), 1);
        let (controls, play, root, picture) = (
            only::<ControlsRoot>(&mut app),
            bar_button(&mut app, ControlButton::Play),
            only::<ThumbnailPanelRoot>(&mut app),
            only::<ThumbnailPicture>(&mut app),
        );
        let floor = |app: &App| app.world().get::<Node>(root).map(|node| node.min_height);
        let outlined = |app: &App| app.world().get::<Outline>(picture).is_some();
        assert!(!displayed(app.world(), controls) && !displayed(app.world(), play));
        assert!(!outlined(&app), "no outline while live");
        assert_eq!(floor(&app), Some(Val::Px(MIN_HEIGHT)));

        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        assert!(app.world().resource::<History>().is_on());
        assert!(
            outlined(&app),
            "the canvas's picture outlined while the history is on"
        );
        assert!(
            app.world().get::<Outline>(root).is_none(),
            "the picture, not the panel"
        );
        assert!(
            !displayed(app.world(), controls),
            "the controls show under the pointer alone"
        );
        assert_eq!(
            floor(&app),
            Some(Val::Px(MIN_HEIGHT)),
            "the floor holds: the controls take no room"
        );
        let (first, last) = app
            .world()
            .resource::<History>()
            .range()
            .expect("bins to show");
        assert!(last > first + 3, "a few bins: {first} to {last}");
        assert_eq!(
            app.world().resource::<History>().position(),
            last,
            "at the newest"
        );

        // The fold at the newest bin is the live picture within one bin's
        // decay, the pulse's being the fastest.
        let theme = *app.world().resource::<Theme>();
        let fold = app
            .world_mut()
            .resource_mut::<History>()
            .fold()
            .cloned()
            .expect("a fold");
        let activities = app.world().resource::<Activities>();
        let shown = activities.canvas().expect("the canvas's activity");
        let palette = cell_palette(theme);
        let replayed = Thumbnail::new(&fold, shown.grid(), fold.settings().hue, &palette);
        let live = shown.thumbnail(theme);
        let width = shown.recorder().expect("recording").bin_width();
        let decay = fold
            .settings()
            .pulse
            .decay(Clock::Wall, width.as_secs_f32());
        let range = [
            (palette.place_dim, palette.place_bright),
            (palette.transition_dim, palette.transition_bright),
        ]
        .iter()
        .flat_map(|(a, b)| [a.0.abs_diff(b.0), a.1.abs_diff(b.1), a.2.abs_diff(b.2)])
        .max()
        .unwrap_or(0);
        let tolerance = (f32::from(range) * (1.0 - decay)).ceil() as u8 + 1;
        for ((c, r, here), (_, _, there)) in replayed.cells().zip(live.cells()) {
            for (x, y) in [(here.0, there.0), (here.1, there.1), (here.2, there.2)] {
                assert!(
                    x.abs_diff(y) <= tolerance,
                    "cell ({c}, {r}): {here:?} replayed, {there:?} live, {tolerance} apart at most"
                );
            }
        }
        // And the texture is the fold's.
        let texture = |app: &App| {
            let handle = app
                .world()
                .resource::<ThumbnailImage>()
                .handle()
                .cloned()
                .expect("a texture");
            app.world()
                .resource::<Assets<Image>>()
                .get(&handle)
                .and_then(|image| image.data.clone())
                .expect("pixels")
        };
        let pixels = |thumbnail: &Thumbnail| -> Vec<u8> {
            thumbnail
                .cells()
                .flat_map(|(_, _, c)| [c.0, c.1, c.2, 255])
                .collect()
        };
        assert_eq!(texture(&app), pixels(&replayed), "the panel draws the fold");

        // `,` steps back a bin, and `.` on again, whatever the recording adds.
        key(&mut app, KeyCode::Comma, Key::Character(",".into()));
        assert_eq!(app.world().resource::<History>().position(), last - 1);
        key(&mut app, KeyCode::Period, Key::Character(".".into()));
        assert_eq!(app.world().resource::<History>().position(), last);
        // The play button plays to the newest and stops there: at four bins
        // a bin, faster than the recording grows.
        app.world_mut()
            .resource_mut::<crate::thumbnail::RecordSettings>()
            .replay_speed = 4.0;
        key(&mut app, KeyCode::Comma, Key::Character(",".into()));
        key(&mut app, KeyCode::Comma, Key::Character(",".into()));
        set_interaction(&mut app, play, Interaction::Pressed);
        app.update();
        assert!(app.world().resource::<History>().is_playing());
        set_interaction(&mut app, play, Interaction::None);
        for _ in 0..60 {
            app.update();
            if !app.world().resource::<History>().is_playing() {
                break;
            }
        }
        let history = app.world().resource::<History>();
        assert!(!history.is_playing(), "stopped");
        assert_eq!(
            history.range().map(|(_, last)| last),
            Some(history.position()),
            "at the newest"
        );
        // And holds still there while the recording grows.
        let stopped = history.position();
        for _ in 0..20 {
            app.update();
        }
        let history = app.world().resource::<History>();
        assert_eq!(history.position(), stopped);
        assert!(history.range().is_some_and(|(_, last)| last > stopped));

        // `H` again: the outline goes, the floor holds and the live picture
        // is back.
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        assert!(!app.world().resource::<History>().is_on());
        assert!(!outlined(&app), "the outline gone");
        assert!(!displayed(app.world(), controls) && !displayed(app.world(), play));
        assert_eq!(floor(&app), Some(Val::Px(MIN_HEIGHT)));
        let live = app
            .world()
            .resource::<Activities>()
            .canvas()
            .map(|shown| shown.thumbnail(theme))
            .expect("the canvas's activity");
        assert_eq!(texture(&app), pixels(&live), "the live picture");
        // While off, `,`, the step back's key, turns it on at the newest and
        // steps back a bin from there; time stands still, so the range holds.
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        app.update();
        key(&mut app, KeyCode::Comma, Key::Character(",".into()));
        let history = app.world().resource::<History>();
        assert!(history.is_on(), "on");
        assert_eq!(
            history.range().map(|(_, last)| last - 1),
            Some(history.position()),
            "a bin back from the newest"
        );
    }

    #[test]
    fn e_flips_the_history_between_bins_and_entries_and_maps_the_position_both_ways() {
        use bevy::time::TimeUpdateStrategy;

        use crate::run::Stepper;
        use crate::thumbnail::{Activities, History, HistoryMode};
        let mut app = local_legend(ViewMode::Interactive);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )));
        let e = |app: &mut App| key(app, KeyCode::KeyE, Key::Character("e".into()));
        let h = |app: &mut App| key(app, KeyCode::KeyH, Key::Character("h".into()));
        let mode = |app: &App| app.world().resource::<History>().mode();
        let position = |app: &App| app.world().resource::<History>().position();
        // Off, `E` flips the mode alone, and back.
        e(&mut app);
        assert_eq!(mode(&app), HistoryMode::Events);
        assert!(!app.world().resource::<History>().is_on());
        e(&mut app);
        assert_eq!(mode(&app), HistoryMode::Bins);

        app.world_mut().resource_mut::<Stepper>().request_step();
        for _ in 0..30 {
            app.update();
        }
        assert_eq!(app.world().resource::<NetRes>().0.fired_count(), 1);
        h(&mut app);
        assert!(
            app.world()
                .resource::<History>()
                .time_text()
                .starts_with("bin ")
        );
        // The step's bin, the first that names events, and its first position.
        let (bin, seq) = {
            let history = app.world().resource::<History>();
            let (oldest, _) = history.range().expect("bins to show");
            history
                .record()
                .expect("a record")
                .bins
                .iter()
                .enumerate()
                .find_map(|(k, bin)| bin.log.map(|(first, _)| (oldest + k as u64, first)))
                .expect("a bin with the step's events")
        };
        app.world_mut().resource_mut::<History>().seek(bin);
        e(&mut app);
        assert_eq!(mode(&app), HistoryMode::Events);
        let entry = position(&app);
        let logged = app
            .world()
            .resource::<Activities>()
            .canvas()
            .and_then(|shown| shown.log())
            .and_then(|log| log.get(entry))
            .cloned()
            .expect("an entry kept");
        assert_eq!(logged.seq, seq, "the bin's first entry");
        assert!(
            app.world()
                .resource::<History>()
                .time_text()
                .starts_with(&format!("event {entry}, ")),
            "{}",
            app.world().resource::<History>().time_text()
        );
        // And back: the bin whose range holds the entry.
        e(&mut app);
        assert_eq!(mode(&app), HistoryMode::Bins);
        assert_eq!(position(&app), bin);
        assert!(
            app.world()
                .resource::<History>()
                .time_text()
                .starts_with(&format!("bin {bin}, "))
        );
        // The mode holds while the history is off, where `E` flips it alone,
        // and on again the history is at the newest entry.
        e(&mut app);
        h(&mut app);
        assert!(!app.world().resource::<History>().is_on());
        assert_eq!(mode(&app), HistoryMode::Events, "the mode holds");
        e(&mut app);
        assert_eq!(mode(&app), HistoryMode::Bins, "off: flipped");
        e(&mut app);
        assert_eq!(mode(&app), HistoryMode::Events, "and back");
        h(&mut app);
        let history = app.world().resource::<History>();
        assert_eq!(history.mode(), HistoryMode::Events);
        assert_eq!(
            history.range().map(|(_, last)| last),
            Some(history.position())
        );
    }

    #[test]
    fn in_events_the_keys_step_an_entry_play_goes_an_entry_a_dwell_and_the_newest_fold_is_the_live_picture_within_a_dwell()
     {
        use bevy::time::TimeUpdateStrategy;
        use petritype_activity::{Clock, Thumbnail};

        use crate::run::{StepPhase, Stepper};
        use crate::thumbnail::{Activities, History, HistoryMode, RecordSettings, cell_palette};
        let mut app = local_legend(ViewMode::Interactive);
        app.init_resource::<Assets<Image>>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )));
        let fired = |app: &App| app.world().resource::<NetRes>().0.fired_count();
        // Two steps, the second just over.
        for steps in 1..=2 {
            app.world_mut().resource_mut::<Stepper>().request_step();
            for _ in 0..30 {
                app.update();
                if fired(&app) == steps
                    && app.world().resource::<Stepper>().phase() == StepPhase::Ready
                {
                    break;
                }
            }
            assert_eq!(fired(&app), steps);
        }
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        key(&mut app, KeyCode::KeyE, Key::Character("e".into()));
        let (first, last) = {
            let history = app.world().resource::<History>();
            assert_eq!(history.mode(), HistoryMode::Events);
            history.range().expect("entries to show")
        };
        assert!(
            last >= first + 3,
            "two launches and their distributes: {first} to {last}"
        );
        // From the newest bin to its first entry; the newest entry is the
        // second step's end.
        app.world_mut().resource_mut::<History>().seek(last);

        // The fold at the newest entry is the live picture within one
        // dwell's decay, the pulse's being the fastest.
        let theme = *app.world().resource::<Theme>();
        let fold = app
            .world_mut()
            .resource_mut::<History>()
            .fold()
            .cloned()
            .expect("a fold");
        let dwell = app.world().resource::<RecordSettings>().dwell;
        let activities = app.world().resource::<Activities>();
        let shown = activities.canvas().expect("the canvas's activity");
        let palette = cell_palette(theme);
        let replayed = Thumbnail::new(&fold, shown.grid(), fold.settings().hue, &palette);
        let live = shown.thumbnail(theme);
        let decay = fold
            .settings()
            .pulse
            .decay(Clock::Wall, dwell.as_secs_f32());
        let range = [
            (palette.place_dim, palette.place_bright),
            (palette.transition_dim, palette.transition_bright),
        ]
        .iter()
        .flat_map(|(a, b)| [a.0.abs_diff(b.0), a.1.abs_diff(b.1), a.2.abs_diff(b.2)])
        .max()
        .unwrap_or(0);
        let tolerance = (f32::from(range) * (1.0 - decay)).ceil() as u8 + 1;
        for ((c, r, here), (_, _, there)) in replayed.cells().zip(live.cells()) {
            for (x, y) in [(here.0, there.0), (here.1, there.1), (here.2, there.2)] {
                assert!(
                    x.abs_diff(y) <= tolerance,
                    "cell ({c}, {r}): {here:?} replayed, {there:?} live, {tolerance} apart at most"
                );
            }
        }

        // `,` and `.` step an entry back and on.
        key(&mut app, KeyCode::Comma, Key::Character(",".into()));
        assert_eq!(app.world().resource::<History>().position(), last - 1);
        assert!(
            app.world()
                .resource::<History>()
                .time_text()
                .starts_with(&format!("event {}, ", last - 1))
        );
        key(&mut app, KeyCode::Period, Key::Character(".".into()));
        assert_eq!(app.world().resource::<History>().position(), last);

        // Play from the oldest at a dwell of one frame: an entry a frame,
        // whatever the replay speed, and it stops at the newest.
        {
            let mut settings = app.world_mut().resource_mut::<RecordSettings>();
            settings.dwell = Duration::from_millis(16);
            settings.replay_speed = 50.0;
        }
        app.world_mut().resource_mut::<History>().seek(first);
        app.update();
        assert_eq!(app.world().resource::<History>().position(), first);
        let play = bar_button(&mut app, ControlButton::Play);
        app.world_mut()
            .get_mut::<Interaction>(play)
            .expect("an interaction")
            .set_if_neq(Interaction::Pressed);
        app.update();
        app.world_mut()
            .get_mut::<Interaction>(play)
            .expect("an interaction")
            .set_if_neq(Interaction::None);
        let mut at = app.world().resource::<History>().position();
        assert!(at <= first + 1, "{at}");
        for _ in 0..20 {
            if !app.world().resource::<History>().is_playing() {
                break;
            }
            app.update();
            let now = app.world().resource::<History>().position();
            assert_eq!(now, at + 1, "an entry a frame");
            at = now;
        }
        let history = app.world().resource::<History>();
        assert!(!history.is_playing(), "stopped");
        assert_eq!(history.position(), last, "at the newest");
    }

    #[test]
    fn the_controls_rows_are_the_slider_the_seven_buttons_and_the_line_in_their_box_with_the_history_off_or_on()
     {
        use crate::thumbnail::History;
        use crate::thumbnail_panel::{
            BUTTON_GAP, BUTTON_HEIGHT, BUTTON_WIDTH, BUTTONS, CONTROLS_ROW_GAP, ControlsBox,
            HistoryTime, HistoryTrack, LINE_HEIGHT, PADDING, SLIDER_HEIGHT, ThumbnailPanelRoot,
            ThumbnailPicture,
        };
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout(&mut app);
        app.update();
        let control_bar = named(&mut app, "petritype control bar");
        let control_bar = laid_out(app.world(), control_bar).expect("the bar is laid out");
        let legend = only::<LegendRoot>(&mut app);
        let legend = shown_whole(&mut app, legend).expect("the legend is there");
        let (panel, picture, boxed, track, line) = (
            only::<ThumbnailPanelRoot>(&mut app),
            only::<ThumbnailPicture>(&mut app),
            only::<ControlsBox>(&mut app),
            only::<HistoryTrack>(&mut app),
            only::<HistoryTime>(&mut app),
        );
        let buttons: Vec<Entity> = BUTTONS
            .iter()
            .map(|(button, _)| bar_button(&mut app, *button))
            .collect();
        let closed = shown_whole(&mut app, panel).expect("the panel");
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let one = |app: &mut App, entity, what: &str| {
            shown_whole(app, entity).unwrap_or_else(|why| panic!("{what}: {why}"))
        };
        set_interaction(&mut app, panel, Interaction::Hovered);
        for on in [false, true] {
            if on {
                app.world_mut().resource_mut::<History>().toggle();
            }
            app.update();
            app.update();
            let state = if on { "on" } else { "off" };
            let panel_at = one(&mut app, panel, "the panel");
            let picture_at = one(&mut app, picture, "the thumbnail");
            let box_at = one(&mut app, boxed, "the controls");
            let track_at = one(&mut app, track, "the slider");
            let line_at = one(&mut app, line, "the line");
            assert_eq!(panel_at, closed, "{state}: the panel as it was");
            assert!(
                box_at.intersect(control_bar).is_empty() && box_at.intersect(legend).is_empty(),
                "{state}: the controls {box_at:?} clear of the bar and the legend"
            );
            // The slider across the top, the box's width inside the padding.
            assert!(
                near(track_at.min.y, box_at.min.y + PADDING)
                    && near(track_at.min.x, box_at.min.x + PADDING)
                    && near(track_at.width(), box_at.width() - 2.0 * PADDING)
                    && near(track_at.height(), SLIDER_HEIGHT),
                "{state}: the slider {track_at:?} across the box {box_at:?}"
            );
            // The buttons under it, left to right, the gap apart.
            let mut left = box_at.min.x + PADDING;
            for (k, &button) in buttons.iter().enumerate() {
                let at = one(&mut app, button, "a button");
                assert!(
                    near(at.min.x, left)
                        && near(at.min.y, track_at.max.y + CONTROLS_ROW_GAP)
                        && near(at.width(), BUTTON_WIDTH)
                        && near(at.height(), BUTTON_HEIGHT),
                    "{state}: {:?} {at:?} at {left}",
                    BUTTONS[k].0
                );
                assert!(
                    at.intersect(picture_at).is_empty(),
                    "clear of the thumbnail"
                );
                left = at.max.x + BUTTON_GAP;
            }
            let row_bottom = track_at.max.y + CONTROLS_ROW_GAP + BUTTON_HEIGHT;
            // The line under them, as wide as the slider, and the padding
            // under it.
            assert!(
                near(line_at.min.y, row_bottom + CONTROLS_ROW_GAP)
                    && near(line_at.height(), LINE_HEIGHT)
                    && near(line_at.width(), track_at.width())
                    && near(line_at.min.x, track_at.min.x)
                    && near(box_at.max.y, line_at.max.y + PADDING),
                "{state}: the line {line_at:?} under the buttons, in the box {box_at:?}"
            );
            for (what, at) in [("the slider", track_at), ("the line", line_at)] {
                assert_eq!(
                    box_at.intersect(at),
                    at,
                    "{state}: {what} {at:?} in the box {box_at:?}"
                );
                assert!(
                    at.intersect(picture_at).is_empty(),
                    "clear of the thumbnail"
                );
            }
        }
        // Off again, the pointer away: the panel as it was, the controls gone.
        app.world_mut().resource_mut::<History>().toggle();
        set_interaction(&mut app, panel, Interaction::None);
        app.update();
        app.update();
        assert!(shown_whole(&mut app, boxed).is_err(), "the controls hidden");
        assert_eq!(shown_whole(&mut app, panel), Ok(closed), "the panel back");
    }

    #[test]
    fn each_control_does_what_it_says_to_the_history_from_off_and_from_on_and_the_newest_is_live() {
        use bevy::time::TimeUpdateStrategy;

        use crate::activity_window::ActivityWindow;
        use crate::run::Stepper;
        use crate::thumbnail::{History, HistoryMode};
        use crate::thumbnail_panel::{HistoryTime, ThumbnailPicture};
        use ControlButton::{
            ActivityWindow as Cog, HistoryBack as Back, HistoryForward as Forward,
            HistoryMode as Mode, HistoryNewest as Newest, HistoryOldest as Oldest, Play,
        };
        let mut app = local_legend(ViewMode::Interactive);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )));
        app.world_mut().resource_mut::<Stepper>().request_step();
        for _ in 0..30 {
            app.update();
        }
        assert_eq!(app.world().resource::<NetRes>().0.fired_count(), 1);
        // Time stands still from here, so that the range holds.
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        app.update();
        let picture = only::<ThumbnailPicture>(&mut app);
        let press = |app: &mut App, button: ControlButton| {
            let entity = bar_button(app, button);
            set_interaction(app, entity, Interaction::Pressed);
            app.update();
            set_interaction(app, entity, Interaction::None);
        };
        let line = |app: &mut App| {
            app.world_mut()
                .query_filtered::<&Text, With<HistoryTime>>()
                .single(app.world())
                .map(|text| text.0.clone())
                .expect("one line")
        };
        let outlined = |app: &App| app.world().get::<Outline>(picture).is_some();
        let history = |app: &App| -> (bool, bool, u64, HistoryMode) {
            let history = app.world().resource::<History>();
            (
                history.is_on(),
                history.is_playing(),
                history.position(),
                history.mode(),
            )
        };
        let range = |app: &App| {
            app.world()
                .resource::<History>()
                .range()
                .expect("bins to show")
        };
        let off = |app: &mut App| {
            if app.world().resource::<History>().is_on() {
                app.world_mut().resource_mut::<History>().toggle();
                app.update();
            }
        };
        assert!(!history(&app).0);
        assert_eq!(line(&mut app), "live");
        assert!(!outlined(&app));

        // From off, play, the steps and the jump to the oldest turn the
        // history on at the newest, then act; play at the newest stops there.
        for button in [Play, Back, Forward, Oldest] {
            off(&mut app);
            press(&mut app, button);
            let (first, last) = range(&app);
            assert!(last > first + 1, "a few bins");
            let wanted = match button {
                Back => last - 1,
                Oldest => first,
                _ => last,
            };
            assert_eq!(
                history(&app),
                (true, false, wanted, HistoryMode::Bins),
                "{button:?} from off"
            );
            assert!(outlined(&app), "{button:?}: outlined");
            assert!(
                line(&mut app).starts_with(&format!("bin {wanted}, ")),
                "{button:?}: {}",
                line(&mut app)
            );
        }
        // From off, the jump to the newest leaves it off and live.
        off(&mut app);
        press(&mut app, Newest);
        assert!(!history(&app).0, "newest from off");
        assert_eq!(line(&mut app), "live");

        // From on, each moves the position.
        press(&mut app, Play);
        let (first, last) = range(&app);
        assert_eq!(history(&app), (true, false, last, HistoryMode::Bins));
        press(&mut app, Oldest);
        assert_eq!(history(&app).2, first, "the oldest kept");
        press(&mut app, Forward);
        assert_eq!(history(&app).2, first + 1, "one on");
        press(&mut app, Back);
        assert_eq!(history(&app).2, first, "one back");
        press(&mut app, Back);
        assert_eq!(history(&app).2, first, "no further than the oldest");
        // Play plays from where it stands, still in still time, and pauses.
        press(&mut app, Play);
        assert_eq!(history(&app), (true, true, first, HistoryMode::Bins));
        press(&mut app, Play);
        assert_eq!(history(&app), (true, false, first, HistoryMode::Bins));
        press(&mut app, Play);
        assert!(history(&app).1, "playing");
        // The jump to the newest: the history off, playing stopped, the line
        // `live` and the outline gone.
        press(&mut app, Newest);
        assert!(!history(&app).0, "off");
        assert!(!history(&app).1, "not playing");
        assert_eq!(line(&mut app), "live");
        assert!(!outlined(&app), "the outline gone with the history");

        // The mode flips with the history off, which stays off, and on.
        press(&mut app, Mode);
        assert_eq!(history(&app).3, HistoryMode::Events, "flipped off");
        assert!(!history(&app).0, "and still off");
        press(&mut app, Mode);
        assert_eq!(history(&app).3, HistoryMode::Bins, "and back");
        press(&mut app, Play);
        press(&mut app, Mode);
        assert_eq!(
            (history(&app).0, history(&app).3),
            (true, HistoryMode::Events),
            "flipped on"
        );
        assert!(line(&mut app).starts_with("event "), "{}", line(&mut app));
        press(&mut app, Mode);
        assert_eq!(history(&app).3, HistoryMode::Bins);

        // The cog opens and closes the window, the history as it was.
        let window_open = |app: &App| app.world().resource::<ActivityWindow>().open;
        let before = history(&app);
        press(&mut app, Cog);
        assert!(window_open(&app), "the cog opens the window");
        assert_eq!(history(&app), before);
        press(&mut app, Newest);
        press(&mut app, Cog);
        assert!(!window_open(&app), "and closes it");
        assert!(!history(&app).0);
    }

    // ----- the thumbnail row ------------------------------------------------

    /// The place of the transit net holding the bus, and the bus.
    const DEPOT: PlaceId = PlaceId::new(0);
    const BUS: petritype::TokenId = petritype::TokenId::new(1);

    /// The hold the bus carries beside its cabin, as `get_state {nested_id}`
    /// answers it: the cabin's shape under its own name.
    fn hold() -> Json {
        let mut hold = crate::remote::testing::cabin(1);
        hold["net"] = json!("hold");
        hold["path"] = json!([{"place": "Depot", "token": "1", "net": "hold"}]);
        hold["nested_id"] = json!("9");
        hold["template"] = json!("Hold");
        hold
    }

    /// Opens a window on the bus's net numbered `net`, the cabin 0 and the
    /// hold 1, and answers its read with `state`.
    fn open_window(app: &mut App, handle: &ScriptedHandle, net: usize, state: Json) {
        app.world_mut()
            .resource_mut::<crate::inner_views::InnerWindows>()
            .ask(DEPOT, BUS, net);
        app.update();
        answer(handle, state);
        app.update();
    }

    /// The transit net live on the canvas, its bus holding a cabin and a
    /// hold, and no pane yet. Laid out, with images, and a primary window
    /// of 1280 by 720 with the pointer in it, over UI, so that the canvas's
    /// tooltip says nothing.
    fn transit_app() -> (App, ScriptedHandle) {
        transit_app_on(crate::remote::testing::city_with_hold(3, 2))
    }

    /// [`transit_app`] live on `state` instead.
    fn transit_app_on(state: Json) -> (App, ScriptedHandle) {
        let (remote, handle) = live_on(state);
        handle.take_sent();
        let mut app = legend_app(
            move |app| {
                app.insert_resource(remote);
            },
            ViewMode::Interactive,
        );
        app.init_resource::<Assets<Image>>();
        with_ui_layout(&mut app);
        let mut window = Window::default();
        window.set_cursor_position(Some(Vec2::new(640.0, 360.0)));
        app.world_mut().spawn((window, bevy::window::PrimaryWindow));
        app.world_mut().resource_mut::<UiPointer>().over_ui = true;
        (app, handle)
    }

    /// [`transit_app`] with the cabin and the hold each in an inner window:
    /// the canvas and two panes.
    fn row_app() -> (App, ScriptedHandle) {
        use crate::remote::testing::cabin;
        let (mut app, handle) = transit_app();
        open_window(&mut app, &handle, 0, cabin(2));
        open_window(&mut app, &handle, 1, hold());
        app.update();
        assert_eq!(
            app.world()
                .resource::<crate::thumbnail::Activities>()
                .views()
                .count(),
            2,
            "two panes"
        );
        (app, handle)
    }

    /// One picture of the row as laid out: its entity, what it shows, where
    /// it is, and its label's text and place while the label is displayed.
    type LaidOutPicture = (
        Entity,
        crate::thumbnail_panel::PictureOf,
        Rect,
        Option<(String, Rect)>,
    );

    /// The row's pictures, left to right as laid out.
    fn row_pictures(app: &mut App) -> Vec<LaidOutPicture> {
        use crate::thumbnail_panel::{PictureLabel, ThumbnailPicture};
        let found: Vec<(Entity, crate::thumbnail_panel::PictureOf, Entity)> = app
            .world_mut()
            .query::<(Entity, &ThumbnailPicture, &ChildOf)>()
            .iter(app.world())
            .map(|(entity, picture, slot)| (entity, picture.of, slot.parent()))
            .collect();
        let mut row = Vec::new();
        for (picture, of, slot) in found {
            let at = shown_whole(app, picture).unwrap_or_else(|why| panic!("{of:?}: {why}"));
            let world = app.world();
            let label = world
                .get::<Children>(slot)
                .into_iter()
                .flatten()
                .copied()
                .find(|&child| world.get::<PictureLabel>(child).is_some())
                .expect("a label under every picture");
            let label = displayed(world, label).then(|| {
                let text = world.get::<Text>(label).expect("its text").0.clone();
                (text, laid_out(world, label).expect("laid out"))
            });
            row.push((picture, of, at, label));
        }
        row.sort_by(|a, b| a.2.min.x.total_cmp(&b.2.min.x));
        row
    }

    /// What the row's columns show, in the row's order of children.
    fn row_order(app: &mut App) -> Vec<crate::thumbnail_panel::PictureOf> {
        use crate::thumbnail_panel::{PictureSlot, ThumbnailRow};
        let row = only::<ThumbnailRow>(app);
        let world = app.world();
        world
            .get::<Children>(row)
            .into_iter()
            .flatten()
            .filter_map(|&child| world.get::<PictureSlot>(child).map(|slot| slot.0))
            .collect()
    }

    /// The canvas's net and each pane's, in the row's order, by their
    /// grids, columns by rows.
    fn row_grids(app: &App) -> Vec<(crate::thumbnail_panel::PictureOf, (usize, usize))> {
        use crate::thumbnail_panel::PictureOf;
        let activities = app.world().resource::<crate::thumbnail::Activities>();
        let size =
            |shown: &crate::thumbnail::NetActivity| (shown.grid().columns(), shown.grid().rows());
        let canvas = activities.canvas().expect("the canvas's activity");
        std::iter::once((PictureOf::Canvas, size(canvas)))
            .chain(
                activities
                    .views()
                    .map(|(id, shown)| (PictureOf::Pane(id), size(shown))),
            )
            .collect()
    }

    #[test]
    fn the_row_holds_the_canvas_then_each_pane_at_one_cell_size_aligned_at_the_top_and_labelled_and_the_controls_stand_centred_on_it()
     {
        use crate::thumbnail_panel::{
            CONTROLS_GAP, CONTROLS_WIDTH, CellSize, ControlsBox, LABEL_GAP, LINE_HEIGHT,
            MIN_HEIGHT, MIN_WIDTH, PADDING, THUMBNAIL_GAP, ThumbnailPanelRoot,
        };
        let (mut app, _handle) = row_app();
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let (panel, boxed) = (
            only::<ThumbnailPanelRoot>(&mut app),
            only::<ControlsBox>(&mut app),
        );
        let grids = row_grids(&app);
        assert_eq!(grids.len(), 3, "the canvas and two panes");
        // The default fit, where every grid fits the box; and a size that
        // makes the row wider than the controls' box, every picture wider
        // than its label.
        for (fit, what) in [
            (CellSize::default(), "the default fit"),
            (CellSize::Fixed(40), "wider than the box"),
        ] {
            app.world_mut().resource_mut::<crate::ThumbnailPanel>().fit = fit;
            app.update();
            let cell = grids
                .iter()
                .map(|(_, (columns, rows))| fit.cell_px(*columns, *rows))
                .min()
                .expect("a grid") as f32;
            let row = row_pictures(&mut app);
            assert_eq!(
                row.iter().map(|picture| picture.1).collect::<Vec<_>>(),
                grids.iter().map(|grid| grid.0).collect::<Vec<_>>(),
                "{what}: the canvas, then the panes in the order their views opened"
            );
            assert_eq!(
                row_order(&mut app),
                grids.iter().map(|grid| grid.0).collect::<Vec<_>>()
            );
            let names: Vec<&str> = row
                .iter()
                .map(|picture| picture.3.as_ref().map_or("", |label| label.0.as_str()))
                .collect();
            assert_eq!(names, ["transit", "cabin", "hold"], "{what}: each labelled");
            let top = row[0].2.min.y;
            let mut columns = Vec::new();
            for ((_, of, at, label), (_, (wide, high))) in row.iter().zip(&grids) {
                assert!(
                    near(at.width(), *wide as f32 * cell) && near(at.height(), *high as f32 * cell),
                    "{what}: {of:?} at {at:?}, a grid of {wide} by {high} at {cell}"
                );
                assert!(near(at.min.y, top), "{what}: {of:?} aligned at the top");
                let (_, label_at) = label.as_ref().expect("labelled");
                assert!(
                    near(label_at.min.y, at.max.y + LABEL_GAP)
                        && near(label_at.height(), LINE_HEIGHT)
                        && (label_at.center().x - at.center().x).abs() <= 0.5,
                    "{what}: {of:?}'s label {label_at:?} centred under it {at:?}"
                );
                columns.push(at.union(*label_at));
            }
            for pair in columns.windows(2) {
                assert!(
                    near(pair[1].min.x - pair[0].max.x, THUMBNAIL_GAP),
                    "{what}: the columns {pair:?} a gap apart"
                );
            }
            if what == "wider than the box" {
                for pair in row.windows(2) {
                    assert!(
                        near(pair[1].2.min.x - pair[0].2.max.x, THUMBNAIL_GAP),
                        "the pictures a gap apart, each wider than its label"
                    );
                }
            }
            let whole = columns
                .iter()
                .fold(columns[0], |whole, column| whole.union(*column));
            let panel_at = shown_whole(&mut app, panel).unwrap_or_else(|why| panic!("{why}"));
            assert!(
                near(
                    panel_at.width(),
                    MIN_WIDTH.max(whole.width() + 2.0 * PADDING)
                ) && near(
                    panel_at.height(),
                    MIN_HEIGHT.max(whole.height() + 2.0 * PADDING)
                ) && (panel_at.center() - whole.center()).abs().max_element() <= 0.5,
                "{what}: the panel {panel_at:?} the row {whole:?} and its padding"
            );
            // Over a pane's picture the controls show, centred on the panel
            // to the pixel while that keeps them on the canvas, the gap inside
            // its right edge otherwise.
            let pane = row[1].0;
            set_interaction(&mut app, pane, Interaction::Hovered);
            app.update();
            let box_at = shown_whole(&mut app, boxed).unwrap_or_else(|why| panic!("{why}"));
            assert!(
                near(box_at.max.y, panel_at.min.y - CONTROLS_GAP),
                "{what}: the box {box_at:?} the gap above the panel {panel_at:?}"
            );
            let centred_right = panel_at.center().x + CONTROLS_WIDTH / 2.0;
            if centred_right <= 1280.0 - CONTROLS_GAP + 0.5 {
                assert!(
                    (box_at.center().x - panel_at.center().x).abs() <= 0.5,
                    "{what}: the box {box_at:?} centred on the panel {panel_at:?}"
                );
            } else {
                assert!(
                    near(box_at.max.x, 1280.0 - CONTROLS_GAP),
                    "{what}: the box {box_at:?} the gap inside the canvas's right edge"
                );
            }
            if what == "wider than the box" {
                assert!(
                    panel_at.width() > CONTROLS_WIDTH,
                    "the panel {panel_at:?} wider than the box"
                );
            }
            set_interaction(&mut app, pane, Interaction::None);
            app.update();
        }
    }

    #[test]
    fn a_pane_closing_takes_its_picture_away_that_frame_and_one_opening_adds_its_picture_that_frame()
     {
        use crate::inner_views::InnerWindows;
        use crate::thumbnail_panel::PictureOf;
        let (mut app, handle) = row_app();
        let panes: Vec<PictureOf> = row_grids(&app).into_iter().map(|grid| grid.0).collect();
        assert_eq!(row_order(&mut app), panes);
        let PictureOf::Pane(hold_view) = panes[2] else {
            panic!("the hold's pane");
        };
        // The user closes the hold's window.
        let window = app.world_mut().spawn(Window::default()).id();
        for open in app.world_mut().resource_mut::<InnerWindows>().iter_mut() {
            if open.view == hold_view {
                open.window = Some(window);
            }
        }
        app.update();
        assert_eq!(row_order(&mut app), panes, "still open");
        app.world_mut().despawn(window);
        app.update();
        assert_eq!(row_order(&mut app), panes[..2], "gone that frame");
        assert_eq!(row_pictures(&mut app).len(), 2);
        // Opened again: a new view, its picture last, the frame its net
        // arrives.
        open_window(&mut app, &handle, 1, hold());
        let order = row_order(&mut app);
        assert_eq!(order.len(), 3, "back that frame: {order:?}");
        assert_eq!(order[..2], panes[..2]);
        assert!(
            matches!(order[2], PictureOf::Pane(view) if view > hold_view),
            "a new view, last: {order:?}"
        );
        let names: Vec<String> = row_pictures(&mut app)
            .into_iter()
            .filter_map(|picture| picture.3.map(|label| label.0))
            .collect();
        assert_eq!(names, ["transit", "cabin", "hold"]);
    }

    #[test]
    fn with_the_history_on_the_canvas_picture_alone_is_outlined_and_shows_the_position_while_the_panes_paint_live()
     {
        use bevy::time::TimeUpdateStrategy;

        use crate::thumbnail::{Activities, History, blank_picture, paint_picture};
        use crate::thumbnail_panel::{PictureOf, ThumbnailPanelRoot, ThumbnailPicture};
        let (mut app, _handle) = row_app();
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )));
        for _ in 0..20 {
            app.update();
        }
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        key(&mut app, KeyCode::Comma, Key::Character(",".into()));
        assert!(app.world().resource::<History>().is_on());
        let pictures: Vec<(Entity, PictureOf, Handle<Image>)> = app
            .world_mut()
            .query::<(Entity, &ThumbnailPicture, &ImageNode)>()
            .iter(app.world())
            .map(|(entity, picture, image)| (entity, picture.of, image.image.clone()))
            .collect();
        assert_eq!(pictures.len(), 3);
        for (entity, of, _) in &pictures {
            assert_eq!(
                app.world().get::<Outline>(*entity).is_some(),
                *of == PictureOf::Canvas,
                "{of:?}: the outline round the canvas's picture and no other"
            );
        }
        let panel = only::<ThumbnailPanelRoot>(&mut app);
        assert!(app.world().get::<Outline>(panel).is_none(), "not the panel");

        // The canvas's picture is the fold at the position; each pane's is
        // its live model, as painted this frame.
        let theme = *app.world().resource::<Theme>();
        let fold = app
            .world_mut()
            .resource_mut::<History>()
            .fold()
            .cloned()
            .expect("a fold at the position");
        let painted = |activity: &petritype_activity::Activity, grid: &petritype_activity::Grid| {
            let mut image = blank_picture(theme);
            paint_picture(activity, grid, theme, &mut image);
            image.data
        };
        let activities = app.world().resource::<Activities>();
        let images = app.world().resource::<Assets<Image>>();
        for (_, of, handle) in &pictures {
            let texture = images.get(handle).expect("a texture").data.clone();
            let wanted = match of {
                PictureOf::Canvas => {
                    painted(&fold, activities.canvas().expect("the canvas").grid())
                }
                PictureOf::Pane(view) => {
                    let shown = activities.view(*view).expect("the pane's activity");
                    painted(shown.activity(), shown.grid())
                }
            };
            assert_eq!(texture, wanted, "{of:?}");
        }
    }

    #[test]
    fn the_setting_off_shows_the_canvas_picture_alone_unlabelled_as_before_the_row() {
        use crate::thumbnail_panel::{
            MIN_HEIGHT, MIN_WIDTH, PADDING, PictureOf, ThumbnailPanelRoot, ThumbnailPicture,
        };
        let (mut app, _handle) = row_app();
        app.world_mut()
            .resource_mut::<crate::ThumbnailPanel>()
            .thumbnails_for_panes = false;
        app.update();
        assert_eq!(row_order(&mut app), [PictureOf::Canvas]);
        let row = row_pictures(&mut app);
        let [(picture, PictureOf::Canvas, picture_at, None)] = row.as_slice() else {
            panic!("the canvas's picture alone, unlabelled: {row:?}");
        };
        assert_eq!(
            app.world()
                .get::<ThumbnailPicture>(*picture)
                .map(|p| p.tip.clone()),
            Some(None),
            "and no tooltip"
        );
        let panel = only::<ThumbnailPanelRoot>(&mut app);
        let panel_at = shown_whole(&mut app, panel).unwrap_or_else(|why| panic!("{why}"));
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        assert!(
            near(
                panel_at.width(),
                MIN_WIDTH.max(picture_at.width() + 2.0 * PADDING)
            ) && near(
                panel_at.height(),
                MIN_HEIGHT.max(picture_at.height() + 2.0 * PADDING)
            ) && (panel_at.center() - picture_at.center())
                .abs()
                .max_element()
                <= 0.5,
            "the panel {panel_at:?} the picture {picture_at:?} and its padding"
        );
        // On again, the panes' pictures come back.
        app.world_mut()
            .resource_mut::<crate::ThumbnailPanel>()
            .thumbnails_for_panes = true;
        app.update();
        assert_eq!(row_pictures(&mut app).len(), 3);
    }

    #[test]
    fn hovering_any_picture_shows_the_controls_and_the_tooltip_names_its_net_and_for_a_pane_which_pane()
     {
        use crate::controls::{Tooltip, TooltipText};
        use crate::thumbnail_panel::ControlsRoot;
        let (mut app, _handle) = row_app();
        let controls = only::<ControlsRoot>(&mut app);
        let tip = |app: &mut App| {
            let shown = app
                .world_mut()
                .query_filtered::<&Node, With<Tooltip>>()
                .single(app.world())
                .expect("a tooltip")
                .display
                != Display::None;
            let text = app
                .world_mut()
                .query_filtered::<&Text, With<TooltipText>>()
                .single(app.world())
                .expect("its text")
                .0
                .clone();
            shown.then_some(text)
        };
        let row = row_pictures(&mut app);
        for ((picture, of, ..), wanted) in
            row.iter().zip(["transit", "cabin\npane 1", "hold\npane 2"])
        {
            set_interaction(&mut app, *picture, Interaction::Hovered);
            app.update();
            assert!(displayed(app.world(), controls), "{of:?}: the controls");
            assert_eq!(tip(&mut app).as_deref(), Some(wanted), "{of:?}");
            set_interaction(&mut app, *picture, Interaction::None);
            app.update();
            assert!(!displayed(app.world(), controls), "{of:?}: gone with it");
            assert_eq!(tip(&mut app), None, "{of:?}: and the tooltip");
        }
    }

    // ----- a press on a picture ---------------------------------------------

    /// The first place of the cabin and of the hold, `Door`.
    const DOOR: LayoutNode = LayoutNode::Place(PlaceId::new(0));

    /// [`transit_app`] with the panes' fit running, as `RenderPlugin` runs
    /// it, and the canvas's camera the UI's, as `RenderPlugin` makes it
    /// before a pane's camera is spawned.
    fn pane_app() -> (App, ScriptedHandle) {
        pane_app_on(crate::remote::testing::city_with_hold(3, 2))
    }

    /// [`pane_app`] live on `state` instead.
    fn pane_app_on(state: Json) -> (App, ScriptedHandle) {
        let (mut app, handle) = transit_app_on(state);
        app.add_systems(Update, crate::pane_render::fit_pane_cameras);
        let canvas = canvas_camera(&mut app).0;
        app.world_mut().entity_mut(canvas).insert(IsDefaultUiCamera);
        (app, handle)
    }

    /// The canvas's camera and where it stands.
    fn canvas_camera(app: &mut App) -> (Entity, Vec3) {
        app.world_mut()
            .query_filtered::<(Entity, &Transform), (With<Camera2d>, Without<crate::PaneCamera>)>()
            .single(app.world())
            .map(|(entity, transform)| (entity, transform.translation))
            .expect("the canvas's camera")
    }

    /// The bus's cabin with `Ramp` beside `Door`, both into `Sit`: two
    /// places in the first rank, so that its grid has an empty cell.
    fn cabin_with_ramp() -> Json {
        let mut cabin = crate::remote::testing::cabin(2);
        cabin["topology"]["places"]
            .as_array_mut()
            .expect("the places")
            .push(json!({"name": "Ramp"}));
        cabin["topology"]["edges"]
            .as_array_mut()
            .expect("the edges")
            .push(json!({"place": "Ramp", "transition": "Sit", "direction": "in", "kind": "take"}));
        cabin
    }

    /// Unfolds the side panel on the bus's first net, the cabin, answering
    /// its read with `state` when it sends one (an inner window on the
    /// cabin already holds its view), and gives it a camera as
    /// `RenderPlugin` does: its pane's root, its view and the camera.
    fn open_panel(
        app: &mut App,
        handle: &ScriptedHandle,
        state: Json,
    ) -> (Entity, crate::remote::InnerViewId, Entity) {
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: DEPOT,
            token: BUS,
        };
        app.world_mut()
            .resource_mut::<crate::inner_views::SidePanel>()
            .open = true;
        app.update();
        let read = handle
            .sent_requests()
            .into_iter()
            .rev()
            .find(|(_, method, params)| {
                method == "get_state"
                    && params.get("nested_id").is_some()
                    && params.get("token_limit").is_none()
            });
        if let Some((id, _, _)) = read {
            handle.take_sent();
            handle.push(json!({"id": id, "result": state}).to_string());
        }
        app.update();
        app.update();
        let panel = app.world().resource::<crate::inner_views::SidePanel>();
        let (root, view) = (
            panel.pane().expect("the panel's pane"),
            panel.view().expect("the panel's view"),
        );
        let camera = pane_camera(app, root, None);
        app.update();
        (root, view, camera)
    }

    /// Opens an inner window on the bus's net numbered `net`, answered with
    /// `state`, and gives it a `Window` of 720 by 540 and a camera rendering
    /// into it, as `RenderPlugin` does: its pane's root, its view and the
    /// camera.
    fn open_pane_window(
        app: &mut App,
        handle: &ScriptedHandle,
        net: usize,
        state: Json,
    ) -> (Entity, crate::remote::InnerViewId, Entity) {
        use bevy::window::WindowResolution;
        open_window(app, handle, net, state);
        let window = app
            .world_mut()
            .spawn(Window {
                resolution: WindowResolution::new(720, 540),
                ..default()
            })
            .id();
        let mut windows = app
            .world_mut()
            .resource_mut::<crate::inner_views::InnerWindows>();
        let entry = windows
            .iter_mut()
            .find(|entry| entry.window.is_none())
            .expect("the new window's entry");
        entry.window = Some(window);
        let (root, view) = (entry.pane, entry.view);
        let camera = pane_camera(app, root, Some(window));
        app.update();
        (root, view, camera)
    }

    /// A camera on the pane at `root`, at the pane's origin, as
    /// `RenderPlugin` spawns it: the side panel's into its viewport of the
    /// main window, or, given `window`, an inner window's into that window.
    fn pane_camera(app: &mut App, root: Entity, window: Option<Entity>) -> Entity {
        use bevy::camera::{RenderTarget, Viewport};
        use bevy::window::WindowRef;
        let origin = app
            .world()
            .get::<crate::pane::Pane>(root)
            .expect("a pane")
            .origin();
        let camera = match window {
            Some(window) => (
                Camera::default(),
                RenderTarget::Window(WindowRef::Entity(window)),
            ),
            None => {
                let rect = crate::pane_render::panel_viewport(Vec2::new(1280.0, 720.0), false);
                (
                    Camera {
                        viewport: Some(Viewport {
                            physical_position: rect.min.as_uvec2(),
                            physical_size: rect.size().as_uvec2(),
                            ..default()
                        }),
                        ..default()
                    },
                    RenderTarget::Window(WindowRef::Primary),
                )
            }
        };
        app.world_mut()
            .spawn((
                Camera2d,
                camera,
                crate::PaneCamera(root),
                crate::pane_render::PaneView::default(),
                Transform::from_translation(origin.extend(0.0)),
            ))
            .id()
    }

    /// Where a camera stands.
    fn standing(app: &App, camera: Entity) -> Vec2 {
        app.world()
            .get::<Transform>(camera)
            .expect("a camera")
            .translation
            .truncate()
    }

    /// Whether a pane's camera frames its net by itself.
    fn pane_fits(app: &App, camera: Entity) -> bool {
        app.world()
            .get::<crate::pane_render::PaneView>(camera)
            .expect("a pane's view")
            .0
            .auto_fit
    }

    /// The world point a pane's camera draws at the centre of the room its
    /// fit frames the drawing in.
    fn at_room_centre(app: &mut App, camera: Entity) -> Vec2 {
        use bevy::camera::RenderTarget;

        use crate::camera::screen_to_world;
        use crate::pane_render::{pane_room, pane_window};
        let world = app.world_mut();
        let primary = world
            .query_filtered::<Entity, With<bevy::window::PrimaryWindow>>()
            .single(world)
            .ok();
        let mut cameras =
            world.query::<(&Camera, Option<&RenderTarget>, &Transform, &Projection)>();
        let (lens, target, transform, projection) = cameras.get(world, camera).expect("the camera");
        let window = pane_window(target, primary)
            .and_then(|window| world.get::<Window>(window))
            .expect("its window");
        let (size, room) = pane_room(lens, window);
        let Projection::Orthographic(ortho) = projection else {
            panic!("an orthographic camera");
        };
        screen_to_world(
            room.center(),
            size,
            transform.translation.truncate(),
            ortho.scale,
        )
    }

    /// Where in the world the pane at `root` draws `node`.
    fn drawn_at(app: &App, root: Entity, node: LayoutNode) -> Vec2 {
        let pane = app.world().get::<crate::pane::Pane>(root).expect("a pane");
        pane.origin() + pane.layout().position_of(node).expect("laid out").to_bevy()
    }

    /// The grid of the picture of `of`, the canvas's net or a pane's view.
    fn picture_grid(app: &App, of: crate::thumbnail_panel::PictureOf) -> petritype_activity::Grid {
        use crate::thumbnail_panel::PictureOf;
        let activities = app.world().resource::<crate::thumbnail::Activities>();
        match of {
            PictureOf::Canvas => activities.canvas(),
            PictureOf::Pane(view) => activities.view(view),
        }
        .expect("the picture's activity")
        .grid()
        .clone()
    }

    /// The cell `node` has in the grid of the picture of `of`.
    fn cell_of(
        app: &App,
        of: crate::thumbnail_panel::PictureOf,
        node: LayoutNode,
    ) -> (usize, usize) {
        let cell = picture_grid(app, of)
            .cell_of(node)
            .cloned()
            .expect("a cell");
        (cell.column, cell.row)
    }

    /// Presses the picture of `of` at the centre of its cell at `column`
    /// and `row`, as Bevy UI reports a press there, and lets go after the
    /// frame.
    fn press_cell(
        app: &mut App,
        of: crate::thumbnail_panel::PictureOf,
        (column, row): (usize, usize),
    ) {
        use crate::thumbnail_panel::ThumbnailPicture;
        let picture = app
            .world_mut()
            .query::<(Entity, &ThumbnailPicture)>()
            .iter(app.world())
            .find(|(_, picture)| picture.of == of)
            .map(|(entity, _)| entity)
            .expect("the picture");
        let grid = picture_grid(app, of);
        let at = Vec2::new(
            (column as f32 + 0.5) / grid.columns() as f32 - 0.5,
            (row as f32 + 0.5) / grid.rows() as f32 - 0.5,
        );
        app.world_mut()
            .entity_mut(picture)
            .insert(RelativeCursorPosition {
                normalized: Some(at),
                cursor_over: true,
            });
        set_interaction(app, picture, Interaction::Pressed);
        app.update();
        set_interaction(app, picture, Interaction::None);
        app.update();
    }

    /// Presses `Door`'s cell in the picture of `view`, drawn by the pane at
    /// `root` through `camera`, and checks that the camera now draws `Door`
    /// at the centre of its room, having moved off its fit, and frames the
    /// net by itself no more, the canvas's camera where it was and still
    /// framing its net.
    fn press_door(
        app: &mut App,
        (root, view, camera): (Entity, crate::remote::InnerViewId, Entity),
        what: &str,
    ) {
        let canvas = canvas_camera(app);
        assert!(pane_fits(app, camera), "{what} frames its net");
        let fitted = standing(app, camera);
        let door = drawn_at(app, root, DOOR);
        assert!(
            at_room_centre(app, camera).distance(door) > 1.0,
            "{what}: Door is off the centre of the fit"
        );
        let of = crate::thumbnail_panel::PictureOf::Pane(view);
        let cell = cell_of(app, of, DOOR);
        press_cell(app, of, cell);
        let centre = at_room_centre(app, camera);
        assert!(
            centre.distance(door) < 1e-2,
            "{what}: Door {door} at the centre of its room, {centre}"
        );
        assert_ne!(standing(app, camera), fitted, "{what}: its camera moved");
        assert!(
            !pane_fits(app, camera),
            "{what}: and stopped framing its net"
        );
        assert_eq!(
            canvas_camera(app),
            canvas,
            "{what}: the canvas's camera stayed"
        );
        assert!(
            app.world().resource::<ViewCamera>().auto_fit,
            "{what}: and still frames the canvas's net"
        );
    }

    #[test]
    fn a_press_on_a_cell_of_the_side_panels_picture_centres_its_node_in_the_panels_room_and_stops_its_fit()
     {
        let (mut app, handle) = pane_app();
        let panel = open_panel(&mut app, &handle, crate::remote::testing::cabin(2));
        press_door(&mut app, panel, "the panel");
    }

    #[test]
    fn a_press_on_a_cell_of_an_inner_windows_picture_centres_its_node_in_the_windows_room_and_stops_its_fit()
     {
        let (mut app, handle) = pane_app();
        let window = open_pane_window(&mut app, &handle, 1, hold());
        press_door(&mut app, window, "the window");
    }

    #[test]
    fn the_side_panel_and_a_window_on_one_net_share_its_picture_and_a_press_on_it_pans_both() {
        let (mut app, handle) = pane_app();
        let window = open_pane_window(&mut app, &handle, 0, crate::remote::testing::cabin(2));
        let panel = open_panel(&mut app, &handle, Json::Null);
        assert_eq!(panel.1, window.1, "one view of the cabin");
        let tip = app
            .world_mut()
            .query::<&crate::thumbnail_panel::ThumbnailPicture>()
            .iter(app.world())
            .find(|picture| picture.of == crate::thumbnail_panel::PictureOf::Pane(window.1))
            .and_then(|picture| picture.tip.clone());
        assert_eq!(
            tip.as_deref(),
            Some("cabin\npane 1, side panel and window"),
            "its tooltip names both panes"
        );
        let door = (
            drawn_at(&app, panel.0, DOOR),
            drawn_at(&app, window.0, DOOR),
        );
        press_door(&mut app, window, "the window");
        let centre = at_room_centre(&mut app, panel.2);
        assert!(
            centre.distance(door.0) < 1e-2,
            "the panel too: Door {} at the centre of its room, {centre}",
            door.0
        );
        assert!(!pane_fits(&app, panel.2));
        assert!(door.0.distance(door.1) > 1.0, "each pane in its own place");
    }

    #[test]
    fn a_press_on_an_empty_cell_of_a_panes_picture_moves_nothing() {
        let (mut app, handle) = pane_app();
        let (_, view, panel) = open_panel(&mut app, &handle, cabin_with_ramp());
        let (_, _, window) = open_pane_window(&mut app, &handle, 1, hold());
        let of = crate::thumbnail_panel::PictureOf::Pane(view);
        let grid = picture_grid(&app, of);
        let empty = (0..grid.rows())
            .flat_map(|row| (0..grid.columns()).map(move |column| (column, row)))
            .find(|&(column, row)| grid.at(column, row).is_none())
            .expect("an empty cell beside the ramp's rank");
        let before = [
            standing(&app, panel),
            standing(&app, window),
            canvas_camera(&mut app).1.truncate(),
        ];

        press_cell(&mut app, of, empty);
        let after = [
            standing(&app, panel),
            standing(&app, window),
            canvas_camera(&mut app).1.truncate(),
        ];
        assert_eq!(after, before, "no camera moved");
        assert!(pane_fits(&app, panel), "the panel still frames its net");
        assert!(pane_fits(&app, window), "and the window");
        assert!(
            app.world().resource::<ViewCamera>().auto_fit,
            "and the canvas"
        );
    }

    #[test]
    fn after_a_press_on_a_panes_picture_a_fit_of_that_pane_frames_its_net_again() {
        let (mut app, handle) = pane_app();
        let panel = open_panel(&mut app, &handle, crate::remote::testing::cabin(2));
        let window = open_pane_window(&mut app, &handle, 1, hold());
        for (pane, what) in [(panel, "the panel"), (window, "the window")] {
            let camera = pane.2;
            let fitted = standing(&app, camera);
            press_door(&mut app, pane, what);
            // What `F` over the pane does.
            app.world_mut()
                .get_mut::<crate::pane_render::PaneView>(camera)
                .expect("a pane's view")
                .0
                .fit();
            app.update();
            assert!(pane_fits(&app, camera), "{what}: framing its net again");
            assert!(
                standing(&app, camera).distance(fitted) < 1e-2,
                "{what}: back where its fit had it, {fitted}"
            );
        }
    }

    /// The world point the canvas's camera draws at the centre of the
    /// canvas's room: the primary window below the bar, left of the
    /// inspector and the side panel while they are open and right of the
    /// filter bar while it is, less the app's margin.
    fn at_canvas_room_centre(app: &mut App) -> Vec2 {
        use crate::camera::{FitMargin, canvas_room, screen_to_world};
        let world = app.world_mut();
        let size = world
            .query_filtered::<&Window, With<bevy::window::PrimaryWindow>>()
            .single(world)
            .expect("the primary window")
            .size();
        let room = canvas_room(
            size,
            world.resource::<Inspector>().open,
            world.resource::<crate::inner_views::SidePanel>().open,
            world
                .get_resource::<FilterBar>()
                .is_some_and(|bar| bar.open),
        );
        let room = world
            .get_resource::<FitMargin>()
            .copied()
            .unwrap_or_default()
            .shrink(room);
        let (transform, projection) = world
            .query_filtered::<(&Transform, &Projection), (With<Camera2d>, Without<crate::PaneCamera>)>()
            .single(world)
            .expect("the canvas's camera");
        let Projection::Orthographic(ortho) = projection else {
            panic!("an orthographic camera");
        };
        screen_to_world(
            room.center(),
            size,
            transform.translation.truncate(),
            ortho.scale,
        )
    }

    #[test]
    fn a_press_on_a_cell_of_the_canvas_picture_centres_its_node_in_the_canvas_room_and_stops_its_fit_unless_the_view_filter_leaves_the_node_out()
     {
        use crate::thumbnail_panel::PictureOf;
        use crate::view::ViewFilter;
        const DEPOT_NODE: LayoutNode = LayoutNode::Place(DEPOT);
        // `Platform@Depot` in a group of its own, `Platform`, and the rest
        // in none.
        let mut city = crate::remote::testing::city_with_hold(3, 2);
        city["topology"]["groups"] = json!(["Platform"]);
        city["topology"]["places"][1]["group"] = json!("Platform");
        let (mut app, handle) = pane_app_on(city);
        let (_, _, panel) = open_panel(&mut app, &handle, crate::remote::testing::cabin(2));
        let canvas = canvas_camera(&mut app).0;
        let cameras = |app: &App| [standing(app, canvas), standing(app, panel)];
        let fits = |app: &App| {
            (
                app.world().resource::<ViewCamera>().auto_fit,
                pane_fits(app, panel),
            )
        };
        assert_eq!(fits(&app), (true, true), "both frame their nets");

        // A view filter showing the group `Platform` alone leaves `Depot`
        // out of the drawing; the picture is of the whole net, so its cell
        // is there, and a press on it moves nothing.
        *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::group("Platform");
        app.update();
        assert_eq!(
            app.world().resource::<LayoutRes>().position_of(DEPOT_NODE),
            None,
            "Depot is not drawn"
        );
        let before = cameras(&app);
        let cell = cell_of(&app, PictureOf::Canvas, DEPOT_NODE);
        press_cell(&mut app, PictureOf::Canvas, cell);
        assert_eq!(cameras(&app), before, "no camera moved");
        assert_eq!(fits(&app), (true, true), "and both still frame their nets");

        // The whole net again: a press on Depot's cell draws Depot at the
        // centre of the canvas's room, left of the open side panel.
        *app.world_mut().resource_mut::<ViewFilter>() = ViewFilter::All;
        app.update();
        assert!(app.world().resource::<crate::inner_views::SidePanel>().open);
        let depot = app
            .world()
            .resource::<LayoutRes>()
            .position_of(DEPOT_NODE)
            .expect("Depot is drawn")
            .to_bevy();
        assert!(
            at_canvas_room_centre(&mut app).distance(depot) > 1.0,
            "Depot is off the centre of the canvas's room"
        );
        let before = cameras(&app);
        let cell = cell_of(&app, PictureOf::Canvas, DEPOT_NODE);
        press_cell(&mut app, PictureOf::Canvas, cell);
        let centre = at_canvas_room_centre(&mut app);
        assert!(
            centre.distance(depot) < 1e-2,
            "Depot {depot} at the centre of the canvas's room, {centre}"
        );
        assert_ne!(cameras(&app)[0], before[0], "the canvas's camera moved");
        assert_eq!(cameras(&app)[1], before[1], "the panel's camera stayed");
        assert_eq!(
            fits(&app),
            (false, true),
            "the canvas stopped framing its net, and the panel frames its own"
        );
    }
}
