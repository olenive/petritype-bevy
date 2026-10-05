//! The control bar, the keyboard, and the hover tooltip.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added by
//! [`RenderPlugin`](crate::RenderPlugin). Everything it does goes through
//! [`RunMode`], [`Stepper::request_step`], [`Theme`], [`ViewCamera`],
//! [`Inspector`] and [`Selection`], which the tests can set directly.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::camera::{UiPointer, ViewCamera};
use crate::layout::Layout;
use crate::mirror::MirrorSystems;
use crate::reader::{NetReader, NetView};
use crate::render::ViewCameraFilter;
use crate::reset::{NetFactory, ResetNet, reset_blocker};
use crate::run::{RunMode, Stepper};
use crate::selection::{Inspector, Selection, pick};
use crate::theme::{Paint, Theme};
use crate::view::{
    GhostView, PlaceView, TokenOverflow, TokenView, TransitionState, TransitionView,
};

/// The height of the control bar, in logical pixels.
pub const BAR_HEIGHT: f32 = 40.0;
/// The longest token label the tooltip shows before it is cut.
const TOOLTIP_CHARS: usize = 120;

/// What a button in the bar does.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
enum ControlButton {
    /// One animated step, while idle: [`Stepper::request_step`].
    Step,
    /// Toggles [`RunMode::RepeatStep`].
    RepeatStep,
    /// Toggles [`RunMode::Activate`].
    Activate,
    /// Rebuilds the net: [`ResetNet`]. For a net in process, disabled
    /// without a [`NetFactory`] or for a net not declared resettable; for a
    /// remote net, disabled until the connection is live.
    Reset,
    /// Toggles the [`Theme`].
    Theme,
    /// Frames the whole net again: [`ViewCamera::fit`].
    Fit,
    /// Shows or hides the inspector panel.
    Inspector,
}

/// The status line in the bar.
#[derive(Component, Debug)]
struct StatusText;

/// The text on the theme button, which names the theme it switches to.
#[derive(Component, Debug)]
struct ThemeButtonLabel;

/// The tooltip box.
#[derive(Component, Debug)]
struct Tooltip;

/// The text in the tooltip box.
#[derive(Component, Debug)]
struct TooltipText;

/// Adds the bar, the keyboard and the tooltip to an app.
pub(crate) fn build(app: &mut App) {
    app.add_systems(Startup, setup_controls).add_systems(
        Update,
        (
            (press_buttons, keyboard)
                .after(MirrorSystems::Build)
                .before(MirrorSystems::Step),
            (style_buttons, update_status, hover).after(MirrorSystems::Refresh),
        ),
    );
}

/// Spawns the bar along the top of the window, and the hidden tooltip.
fn setup_controls(mut commands: Commands, theme: Res<Theme>) {
    let palette = theme.palette();
    let button = |kind: ControlButton| {
        (
            Button,
            kind,
            Node {
                padding: UiRect::axes(Val::Px(12.0), Val::Px(5.0)),
                ..default()
            },
            BackgroundColor(palette.button_idle),
        )
    };
    let label = |text: &str| {
        (
            Text::new(text),
            TextFont::from_font_size(15.0),
            TextColor(palette.button_text),
            Paint::ButtonText,
        )
    };
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(0.0),
                left: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Px(BAR_HEIGHT),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(8.0),
                padding: UiRect::horizontal(Val::Px(10.0)),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            // Only so that the pointer over the bar is known to be over UI.
            Interaction::None,
            Name::new("petritype control bar"),
        ))
        .with_children(|bar| {
            bar.spawn(button(ControlButton::Step)).with_children(|b| {
                b.spawn(label("Step"));
            });
            bar.spawn(button(ControlButton::RepeatStep))
                .with_children(|b| {
                    b.spawn(label("Repeat Step"));
                });
            bar.spawn(button(ControlButton::Activate))
                .with_children(|b| {
                    b.spawn(label("Activate"));
                });
            bar.spawn(button(ControlButton::Reset)).with_children(|b| {
                b.spawn(label("Reset"));
            });
            bar.spawn(button(ControlButton::Theme)).with_children(|b| {
                b.spawn((label("Light"), ThemeButtonLabel));
            });
            bar.spawn(button(ControlButton::Fit)).with_children(|b| {
                b.spawn(label("Fit"));
            });
            bar.spawn(button(ControlButton::Inspector))
                .with_children(|b| {
                    b.spawn(label("Inspector"));
                });
            bar.spawn((
                StatusText,
                Text::new(String::new()),
                TextFont::from_font_size(15.0),
                TextColor(palette.text),
                Paint::Text,
                Node {
                    margin: UiRect::left(Val::Px(12.0)),
                    ..default()
                },
            ));
        });

    commands
        .spawn((
            Tooltip,
            Node {
                position_type: PositionType::Absolute,
                display: Display::None,
                padding: UiRect::all(Val::Px(6.0)),
                max_width: Val::Px(360.0),
                ..default()
            },
            BackgroundColor(palette.tooltip),
            Paint::Tooltip,
            GlobalZIndex(10),
            Name::new("petritype tooltip"),
        ))
        .with_children(|tip| {
            tip.spawn((
                TooltipText,
                Text::new(String::new()),
                TextFont::from_font_size(13.0),
                TextColor(palette.text),
                Paint::Text,
            ));
        });
}

