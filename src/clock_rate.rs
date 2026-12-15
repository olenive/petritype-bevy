//! The controls of a simulated clock (DESIGN §5): Advance, which moves the
//! clock to the next instant something is due, and Clock, whose panel,
//! dropped down under it as the speed control's is, sets the clock's rate.
//!
//! They are in the bar only while the net's clock is simulated, the view
//! interactive, and the connection, for a remote net, one that can move a
//! clock ([`RemoteNet::moves_clock`](crate::RemoteNet::moves_clock)): never
//! for the real clock, which nobody moves, nor over a relay, which has no
//! route for it ([`ClockOffered`]). Advance has a key, `A`.
//!
//! The panel reads `clock rate`, then `stand still`, rate 0, a `slower`
//! button, the rate itself and a `faster` button, which step through
//! [`CLOCK_RATES`](crate::run::CLOCK_RATES). The rate is a box to type in,
//! as the speed control's time is: a click on it shows what is typed with
//! a caret, `60|`, a digit or a point is added, `Backspace` takes one off,
//! `Enter` sets the rate and `Escape` drops what was typed; a click
//! anywhere else sets it as `Enter` does. While it is typed in, the bar's
//! keys are off ([`RateDraft::editing`]). Everything shown is read back
//! from the net's clock, so a rate set elsewhere shows here too.

use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::prelude::*;
use bevy::ui::{FocusPolicy, OverrideClip};

use crate::controls::{BAR_FONT_SIZE, ControlButton, button_bundle, label_bundle};
use crate::mirror::MirrorSystems;
use crate::reader::{NetReader, NetView};
use crate::run::{ClockRequest, ViewMode};
use crate::theme::{Paint, Palette, Theme};

/// The most characters the box takes: more than any rate needs, few
/// enough that the box does not grow without end.
const DRAFT_CHARS: usize = 8;
/// What the tooltip says over the box, once the pointer has rested on it.
pub(crate) const RATE_TIP: &str = "type a rate, 0 or more: Enter sets it, Escape cancels";

/// Whether the clock's controls are offered: the net's clock is
/// simulated, the view interactive, and a remote net's connection can move
/// a clock. Worked out each frame ([`offer`]); the bar draws the controls,
/// and their buttons and key act, only while it holds.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ClockOffered(pub(crate) bool);

/// Whether the clock rate's panel is open under the Clock button. Closed
/// at first.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClockRatePanel {
    /// Whether the panel is shown.
    pub open: bool,
}

/// What is being typed into the rate's box: its characters while it is
/// edited, nothing while it shows the clock's rate.
#[derive(Resource, Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct RateDraft(Option<String>);

impl RateDraft {
    /// Whether the box is being typed in, which turns the bar's keys off.
    pub(crate) fn editing(&self) -> bool {
        self.0.is_some()
    }

    /// Starts typing, from nothing, unless an edit is under way, which
    /// keeps what it has.
    pub(crate) fn begin(&mut self) {
        if self.0.is_none() {
            self.0 = Some(String::new());
        }
    }

    /// What the box shows while it is edited: what is typed and a caret,
    /// `60|`.
    fn shown(&self) -> Option<String> {
        self.0.as_ref().map(|typed| format!("{typed}|"))
    }
}

/// The panel's root, a child of the Clock button.
#[derive(Component, Debug)]
pub(crate) struct ClockRatePanelRoot;

/// The box the rate is shown and typed in: [`ControlButton::RateBox`].
#[derive(Component, Debug)]
pub(crate) struct RateBox;

/// The text in the [`RateBox`]: the clock's rate, `60`, or while it is
/// edited what has been typed, `6|`.
#[derive(Component, Debug)]
pub(crate) struct RateText;

/// Whether the clock's controls are offered for `net`, the outer net, in a
/// view that is read-only or not ([`ClockOffered`]).
pub(crate) fn offered(net: &NetView, read_only: bool) -> bool {
    !read_only
        && net.clock().is_some_and(|clock| clock.is_simulated())
        && net.remote().is_none_or(crate::RemoteNet::moves_clock)
}

/// The panel's systems, and whether the controls are offered, worked out
/// before the bar's keys and buttons act.
pub(crate) fn build(app: &mut App) {
    app.init_resource::<ClockOffered>()
        .init_resource::<ClockRatePanel>()
        .init_resource::<RateDraft>()
        .add_message::<KeyboardInput>()
        .add_message::<ClockRequest>()
        .add_systems(
            Update,
            (
                (offer, edit_rate)
                    .chain()
                    .after(MirrorSystems::Build)
                    .before(MirrorSystems::Step),
                (show_panel, show_rate).after(MirrorSystems::Refresh),
            ),
        );
}

/// Works out [`ClockOffered`], and closes the panel and drops an edit
/// while the controls are not offered.
fn offer(
    net: NetReader,
    mode: Res<ViewMode>,
    mut offered_now: ResMut<ClockOffered>,
    mut panel: ResMut<ClockRatePanel>,
    mut draft: ResMut<RateDraft>,
) {
    let wanted = offered(&net.outer(), mode.is_read_only());
    offered_now.set_if_neq(ClockOffered(wanted));
    if !wanted {
        if panel.open {
            panel.open = false;
        }
        if draft.editing() {
            draft.0 = None;
        }
    }
}

