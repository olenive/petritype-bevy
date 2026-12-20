//! Drawing the panes (DESIGN §3.5): the side panel's frame, status line and
//! camera beside the canvas, and each inner window with its camera and
//! status line; the panes' place and transition visuals, their arcs and
//! outlines, the ring around what is selected in the panel, and the
//! flashes of the places an outer firing touched.
//!
//! Every entity of a pane's drawing is a child of its root, which carries
//! `Propagate(RenderLayers::layer(PANE_LAYER))`: the whole drawing, labels,
//! rings and badges included, is on [`PANE_LAYER`], which only the panes'
//! cameras see, and its arcs are drawn with [`PaneArcGizmos`] on
//! [`PANE_ARC_LAYER`] for the panes' arc cameras. Each pane sits far from
//! the canvas and from the other panes ([`PANE_SPACING`](crate::PANE_SPACING)),
//! so a pane's camera, framing its own drawing, sees no other.
//!
//! The side panel's camera renders after the canvas's, into a viewport on
//! the right of the window below the panel's status line; the canvas's
//! camera is the default UI camera, so the UI keeps its layout. An inner
//! window's camera renders into that window, its status line a UI node on
//! that camera. Each keeps its drawing fitted until it is panned or zoomed,
//! as the canvas does: the wheel (and in the panel the pinch) zooms about
//! the pointer and a left or middle drag pans, through that pane's own
//! camera and [`ViewCamera`], with the canvas's limits; where the pointer
//! is decides whether the canvas or a pane takes them ([`PaneAim`]). `F`
//! fits the pane under the pointer, or the inner window that has the
//! focus.

use bevy::app::{HierarchyPropagatePlugin, Propagate, PropagateSet};
use bevy::camera::visibility::{RenderLayers, VisibilitySystems};
use bevy::camera::{RenderTarget, Viewport};
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowRef, WindowResolution};
use petritype::TokenId;
use petritype_layout::PlaceKind;

use bevy::input::gestures::PinchGesture;
use bevy::input::mouse::MouseWheel;

use crate::arcs::mark_visuals;
use crate::camera::{
    Aim, CLICK_SLOP, CanvasEdges, Edges, PaneAim, ViewCamera, fit_view, framed_bounds, pan,
    screen_to_world, wheel_factor, zoom_pane,
};
use crate::controls::{BAR_HEIGHT, ControlButton, key_pressed};
use crate::convert::ToBevy;
use crate::dividers::DividerDrag;
use crate::filter::HiddenTokens;
use crate::inner_nets::InnerNets;
use crate::inner_views::{InnerWindows, PaneClick, SidePanel};
use crate::legend::LegendDraft;
use crate::mirror::MirrorSystems;
use crate::pane::{OuterFlash, OuterNotes, Pane, inner_status_line};
use crate::pane_history::PaneFolds;
use crate::remote::InnerViewId;
use crate::render::{
    ABANDONED_GROW, ArrowNodes, GlowFill, PlaceCountText, ViewAssets, ViewCameraFilter,
    abandoned_outline, cell_radius, draw_net, drawn_arrow, glow_fill, group_outline, held_colour,
    held_ring, held_ring_radius, history_count, holder_outline, outer_ring, place_count,
    place_outline, place_visuals, transition_visuals, waiting_colour, waiting_outline,
};
use crate::selection::{Selection, pick};
use crate::speed::SpeedDraft;
use crate::theme::{Paint, Theme};
use crate::thumbnail::{Drawing, drawing_palette};
use crate::view::{
    ArcView, CountShown, GroupFlash, GroupView, HeldMark, InPane, PlaceLine, PlaceView, ReachArrow,
    ReachCellView, SubnetFlash, TokenOverflow, TokenView, TransitionState, TransitionView,
};

/// The render layer a pane's drawing is on, which only the panes' cameras
/// see. Keep it free of anything else.
pub const PANE_LAYER: usize = 29;
/// The render layer the panes' arcs are on, which only the panes' arc
/// cameras see.
pub const PANE_ARC_LAYER: usize = 30;
/// The side panel's width by default, in logical pixels: the line at its
/// left edge drags it wider or narrower
/// ([`PanelWidths`](crate::PanelWidths)).
pub const SIDE_PANEL_WIDTH: f32 = 420.0;
/// The width of the side panel's left border, in logical pixels.
const SIDE_PANEL_BORDER: f32 = 2.0;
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

/// The gizmos a pane's arcs are drawn with, on [`PANE_ARC_LAYER`].
#[derive(Debug, Default, Reflect, GizmoConfigGroup)]
pub struct PaneArcGizmos;

/// A camera that looks at one pane, which it names: the side panel's, in a
/// viewport beside the canvas, or an inner window's. Filter it out
/// (`Without<PaneCamera>`) of a query that moves "the" 2D camera.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneCamera(
    /// The pane's root.
    pub Entity,
);

