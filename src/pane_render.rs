//! Drawing the panes (DESIGN §3.5): the side panel's frame, status line and
//! camera beside the canvas, and each inner window with its camera and
//! status line; the panes' place and transition visuals, their edges and
//! outlines, the ring around what is selected in the panel, and the
//! flashes of the places an outer firing touched.
//!
//! Every entity of a pane's drawing is a child of its root, which carries
//! `Propagate(RenderLayers::layer(PANE_LAYER))`: the whole drawing, labels
//! and badges included, is on [`PANE_LAYER`], which only the panes'
//! cameras see, and its edges are drawn with [`PaneEdgeGizmos`] on
//! [`PANE_EDGE_LAYER`] for the panes' edge cameras. Each pane sits far from
//! the canvas and from the other panes ([`PANE_SPACING`](crate::PANE_SPACING)),
//! so a pane's camera, framing its own drawing, sees no other.
//!
//! The side panel's camera renders after the canvas's, into a viewport on
//! the right of the window below the panel's status line; the canvas's
//! camera is the default UI camera, so the UI keeps its layout. An inner
//! window's camera renders into that window, its status line a UI node on
//! that camera. Neither pans nor zooms: each keeps its drawing fitted, and
//! `F` refits it.

use bevy::app::{HierarchyPropagatePlugin, Propagate, PropagateSet};
use bevy::camera::visibility::{RenderLayers, VisibilitySystems};
use bevy::camera::{RenderTarget, Viewport};
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowRef, WindowResolution};

use crate::camera::{CLICK_SLOP, INSPECTOR_WIDTH, fit_view, framed_bounds, screen_to_world};
use crate::controls::BAR_HEIGHT;
use crate::filter::{HiddenTokens, count_label};
use crate::inner_views::{InnerWindows, PaneClick, SidePanel};
use crate::layout::LayoutNode;
use crate::mirror::MirrorSystems;
use crate::pane::{OuterFlash, OuterNotes, Pane, inner_status_line};
use crate::remote::{InnerViewId, RemoteNet};
use crate::render::{
    PlaceCountText, ViewAssets, ViewCameraFilter, draw_net, outer_ring, place_visuals,
    transition_visuals,
};
use crate::selection::{Inspector, Selection};
use crate::theme::{Paint, Theme};
use crate::view::{EdgeView, GhostView, InPane, PlaceView, TransitionView};

/// The render layer a pane's drawing is on, which only the panes' cameras
/// see. Keep it free of anything else.
pub const PANE_LAYER: usize = 29;
/// The render layer the panes' edges are on, which only the panes' edge
/// cameras see.
pub const PANE_EDGE_LAYER: usize = 30;
/// The width of the side panel, in logical pixels.
pub const SIDE_PANEL_WIDTH: f32 = 420.0;
/// The height of the side panel's status line, above its drawing.
const PANEL_HEADER: f32 = 44.0;
/// The height of an inner window's status line, above its drawing.
const WINDOW_HEADER: f32 = 32.0;
/// The order a pane's camera renders in: after the canvas's.
const PANE_CAMERA_ORDER: isize = 2;
/// The room the fit leaves around a pane's drawing, in logical pixels.
const PANE_MARGIN: f32 = 12.0;
/// An inner window's size when it opens, in logical pixels.
const WINDOW_SIZE: (u32, u32) = (720, 540);

/// The gizmos a pane's outlines, rings and flashes are drawn with, on
/// [`PANE_LAYER`].
#[derive(Debug, Default, Reflect, GizmoConfigGroup)]
pub struct PaneGizmos;

/// The gizmos a pane's edges are drawn with, on [`PANE_EDGE_LAYER`].
#[derive(Debug, Default, Reflect, GizmoConfigGroup)]
pub struct PaneEdgeGizmos;

/// A camera that looks at one pane, which it names: the side panel's, in a
/// viewport beside the canvas, or an inner window's. Filter it out
/// (`Without<PaneCamera>`) of a query that moves "the" 2D camera.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneCamera(
    /// The pane's root.
    pub Entity,
);