/// Spawns the panel, hidden, as a child of the Clock button being built:
/// placed just under the button, as the speed control's is.
pub(crate) fn spawn_panel(button: &mut ChildSpawnerCommands, palette: &Palette) {
    button
        .spawn((
            ClockRatePanelRoot,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Percent(100.0),
                left: Val::Px(0.0),
                margin: UiRect::top(Val::Px(8.0)),
                display: Display::None,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(8.0),
                padding: UiRect::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            Interaction::None,
            FocusPolicy::Block,
            GlobalZIndex(9),
            OverrideClip,
            Name::new("petritype clock rate panel"),
        ))
        .with_children(|panel| {
            panel.spawn((
                Text::new("clock rate"),
                TextFont::from_font_size(13.0),
                TextColor(palette.text),
                Paint::Text,
            ));
            for (kind, text) in [
                (ControlButton::StandStill, "stand still"),
                (ControlButton::RateSlower, "slower"),
            ] {
                panel
                    .spawn(button_bundle(kind, palette))
                    .with_children(|b| {
                        b.spawn(label_bundle(text, palette));
                    });
            }
            panel
                .spawn((
                    ControlButton::RateBox,
                    RateBox,
                    Node {
                        min_width: Val::Px(56.0),
                        padding: UiRect::axes(Val::Px(6.0), Val::Px(2.0)),
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::all(Val::Px(3.0)),
                        ..default()
                    },
                    BorderColor::all(palette.button_idle),
                    Interaction::None,
                    FocusPolicy::Block,
                    Name::new("petritype clock rate number"),
                ))
                .with_children(|b| {
                    b.spawn((
                        RateText,
                        Text::new(String::new()),
                        TextFont::from_font_size(BAR_FONT_SIZE),
                        TextColor(palette.text),
                        Paint::Text,
                    ));
                });
            panel
                .spawn(button_bundle(ControlButton::RateFaster, palette))
                .with_children(|b| {
                    b.spawn(label_bundle("faster", palette));
                });
        });
}

/// A rate as the box shows it: `60`, `0.5`, `0`.
pub(crate) fn rate_text(rate: f64) -> String {
    rate.to_string()
}

/// The rate typed, `typed`, as a rate a clock can have: a finite number, 0
/// or more; `None` for anything else, which leaves the rate alone.
pub(crate) fn typed_rate(typed: &str) -> Option<f64> {
    typed
        .parse::<f64>()
        .ok()
        .filter(|rate| rate.is_finite() && *rate >= 0.0)
}

/// Shows or hides the panel to match [`ClockRatePanel::open`].
fn show_panel(panel: Res<ClockRatePanel>, mut root: Query<&mut Node, With<ClockRatePanelRoot>>) {
    let wanted = if panel.open {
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

/// While the box is edited: a digit or a point typed is added to the
/// draft (up to [`DRAFT_CHARS`]), `Backspace` takes the last one off,
/// `Enter` sets the rate from it and `Escape` drops it; anything else is
/// ignored. A press of a mouse button anywhere but on the box sets the
/// rate as `Enter` does. The panel closed under an edit drops it. The edit
/// itself starts with a press on the box, through
/// [`ControlButton::RateBox`].
pub(crate) fn edit_rate(
    mut typed: MessageReader<KeyboardInput>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    panel: Res<ClockRatePanel>,
    boxes: Query<&Interaction, With<RateBox>>,
    mut draft: ResMut<RateDraft>,
    mut requests: MessageWriter<ClockRequest>,
) {
    // Read every frame, so that nothing typed before an edit lands in it.
    let typed: Vec<&Key> = typed
        .read()
        .filter(|input| input.state == ButtonState::Pressed)
        .map(|input| &input.logical_key)
        .collect();
    if !draft.editing() {
        return;
    }
    if !panel.open {
        draft.0 = None;
        return;
    }
    let Some(chars) = draft.0.as_mut() else {
        return;
    };
    let set = |chars: &str, requests: &mut MessageWriter<ClockRequest>| {
        if let Some(rate) = typed_rate(chars) {
            requests.write(ClockRequest::Rate(rate));
        }
    };
    for key in typed {
        match key {
            Key::Character(text) if text.chars().all(|c| c.is_ascii_digit() || c == '.') => {
                for c in text.chars() {
                    if chars.len() < DRAFT_CHARS {
                        chars.push(c);
                    }
                }
            }
            Key::Backspace => {
                chars.pop();
            }
            Key::Enter => {
                set(chars, &mut requests);
                draft.0 = None;
                return;
            }
            Key::Escape => {
                draft.0 = None;
                return;
            }
            _ => {}
        }
    }
    let pressed = mouse.is_some_and(|mouse| mouse.get_just_pressed().next().is_some());
    if pressed && boxes.iter().all(|over| *over == Interaction::None) {
        set(chars, &mut requests);
        draft.0 = None;
    }
}

/// Puts the clock's rate in the box, or what is being typed, and paints
/// the box's border in the theme's active colour while it is edited.
fn show_rate(
    net: NetReader,
    draft: Res<RateDraft>,
    theme: Res<Theme>,
    mut boxes: Query<(&Interaction, &mut BorderColor), With<RateBox>>,
    mut texts: Query<&mut Text, With<RateText>>,
) {
    let palette = theme.palette();
    for (interaction, mut border) in &mut boxes {
        let wanted = BorderColor::all(match interaction {
            _ if draft.editing() => palette.button_active,
            Interaction::None => palette.button_idle,
            Interaction::Hovered | Interaction::Pressed => palette.button_hover,
        });
        if *border != wanted {
            *border = wanted;
        }
    }
    let rate = net.outer().clock().and_then(|clock| clock.rate);
    let wanted = draft
        .shown()
        .or_else(|| rate.map(rate_text))
        .unwrap_or_default();
    for mut text in &mut texts {
        if text.0 != wanted {
            text.0.clone_from(&wanted);
        }
    }
}
