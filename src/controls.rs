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
//!
//! For a remote net, `Enter`, a double-click and the Descend button show
//! the selected token's inner net on the canvas, and `Backspace` (and an Up
//! button, there only while an inner net is shown) goes back up; the Window
//! button opens the selected token's inner net in a window of its own, and
//! `P` and the Panel button unfold and fold the side panel (DESIGN §3.5).
//! Descend and Window are always there for a remote net: dim when nothing
//! they could act on is hovered or selected, lit in the theme's active
//! colour when a token that holds nets is, so that a user learns the net
//! allows it. None of them drives the net, so they work in a read-only view
//! too.
//!
//! `K` and the Filter button show or hide the filter bar. While the
//! [`TokenFilter`] is active, a banner button before the status line says
//! how many tokens it hides, and one click on it clears the filter; the
//! status line says what the filter is, and a place's tooltip how many of
//! its tokens are hidden (DESIGN §3.6).

use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::camera::{UiPointer, ViewCamera};
use crate::filter::{FilterBar, HiddenTokens, TokenFilter, banner_text, count_label, filter_text};
use crate::inner_views::{Hovered, OpenInnerWindow, SidePanel};
use crate::layout::Layout;
use crate::mirror::MirrorSystems;
use crate::pane::{OuterNotes, fired_text};
use crate::pane_render::IsInnerWindow;
use crate::reader::{NetReader, NetView};
use crate::remote::{Peek, RemoteNet};
use crate::render::ViewCameraFilter;
use crate::reset::{NetFactory, ResetNet, reset_blocker};
use crate::run::{RunMode, Stepper, ViewMode};
use crate::selection::{Inspector, Selection, pick};
use crate::theme::{Paint, Palette, Theme};
use crate::view::{
    FilteredOut, GhostView, InPane, PlaceView, TokenOverflow, TokenView, TransitionState,
    TransitionView, ViewIndex,
};

/// The height of the control bar, in logical pixels.
pub const BAR_HEIGHT: f32 = 40.0;
/// The longest token label the tooltip shows before it is cut.
const TOOLTIP_CHARS: usize = 120;
/// How much of a button's colour a button that would do nothing keeps.
const DIM: f32 = 0.35;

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
    /// Shows the selected token's inner net on the canvas:
    /// [`RemoteNet::descend`]. Lit while a token it would descend into is
    /// hovered or selected.
    Descend,
    /// Opens the selected token's inner net in a window of its own:
    /// [`OpenInnerWindow`]. Lit by the same rule as Descend.
    Window,
    /// Goes back up to the outer net: [`RemoteNet::ascend`].
    Up,
    /// Unfolds or folds the side panel: [`SidePanel::open`].
    Panel,
    /// Shows or hides the filter bar: [`FilterBar::open`].
    Filter,
    /// The banner, there only while the token filter is active: says how
    /// many tokens it hides, and clears it: [`TokenFilter::clear`].
    ClearFilter,
}

/// The bar itself.
#[derive(Component, Debug)]
struct ControlBar;

/// A button that fires, steps, activates or resets the net: the ones a
/// read-only view does not have.
#[derive(Component, Debug)]
struct FiringControl;

/// A button about inner nets, there for a remote net only: Panel, Descend
/// and Window always, Up while the canvas shows an inner net.
#[derive(Component, Debug)]
struct NestControl;

/// The banner while the token filter is active.
#[derive(Component, Debug)]
struct FilterBanner;

