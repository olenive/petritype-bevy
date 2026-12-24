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
//! A `fire` row is lit while its transition is firable, a `launch` row
//! while its transition has a firing reserved and is switched on, a
//! `cancel` row while it has a firing reserved, each dim otherwise, and a
//! press while dim is still sent (the net says it did nothing, or refuses
//! it, `outranked` for one a transition of higher priority holds back),
//! except while a function the engine abandoned has not returned: then
//! every `fire` and `launch` row is dim, sends nothing, and says why on hover, as a dim
//! Step button does. A `fire` or `launch` row of a transition switched off
//! says so on hover. A `switch` row's toggle shows the transition's switch; every
//! other row is lit. In a read-only view every row is dim and nothing is
//! sent.
//! Resting on a row lights the node it acts on, on the canvas
//! ([`Hovered`], and a ring), and resting on a node lights the rows that
//! act on it. An answer of `nothing`, and an error, is said on a line of
//! its own under the status line until the next press, with the control's
//! label
//! (`Change: Change is not enabled`, [`ViewerLog::refusal`]).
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

use crate::abandoned::Abandoned;
use crate::camera::canvas_left_inset;
use crate::controls::{
    BAR_FONT_SIZE, BAR_HEIGHT, ControlButton, Tooltip, TooltipText, button_bundle, label_bundle,
    show_tooltip, truncate,
};
use crate::convert::ToBevy;
use crate::filter::FilterBar;
use crate::inner_views::Hovered;
use crate::key_sheet::{SheetHeading, SheetRow};
use crate::mirror::{LayoutRes, MirrorSystems};
use crate::pane_render::IsInnerWindow;
use crate::reader::{ControlInfo, Epoch, NetEvents, NetReader, NetView, PressAnswer, PressStatus};
use crate::remote::TIMEOUT;
use crate::remote::wire::may_stand;
use crate::run::ViewMode;
use crate::selection::Selection;
use crate::speed::SpeedDraft;
use crate::theme::{Paint, Palette, Theme};
use crate::view::ViewIndex;
use crate::viewer_log::ViewerLog;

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
/// The digits' row of the key sheet: [`act_on_legend`] reads them.
pub(crate) const DIGITS_ROW: SheetRow = SheetRow {
    keys: "1 to 9",
    words: "press the legend's rows, in order",
    heading: SheetHeading::NetControls,
};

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
                    dim_row_tip
                        .after(crate::controls::hover)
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
    log: ResMut<'w, ViewerLog>,
    view_mode: Res<'w, ViewMode>,
    abandoned: Res<'w, Abandoned>,
}