/// A pane camera's own fit, pans and zooms: a [`ViewCamera`], as the
/// canvas has as a resource, on the pane's camera.
#[derive(Component, Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct PaneView(pub(crate) ViewCamera);

/// An entity drawn for a pane outside its drawing (its camera, its status
/// line), despawned when the pane is.
#[derive(Component, Debug)]
struct PanePart(Entity);

/// The side panel's frame: its status line, and the room its camera draws
/// in below it.
#[derive(Component, Debug)]
pub(crate) struct SidePanelRoot;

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

/// The token under the pointer in a pane, the side panel's or an inner
/// window's, by the pane's root, as a click there would pick it: a token
/// that holds nets shows its badge while it is here, as one hovered on the
/// canvas does ([`Hovered`](crate::Hovered)). `None` while the pointer is
/// over no token of a pane.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct PaneHover(pub(crate) Option<(Entity, TokenId)>);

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
            .init_gizmo_group::<PaneArcGizmos>()
            .init_resource::<PaneHover>()
            .init_resource::<PaneHoldersLit>()
            .add_systems(Startup, setup_panes)
            .add_systems(
                Update,
                (
                    (
                        layer_panes,
                        attach_pane_visuals,
                        update_pane_counts,
                        restyle_pane_places,
                    ),
                    hover_panes,
                    (
                        show_side_panel,
                        panel_camera,
                        spawn_inner_windows,
                        tend_inner_windows,
                        status_texts,
                        drop_orphan_parts,
                    )
                        .chain(),
                    (pan_zoom_panes, fit_pane_cameras).chain(),
                    draw_panes,
                    (light_pane_holders, draw_pane_held_marks)
                        .chain()
                        .after(hover_panes),
                )
                    .after(MirrorSystems::Refresh),
            )
            .add_systems(
                Update,
                (
                    // Before the canvas's camera reads where the pointer is.
                    aim_pointer.before(crate::camera::track_ui_pointer),
                    click_side_panel,
                )
                    .chain()
                    .before(MirrorSystems::Refresh),
            );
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
    let (arcs, _) = gizmo_store.config_mut::<PaneArcGizmos>();
    arcs.render_layers = RenderLayers::layer(PANE_ARC_LAYER);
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
                border: UiRect::left(Val::Px(SIDE_PANEL_BORDER)),
                ..default()
            },
            BackgroundColor(palette.panel()),
            Paint::Panel,
            BorderColor::all(palette.button_idle),
            // So that the pointer over the panel is known to be over UI:
            // the canvas neither pans nor zooms under it.
            Interaction::None,
            Name::new("petritype side panel"),
        ))
        .with_children(|panel| {
            // The status line sits on the bar's colour; the drawing below
            // it on the panel's own backdrop.
            panel
                .spawn((
                    Node {
                        height: Val::Px(PANEL_HEADER),
                        padding: UiRect::all(Val::Px(6.0)),
                        overflow: Overflow::clip(),
                        align_items: AlignItems::FlexStart,
                        column_gap: Val::Px(6.0),
                        ..default()
                    },
                    BackgroundColor(palette.bar),
                    Paint::Bar,
                    Name::new("petritype side panel status"),
                ))
                .with_children(|bar| {
                    // Up, one level toward the net the panel was opened on
                    // (DESIGN §3.5); dim there.
                    bar.spawn((
                        crate::controls::button_bundle(ControlButton::PanelUp, &palette),
                        Name::new("petritype side panel up"),
                    ))
                    .with_children(|button| {
                        button.spawn(crate::controls::label_bundle("Up", &palette));
                    });
                    bar.spawn((
                        SidePanelText,
                        Text::new(String::new()),
                        TextFont::from_font_size(13.0),
                        TextColor(palette.text),
                        Paint::Text,
                    ));
                });
        });
}

/// Puts every new pane's drawing on [`PANE_LAYER`], labels, rings and
/// badges included, by propagation from its root.
fn layer_panes(mut commands: Commands, panes: Query<Entity, Added<Pane>>) {
    for root in &panes {
        commands
            .entity(root)
            .insert(Propagate(RenderLayers::layer(PANE_LAYER)));
    }
}