/// An entity drawn for a pane outside its drawing (its camera, its status
/// line), despawned when the pane is.
#[derive(Component, Debug)]
struct PanePart(Entity);

/// The side panel's frame: its status line, and the room its camera draws
/// in below it.
#[derive(Component, Debug)]
struct SidePanelRoot;

/// The side panel's status line.
#[derive(Component, Debug)]
struct SidePanelText;

/// The side panel's camera.
#[derive(Component, Debug)]
struct SidePanelCamera;

/// An inner window's status line, about the view it names.
#[derive(Component, Debug)]
struct InnerWindowText(InnerViewId);

/// A `Window` this crate opened for an inner net.
#[derive(Component, Debug)]
pub(crate) struct IsInnerWindow;

/// Draws the panes. Added by [`RenderPlugin`](crate::RenderPlugin).
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct PaneRenderPlugin;

impl Plugin for PaneRenderPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<HierarchyPropagatePlugin<RenderLayers>>() {
            app.add_plugins(HierarchyPropagatePlugin::<RenderLayers>::new(PostUpdate));
        }
        app.configure_sets(
            PostUpdate,
            PropagateSet::<RenderLayers>::default().before(VisibilitySystems::CheckVisibility),
        );
        app.init_gizmo_group::<PaneGizmos>()
            .init_gizmo_group::<PaneEdgeGizmos>()
            .add_systems(Startup, setup_panes)
            .add_systems(
                Update,
                (
                    (layer_panes, attach_pane_visuals, update_pane_counts),
                    (
                        show_side_panel,
                        panel_camera,
                        spawn_inner_windows,
                        tend_inner_windows,
                        status_texts,
                        drop_orphan_parts,
                    )
                        .chain(),
                    fit_pane_cameras,
                    draw_panes,
                )
                    .after(MirrorSystems::Refresh),
            )
            .add_systems(Update, click_side_panel.before(MirrorSystems::Refresh));
    }
}

/// Puts the panes' gizmos on their layers, and spawns the side panel's
/// frame, folded.
fn setup_panes(
    mut commands: Commands,
    theme: Res<Theme>,
    mut gizmo_store: ResMut<GizmoConfigStore>,
) {
    let (outlines, _) = gizmo_store.config_mut::<PaneGizmos>();
    outlines.render_layers = RenderLayers::layer(PANE_LAYER);
    let (edges, _) = gizmo_store.config_mut::<PaneEdgeGizmos>();
    edges.render_layers = RenderLayers::layer(PANE_EDGE_LAYER);
    let palette = theme.palette();
    commands
        .spawn((
            SidePanelRoot,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(BAR_HEIGHT),
                right: Val::Px(0.0),
                bottom: Val::Px(0.0),
                width: Val::Px(SIDE_PANEL_WIDTH),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                border: UiRect::left(Val::Px(2.0)),
                ..default()
            },
            BackgroundColor(palette.bar),
            Paint::Bar,
            BorderColor::all(palette.button_idle),
            // So that the pointer over the panel is known to be over UI:
            // the canvas neither pans nor zooms under it.
            Interaction::None,
            Name::new("petritype side panel"),
        ))
        .with_children(|panel| {
            panel.spawn((
                SidePanelText,
                Text::new(String::new()),
                TextFont::from_font_size(13.0),
                TextColor(palette.text),
                Paint::Text,
                Node {
                    height: Val::Px(PANEL_HEADER),
                    padding: UiRect::all(Val::Px(6.0)),
                    overflow: Overflow::clip(),
                    ..default()
                },
            ));
        });
}

/// Puts every new pane's drawing on [`PANE_LAYER`], labels and badges
/// included, by propagation from its root.
fn layer_panes(mut commands: Commands, panes: Query<Entity, Added<Pane>>) {
    for root in &panes {
        commands
            .entity(root)
            .insert(Propagate(RenderLayers::layer(PANE_LAYER)));
    }
}