/// The text on the [`FilterBanner`].
#[derive(Component, Debug)]
struct BannerText;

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
            (sync_nest_controls, sync_filter_banner)
                .chain()
                .after(MirrorSystems::Refresh)
                .before(style_buttons),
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
            bar.spawn(button(ControlButton::Filter)).with_children(|b| {
                b.spawn(label("Filter"));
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

/// Spawns or removes the buttons about inner nets to match what is shown:
/// for a remote net Panel, Descend and Window always, and Up while the
/// canvas shows an inner net. They go just before the filter banner, if
/// there is one, and the status line.
#[allow(clippy::type_complexity)]
fn sync_nest_controls(
    mut commands: Commands,
    theme: Res<Theme>,
    net: NetReader,
    bar: Query<(Entity, &Children), With<ControlBar>>,
    status: Query<(), Or<(With<StatusText>, With<FilterBanner>)>>,
    shown: Query<(Entity, &ControlButton), With<NestControl>>,
) {
    let Ok((bar, children)) = bar.single() else {
        return;
    };
    let net = net.view();
    let Some(remote) = net.remote() else {
        return;
    };
    let up = remote.address().is_some();
    let wanted: Vec<(ControlButton, &str)> = [
        (true, ControlButton::Panel, "Panel"),
        (true, ControlButton::Descend, "Descend"),
        (true, ControlButton::Window, "Window"),
        (up, ControlButton::Up, "Up"),
    ]
    .into_iter()
    .filter(|(on, _, _)| *on)
    .map(|(_, kind, text)| (kind, text))
    .collect();
    let have: Vec<ControlButton> = shown.iter().map(|(_, kind)| *kind).collect();
    if have.len() == wanted.len() && wanted.iter().all(|(kind, _)| have.contains(kind)) {
        return;
    }
    for (entity, _) in &shown {
        commands.entity(entity).despawn();
    }
    let palette = theme.palette();
    let buttons: Vec<Entity> = wanted
        .iter()
        .map(|&(kind, text)| {
            commands
                .spawn((button_bundle(kind, &palette), NestControl))
                .with_children(|b| {
                    b.spawn(label_bundle(text, &palette));
                })
                .id()
        })
        .collect();
    let at = children
        .iter()
        .position(|child| status.contains(child))
        .unwrap_or(children.len());
    // The ones being despawned are still children until the commands run.
    let before = children[..at]
        .iter()
        .filter(|child| shown.contains(**child))
        .count();
    commands.entity(bar).insert_children(at - before, &buttons);
}

/// Whether Descend and Window would act on a token hovered or selected on
/// the canvas: one that holds nets, which the canvas could descend into.
fn nest_lit(net: &NetView, selection: Selection, hovered: Selection) -> bool {
    let Some(remote) = net.remote() else {
        return false;
    };
    [selection, hovered].into_iter().any(|picked| match picked {
        Selection::Token { place, token } => {
            net.inner_count(place, token).is_some()
                && remote.descend_blocker(place, token).is_none()
        }
        _ => false,
    })
}

/// Spawns the filter banner just before the status line while the token
/// filter is active, removes it when it is not, and keeps its count:
/// `5 tokens hidden by filter | clear`, with `+` when a shown place holds
/// tokens the view knows nothing of.
#[allow(clippy::too_many_arguments)]
fn sync_filter_banner(
    mut commands: Commands,
    theme: Res<Theme>,
    net: NetReader,
    hidden: Res<HiddenTokens>,
    index: Res<ViewIndex>,
    bar: Query<(Entity, &Children), With<ControlBar>>,
    status: Query<(), With<StatusText>>,
    banners: Query<Entity, With<FilterBanner>>,
    mut texts: Query<&mut Text, With<BannerText>>,
) {
    let Ok((bar, children)) = bar.single() else {
        return;
    };
    if !hidden.is_active() {
        for banner in &banners {
            commands.entity(banner).despawn();
        }
        return;
    }
    let net = net.view();
    let partial = index
        .place_order
        .iter()
        .any(|&place| hidden.is_partial(&net, place));
    let wanted = banner_text(hidden.total(), partial);
    if !banners.is_empty() {
        for mut text in &mut texts {
            if text.0 != wanted {
                text.0.clone_from(&wanted);
            }
        }
        return;
    }
    let palette = theme.palette();
    let banner = commands
        .spawn((
            button_bundle(ControlButton::ClearFilter, &palette),
            FilterBanner,
        ))
        .with_children(|b| {
            b.spawn((label_bundle(&wanted, &palette), BannerText));
        })
        .id();
    let at = children
        .iter()
        .position(|child| status.contains(child))
        .unwrap_or(children.len());
    commands.entity(bar).insert_children(at, &[banner]);
}

/// Shows the selected token's inner net, or says on the status line why
/// not; a net in process has none to show.
fn descend_selected(selection: Selection, remote: Option<&mut RemoteNet>) {
    if let (Selection::Token { place, token }, Some(remote)) = (selection, remote) {
        remote.descend(place, token);
    }
}

/// Asks for a window on the selected token's inner net, by the rule
/// Descend follows, or says on the status line why not.
fn window_on_selected(
    selection: Selection,
    remote: Option<&mut RemoteNet>,
    windows: &mut MessageWriter<OpenInnerWindow>,
) {
    if let (Selection::Token { place, token }, Some(remote)) = (selection, remote) {
        match remote.descend_blocker(place, token) {
            Some(reason) => remote.set_notice(reason),
            None => {
                windows.write(OpenInnerWindow { place, token });
            }
        }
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
    selection: Res<Selection>,
    mut remote: Option<ResMut<RemoteNet>>,
    mut filter_bar: ResMut<FilterBar>,
    mut token_filter: ResMut<TokenFilter>,
    mut panel: ResMut<SidePanel>,
    mut windows: MessageWriter<OpenInnerWindow>,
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
            ControlButton::Descend => descend_selected(*selection, remote.as_deref_mut()),
            ControlButton::Window => {
                window_on_selected(*selection, remote.as_deref_mut(), &mut windows);
            }
            ControlButton::Panel => panel.open = !panel.open,
            ControlButton::Up => {
                if let Some(remote) = remote.as_deref_mut() {
                    remote.ascend();
                }
            }
            ControlButton::Filter => filter_bar.open = !filter_bar.open,
            ControlButton::ClearFilter => token_filter.clear(),
        }
    }
}

/// `Space` toggles Repeat Step, `Right` takes one animated step while idle,
/// `R` resets, `T` toggles the theme, `I` shows or hides the inspector, `K`
/// the filter bar, `P` the side panel, and `Escape` clears the selection. (`F`, which frames the
/// net, is read by the camera.) Under [`ViewMode::ReadOnly`] the first three
/// are not read. For a remote net, `Enter` shows the selected token's inner
/// net and `Backspace` goes back up, read-only or not.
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
    mut remote: Option<ResMut<RemoteNet>>,
    mut filter_bar: ResMut<FilterBar>,
    mut panel: ResMut<SidePanel>,
    inner_windows: Query<&Window, With<IsInnerWindow>>,
) {
    // An inner window is read-only: keys pressed in it are not the bar's.
    if inner_windows.iter().any(|window| window.focused) {
        return;
    }
    if keys.any_just_pressed([KeyCode::Enter, KeyCode::NumpadEnter]) {
        descend_selected(*selection, remote.as_deref_mut());
    }
    if keys.just_pressed(KeyCode::Backspace)
        && let Some(remote) = remote.as_deref_mut()
    {
        remote.ascend();
    }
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
    if keys.just_pressed(KeyCode::KeyK) {
        filter_bar.open = !filter_bar.open;
    }
    if keys.just_pressed(KeyCode::KeyP) {
        panel.open = !panel.open;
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
    filter_bar: Res<FilterBar>,
    panel: Res<SidePanel>,
    selection: Res<Selection>,
    hovered: Res<Hovered>,
    net: NetReader,
    factory: Option<Res<NetFactory>>,
    mut buttons: Query<(&Interaction, &ControlButton, &mut BackgroundColor)>,
    mut theme_label: Query<&mut Text, With<ThemeButtonLabel>>,
) {
    let palette = theme.palette();
    let net = net.view();
    let reset_off = reset_blocker(factory.is_some(), &net).is_some();
    let nest_on = nest_lit(&net, *selection, hovered.0);
    for (interaction, button, mut background) in &mut buttons {
        let on = match button {
            // Lit while a single step is under way.
            ControlButton::Step => *mode == RunMode::Idle && stepper.is_busy(),
            ControlButton::RepeatStep => *mode == RunMode::RepeatStep,
            ControlButton::Activate => *mode == RunMode::Activate,
            // Lit while the camera follows the net by itself.
            ControlButton::Fit => view.auto_fit,
            ControlButton::Inspector => inspector.open,
            ControlButton::Filter => filter_bar.open,
            ControlButton::Panel => panel.open,
            // Lit over a token they would act on.
            ControlButton::Descend | ControlButton::Window => nest_on,
            ControlButton::Reset
            | ControlButton::Theme
            | ControlButton::Up
            | ControlButton::ClearFilter => false,
        };
        let dim = match button {
            ControlButton::Reset => reset_off,
            ControlButton::Descend | ControlButton::Window => !nest_on,
            _ => false,
        };
        let colour = match interaction {
            // Greyed out: pressing it does nothing, or says why not.
            _ if dim => palette.button_idle.with_alpha(DIM),
            Interaction::Pressed => palette.button_active,
            // The banner stands out until it is pressed.
            _ if *button == ControlButton::ClearFilter => palette.banner(),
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
/// counts: `loading   mode: idle   F: fit`. While a remote net shows an
/// inner net, the breadcrumb comes first and `Backspace: up` before
/// `F: fit` (`transit > Depot/#17/cabin   fired: ...`); the remote net's
/// [`notice`](RemoteNet::notice), if any, comes next. While the token filter
/// is active it is named before those last hints:
/// `filter: class in {Bird, Mammal}`.
fn update_status(
    net: NetReader,
    mode: Res<RunMode>,
    view_mode: Res<ViewMode>,
    token_filter: Res<TokenFilter>,
    notes: Res<OuterNotes>,
    mut status: Query<&mut Text, With<StatusText>>,
) {
    let net = net.view();
    let filter = token_filter.is_active().then(|| {
        filter_text(&token_filter.effective(), |place| {
            net.place(place)
                .map(|info| info.name)
                .unwrap_or_else(|| "<unknown>".to_string())
        })
    });
    let outer = net
        .remote()
        .and_then(RemoteNet::canvas_net)
        .and_then(|view| notes.text(view));
    let line = status_line(&net, *mode, *view_mode, filter.as_deref(), outer.as_deref());
    for mut text in &mut status {
        if text.0 != line {
            text.0.clone_from(&line);
        }
    }
}

/// What the status line says, `filter` the token filter's text while one
/// is active, `outer` the note of the outer firing that just touched the
/// inner net the canvas shows. While the canvas shows an inner net its
/// firings are counted inner and outer, `fired: 3 inner | 5 outer`.
fn status_line(
    net: &NetView,
    mode: RunMode,
    view_mode: ViewMode,
    filter: Option<&str>,
    outer: Option<&str>,
) -> String {
    // A read-only view has no run mode to report.
    let mode = match view_mode {
        ViewMode::Interactive => mode.label(),
        ViewMode::ReadOnly => "read-only",
    };
    let remote = net.remote();
    let mut line = String::new();
    if let Some(crumb) = remote.and_then(RemoteNet::breadcrumb) {
        line.push_str(&crumb);
        line.push_str("   ");
    }
    if let Some(notice) = remote.and_then(RemoteNet::notice) {
        line.push_str(notice);
        line.push_str("   ");
    }
    if let Some(outer) = outer {
        line.push_str(outer);
        line.push_str("   ");
    }
    let fired = match remote.and_then(|remote| remote.inner_fired(remote.canvas_net()?)) {
        Some((inner, outer)) => fired_text(inner, outer),
        None => format!("fired: {}", net.fired_count()),
    };
    let up = if remote.is_some_and(|remote| remote.address().is_some()) {
        "Backspace: up   "
    } else {
        ""
    };
    let filter = filter.map_or_else(String::new, |filter| format!("filter: {filter}   "));
    match remote.filter(|remote| !remote.is_live()) {
        Some(remote) => line.push_str(&format!(
            "{}   mode: {}   {filter}{up}F: fit",
            remote.phase().label(),
            mode
        )),
        None => line.push_str(&format!(
            "{fired}   state: {}   mode: {}   in flight: {}   {filter}{up}F: fit",
            net.version(),
            mode,
            net.in_flight_count(),
        )),
    }
    line
}

/// The tokens the tooltip can pick: drawn ones, never one past its place's
/// capacity or one the token filter hides.
type DrawnTokens<'w, 's> = Query<
    'w,
    's,
    (&'static TokenView, &'static GlobalTransform),
    (
        Without<TokenOverflow>,
        Without<FilteredOut>,
        Without<InPane>,
    ),
>;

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
    hidden: Res<HiddenTokens>,
    tokens: DrawnTokens,
    transitions: Query<(&TransitionView, &GlobalTransform), Without<InPane>>,
    places: Query<(&PlaceView, &GlobalTransform), Without<InPane>>,
    ghosts: Query<(&GhostView, &GlobalTransform), Without<InPane>>,
    buttons: Query<(&Interaction, &ControlButton)>,
    factory: Option<Res<NetFactory>>,
    mut hovered: ResMut<Hovered>,
    mut tooltip: Query<&mut Node, With<Tooltip>>,
    mut tooltip_text: Query<&mut Text, With<TooltipText>>,
) {
    let Ok(mut node) = tooltip.single_mut() else {
        return;
    };
    let net = net.view();
    let mut over = Selection::None;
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
        over = picked;
        let state = |id| {
            transitions
                .iter()
                .find(|(v, _)| v.id == id)
                .map_or(TransitionState::Idle, |(v, _)| v.state)
        };
        Some((cursor, describe(&net, picked, &tokens, &hidden, state)?))
    })();
    // Without a window, what the pointer is over is not this system's to say.
    if !windows.is_empty() {
        hovered.set_if_neq(Hovered(over));
    }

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

/// What the tooltip says about whatever was picked, if anything. A token
/// the token filter hides is never picked; a place says how many of its
/// tokens match and how many are hidden while a filter is active.
fn describe(
    net: &NetView,
    picked: Selection,
    tokens: &DrawnTokens,
    hidden: &HiddenTokens,
    state_of: impl Fn(petritype::TransitionId) -> TransitionState,
) -> Option<String> {
    match picked {
        Selection::None => None,
        Selection::Token { place, token } => {
            tokens
                .iter()
                .find(|(view, _)| view.id == token)
                .map(|(view, _)| {
                    let mut text = truncate(&view.label, TOOLTIP_CHARS);
                    let remote = net.remote();
                    for (k, inner) in net
                        .inner_nets(place, token)
                        .into_iter()
                        .flatten()
                        .enumerate()
                    {
                        text.push('\n');
                        // The first net's counts, when a current peek knows
                        // them.
                        let peek = remote
                            .filter(|_| k == 0)
                            .filter(|remote| remote.peek_is_current(&inner.nested_id))
                            .and_then(|remote| remote.peek_answer(&inner.nested_id));
                        text.push_str(&match peek {
                            Some(peek) => holds_counts(&inner.name, peek),
                            None => holds(&inner.name, inner.count),
                        });
                    }
                    text
                })
        }
        Selection::Transition(id) => {
            let name = net.transition(id).map(|info| info.name).unwrap_or_default();
            Some(format!("{name}\n{}", state_label(state_of(id))))
        }
        Selection::Place(id) => Some(place_tip(net, hidden, id)),
    }
}

/// What the tooltip says of a place: its name and count, `Forest\n2
/// tokens`; while a token filter is active, `Forest\n1 / 2 tokens\n1 hidden
/// by the token filter`.
fn place_tip(net: &NetView, hidden: &HiddenTokens, place: petritype::PlaceId) -> String {
    let name = net.place(place).map(|info| info.name).unwrap_or_default();
    let mut tip = format!("{name}\n{}", count_label(hidden, net, place));
    if hidden.is_active() {
        tip.push_str(&format!(
            "\n{} hidden by the token filter",
            hidden.in_place(place)
        ));
    }
    tip
}

/// `holds cabin (3 tokens)`: one net a token holds, as the tooltip and the
/// inspector say it. A token that is a net holds one with no name.
pub(crate) fn holds(name: &str, count: usize) -> String {
    let noun = if count == 1 { "token" } else { "tokens" };
    if name.is_empty() {
        format!("holds a net ({count} {noun})")
    } else {
        format!("holds {name} ({count} {noun})")
    }
}

/// `holds cabin: Door 3 | Doors Open 1`: one net a token holds, with the
/// counts a peek into it read, places with tokens only, as the tooltip says
/// it. `|` stands for the `·` the bundled font does not have.
pub(crate) fn holds_counts(name: &str, peek: &Peek) -> String {
    let counts: Vec<String> = peek
        .places
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(place, count)| format!("{place} {count}"))
        .collect();
    let name = if name.is_empty() { "a net" } else { name };
    if counts.is_empty() {
        format!("holds {name}: empty")
    } else {
        format!("holds {name}: {}", counts.join(" | "))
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
    use crate::inner_views::InnerWindows;
    use crate::remote::ScriptedTransport;
    use crate::reset::reset_blocker;
    use bevy::ecs::system::RunSystemOnce;
    use serde_json::Value;

    #[test]
    fn a_remote_net_that_is_not_live_shows_its_phase_and_reset_waits() {
        let (transport, _handle) = ScriptedTransport::new();
        let remote = RemoteNet::connect(transport, None, serde_json::json!({}));
        let view = NetView::of_remote(&remote);
        assert_eq!(
            status_line(&view, RunMode::Idle, ViewMode::Interactive, None, None),
            "describing   mode: idle   F: fit"
        );
        assert_eq!(
            status_line(&view, RunMode::Idle, ViewMode::ReadOnly, None, None),
            "describing   mode: read-only   F: fit"
        );
        assert_eq!(
            reset_blocker(false, &view),
            Some("Reset waits for the connection to the net process to be live.")
        );
    }

    #[test]
    fn the_status_line_says_where_an_inner_view_is_and_why_a_descend_did_nothing() {
        use crate::remote::testing::{answer, cabin, live_city};
        use petritype::{PlaceId, TokenId};
        let (mut remote, handle) = live_city(3);
        let (depot, bus) = (PlaceId::new(0), TokenId::new(1));
        let line = |remote: &RemoteNet, mode, outer| {
            status_line(
                &NetView::of_remote(remote),
                RunMode::Idle,
                mode,
                None,
                outer,
            )
        };
        assert!(remote.descend(depot, bus));
        assert_eq!(
            line(&remote, ViewMode::ReadOnly, None),
            "transit > Depot/#1/cabin   syncing   mode: read-only   Backspace: up   F: fit"
        );
        answer(&handle, cabin(3));
        remote.pump();
        assert_eq!(
            line(&remote, ViewMode::Interactive, None),
            "transit > Depot/#1/cabin   fired: 0 inner | 0 outer   state: 5   mode: idle   \
             in flight: 0   Backspace: up   F: fit"
        );
        assert_eq!(
            line(&remote, ViewMode::Interactive, Some("outer: Board Depot")),
            "transit > Depot/#1/cabin   outer: Board Depot   fired: 0 inner | 0 outer   \
             state: 5   mode: idle   in flight: 0   Backspace: up   F: fit",
            "the outer firing that touched the cabin, named for a moment"
        );
        assert!(!remote.descend(depot, bus), "one level only");
        assert!(line(&remote, ViewMode::Interactive, None).starts_with(
            "transit > Depot/#1/cabin   descend goes one level down for now   fired: 0 inner"
        ));
        assert!(remote.ascend());
        assert!(
            handle.sent_requests().is_empty(),
            "the outer net was kept live: nothing to fetch"
        );
        assert_eq!(
            line(&remote, ViewMode::Interactive, None),
            "fired: 0   state: 3   mode: idle   in flight: 0   F: fit"
        );
    }

    #[test]
    fn the_tooltip_says_what_a_token_holds() {
        assert_eq!(holds("cabin", 3), "holds cabin (3 tokens)");
        assert_eq!(holds("", 1), "holds a net (1 token)");
        let peek = Peek {
            marking_version: 9,
            places: vec![
                ("Door".into(), 3),
                ("Seats".into(), 0),
                ("Doors Open".into(), 1),
            ],
            fireable: vec!["Sit".into()],
        };
        assert_eq!(
            holds_counts("cabin", &peek),
            "holds cabin: Door 3 | Doors Open 1",
            "places with tokens only"
        );
        let empty = Peek {
            places: vec![("Door".into(), 0)],
            ..peek
        };
        assert_eq!(holds_counts("", &empty), "holds a net: empty");
    }

    /// The bar, the keyboard and the mirror, headless, on a remote net live
    /// on the small transit net.
    fn remote_bar_app(view_mode: ViewMode) -> (App, crate::remote::ScriptedHandle) {
        let (remote, handle) = crate::remote::testing::live_city(3);
        (bar_app_on(remote, view_mode), handle)
    }

    /// The bar, the keyboard and the mirror, headless, on `remote`.
    fn bar_app_on(remote: RemoteNet, view_mode: ViewMode) -> App {
        use crate::mirror::MirrorPlugin;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(remote)
            .insert_resource(view_mode)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Theme>()
            .init_resource::<Inspector>()
            .init_resource::<ViewCamera>()
            .init_resource::<UiPointer>();
        build(&mut app);
        app.update();
        app.update();
        app
    }

    fn press(app: &mut App, key: KeyCode) {
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
        app.update();
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.release(key);
        keys.clear();
    }

    /// The last request of `method` the app sent: `(id, params)`.
    fn sent(handle: &crate::remote::ScriptedHandle, method: &str) -> Option<(String, Value)> {
        handle
            .sent_requests()
            .into_iter()
            .rev()
            .find(|(_, m, _)| m == method)
            .map(|(id, _, params)| (id, params))
    }

    /// The buttons a read-only remote bar has whatever is selected.
    const READ_ONLY_REMOTE: [ControlButton; 7] = [
        ControlButton::Theme,
        ControlButton::Fit,
        ControlButton::Inspector,
        ControlButton::Filter,
        ControlButton::Panel,
        ControlButton::Descend,
        ControlButton::Window,
    ];

    #[test]
    fn enter_descends_and_backspace_ascends_with_their_buttons_even_read_only() {
        use crate::remote::testing::{CABIN, cabin};
        use petritype::{PlaceId, TokenId};
        let (mut app, handle) = remote_bar_app(ViewMode::ReadOnly);
        assert_eq!(
            buttons(&mut app),
            READ_ONLY_REMOTE,
            "Descend and Window are always there, dim"
        );
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: PlaceId::new(0),
            token: TokenId::new(1),
        };
        app.update();
        app.update();
        assert_eq!(buttons(&mut app), READ_ONLY_REMOTE);

        press(&mut app, KeyCode::Enter);
        let remote = app.world().resource::<RemoteNet>();
        assert_eq!(remote.address().map(|a| a.nested_id.as_str()), Some(CABIN));
        let (id, params) = sent(&handle, "get_state").expect("the inner state is asked for");
        assert_eq!(params, serde_json::json!({ "nested_id": CABIN }));
        handle.push(serde_json::json!({ "id": id, "result": cabin(2) }).to_string());
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<RemoteNet>().net_name(),
            Some("cabin")
        );
        let mut descended = READ_ONLY_REMOTE.to_vec();
        descended.push(ControlButton::Up);
        assert_eq!(
            buttons(&mut app),
            descended,
            "the selection went with the outer net; Up came"
        );

        handle.take_sent();
        press(&mut app, KeyCode::Backspace);
        assert!(app.world().resource::<RemoteNet>().address().is_none());
        assert!(
            sent(&handle, "get_state").is_none(),
            "the outer net was kept live"
        );
        app.update();
        assert_eq!(
            app.world().resource::<RemoteNet>().net_name(),
            Some("transit")
        );
        assert_eq!(buttons(&mut app), READ_ONLY_REMOTE);
    }

    /// The colour of a button.
    fn colour_of(app: &mut App, kind: ControlButton) -> Color {
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &BackgroundColor)>();
        query
            .iter(app.world())
            .find(|(button, _)| **button == kind)
            .map(|(_, colour)| colour.0)
            .expect("the button is there")
    }

    #[test]
    fn descend_and_window_are_lit_over_a_badged_token_hovered_or_selected_and_dim_otherwise() {
        use petritype::{PlaceId, TokenId};
        let (mut app, _handle) = remote_bar_app(ViewMode::Interactive);
        let palette = app.world().resource::<Theme>().palette();
        let dim = palette.button_idle.with_alpha(DIM);
        let (bus, passenger) = (
            Selection::Token {
                place: PlaceId::new(0),
                token: TokenId::new(1),
            },
            Selection::Token {
                place: PlaceId::new(1),
                token: TokenId::new(2),
            },
        );
        for kind in [ControlButton::Descend, ControlButton::Window] {
            assert_eq!(
                colour_of(&mut app, kind),
                dim,
                "{kind:?}: nothing to act on"
            );
        }
        // Hovered: lit, so that a user learns the net allows it.
        app.world_mut().resource_mut::<Hovered>().0 = bus;
        app.update();
        for kind in [ControlButton::Descend, ControlButton::Window] {
            assert_eq!(colour_of(&mut app, kind), palette.button_active, "{kind:?}");
        }
        // A passenger holds no nets.
        app.world_mut().resource_mut::<Hovered>().0 = passenger;
        app.update();
        assert_eq!(colour_of(&mut app, ControlButton::Descend), dim);
        // Selected: lit.
        *app.world_mut().resource_mut::<Selection>() = bus;
        app.update();
        assert_eq!(
            colour_of(&mut app, ControlButton::Descend),
            palette.button_active
        );
        assert_eq!(
            colour_of(&mut app, ControlButton::Window),
            palette.button_active
        );
        // The panel button is lit while the panel is unfolded, and `P`
        // folds and unfolds it.
        assert_ne!(
            colour_of(&mut app, ControlButton::Panel),
            palette.button_active
        );
        press(&mut app, KeyCode::KeyP);
        assert!(app.world().resource::<SidePanel>().open);
        app.update();
        assert_eq!(
            colour_of(&mut app, ControlButton::Panel),
            palette.button_active
        );
        press(&mut app, KeyCode::KeyP);
        assert!(!app.world().resource::<SidePanel>().open);
    }

    #[test]
    fn the_window_button_asks_for_a_window_by_the_rule_descend_follows() {
        use petritype::{PlaceId, TokenId};
        let (mut app, _handle) = remote_bar_app(ViewMode::ReadOnly);
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: PlaceId::new(1),
            token: TokenId::new(2),
        };
        app.update();
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            if *button == ControlButton::Window {
                *interaction = Interaction::Pressed;
            }
        }
        app.update();
        assert!(app.world().resource::<InnerWindows>().is_empty());
        assert_eq!(
            app.world().resource::<RemoteNet>().notice(),
            Some("this token holds no nets"),
            "a passenger: refused, and the status line says why"
        );

        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: PlaceId::new(0),
            token: TokenId::new(1),
        };
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            *interaction = if *button == ControlButton::Window {
                Interaction::Pressed
            } else {
                Interaction::None
            };
        }
        app.update();
        app.update();
        assert_eq!(app.world().resource::<InnerWindows>().len(), 1);
    }

    /// The text of the first entity with `T` and a `Text`.
    fn text_of<T: Component>(app: &mut App) -> Option<String> {
        let mut query = app.world_mut().query_filtered::<&Text, With<T>>();
        query.iter(app.world()).next().map(|text| text.0.clone())
    }

    #[test]
    fn the_banner_counts_the_hidden_tokens_and_one_click_clears_the_filter() {
        use crate::remote::testing::live_zoo;
        use petritype::PlaceId;
        let (remote, _handle) = live_zoo();
        let mut app = bar_app_on(remote, ViewMode::Interactive);
        assert!(!buttons(&mut app).contains(&ControlButton::ClearFilter));
        assert_eq!(
            text_of::<StatusText>(&mut app).as_deref(),
            Some("fired: 0   state: 3   mode: idle   in flight: 0   F: fit")
        );

        app.world_mut()
            .resource_mut::<TokenFilter>()
            .toggle("class", "Mammal".into());
        app.update();
        assert_eq!(
            buttons(&mut app)[buttons(&mut app).len() - 2..],
            [ControlButton::Window, ControlButton::ClearFilter],
            "the banner, last before the status line"
        );
        assert_eq!(
            text_of::<BannerText>(&mut app).as_deref(),
            Some("1 token hidden by filter | clear")
        );
        assert_eq!(
            text_of::<StatusText>(&mut app).as_deref(),
            Some(
                "fired: 0   state: 3   mode: idle   in flight: 0   filter: class in {Mammal}   \
                 F: fit"
            )
        );
        let tip = app
            .world_mut()
            .run_system_once(|net: NetReader, hidden: Res<HiddenTokens>| {
                place_tip(&net.view(), &hidden, PlaceId::new(0))
            })
            .unwrap();
        assert_eq!(tip, "Forest\n1 / 2 tokens\n1 hidden by the token filter");

        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            if *button == ControlButton::ClearFilter {
                *interaction = Interaction::Pressed;
            }
        }
        app.update();
        assert_eq!(
            *app.world().resource::<TokenFilter>(),
            TokenFilter::default()
        );
        app.update();
        assert!(!buttons(&mut app).contains(&ControlButton::ClearFilter));
        assert_eq!(
            app.world_mut()
                .run_system_once(|net: NetReader, hidden: Res<HiddenTokens>| {
                    place_tip(&net.view(), &hidden, PlaceId::new(0))
                })
                .unwrap(),
            "Forest\n2 tokens"
        );
    }

    #[test]
    fn k_and_the_filter_button_open_and_close_the_filter_bar_even_read_only() {
        let (mut app, _handle) = remote_bar_app(ViewMode::ReadOnly);
        press(&mut app, KeyCode::KeyK);
        assert!(app.world().resource::<FilterBar>().open);
        let mut query = app
            .world_mut()
            .query::<(&ControlButton, &mut Interaction)>();
        for (button, mut interaction) in query.iter_mut(app.world_mut()) {
            if *button == ControlButton::Filter {
                *interaction = Interaction::Pressed;
            }
        }
        app.update();
        assert!(!app.world().resource::<FilterBar>().open);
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
                ControlButton::Inspector,
                ControlButton::Filter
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
        assert_eq!(buttons(&mut app).len(), 8);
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
        assert_eq!(buttons(&mut app).len(), 4);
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
                ControlButton::Inspector,
                ControlButton::Filter
            ]
        );
    }
}