/// A pane's places and transitions get their circles, boxes, names and
/// counts as the canvas's do, read from the pane's view and laid out by
/// its layout, and its arcs and reach arrows their filled shapes and text
/// ([`mark_visuals`]).
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn attach_pane_visuals(
    mut commands: Commands,
    mut assets: ResMut<ViewAssets>,
    (mut meshes, mut materials): (ResMut<Assets<Mesh>>, ResMut<Assets<ColorMaterial>>),
    theme: Res<Theme>,
    inner: InnerNets,
    panes: Query<&Pane>,
    places: Query<(Entity, &PlaceView, &InPane), Added<PlaceView>>,
    transitions: Query<(Entity, &TransitionView, &InPane), Added<TransitionView>>,
    (arcs, reaches, nodes): (
        Query<(Entity, &ArcView, &InPane), Added<ArcView>>,
        Query<(Entity, &ReachArrow, &InPane), Added<ReachArrow>>,
        ArrowNodes,
    ),
) {
    let palette = theme.palette();
    // An arc carries what it declares, so it is drawn whatever the source;
    // so does a reach's arrow.
    let arrows = reaches
        .iter()
        .map(|(entity, reach, in_pane)| (entity, &reach.arrow, in_pane));
    for (entity, arc, in_pane) in arcs.iter().chain(arrows) {
        let Ok(pane) = panes.get(in_pane.0) else {
            continue;
        };
        if let Some(points) = drawn_arrow(pane.layout(), arc, &nodes) {
            mark_visuals(
                &mut commands,
                &mut assets,
                &mut meshes,
                &mut materials,
                &palette,
                entity,
                arc,
                &points,
            );
        }
    }
    let Some(remote) = inner.get() else {
        return;
    };
    for (entity, view, in_pane) in &places {
        let Ok(pane) = panes.get(in_pane.0) else {
            continue;
        };
        let Some(net) = pane.built().and_then(|id| remote.net_view(id)) else {
            continue;
        };
        let name = net.place(view.id).map(|info| info.name).unwrap_or_default();
        let count = place_count(
            &HiddenTokens::default(),
            &net,
            view.id,
            net.held_in(view.id),
        );
        let kind = net
            .place(view.id)
            .map_or(PlaceKind::Ordinary, |info| info.kind);
        place_visuals(
            &mut commands,
            &assets,
            &mut meshes,
            pane.layout(),
            palette.label,
            entity,
            (view, kind),
            name,
            count,
        );
    }
    for (entity, view, in_pane) in &transitions {
        let Ok(pane) = panes.get(in_pane.0) else {
            continue;
        };
        let Some(net) = pane.built().and_then(|id| remote.net_view(id)) else {
            continue;
        };
        let summary = net.transition(view.id);
        transition_visuals(
            &mut commands,
            pane.layout(),
            &palette,
            entity,
            view,
            summary,
        );
    }
}

/// Keeps the count beside each pane place equal to what its net holds, and
/// how many of those tokens a firing holds, as the canvas's does. The
/// token filter is the canvas's: a pane counts every token. While the pane
/// follows the history, its fold's count at the moment, as the canvas's
/// count reads its own (DESIGN §3.14).
pub(crate) fn update_pane_counts(
    inner: InnerNets,
    folds: Res<PaneFolds>,
    panes: Query<&Pane>,
    places: Query<(&PlaceView, &InPane)>,
    mut texts: Query<(&ChildOf, &mut Text2d), With<PlaceCountText>>,
) {
    let Some(remote) = inner.get() else {
        return;
    };
    for (parent, mut text) in &mut texts {
        let Ok((view, in_pane)) = places.get(parent.parent()) else {
            continue;
        };
        let Some((id, net)) = panes
            .get(in_pane.0)
            .ok()
            .and_then(|pane| pane.built())
            .and_then(|id| Some((id, remote.net_view(id)?)))
        else {
            continue;
        };
        let count = match folds.of_view(id) {
            Some(fold) => history_count(&net, &fold.activity, view.id),
            None => place_count(
                &HiddenTokens::default(),
                &net,
                view.id,
                net.held_in(view.id),
            ),
        };
        if text.0 != count {
            text.0 = count;
        }
    }
}

/// Fills each pane place as the canvas fills its own while the pane follows
/// the history (DESIGN §3.14): by its fold's levels, in a material of its
/// own ([`GlowFill`]), and by event, for the places the entry at the moment
/// took from and put into, in the input and the output colour, as a live
/// firing lights them. A pane that stops following has its places filled
/// by their own state again.
#[allow(clippy::type_complexity)]
fn restyle_pane_places(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    theme: Res<Theme>,
    folds: Res<PaneFolds>,
    panes: Query<&Pane>,
    mut places: Query<(
        Entity,
        &PlaceView,
        &InPane,
        &mut MeshMaterial2d<ColorMaterial>,
        Option<&GlowFill>,
    )>,
) {
    let palette = drawing_palette(*theme);
    for (entity, view, in_pane, mut material, glow) in &mut places {
        let fold = panes
            .get(in_pane.0)
            .ok()
            .and_then(Pane::built)
            .and_then(|id| folds.of_view(id));
        let wanted = match fold {
            Some(fold) => match fold.highlights.get(&view.id) {
                Some(&state) => assets.place_material(state),
                None => glow_fill(
                    &mut commands,
                    &mut materials,
                    entity,
                    glow,
                    Drawing::History(&fold.activity).place_colour(view.id, &palette),
                ),
            },
            // Its own state again, once it no longer follows.
            None if glow.is_some() => {
                commands.entity(entity).remove::<GlowFill>();
                assets.place_material(view.state)
            }
            None => continue,
        };
        if material.0 != wanted {
            material.0 = wanted;
        }
    }
}