/// A pane's places and transitions get their circles, boxes, names and
/// counts as the canvas's do, read from the pane's view and laid out by
/// its layout.
#[allow(clippy::type_complexity)]
fn attach_pane_visuals(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    theme: Res<Theme>,
    remote: Option<Res<RemoteNet>>,
    panes: Query<&Pane>,
    places: Query<(Entity, &PlaceView, &InPane), Added<PlaceView>>,
    transitions: Query<(Entity, &TransitionView, &InPane), Added<TransitionView>>,
) {
    let Some(remote) = remote else {
        return;
    };
    let palette = theme.palette();
    for (entity, view, in_pane) in &places {
        let Ok(pane) = panes.get(in_pane.0) else {
            continue;
        };
        let Some(net) = pane.built().and_then(|id| remote.inner_net_view(id)) else {
            continue;
        };
        let name = net.place(view.id).map(|info| info.name).unwrap_or_default();
        let name = pane
            .layout()
            .display_name(LayoutNode::Place(view.id), &name)
            .to_owned();
        let count = count_label(&HiddenTokens::default(), &net, view.id);
        place_visuals(
            &mut commands,
            &assets,
            pane.layout(),
            palette.label,
            entity,
            view,
            name,
            count,
        );
    }
    for (entity, view, in_pane) in &transitions {
        let Ok(pane) = panes.get(in_pane.0) else {
            continue;
        };
        let Some(net) = pane.built().and_then(|id| remote.inner_net_view(id)) else {
            continue;
        };
        let name = net
            .transition(view.id)
            .map(|info| info.name)
            .unwrap_or_default();
        transition_visuals(&mut commands, pane.layout(), &palette, entity, view, name);
    }
}

/// Keeps the count beside each pane place equal to what its net holds. The
/// token filter is the canvas's: a pane counts every token.
fn update_pane_counts(
    remote: Option<Res<RemoteNet>>,
    panes: Query<&Pane>,
    places: Query<(&PlaceView, &InPane)>,
    mut texts: Query<(&ChildOf, &mut Text2d), With<PlaceCountText>>,
) {
    let Some(remote) = remote else {
        return;
    };
    for (parent, mut text) in &mut texts {
        let Ok((view, in_pane)) = places.get(parent.parent()) else {
            continue;
        };
        let Some(net) = panes
            .get(in_pane.0)
            .ok()
            .and_then(|pane| pane.built())
            .and_then(|id| remote.inner_net_view(id))
        else {
            continue;
        };
        let count = count_label(&HiddenTokens::default(), &net, view.id);
        if text.0 != count {
            text.0 = count;
        }
    }
}

/// The side panel's viewport, in logical pixels: below its status line, on
/// the right of the window, left of the inspector when it is open.
fn panel_viewport(window: Vec2, inspector_open: bool) -> Rect {
    let right = if inspector_open {
        window.x - INSPECTOR_WIDTH
    } else {
        window.x
    };
    let left = (right - SIDE_PANEL_WIDTH + 2.0).max(0.0);
    let top = (BAR_HEIGHT + PANEL_HEADER).min(window.y - 1.0).max(0.0);
    Rect::new(left, top, right.max(left + 1.0), window.y.max(top + 1.0))
}

/// Shows or hides the side panel's frame, left of the inspector when it is
/// open.
fn show_side_panel(
    panel: Res<SidePanel>,
    inspector: Res<Inspector>,
    mut frame: Query<&mut Node, With<SidePanelRoot>>,
) {
    let display = if panel.open {
        Display::Flex
    } else {
        Display::None
    };
    let right = Val::Px(if inspector.open { INSPECTOR_WIDTH } else { 0.0 });
    for mut node in &mut frame {
        if node.display != display {
            node.display = display;
        }
        if node.right != right {
            node.right = right;
        }
    }
}