/// Switches `mode` to `target`, or back to idle if it is already there.
fn toggle(mode: &mut RunMode, target: RunMode) {
    *mode = if *mode == target {
        RunMode::Idle
    } else {
        target
    };
}

/// Acts on a button press.
#[allow(clippy::too_many_arguments)]
fn press_buttons(
    buttons: Query<(&Interaction, &ControlButton), Changed<Interaction>>,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
    mut theme: ResMut<Theme>,
    mut view: ResMut<ViewCamera>,
    mut inspector: ResMut<Inspector>,
    mut reset: MessageWriter<ResetNet>,
) {
    for (interaction, button) in &buttons {
        if *interaction != Interaction::Pressed {
            continue;
        }
        match button {
            // Same as `Right`: only while idle, and a click during a step
            // is dropped rather than queued (`request_step` ignores it).
            ControlButton::Step if *mode == RunMode::Idle => stepper.request_step(),
            ControlButton::Step => {}
            ControlButton::RepeatStep => toggle(&mut mode, RunMode::RepeatStep),
            ControlButton::Activate => toggle(&mut mode, RunMode::Activate),
            // When Reset is off the reset system ignores the request.
            ControlButton::Reset => {
                reset.write(ResetNet);
            }
            ControlButton::Theme => *theme = theme.toggled(),
            ControlButton::Fit => view.fit(),
            ControlButton::Inspector => inspector.open = !inspector.open,
        }
    }
}

/// `Space` toggles Repeat Step, `Right` takes one animated step while idle,
/// `R` resets, `T` toggles the theme, `I` shows or hides the inspector and
/// `Escape` clears the selection. (`F`, which frames the net, is read by the
/// camera.)
#[allow(clippy::too_many_arguments)]
fn keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
    mut theme: ResMut<Theme>,
    mut inspector: ResMut<Inspector>,
    mut selection: ResMut<Selection>,
    mut reset: MessageWriter<ResetNet>,
) {
    if keys.just_pressed(KeyCode::Space) {
        toggle(&mut mode, RunMode::RepeatStep);
    }
    if keys.just_pressed(KeyCode::ArrowRight) && *mode == RunMode::Idle {
        stepper.request_step();
    }
    if keys.just_pressed(KeyCode::KeyR) {
        reset.write(ResetNet);
    }
    if keys.just_pressed(KeyCode::KeyT) {
        *theme = theme.toggled();
    }
    if keys.just_pressed(KeyCode::KeyI) {
        inspector.open = !inspector.open;
    }
    if keys.just_pressed(KeyCode::Escape) {
        selection.set_if_neq(Selection::None);
    }
}

