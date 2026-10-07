//! The control bar, the keyboard, and the hover tooltip.
//!
//! Bevy UI, so this needs `DefaultPlugins`; it is added by
//! [`RenderPlugin`](crate::RenderPlugin). Everything it does goes through
//! [`RunMode`], [`Stepper::request_step`], [`Theme`], [`ViewCamera`],
//! [`Inspector`] and [`Selection`], which the tests can set directly.
//!
//! Under [`ViewMode::ReadOnly`] the buttons that fire, step, activate or
//! reset the net (Step, Repeat Step, Activate, Reset) are not spawned, and
//! the keys for them (`Space`, `Right`, `R`) do nothing. Theme, Fit, the
//! inspector button and the status line stay. [`sync_firing_controls`]
//! spawns or removes the four buttons when the mode changes at run time.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::camera::{UiPointer, ViewCamera};
use crate::layout::Layout;
use crate::mirror::MirrorSystems;
use crate::reader::{NetReader, NetView};
use crate::render::ViewCameraFilter;
use crate::reset::{NetFactory, ResetNet, reset_blocker};
use crate::run::{RunMode, Stepper, ViewMode};
use crate::selection::{Inspector, Selection, pick};
use crate::theme::{Paint, Palette, Theme};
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

/// The bar itself.
#[derive(Component, Debug)]
struct ControlBar;

/// A button that fires, steps, activates or resets the net: the ones a
/// read-only view does not have.
#[derive(Component, Debug)]
struct FiringControl;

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
            sync_firing_controls
                .run_if(resource_changed::<ViewMode>)
                .before(press_buttons),
            (press_buttons, keyboard)
                .after(MirrorSystems::Build)
                .before(MirrorSystems::Step),
            (style_buttons, update_status, hover).after(MirrorSystems::Refresh),
        ),
    );
}