/// Spawns the side panel's camera once its pane exists, keeps it active
/// while the panel is unfolded, and its viewport where the panel is. The
/// canvas's camera is made the default UI camera first, if no camera is,
/// so that the UI stays the canvas's.
#[allow(clippy::too_many_arguments)]
fn panel_camera(
    mut commands: Commands,
    panel: Res<SidePanel>,
    inspector: Res<Inspector>,
    windows: Query<&Window, With<PrimaryWindow>>,
    ui_cameras: Query<(), With<IsDefaultUiCamera>>,
    canvas: Query<Entity, ViewCameraFilter>,
    mut cameras: Query<(&PaneCamera, &mut Camera), With<SidePanelCamera>>,
    panes: Query<&Pane>,
) {
    let Some(root) = panel.pane() else {
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let rect = panel_viewport(window.size(), inspector.open);
    let scale = window.scale_factor();
    let viewport = Viewport {
        physical_position: (rect.min * scale).as_uvec2(),
        physical_size: (rect.size() * scale).as_uvec2().max(UVec2::ONE),
        ..default()
    };
    let mut found = false;
    for (pane, mut camera) in &mut cameras {
        if pane.0 != root {
            continue;
        }
        found = true;
        if camera.is_active != panel.open {
            camera.is_active = panel.open;
        }
        let same = camera.viewport.as_ref().is_some_and(|now| {
            now.physical_position == viewport.physical_position
                && now.physical_size == viewport.physical_size
        });
        if !same {
            camera.viewport = Some(viewport.clone());
        }
    }
    if found {
        return;
    }
    if ui_cameras.is_empty()
        && let Ok(canvas) = canvas.single()
    {
        commands.entity(canvas).insert(IsDefaultUiCamera);
    }
    let origin = panes.get(root).map_or(Vec2::ZERO, Pane::origin);
    commands.spawn((
        Camera2d,
        Camera {
            order: PANE_CAMERA_ORDER,
            is_active: panel.open,
            viewport: Some(viewport),
            ..default()
        },
        RenderLayers::layer(PANE_LAYER),
        PaneCamera(root),
        SidePanelCamera,
        PanePart(root),
        Transform::from_translation(origin.extend(0.0)),
        Name::new("petritype side panel camera"),
    ));
}

/// Spawns the window of every inner window in the registry that has none
/// yet: the `Window`, titled with the inner net's path, a camera rendering
/// its pane into it, and a status line on that camera. The one place a
/// window is made: everything else about it is headless.
fn spawn_inner_windows(
    mut commands: Commands,
    mut windows: ResMut<InnerWindows>,
    remote: Option<Res<RemoteNet>>,
    theme: Res<Theme>,
) {
    let Some(remote) = remote else {
        return;
    };
    let palette = theme.palette();
    for entry in windows.iter_mut().filter(|entry| entry.window.is_none()) {
        let title = remote.inner_breadcrumb(entry.view).unwrap_or_default();
        let window = commands
            .spawn((
                Window {
                    title,
                    resolution: WindowResolution::new(WINDOW_SIZE.0, WINDOW_SIZE.1),
                    ..default()
                },
                IsInnerWindow,
                Name::new("petritype inner window"),
            ))
            .id();
        entry.window = Some(window);
        let camera = commands
            .spawn((
                Camera2d,
                Camera {
                    order: PANE_CAMERA_ORDER,
                    ..default()
                },
                RenderTarget::Window(WindowRef::Entity(window)),
                RenderLayers::layer(PANE_LAYER),
                PaneCamera(entry.pane),
                PanePart(entry.pane),
                Name::new("petritype inner window camera"),
            ))
            .id();
        commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    top: Val::Px(0.0),
                    left: Val::Px(0.0),
                    width: Val::Percent(100.0),
                    height: Val::Px(WINDOW_HEADER),
                    padding: UiRect::all(Val::Px(6.0)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                BackgroundColor(palette.bar),
                Paint::Bar,
                UiTargetCamera(camera),
                PanePart(entry.pane),
                Name::new("petritype inner window status"),
            ))
            .with_children(|bar| {
                bar.spawn((
                    InnerWindowText(entry.view),
                    Text::new(String::new()),
                    TextFont::from_font_size(13.0),
                    TextColor(palette.text),
                    Paint::Text,
                ));
            });
    }
}