/// Colours each button by whether its mode (or its step) is on and where the pointer is,
/// and names the theme the theme button would switch to.
#[allow(clippy::too_many_arguments)]
fn style_buttons(
    mode: Res<RunMode>,
    stepper: Res<Stepper>,
    theme: Res<Theme>,
    view: Res<ViewCamera>,
    inspector: Res<Inspector>,
    net: NetReader,
    factory: Option<Res<NetFactory>>,
    mut buttons: Query<(&Interaction, &ControlButton, &mut BackgroundColor)>,
    mut theme_label: Query<&mut Text, With<ThemeButtonLabel>>,
) {
    let palette = theme.palette();
    let reset_off = reset_blocker(factory.is_some(), &net.view()).is_some();
    for (interaction, button, mut background) in &mut buttons {
        let on = match button {
            // Lit while a single step is under way.
            ControlButton::Step => *mode == RunMode::Idle && stepper.is_busy(),
            ControlButton::RepeatStep => *mode == RunMode::RepeatStep,
            ControlButton::Activate => *mode == RunMode::Activate,
            // Lit while the camera follows the net by itself.
            ControlButton::Fit => view.auto_fit,
            ControlButton::Inspector => inspector.open,
            ControlButton::Reset | ControlButton::Theme => false,
        };
        let colour = match interaction {
            // Greyed out, and pressing it does nothing.
            _ if *button == ControlButton::Reset && reset_off => {
                palette.button_idle.with_alpha(0.35)
            }
            Interaction::Pressed => palette.button_active,
            _ if on => palette.button_active,
            Interaction::Hovered => palette.button_hover,
            Interaction::None => palette.button_idle,
        };
        if background.0 != colour {
            background.0 = colour;
        }
    }
    let wanted = match *theme {
        Theme::Light => "Dark",
        Theme::Dark => "Light",
    };
    for mut text in &mut theme_label {
        if text.0 != wanted {
            text.0 = wanted.to_string();
        }
    }
}

/// `fired: N   state: M   mode: ...   in flight: k   F: fit`, or for a
/// remote net that is not live, its connection's phase in place of the
/// counts: `loading   mode: idle   F: fit`.
fn update_status(
    net: NetReader,
    mode: Res<RunMode>,
    mut status: Query<&mut Text, With<StatusText>>,
) {
    let line = status_line(&net.view(), *mode);
    for mut text in &mut status {
        if text.0 != line {
            text.0.clone_from(&line);
        }
    }
}

/// What the status line says.
fn status_line(net: &NetView, mode: RunMode) -> String {
    match net.remote().filter(|remote| !remote.is_live()) {
        Some(remote) => format!(
            "{}   mode: {}   F: fit",
            remote.phase().label(),
            mode.label()
        ),
        None => format!(
            "fired: {}   state: {}   mode: {}   in flight: {}   F: fit",
            net.fired_count(),
            net.version(),
            mode.label(),
            net.in_flight_count(),
        ),
    }
}