/// Spawns the bar along the top of the window, and the hidden tooltip.
fn setup_controls(mut commands: Commands, theme: Res<Theme>, mode: Res<ViewMode>) {
    let palette = theme.palette();
    let button = |kind: ControlButton| button_bundle(kind, &palette);
    let label = |text: &str| label_bundle(text, &palette);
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
            ControlBar,
        ))
        .with_children(|bar| {
            if !mode.is_read_only() {
                spawn_firing_buttons(bar, &palette);
            }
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

fn button_bundle(kind: ControlButton, palette: &Palette) -> impl Bundle + use<> {
    (
        Button,
        kind,
        Node {
            padding: UiRect::axes(Val::Px(12.0), Val::Px(5.0)),
            ..default()
        },
        BackgroundColor(palette.button_idle),
    )
}

fn label_bundle(text: &str, palette: &Palette) -> impl Bundle + use<> {
    (
        Text::new(text),
        TextFont::from_font_size(15.0),
        TextColor(palette.button_text),
        Paint::ButtonText,
    )
}

/// The buttons a read-only view does not have, in bar order.
const FIRING_BUTTONS: [(ControlButton, &str); 4] = [
    (ControlButton::Step, "Step"),
    (ControlButton::RepeatStep, "Repeat Step"),
    (ControlButton::Activate, "Activate"),
    (ControlButton::Reset, "Reset"),
];

/// Spawns Step, Repeat Step, Activate and Reset, in that order, as the
/// children of the bar being built.
fn spawn_firing_buttons(bar: &mut ChildSpawnerCommands, palette: &Palette) {
    for &(kind, text) in &FIRING_BUTTONS {
        bar.spawn((button_bundle(kind, palette), FiringControl))
            .with_children(|b| {
                b.spawn(label_bundle(text, palette));
            });
    }
}

/// Makes the bar match the [`ViewMode`] when it changes: the four firing
/// buttons are despawned in [`ReadOnly`](ViewMode::ReadOnly) and put back,
/// before Theme, in [`Interactive`](ViewMode::Interactive). Does nothing when
/// the bar already matches, which is the case at start-up.
fn sync_firing_controls(
    mut commands: Commands,
    mode: Res<ViewMode>,
    theme: Res<Theme>,
    bar: Query<Entity, With<ControlBar>>,
    firing: Query<Entity, With<FiringControl>>,
) {
    let Ok(bar) = bar.single() else {
        return;
    };
    if mode.is_read_only() {
        for entity in &firing {
            commands.entity(entity).despawn();
        }
    } else if firing.is_empty() {
        let palette = theme.palette();
        let buttons: Vec<Entity> = FIRING_BUTTONS
            .iter()
            .map(|&(kind, text)| {
                commands
                    .spawn((button_bundle(kind, &palette), FiringControl))
                    .with_children(|b| {
                        b.spawn(label_bundle(text, &palette));
                    })
                    .id()
            })
            .collect();
        commands.entity(bar).insert_children(0, &buttons);
    }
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
    view_mode: Res<ViewMode>,
) {
    for (interaction, button) in &buttons {
        if *interaction != Interaction::Pressed {
            continue;
        }
        // A read-only view has none of these buttons; should one be added
        // by hand, it still does nothing.
        if view_mode.is_read_only()
            && matches!(
                button,
                ControlButton::Step
                    | ControlButton::RepeatStep
                    | ControlButton::Activate
                    | ControlButton::Reset
            )
        {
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
/// camera.) Under [`ViewMode::ReadOnly`] the first three are not read.
#[allow(clippy::too_many_arguments)]
fn keyboard(
    keys: Res<ButtonInput<KeyCode>>,
    mut mode: ResMut<RunMode>,
    mut stepper: ResMut<Stepper>,
    mut theme: ResMut<Theme>,
    mut inspector: ResMut<Inspector>,
    mut selection: ResMut<Selection>,
    mut reset: MessageWriter<ResetNet>,
    view_mode: Res<ViewMode>,
) {
    if !view_mode.is_read_only() {
        if keys.just_pressed(KeyCode::Space) {
            toggle(&mut mode, RunMode::RepeatStep);
        }
        if keys.just_pressed(KeyCode::ArrowRight) && *mode == RunMode::Idle {
            stepper.request_step();
        }
        if keys.just_pressed(KeyCode::KeyR) {
            reset.write(ResetNet);
        }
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
    view_mode: Res<ViewMode>,
    mut status: Query<&mut Text, With<StatusText>>,
) {
    let line = status_line(&net.view(), *mode, *view_mode);
    for mut text in &mut status {
        if text.0 != line {
            text.0.clone_from(&line);
        }
    }
}

/// What the status line says.
fn status_line(net: &NetView, mode: RunMode, view_mode: ViewMode) -> String {
    // A read-only view has no run mode to report.
    let mode = match view_mode {
        ViewMode::Interactive => mode.label(),
        ViewMode::ReadOnly => "read-only",
    };
    match net.remote().filter(|remote| !remote.is_live()) {
        Some(remote) => format!("{}   mode: {}   F: fit", remote.phase().label(), mode),
        None => format!(
            "fired: {}   state: {}   mode: {}   in flight: {}   F: fit",
            net.fired_count(),
            net.version(),
            mode,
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
            status_line(&view, RunMode::Idle, ViewMode::Interactive),
            "describing   mode: idle   F: fit"
        );
        assert_eq!(
            status_line(&view, RunMode::Idle, ViewMode::ReadOnly),
            "describing   mode: read-only   F: fit"
        );
        assert_eq!(
            reset_blocker(false, &view),
            Some("Reset waits for the connection to the net process to be live.")
        );
    }

    /// `A -> Go -> B`, with one token in `A`: one firing, by hand or by key.
    fn one_step_net() -> petritype::Net {
        use petritype::{NetBuilder, TakeEdge};
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let out = b.place::<u32>("B");
        b.seed(a, [1]);
        b.transition("Go", (TakeEdge(a),), (out,), |n: u32| (n,));
        b.build().expect("the net builds")
    }

    /// The bar and the keyboard, headless: no window, no renderer.
    fn bar_app(view_mode: ViewMode) -> App {
        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace};
        use std::time::Duration;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(one_step_net()))
            .insert_resource(Executor::Inline)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .insert_resource(view_mode)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Theme>()
            .init_resource::<Inspector>()
            .init_resource::<ViewCamera>()
            .init_resource::<UiPointer>();
        build(&mut app);
        app.update();
        app
    }

    /// The buttons of the bar, left to right.
    fn buttons(app: &mut App) -> Vec<ControlButton> {
        let mut query = app.world_mut().query::<(Entity, &ControlBar)>();
        let bar = query.single(app.world()).expect("one bar").0;
        app.world()
            .get::<Children>(bar)
            .expect("the bar has children")
            .iter()
            .filter_map(|child| app.world().get::<ControlButton>(child).copied())
            .collect()
    }

    fn fired(app: &App) -> u64 {
        app.world()
            .resource::<crate::mirror::NetRes>()
            .0
            .fired_count()
    }

    /// Presses every key and every button there is, for a few frames.
    fn press_everything(app: &mut App) {
        for key in [
            KeyCode::Space,
            KeyCode::ArrowRight,
            KeyCode::KeyR,
            KeyCode::KeyT,
            KeyCode::KeyI,
            KeyCode::KeyF,
            KeyCode::Escape,
        ] {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(key);
        }
        let mut query = app.world_mut().query::<&mut Interaction>();
        for mut interaction in query.iter_mut(app.world_mut()) {
            *interaction = Interaction::Pressed;
        }
        for _ in 0..6 {
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .clear();
        }
    }

    #[test]
    fn a_read_only_bar_has_no_firing_control_and_no_key_or_button_fires() {
        let mut app = bar_app(ViewMode::ReadOnly);
        assert_eq!(
            buttons(&mut app),
            [
                ControlButton::Theme,
                ControlButton::Fit,
                ControlButton::Inspector
            ]
        );
        press_everything(&mut app);
        assert_eq!(fired(&app), 0);
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);
        assert!(!app.world().resource::<Stepper>().is_busy());
        // Hand-made firing buttons are as dead as the keys.
        app.world_mut()
            .spawn((Button, ControlButton::Activate, Interaction::Pressed));
        app.world_mut()
            .spawn((Button, ControlButton::Step, Interaction::Pressed));
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(fired(&app), 0);
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Idle);

        // A request through the API is dropped, not kept for later.
        app.world_mut().resource_mut::<Stepper>().request_step();
        app.update();
        *app.world_mut().resource_mut::<ViewMode>() = ViewMode::Interactive;
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(fired(&app), 0);
    }

    #[test]
    fn an_interactive_bar_fires_so_the_read_only_test_means_something() {
        let mut app = bar_app(ViewMode::Interactive);
        assert_eq!(buttons(&mut app).len(), 7);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::ArrowRight);
        for _ in 0..6 {
            app.update();
        }
        assert_eq!(fired(&app), 1);
    }

    #[test]
    fn switching_the_mode_removes_and_restores_the_firing_buttons_before_theme() {
        let mut app = bar_app(ViewMode::Interactive);
        *app.world_mut().resource_mut::<ViewMode>() = ViewMode::ReadOnly;
        app.update();
        assert_eq!(buttons(&mut app).len(), 3);
        *app.world_mut().resource_mut::<ViewMode>() = ViewMode::Interactive;
        app.update();
        app.update();
        assert_eq!(
            buttons(&mut app),
            [
                ControlButton::Step,
                ControlButton::RepeatStep,
                ControlButton::Activate,
                ControlButton::Reset,
                ControlButton::Theme,
                ControlButton::Fit,
                ControlButton::Inspector
            ]
        );
    }
}