/// Keeps each inner window's title on its net's path as the token holding
/// it moves, and focuses the one a second ask for its net wanted.
fn tend_inner_windows(
    mut windows: ResMut<InnerWindows>,
    remote: Option<Res<RemoteNet>>,
    mut open: Query<&mut Window, With<IsInnerWindow>>,
) {
    let Some(remote) = remote else {
        return;
    };
    for entry in windows.iter_mut() {
        let Some(mut window) = entry.window.and_then(|window| open.get_mut(window).ok()) else {
            continue;
        };
        if let Some(title) = remote.inner_breadcrumb(entry.view)
            && window.title != title
        {
            window.title = title;
        }
        if entry.focus {
            entry.focus = false;
            window.focused = true;
        }
    }
}

/// Writes the status lines of the side panel and of every inner window.
fn status_texts(
    remote: Option<Res<RemoteNet>>,
    panel: Res<SidePanel>,
    notes: Res<OuterNotes>,
    mut panel_text: Query<&mut Text, With<SidePanelText>>,
    mut window_texts: Query<(&InnerWindowText, &mut Text), Without<SidePanelText>>,
) {
    let line = panel.status_line(remote.as_deref(), &notes);
    for mut text in &mut panel_text {
        if text.0 != line {
            text.0.clone_from(&line);
        }
    }
    let Some(remote) = remote else {
        return;
    };
    for (window, mut text) in &mut window_texts {
        let line = inner_status_line(&remote, window.0, &notes);
        if text.0 != line {
            text.0 = line;
        }
    }
}

/// Despawns a pane's camera and status line once the pane is gone.
fn drop_orphan_parts(
    mut commands: Commands,
    parts: Query<(Entity, &PanePart)>,
    panes: Query<(), With<Pane>>,
) {
    for (entity, part) in &parts {
        if !panes.contains(part.0) {
            commands.entity(entity).despawn();
        }
    }
}

/// Keeps every pane's camera framing its drawing: the side panel's in its
/// viewport, an inner window's in the window below its status line.
fn fit_pane_cameras(
    panes: Query<&Pane>,
    windows: Query<&Window>,
    primary: Query<Entity, With<PrimaryWindow>>,
    mut cameras: Query<(
        &PaneCamera,
        &Camera,
        Option<&RenderTarget>,
        &mut Transform,
        &mut Projection,
    )>,
) {
    for (pane, camera, target, mut transform, mut projection) in &mut cameras {
        let Ok(pane) = panes.get(pane.0) else {
            continue;
        };
        let Some(bounds) = framed_bounds(pane.layout()) else {
            continue;
        };
        let window = match target {
            Some(RenderTarget::Window(WindowRef::Entity(window))) => Some(*window),
            _ => primary.single().ok(),
        };
        let Some(window) = window.and_then(|window| windows.get(window).ok()) else {
            continue;
        };
        let (size, room) = match &camera.viewport {
            // The side panel's: its viewport, in logical pixels.
            Some(viewport) => {
                let size = viewport.physical_size.as_vec2() / window.scale_factor();
                (size, Rect::from_corners(Vec2::ZERO, size))
            }
            None => {
                let size = window.size();
                (
                    size,
                    Rect::new(0.0, WINDOW_HEADER, size.x, size.y.max(WINDOW_HEADER + 1.0)),
                )
            }
        };
        let room = Rect::from_corners(
            room.min + Vec2::splat(PANE_MARGIN),
            (room.max - Vec2::splat(PANE_MARGIN)).max(room.min + Vec2::splat(PANE_MARGIN + 1.0)),
        );
        let (centre, scale) = fit_view(bounds, size, room);
        let at = pane.origin() + centre;
        if transform.translation.truncate() != at {
            transform.translation.x = at.x;
            transform.translation.y = at.y;
        }
        if let Projection::Orthographic(ortho) = &mut *projection
            && ortho.scale != scale
        {
            ortho.scale = scale;
        }
    }
}