/// Shows what is under the pointer: a token's full label, a transition's
/// name and state, or a place's name and count — or, over a Reset button
/// that is off, why it is off. Nothing over the inspector panel.
///
/// Hit-testing is done by hand — the cursor through the camera into the
/// world, then [`pick`], the same test a click uses — because three shapes
/// do not need the picking plugins.
#[allow(clippy::too_many_arguments)]
fn hover(
    windows: Query<&Window, With<PrimaryWindow>>,
    cameras: Query<(&Camera, &GlobalTransform), ViewCameraFilter>,
    net: NetReader,
    layout: Res<Layout>,
    pointer: Res<UiPointer>,
    tokens: Query<(&TokenView, &GlobalTransform), Without<TokenOverflow>>,
    transitions: Query<(&TransitionView, &GlobalTransform)>,
    places: Query<(&PlaceView, &GlobalTransform)>,
    ghosts: Query<(&GhostView, &GlobalTransform)>,
    buttons: Query<(&Interaction, &ControlButton)>,
    factory: Option<Res<NetFactory>>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    let Ok(mut node) = tooltip.single_mut() else {
        return;
    };
    let net = net.view();
    let found = (|| {
        let window = windows.single().ok()?;
        let cursor = window.cursor_position()?;
        if cursor.y < BAR_HEIGHT {
            let over_reset = buttons.iter().any(|(interaction, button)| {
                *button == ControlButton::Reset && *interaction != Interaction::None
            });
            let why = reset_blocker(factory.is_some(), &net).filter(|_| over_reset)?;
            return Some((cursor, why.to_string()));
        }
        if pointer.over_ui {
            return None;
        }
        let (camera, camera_transform) = cameras.single().ok()?;
        let world = camera.viewport_to_world_2d(camera_transform, cursor).ok()?;
        let at = |t: &GlobalTransform| t.translation().truncate();
        let picked = pick(
            &layout,
            world,
            tokens.iter().map(|(v, t)| (v.place, v.id, at(t))),
            transitions.iter().map(|(v, t)| (v.id, at(t))),
            places.iter().map(|(v, t)| (v.id, at(t))),
            ghosts.iter().map(|(v, t)| (v.place, at(t))),
        );
        let state = |id| {
            transitions
                .iter()
                .find(|(v, _)| v.id == id)
                .map_or(TransitionState::Idle, |(v, _)| v.state)
        };
        Some((cursor, describe(&net, picked, &tokens, state)?))
    })();

    let Some((cursor, text)) = found else {
        if node.display != Display::None {
            node.display = Display::None;
        }
        return;
    };
    node.display = Display::Flex;
    node.left = Val::Px(cursor.x + 14.0);
    node.top = Val::Px(cursor.y + 14.0);
    if let Ok(mut shown) = tooltip_text.single_mut()
        && shown.0 != text
    {
        shown.0 = text;
    }
}

/// What the tooltip says about whatever was picked, if anything.
fn describe(
    net: &NetView,
    picked: Selection,
    tokens: &Query<(&TokenView, &GlobalTransform), Without<TokenOverflow>>,
    state_of: impl Fn(petritype::TransitionId) -> TransitionState,
) -> Option<String> {
    match picked {
        Selection::None => None,
        Selection::Token { token, .. } => tokens
            .iter()
            .find(|(view, _)| view.id == token)
            .map(|(view, _)| truncate(&view.label, TOOLTIP_CHARS)),
        Selection::Transition(id) => {
            let name = net.transition(id).map(|info| info.name).unwrap_or_default();
            Some(format!("{name}\n{}", state_label(state_of(id))))
        }
        Selection::Place(id) => {
            let name = net.place(id).map(|info| info.name).unwrap_or_default();
            let count = net.count(id);
            let noun = if count == 1 { "token" } else { "tokens" };
            Some(format!("{name}\n{count} {noun}"))
        }
    }
}

/// A transition state as the tooltip and the inspector name it.
pub(crate) fn state_label(state: TransitionState) -> &'static str {
    match state {
        TransitionState::Idle => "idle",
        TransitionState::Fireable => "fireable",
        TransitionState::Selected => "selected",
        TransitionState::Running => "running",
        TransitionState::Failed => "failed",
        TransitionState::Disabled => "disabled",
    }
}

/// The first `max` characters of a label, with `...` if it was cut. ASCII
/// only, because Bevy's bundled font has no ellipsis glyph.
pub(crate) fn truncate(label: &str, max: usize) -> String {
    if label.chars().count() <= max {
        label.to_string()
    } else {
        let mut out: String = label.chars().take(max).collect();
        out.push_str("...");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{RemoteNet, ScriptedTransport};
    use crate::reset::reset_blocker;

    #[test]
    fn a_remote_net_that_is_not_live_shows_its_phase_and_reset_waits() {
        let (transport, _handle) = ScriptedTransport::new();
        let remote = RemoteNet::connect(transport, None, serde_json::json!({}));
        let view = NetView::of_remote(&remote);
        assert_eq!(
            status_line(&view, RunMode::Idle),
            "describing   mode: idle   F: fit"
        );
        assert_eq!(
            reset_blocker(false, &view),
            Some("Reset waits for the connection to the net process to be live.")
        );
    }
}