impl LegendActions<'_> {
    fn read_only(&self) -> bool {
        self.view_mode.is_read_only()
    }

    /// Whether `row` fires a transition or launches its reservation while
    /// the net launches nothing for a function the engine abandoned, so
    /// that its press would be refused.
    fn refused(&self, row: usize) -> bool {
        self.abandoned.refusing()
            && self
                .control(row)
                .is_some_and(|control| launches(control.action))
    }

    fn control(&self, row: usize) -> Option<&ControlInfo> {
        self.rows.controls.get(row)
    }

    /// Asks the net to press the control of `row` with `value`, and notes
    /// an answer that comes at once. Nothing in a read-only view, nor for a
    /// `fire` row while a function the engine abandoned has not returned,
    /// whose press would be refused.
    fn send(&mut self, row: usize, value: Value) {
        if self.read_only() {
            return;
        }
        // The next press of a control: the last refusal's line goes.
        ViewerLog::clear_refusal(&mut self.log);
        if self.refused(row) {
            return;
        }
        let Some(name) = self.control(row).map(|control| control.name.clone()) else {
            return;
        };
        if let Some(answer) = self.net.press(&name, value) {
            self.note(answer);
        }
    }

    /// Puts an answer of `nothing`, or an error, on the refusal's line, with
    /// the control's label: `Change: Change is not enabled`; and one
    /// `pressed` that says why its firing was not waited for.
    fn note(&mut self, answer: PressAnswer) {
        if answer.status == PressStatus::Pressed && answer.reason.is_none() {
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
        // One a relay had no answer to in time goes on, and is no refusal.
        let failed = matches!(
            &answer.status,
            PressStatus::Error(code) if may_stand(code) || code == TIMEOUT
        );
        let said = crate::marked::Said::composed(answer.line, reason)
            .in_full(answer.full)
            .led(&format!("{label}: "));
        self.log.tell(said, failed, None);
    }

    /// Whether a toggle row is on: a `switch` row's transition's switch,
    /// read from the net, any other's last value.
    fn toggle_on(&self, row: usize) -> bool {
        match self
            .control(row)
            .and_then(|control| control.action.zip(control.node))
        {
            Some((Action::Switch, ControlNode::Transition(transition))) => {
                self.net.outer().is_switched_on(transition)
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

/// Over a dim row the tooltip says why, where the viewer knows: over a
/// `fire` or `launch` row while a function the engine abandoned has not
/// returned, in the words of a dim Step button ([`Abandoned::standing`]), since the net
/// launches nothing until the function returns; otherwise over a `fire` or
/// `launch` row whose transition is switched off, that it is
/// ([`switched_off_tip`]). Moving off hides it:
/// [`hover`](crate::controls::hover) hides what no system shows.
fn dim_row_tip(
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    net: NetReader,
    rows: Res<LegendRows>,
    abandoned: Res<Abandoned>,
    parts: Query<(&Interaction, AnyOf<(&LegendRow, &LegendWidget)>)>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    let Some(control) = parts
        .iter()
        .filter(|(interaction, _)| **interaction != Interaction::None)
        .find_map(|(_, (row, widget))| row.map(|row| row.0).or(widget.map(|w| w.row())))
        .and_then(|row| rows.controls.get(row))
    else {
        return;
    };
    let text = launches(control.action)
        .then(|| abandoned.standing(abandoned.now()))
        .flatten()
        .or_else(|| switched_off_tip(&net.outer(), control));
    if let Some(text) = text {
        show_tooltip(&windows, &mut tooltip, &mut tooltip_text, &text);
    }
}

/// What the tooltip says over a `fire` or `launch` row whose transition is
/// switched off, which keeps it dim, in the words the tooltip and the
/// inspector name that state with: `Load is switched off`. `None` for any
/// other row.
fn switched_off_tip(outer: &NetView, control: &ControlInfo) -> Option<String> {
    match control.action.zip(control.node) {
        Some((Action::Fire | Action::Launch, ControlNode::Transition(transition)))
            if !outer.is_switched_on(transition) =>
        {
            let name = outer.transition(transition)?.name;
            Some(format!(
                "{name} is {}",
                crate::controls::state_label(crate::view::TransitionState::SwitchedOff)
            ))
        }
        _ => None,
    }
}

/// Whether a control of `action` launches a firing, which every launch
/// refusal of the net refuses: a `fire` control's, and a `launch`
/// control's of a reservation.
fn launches(action: Option<Action>) -> bool {
    matches!(action, Some(Action::Fire | Action::Launch))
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

/// How a row is lit: dim (a `fire` row whose transition cannot fire now,
/// a `launch` row whose transition has no firing reserved or is switched
/// off, either while the net refuses every launch for a function it
/// abandoned, a `cancel` row whose transition has no firing reserved, a
/// toggle that is off, every row of a read-only view), and whether its
/// toggle is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowLight {
    dim: bool,
    on: bool,
}

/// How each row is lit, from the outer net and the rows, `refusing` while
/// the net launches nothing for a function it abandoned.
fn row_lights(
    outer: &NetView,
    rows: &LegendRows,
    read_only: bool,
    refusing: bool,
) -> Vec<RowLight> {
    let firable = outer.firable();
    rows.controls
        .iter()
        .zip(&rows.rows)
        .map(|(control, state)| {
            let toggle = Widget::of(&control.kind) == Widget::Toggle;
            let on = match control.action.zip(control.node) {
                Some((Action::Switch, ControlNode::Transition(transition))) => {
                    outer.is_switched_on(transition)
                }
                _ => state.value == Value::Bool(true),
            };
            let cannot_fire = match control.action.zip(control.node) {
                Some((Action::Fire, ControlNode::Transition(transition))) => {
                    refusing || !firable.contains(&transition)
                }
                // Lit while its transition has a firing reserved and is
                // switched on, so that a launch would start it.
                Some((Action::Launch, ControlNode::Transition(transition))) => {
                    refusing || !outer.is_reserved(transition) || !outer.is_switched_on(transition)
                }
                // Lit while there is a reservation to cancel, which a
                // function the engine abandoned does not keep from it.
                Some((Action::Cancel, ControlNode::Transition(transition))) => {
                    !outer.is_reserved(transition)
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
    abandoned: Res<Abandoned>,
    mut row_nodes: Query<(&LegendRow, &Interaction, &mut BackgroundColor), Without<LegendWidget>>,
    mut buttons: Query<(&LegendWidget, &Interaction, &mut BackgroundColor), Without<LegendRow>>,
    mut borders: Query<(&LegendWidget, &Interaction, &mut BorderColor)>,
    mut thumbs: Query<(&LegendThumb, &mut Node)>,
    mut texts: Query<(&LegendBoxText, &mut Text, &mut TextColor)>,
    mut lit: Local<Option<((crate::reader::EnabledKey, bool), Vec<RowLight>)>>,
) {
    let palette = theme.palette();
    let outer = net.outer();
    // Worked out again only when what they read may have moved: the
    // firable set and the switches, the refusal, the rows, the mode.
    let refusing = abandoned.refusing();
    let key = (outer.enabled_key(), refusing);
    if rows.is_changed() || view_mode.is_changed() || lit.as_ref().is_none_or(|(at, _)| *at != key)
    {
        *lit = Some((
            key,
            row_lights(&outer, &rows, view_mode.is_read_only(), refusing),
        ));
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
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use bevy::ecs::system::RunSystemOnce;
    use bevy::time::TimeUpdateStrategy;
    use petritype::control::Control;
    use petritype::style::{PlaceStyle, Rgb, Style};
    use petritype::{Command, Guard, Lent, NetBuilder, PlaceId, TakeArc, TransitionId};
    use serde_json::{Value as Json, json};

    use super::*;
    use crate::LayoutNode;
    use crate::camera::{UiPointer, ViewCamera};
    use crate::controls::StatusText;
    use crate::filter_bar::FILTER_BAR_WIDTH;
    use crate::log_window::refusal_drawn;
    use crate::mirror::{MirrorPlugin, NetRes};
    use crate::remote::testing::{answer, live_city, live_on, no_progress, transition};
    use crate::remote::{RemoteNet, ScriptedHandle};
    use crate::run::{Executor, Pace, RunMode};
    use crate::selection::Inspector;

    /// A traffic light declaring a control of every kind, in this order: a
    /// `fire` button on `Change`, a `switch` toggle on `Go`, a slider, a
    /// select and a text `inject` into `Waiting`; then two this viewer
    /// cannot read, a kind and an action it does not know. `Light` is
    /// filled with its token's fill, and holds red.
    fn five_kinds() -> Json {
        json!({
            "protocol_version": 4, "runtime": "python", "net": "traffic-light",
            "generation": 1, "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Light", "type_name": "Colour", "serializable": true,
                     "style": {"fill": "token"}},
                    {"name": "Waiting", "type_name": "str", "serializable": true},
                    {"name": "Passed", "type_name": "str", "serializable": true},
                ],
                "tie_break": "first_declared",
                "transitions": [transition("Go"), transition("Change")],
                "arcs": [
                    {"name": "cars", "place": "Waiting", "transition": "Go", "direction": "in",
                     "does": "take", "list_of": "all", "at_least": 0},
                    {"name": "light", "place": "Light", "transition": "Go", "direction": "in",
                     "does": "read"},
                    {"name": "passed", "place": "Passed", "transition": "Go", "direction": "out", "count": 1},
                    {"name": "light", "place": "Light", "transition": "Change", "direction": "in",
                     "does": "take"},
                    {"name": "light", "place": "Light", "transition": "Change", "direction": "out", "count": 1},
                ],
                "controls": [
                    {"name": "change", "label": "Change", "kind": "button", "node": "Change",
                     "action": "fire"},
                    {"name": "go", "label": "Go on", "kind": "toggle", "node": "Go",
                     "action": "switch", "config": {"value": true}},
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
                "Go": {"switched_on": true, "enabled": false, "reserved": [], "in_flight": [], "between_tries": [],
                       "enabling_degree": 0, "waiting_for_free_token": false, "firable": false, "waiting_for_thread": false,
                       "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}},
                "Change": {"switched_on": true, "enabled": true, "reserved": [], "in_flight": [], "between_tries": [],
                           "enabling_degree": 1, "waiting_for_free_token": false, "firable": true, "waiting_for_thread": false,
                           "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}},
            },
            "marking": {"places": {
                "Light": {"count": 1, "tokens": [{"id": "1", "label": "'red'", "fill": "#ff6347"}]},
                "Waiting": {"count": 0, "tokens": []},
                "Passed": {"count": 0, "tokens": []},
            }},
            "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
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
            .insert_resource(Executor::Blocking)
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
            .resource::<ViewerLog>()
            .refusal()
            .map(str::to_string)
    }

    /// The library's words of the last press's note, which the status
    /// line's hover shows, where the note was composed in their place.
    fn press_sentence(app: &App) -> Option<String> {
        app.world()
            .resource::<ViewerLog>()
            .refusal_said()
            .and_then(|said| said.sentence.clone())
    }

    fn status(app: &mut App) -> String {
        crate::controls::drawn_text::<StatusText>(app.world_mut()).unwrap_or_default()
    }

    /// A window with the pointer in it, so that a tooltip can be shown.
    fn pointer_window(app: &mut App) {
        let mut window = Window::default();
        window.set_cursor_position(Some(Vec2::new(60.0, 120.0)));
        app.world_mut().spawn((window, bevy::window::PrimaryWindow));
        app.update();
    }

    /// What the tooltip says, while it is shown.
    fn tip(app: &mut App) -> Option<String> {
        use crate::controls::{Tooltip, TooltipText};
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
                    view.fill(LIGHT, token),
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

        // A `switch` toggle sends the flipped switch of its transition,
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
            json!({"method": "switched", "params": {"transition": "Go", "switched_on": false,
                   "marking_stamp": 4, "running": false, "running_stamp": 0}})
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

    /// A press of a control that fires and cannot launch is refused with
    /// the reason's code, and its message is noted with the control's
    /// label, never `nothing`; a control that chose to do nothing is noted
    /// with its reason; any other error with its message.
    #[test]
    fn an_answer_of_nothing_and_an_error_are_said_on_a_line_of_their_own_with_the_label() {
        let (mut app, handle) = remote_legend(five_kinds(), ViewMode::Interactive);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            100,
        )));
        press(&mut app, LegendWidget::Press(0));
        let (id, _, params) = handle.sent_requests().pop().expect("a press");
        assert_eq!(params, json!({"control": "change"}));
        handle.take_sent();
        let refused =
            "press of change is refused: transition \"Change\" is not enabled: no binding";
        handle.push(
            json!({"id": id, "error": {"code": "not_enabled", "message": refused}}).to_string(),
        );
        app.update();
        let said = format!("Change: {refused}");
        assert_eq!(note(&app).as_deref(), Some(said.as_str()));
        app.update();
        assert_eq!(refusal_drawn(&mut app), said);
        assert!(
            status(&mut app).starts_with("fired: 0"),
            "the status line keeps its usual text: {}",
            status(&mut app)
        );

        // A control that chose to do nothing, with its reason.
        digit(&mut app, 4);
        key(&mut app, KeyCode::Enter, Key::Enter);
        let (id, _, _) = handle.sent_requests().pop().expect("a press");
        handle.take_sent();
        handle.push(
            json!({"id": id, "result": {"status": "nothing", "reason": "the queue is full",
                                        "running": false, "running_stamp": 0,
                                         "marking_stamp": 3}})
            .to_string(),
        );
        app.update();
        assert_eq!(note(&app).as_deref(), Some("+ Car: the queue is full"));

        // An error, its message with the control's label, until the next
        // press, whatever that comes to.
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
        assert_eq!(note(&app), None, "put away by the press, not its answer");
        answer(
            &handle,
            json!({"status": "pressed", "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        app.update();
        assert_eq!(note(&app), None);
        assert_eq!(refusal_drawn(&mut app), "");
        // A press that was done and failed a key: the key, by its fields.
        press(&mut app, LegendWidget::Press(0));
        let (id, _, _) = handle.sent_requests().pop().expect("a press");
        handle.take_sent();
        let data = json!({"key": "colour", "place": "Light", "token": "1"});
        let error = json!({"code": "key_failed", "message": "no colour", "data": data});
        handle.push(json!({"id": id, "error": error}).to_string());
        app.update();
        assert_eq!(
            note(&app).as_deref(),
            Some("Change: key colour of token 1 at Light failed")
        );
        // It stands, however long, until a click on it.
        for _ in 0..100 {
            app.update();
        }
        let said = "Change: key colour of token 1 at Light failed";
        assert_eq!(refusal_drawn(&mut app), said);
        let world = app.world_mut();
        let line = world
            .query_filtered::<Entity, With<crate::log_window::RefusalLine>>()
            .single(world)
            .expect("one line");
        world.entity_mut(line).insert(Interaction::Pressed);
        app.update();
        assert_eq!(note(&app), None);
        assert_eq!(refusal_drawn(&mut app), "");
    }

    /// While the net refuses every launch for a function it abandoned, a
    /// `fire` row is dim, its transition enabled or not; every other row
    /// is lit as ever.
    #[test]
    fn a_fire_row_is_dim_while_the_net_refuses_every_launch() {
        use crate::remote::RemoteNet;
        let (app, _handle) = remote_legend(five_kinds(), ViewMode::Interactive);
        let outer = NetView::of_outer(app.world().resource::<RemoteNet>());
        let rows = app.world().resource::<LegendRows>();
        let lit = row_lights(&outer, rows, false, false);
        let refusing = row_lights(&outer, rows, false, true);
        assert!(!lit[0].dim, "Change can fire");
        assert!(refusing[0].dim, "nothing launches");
        assert_eq!(lit[1..], refusing[1..], "the other rows as they were");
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
            "the `switch` toggle on, Go being switched on"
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
            json!({"method": "enabled", "params": {"transitions": {
                       "Go": {"enabling_degree": 1, "waiting_for_free_token": false,
                              "firable": true, "waiting_for_thread": false},
                       "Change": {"enabling_degree": 0, "waiting_for_free_token": false,
                                  "firable": false, "waiting_for_thread": false}},
                   "marking_stamp": 3, "running": false, "running_stamp": 0}})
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
            json!({"method": "enabled", "params": {"transitions": {
                       "Go": {"enabling_degree": 0, "waiting_for_free_token": false,
                              "firable": false, "waiting_for_thread": false},
                       "Change": {"enabling_degree": 1, "waiting_for_free_token": false,
                                  "firable": true, "waiting_for_thread": false}},
                   "marking_stamp": 3, "running": false, "running_stamp": 0}})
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
            Style::default().with_fill(match colour.as_str() {
                "red" => Rgb(0xff, 0x63, 0x47),
                _ => Rgb(0x32, 0xcd, 0x32),
            })
        });
        b.place_style(lamp, PlaceStyle::fill_token());
        let change = b
            .transition(
                "Change",
                (TakeArc::new(lamp).named("colour"),),
                (lamp.named("lamp"),),
                |colour: Lent<String>| (if colour == "red" { "green" } else { "red" }.to_string(),),
            )
            .id();
        let serve = b
            .transition(
                "Serve",
                (TakeArc::new(queue).named("car"),),
                (served.named("served").passing_on("car"),),
                |car: Lent<String>| (car.pass_on(),),
            )
            .id();
        b.control(Control::fire("serve", "Serve", serve));
        b.control(Control::switch("lamp", "Lamp on", change));
        b.control(
            Control::slider("speed", "Speed", 0.0, 10.0, 1.0, 3.0, move |value, _| {
                Ok(match value {
                    Value::Number(n) => Some(Command::put(log, format!("speed {n}"))),
                    _ => None,
                })
            })
            .expect("a slider of finite numbers in order"),
        );
        b.control(
            Control::select("mode", "Mode", ["calm", "busy"], "calm", move |value, _| {
                Ok(match value {
                    Value::Text(mode) => Some(Command::put(log, format!("mode {mode}"))),
                    _ => None,
                })
            })
            .expect("a select whose initial option is among its options"),
        );
        b.control(
            Control::inject("car", "+ Car", queue, |value, _| match value {
                Value::Text(name) => name,
                _ => String::new(),
            })
            .with_kind(ControlKind::Text {
                placeholder: Some("name".into()),
            })
            .expect("a text control takes no initial value to check"),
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

    fn lamp_fill(app: &mut App) -> Option<Color> {
        app.world_mut()
            .run_system_once(|net: NetReader| {
                let view = net.view();
                let token = *view.tokens(LAMP).first()?;
                view.fill(LAMP, token)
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

    /// A fire button whose transition would take only a token a firing in
    /// flight reads: the net refuses the press in the library's words,
    /// naming the reader's firing, and the status line says them with the button's
    /// label; once the reader lands, the press serves the car.
    #[test]
    fn a_press_refused_because_a_reader_holds_the_token_says_why() {
        use petritype::ReadArc;
        let mut b = NetBuilder::new();
        let queue = b.place::<String>("Queue");
        let served = b.place::<String>("Served");
        let looks = b.place::<()>("Looks");
        b.seed(queue, ["Ada".to_string()]);
        b.seed(looks, [()]);
        // Look waits at the gate, so that it stays in flight while the
        // viewer lands what has returned every frame.
        let gate = crate::gate::Gate::default();
        let looking = gate.clone();
        let look = b
            .transition(
                "Look",
                (
                    TakeArc::new(looks).named("look"),
                    ReadArc::new(queue).named("car"),
                ),
                (),
                move |_: Lent<()>, _: &String| looking.wait(),
            )
            .id();
        let serve = b
            .transition(
                "Serve",
                (TakeArc::new(queue).named("car"),),
                (served.named("served").passing_on("car"),),
                |car: Lent<String>| (car.pass_on(),),
            )
            .id();
        b.control(Control::fire("serve", "Serve", serve));
        let net = b.build().expect("the queue builds");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        let looking = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire(look)
            .expect("Look launches")
            .expect("named");

        press(&mut app, LegendWidget::Press(0));
        let said = note(&app).expect("the refusal is noted");
        assert_eq!(
            said,
            "Serve: Serve waits for a free token: firing 1 of Look reads a token it would take"
        );
        let sentence = press_sentence(&app).expect("on the hover");
        assert!(
            sentence.starts_with("Serve: transition \"Serve\" waits for a free token")
                && sentence.contains("\"Look\""),
            "{sentence}"
        );
        app.update();
        assert_eq!(refusal_drawn(&mut app), said);

        gate.open();
        let net = &mut app.world_mut().resource_mut::<NetRes>().into_inner().0;
        let landed = net.wait(&[looking]).expect("of this net");
        assert!(landed[0].landed(), "Look lands");
        press(&mut app, LegendWidget::Press(0));
        app.update();
        assert_eq!(labels(&mut app, PlaceId::new(1)), ["\"Ada\""], "served");
    }

    /// A fire button whose transition function fails: the press is answered
    /// at its launch, and once the net has landed the failure the status
    /// line says so with the button's label, as for a press refused, the
    /// token back in its place and the mode as it was. Under either
    /// executor: one waits for the function within the press, the other
    /// lands it on a later frame.
    #[test]
    fn a_press_whose_firing_fails_says_so_on_the_status_line() {
        use crate::run::RunMode;
        use petritype::control::Control;
        for executor in [Executor::Blocking, Executor::Threads] {
            let mut b = NetBuilder::new();
            let queue = b.place::<String>("Queue");
            let served = b.place::<String>("Served");
            b.seed(queue, ["Ada".to_string()]);
            let serve = b
                .transition(
                    "Serve",
                    (TakeArc::new(queue).named("car"),),
                    (served.named("served"),),
                    |_: Lent<String>| {
                        Err::<(String,), _>(std::io::Error::other("the till is shut"))
                    },
                )
                .id();
            b.control(Control::fire("serve", "Serve", serve));
            let net = b.build().expect("the queue builds");
            let mut app = legend_app(
                move |app| {
                    app.insert_resource(NetRes(net));
                },
                ViewMode::Interactive,
            );
            app.insert_resource(executor);

            press(&mut app, LegendWidget::Press(0));
            let started = std::time::Instant::now();
            while note(&app).is_none() {
                assert!(
                    started.elapsed() < Duration::from_secs(2),
                    "{executor:?}: the failure is said"
                );
                std::thread::sleep(Duration::from_millis(1));
                app.update();
            }
            let said = note(&app).expect("the failure is noted");
            assert!(
                said.starts_with("Serve: transition \"Serve\"")
                    && said.ends_with("failed: the till is shut"),
                "{executor:?}: {said}"
            );
            assert_eq!(labels(&mut app, PlaceId::new(0)), ["\"Ada\""], "back");
            assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        }
    }

    /// A press whose firing fails names its transition on the status line
    /// as a press refused does, by its name alone, never by its id: `Serve`
    /// is the net's second transition, `TransitionId(1)`, and the note says
    /// `transition "Serve" failed: ...` with the error whole.
    #[test]
    fn a_press_whose_firing_fails_names_its_transition_as_a_refusal_does() {
        let mut b = NetBuilder::new();
        let queue = b.place::<String>("Queue");
        let served = b.place::<String>("Served");
        b.seed(queue, ["Ada".to_string()]);
        b.transition(
            "Tidy",
            (TakeArc::new(served).named("car"),),
            (),
            |_: Lent<String>| (),
        );
        let serve = b
            .transition(
                "Serve",
                (TakeArc::new(queue).named("car"),),
                (served.named("served"),),
                |_: Lent<String>| {
                    Err::<(String,), _>(std::io::Error::other("the till is shut; try later"))
                },
            )
            .id();
        assert_eq!(serve, TransitionId::new(1));
        b.control(Control::fire("serve", "Serve now", serve));
        let net = b.build().expect("the queue builds");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );

        press(&mut app, LegendWidget::Press(0));
        for _ in 0..10 {
            if note(&app).is_some() {
                break;
            }
            app.update();
        }
        let said = "Serve now: transition \"Serve\" failed: the till is shut; try later";
        assert_eq!(note(&app).as_deref(), Some(said));
        app.update();
        assert_eq!(refusal_drawn(&mut app), said);
    }

    /// A launch control is drawn with the widget of its kind, lit while its
    /// transition has a firing reserved and dim otherwise. Pressed with
    /// nothing reserved, the net refuses it in the library's words, said
    /// with its label; pressed once a fire control reserved, it launches
    /// the reservation with the value its kind carries, a button none and a
    /// toggle its boolean, and the press lands it within the frame, as a
    /// fire control's does under the blocking executor.
    #[test]
    fn a_launch_row_is_lit_while_its_transition_has_a_reservation_and_launches_it() {
        use petritype::control::Control;
        use petritype::{AskFiring, FiringInfo};
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let shipped = b.place::<String>("Shipped");
        b.seed(inbox, [7, 8]);
        let ship = b
            .transition(
                "Ship",
                (TakeArc::new(inbox).named("order"), AskFiring),
                (shipped.named("shipped"),),
                |order: Lent<u32>, firing: FiringInfo| {
                    (format!("{} {:?}", *order, firing.launch_value()),)
                },
            )
            .waits_for_launch()
            .id();
        b.control(Control::fire("reserve", "Reserve", ship));
        b.control(Control::launch("ship", "Ship", ship));
        b.control(
            Control::launch("rush", "Rush", ship)
                .with_kind(ControlKind::Toggle)
                .expect("a toggle takes no initial value to check"),
        );
        let net = b.build().expect("the desk builds");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        let palette = app.world().resource::<Theme>().palette();
        let dim = palette.button_idle.with_alpha(DIM);
        let reserved = |app: &App| app.world().resource::<NetRes>().0.firings_reserved().len();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(1)),
            dim,
            "nothing reserved"
        );

        press(&mut app, LegendWidget::Press(1));
        let said = note(&app).expect("the press is refused");
        assert!(
            said.starts_with("Ship: transition \"Ship\"")
                && said.contains("has no firing reserved"),
            "{said}"
        );

        press(&mut app, LegendWidget::Press(0));
        app.update();
        assert_eq!(reserved(&app), 1, "the fire control reserved");
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(1)),
            palette.button_idle,
            "a firing reserved"
        );
        press(&mut app, LegendWidget::Press(1));
        assert_eq!(reserved(&app), 0);
        assert_eq!(
            labels(&mut app, shipped.id()),
            ["\"7 None\""],
            "a button's none"
        );
        app.update();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(1)),
            dim,
            "launched: nothing reserved"
        );

        press(&mut app, LegendWidget::Press(0));
        press(&mut app, LegendWidget::Press(2));
        assert_eq!(reserved(&app), 0);
        assert_eq!(
            labels(&mut app, shipped.id()),
            ["\"7 None\"", "\"8 Bool(true)\""],
            "a toggle's boolean"
        );
    }

    /// The status line says the note the transition function of the last
    /// landing handed back, as text, beside the count of landings: here a
    /// press of a launch control lands it; a later landing with none says
    /// none.
    #[test]
    fn the_status_line_says_the_note_of_the_last_landing() {
        use petritype::control::Control;
        use petritype::{AskFiring, FiringInfo};
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let shipped = b.place::<u32>("Shipped");
        b.seed(inbox, [7, 0, 8]);
        let ship = b
            .transition(
                "Ship",
                (TakeArc::new(inbox).named("order"), AskFiring),
                (shipped.named("shipped").passing_on("order"),),
                |order: Lent<u32>, firing: FiringInfo| {
                    if *order > 0 {
                        firing.note(&format!("shipped order {}", *order));
                    }
                    (order.pass_on(),)
                },
            )
            .waits_for_launch()
            .id();
        b.control(Control::fire("reserve", "Reserve", ship));
        b.control(Control::launch("ship", "Ship", ship));
        let net = b.build().expect("the desk builds");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        let ship_one = |app: &mut App| {
            press(app, LegendWidget::Press(0));
            press(app, LegendWidget::Press(1));
            app.update();
            status(app)
        };
        assert!(!status(&mut app).contains("note: "), "{}", status(&mut app));
        let said = ship_one(&mut app);
        assert!(
            said.starts_with("fired: 1   note: shipped order 7   state: "),
            "{said}"
        );
        let said = ship_one(&mut app);
        assert!(
            said.starts_with("fired: 2   state: "),
            "the last landing handed no note: {said}"
        );
        let said = ship_one(&mut app);
        assert!(
            said.starts_with("fired: 3   note: shipped order 8   state: "),
            "{said}"
        );
    }

    /// While a function the engine abandoned has not returned, a launch row is
    /// dim and sends nothing, as a fire row is, though its transition has a
    /// firing reserved: the net would refuse the launch.
    #[test]
    fn until_an_abandoned_function_returns_a_launch_row_is_dim_and_sends_nothing() {
        use crate::abandoned::Abandoned;
        use crate::gate::Gate;
        use petritype::Net;
        use petritype::control::Control;
        let (started, held) = (Gate::default(), Gate::default());
        let (starting, holding) = (started.clone(), held.clone());
        // A net inside whose Hold's transition function waits at a gate,
        // abandoned when its firing is cancelled: the whole tree launches
        // nothing meanwhile.
        let mut inner = NetBuilder::new();
        let holds = inner.place::<()>("Holds");
        inner.seed(holds, [()]);
        let hold = inner
            .transition(
                "Hold",
                (TakeArc::new(holds).named("hold"),),
                (),
                move |_: Lent<()>| {
                    starting.open();
                    holding.wait();
                },
            )
            .id();
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let desk = b.place_nested::<Net>("Desk");
        b.seed(inbox, [7]);
        b.seed(desk, [inner.build().expect("the inner net builds")]);
        b.stepping(desk, petritype::Stepping::Passive);
        let ship = b
            .transition(
                "Ship",
                (TakeArc::new(inbox).named("order"),),
                (),
                |_: Lent<u32>| {},
            )
            .waits_for_launch()
            .id();
        b.control(Control::launch("ship", "Ship", ship));
        let mut net = b.build().expect("the desk builds");
        net.fire(ship).expect("Ship reserves").expect("named");
        let token = net.tokens(desk.id()).next().expect("the desk's net").0;
        net.nested_scope(desk.id(), token, |nets| {
            nets[0].1.fire(hold).expect("Hold launches").expect("named");
            started.wait();
            nets[0].1.cancel_in_flight();
        })
        .expect("the desk's net");
        let inside = net.nested(desk.id(), token).expect("a nested place")[0]
            .1
            .abandoned()
            .len();
        assert_eq!(inside, 1, "Hold's function runs on");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        // Lets Hold's function return before the net goes, a failed
        // assertion included.
        struct Release(Gate);
        impl Drop for Release {
            fn drop(&mut self) {
                self.0.open();
            }
        }
        let _release = Release(held);
        assert!(app.world().resource::<Abandoned>().refusing());
        let palette = app.world().resource::<Theme>().palette();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            palette.button_idle.with_alpha(DIM),
            "dim, though Ship has a firing reserved"
        );
        press(&mut app, LegendWidget::Press(0));
        digit(&mut app, 0);
        assert_eq!(note(&app), None, "nothing sent, so nothing refused");
        assert_eq!(
            app.world().resource::<NetRes>().0.firings_reserved().len(),
            1,
            "still reserved"
        );
    }

    /// In process, a launch row is lit while its transition has a firing
    /// reserved and is switched on, and a cancel row while it has a firing
    /// reserved, each dim otherwise. A press while dim is still sent: the
    /// net refuses a cancel with nothing reserved, and a launch while the
    /// transition is switched off, the reservation standing, each in the
    /// library's words with the label. Resting on the launch row of a
    /// transition switched off says so; the cancel row says nothing. A
    /// cancel's press fails the oldest reservation, its token back.
    #[test]
    fn a_launch_row_is_dim_while_its_transition_is_switched_off_and_a_cancel_row_lit_while_it_has_a_reservation()
     {
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        b.seed(inbox, [7, 8]);
        let ship = b
            .transition(
                "Ship",
                (TakeArc::new(inbox).named("order"),),
                (),
                |_: Lent<u32>| {},
            )
            .waits_for_launch()
            .auto_concurrency(2)
            .id();
        b.control(Control::fire("reserve", "Reserve", ship));
        b.control(Control::switch("on", "Ship On", ship));
        b.control(Control::launch("ship", "Ship", ship));
        b.control(Control::cancel("drop", "Drop", ship));
        let net = b.build().expect("the desk builds");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        pointer_window(&mut app);
        let palette = app.world().resource::<Theme>().palette();
        let (lit, dim) = (palette.button_idle, palette.button_idle.with_alpha(DIM));
        let rows = |app: &mut App| {
            [LegendWidget::Press(2), LegendWidget::Press(3)].map(|row| colour_of(app, row))
        };
        let reserved = |app: &App| -> Vec<petritype::FiringId> {
            let net = &app.world().resource::<NetRes>().0;
            net.firings_reserved().iter().map(|r| r.firing).collect()
        };
        assert_eq!(rows(&mut app), [dim, dim], "nothing reserved");

        press(&mut app, LegendWidget::Press(3));
        let said = note(&app).expect("the cancel is refused");
        assert!(
            said.starts_with("Drop: transition \"Ship\"")
                && said.contains("has no firing reserved"),
            "{said}"
        );

        press(&mut app, LegendWidget::Press(0));
        press(&mut app, LegendWidget::Press(0));
        app.update();
        assert_eq!(reserved(&app).len(), 2, "the fire control reserved twice");
        assert_eq!(rows(&mut app), [lit, lit], "reserved, switched on");

        press(&mut app, LegendWidget::Press(1));
        app.update();
        assert!(!app.world().resource::<NetRes>().0.is_switched_on(ship));
        assert_eq!(
            rows(&mut app),
            [dim, lit],
            "switched off: no launch, and still a cancel"
        );
        set_widget(&mut app, LegendWidget::Press(2), Interaction::Hovered);
        app.update();
        assert_eq!(tip(&mut app).as_deref(), Some("Ship is switched off"));
        set_widget(&mut app, LegendWidget::Press(2), Interaction::None);
        set_widget(&mut app, LegendWidget::Press(3), Interaction::Hovered);
        app.update();
        assert_eq!(tip(&mut app), None, "a cancel row says nothing of it");
        set_widget(&mut app, LegendWidget::Press(3), Interaction::None);

        let [oldest, younger] = reserved(&app)[..] else {
            panic!("two reserved");
        };
        press(&mut app, LegendWidget::Press(2));
        assert_eq!(
            note(&app),
            Some(format!(
                "Ship: Ship is not enabled: switched off, and firing {oldest} stays reserved"
            )),
            "a dim launch row still sends"
        );
        assert_eq!(
            press_sentence(&app),
            Some(format!(
                "Ship: transition \"Ship\" is not enabled: switched off; its firing {oldest} \
                 stays reserved"
            )),
        );
        assert_eq!(reserved(&app).len(), 2, "the reservation stands");

        press(&mut app, LegendWidget::Press(3));
        app.update();
        assert_eq!(reserved(&app), [younger], "the oldest cancelled");
        let net = &app.world().resource::<NetRes>().0;
        assert_eq!(net.counts().failed, 1);
        assert_eq!(net.count(inbox.id()), 1, "its order back");
        assert_eq!(rows(&mut app), [dim, lit]);

        press(&mut app, LegendWidget::Press(3));
        press(&mut app, LegendWidget::Press(1));
        app.update();
        assert!(reserved(&app).is_empty());
        assert_eq!(
            rows(&mut app),
            [dim, dim],
            "switched on, with nothing reserved"
        );
    }

    /// A fire row of a transition switched off is dim and says so on hover,
    /// in the words a launch row says it with; a press of it is still
    /// sent, and the net's refusal noted. Switched on and firable, it is
    /// lit and says nothing.
    #[test]
    fn a_fire_row_of_a_transition_switched_off_says_so_on_hover_as_a_launch_row_does() {
        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        b.seed(inbox, [7]);
        let ship = b
            .transition(
                "Ship",
                (TakeArc::new(inbox).named("order"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        b.control(Control::fire("serve", "Serve", ship));
        b.control(Control::switch("on", "Ship On", ship));
        let net = b.build().expect("the desk builds");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        pointer_window(&mut app);
        let palette = app.world().resource::<Theme>().palette();
        let hover = |app: &mut App| {
            set_widget(app, LegendWidget::Press(0), Interaction::Hovered);
            app.update();
            let said = tip(app);
            set_widget(app, LegendWidget::Press(0), Interaction::None);
            app.update();
            said
        };
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            palette.button_idle
        );
        assert_eq!(hover(&mut app), None, "lit: nothing to say");

        press(&mut app, LegendWidget::Press(1));
        app.update();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            palette.button_idle.with_alpha(DIM),
            "switched off"
        );
        assert_eq!(hover(&mut app).as_deref(), Some("Ship is switched off"));

        press(&mut app, LegendWidget::Press(0));
        assert_eq!(
            note(&app).as_deref(),
            Some("Serve: Ship is not enabled: switched off"),
            "a dim fire row still sends"
        );
        assert_eq!(
            press_sentence(&app).as_deref(),
            Some("Serve: transition \"Ship\" is not enabled: switched off")
        );
        assert_eq!(app.world().resource::<NetRes>().0.count(inbox.id()), 1);
    }

    /// `Load` of the conformance net `kiln` as a runner tells it, which
    /// waits for its launch, switched on, with two firings reserved (4 and
    /// 5), and its three controls: a `switch` toggle, a `launch` button and
    /// a `cancel` button, each on `Load`.
    fn kiln_load() -> Json {
        use crate::remote::testing::transition_with;
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "kiln",
            "generation": 1, "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Greenware", "type_name": "Pot", "serializable": true},
                    {"name": "Kiln", "type_name": "Pot", "serializable": true},
                ],
                "tie_break": "first_declared",
                "transitions": [transition_with("Load", json!({"waits_for_launch": true,
                                                               "auto_concurrency": 2}))],
                "arcs": [
                    {"name": "pots", "place": "Greenware", "transition": "Load", "direction": "in",
                     "does": "take", "list_of": 2},
                    {"name": "loaded", "place": "Kiln", "transition": "Load", "direction": "out",
                     "count": 1},
                ],
                "controls": [
                    {"name": "load_switch", "label": "Load On", "kind": "toggle", "node": "Load",
                     "action": "switch"},
                    {"name": "launch_load", "label": "Launch Load", "kind": "button",
                     "node": "Load", "action": "launch"},
                    {"name": "cancel_load", "label": "Cancel Load", "kind": "button",
                     "node": "Load", "action": "cancel"},
                ],
            },
            "transitions": {
                "Load": {"switched_on": true, "enabled": false, "in_flight": [], "between_tries": [],
                         "reserved": [
                             {"firing": 4, "reserved_at": "2026-12-08T10:00:00.000Z", "tokens": []},
                             {"firing": 5, "reserved_at": "2026-12-08T10:00:01.000Z", "tokens": []},
                         ],
                         "enabling_degree": 0, "waiting_for_free_token": false, "firable": false,
                         "waiting_for_thread": false,
                         "counts": {"reserved": 2, "launched": 0, "landed": 0, "failed": 0}},
            },
            "marking": {"places": {
                "Greenware": {"count": 0, "tokens": []},
                "Kiln": {"count": 0, "tokens": []},
            }},
            "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []},
            "clock": {"kind": "real", "now": "2026-12-08T10:00:02.000Z"},
        })
    }

    /// On a runner, a `cancel` control is read with its action and its
    /// transition, and lit while the transition has a firing reserved, a
    /// function the engine abandoned leaving it lit; its press is sent as
    /// any other's, and an answer naming the firing it failed, `cancelled`,
    /// is a press that did something, noted nowhere. A `launch` row is dim
    /// once the transition is switched off, says so on hover, and its press
    /// is still sent, the refusal noted with its label; with nothing
    /// reserved both rows are dim, and a reservation lights them again.
    #[test]
    fn on_a_runner_a_cancel_row_is_read_and_lit_by_a_reservation_and_a_launch_row_by_the_switch_too()
     {
        use crate::remote::RemoteNet;
        const LOAD: TransitionId = TransitionId::new(0);
        let (mut app, handle) = remote_legend(kiln_load(), ViewMode::Interactive);
        pointer_window(&mut app);
        let controls = app
            .world_mut()
            .run_system_once(|net: NetReader| net.view().controls())
            .expect("the reader runs");
        let read: Vec<(&str, Option<Action>, Option<ControlNode>)> = controls
            .iter()
            .map(|control| (control.name.as_str(), control.action, control.node))
            .collect();
        let load = Some(ControlNode::Transition(LOAD));
        assert_eq!(
            read,
            [
                ("load_switch", Some(Action::Switch), load),
                ("launch_load", Some(Action::Launch), load),
                ("cancel_load", Some(Action::Cancel), load),
            ]
        );
        let palette = app.world().resource::<Theme>().palette();
        let (lit, dim) = (palette.button_idle, palette.button_idle.with_alpha(DIM));
        let rows = |app: &mut App| {
            [LegendWidget::Press(1), LegendWidget::Press(2)].map(|row| colour_of(app, row))
        };
        let reserved = |app: &mut App| {
            app.world_mut()
                .run_system_once(|net: NetReader| net.view().firings_reserved().len())
                .expect("the reader runs")
        };
        assert_eq!(rows(&mut app), [lit, lit], "two reserved, switched on");
        {
            let outer = NetView::of_outer(app.world().resource::<RemoteNet>());
            let refusing = row_lights(&outer, app.world().resource::<LegendRows>(), false, true);
            assert!(refusing[1].dim, "a launch is refused");
            assert!(!refusing[2].dim, "a cancel is not");
        }

        press(&mut app, LegendWidget::Press(2));
        let (id, _, params) = handle.sent_requests().pop().expect("a press");
        assert_eq!(params, json!({"control": "cancel_load"}));
        handle.take_sent();
        handle.push(
            json!({"method": "failed", "params": {"firing": 4, "transition": "Load",
                       "kind": "cancelled", "error": "cancelled", "put_back": [],
                       "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        handle.push(
            json!({"id": id, "result": {"status": "pressed", "marking_stamp": 4,
                                        "running": false, "running_stamp": 0,
                       "firings": [{"firing": 4, "transition": "Load", "status": "failed",
                                    "kind": "cancelled", "error": "cancelled"}]}})
            .to_string(),
        );
        app.update();
        assert_eq!(note(&app), None, "pressed: nothing to note");
        assert_eq!(reserved(&mut app), 1, "the oldest cancelled");
        assert_eq!(rows(&mut app), [lit, lit], "one still reserved");

        handle.push(
            json!({"method": "switched", "params": {"transition": "Load", "switched_on": false,
                       "marking_stamp": 5, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        app.update();
        assert_eq!(rows(&mut app), [dim, lit], "switched off");
        set_widget(&mut app, LegendWidget::Press(1), Interaction::Hovered);
        app.update();
        assert_eq!(tip(&mut app).as_deref(), Some("Load is switched off"));
        set_widget(&mut app, LegendWidget::Press(1), Interaction::None);
        app.update();
        assert_eq!(tip(&mut app), None, "moving off hides it");

        press(&mut app, LegendWidget::Press(1));
        let (id, _, params) = handle.sent_requests().pop().expect("a press");
        assert_eq!(
            params,
            json!({"control": "launch_load"}),
            "a dim row still sends"
        );
        handle.take_sent();
        let words = "transition \"Load\" is not enabled: switched off; its firing 5 stays reserved";
        handle.push(
            json!({"id": id, "error": {"code": "not_enabled", "message": words}}).to_string(),
        );
        app.update();
        assert_eq!(note(&app), Some(format!("Launch Load: {words}")));
        assert_eq!(reserved(&mut app), 1, "the reservation stands");

        handle.push(
            json!({"method": "switched", "params": {"transition": "Load", "switched_on": true,
                       "marking_stamp": 6, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        handle.push(
            json!({"method": "failed", "params": {"firing": 5, "transition": "Load",
                       "kind": "cancelled", "error": "cancelled", "put_back": [],
                       "marking_stamp": 7, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        app.update();
        assert_eq!(reserved(&mut app), 0);
        assert_eq!(rows(&mut app), [dim, dim], "nothing reserved");
        handle.push(
            json!({"method": "reserved", "params": {"firing": 6, "transition": "Load",
                       "reserved_at": "2026-12-08T10:00:03.000Z", "tokens": [],
                       "marking_stamp": 8, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        app.update();
        assert_eq!(rows(&mut app), [lit, lit], "reserved again");
    }

    /// A fire button whose transition function fails at once, while the
    /// token it took is still on its way in: the status line says so once
    /// the token is in at the transition, as it flashes, not before.
    #[test]
    fn a_press_whose_firing_fails_at_once_says_so_once_its_token_is_in() {
        use crate::view::{Departing, TransitionState, TransitionView};
        const FRAME: Duration = Duration::from_millis(16);
        let mut b = NetBuilder::new();
        let queue = b.place::<String>("Queue");
        let served = b.place::<String>("Served");
        b.seed(queue, ["Ada".to_string()]);
        let serve = b
            .transition(
                "Serve",
                (TakeArc::new(queue).named("car"),),
                (served.named("served"),),
                |_: Lent<String>| Err::<(String,), _>(std::io::Error::other("the till is shut")),
            )
            .id();
        b.control(Control::fire("serve", "Serve", serve));
        let net = b.build().expect("the queue builds");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        app.insert_resource(Pace {
            step_tween: FRAME * 6,
            activate_tween: FRAME * 6,
        })
        .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME));
        let going_in = |app: &mut App| {
            let mut query = app.world_mut().query::<&Departing>();
            query.iter(app.world()).count()
        };
        let failed = |app: &mut App| {
            let mut query = app.world_mut().query::<&TransitionView>();
            query
                .iter(app.world())
                .any(|view| view.id == serve && view.state == TransitionState::Failed)
        };

        press(&mut app, LegendWidget::Press(0));
        let mut frames = 0;
        for _ in 0..20 {
            if going_in(&mut app) == 0 {
                if frames > 0 {
                    break;
                }
            } else {
                assert_eq!(note(&app), None, "not while the token is on its way in");
                assert!(!failed(&mut app), "nor drawn failed");
                frames += 1;
            }
            app.update();
        }
        assert_eq!(going_in(&mut app), 0, "the token gets in");
        assert!(frames >= 4, "it took its move to get in: {frames}");
        assert!(failed(&mut app), "in: Serve flashes");
        let said = note(&app).expect("and the failure is said then");
        assert!(said.ends_with("failed: the till is shut"), "{said}");
    }

    /// A fire button whose transition is enabled and held back by one of
    /// higher priority: its row is dim, and the net refuses a press naming
    /// the transition that outranks it, which the status line says with the
    /// button's label, composed from the refusal's fields with the
    /// library's words on the hover; once that one has fired, the row is
    /// lit and a press serves the car.
    #[test]
    fn a_press_of_an_outranked_transition_is_dim_and_refused_saying_what_outranks_it() {
        let mut b = NetBuilder::new();
        let queue = b.place::<String>("Queue");
        let served = b.place::<String>("Served");
        let alarms = b.place::<()>("Alarms");
        b.seed(queue, ["Ada".to_string()]);
        b.seed(alarms, [()]);
        let serve = b
            .transition(
                "Serve",
                (TakeArc::new(queue).named("car"),),
                (served.named("served").passing_on("car"),),
                |car: Lent<String>| (car.pass_on(),),
            )
            .id();
        let sound = b
            .transition(
                "Sound",
                (TakeArc::new(alarms).named("alarm"),),
                (),
                |_: Lent<()>| {},
            )
            .priority(5.0)
            .id();
        b.control(Control::fire("serve", "Serve", serve));
        let net = b.build().expect("the queue builds");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        app.update();
        let palette = app.world().resource::<Theme>().palette();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            palette.button_idle.with_alpha(DIM),
            "Serve is enabled and outranked"
        );

        press(&mut app, LegendWidget::Press(0));
        let said = note(&app).expect("the refusal is noted");
        assert_eq!(said, "Serve: Serve is outranked by Sound (priority 5)");
        let sentence = press_sentence(&app).expect("on the hover");
        assert!(
            sentence.starts_with("Serve: transition \"Serve\"")
                && sentence.contains("is outranked")
                && sentence.contains("\"Sound\""),
            "{sentence}"
        );
        app.update();
        assert_eq!(refusal_drawn(&mut app), said);
        assert_eq!(labels(&mut app, PlaceId::new(1)), Vec::<String>::new());

        let net = &mut app.world_mut().resource_mut::<NetRes>().into_inner().0;
        net.fire_with(sound, petritype::Launch::WAIT)
            .expect("Sound fires");
        app.update();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            palette.button_idle,
            "nothing holds Serve back"
        );
        press(&mut app, LegendWidget::Press(0));
        app.update();
        assert_eq!(labels(&mut app, PlaceId::new(1)), ["\"Ada\""], "served");
    }

    /// `Weigh`, which takes a parcel from `Parcels` to `Weighed` and whose
    /// guard `on_scale` panics while `broken` holds, and the control
    /// `weigh`, labelled `Weigh`, that fires it. Two parcels.
    fn scale(broken: &Arc<AtomicBool>) -> petritype::Net {
        let broken = Arc::clone(broken);
        let mut b = NetBuilder::new();
        let parcels = b.place::<u32>("Parcels");
        let weighed = b.place::<u32>("Weighed");
        b.seed(parcels, [1, 2]);
        let weigh = b
            .transition(
                "Weigh",
                (TakeArc::new(parcels).named("parcel"),),
                (weighed.named("weighed").passing_on("parcel"),),
                |parcel: Lent<u32>| (parcel.pass_on(),),
            )
            .guard(Guard::function("on_scale", ("parcel",), move |_: &u32| {
                if broken.load(Ordering::SeqCst) {
                    panic!("the scale is broken");
                }
                true
            }))
            .inline()
            .id();
        b.control(Control::fire("weigh", "Weigh", weigh));
        b.build().expect("the scale builds")
    }

    /// The bar and the legend on [`scale`] in process, its guard broken
    /// while `broken` holds.
    fn scale_in_process(broken: &Arc<AtomicBool>) -> App {
        let net = scale(broken);
        legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        )
    }

    /// The same on [`scale`] served by the Rust runner's state machine.
    fn scale_on_runner(broken: &Arc<AtomicBool>) -> App {
        let built = Arc::clone(broken);
        let entry = petritype_runner::NetEntry::new("scale", move |_| Ok(scale(&built)));
        let remote = crate::remote::testing::live_carrying(vec![entry], "scale");
        legend_app(
            move |app| {
                app.insert_resource(remote);
            },
            ViewMode::Interactive,
        )
    }

    /// What the status line says of the last launch refused.
    fn launch_note(app: &App) -> Option<String> {
        app.world()
            .resource::<ViewerLog>()
            .refusal()
            .map(str::to_string)
    }

    /// How many parcels are weighed.
    fn weighed(app: &mut App) -> usize {
        app.world_mut()
            .run_system_once(|net: NetReader| {
                let view = net.view();
                let place = view
                    .places()
                    .into_iter()
                    .find(|place| place.name == "Weighed")
                    .expect("Weighed")
                    .id;
                view.tokens(place).len()
            })
            .expect("the reader runs")
    }

    /// The Rust runner's words for a launching call `act` whose guard
    /// panicked: `net_function_failed`, as it answers `fire` and `step`, and
    /// as its run stops.
    fn panicked(act: &str) -> String {
        format!(
            "{act} met an error before any launch: the net's own code panicked: the scale is \
             broken"
        )
    }

    /// Fire, and Repeat Fire, on a net in process whose guard panics do not
    /// stop the viewer: the failure is said on the status line in the words
    /// the Rust runner answers `fire` with, which the viewer shows the same
    /// for that runner's net, and the mode stops. The net is left as the
    /// library leaves it, and fires once the guard answers.
    #[test]
    fn a_fire_whose_guard_panics_is_said_as_the_runner_answers_it() {
        let broken = Arc::new(AtomicBool::new(true));
        let mut app = scale_in_process(&broken);
        key(&mut app, KeyCode::ArrowRight, Key::ArrowRight);
        app.update();
        assert_eq!(launch_note(&app), Some(panicked("a firing")));
        assert_eq!(refusal_drawn(&mut app), panicked("a firing"));
        assert_eq!(weighed(&mut app), 0);
        *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
        app.update();
        app.update();
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        assert_eq!(weighed(&mut app), 0);

        let mut runner = scale_on_runner(&broken);
        key(&mut runner, KeyCode::ArrowRight, Key::ArrowRight);
        for _ in 0..3 {
            runner.update();
        }
        assert_eq!(launch_note(&runner), launch_note(&app), "as the runner's");

        broken.store(false, Ordering::SeqCst);
        key(&mut app, KeyCode::ArrowRight, Key::ArrowRight);
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(weighed(&mut app), 1, "usable once the guard answers");
    }

    /// The same of Step, in the words the Rust runner answers `step` with.
    #[test]
    fn a_step_whose_guard_panics_is_said_as_the_runner_answers_it() {
        let broken = Arc::new(AtomicBool::new(true));
        let mut app = scale_in_process(&broken);
        key(&mut app, KeyCode::KeyS, Key::Character("s".into()));
        app.update();
        assert_eq!(launch_note(&app), Some(panicked("a step")));
        assert_eq!(weighed(&mut app), 0);

        let mut runner = scale_on_runner(&broken);
        key(&mut runner, KeyCode::KeyS, Key::Character("s".into()));
        for _ in 0..3 {
            runner.update();
        }
        assert_eq!(launch_note(&runner), launch_note(&app), "as the runner's");

        broken.store(false, Ordering::SeqCst);
        key(&mut app, KeyCode::KeyS, Key::Character("s".into()));
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(weighed(&mut app), 1, "usable once the guard answers");
    }

    /// Activate on a net in process whose guard panics goes idle, saying
    /// the failure in the words the Rust runner's run stops with
    /// (`execution_stopped`, reason `transition_failed`), and once the
    /// guard answers it weighs every parcel.
    #[test]
    fn activate_whose_guard_panics_stops_as_the_runners_run_stops() {
        use crate::remote::Transport;
        let broken = Arc::new(AtomicBool::new(true));
        let mut app = scale_in_process(&broken);
        *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
        app.update();
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        assert_eq!(launch_note(&app), Some(panicked("the run's next firing")));

        let built = Arc::clone(&broken);
        let entry = petritype_runner::NetEntry::new("scale", move |_| Ok(scale(&built)));
        let mut runner = crate::remote::testing::RunnerTransport::carrying(vec![entry]);
        for (id, method) in [("1", "load"), ("2", "start")] {
            let line = json!({"id": id, "method": method, "params": {"net": "scale"}});
            runner.send(&line.to_string()).expect("the runner takes it");
        }
        let stopped = runner
            .receive()
            .expect("the runner writes")
            .iter()
            .filter_map(|line| serde_json::from_str::<Json>(line).ok())
            .find(|line| line["method"] == "execution_stopped")
            .expect("the run stops")["params"]
            .clone();
        assert_eq!(stopped["reason"], "transition_failed");
        assert_eq!(launch_note(&app).as_deref(), stopped["message"].as_str());

        broken.store(false, Ordering::SeqCst);
        *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(weighed(&mut app), 2, "usable once the guard answers");
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
    }

    /// A press of a control that fires a transition whose guard panics, on
    /// a net in process, is said with the control's label in the words the
    /// Rust runner answers `press` with, the same as for that runner's net;
    /// once the guard answers, a press fires it.
    #[test]
    fn a_press_whose_guard_panics_is_said_as_the_runner_answers_it() {
        let broken = Arc::new(AtomicBool::new(true));
        let mut app = scale_in_process(&broken);
        press(&mut app, LegendWidget::Press(0));
        let said = format!("Weigh: {}", panicked("a press of \"weigh\""));
        assert_eq!(note(&app), Some(said.clone()));
        app.update();
        assert_eq!(refusal_drawn(&mut app), said);
        assert_eq!(weighed(&mut app), 0);

        let mut runner = scale_on_runner(&broken);
        press(&mut runner, LegendWidget::Press(0));
        runner.update();
        assert_eq!(note(&runner), Some(said), "as the runner's");

        broken.store(false, Ordering::SeqCst);
        press(&mut app, LegendWidget::Press(0));
        app.update();
        assert_eq!(weighed(&mut app), 1, "usable once the guard answers");
    }

    /// On a runner, a fire row is dim while its transition is enabled and
    /// not firable, as the state and each `enabled` say; a press is still
    /// sent, and the runner's refusal, `outranked`, is said on the status
    /// line in its own words with the button's label.
    #[test]
    fn on_a_runner_an_outranked_fire_row_is_dim_and_its_refusal_is_noted() {
        let mut state = five_kinds();
        state["transitions"]["Change"]["firable"] = json!(false);
        let (mut app, handle) = remote_legend(state, ViewMode::Interactive);
        let palette = app.world().resource::<Theme>().palette();
        let dim = palette.button_idle.with_alpha(DIM);
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            dim,
            "Change is enabled and outranked"
        );

        press(&mut app, LegendWidget::Press(0));
        let (id, _, params) = handle.sent_requests().pop().expect("a press");
        assert_eq!(
            params,
            json!({"control": "change"}),
            "a dim row still sends"
        );
        handle.take_sent();
        let words = "transition \"Change\" is outranked: transition \"Go\", of higher priority, \
                     is firable";
        handle
            .push(json!({"id": id, "error": {"code": "outranked", "message": words}}).to_string());
        app.update();
        assert_eq!(note(&app), Some(format!("Change: {words}")));

        handle.push(
            json!({"method": "enabled", "params": {"transitions": {
                       "Change": {"enabling_degree": 1, "waiting_for_free_token": false,
                                  "firable": true, "waiting_for_thread": false}},
                   "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        app.update();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            palette.button_idle,
            "firable now"
        );
    }

    /// While a function the engine abandoned has not returned, a `fire` row
    /// is dim, sends nothing by widget or by key, since the net would refuse
    /// it, and says why on hover in the words of a dim Step button; a row
    /// that fires nothing still sends, and has no such tooltip. The net's clock
    /// is simulated and stopped, so that the time the words count since the
    /// launch is the same whenever they are written.
    #[test]
    fn until_an_abandoned_function_returns_a_fire_row_sends_nothing_and_says_why_on_hover() {
        use crate::abandoned::Abandoned;
        let mut state = five_kinds();
        state["abandoned"] = json!([{"firing": 3, "transition": "Change", "kind": "timed_out",
                                     "launched_at": "2026-12-08T10:00:00.000Z"}]);
        state["clock"] = json!({"kind": "simulated", "now": "2026-12-08T10:00:03.000Z", "rate": 0});
        let (mut app, handle) = remote_legend(state, ViewMode::Interactive);
        pointer_window(&mut app);
        assert!(app.world().resource::<Abandoned>().refusing());
        let palette = app.world().resource::<Theme>().palette();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(0)),
            palette.button_idle.with_alpha(DIM),
            "dim, though Change is firable"
        );

        handle.take_sent();
        press(&mut app, LegendWidget::Press(0));
        digit(&mut app, 0);
        assert_eq!(
            presses(&handle),
            Vec::<Json>::new(),
            "a fire row sends nothing"
        );
        press(&mut app, LegendWidget::Press(1));
        assert_eq!(
            presses(&handle),
            [json!({"control": "go", "value": false})],
            "a switch still sends"
        );

        // Counted on the net's clock, as the tooltip counts it.
        let abandoned = app.world().resource::<Abandoned>();
        let standing = abandoned
            .standing(abandoned.now())
            .expect("a function runs");
        assert!(
            standing.starts_with("launches refused: Change ran out of time"),
            "{standing}"
        );
        assert!(standing.ends_with(", 3.0 s"), "{standing}");
        set_widget(&mut app, LegendWidget::Press(0), Interaction::Hovered);
        app.update();
        assert_eq!(tip(&mut app), Some(standing));
        set_widget(&mut app, LegendWidget::Press(0), Interaction::None);
        set_widget(&mut app, LegendWidget::Press(1), Interaction::Hovered);
        app.update();
        assert_eq!(tip(&mut app), None, "a switch row says nothing of it");
    }

    /// A press of a control that fires an async function, under the
    /// blocking executor, waits for it on Bevy's task pool and lands it
    /// within the frame. Where the program's executor runs its tasks on the
    /// calling thread, as a browser's does, the net refuses that wait: the
    /// status line says why with the control's label, and the firing lands
    /// once the executor has run it.
    #[test]
    fn a_press_whose_wait_for_an_async_function_would_block_is_said_with_its_label() {
        let mut b = NetBuilder::new();
        let boxes = b.place::<u32>("Boxes");
        let packed = b.place::<u32>("Packed");
        b.seed(boxes, [1, 2]);
        let pack = b
            .transition_async(
                "Pack",
                (TakeArc::new(boxes).named("box"),),
                (packed.named("box").passing_on("box"),),
                |boxed: petritype::Loan<u32>| async move { (boxed.pass_on(),) },
            )
            .id();
        b.control(Control::fire("pack", "Pack a box", pack));
        let net = b.build().expect("the net builds");
        let mut app = legend_app(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            ViewMode::Interactive,
        );
        let counts = |app: &App| {
            let counts = app.world().resource::<NetRes>().0.counts();
            (counts.launched, counts.landed)
        };

        press(&mut app, LegendWidget::Press(0));
        assert_eq!(counts(&app), (1, 1), "landed within the frame");
        assert_eq!(note(&app), None);

        let queue = crate::gate::TaskQueue::default();
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .set_spawner(queue.spawner())
            .expect("the outermost net");
        press(&mut app, LegendWidget::Press(0));
        assert_eq!(counts(&app), (2, 1), "launched, not waited for");
        let said = note(&app).expect("a note");
        assert!(
            said.starts_with("Pack a box: a wait for firing 2 of transition \"Pack\" would block"),
            "{said}"
        );
        assert_eq!(queue.run(), 1);
        app.update();
        assert_eq!(counts(&app), (2, 2), "landed once the executor ran it");
    }

    #[test]
    fn a_net_in_process_is_pressed_through_its_legend_by_widget_and_by_key() {
        let mut app = local_legend(ViewMode::Interactive);
        assert_eq!(
            lamp_fill(&mut app),
            Some(Color::srgb_u8(0xff, 0x63, 0x47)),
            "a local token filled by its place's style"
        );
        assert_eq!(panel(&mut app).3, "v Controls (5)");

        // `serve`, a fire button: nothing to serve, so refused with the
        // reason, said on the status line with its label.
        press(&mut app, LegendWidget::Press(0));
        assert_eq!(
            note(&app).as_deref(),
            Some("Serve: Serve is not enabled: no binding")
        );
        assert_eq!(
            press_sentence(&app).as_deref(),
            Some("Serve: transition \"Serve\" is not enabled: no binding")
        );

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

        // `lamp`, a switch toggle: `2` switches Change off, and the row
        // shows it off; the widget switches it on again.
        digit(&mut app, 1);
        let switched_on = |app: &mut App| {
            app.world_mut()
                .run_system_once(|net: NetReader| net.view().is_switched_on(LAMP_CHANGE))
                .expect("the reader runs")
        };
        assert!(!switched_on(&mut app));
        let palette = app.world().resource::<Theme>().palette();
        assert_eq!(
            colour_of(&mut app, LegendWidget::Press(1)),
            palette.button_idle.with_alpha(DIM)
        );
        press(&mut app, LegendWidget::Press(1));
        assert!(switched_on(&mut app));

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

        // Step fires Change, and the new fill is read on the new token.
        app.world_mut()
            .resource_mut::<crate::run::Stepper>()
            .request_fire();
        for _ in 0..6 {
            app.update();
        }
        assert_eq!(labels(&mut app, LAMP), ["\"green\""]);
        assert_eq!(lamp_fill(&mut app), Some(Color::srgb_u8(0x32, 0xcd, 0x32)));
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
        with_ui_layout_at(app, UVec2::new(1280, 720));
    }

    /// [`with_ui_layout`] on a target `size` big.
    fn with_ui_layout_at(app: &mut App, size: UVec2) {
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
                    && laid_out(world, other).is_some_and(|r| {
                        // What a scrolled list cuts off covers nothing.
                        let seen = world
                            .get::<bevy::ui::CalculatedClip>(other)
                            .map_or(r, |clip| clip.clip.intersect(r));
                        !seen.intersect(rect).is_empty()
                    })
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

    /// A primary window `width` by `height`, the size of a
    /// [`with_ui_layout_at`] target.
    fn primary_window_at(app: &mut App, width: u32, height: u32) {
        let window = Window {
            resolution: bevy::window::WindowResolution::new(width, height),
            ..default()
        };
        app.world_mut().spawn((window, bevy::window::PrimaryWindow));
    }

    /// Every node displayed and laid out at a size, by entity, and where it
    /// is: what the pointer could see.
    fn displayed_nodes(app: &mut App) -> Vec<(Entity, Rect)> {
        let world = app.world_mut();
        let all: Vec<Entity> = world
            .query_filtered::<Entity, With<Node>>()
            .iter(world)
            .collect();
        let mut shown: Vec<(Entity, Rect)> = all
            .into_iter()
            .filter(|&entity| displayed(world, entity))
            .filter_map(|entity| laid_out(world, entity).map(|at| (entity, at)))
            .filter(|(_, at)| at.width() > 0.0 && at.height() > 0.0)
            .collect();
        shown.sort_by_key(|(entity, _)| *entity);
        shown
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
    fn the_thumbnail_panel_and_the_settings_window_sit_whole_at_the_bottom_right_clear_of_the_bar_and_the_legend_and_a_hover_over_the_panel_shows_nothing_more()
     {
        use crate::activity_window::{ActivityWindow, ActivityWindowRoot};
        use crate::camera::INSPECTOR_WIDTH;
        use crate::thumbnail_panel::{
            CellSize, LABEL_GAP, LINE_HEIGHT, MIN_HEIGHT, MIN_WIDTH, PADDING, PictureLabel,
            STACK_GAP, ThumbnailPanelRoot, ThumbnailPicture,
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
        let (panel, picture, label, window) = (
            only::<ThumbnailPanelRoot>(&mut app),
            only::<ThumbnailPicture>(&mut app),
            only::<PictureLabel>(&mut app),
            only::<ActivityWindowRoot>(&mut app),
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
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let panel_at =
            shown_whole(&mut app, panel).unwrap_or_else(|why| panic!("the panel: {why}"));
        let window_at =
            shown_whole(&mut app, window).unwrap_or_else(|why| panic!("the window: {why}"));
        clear("the panel", panel_at);
        clear("the window", window_at);
        assert!(
            near(window_at.max.y, panel_at.min.y - STACK_GAP),
            "the window {window_at:?} the gap above the panel {panel_at:?}"
        );
        assert!(
            panel_at.max.x >= 1280.0 - 16.0 && panel_at.max.y >= 720.0 - 16.0,
            "at the bottom-right corner: {panel_at:?}"
        );

        // The panel is the thumbnail and its padding, at least its floors,
        // with the thumbnail centred. With the panes' pictures on, the row
        // is the canvas's picture and its label under it, a gap between,
        // the two centred on each other, and the panel is the row and its
        // padding with the row centred; with them off, the picture alone.
        // The pointer over the panel or its picture shows nothing more and
        // moves nothing.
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
            set_interaction(app, picture, over);
            app.update();
        };
        let (columns, rows) = grid_size(&app);
        // A thumbnail wider than the old controls' box, the default fit, and
        // a pixel a cell, the panel at its floors.
        let wide = (crate::player::PLAYER_WIDTH as u32).div_ceil(columns as u32);
        // As before the row with the panes' pictures off, and with them on
        // and no pane open, the canvas's picture labelled.
        for panes in [false, true] {
            app.world_mut()
                .resource_mut::<crate::ThumbnailPanel>()
                .thumbnails_for_panes = panes;
            for (fit, what) in [
                (CellSize::Fixed(wide), "wide"),
                (CellSize::default(), "the default fit"),
                (CellSize::Fixed(1), "a pixel a cell"),
            ] {
                app.world_mut().resource_mut::<crate::ThumbnailPanel>().fit = fit;
                hover(&mut app, Interaction::None);
                let (panel_at, picture_at) = at(&mut app);
                let label_at = labelled(&mut app);
                assert_eq!(label_at.is_some(), panes, "{what}: labelled while on");
                assert!(
                    fits(panel_at, picture_at, label_at),
                    "{what}: the panel {panel_at:?} round the thumbnail {picture_at:?} and its label {label_at:?}"
                );
                let away = displayed_nodes(&mut app);
                hover(&mut app, Interaction::Hovered);
                assert_eq!(
                    displayed_nodes(&mut app),
                    away,
                    "{what}: the pointer over the panel shows nothing and moves nothing"
                );
                let window_at = shown_whole(&mut app, window)
                    .unwrap_or_else(|why| panic!("{what}: the window: {why}"));
                clear("the window", window_at);
                assert!(
                    near(window_at.max.y, panel_at.min.y - STACK_GAP),
                    "{what}: the window {window_at:?} the gap above the panel {panel_at:?}"
                );
            }
            hover(&mut app, Interaction::None);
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
            // and its padding, and its label while on, no wider.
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
            app.world_mut().resource_mut::<crate::ThumbnailPanel>().fit = CellSize::default();
            app.update();
        }

        // The inspector open, both move left of it, and stay whole.
        app.world_mut().resource_mut::<Inspector>().open = true;
        app.update();
        for (what, entity) in [("the panel", panel), ("the window", window)] {
            let at = shown_whole(&mut app, entity).unwrap_or_else(|why| panic!("{what}: {why}"));
            assert!(
                at.max.x <= 1280.0 - INSPECTOR_WIDTH + 0.5,
                "{what} left of the inspector: {at:?}"
            );
        }
        // `M` hides the panel, and the window stays, down at the corner.
        app.world_mut().resource_mut::<crate::ThumbnailPanel>().open = false;
        app.update();
        assert!(shown_whole(&mut app, panel).is_err(), "hidden");
        let window_at = shown_whole(&mut app, window).expect("the window stays");
        assert!(
            window_at.max.y >= 720.0 - 16.0,
            "at the corner: {window_at:?}"
        );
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
            CellSize, LABEL_GAP, LINE_HEIGHT, PADDING, STACK_GAP, ThumbnailPanelRoot,
            ThumbnailPicture, settings_cap,
        };
        // A chain of ten ranks, a grid of 1 by 10, which the default fit
        // draws 10 pixels a cell: a thumbnail 100 pixels high.
        let mut b = NetBuilder::new();
        let chain: Vec<_> = (0..5).map(|i| b.place::<u32>(&format!("P{i}"))).collect();
        for (i, pair) in chain.windows(2).enumerate() {
            b.transition(
                format!("T{i}"),
                (TakeArc::new(pair[0]).named("n"),),
                (pair[1].named("n").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            );
        }
        b.transition(
            "T4",
            (TakeArc::new(chain[4]).named("n"),),
            (),
            |_: Lent<u32>| {},
        );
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
        let (panel, picture, window, settings) = (
            only::<ThumbnailPanelRoot>(&mut app),
            only::<ThumbnailPicture>(&mut app),
            only::<ActivityWindowRoot>(&mut app),
            only::<SettingRows>(&mut app),
        );
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let picture_at = shown_whole(&mut app, picture).expect("the thumbnail");
        assert!(near(picture_at.height(), 100.0), "100 high: {picture_at:?}");
        let panel_at = shown_whole(&mut app, panel).expect("the panel");
        let cap = settings_cap(720.0, Some(panel_at.height()));
        assert_eq!(cap, 544.0, "the room over a 100 pixel thumbnail at 720");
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
        // The window stands whole the gap above the panel.
        assert!(
            near(window_at.max.y, panel_at.min.y - STACK_GAP),
            "the window {window_at:?} the gap above the panel {panel_at:?}"
        );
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
        assert_eq!(cap, 531.0);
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
                (TakeArc::new(pair[0]).named("n"),),
                (pair[1].named("n").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            );
        }
        b.transition(
            "T4",
            (TakeArc::new(chain[4]).named("n"),),
            (),
            |_: Lent<u32>| {},
        );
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
    fn the_player_stands_whole_in_the_bottom_left_corner_closed_while_the_history_is_off_and_open_while_it_is_on_with_the_pointer_anywhere()
     {
        use crate::player::{
            BUTTONS, CLOSED_HEIGHT, CLOSED_WIDTH, HistoryTime, HistoryTrack, PLAYER_HEIGHT,
            PLAYER_WIDTH, PlayerBox,
        };
        use crate::thumbnail::History;
        use crate::thumbnail_panel::{MARGIN, ThumbnailPanelRoot};
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout(&mut app);
        primary_window(&mut app);
        app.update();
        app.update();
        let bar = named(&mut app, "petritype control bar");
        let bar = laid_out(app.world(), bar).expect("the bar is laid out");
        let legend = only::<LegendRoot>(&mut app);
        let legend = shown_whole(&mut app, legend).expect("the legend is there");
        let (player, track, line, panel) = (
            only::<PlayerBox>(&mut app),
            only::<HistoryTrack>(&mut app),
            only::<HistoryTime>(&mut app),
            only::<ThumbnailPanelRoot>(&mut app),
        );
        let history_button = bar_button(&mut app, ControlButton::History);
        let cog = bar_button(&mut app, ControlButton::ActivityWindow);
        let open_only: Vec<Entity> = BUTTONS
            .iter()
            .filter(|(button, _)| *button != ControlButton::ActivityWindow)
            .map(|(button, _)| bar_button(&mut app, *button))
            .chain([track, line])
            .collect();
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let on = |app: &App| app.world().resource::<History>().is_on();
        // No pointer over anything: every `Interaction` is `None`, as it
        // stays through this test.
        let pointer_away = |app: &mut App| {
            let mut query = app.world_mut().query::<&Interaction>();
            assert!(
                query.iter(app.world()).all(|i| *i == Interaction::None),
                "the pointer is over nothing"
            );
        };
        let whole = |app: &mut App, entity: Entity, what: &str| {
            shown_whole(app, entity).unwrap_or_else(|why| panic!("{what}: {why}"))
        };
        let in_corner = |at: Rect, width: f32, height: f32| {
            near(at.min.x, MARGIN)
                && near(at.max.y, 720.0 - MARGIN)
                && near(at.width(), width)
                && near(at.height(), height)
        };
        let clear = |what: &str, at: Rect| {
            assert!(
                at.intersect(bar).is_empty() && at.intersect(legend).is_empty(),
                "{what} {at:?} clear of the bar {bar:?} and the legend {legend:?}"
            );
        };

        // Off: closed, the History button and the cog, and nothing else.
        let closed = |app: &mut App| {
            pointer_away(app);
            assert!(!on(app));
            let at = whole(app, player, "the closed player");
            assert!(
                in_corner(at, CLOSED_WIDTH, CLOSED_HEIGHT),
                "closed, {CLOSED_WIDTH} by {CLOSED_HEIGHT} at the corner: {at:?}"
            );
            clear("the closed player", at);
            let history_at = whole(app, history_button, "the History button");
            let cog_at = whole(app, cog, "the cog");
            for (what, inside) in [("History", history_at), ("the cog", cog_at)] {
                assert_eq!(at.intersect(inside), inside, "{what} {inside:?} in {at:?}");
            }
            assert!(
                history_at.max.x < cog_at.min.x,
                "History {history_at:?} left of the cog {cog_at:?}"
            );
            for &part in &open_only {
                assert!(
                    shown_whole(app, part).is_err(),
                    "{:?} only while the history is on",
                    app.world().get::<Name>(part)
                );
            }
            at
        };
        let closed_at = closed(&mut app);
        let panel_at = whole(&mut app, panel, "the thumbnail panel");
        assert!(
            panel_at.intersect(closed_at).is_empty() && panel_at.min.x > 640.0,
            "the thumbnail {panel_at:?} at the other corner"
        );

        // On, by `H`: open, the slider, seven buttons and the line, and no
        // History button; the pointer still away.
        let open = |app: &mut App| {
            pointer_away(app);
            assert!(on(app));
            let at = whole(app, player, "the open player");
            assert!(
                in_corner(at, PLAYER_WIDTH, PLAYER_HEIGHT),
                "open, {PLAYER_WIDTH} by {PLAYER_HEIGHT} at the corner: {at:?}"
            );
            clear("the open player", at);
            for &part in open_only.iter().chain([&cog]) {
                let inside = whole(app, part, "a part of the open player");
                assert_eq!(at.intersect(inside), inside, "{inside:?} in {at:?}");
            }
            assert!(
                shown_whole(app, history_button).is_err(),
                "History only while the history is off"
            );
            at
        };
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        let open_at = open(&mut app);
        assert_eq!(
            whole(&mut app, panel, "the thumbnail panel"),
            panel_at,
            "the thumbnail as it was"
        );

        // The jump to the newest turns it off: closed again, as it was.
        let newest = bar_button(&mut app, ControlButton::HistoryNewest);
        set_interaction(&mut app, newest, Interaction::Pressed);
        app.update();
        set_interaction(&mut app, newest, Interaction::None);
        app.update();
        assert_eq!(
            closed(&mut app),
            closed_at,
            "closed by the jump to the newest"
        );
        // And on and off by `H`, nothing left behind either way.
        for _ in 0..2 {
            key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
            assert_eq!(open(&mut app), open_at);
            key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
            assert_eq!(closed(&mut app), closed_at);
        }
        // `M` hides the thumbnail panel and leaves the player.
        key(&mut app, KeyCode::KeyM, Key::Character("m".into()));
        assert!(shown_whole(&mut app, panel).is_err());
        assert_eq!(closed(&mut app), closed_at, "the player stays");
    }

    #[test]
    fn the_slider_drags_the_history_the_history_button_turns_it_on_at_the_newest_and_g_works_closed_or_open()
     {
        use bevy::time::TimeUpdateStrategy;
        use bevy::ui::RelativeCursorPosition;

        use crate::activity_window::ActivityWindow;
        use crate::player::{HistoryTrack, PlayerBox};
        use crate::run::Stepper;
        use crate::thumbnail::History;
        let mut app = local_legend(ViewMode::Interactive);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )));
        app.world_mut().resource_mut::<Stepper>().request_fire();
        for _ in 0..30 {
            app.update();
        }
        // Time stands still from here, so that the range holds.
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
        app.update();
        let (player, track) = (only::<PlayerBox>(&mut app), only::<HistoryTrack>(&mut app));
        let history_button = bar_button(&mut app, ControlButton::History);
        let width = |app: &App| app.world().get::<Node>(player).map(|node| node.width);
        let history = |app: &App| {
            let history = app.world().resource::<History>();
            (history.is_on(), history.position(), history.range())
        };
        assert_eq!(width(&app), Some(Val::Px(crate::player::CLOSED_WIDTH)));

        // By time, flipped to while off; the History button, the pointer
        // on it: on at the newest, open.
        app.world_mut().resource_mut::<History>().toggle_mode();
        set_interaction(&mut app, history_button, Interaction::Pressed);
        app.update();
        set_interaction(&mut app, history_button, Interaction::None);
        let (is_on, position, range) = history(&app);
        let (first, last) = range.expect("bins to show");
        assert!(
            is_on && last > first + 1,
            "on, a few bins: {first} to {last}"
        );
        assert_eq!(position, Some(last), "at the newest");
        app.update();
        assert_eq!(width(&app), Some(Val::Px(crate::player::PLAYER_WIDTH)));

        // A press on the slider at a quarter, then dragged to the left end
        // and past it, still pressed: the position follows.
        let drag = |app: &mut App, x: f32| {
            let mut slider = app
                .world_mut()
                .get_mut::<RelativeCursorPosition>(track)
                .expect("the slider's cursor");
            // Bevy measures it from the node's centre.
            slider.normalized = Some(Vec2::new(x - 0.5, 0.0));
            set_interaction(app, track, Interaction::Pressed);
            app.update();
            app.world().resource::<History>().position()
        };
        let quarter = first + ((last - first) as f32 * 0.25).round() as u64;
        assert_eq!(drag(&mut app, 0.25), Some(quarter), "a press sets it");
        assert_eq!(drag(&mut app, 0.0), Some(first), "a drag moves it");
        assert_eq!(
            drag(&mut app, -0.5),
            Some(first),
            "past the end: the oldest"
        );
        assert_eq!(drag(&mut app, 1.0), Some(last), "and back to the newest");
        // Released, the pointer moving over it moves nothing.
        set_interaction(&mut app, track, Interaction::Hovered);
        app.world_mut()
            .get_mut::<RelativeCursorPosition>(track)
            .expect("the slider's cursor")
            .normalized = Some(Vec2::new(-0.5, 0.0));
        app.update();
        assert_eq!(history(&app).1, Some(last));
        set_interaction(&mut app, track, Interaction::None);

        // `G` opens and closes the settings window with the player open,
        // and closed.
        let window_open = |app: &App| app.world().resource::<ActivityWindow>().open;
        for closed in [false, true] {
            if closed {
                key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
                assert!(!history(&app).0);
            }
            key(&mut app, KeyCode::KeyG, Key::Character("g".into()));
            assert!(window_open(&app), "G opens it");
            key(&mut app, KeyCode::KeyG, Key::Character("g".into()));
            assert!(!window_open(&app), "and closes it");
        }
        // The slider pressed from off, as an app could, still turns the
        // history on at the newest first.
        assert_eq!(drag(&mut app, 0.0), Some(first));
        assert!(history(&app).0, "on");
        set_interaction(&mut app, track, Interaction::None);
        // Off, and flipped back to by event, the default: a press on the
        // slider turns it on by event.
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        app.world_mut().resource_mut::<History>().toggle_mode();
        drag(&mut app, 1.0);
        assert!(history(&app).0, "on");
        assert_eq!(
            app.world().resource::<History>().mode(),
            crate::thumbnail::HistoryMode::Events
        );
        set_interaction(&mut app, track, Interaction::None);
    }

    #[test]
    fn a_press_on_the_player_never_reaches_the_canvas() {
        use crate::player::PlayerBox;
        use crate::selection::CanvasClick;
        use bevy::ecs::message::Messages;
        use bevy::ui::FocusPolicy;
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout(&mut app);
        let mut window = Window::default();
        // Where the closed player is.
        window.set_cursor_position(Some(Vec2::new(30.0, 700.0)));
        app.world_mut().spawn((window, bevy::window::PrimaryWindow));
        app.add_plugins(crate::camera::CameraPlugin);
        app.update();
        app.update();
        let player = only::<PlayerBox>(&mut app);
        // Every node of it that takes the pointer stops it there, as Bevy
        // UI's focus does, the box itself among them.
        let world = app.world_mut();
        let parts: Vec<Entity> = world
            .query_filtered::<Entity, With<Interaction>>()
            .iter(world)
            .filter(|&entity| {
                std::iter::successors(Some(entity), |e| {
                    world.get::<ChildOf>(*e).map(ChildOf::parent)
                })
                .any(|e| e == player)
            })
            .collect();
        assert!(parts.contains(&player) && parts.len() >= 9, "{parts:?}");
        for &part in &parts {
            assert_eq!(
                world.get::<FocusPolicy>(part),
                Some(&FocusPolicy::Block),
                "{:?}",
                world.get::<Name>(part)
            );
        }
        let clicks = |app: &mut App, over: Option<Entity>| {
            if let Some(over) = over {
                set_interaction(app, over, Interaction::Hovered);
            }
            app.update();
            let mut cursor = app
                .world()
                .resource::<Messages<CanvasClick>>()
                .get_cursor_current();
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.press(MouseButton::Left);
            if let Some(over) = over {
                set_interaction(app, over, Interaction::Pressed);
            }
            app.update();
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.clear();
            mouse.release(MouseButton::Left);
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .clear();
            if let Some(over) = over {
                set_interaction(app, over, Interaction::None);
            }
            let messages = app.world().resource::<Messages<CanvasClick>>();
            cursor.read(messages).count()
        };
        // Over the canvas, a press and release in place is a click on it;
        // over the player, as Bevy UI sees the pointer there, none is.
        assert_eq!(clicks(&mut app, None), 1, "a click on the canvas");
        assert_eq!(clicks(&mut app, Some(player)), 0, "closed");
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        assert_eq!(clicks(&mut app, Some(player)), 0, "open");
        assert_eq!(clicks(&mut app, None), 1, "the canvas again");
    }

    /// The refusal's line stands whole under the bar, right of the legend,
    /// whose rows stay in reach, and left of the inspector.
    #[test]
    fn the_refusals_line_stands_under_the_bar_beside_the_legend() {
        use crate::log_window::{RefusalLine, UnderBar};
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout(&mut app);
        primary_window(&mut app);
        app.world_mut()
            .resource_mut::<ViewerLog>()
            .refuse("Change: Change is not enabled".to_string());
        app.world_mut().resource_mut::<Inspector>().open = true;
        // It reads where the legend was laid out last frame.
        app.update();
        app.update();
        let legend = only::<LegendRoot>(&mut app);
        let legend_at = shown_whole(&mut app, legend).expect("the legend is there");
        let line = only::<RefusalLine>(&mut app);
        let line_at = shown_whole(&mut app, line).unwrap_or_else(|why| panic!("{why}"));
        assert!(
            near(line_at.min.y, crate::BAR_HEIGHT) && near(line_at.min.x, legend_at.max.x + 8.0),
            "{line_at:?} beside {legend_at:?}"
        );
        let under = only::<UnderBar>(&mut app);
        let under_at = laid_out(app.world(), under).expect("laid out");
        let canvas_right = 1280.0 - crate::PanelWidths::default().inspector;
        assert!(near(under_at.max.x, canvas_right), "{under_at:?}");
    }

    /// What a person does with the log: a refused press's line, a click on
    /// it, which opens the window on the refusals alone, whole and beside
    /// the legend; every line by a button; older lines by the wheel over it;
    /// *Save log*; a kind turned off in the settings; and `J`, which closes
    /// it and opens it again on every line.
    #[test]
    fn a_click_on_a_refusal_opens_the_log_on_the_refusals_and_j_on_every_line() {
        use crate::log_window::{LogRoot, LogShows, RefusalLine, SaveLogButton, window_drawn};
        use crate::viewer_log::{LogKind, LogSettings};
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let directory =
            std::env::temp_dir().join(format!("petritype-bevy-log-window-{}", std::process::id()));
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout(&mut app);
        primary_window(&mut app);
        app.world_mut()
            .resource_mut::<crate::thumbnail::RecordSettings>()
            .directory = directory.clone();
        let click = |app: &mut App, entity: Entity| {
            set_interaction(app, entity, Interaction::Pressed);
            app.update();
            set_interaction(app, entity, Interaction::None);
            app.update();
            app.update();
        };
        let shows = |app: &mut App, only: Option<LogKind>| {
            let world = app.world_mut();
            world
                .query::<(Entity, &LogShows)>()
                .iter(world)
                .find(|(_, shows)| shows.0 == only)
                .map(|(entity, _)| entity)
                .expect("a button")
        };
        for nth in 0..50 {
            app.world_mut()
                .resource_mut::<ViewerLog>()
                .warn(format!("warning {nth}"));
        }
        app.world_mut()
            .resource_mut::<ViewerLog>()
            .refuse("Change: Change is not enabled".to_string());
        app.update();
        app.update();
        assert_eq!(window_drawn(&mut app), None, "closed at first");
        let line = only::<RefusalLine>(&mut app);
        click(&mut app, line);
        assert_eq!(refusal_drawn(&mut app), "", "the click puts the line away");
        let (rows, count) = window_drawn(&mut app).expect("open");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(
            rows[0].ends_with("  refused  the net in process  Change: Change is not enabled")
                && rows[0].starts_with("clock "),
            "{rows:?}"
        );
        assert_eq!(count, "1 of 51 lines, 0.0 MB of 2 MB");

        let root = only::<LogRoot>(&mut app);
        let legend = only::<LegendRoot>(&mut app);
        let legend_at = shown_whole(&mut app, legend).expect("the legend is there");
        let root_at = shown_whole(&mut app, root).unwrap_or_else(|why| panic!("{why}"));
        assert!(
            near(root_at.min.y, crate::BAR_HEIGHT)
                && near(root_at.min.x, legend_at.max.x + 8.0)
                && near(root_at.max.x, 1280.0),
            "{root_at:?} beside {legend_at:?}"
        );

        assert!(
            root_at.height() < 80.0,
            "one line covers little of the net: {root_at:?}"
        );

        // Every line, the newest at the bottom; the wheel, only with the
        // pointer over the window, goes to older ones and back.
        let all = shows(&mut app, None);
        click(&mut app, all);
        let last = |app: &mut App| {
            let (rows, count) = window_drawn(app).expect("open");
            (rows.last().cloned().unwrap_or_default(), count)
        };
        assert!(last(&mut app).0.ends_with("Change is not enabled"));
        let wheel = |app: &mut App, y: f32| {
            app.world_mut()
                .write_message(bevy::input::mouse::MouseWheel {
                    unit: bevy::input::mouse::MouseScrollUnit::Line,
                    x: 0.0,
                    y,
                    window: Entity::PLACEHOLDER,
                    phase: bevy::input::touch::TouchPhase::Moved,
                });
            app.update();
        };
        wheel(&mut app, 1.0);
        assert!(last(&mut app).0.ends_with("Change is not enabled"));
        set_interaction(&mut app, all, Interaction::Hovered);
        wheel(&mut app, 1.0);
        let (row, count) = last(&mut app);
        assert!(row.ends_with("warning 47"), "three rows back: {row}");
        assert!(count.ends_with(", 3 newer below"), "{count}");
        // It holds still as a line comes.
        app.world_mut()
            .resource_mut::<ViewerLog>()
            .warn("a later one");
        app.update();
        app.update();
        let (row, count) = last(&mut app);
        assert!(row.ends_with("warning 47"), "{row}");
        assert!(count.ends_with(", 4 newer below"), "{count}");
        wheel(&mut app, -9.0);
        assert!(last(&mut app).0.ends_with("a later one"));
        set_interaction(&mut app, all, Interaction::None);

        let save = only::<SaveLogButton>(&mut app);
        click(&mut app, save);
        let (_, count) = last(&mut app);
        assert!(count.starts_with("saved "), "{count}");
        let saved: Vec<_> = std::fs::read_dir(&directory)
            .expect("the directory")
            .flatten()
            .map(|entry| std::fs::read_to_string(entry.path()).expect("text"))
            .collect();
        std::fs::remove_dir_all(&directory).expect("cleaned up");
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].lines().count(), 52, "the whole log");

        // A kind turned off and none of it kept says so.
        app.world_mut().resource_mut::<LogSettings>().connection = false;
        let connection = shows(&mut app, Some(LogKind::Connection));
        click(&mut app, connection);
        assert_eq!(
            window_drawn(&mut app).expect("open").0,
            ["not logged: the activity settings (G) turn it on"]
        );

        key(&mut app, KeyCode::KeyJ, Key::Character("j".into()));
        app.update();
        assert_eq!(window_drawn(&mut app), None);
        key(&mut app, KeyCode::KeyJ, Key::Character("j".into()));
        app.update();
        assert!(
            last(&mut app).0.ends_with("a later one"),
            "every line again"
        );
    }

    #[test]
    fn the_player_stands_right_of_the_filter_bar_and_of_a_legend_that_reaches_down_to_it_and_is_cut_at_the_canvas_edge()
     {
        use crate::player::{CLOSED_HEIGHT, CLOSED_WIDTH, PLAYER_WIDTH, PlayerBox};
        use crate::thumbnail_panel::MARGIN;
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout(&mut app);
        primary_window(&mut app);
        app.update();
        let (player, legend) = (only::<PlayerBox>(&mut app), only::<LegendRoot>(&mut app));
        let frames = |app: &mut App| {
            // The player reads where the legend was laid out last frame.
            app.update();
            app.update();
        };
        let at = |app: &mut App| shown_whole(app, player).unwrap_or_else(|why| panic!("{why}"));
        // The filter bar open: right of it, as the legend is.
        app.world_mut().resource_mut::<FilterBar>().open = true;
        frames(&mut app);
        let beside = at(&mut app);
        assert!(
            near(beside.min.x, FILTER_BAR_WIDTH + MARGIN) && near(beside.max.y, 720.0 - MARGIN),
            "right of the filter bar: {beside:?}"
        );
        app.world_mut().resource_mut::<FilterBar>().open = false;
        frames(&mut app);
        assert!(near(at(&mut app).min.x, MARGIN));

        // A legend that comes down to the corner, as a net with many
        // controls in a short window has: the player stands the margin
        // right of it, whole and clear of it, and back when it shrinks.
        let tall = |app: &mut App, height: Val| {
            app.world_mut()
                .get_mut::<Node>(legend)
                .expect("the legend")
                .min_height = height;
        };
        tall(&mut app, Val::Px(700.0 - 40.0 - 20.0));
        frames(&mut app);
        let legend_at = laid_out(app.world(), legend).expect("the legend is laid out");
        assert!(
            legend_at.max.y > 720.0 - MARGIN - CLOSED_HEIGHT - MARGIN,
            "down to the player: {legend_at:?}"
        );
        let shifted = at(&mut app);
        assert!(
            near(shifted.min.x, legend_at.max.x + MARGIN)
                && shifted.intersect(legend_at).is_empty()
                && near(shifted.width(), CLOSED_WIDTH),
            "the player {shifted:?} right of the legend {legend_at:?}"
        );
        // With the filter bar open too, right of both.
        app.world_mut().resource_mut::<FilterBar>().open = true;
        frames(&mut app);
        let legend_at = laid_out(app.world(), legend).expect("the legend is laid out");
        let both = at(&mut app);
        assert!(
            near(legend_at.min.x, FILTER_BAR_WIDTH)
                && near(both.min.x, legend_at.max.x + MARGIN)
                && both.intersect(legend_at).is_empty(),
            "the player {both:?} right of the legend {legend_at:?}"
        );
        app.world_mut().resource_mut::<FilterBar>().open = false;
        tall(&mut app, Val::Auto);
        frames(&mut app);
        assert!(near(at(&mut app).min.x, MARGIN), "back at the corner");

        // An 800 by 600 window with the inspector and the side panel open
        // at their widths would leave a canvas 80 wide; the side panel is
        // drawn narrower so that the canvas keeps its least width, 120, too
        // narrow for the open player all the same: the player is cut at its
        // right edge, less the margin, and what it holds past there is
        // clipped away.
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout_at(&mut app, UVec2::new(800, 600));
        primary_window_at(&mut app, 800, 600);
        app.world_mut().resource_mut::<Inspector>().open = true;
        app.world_mut()
            .resource_mut::<crate::inner_views::SidePanel>()
            .open = true;
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        frames(&mut app);
        let canvas_right = crate::LEAST_CANVAS_WIDTH;
        assert!(800.0 - crate::camera::INSPECTOR_WIDTH - crate::SIDE_PANEL_WIDTH < canvas_right);
        let player = only::<PlayerBox>(&mut app);
        let cut = laid_out(app.world(), player).expect("the player is laid out");
        assert!(
            near(cut.min.x, MARGIN)
                && near(cut.max.x, canvas_right - MARGIN)
                && cut.width() < PLAYER_WIDTH
                && near(cut.max.y, 600.0 - MARGIN),
            "cut at the canvas's edge: {cut:?}"
        );
        let world = app.world_mut();
        let inside: Vec<Entity> = world
            .query_filtered::<Entity, With<Node>>()
            .iter(world)
            .filter(|&entity| {
                std::iter::successors(Some(entity), |e| {
                    world.get::<ChildOf>(*e).map(ChildOf::parent)
                })
                .skip(1)
                .any(|e| e == player)
            })
            .collect();
        for entity in inside {
            let Some(at) = laid_out(world, entity) else {
                continue;
            };
            let seen = world
                .get::<bevy::ui::CalculatedClip>(entity)
                .map_or(at, |clip| clip.clip.intersect(at));
            assert!(
                seen.is_empty() || seen.max.x <= canvas_right - MARGIN + 0.5,
                "{:?} seen at {seen:?}, past the canvas",
                world.get::<Name>(entity)
            );
        }
    }

    #[test]
    fn the_player_takes_the_new_theme_whole_closed_and_open() {
        use crate::player::PlayerBox;
        let mut app = local_legend(ViewMode::Interactive);
        app.add_plugins(crate::theme::ThemePlugin);
        app.update();
        let player = only::<PlayerBox>(&mut app);
        let history_button = bar_button(&mut app, ControlButton::History);
        let label = app
            .world()
            .get::<Children>(history_button)
            .and_then(|children| children.first().copied())
            .expect("the History button's word");
        let look = |app: &mut App| {
            let world = app.world();
            (
                world.get::<BackgroundColor>(player).map(|c| c.0),
                world.get::<BackgroundColor>(history_button).map(|c| c.0),
                world.get::<TextColor>(label).map(|c| c.0),
            )
        };
        for theme in [Theme::Light, Theme::Dark, Theme::Light] {
            *app.world_mut().resource_mut::<Theme>() = theme;
            app.update();
            let palette = theme.palette();
            assert_eq!(
                look(&mut app),
                (
                    Some(palette.bar),
                    Some(palette.button_idle),
                    Some(palette.button_text)
                ),
                "{theme:?}"
            );
        }
        // Open, the slider's rail and thumb and the line take it too.
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        let parts = |app: &mut App| {
            let world = app.world_mut();
            let rail = world
                .query_filtered::<&BackgroundColor, With<crate::player::HistoryRail>>()
                .single(world)
                .map(|c| c.0)
                .ok();
            let thumb = world
                .query_filtered::<&BackgroundColor, With<crate::player::HistoryThumb>>()
                .single(world)
                .map(|c| c.0)
                .ok();
            let line = world
                .query_filtered::<&TextColor, With<crate::player::HistoryTime>>()
                .single(world)
                .map(|c| c.0)
                .ok();
            (rail, thumb, line)
        };
        for theme in [Theme::Dark, Theme::Light] {
            *app.world_mut().resource_mut::<Theme>() = theme;
            app.update();
            let palette = theme.palette();
            assert_eq!(
                parts(&mut app),
                (
                    Some(palette.button_idle),
                    Some(palette.button_active),
                    Some(palette.text)
                ),
                "open, {theme:?}"
            );
            assert_eq!(look(&mut app).0, Some(palette.bar));
        }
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
        use crate::thumbnail_panel::{MIN_HEIGHT, ThumbnailPanelRoot, ThumbnailPicture};
        let mut app = local_legend(ViewMode::Interactive);
        app.init_resource::<Assets<Image>>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )));
        app.world_mut().resource_mut::<Stepper>().request_fire();
        // The step, and the bins after it closed.
        for _ in 0..30 {
            app.update();
        }
        assert_eq!(app.world().resource::<NetRes>().0.counts().landed, 1);
        let (history_button, play, root, picture) = (
            bar_button(&mut app, ControlButton::History),
            bar_button(&mut app, ControlButton::Play),
            only::<ThumbnailPanelRoot>(&mut app),
            only::<ThumbnailPicture>(&mut app),
        );
        let floor = |app: &App| app.world().get::<Node>(root).map(|node| node.min_height);
        let outlined = |app: &App| app.world().get::<Outline>(picture).is_some();
        // The player closed: its History button, and no play.
        let closed =
            |app: &App| displayed(app.world(), history_button) && !displayed(app.world(), play);
        assert!(closed(&app));
        assert!(!outlined(&app), "no outline while live");
        assert_eq!(floor(&app), Some(Val::Px(MIN_HEIGHT)));

        // By time, flipped to while off.
        key(&mut app, KeyCode::KeyE, Key::Character("e".into()));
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
            displayed(app.world(), play) && !displayed(app.world(), history_button),
            "the player open, with the pointer nowhere near it"
        );
        assert_eq!(
            floor(&app),
            Some(Val::Px(MIN_HEIGHT)),
            "the floor holds: the panel as it was"
        );
        let (first, last) = app
            .world()
            .resource::<History>()
            .range()
            .expect("bins to show");
        assert!(last > first + 3, "a few bins: {first} to {last}");
        assert_eq!(
            app.world().resource::<History>().position(),
            Some(last),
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
        assert_eq!(app.world().resource::<History>().position(), Some(last - 1));
        key(&mut app, KeyCode::Period, Key::Character(".".into()));
        assert_eq!(app.world().resource::<History>().position(), Some(last));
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
            history.position(),
            "at the newest"
        );
        // And holds still there while the recording grows.
        let stopped = history.position().expect("a position");
        for _ in 0..20 {
            app.update();
        }
        let history = app.world().resource::<History>();
        assert_eq!(history.position(), Some(stopped));
        assert!(history.range().is_some_and(|(_, last)| last > stopped));

        // `H` again: the outline goes, the floor holds and the live picture
        // is back.
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        assert!(!app.world().resource::<History>().is_on());
        assert!(!outlined(&app), "the outline gone");
        assert!(closed(&app), "the player closed again");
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
            history.position(),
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
        let position = |app: &App| {
            app.world()
                .resource::<History>()
                .position()
                .expect("a position")
        };
        // By event at first. Off, `E` flips the mode alone, and back, and
        // once more to by time for what follows.
        assert_eq!(mode(&app), HistoryMode::Events);
        e(&mut app);
        assert_eq!(mode(&app), HistoryMode::Bins);
        assert!(!app.world().resource::<History>().is_on());
        e(&mut app);
        assert_eq!(mode(&app), HistoryMode::Events);
        e(&mut app);
        assert_eq!(mode(&app), HistoryMode::Bins);

        app.world_mut().resource_mut::<Stepper>().request_fire();
        for _ in 0..30 {
            app.update();
        }
        assert_eq!(app.world().resource::<NetRes>().0.counts().landed, 1);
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
        let name = app
            .world()
            .resource::<Activities>()
            .canvas_name()
            .expect("a net on the canvas");
        let logged = app
            .world()
            .resource::<crate::Histories>()
            .log(name.as_deref())
            .and_then(|log| log.get(entry))
            .cloned()
            .expect("an entry kept");
        assert_eq!(logged.seq, seq, "the bin's first entry");
        assert!(
            app.world()
                .resource::<History>()
                .time_text()
                .starts_with(&format!("net event {entry}, ")),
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
        assert_eq!(history.range().map(|(_, last)| last), history.position());
    }

    #[test]
    fn in_events_the_keys_step_an_entry_play_goes_an_entry_a_dwell_and_the_newest_fold_is_the_live_picture_within_a_dwell()
     {
        use bevy::time::TimeUpdateStrategy;
        use petritype_activity::{Clock, Thumbnail};

        use crate::run::{FiringPhase, Stepper};
        use crate::thumbnail::{Activities, History, HistoryMode, RecordSettings, cell_palette};
        let mut app = local_legend(ViewMode::Interactive);
        app.init_resource::<Assets<Image>>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )));
        let fired = |app: &App| app.world().resource::<NetRes>().0.counts().landed;
        // Two steps, the second just over.
        for steps in 1..=2 {
            app.world_mut().resource_mut::<Stepper>().request_fire();
            for _ in 0..30 {
                app.update();
                if fired(&app) == steps
                    && app.world().resource::<Stepper>().phase() == FiringPhase::Ready
                {
                    break;
                }
            }
            assert_eq!(fired(&app), steps);
        }
        // `H` turns it on by event.
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        let (first, last) = {
            let history = app.world().resource::<History>();
            assert_eq!(history.mode(), HistoryMode::Events);
            history.range().expect("entries to show")
        };
        assert!(
            last >= first + 3,
            "two launches and their landings: {first} to {last}"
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
        assert_eq!(app.world().resource::<History>().position(), Some(last - 1));
        assert!(
            app.world()
                .resource::<History>()
                .time_text()
                .starts_with(&format!("net event {}, ", last - 1))
        );
        key(&mut app, KeyCode::Period, Key::Character(".".into()));
        assert_eq!(app.world().resource::<History>().position(), Some(last));

        // Play from the oldest at a dwell of one frame: an entry a frame,
        // whatever the replay speed, and it stops at the newest.
        {
            let mut settings = app.world_mut().resource_mut::<RecordSettings>();
            settings.dwell = Duration::from_millis(16);
            settings.replay_speed = 50.0;
        }
        app.world_mut().resource_mut::<History>().seek(first);
        app.update();
        assert_eq!(app.world().resource::<History>().position(), Some(first));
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
        let position = |app: &App| {
            app.world()
                .resource::<History>()
                .position()
                .expect("a position")
        };
        let mut at = position(&app);
        assert!(at <= first + 1, "{at}");
        for _ in 0..20 {
            if !app.world().resource::<History>().is_playing() {
                break;
            }
            app.update();
            let now = position(&app);
            assert_eq!(now, at + 1, "an entry a frame");
            at = now;
        }
        let history = app.world().resource::<History>();
        assert!(!history.is_playing(), "stopped");
        assert_eq!(history.position(), Some(last), "at the newest");
    }

    #[test]
    fn the_open_players_rows_are_the_slider_the_seven_buttons_and_the_line_and_the_closed_ones_the_history_button_and_the_cog()
     {
        use crate::player::{
            BUTTON_GAP, BUTTON_HEIGHT, BUTTON_WIDTH, BUTTONS, HISTORY_WIDTH, HistoryTime,
            HistoryTrack, PlayerBox, ROW_GAP, SLIDER_HEIGHT,
        };
        use crate::thumbnail::History;
        use crate::thumbnail_panel::{LINE_HEIGHT, PADDING, ThumbnailPanelRoot};
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout(&mut app);
        app.update();
        let (panel, player, track, line) = (
            only::<ThumbnailPanelRoot>(&mut app),
            only::<PlayerBox>(&mut app),
            only::<HistoryTrack>(&mut app),
            only::<HistoryTime>(&mut app),
        );
        let buttons: Vec<Entity> = BUTTONS
            .iter()
            .map(|(button, _)| bar_button(&mut app, *button))
            .collect();
        let history_button = bar_button(&mut app, ControlButton::History);
        let panel_at = shown_whole(&mut app, panel).expect("the panel");
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let one = |app: &mut App, entity, what: &str| {
            shown_whole(app, entity).unwrap_or_else(|why| panic!("{what}: {why}"))
        };
        for on in [false, true, false, true] {
            if app.world().resource::<History>().is_on() != on {
                app.world_mut().resource_mut::<History>().toggle();
            }
            app.update();
            app.update();
            let state = if on { "on" } else { "off" };
            let box_at = one(&mut app, player, "the player");
            assert_eq!(
                one(&mut app, panel, "the panel"),
                panel_at,
                "{state}: the panel as it was"
            );
            if !on {
                // `History` and the cog in a row inside the padding.
                let history_at = one(&mut app, history_button, "History");
                let cog_at = one(&mut app, buttons[6], "the cog");
                assert!(
                    near(history_at.min.x, box_at.min.x + PADDING)
                        && near(history_at.min.y, box_at.min.y + PADDING)
                        && near(history_at.width(), HISTORY_WIDTH)
                        && near(history_at.height(), BUTTON_HEIGHT),
                    "History {history_at:?} in {box_at:?}"
                );
                assert!(
                    near(cog_at.min.x, history_at.max.x + BUTTON_GAP)
                        && near(cog_at.min.y, history_at.min.y)
                        && near(cog_at.width(), BUTTON_WIDTH)
                        && near(box_at.max.x, cog_at.max.x + PADDING)
                        && near(box_at.max.y, cog_at.max.y + PADDING),
                    "the cog {cog_at:?} after History, in {box_at:?}"
                );
                continue;
            }
            let track_at = one(&mut app, track, "the slider");
            let line_at = one(&mut app, line, "the line");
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
                        && near(at.min.y, track_at.max.y + ROW_GAP)
                        && near(at.width(), BUTTON_WIDTH)
                        && near(at.height(), BUTTON_HEIGHT),
                    "{state}: {:?} {at:?} at {left}",
                    BUTTONS[k].0
                );
                left = at.max.x + BUTTON_GAP;
            }
            let row_bottom = track_at.max.y + ROW_GAP + BUTTON_HEIGHT;
            // The line under them, as wide as the slider, and the padding
            // under it.
            assert!(
                near(line_at.min.y, row_bottom + ROW_GAP)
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
            }
        }
    }

    #[test]
    fn each_control_does_what_it_says_to_the_history_from_off_and_from_on_and_the_newest_is_live() {
        use bevy::time::TimeUpdateStrategy;

        use crate::activity_window::ActivityWindow;
        use crate::player::HistoryTime;
        use crate::run::Stepper;
        use crate::thumbnail::{History, HistoryMode};
        use crate::thumbnail_panel::ThumbnailPicture;
        use ControlButton::{
            ActivityWindow as Cog, History as HistoryButton, HistoryBack as Back,
            HistoryForward as Forward, HistoryMode as Mode, HistoryNewest as Newest,
            HistoryOldest as Oldest, Play,
        };
        let mut app = local_legend(ViewMode::Interactive);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )));
        app.world_mut().resource_mut::<Stepper>().request_fire();
        for _ in 0..30 {
            app.update();
        }
        assert_eq!(app.world().resource::<NetRes>().0.counts().landed, 1);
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
        let history = |app: &App| -> (bool, bool, Option<u64>, HistoryMode) {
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
        // By time, flipped to while off, for what follows.
        app.world_mut().resource_mut::<History>().toggle_mode();
        assert_eq!(history(&app).3, HistoryMode::Bins);

        // From off, the History button, play, the steps and the jump to the
        // oldest turn the history on at the newest, then act; play at the
        // newest stops there. The closed player shows the History button
        // alone of these; a press of the others still does what it did.
        for button in [HistoryButton, Play, Back, Forward, Oldest] {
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
                (true, false, Some(wanted), HistoryMode::Bins),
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
        assert_eq!(history(&app), (true, false, Some(last), HistoryMode::Bins));
        press(&mut app, Oldest);
        assert_eq!(history(&app).2, Some(first), "the oldest kept");
        press(&mut app, Forward);
        assert_eq!(history(&app).2, Some(first + 1), "one on");
        press(&mut app, Back);
        assert_eq!(history(&app).2, Some(first), "one back");
        press(&mut app, Back);
        assert_eq!(history(&app).2, Some(first), "no further than the oldest");
        // Play plays from where it stands, still in still time, and pauses.
        press(&mut app, Play);
        assert_eq!(history(&app), (true, true, Some(first), HistoryMode::Bins));
        press(&mut app, Play);
        assert_eq!(history(&app), (true, false, Some(first), HistoryMode::Bins));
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
        assert!(
            line(&mut app).starts_with("net event "),
            "{}",
            line(&mut app)
        );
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

    #[test]
    fn with_nothing_recorded_the_player_names_no_position_its_moves_do_nothing_and_the_first_entry_puts_it_at_the_newest()
     {
        use bevy::time::TimeUpdateStrategy;
        use bevy::ui::RelativeCursorPosition;

        use crate::controls::DIM;
        use crate::player::{HistoryThumb, HistoryTime, HistoryTrack};
        use crate::run::Stepper;
        use crate::thumbnail::{History, HistoryMode};
        use ControlButton::{
            HistoryBack as Back, HistoryForward as Forward, HistoryMode as Mode,
            HistoryNewest as Newest, HistoryOldest as Oldest, Play,
        };
        let mut app = local_legend(ViewMode::Interactive);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )));
        // By event, as it turns on, and no step taken: the log holds no
        // entry, whatever the frames add to the record.
        key(&mut app, KeyCode::KeyH, Key::Character("h".into()));
        app.update();
        let (track, thumb) = (
            only::<HistoryTrack>(&mut app),
            only::<HistoryThumb>(&mut app),
        );
        let line = |app: &mut App| {
            app.world_mut()
                .query_filtered::<&Text, With<HistoryTime>>()
                .single(app.world())
                .map(|text| text.0.clone())
                .expect("one line")
        };
        let state = |app: &App| {
            let history = app.world().resource::<History>();
            (
                history.is_on(),
                history.is_playing(),
                history.position(),
                history.range(),
            )
        };
        let colour = |app: &mut App, button: ControlButton| {
            let entity = bar_button(app, button);
            app.world()
                .get::<BackgroundColor>(entity)
                .map(|colour| colour.0)
                .expect("a colour")
        };
        let dim = app
            .world()
            .resource::<Theme>()
            .palette()
            .button_idle
            .with_alpha(DIM);
        let press = |app: &mut App, button: ControlButton| {
            let entity = bar_button(app, button);
            set_interaction(app, entity, Interaction::Pressed);
            app.update();
            set_interaction(app, entity, Interaction::None);
            app.update();
        };
        let nothing = (true, false, None, None);
        assert_eq!(
            app.world().resource::<History>().mode(),
            HistoryMode::Events
        );
        assert_eq!(state(&app), nothing);
        assert_eq!(line(&mut app), "no event recorded yet");
        assert!(!displayed(app.world(), thumb), "no thumb on the slider");
        for button in [Oldest, Back, Play, Forward] {
            assert_eq!(colour(&mut app, button), dim, "{button:?} dim");
        }
        for button in [Newest, Mode] {
            assert_ne!(colour(&mut app, button), dim, "{button:?} lit as ever");
        }

        // The buttons, the keys and a press along the slider do nothing.
        for button in [Oldest, Back, Play, Forward] {
            press(&mut app, button);
            assert_eq!(state(&app), nothing, "{button:?}");
        }
        key(&mut app, KeyCode::Comma, Key::Character(",".into()));
        key(&mut app, KeyCode::Period, Key::Character(".".into()));
        assert_eq!(state(&app), nothing, "the keys");
        for at in [0.0, 0.25, 1.0] {
            app.world_mut()
                .get_mut::<RelativeCursorPosition>(track)
                .expect("the slider's cursor")
                .normalized = Some(Vec2::new(at - 0.5, 0.0));
            set_interaction(&mut app, track, Interaction::Pressed);
            app.update();
            assert_eq!(state(&app), nothing, "the slider at {at}");
        }
        set_interaction(&mut app, track, Interaction::None);
        for _ in 0..20 {
            app.update();
        }
        assert_eq!(state(&app), nothing, "frames later");
        assert_eq!(line(&mut app), "no event recorded yet");

        // The first entry: the history at the newest, the thumb on the
        // slider, the line naming it and the buttons lit.
        app.world_mut().resource_mut::<Stepper>().request_fire();
        for _ in 0..30 {
            app.update();
            if state(&app).3.is_some() {
                break;
            }
        }
        let (on, playing, position, range) = state(&app);
        let (_, last) = range.expect("an entry kept");
        assert_eq!((on, playing, position), (true, false, Some(last)));
        assert!(
            line(&mut app).starts_with(&format!("net event {last}, ")),
            "{}",
            line(&mut app)
        );
        app.update();
        assert!(displayed(app.world(), thumb), "the thumb is back");
        for button in [Oldest, Back, Play, Forward] {
            assert_ne!(colour(&mut app, button), dim, "{button:?} lit again");
        }
    }

    // ----- the key sheet ---------------------------------------------------

    /// Types `?`, as a window does on a keyboard where `code` gives it.
    fn question(app: &mut App, code: KeyCode) {
        key(
            app,
            code,
            Key::Character(crate::key_sheet::SHEET_KEY.into()),
        );
    }

    fn sheet_open(app: &App) -> bool {
        app.world().resource::<crate::KeySheet>().open
    }

    /// The text of `entity`.
    fn text(world: &World, entity: Entity) -> String {
        world.get::<Text>(entity).expect("a text").0.clone()
    }

    /// The sheet as drawn: each heading's title, and under it each row's
    /// key and words, in the sheet's order of columns.
    fn sheet_as_drawn(app: &mut App) -> Vec<(String, Vec<(String, String)>)> {
        use crate::key_sheet::{SheetLine, SheetSection};
        let world = app.world_mut();
        let sections: Vec<Entity> = world
            .query_filtered::<Entity, With<SheetSection>>()
            .iter(world)
            .collect();
        let mut drawn = Vec::new();
        for section in sections {
            let children: Vec<Entity> = world
                .get::<Children>(section)
                .expect("a heading and rows")
                .iter()
                .collect();
            let title = text(world, children[0]);
            let rows = children[1..]
                .iter()
                .map(|&line| {
                    assert!(world.get::<SheetLine>(line).is_some(), "a row");
                    let cells: Vec<Entity> = world
                        .get::<Children>(line)
                        .expect("a key and words")
                        .iter()
                        .collect();
                    (text(world, cells[0]), text(world, cells[1]))
                })
                .collect();
            drawn.push((title, rows));
        }
        drawn
    }

    #[test]
    fn the_question_mark_stands_whole_at_the_bars_right_end_after_the_status_line_however_crowded_the_bar_is()
     {
        use crate::controls::{SheetEnd, StatusText};
        for (width, height) in [(1280, 720), (800, 600)] {
            let mut app = local_legend(ViewMode::Interactive);
            with_ui_layout_at(&mut app, UVec2::new(width, height));
            primary_window_at(&mut app, width, height);
            app.update();
            let width = width as f32;
            let bar = named(&mut app, "petritype control bar");
            let button = bar_button(&mut app, ControlButton::KeySheet);
            let status = only::<StatusText>(&mut app);
            let end = only::<SheetEnd>(&mut app);
            let near = |a: f32, b: f32| (a - b).abs() < 0.5;
            assert_eq!(
                app.world()
                    .get::<Children>(bar)
                    .and_then(|children| children.last().copied()),
                Some(end),
                "the bar's last child, drawn over the rest"
            );
            let bar_at = laid_out(app.world(), bar).expect("the bar is laid out");
            let at = shown_whole(&mut app, button).unwrap_or_else(|why| panic!("?: {why}"));
            assert!(
                near(at.max.x, width - 10.0) && bar_at.contains(at.min) && bar_at.contains(at.max),
                "{width}: at the bar's right end, inside its padding: {at:?} in {bar_at:?}"
            );
            let status_at = laid_out(app.world(), status).expect("the status line");
            assert!(
                at.min.x >= status_at.max.x,
                "{width}: after the status line {status_at:?}: {at:?}"
            );
            // A status line far wider than the bar, as a long breadcrumb and
            // filter make: it runs under the end and is cut at the bar's
            // arc; `?` stays where it was, whole.
            app.world_mut()
                .get_mut::<Node>(status)
                .expect("the status line")
                .min_width = Val::Px(3000.0);
            app.update();
            let status_at = laid_out(app.world(), status).expect("the status line");
            assert!(status_at.max.x > width, "crowded: {status_at:?}");
            assert_eq!(
                shown_whole(&mut app, button),
                Ok(at),
                "{width}: crowded, `?` where it was"
            );
            let end_at = shown_whole(&mut app, end).expect("the end");
            assert!(
                near(end_at.max.x, width) && near(end_at.height(), BAR_HEIGHT),
                "the end covers the bar's right end: {end_at:?}"
            );
        }
    }

    #[test]
    fn the_question_mark_button_the_key_typed_and_escape_open_and_close_the_sheet_lit_while_open() {
        for view_mode in [ViewMode::Interactive, ViewMode::ReadOnly] {
            let mut app = local_legend(view_mode);
            let palette = app.world().resource::<Theme>().palette();
            let button = bar_button(&mut app, ControlButton::KeySheet);
            let colour = |app: &App| app.world().get::<BackgroundColor>(button).map(|c| c.0);
            let click = |app: &mut App| {
                set_interaction(app, button, Interaction::Pressed);
                app.update();
                set_interaction(app, button, Interaction::None);
                app.update();
            };
            assert!(!sheet_open(&app), "closed at first");
            assert_eq!(colour(&app), Some(palette.button_idle));
            click(&mut app);
            assert!(sheet_open(&app), "{view_mode:?}: the button opens it");
            assert_eq!(colour(&app), Some(palette.button_active), "lit");
            click(&mut app);
            assert!(!sheet_open(&app), "a second press closes it");
            assert_eq!(colour(&app), Some(palette.button_idle));
            // `?` as typed, on the US layout's `/` key and on another key
            // where another layout has it; the `/` key typing `/` is not it.
            question(&mut app, KeyCode::Slash);
            assert!(sheet_open(&app), "`?` opens it");
            question(&mut app, KeyCode::Slash);
            assert!(!sheet_open(&app), "and closes it");
            question(&mut app, KeyCode::Quote);
            assert!(sheet_open(&app), "whatever key gives it");
            question(&mut app, KeyCode::Quote);
            key(&mut app, KeyCode::Slash, Key::Character("/".into()));
            assert!(!sheet_open(&app), "`/` is not `?`");
            // `Escape` closes it and leaves the selection; again, it clears
            // the selection, as ever.
            let place = Selection::Place(LAMP);
            *app.world_mut().resource_mut::<Selection>() = place.clone();
            click(&mut app);
            assert!(sheet_open(&app));
            key(&mut app, KeyCode::Escape, Key::Escape);
            assert!(!sheet_open(&app), "Escape closes it");
            assert_eq!(*app.world().resource::<Selection>(), place, "one at a time");
            key(&mut app, KeyCode::Escape, Key::Escape);
            assert_eq!(*app.world().resource::<Selection>(), Selection::None);
        }
    }

    #[test]
    fn no_key_of_the_sheet_acts_while_a_text_box_has_the_keyboard() {
        use crate::speed::SpeedDraft;
        let mut app = local_legend(ViewMode::Interactive);
        // `+ Car`, the fifth row, a text box: its digit starts typing.
        digit(&mut app, 4);
        assert_eq!(editing(&app), Some(4));
        question(&mut app, KeyCode::Slash);
        assert!(!sheet_open(&app), "`?` typed into the legend's box");
        assert_eq!(
            app.world().resource::<LegendDraft>().typed,
            "?",
            "the box's"
        );
        key(&mut app, KeyCode::Escape, Key::Escape);
        assert_eq!(editing(&app), None, "Escape ends the typing");
        question(&mut app, KeyCode::Slash);
        assert!(sheet_open(&app), "the keys are the bar's again");
        // The speed control's box: `?` and `Escape` are the box's, and the
        // sheet stays open.
        let speed = bar_button(&mut app, ControlButton::Speed);
        set_interaction(&mut app, speed, Interaction::Pressed);
        app.update();
        set_interaction(&mut app, speed, Interaction::None);
        let millis = bar_button(&mut app, ControlButton::Millis);
        set_interaction(&mut app, millis, Interaction::Pressed);
        app.update();
        set_interaction(&mut app, millis, Interaction::None);
        assert!(app.world().resource::<SpeedDraft>().editing());
        question(&mut app, KeyCode::Slash);
        assert!(
            sheet_open(&app),
            "`?` typed into the speed box closes nothing"
        );
        key(&mut app, KeyCode::Escape, Key::Escape);
        assert!(!app.world().resource::<SpeedDraft>().editing());
        assert!(
            sheet_open(&app),
            "the Escape that ends the typing is the box's"
        );
        key(&mut app, KeyCode::Escape, Key::Escape);
        assert!(!sheet_open(&app));
    }

    #[test]
    fn the_sheet_names_every_bound_key_with_its_words_and_every_key_it_names_is_bound() {
        use crate::controls::KEYS;
        use crate::key_sheet::{POINTER, SheetHeading};
        let mut app = local_legend(ViewMode::Interactive);
        let drawn = sheet_as_drawn(&mut app);
        let titles: Vec<&str> = drawn.iter().map(|(title, _)| title.as_str()).collect();
        // Every heading, the first column's then the second's.
        let mut order = SheetHeading::ALL.to_vec();
        order.sort_by_key(|heading| heading.column());
        assert_eq!(
            titles,
            order
                .iter()
                .map(|heading| heading.title())
                .collect::<Vec<_>>()
        );
        let under = |heading: SheetHeading| -> &Vec<(String, String)> {
            &drawn
                .iter()
                .find(|(title, _)| title == heading.title())
                .expect("the heading is drawn")
                .1
        };
        // Bound, and on the sheet: every key of the bar's table under its
        // heading with its words, `Escape`, `?` and the digits.
        for binding in KEYS {
            assert!(
                under(binding.heading).contains(&(binding.name.into(), binding.words.into())),
                "{:?}: `{}` on the sheet",
                binding.button,
                binding.name
            );
        }
        for keys in ["Escape", "?", "1 to 9"] {
            assert!(
                drawn
                    .iter()
                    .any(|(_, rows)| rows.iter().any(|(k, _)| k == keys)),
                "{keys} on the sheet"
            );
        }
        let pointer: Vec<(String, String)> = POINTER
            .iter()
            .map(|row| (row.keys.into(), row.words.into()))
            .collect();
        assert_eq!(*under(SheetHeading::Pointer), pointer, "the pointer's rows");
        // On the sheet, and bound: each key it names is in the table, or is
        // one the bar's keyboard or the legend reads, and does what the
        // sheet says.
        for (title, rows) in &drawn {
            if title == SheetHeading::Pointer.title() {
                continue;
            }
            for (keys, _) in rows {
                if KEYS.iter().any(|binding| binding.name == keys) {
                    continue;
                }
                match keys.as_str() {
                    "Escape" => {
                        *app.world_mut().resource_mut::<Selection>() = Selection::Place(LAMP);
                        question(&mut app, KeyCode::Slash);
                        key(&mut app, KeyCode::Escape, Key::Escape);
                        assert!(!sheet_open(&app), "Escape closes the sheet");
                        key(&mut app, KeyCode::Escape, Key::Escape);
                        assert_eq!(*app.world().resource::<Selection>(), Selection::None);
                    }
                    "?" => {
                        question(&mut app, KeyCode::Slash);
                        assert!(sheet_open(&app), "? shows the sheet");
                        question(&mut app, KeyCode::Slash);
                        assert!(!sheet_open(&app), "and hides it");
                    }
                    "1 to 9" => {
                        // `1` presses `Serve`, which has nothing to serve.
                        digit(&mut app, 0);
                        assert_eq!(
                            note(&app).as_deref(),
                            Some("Serve: Serve is not enabled: no binding")
                        );
                        assert_eq!(super::DIGITS.len(), 9);
                    }
                    other => panic!("`{other}` is on the sheet and bound nowhere"),
                }
            }
        }
    }

    #[test]
    fn the_sheet_opens_whole_under_the_bar_at_the_right_over_every_panel_two_columns_at_800_by_600_and_scrolls_beside_the_side_panel()
     {
        use crate::activity_window::ActivityWindow;
        use crate::key_sheet::{COLUMN_WIDTH, SheetBody, SheetLine, SheetRoot, SheetSection};
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        for (width, height) in [(1280, 720), (800, 600)] {
            let mut app = local_legend(ViewMode::Interactive);
            with_ui_layout_at(&mut app, UVec2::new(width, height));
            primary_window_at(&mut app, width, height);
            // Every panel there is open beneath it.
            app.world_mut().resource_mut::<ActivityWindow>().open = true;
            app.world_mut().resource_mut::<Inspector>().open = true;
            app.world_mut().resource_mut::<crate::SpeedPanel>().open = true;
            app.world_mut()
                .resource_mut::<crate::thumbnail::History>()
                .toggle();
            question(&mut app, KeyCode::Slash);
            app.update();
            let (width, height) = (width as f32, height as f32);
            let sheet = only::<SheetRoot>(&mut app);
            let at = shown_whole(&mut app, sheet).unwrap_or_else(|why| panic!("{width}: {why}"));
            assert!(
                near(at.min.y, BAR_HEIGHT) && near(at.max.x, width) && at.min.x >= 0.0,
                "{width}: under the bar at the right: {at:?}"
            );
            assert!(
                at.max.y <= height - 8.0 + 0.5,
                "{width}: on the window: {at:?}"
            );
            // Above every other node it meets.
            let z = global_z(app.world(), sheet);
            let world = app.world_mut();
            let all: Vec<Entity> = world
                .query_filtered::<Entity, With<Node>>()
                .iter(world)
                .collect();
            for other in all {
                let inside = std::iter::successors(Some(other), |e| {
                    world.get::<ChildOf>(*e).map(ChildOf::parent)
                })
                .any(|e| e == sheet);
                if !inside
                    && displayed(world, other)
                    && laid_out(world, other).is_some_and(|r| !r.intersect(at).is_empty())
                {
                    assert!(
                        global_z(world, other) < z,
                        "{width}: {:?} under the sheet",
                        world.get::<Name>(other)
                    );
                }
            }
            // Two columns side by side, each heading and every line whole.
            let world = app.world_mut();
            let sections: Vec<Entity> = world
                .query_filtered::<Entity, With<SheetSection>>()
                .iter(world)
                .collect();
            let tops: Vec<f32> = sections
                .iter()
                .map(|&section| laid_out(world, section).expect("laid out").min.x)
                .collect();
            let mut columns = tops.clone();
            columns.sort_by(f32::total_cmp);
            columns.dedup_by(|a, b| near(*a, *b));
            assert_eq!(columns.len(), 2, "{width}: two columns: {tops:?}");
            assert!(near(
                columns[1] - columns[0],
                COLUMN_WIDTH + crate::key_sheet::COLUMN_GAP
            ));
            let lines: Vec<Entity> = world
                .query_filtered::<Entity, With<SheetLine>>()
                .iter(world)
                .collect();
            for &entity in sections.iter().chain(&lines) {
                let parts: Vec<Entity> = std::iter::once(entity)
                    .chain(
                        app.world()
                            .get::<Children>(entity)
                            .into_iter()
                            .flatten()
                            .copied(),
                    )
                    .collect();
                for part in parts {
                    let whole = shown_whole(&mut app, part)
                        .unwrap_or_else(|why| panic!("{width}: a line of the sheet: {why}"));
                    assert_eq!(at.intersect(whole), whole, "{width}: in the sheet");
                }
            }
            let body = only::<SheetBody>(&mut app);
            let computed = app
                .world()
                .get::<bevy::ui::ComputedNode>(body)
                .expect("the rows are laid out");
            assert!(
                computed.content_size().y <= computed.size().y + 0.5,
                "{width}: no scroll needed"
            );
        }

        // 800 wide with the side panel unfolded: the sheet stands left of
        // it, its columns one under the other, and the wheel over it
        // scrolls them.
        let mut app = local_legend(ViewMode::Interactive);
        with_ui_layout_at(&mut app, UVec2::new(800, 600));
        primary_window_at(&mut app, 800, 600);
        app.world_mut()
            .resource_mut::<crate::inner_views::SidePanel>()
            .open = true;
        question(&mut app, KeyCode::Slash);
        app.update();
        let sheet = only::<SheetRoot>(&mut app);
        let at = shown_whole(&mut app, sheet).unwrap_or_else(|why| panic!("{why}"));
        let left_of = 800.0 - crate::SIDE_PANEL_WIDTH;
        assert!(
            near(at.max.x, left_of) && at.min.x >= 0.0,
            "left of the side panel: {at:?}"
        );
        let world = app.world_mut();
        let sections: Vec<Rect> = world
            .query_filtered::<Entity, With<SheetSection>>()
            .iter(world)
            .collect::<Vec<_>>()
            .into_iter()
            .map(|section| laid_out(world, section).expect("laid out"))
            .collect();
        assert!(
            sections
                .iter()
                .all(|section| near(section.min.x, sections[0].min.x)),
            "one column under the other: {sections:?}"
        );
        let body = only::<SheetBody>(&mut app);
        let computed = app
            .world()
            .get::<bevy::ui::ComputedNode>(body)
            .expect("the rows are laid out");
        assert!(
            computed.content_size().y > computed.size().y,
            "more than the room: {} in {}",
            computed.content_size().y,
            computed.size().y
        );
        let scroll = |app: &App| app.world().get::<ScrollPosition>(body).map(|s| s.y);
        assert_eq!(scroll(&app), Some(0.0));
        set_interaction(&mut app, sheet, Interaction::Hovered);
        wheel(&mut app, -2.0);
        app.update();
        assert!(
            scroll(&app).is_some_and(|y| y > 0.0),
            "scrolled: {:?}",
            scroll(&app)
        );
        // Away from it, the wheel leaves it.
        set_interaction(&mut app, sheet, Interaction::None);
        let down = scroll(&app);
        wheel(&mut app, 2.0);
        app.update();
        assert_eq!(scroll(&app), down);
    }

    #[test]
    fn the_sheet_takes_the_theme_and_a_press_on_it_never_reaches_the_canvas() {
        use crate::key_sheet::{SheetLine, SheetRoot};
        use crate::selection::CanvasClick;
        use bevy::ecs::message::Messages;
        use bevy::ui::FocusPolicy;
        let mut app = local_legend(ViewMode::Interactive);
        app.add_plugins(crate::theme::ThemePlugin);
        question(&mut app, KeyCode::Slash);
        let sheet = only::<SheetRoot>(&mut app);
        let button = bar_button(&mut app, ControlButton::KeySheet);
        let line = app
            .world_mut()
            .query_filtered::<Entity, With<SheetLine>>()
            .iter(app.world())
            .next()
            .expect("a row");
        let cells: Vec<Entity> = app
            .world()
            .get::<Children>(line)
            .expect("a key and words")
            .iter()
            .collect();
        for theme in [Theme::Light, Theme::Dark, Theme::Light] {
            *app.world_mut().resource_mut::<Theme>() = theme;
            app.update();
            let palette = theme.palette();
            let world = app.world();
            assert_eq!(
                (
                    world.get::<BackgroundColor>(sheet).map(|c| c.0),
                    world.get::<TextColor>(cells[0]).map(|c| c.0),
                    world.get::<TextColor>(cells[1]).map(|c| c.0),
                    world.get::<BackgroundColor>(button).map(|c| c.0),
                ),
                (
                    Some(palette.bar),
                    Some(palette.text),
                    Some(palette.label),
                    Some(palette.button_active)
                ),
                "{theme:?}: the sheet in the bar's colours, its button lit"
            );
        }

        // It takes the pointer, as Bevy UI's focus stops at it, and a press
        // on it is no click on the canvas.
        assert_eq!(
            app.world().get::<FocusPolicy>(sheet),
            Some(&FocusPolicy::Block)
        );
        with_ui_layout(&mut app);
        let mut window = Window::default();
        window.set_cursor_position(Some(Vec2::new(1100.0, 200.0)));
        app.world_mut().spawn((window, bevy::window::PrimaryWindow));
        app.add_plugins(crate::camera::CameraPlugin);
        app.update();
        let clicks = |app: &mut App, over: bool| {
            if over {
                set_interaction(app, sheet, Interaction::Hovered);
            }
            app.update();
            let mut cursor = app
                .world()
                .resource::<Messages<CanvasClick>>()
                .get_cursor_current();
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Left);
            if over {
                set_interaction(app, sheet, Interaction::Pressed);
            }
            app.update();
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.clear();
            mouse.release(MouseButton::Left);
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .clear();
            set_interaction(app, sheet, Interaction::None);
            let messages = app.world().resource::<Messages<CanvasClick>>();
            cursor.read(messages).count()
        };
        assert_eq!(clicks(&mut app, false), 1, "a click on the canvas");
        assert_eq!(clicks(&mut app, true), 0, "a press on the sheet");
        assert!(sheet_open(&app), "and it stays open");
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
    fn the_row_holds_the_canvas_then_each_pane_at_one_cell_size_aligned_at_the_top_and_labelled_and_a_hover_over_a_pane_shows_only_its_tooltip()
     {
        use crate::controls::Tooltip;
        use crate::thumbnail_panel::{
            CellSize, LABEL_GAP, LINE_HEIGHT, MIN_HEIGHT, MIN_WIDTH, PADDING, THUMBNAIL_GAP,
            ThumbnailPanelRoot,
        };
        let (mut app, _handle) = row_app();
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let panel = only::<ThumbnailPanelRoot>(&mut app);
        let tooltip = only::<Tooltip>(&mut app);
        let grids = row_grids(&app);
        assert_eq!(grids.len(), 3, "the canvas and two panes");
        // The default fit, where every grid fits the box; and a size that
        // makes every picture wider than its label.
        for (fit, what) in [
            (CellSize::default(), "the default fit"),
            (CellSize::Fixed(40), "large"),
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
            if what == "large" {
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
            // Over a pane's picture, its tooltip and nothing else shows, and
            // nothing moves.
            let pane = row[1].0;
            let away = displayed_nodes(&mut app);
            set_interaction(&mut app, pane, Interaction::Hovered);
            app.update();
            let over: Vec<(Entity, Rect)> = displayed_nodes(&mut app)
                .into_iter()
                .filter(|(entity, _)| {
                    !std::iter::successors(Some(*entity), |e| {
                        app.world().get::<ChildOf>(*e).map(ChildOf::parent)
                    })
                    .any(|e| e == tooltip)
                })
                .collect();
            assert_eq!(over, away, "{what}: the tooltip alone comes");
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
        // By time, flipped to while off.
        key(&mut app, KeyCode::KeyE, Key::Character("e".into()));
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
    fn hovering_any_picture_shows_its_tooltip_naming_its_net_and_for_a_pane_which_pane_and_leaves_the_player_as_it_is()
     {
        use crate::controls::{Tooltip, TooltipText};
        use crate::player::PlayerBox;
        let (mut app, _handle) = row_app();
        let player = only::<PlayerBox>(&mut app);
        let player_at = shown_whole(&mut app, player).expect("the player");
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
            assert_eq!(tip(&mut app).as_deref(), Some(wanted), "{of:?}");
            assert_eq!(
                shown_whole(&mut app, player),
                Ok(player_at),
                "{of:?}: the player as it was"
            );
            set_interaction(&mut app, *picture, Interaction::None);
            app.update();
            assert_eq!(tip(&mut app), None, "{of:?}: the tooltip gone");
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
            .push(crate::remote::testing::place("Ramp"));
        cabin["topology"]["arcs"]
            .as_array_mut()
            .expect("the arcs")
            .push(
                json!({"name": "ramp", "place": "Ramp", "transition": "Sit", "direction": "in",
                       "does": "take"}),
            );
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
                let edges = crate::camera::Edges::new(
                    crate::PanelWidths::default(),
                    Some(1280.0),
                    false,
                    false,
                    true,
                );
                let rect = crate::pane_render::panel_viewport(Vec2::new(1280.0, 720.0), edges);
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
    /// inspector and the side panel while they are open, at the widths they
    /// are drawn at, and right of the filter bar while it is, less the
    /// app's margin.
    fn at_canvas_room_centre(app: &mut App) -> Vec2 {
        use crate::camera::{Edges, FitMargin, canvas_room, screen_to_world};
        let world = app.world_mut();
        let size = world
            .query_filtered::<&Window, With<bevy::window::PrimaryWindow>>()
            .single(world)
            .expect("the primary window")
            .size();
        let edges = Edges::new(
            world
                .get_resource::<crate::PanelWidths>()
                .copied()
                .unwrap_or_default(),
            Some(size.x),
            world
                .get_resource::<FilterBar>()
                .is_some_and(|bar| bar.open),
            world.resource::<Inspector>().open,
            world.resource::<crate::inner_views::SidePanel>().open,
        );
        let room = canvas_room(size, edges);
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

    // ----- the lines beside the side panel and the inspector -------------------

    /// The legend's app with the lines, laid out on a 1280 by 720 target
    /// with a primary window of that size, and the inspector's and the side
    /// panel's frames as their plugins spawn them, kept by their own
    /// systems; the inspector and the side panel open as `inspector` and
    /// `side` say.
    fn lines_app(inspector: bool, side: bool) -> App {
        use crate::camera::InspectorRoot;
        use crate::pane_render::SidePanelRoot;
        let mut app = legend_app(
            |app| {
                app.insert_resource(NetRes(lamp_net()))
                    .add_plugins(crate::dividers::DividerPlugin);
            },
            ViewMode::Interactive,
        );
        with_ui_layout(&mut app);
        primary_window(&mut app);
        let frame = || Node {
            position_type: PositionType::Absolute,
            top: Val::Px(crate::BAR_HEIGHT),
            right: Val::Px(0.0),
            bottom: Val::Px(0.0),
            display: Display::None,
            ..default()
        };
        app.world_mut().spawn((InspectorRoot, frame()));
        app.world_mut().spawn((SidePanelRoot, frame()));
        app.add_systems(
            Update,
            (
                crate::inspector::show_panel,
                crate::pane_render::show_side_panel,
            ),
        );
        app.world_mut().resource_mut::<Inspector>().open = inspector;
        app.world_mut()
            .resource_mut::<crate::inner_views::SidePanel>()
            .open = side;
        app.update();
        app.update();
        app
    }

    /// The line at `line`'s panel.
    fn line(app: &mut App, line: crate::dividers::Divider) -> Entity {
        app.world_mut()
            .query::<(Entity, &crate::dividers::Divider)>()
            .iter(app.world())
            .find(|(_, at)| **at == line)
            .map(|(entity, _)| entity)
            .expect("the line")
    }

    /// The widths the panels are set to.
    fn widths(app: &App) -> crate::PanelWidths {
        *app.world().resource::<crate::PanelWidths>()
    }

    /// Puts the pointer at `at` in the primary window.
    fn point(app: &mut App, at: Vec2) {
        let world = app.world_mut();
        world
            .query_filtered::<&mut Window, With<bevy::window::PrimaryWindow>>()
            .single_mut(world)
            .expect("the primary window")
            .set_cursor_position(Some(at));
    }

    /// Presses the left button at `at`, over `over` as Bevy UI would see it
    /// there, or over nothing that takes the pointer: a frame hovering, then
    /// the frame of the press. The button stays down.
    fn press_at(app: &mut App, at: Vec2, over: Option<Entity>) {
        point(app, at);
        if let Some(over) = over {
            set_interaction(app, over, Interaction::Hovered);
        }
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        if let Some(over) = over {
            set_interaction(app, over, Interaction::Pressed);
        }
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear();
    }

    /// Moves the pointer to `at`, for a frame.
    fn move_to(app: &mut App, at: Vec2) {
        point(app, at);
        app.update();
    }

    /// Lets the left button go, for a frame; after it Bevy UI sees nothing
    /// pressed.
    fn release(app: &mut App, over: Option<Entity>) {
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .release(MouseButton::Left);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .clear();
        if let Some(over) = over {
            set_interaction(app, over, Interaction::None);
        }
    }

    /// A press on `line` at `from`, a drag through the half way to `to`,
    /// and the release there.
    fn drag_line(app: &mut App, line: Entity, from: Vec2, to: Vec2) {
        press_at(app, from, Some(line));
        move_to(app, from.lerp(to, 0.5));
        move_to(app, to);
        release(app, Some(line));
    }

    /// A press on `line` at `at` and its release in place.
    fn click_line(app: &mut App, line: Entity, at: Vec2) {
        press_at(app, at, Some(line));
        release(app, Some(line));
    }

    /// Checks, as laid out this frame, that the canvas runs to `canvas` and
    /// the side panel from there to `between`, the inspector from there to
    /// the window's right edge, with a line on each edge; and that the
    /// player and the thumbnail stack stand inside the canvas's right edge.
    /// With the side panel folded, `canvas` is `between`.
    fn assert_edges(app: &mut App, canvas: f32, between: f32, what: &str) {
        use crate::camera::InspectorRoot;
        use crate::dividers::Divider;
        use crate::pane_render::SidePanelRoot;
        use crate::player::PlayerBox;
        use crate::thumbnail_panel::{MARGIN, ThumbnailPanelRoot};
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        let side_open = app.world().resource::<crate::inner_views::SidePanel>().open;
        let (side_line, inspector_line) =
            (line(app, Divider::SidePanel), line(app, Divider::Inspector));
        let (side, inspector, player, stack) = (
            only::<SidePanelRoot>(app),
            only::<InspectorRoot>(app),
            only::<PlayerBox>(app),
            only::<ThumbnailPanelRoot>(app),
        );
        let world = app.world();
        let at = |entity: Entity| {
            laid_out(world, entity)
                .filter(|_| displayed(world, entity))
                .unwrap_or_else(|| panic!("{what}: {:?} is not shown", world.get::<Name>(entity)))
        };
        let inspector_at = at(inspector);
        assert!(
            near(inspector_at.min.x, between) && near(inspector_at.max.x, 1280.0),
            "{what}: the inspector {inspector_at:?} from {between}"
        );
        let line_at = at(inspector_line);
        assert!(
            near(line_at.center().x, between) && near(line_at.width(), 8.0),
            "{what}: the inspector's line {line_at:?} on {between}"
        );
        if side_open {
            let side_at = at(side);
            assert!(
                near(side_at.min.x, canvas) && near(side_at.max.x, between),
                "{what}: the side panel {side_at:?} from {canvas} to {between}"
            );
            let line_at = at(side_line);
            assert!(
                near(line_at.center().x, canvas),
                "{what}: the side panel's line {line_at:?} on {canvas}"
            );
        } else {
            assert!(near(canvas, between), "{what}: one edge");
            assert!(
                !displayed(world, side) && !displayed(world, side_line),
                "{what}: folded"
            );
        }
        let stack_at = at(stack);
        assert!(
            near(stack_at.max.x, canvas - MARGIN),
            "{what}: the thumbnail stack {stack_at:?} the margin inside {canvas}"
        );
        assert_eq!(
            world.get::<Node>(player).map(|node| node.max_width),
            Some(Val::Px(canvas - 2.0 * MARGIN)),
            "{what}: the player as wide as the canvas leaves it at most"
        );
        let player_at = at(player);
        assert!(
            near(player_at.min.x, MARGIN) && player_at.max.x <= canvas - MARGIN + 0.5,
            "{what}: the player {player_at:?} inside {canvas}"
        );
    }

    #[test]
    fn a_drag_on_a_line_moves_it_the_views_on_both_sides_following_with_the_player_and_the_thumbnail_stack_and_the_widths_hold_through_a_fold()
     {
        use crate::PanelWidths;
        use crate::dividers::Divider;
        let mut app = lines_app(true, true);
        let (side_line, inspector_line) = (
            line(&mut app, Divider::SidePanel),
            line(&mut app, Divider::Inspector),
        );
        assert_eq!(widths(&app), PanelWidths::default());
        assert_edges(&mut app, 560.0, 980.0, "at first");

        // The side panel's line from 560 to 460, pressed 2 pixels right of
        // it: the canvas narrower and the side panel wider in each frame of
        // the drag, the inspector as it was.
        press_at(&mut app, Vec2::new(562.0, 300.0), Some(side_line));
        assert_edges(&mut app, 560.0, 980.0, "pressed");
        move_to(&mut app, Vec2::new(512.0, 340.0));
        assert_edges(&mut app, 510.0, 980.0, "half way");
        move_to(&mut app, Vec2::new(462.0, 380.0));
        assert_edges(&mut app, 460.0, 980.0, "there");
        release(&mut app, Some(side_line));
        assert_edges(&mut app, 460.0, 980.0, "let go");
        assert_eq!(
            widths(&app),
            PanelWidths {
                side: 520.0,
                inspector: 300.0
            }
        );

        // The inspector's line from 980 to 1030: the inspector narrower and
        // the side panel wider, its left edge and the canvas where they were.
        drag_line(
            &mut app,
            inspector_line,
            Vec2::new(980.0, 300.0),
            Vec2::new(1030.0, 300.0),
        );
        assert_edges(&mut app, 460.0, 1030.0, "the inspector's line");
        let dragged = PanelWidths {
            side: 570.0,
            inspector: 250.0,
        };
        assert_eq!(widths(&app), dragged);

        // The side panel folded: the inspector's line between the canvas
        // and the inspector, dragged there, moves the canvas's edge.
        app.world_mut()
            .resource_mut::<crate::inner_views::SidePanel>()
            .open = false;
        app.update();
        assert_edges(&mut app, 1030.0, 1030.0, "folded");
        drag_line(
            &mut app,
            inspector_line,
            Vec2::new(1030.0, 300.0),
            Vec2::new(1000.0, 300.0),
        );
        assert_edges(&mut app, 1000.0, 1000.0, "folded, dragged");
        assert_eq!(widths(&app).side, 570.0, "the folded panel's width holds");

        // Unfolded, and the inspector closed and opened: the widths hold.
        app.world_mut()
            .resource_mut::<crate::inner_views::SidePanel>()
            .open = true;
        app.world_mut().resource_mut::<Inspector>().open = false;
        app.update();
        app.world_mut().resource_mut::<Inspector>().open = true;
        app.update();
        assert_edges(&mut app, 1280.0 - 280.0 - 570.0, 1000.0, "unfolded");
        assert_eq!(
            widths(&app),
            PanelWidths {
                side: 570.0,
                inspector: 280.0
            }
        );
    }

    #[test]
    fn a_line_stops_at_the_least_widths_and_a_window_resized_keeps_the_panels_widths_where_it_has_room()
     {
        use crate::dividers::Divider;
        use crate::player::PlayerBox;
        use crate::thumbnail_panel::{MARGIN, ThumbnailStack};
        use crate::{
            LEAST_CANVAS_WIDTH, LEAST_INSPECTOR_WIDTH, LEAST_SIDE_PANEL_WIDTH, PanelWidths,
        };
        let mut app = lines_app(true, true);
        let (side_line, inspector_line) = (
            line(&mut app, Divider::SidePanel),
            line(&mut app, Divider::Inspector),
        );
        // The side panel's line far left: the canvas keeps its least width,
        // the closed player whole in it.
        drag_line(
            &mut app,
            side_line,
            Vec2::new(560.0, 300.0),
            Vec2::new(5.0, 300.0),
        );
        assert_eq!(widths(&app).side, 1280.0 - 300.0 - LEAST_CANVAS_WIDTH);
        assert_edges(
            &mut app,
            LEAST_CANVAS_WIDTH,
            980.0,
            "the canvas at its least",
        );
        let player = only::<PlayerBox>(&mut app);
        shown_whole(&mut app, player).unwrap_or_else(|why| panic!("the closed player: {why}"));
        // Far right: the side panel keeps its own.
        drag_line(
            &mut app,
            side_line,
            Vec2::new(LEAST_CANVAS_WIDTH, 300.0),
            Vec2::new(1275.0, 300.0),
        );
        assert_eq!(widths(&app).side, LEAST_SIDE_PANEL_WIDTH);
        assert_edges(&mut app, 780.0, 980.0, "the side panel at its least");
        // The inspector's line far right, then far left: the inspector keeps
        // its least, then the side panel its own, its left edge staying.
        drag_line(
            &mut app,
            inspector_line,
            Vec2::new(980.0, 300.0),
            Vec2::new(1279.0, 300.0),
        );
        assert_eq!(
            widths(&app),
            PanelWidths {
                side: 500.0 - LEAST_INSPECTOR_WIDTH,
                inspector: LEAST_INSPECTOR_WIDTH
            }
        );
        assert_edges(&mut app, 780.0, 1060.0, "the inspector at its least");
        drag_line(
            &mut app,
            inspector_line,
            Vec2::new(1060.0, 300.0),
            Vec2::new(0.0, 300.0),
        );
        assert_eq!(
            widths(&app),
            PanelWidths {
                side: LEAST_SIDE_PANEL_WIDTH,
                inspector: 500.0 - LEAST_SIDE_PANEL_WIDTH
            }
        );
        assert_edges(&mut app, 780.0, 980.0, "the side panel at its least again");

        // The window resized: the panels keep their widths while there is
        // room, the canvas taking the rest, and are drawn narrower, the side
        // panel first, where there is none; wide again, they are as set.
        *app.world_mut().resource_mut::<PanelWidths>() = PanelWidths::default();
        // The side panel's and the inspector's widths as drawn, and how far
        // the thumbnail stack stands in from the window's right edge, less
        // its margin: the canvas's right edge.
        let resize = |app: &mut App, width: f32| {
            let world = app.world_mut();
            world
                .query_filtered::<&mut Window, With<bevy::window::PrimaryWindow>>()
                .single_mut(world)
                .expect("the primary window")
                .resolution
                .set(width, 720.0);
            app.update();
            let side = only::<crate::pane_render::SidePanelRoot>(app);
            let inspector = only::<crate::camera::InspectorRoot>(app);
            let stack = only::<ThumbnailStack>(app);
            let px = |entity: Entity, of: fn(&Node) -> Val| match app
                .world()
                .get::<Node>(entity)
                .map(of)
            {
                Some(Val::Px(px)) => px,
                other => panic!("{other:?}"),
            };
            (
                px(side, |node| node.width),
                px(inspector, |node| node.width),
                px(stack, |node| node.right) - MARGIN,
            )
        };
        assert_eq!(
            resize(&mut app, 1000.0),
            (420.0, 300.0, 720.0),
            "room for both"
        );
        assert_eq!(
            resize(&mut app, 800.0),
            (380.0, 300.0, 680.0),
            "the side panel narrower"
        );
        assert_eq!(
            resize(&mut app, 600.0),
            (200.0, 280.0, 480.0),
            "then the inspector"
        );
        assert_eq!(
            resize(&mut app, 1600.0),
            (420.0, 300.0, 720.0),
            "as set again"
        );
        assert_eq!(
            widths(&app),
            PanelWidths::default(),
            "the widths set never moved"
        );
    }

    #[test]
    fn a_double_click_on_a_line_puts_it_back_where_it_stands_by_default_and_a_slow_second_click_or_a_drag_does_not()
     {
        use crate::PanelWidths;
        use crate::dividers::Divider;
        let mut app = lines_app(true, true);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            16,
        )));
        let (side_line, inspector_line) = (
            line(&mut app, Divider::SidePanel),
            line(&mut app, Divider::Inspector),
        );
        drag_line(
            &mut app,
            side_line,
            Vec2::new(560.0, 300.0),
            Vec2::new(460.0, 300.0),
        );
        drag_line(
            &mut app,
            inspector_line,
            Vec2::new(980.0, 300.0),
            Vec2::new(1030.0, 300.0),
        );
        let dragged = PanelWidths {
            side: 570.0,
            inspector: 250.0,
        };
        assert_eq!(widths(&app), dragged);
        let wait = |app: &mut App| {
            for _ in 0..30 {
                app.update();
            }
        };

        // Two clicks on the inspector's line, the second half a second after
        // the first: nothing moves.
        click_line(&mut app, inspector_line, Vec2::new(1030.0, 300.0));
        wait(&mut app);
        click_line(&mut app, inspector_line, Vec2::new(1030.0, 300.0));
        assert_eq!(widths(&app), dragged, "too slow for a double-click");
        // A drag, then a click straight after: nothing moves but the drag.
        wait(&mut app);
        drag_line(
            &mut app,
            inspector_line,
            Vec2::new(1030.0, 300.0),
            Vec2::new(1040.0, 300.0),
        );
        click_line(&mut app, inspector_line, Vec2::new(1040.0, 300.0));
        assert_eq!(widths(&app).inspector, 240.0, "a drag is no click");
        wait(&mut app);
        drag_line(
            &mut app,
            inspector_line,
            Vec2::new(1040.0, 300.0),
            Vec2::new(1030.0, 300.0),
        );
        assert_eq!(widths(&app), dragged);
        wait(&mut app);

        // A double-click on it: back at 980, the side panel's left edge
        // where it was, at 460.
        click_line(&mut app, inspector_line, Vec2::new(1030.0, 300.0));
        click_line(&mut app, inspector_line, Vec2::new(1030.0, 300.0));
        assert_eq!(
            widths(&app),
            PanelWidths {
                side: 520.0,
                inspector: 300.0
            }
        );
        assert_edges(&mut app, 460.0, 980.0, "the inspector's line put back");
        // And on the side panel's line: back at 560, its default place.
        wait(&mut app);
        click_line(&mut app, side_line, Vec2::new(460.0, 300.0));
        click_line(&mut app, side_line, Vec2::new(460.0, 300.0));
        assert_eq!(widths(&app), PanelWidths::default());
        assert_edges(&mut app, 560.0, 980.0, "both put back");
    }

    #[test]
    fn a_press_on_a_line_and_a_drag_from_it_pan_and_select_nothing_and_the_line_is_lit_with_the_resize_pointer_while_it_has_the_pointer()
     {
        use crate::dividers::Divider;
        use crate::selection::CanvasClick;
        use bevy::ecs::message::Messages;
        use bevy::window::{CursorIcon, PrimaryWindow, SystemCursorIcon};
        let mut app = lines_app(true, false);
        app.add_plugins(crate::camera::CameraPlugin)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )));
        app.update();
        let inspector_line = line(&mut app, Divider::Inspector);
        *app.world_mut().resource_mut::<Selection>() = Selection::Place(LAMP);
        let mut clicks = app
            .world()
            .resource::<Messages<CanvasClick>>()
            .get_cursor_current();
        let mut count = |app: &App| {
            clicks
                .read(app.world().resource::<Messages<CanvasClick>>())
                .count()
        };
        let lit = |app: &App| {
            let world = app.world();
            let child = world
                .get::<Children>(inspector_line)
                .and_then(|children| children.first().copied())
                .expect("the lit part");
            world.get::<BackgroundColor>(child).expect("a colour").0
        };
        let shape = |app: &mut App| {
            app.world_mut()
                .query_filtered::<Option<&CursorIcon>, With<PrimaryWindow>>()
                .single(app.world())
                .expect("the primary window")
                .cloned()
        };
        let over_ui = |app: &App| app.world().resource::<UiPointer>().over_ui;
        let fits = |app: &App| app.world().resource::<ViewCamera>().auto_fit;
        let active = Theme::default().palette().button_active;
        assert_eq!(lit(&app), Color::NONE, "unlit at first");
        // Bevy UI's focus stops the pointer at the line, above the panels,
        // and lets it through the lit part to the line.
        {
            use bevy::ui::FocusPolicy;
            let below = [
                only::<crate::camera::InspectorRoot>(&mut app),
                only::<LegendRoot>(&mut app),
            ];
            let world = app.world();
            let part = world
                .get::<Children>(inspector_line)
                .and_then(|children| children.first().copied())
                .expect("the lit part");
            assert!(world.get::<Interaction>(inspector_line).is_some());
            assert_eq!(
                world.get::<FocusPolicy>(inspector_line),
                Some(&FocusPolicy::Block)
            );
            assert_eq!(world.get::<FocusPolicy>(part), Some(&FocusPolicy::Pass));
            for panel in below {
                assert!(global_z(world, inspector_line) > global_z(world, panel));
            }
        }

        // A click on the line: lit, the pointer's shape for a column, and
        // nothing for the canvas.
        press_at(&mut app, Vec2::new(981.0, 300.0), Some(inspector_line));
        assert_eq!(lit(&app), active);
        assert_eq!(
            shape(&mut app),
            Some(CursorIcon::from(SystemCursorIcon::ColResize))
        );
        assert!(over_ui(&app));
        release(&mut app, Some(inspector_line));
        assert_eq!(count(&app), 0, "the click went to the line");
        assert_eq!(*app.world().resource::<Selection>(), Selection::Place(LAMP));

        // A drag from it across the canvas, past the time for a
        // double-click. Once the pointer is off the line Bevy UI may say it
        // is over nothing: the held line keeps it all the same, lit, with
        // its shape, and the canvas leaves it alone.
        for _ in 0..30 {
            app.update();
        }
        press_at(&mut app, Vec2::new(981.0, 300.0), Some(inspector_line));
        move_to(&mut app, Vec2::new(900.0, 310.0));
        set_interaction(&mut app, inspector_line, Interaction::None);
        move_to(&mut app, Vec2::new(700.0, 320.0));
        assert!(over_ui(&app), "the line has the pointer");
        assert_eq!(lit(&app), active);
        assert_eq!(
            shape(&mut app),
            Some(CursorIcon::from(SystemCursorIcon::ColResize))
        );
        move_to(&mut app, Vec2::new(601.0, 330.0));
        release(&mut app, None);
        assert_eq!(
            widths(&app).inspector,
            680.0,
            "the line went with the pointer"
        );
        assert_eq!(count(&app), 0, "no click on the canvas");
        assert!(fits(&app), "no pan: the camera still frames the net");
        assert_eq!(*app.world().resource::<Selection>(), Selection::Place(LAMP));
        // The pointer away: unlit, its shape the default again.
        app.update();
        assert!(!over_ui(&app));
        assert_eq!(lit(&app), Color::NONE);
        assert_eq!(shape(&mut app), Some(CursorIcon::default()));

        // On the canvas, as ever: a click clears the selection, and a drag
        // pans.
        press_at(&mut app, Vec2::new(300.0, 400.0), None);
        release(&mut app, None);
        assert_eq!(count(&app), 1, "a click on the canvas");
        press_at(&mut app, Vec2::new(300.0, 400.0), None);
        move_to(&mut app, Vec2::new(350.0, 420.0));
        release(&mut app, None);
        assert!(!fits(&app), "a pan");
    }

    #[test]
    fn a_press_on_the_side_panels_line_over_its_drawing_neither_pans_nor_clicks_in_the_pane_where_a_drag_still_pans()
     {
        use crate::dividers::Divider;
        use crate::inner_views::PaneClick;
        use crate::pane_render::{PaneView, aim_pointer, click_side_panel, pan_zoom_panes};
        use bevy::ecs::message::Messages;
        use bevy::input::gestures::PinchGesture;
        let (mut app, handle) = pane_app();
        let (_, _, camera) = open_panel(&mut app, &handle, crate::remote::testing::cabin(2));
        app.add_plugins(crate::dividers::DividerPlugin)
            .add_message::<PinchGesture>()
            .init_resource::<crate::camera::PaneAim>()
            .add_systems(
                Update,
                (
                    (aim_pointer, click_side_panel).chain(),
                    pan_zoom_panes.after(aim_pointer),
                ),
            );
        app.world_mut()
            .run_system_once(crate::dividers::spawn_dividers)
            .expect("the lines spawn");
        app.update();
        let side_line = line(&mut app, Divider::SidePanel);
        let mut clicks = app
            .world()
            .resource::<Messages<PaneClick>>()
            .get_cursor_current();
        let mut count = |app: &App| {
            clicks
                .read(app.world().resource::<Messages<PaneClick>>())
                .count()
        };
        let fits = |app: &App| {
            app.world()
                .get::<PaneView>(camera)
                .expect("the panel's view")
                .0
                .auto_fit
        };
        let standing = |app: &App| {
            app.world()
                .get::<Transform>(camera)
                .expect("the camera")
                .translation
        };
        let before = standing(&app);
        assert!(fits(&app));

        // The line at the panel's left edge, 860, takes the pointer 4 pixels
        // either side of it, into the panel's drawing, which starts at 862
        // inside its border: a press at 863 and a drag into the drawing move
        // the line, and leave the pane alone.
        drag_line(
            &mut app,
            side_line,
            Vec2::new(863.0, 400.0),
            Vec2::new(1000.0, 400.0),
        );
        assert_eq!(widths(&app).side, 283.0, "the line went with the pointer");
        assert!(fits(&app), "no pan");
        assert_eq!(standing(&app), before);
        click_line(&mut app, side_line, Vec2::new(1000.0, 400.0));
        assert_eq!(count(&app), 0, "no click in the pane");
        assert!(fits(&app));

        // In the drawing, as ever: a click is the pane's, and a drag pans it.
        app.update();
        press_at(&mut app, Vec2::new(1100.0, 400.0), None);
        release(&mut app, None);
        assert_eq!(count(&app), 1, "a click in the pane");
        press_at(&mut app, Vec2::new(1100.0, 400.0), None);
        move_to(&mut app, Vec2::new(1150.0, 420.0));
        release(&mut app, None);
        assert!(!fits(&app), "a pan");
    }
}