/// Draws every pane's outlines and edges, the ring around what is selected
/// in the side panel, and the flashes of the places an outer firing
/// touched.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn draw_panes(
    mut gizmos: Gizmos<PaneGizmos>,
    mut edge_gizmos: Gizmos<PaneEdgeGizmos>,
    theme: Res<Theme>,
    panel: Res<SidePanel>,
    panes: Query<(Entity, &Pane)>,
    edges: Query<(&EdgeView, &InPane)>,
    nodes: Query<(&GlobalTransform, Has<PlaceView>, Has<GhostView>)>,
    places: Query<(&GlobalTransform, &InPane, Has<OuterFlash>), With<PlaceView>>,
    drawn: Query<&GlobalTransform>,
) {
    let palette = theme.palette();
    for (root, pane) in &panes {
        let mine = |in_pane: &InPane| in_pane.0 == root;
        draw_net(
            &mut gizmos,
            &mut edge_gizmos,
            pane.layout(),
            &palette,
            edges
                .iter()
                .filter(|(_, in_pane)| mine(in_pane))
                .map(|(edge, _)| edge),
            &nodes,
            places
                .iter()
                .filter(|(_, in_pane, _)| mine(in_pane))
                .map(|(at, _, _)| at.translation().truncate()),
            std::iter::empty(),
            pane.origin(),
        );
        for (at, in_pane, flashing) in &places {
            if flashing && mine(in_pane) {
                outer_ring(
                    &mut gizmos,
                    pane.layout(),
                    at.translation().truncate(),
                    palette.firing(),
                );
            }
        }
    }
    // What is selected in the side panel.
    let Some((_, pane)) = panel.pane().and_then(|root| panes.get(root).ok()) else {
        return;
    };
    let index = pane.index();
    let layout = pane.layout();
    let entity = match panel.selection {
        Selection::None => None,
        Selection::Place(place) => index.places.get(&place),
        Selection::Transition(transition) => index.transitions.get(&transition),
        Selection::Token { token, .. } => index.tokens.get(&token),
    };
    let Some(at) = entity.and_then(|&entity| drawn.get(entity).ok()) else {
        return;
    };
    let centre = at.translation().truncate();
    let colour = palette.of(Paint::Selection);
    for k in 0..3 {
        let k = k as f32;
        match panel.selection {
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
            Selection::Token { .. } => {
                gizmos
                    .circle_2d(centre, layout.token_radius + 2.0 + k, colour)
                    .resolution(32);
            }
            Selection::None => {}
        }
    }
}

/// A left press and release in the side panel's drawing that moved less
/// than [`CLICK_SLOP`] is a click in its pane, sent as a [`PaneClick`] in
/// the pane's own coordinates.
#[allow(clippy::too_many_arguments)]
fn click_side_panel(
    buttons: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    panel: Res<SidePanel>,
    inspector: Res<Inspector>,
    cameras: Query<(&PaneCamera, &Transform, &Projection)>,
    panes: Query<&Pane>,
    mut clicks: MessageWriter<PaneClick>,
    mut press: Local<Option<Vec2>>,
) {
    let (true, Some(root)) = (panel.open, panel.pane()) else {
        *press = None;
        return;
    };
    let Ok(window) = windows.single() else {
        return;
    };
    let Some(cursor) = window.cursor_position() else {
        return;
    };
    let rect = panel_viewport(window.size(), inspector.open);
    if buttons.just_pressed(MouseButton::Left) && rect.contains(cursor) {
        *press = Some(cursor);
    }
    if !buttons.just_released(MouseButton::Left) {
        return;
    }
    let Some(start) = press.take() else {
        return;
    };
    if start.distance(cursor) > CLICK_SLOP || !rect.contains(cursor) {
        return;
    }
    let Some((_, transform, Projection::Orthographic(ortho))) =
        cameras.iter().find(|(pane, _, _)| pane.0 == root)
    else {
        return;
    };
    let Ok(pane) = panes.get(root) else {
        return;
    };
    let world = screen_to_world(
        cursor - rect.min,
        rect.size(),
        transform.translation.truncate(),
        ortho.scale,
    );
    clicks.write(PaneClick {
        pane: root,
        at: world - pane.origin(),
    });
}