/// The side panel's viewport in a window of size `window`, in logical
/// pixels: below its status line and inside its border, on the right of
/// the window, left of the inspector when it is open, as wide as `edges`
/// draws the panel.
pub(crate) fn panel_viewport(window: Vec2, edges: Edges) -> Rect {
    let right = window.x - edges.side_right();
    let left = (right - edges.side + SIDE_PANEL_BORDER).max(0.0);
    let top = (BAR_HEIGHT + PANEL_HEADER).min(window.y - 1.0).max(0.0);
    Rect::new(left, top, right.max(left + 1.0), window.y.max(top + 1.0))
}

/// Shows or hides the side panel's frame, left of the inspector when it is
/// open, as wide as the panel is drawn.
pub(crate) fn show_side_panel(
    panel: Res<SidePanel>,
    edges: CanvasEdges,
    mut frame: Query<&mut Node, With<SidePanelRoot>>,
) {
    let display = if panel.open {
        Display::Flex
    } else {
        Display::None
    };
    let edges = edges.get();
    let right = Val::Px(edges.side_right());
    let width = Val::Px(edges.side);
    for mut node in &mut frame {
        if node.display != display {
            node.display = display;
        }
        if node.right != right {
            node.right = right;
        }
        if node.width != width {
            node.width = width;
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
    edges: CanvasEdges,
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
    let rect = panel_viewport(window.size(), edges.get());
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
        PaneView::default(),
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
    inner: InnerNets,
    theme: Res<Theme>,
) {
    let Some(remote) = inner.get() else {
        return;
    };
    let palette = theme.palette();
    for entry in windows.iter_mut().filter(|entry| entry.window.is_none()) {
        let title = remote.breadcrumb(entry.view).unwrap_or_default();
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
                PaneView::default(),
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
    inner: InnerNets,
    mut open: Query<&mut Window, With<IsInnerWindow>>,
) {
    let Some(remote) = inner.get() else {
        return;
    };
    for entry in windows.iter_mut() {
        let Some(mut window) = entry.window.and_then(|window| open.get_mut(window).ok()) else {
            continue;
        };
        if let Some(title) = remote.breadcrumb(entry.view)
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
    inner: InnerNets,
    panel: Res<SidePanel>,
    notes: Res<OuterNotes>,
    folds: Option<Res<PaneFolds>>,
    mut panel_text: Query<&mut Text, With<SidePanelText>>,
    mut window_texts: Query<(&InnerWindowText, &mut Text), Without<SidePanelText>>,
) {
    let inner = inner.get();
    let line = panel.line(inner, &notes, folds.as_deref());
    for mut text in &mut panel_text {
        if text.0 != line {
            text.0.clone_from(&line);
        }
    }
    let Some(inner) = inner else {
        return;
    };
    for (window, mut text) in &mut window_texts {
        let line = inner_status_line(inner, window.0, &notes, folds.as_deref());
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

/// The window a pane's camera renders into: the inner window it names, or
/// `primary`, the main window, for the side panel's.
pub(crate) fn pane_window(
    target: Option<&RenderTarget>,
    primary: Option<Entity>,
) -> Option<Entity> {
    match target {
        Some(RenderTarget::Window(WindowRef::Entity(window))) => Some(*window),
        _ => primary,
    }
}

/// Where a pane's camera draws, in logical pixels with the origin top left:
/// the size of what it renders into, and the room its drawing has there,
/// the side panel's viewport or an inner window below its status line,
/// less [`PANE_MARGIN`] on every side. `window` is the window the camera
/// renders into ([`pane_window`]). The fit frames the drawing in this
/// room, and a press on the pane's picture in the thumbnail row centres a
/// node in it.
pub(crate) fn pane_room(camera: &Camera, window: &Window) -> (Vec2, Rect) {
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
    (size, room)
}

/// Keeps every pane's camera framing its drawing while it follows it (its
/// [`PaneView`]'s [`ViewCamera::auto_fit`]): the side panel's in its viewport, an inner
/// window's in the window below its status line ([`pane_room`]). The
/// fitting scale is kept either way, for the zoom's limits.
#[allow(clippy::type_complexity)]
pub(crate) fn fit_pane_cameras(
    panes: Query<&Pane>,
    windows: Query<&Window>,
    primary: Query<Entity, With<PrimaryWindow>>,
    mut cameras: Query<(
        &PaneCamera,
        &Camera,
        Option<&RenderTarget>,
        &mut Transform,
        &mut Projection,
        Option<&mut PaneView>,
    )>,
) {
    for (pane, camera, target, mut transform, mut projection, view) in &mut cameras {
        let Ok(pane) = panes.get(pane.0) else {
            continue;
        };
        let Some(bounds) = framed_bounds(pane.layout(), pane.index().place_order.iter().copied())
        else {
            continue;
        };
        let Some(window) =
            pane_window(target, primary.single().ok()).and_then(|window| windows.get(window).ok())
        else {
            continue;
        };
        let (size, room) = pane_room(camera, window);
        let (centre, scale) = fit_view(bounds, size, room);
        if let Some(mut view) = view {
            view.0.set_fit_scale(scale);
            view.0.take_refit();
            if !view.0.auto_fit {
                continue;
            }
        }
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

/// Draws every pane's outlines and arcs, the ring around what is selected
/// in the side panel, the flashes of the places an outer firing touched,
/// and those of the closed groups' boxes one of whose transitions fired.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn draw_panes(
    mut gizmos: Gizmos<PaneGizmos>,
    mut arc_gizmos: Gizmos<PaneArcGizmos>,
    theme: Res<Theme>,
    panel: Res<SidePanel>,
    panes: Query<(Entity, &Pane)>,
    (arcs, reaches, cells): (
        Query<(&ArcView, &InPane)>,
        Query<(&ReachArrow, &InPane)>,
        Query<(&GlobalTransform, &ReachCellView, &InPane)>,
    ),
    nodes: ArrowNodes,
    places: Query<(
        &GlobalTransform,
        &PlaceView,
        &InPane,
        Has<OuterFlash>,
        Has<SubnetFlash>,
        Option<&PlaceLine>,
    )>,
    flashed: Query<(&GroupView, &InPane), With<GroupFlash>>,
    drawn: Query<&GlobalTransform>,
    (transitions, folds, abandoned, inner): (
        Query<(&GlobalTransform, &TransitionView, &InPane)>,
        Option<Res<crate::pane_history::PaneFolds>>,
        Option<Res<crate::abandoned::Abandoned>>,
        InnerNets,
    ),
) {
    let palette = theme.palette();
    for (root, pane) in &panes {
        let mine = |in_pane: &InPane| in_pane.0 == root;
        // A waiting transition as on the canvas, unless the pane follows
        // its net's history, which draws no enabled colour either.
        let follows = pane
            .built()
            .zip(folds.as_deref())
            .and_then(|(id, folds)| folds.of_view(id))
            .is_some();
        for (at, view, in_pane) in &transitions {
            if !follows && view.state == TransitionState::Waiting && mine(in_pane) {
                waiting_outline(
                    &mut gizmos,
                    at.translation().truncate(),
                    pane.layout().transition_size.to_bevy(),
                    waiting_colour(&palette),
                );
            }
            // A transition with a reservation, outlined in dashes as on
            // the canvas.
            if !follows && view.state == TransitionState::Reserved && mine(in_pane) {
                crate::render::dashed_outline(
                    &mut gizmos,
                    at.translation().truncate(),
                    pane.layout().transition_size.to_bevy(),
                    palette.held_reserved,
                );
            }
        }
        // A transition whose abandoned function has not returned, outlined as
        // on the canvas, round its closed group's box where it is hidden in
        // one.
        let running = match (
            pane.built()
                .and_then(|view| crate::abandoned::Within::of(inner.get(), Some(view))),
            abandoned.as_deref(),
        ) {
            (Some(within), Some(abandoned)) if !follows => abandoned.transitions(&within),
            _ => Vec::new(),
        };
        for transition in running {
            let node = crate::LayoutNode::Transition(transition);
            if let Some(group) = pane.layout().hidden_in(node) {
                for k in 0..2 {
                    group_outline(
                        &mut gizmos,
                        pane.layout(),
                        group,
                        pane.origin(),
                        ABANDONED_GROW + k as f32,
                        palette.transition_failed,
                    );
                }
                continue;
            }
            if let Some(at) = pane
                .index()
                .transitions
                .get(&transition)
                .and_then(|&entity| drawn.get(entity).ok())
            {
                abandoned_outline(
                    &mut gizmos,
                    at.translation().truncate(),
                    pane.layout().transition_size.to_bevy(),
                    palette.transition_failed,
                );
            }
        }
        draw_net(
            &mut gizmos,
            &mut arc_gizmos,
            pane.layout(),
            &palette,
            arcs.iter()
                .filter(|(_, in_pane)| mine(in_pane))
                .map(|(arc, _)| arc)
                .chain(
                    reaches
                        .iter()
                        .filter(|(_, in_pane)| mine(in_pane))
                        .map(|(reach, _)| &reach.arrow),
                ),
            &nodes,
            places
                .iter()
                .filter(|(_, _, in_pane, ..)| mine(in_pane))
                .map(|(at, view, _, _, _, line)| {
                    (
                        view.id,
                        at.translation().truncate(),
                        line.copied().unwrap_or_default(),
                    )
                }),
            cells
                .iter()
                .filter(|(_, _, in_pane)| mine(in_pane))
                .map(|(at, cell, _)| {
                    (
                        at.translation().truncate(),
                        cell_radius(pane.layout(), cell),
                    )
                }),
            pane.origin(),
        );
        for (at, view, in_pane, touched, fired, _) in &places {
            if (touched || fired) && mine(in_pane) {
                outer_ring(
                    &mut gizmos,
                    pane.layout(),
                    view.id,
                    at.translation().truncate(),
                    palette.firing(),
                );
            }
        }
        for (view, _) in flashed.iter().filter(|(_, in_pane)| mine(in_pane)) {
            for k in 0..2 {
                group_outline(
                    &mut gizmos,
                    pane.layout(),
                    &view.name,
                    pane.origin(),
                    9.0 + k as f32,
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
    let colour = palette.of(Paint::Selection);
    // A group is ringed round its box or its frame.
    if let Selection::Group(group) = &panel.selection {
        if index.by_group.contains_key(group) {
            for k in 0..3 {
                group_outline(
                    &mut gizmos,
                    layout,
                    group,
                    pane.origin(),
                    5.0 + k as f32,
                    colour,
                );
            }
        }
        return;
    }
    let entity = match &panel.selection {
        Selection::None | Selection::Group(_) => None,
        Selection::Place(place) => index.places.get(place),
        Selection::Transition(transition) => index.transitions.get(transition),
        Selection::Token { token, .. } => index.tokens.get(token),
    };
    let Some(at) = entity.and_then(|&entity| drawn.get(entity).ok()) else {
        return;
    };
    let centre = at.translation().truncate();
    for k in 0..3 {
        let k = k as f32;
        match &panel.selection {
            Selection::Place(place) => {
                place_outline(&mut gizmos, layout, *place, centre, 5.0 + k, colour);
            }
            Selection::Transition(_) => {
                gizmos.rect_2d(
                    centre,
                    layout.transition_size.to_bevy() + Vec2::splat(10.0 + 2.0 * k),
                    colour,
                );
            }
            Selection::Token { .. } => {
                gizmos
                    .circle_2d(centre, layout.token_radius + 2.0 + k, colour)
                    .resolution(32);
            }
            Selection::None | Selection::Group(_) => {}
        }
    }
}

/// The pane and the transitions of its drawing lit because the token under
/// the pointer in it is held by their firings ([`HeldMark::transitions`]),
/// as [`HoldersLit`](crate::HoldersLit) lights the canvas's; `None`
/// otherwise.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PaneHoldersLit(pub(crate) Option<(Entity, Vec<petritype::TransitionId>)>);

/// Lights the transitions of a pane that hold the token under the pointer
/// in it, when a firing holds it ([`PaneHoldersLit`]).
pub(crate) fn light_pane_holders(
    hover: Res<PaneHover>,
    tokens: Query<(&TokenView, &HeldMark, &InPane)>,
    mut lit: ResMut<PaneHoldersLit>,
) {
    let wanted = hover.0.and_then(|(pane, token)| {
        tokens
            .iter()
            .find(|(view, _, in_pane)| in_pane.0 == pane && view.id == token)
            .map(|(_, mark, _)| (pane, mark.transitions.clone()))
    });
    lit.set_if_neq(PaneHoldersLit(wanted));
}

/// Rings every pane token a firing holds ([`HeldMark`]), as the canvas
/// rings its own ([`held_ring`]), by its pane's layout; and outlines the
/// transitions [`PaneHoldersLit`] names in the colour of the hovered
/// token's ring, as the canvas lights a hovered token's holders. A token
/// not drawn is not ringed.
fn draw_pane_held_marks(
    mut gizmos: Gizmos<PaneGizmos>,
    theme: Res<Theme>,
    hover: Res<PaneHover>,
    lit: Res<PaneHoldersLit>,
    panes: Query<&Pane>,
    tokens: Query<(
        &TokenView,
        &HeldMark,
        &GlobalTransform,
        &InheritedVisibility,
        &InPane,
    )>,
    drawn: Query<&GlobalTransform>,
) {
    let palette = theme.palette();
    let mut hovered_ring = None;
    for (view, mark, at, visible, in_pane) in &tokens {
        let Ok(pane) = panes.get(in_pane.0) else {
            continue;
        };
        if !visible.get() {
            continue;
        }
        let colour = held_colour(&palette, mark.reserved);
        if hover.0 == Some((in_pane.0, view.id)) {
            hovered_ring = Some(colour);
        }
        held_ring(
            &mut gizmos,
            at.translation().truncate(),
            held_ring_radius(pane.layout()),
            colour,
            mark.reserved,
        );
    }
    let (Some((root, transitions)), Some(colour)) = (&lit.0, hovered_ring) else {
        return;
    };
    let Ok(pane) = panes.get(*root) else {
        return;
    };
    for transition in transitions {
        if let Some(at) = pane
            .index()
            .transitions
            .get(transition)
            .and_then(|&entity| drawn.get(entity).ok())
        {
            holder_outline(
                &mut gizmos,
                at.translation().truncate(),
                pane.layout().transition_size.to_bevy(),
                colour,
            );
        }
    }
}

/// Works out what the pointer is over, for the wheel, a drag and `F`: the
/// side panel's drawing, an inner window, or the canvas ([`PaneAim`]); the
/// keys go to an inner window that has the focus. Over a line beside a
/// panel, or holding one, the pointer is no pane's, and the canvas's
/// camera leaves it to the line as it does any UI.
pub(crate) fn aim_pointer(
    panel: Res<SidePanel>,
    edges: CanvasEdges,
    lines: Option<Res<DividerDrag>>,
    primary: Query<&Window, With<PrimaryWindow>>,
    inner_windows: Query<(Entity, &Window), With<IsInnerWindow>>,
    mut aim: ResMut<PaneAim>,
) {
    let primary = primary.single().ok();
    let rect = primary
        .filter(|_| panel.open && panel.pane().is_some())
        .map(|window| panel_viewport(window.size(), edges.get()));
    let pointer = if lines.is_some_and(|lines| lines.takes_pointer()) {
        Aim::Canvas
    } else {
        crate::camera::aim(
            primary.and_then(Window::cursor_position),
            rect,
            inner_windows
                .iter()
                .map(|(entity, window)| (entity, window.cursor_position().is_some())),
        )
    };
    let keys = inner_windows
        .iter()
        .find(|(_, window)| window.focused)
        .map_or(pointer, |(entity, _)| Aim::Window(entity));
    aim.set_if_neq(PaneAim { pointer, keys });
}

/// The pane `aim` names, the window it is drawn in, and where its drawing
/// is in that window, in logical pixels: the side panel's viewport in the
/// main window, `primary`, or the whole of an inner window. `None` for the
/// canvas, and for a pane or window that is not there.
fn aimed_pane(
    aim: Aim,
    primary: Option<(Entity, &Window)>,
    panel: &SidePanel,
    edges: Edges,
    registry: &InnerWindows,
    windows: &Query<&Window>,
) -> Option<(Entity, Entity, Rect)> {
    match aim {
        Aim::Canvas => None,
        Aim::Panel => {
            let (window, size) = primary.map(|(entity, window)| (entity, window.size()))?;
            Some((panel.pane()?, window, panel_viewport(size, edges)))
        }
        Aim::Window(window) => {
            let entry = registry.iter().find(|entry| entry.window == Some(window))?;
            let size = windows.get(window).ok()?.size();
            Some((entry.pane, window, Rect::from_corners(Vec2::ZERO, size)))
        }
    }
}

/// Works out which token of a pane the pointer is over, [`PaneHover`], as
/// a click there would pick it ([`pick`], a token's badge counted while it
/// is drawn): in the side panel's drawing, or in an inner window, which
/// takes no clicks but shows a badge on hover all the same.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn hover_panes(
    aim: Res<PaneAim>,
    panel: Res<SidePanel>,
    edges: CanvasEdges,
    registry: Res<InnerWindows>,
    primary: Query<(Entity, &Window), With<PrimaryWindow>>,
    windows: Query<&Window>,
    cameras: Query<(&PaneCamera, &Transform, &Projection)>,
    panes: Query<&Pane>,
    tokens: Query<(&TokenView, &Transform, &InPane, Has<CountShown>), Without<TokenOverflow>>,
    mut hover: ResMut<PaneHover>,
) {
    let over = (|| {
        let (root, window, rect) = aimed_pane(
            aim.pointer,
            primary.single().ok(),
            &panel,
            edges.get(),
            &registry,
            &windows,
        )?;
        let cursor = windows.get(window).ok()?.cursor_position()?;
        let Some((_, camera, Projection::Orthographic(ortho))) =
            cameras.iter().find(|(camera, _, _)| camera.0 == root)
        else {
            return None;
        };
        let pane = panes.get(root).ok()?;
        let world = screen_to_world(
            cursor - rect.min,
            rect.size(),
            camera.translation.truncate(),
            ortho.scale,
        );
        let picked = pick(
            pane.layout(),
            world - pane.origin(),
            tokens
                .iter()
                .filter(|(_, _, in_pane, _)| in_pane.0 == root)
                .map(|(view, at, _, counted)| {
                    (view.place, view.id, at.translation.truncate(), counted)
                }),
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        );
        match picked {
            Selection::Token { token, .. } => Some((root, token)),
            _ => None,
        }
    })();
    hover.set_if_neq(PaneHover(over));
}

/// A press in a pane that may become a drag.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PanePress {
    /// The pane's root.
    pane: Entity,
    /// The window the drag is in: the main one for the side panel.
    window: Entity,
    button: MouseButton,
    start: Vec2,
    last: Vec2,
    dragging: bool,
}

/// Pans and zooms the panes: the wheel (and, over the side panel, the
/// pinch) zooms the pane under the pointer about the pointer, a left or
/// middle drag pans it, each turning its fit off; `F` fits the pane the
/// keys are for, turning its fit back on. The limits are the canvas's:
/// [`ZOOM_RANGE`](crate::ZOOM_RANGE) times the pane's fitting scale either
/// way.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn pan_zoom_panes(
    mut wheel: MessageReader<MouseWheel>,
    mut pinch: MessageReader<PinchGesture>,
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    draft: Option<Res<SpeedDraft>>,
    legend: Option<Res<LegendDraft>>,
    aim: Res<PaneAim>,
    panel: Res<SidePanel>,
    edges: CanvasEdges,
    registry: Res<InnerWindows>,
    primary: Query<(Entity, &Window), With<PrimaryWindow>>,
    all_windows: Query<&Window>,
    mut cameras: Query<(&PaneCamera, &mut Transform, &mut Projection, &mut PaneView)>,
    mut press: Local<Option<PanePress>>,
) {
    let primary = primary.single().ok();
    let edges = edges.get();
    let place_of = |aim: Aim| aimed_pane(aim, primary, &panel, edges, &registry, &all_windows);
    // An `F` typed into the speed control's box is nobody's.
    if key_pressed(&keys, ControlButton::Fit)
        && !draft.is_some_and(|draft| draft.editing())
        && !legend.is_some_and(|draft| draft.editing())
        && let Some((pane, _, _)) = place_of(aim.keys)
    {
        for (camera, _, _, mut view) in &mut cameras {
            if camera.0 == pane {
                view.0.fit();
            }
        }
    }
    // The wheel, from the window the pointer is in.
    let target = place_of(aim.pointer);
    let mut factor = 1.0;
    for event in wheel.read() {
        if target.is_some_and(|(_, window, _)| window == event.window) {
            factor *= wheel_factor(event.unit, event.y);
        }
    }
    if aim.pointer == Aim::Panel {
        factor *= pinch.read().map(|p| (-p.0).exp()).product::<f32>();
    } else {
        pinch.clear();
    }
    if (factor - 1.0).abs() > 1e-6
        && let Some((pane, window, rect)) = target
        && let Some(cursor) = all_windows
            .get(window)
            .ok()
            .and_then(Window::cursor_position)
    {
        for (camera, mut transform, mut projection, mut view) in &mut cameras {
            let Projection::Orthographic(ortho) = &mut *projection else {
                continue;
            };
            if camera.0 != pane {
                continue;
            }
            let at = transform.translation.truncate();
            let (moved, scale) = zoom_pane(
                at,
                ortho.scale,
                cursor - rect.min,
                rect.size(),
                factor,
                view.0.scale_limits(),
            );
            ortho.scale = scale;
            transform.translation.x = moved.x;
            transform.translation.y = moved.y;
            view.0.auto_fit = false;
        }
    }
    // A drag, from the pane it began in.
    if press.is_none()
        && let Some((pane, window, _)) = target
    {
        for button in [MouseButton::Left, MouseButton::Middle] {
            if buttons.just_pressed(button)
                && let Some(at) = all_windows
                    .get(window)
                    .ok()
                    .and_then(Window::cursor_position)
            {
                *press = Some(PanePress {
                    pane,
                    window,
                    button,
                    start: at,
                    last: at,
                    dragging: false,
                });
                break;
            }
        }
    }
    let Some(mut held) = *press else {
        return;
    };
    let now = all_windows
        .get(held.window)
        .ok()
        .and_then(Window::cursor_position)
        .unwrap_or(held.last);
    if !held.dragging && now.distance(held.start) > CLICK_SLOP {
        held.dragging = true;
    }
    if held.dragging && now != held.last {
        for (camera, mut transform, projection, mut view) in &mut cameras {
            let Projection::Orthographic(ortho) = &*projection else {
                continue;
            };
            if camera.0 != held.pane {
                continue;
            }
            let moved = pan(
                transform.translation.truncate(),
                ortho.scale,
                now - held.last,
            );
            transform.translation.x = moved.x;
            transform.translation.y = moved.y;
            view.0.auto_fit = false;
        }
    }
    held.last = now;
    *press = if buttons.just_released(held.button) || !buttons.pressed(held.button) {
        None
    } else {
        Some(held)
    };
}

/// A left press and release in the side panel's drawing that moved less
/// than [`CLICK_SLOP`] is a click in its pane, sent as a [`PaneClick`] in
/// the pane's own coordinates. A press on the line at the panel's edge is
/// the line's ([`PaneAim`]).
#[allow(clippy::too_many_arguments)]
pub(crate) fn click_side_panel(
    buttons: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    panel: Res<SidePanel>,
    edges: CanvasEdges,
    aim: Res<PaneAim>,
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
    let rect = panel_viewport(window.size(), edges.get());
    if buttons.just_pressed(MouseButton::Left) && rect.contains(cursor) && aim.pointer == Aim::Panel
    {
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
