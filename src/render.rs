//! The drawing half: meshes, sprites, text and gizmos hung on the view
//! entities the mirror spawned, and a camera that frames them.
//!
//! Everything here needs `DefaultPlugins`. Places are filled circles with an
//! outline, transitions are boxes coloured by [`TransitionState`], tokens are
//! small circles packed inside their place (one that holds nets has a thin
//! ring round it, and while it is hovered or selected a badge at its corner
//! with the number of tokens inside; one the token filter hides is not
//! drawn, and its place's count reads `matching / count`), and arcs are
//! arrows, straight for forward arcs and curved for the back-arcs the
//! layout set aside, whose head, line and tail each say one thing of what
//! the arc declares ([`crate::arcs`]). A place that holds nets has a cell,
//! drawn as a port in a box is and named beside it where the layout leaves
//! room, for each place of its nets a reach names,
//! and each reach entry an arrow into its cell for what the transition
//! function puts and one out of it for what the function removes
//! ([`ReachCellView`], [`ReachArrow`]). A place's outline is solid, dotted
//! for a port of its own net, dashed for another place of a net declared
//! exposed ([`PlaceLine`]); a group's frame is dotted. Every colour comes
//! from the [`Theme`]'s palette.
//!
//! Arcs are drawn under the nodes and their labels. Bevy draws 2D gizmos
//! after everything else a camera draws, so the arcs are [`ArcGizmos`] on
//! their own render layer, [`ARC_LAYER`], seen only by an [`ArcCamera`]:
//! a child of the view's camera that renders just before it, with the same
//! projection. The view's camera then draws on top without clearing, and
//! the node fills and labels are slightly see-through, so an arc passing
//! under a node still shows faintly. The camera is
//! framed, panned and zoomed by [`CameraPlugin`], the inspector panel
//! is [`InspectorPlugin`], and the lines that set its width and the side
//! panel's are [`DividerPlugin`].

use std::collections::{HashMap, HashSet};

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraUpdateSystems, ClearColorConfig, RenderTarget};
use bevy::gizmos::gizmos::GizmoBuffer;
use bevy::mesh::{ConvexPolygonMeshBuilder, Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::sprite::Anchor;
use petritype::style::Fill;
use petritype::{Batch, PlaceId, TokenId};
use petritype_layout::{Direction, GroupBox, Layout, PlaceKind, Point, PortCircle, TOKENS_DRAWN};

use crate::abandoned::{Abandoned, Within};
use crate::arcs::{self, arc_colour, draw_arc, mark_visuals};
use crate::camera::CameraPlugin;
use crate::controls;
use crate::convert::ToBevy;
use crate::dividers::DividerPlugin;
use crate::filter::{HiddenTokens, binding_label, count_label, count_text, guard_line, with_held};
use crate::filter_bar::FilterBarPlugin;
use crate::groups::{group_count, history_group_count};
use crate::history_view::{self, HiddenForHistory, HistoryDisc, InFlightDisc, Motion};
use crate::inner_nets::InnerNets;
use crate::inner_views::{Hovered, SidePanel};
use crate::inspector::InspectorPlugin;
use crate::legend::{self, LegendPlugin};
use crate::mirror::{LayoutRes, MirrorSystems};
use crate::pane::{OuterFlash, Pane};
use crate::pane_render::{PANE_ARC_LAYER, PaneCamera, PaneHover, PaneRenderPlugin};
use crate::reader::{
    BindingSummary, Epoch, GuardSummary, HeldInPlace, HeldTally, NetReader, NetView,
    PrioritySummary, TransitionSummary,
};
use crate::route::{self, Shape};
use crate::selection::{BADGE_OUTLINE, Selection, badge_disc};
use crate::theme::{NODE_ALPHA, Paint, Palette, Theme, ThemePlugin};
use crate::thumbnail::{Drawing, DrawingSource, ThumbnailSystems, drawing_palette};
use crate::view::{
    ArcView, CountShown, Departing, Entering, FilteredOut, GhostView, GroupFlash, GroupView,
    HeldMark, InPane, NetCaption, PlaceLine, PlaceState, PlaceView, ReachArrow, ReachCellView,
    SubnetFlash, TokenFill, TokenOverflow, TokenView, TransitionState, TransitionView, Tween,
    ViewIndex,
};

/// How much of a place's fill alpha its ghosts keep.
const GHOST_FILL: f32 = 0.45;
/// How much of an arc's alpha an arc that crosses a group's frame keeps.
pub(crate) const CROSS_GROUP_ALPHA: f32 = 0.45;
/// How wide a ghost's outline is, in pixels: half a place outline's, the
/// gizmos' default two, so that a ghost stays quiet beside the place it
/// stands for.
const GHOST_LINE_WIDTH: f32 = 1.0;
/// How many straight segments a circle's outline is drawn with.
const OUTLINE_SEGMENTS: u32 = 64;
/// How long one dash is, and the gap after it, in world units: an arc's
/// with a filter, and the outline of a place of a net declared exposed.
pub(crate) const DASH: f32 = 7.0;
/// How long one dot is, in world units: short enough beside a [`DASH`] to
/// read as a dot. The line of an arc whose tokens stay, a port's outline
/// and a group's frame.
pub(crate) const DOT: f32 = 2.0;
/// The gap after a dot, and after the dash of a read with a filter, in world units:
/// twice the dot, so that the gaps show as clearly as the dots.
pub(crate) const DOT_GAP: f32 = 4.0;
/// The radius of the rounded corners of a group's frame.
const FRAME_CORNER: f32 = 14.0;
/// How wide the ring round a token that holds nets is, in world units: at
/// the transit city's fit, about 1.6 world units a pixel, a little over a
/// pixel, and two and a half on a display of two pixels a point. Its outer
/// edge is at [`token_room`], half a unit past the token's, so the rest
/// lies over the token's own rim.
const RING_WIDTH: f32 = 2.0;
/// How far above its token the ring is drawn, so that it covers the
/// token's rim and stays under the token's badge.
const RING_Z: f32 = 0.05;
/// How far above its token the badge is drawn: above the token's
/// neighbours in the place too, since it is one token's and passing.
const BADGE_Z: f32 = 0.5;
/// The badge's font size, in world units, for one or two digits: about 8
/// pixels tall at the transit city's fit, as large as the transitions'
/// names.
const BADGE_FONT: f32 = 13.0;
/// The badge's font size for three characters (`99+`), which then still
/// fit the disc.
const BADGE_FONT_SMALL: f32 = 9.5;
/// The font size of a transition's name.
const TRANSITION_NAME_FONT: f32 = 14.0;
/// The font size of a ghost's name and of a cell's, the size the layout
/// leaves a cell's name room for
/// ([`ReachCell::label`](petritype_layout::ReachCell::label)).
const SMALL_NAME_FONT: f32 = 10.0;
/// How far the plate behind a cell's name reaches past the room the layout
/// leaves for the name, on each side ([`NamePlate`]): past the drawn text,
/// which the layout's estimate of its width matches, and well short of the
/// cell, whose circle is 4 off that room.
const NAME_PLATE_MARGIN: f32 = 1.5;
/// How far in front of its cell the plate behind its name is drawn: in
/// front of the arcs' marks and the place's and the cell's fills, behind
/// the name, 1 in front of the cell, and every token, a token in flight
/// included ([`TOKEN_Z`](crate::mirror::TOKEN_Z)). The arcs' lines are
/// drawn by a camera of their own before the nodes, so the plate is in
/// front of them at any depth.
const NAME_PLATE_Z: f32 = 0.5;
/// The font size of each row of a transition's box under its name, its
/// auto-concurrency, its per thread, its priority and its guard: a little
/// smaller than the name, which they qualify. A net's caption is drawn at
/// it too.
const ROW_FONT: f32 = 12.0;
/// How far above the bottom of the framed drawing
/// ([`framed_bounds`](crate::camera::framed_bounds)) a net's caption is
/// centred: half the margin the camera frames the drawing with, so that the
/// line sits in it, under the drawing and inside what the camera fits.
pub(crate) const CAPTION_DROP: f32 = 15.0;
/// The room left between a row under the name and each side of its box.
const ROW_MARGIN: f32 = 8.0;
/// The room left above the name and below the last row, in a box of more
/// than one row.
const ROW_PAD: f32 = 4.0;
/// What stands for the multiplication sign in a transition's
/// auto-concurrency row, `x3`: the bundled font has no `×` (DESIGN §3.18).
pub(crate) const TIMES: char = 'x';

/// Six tenths of `size`: half a line of text of that size, and the width
/// of a character of the bundled monospace font, its advance. Worked out
/// as three fifths, so that a whole result comes out whole.
const fn six_tenths(size: f32) -> f32 {
    size * 3.0 / 5.0
}

/// The render layer the arcs are drawn on. Keep it free of anything else:
/// only an [`ArcCamera`] sees it.
pub const ARC_LAYER: usize = 31;

/// The gizmos the arcs are drawn with, on [`ARC_LAYER`].
#[derive(Debug, Default, Reflect, GizmoConfigGroup)]
pub struct ArcGizmos;

/// The camera that draws the arcs: a child of a `Camera2d` that draws the
/// rest of the net, rendering just before it with the same projection.
/// Filter it out (`Without<ArcCamera>`) of a query that moves or reads
/// "the" 2D camera; it follows its parent by itself.
#[derive(Component, Debug)]
pub struct ArcCamera;

/// The view's own 2D camera, never its [`ArcCamera`] nor a pane's
/// camera.
pub(crate) type ViewCameraFilter = (With<Camera2d>, Without<ArcCamera>, Without<PaneCamera>);

/// On a `Camera2d` that has its [`ArcCamera`].
#[derive(Component, Debug)]
struct HasArcCamera;

/// The meshes and materials every view entity shares. Recolouring one of
/// these materials recolours every entity using it, which is what makes a
/// theme change cheap.
#[derive(Resource, Debug)]
pub(crate) struct ViewAssets {
    place_mesh: Handle<Mesh>,
    /// A port's circle, inside its subnet place's box (DESIGN §3.12).
    port_mesh: Handle<Mesh>,
    token_mesh: Handle<Mesh>,
    ghost_mesh: Handle<Mesh>,
    ghost_idle: Handle<ColorMaterial>,
    ghost_input: Handle<ColorMaterial>,
    ghost_output: Handle<ColorMaterial>,
    place_idle: Handle<ColorMaterial>,
    place_input: Handle<ColorMaterial>,
    place_output: Handle<ColorMaterial>,
    token: Handle<ColorMaterial>,
    /// The ring round a token that holds nets ([`nets_ring`]), and its
    /// colour, [`Palette::nets_ring`].
    nets_ring_mesh: Handle<Mesh>,
    nets_ring: Handle<ColorMaterial>,
    /// The badge's disc, in [`Palette::badge`], and the outline behind it,
    /// in [`Palette::badge_text`].
    badge_mesh: Handle<Mesh>,
    badge_outline_mesh: Handle<Mesh>,
    badge: Handle<ColorMaterial>,
    badge_outline: Handle<ColorMaterial>,
    /// The outline behind a coloured token, in the theme's token colour.
    token_outline_mesh: Handle<Mesh>,
    /// A square of side 1, scaled to the plate behind each cell's name
    /// ([`NamePlate`]).
    plate_mesh: Handle<Mesh>,
    /// One material per token colour met, by its sRGB bytes: shared by
    /// every token of that colour, and never repainted by the theme.
    token_fills: HashMap<[u8; 4], Handle<ColorMaterial>>,
    /// One material per colour a place is tinted with (`Fill::Token`,
    /// DESIGN §3.11), by its sRGB bytes, at the place fill's opacity:
    /// shared, and never repainted by the theme.
    place_fills: HashMap<[u8; 4], Handle<ColorMaterial>>,
    /// An arc's filled arrowhead, its tip at the origin pointing along x:
    /// made when first drawn (DESIGN §3.10).
    arrow_mesh: Option<Handle<Mesh>>,
    /// A tail's filled square or least's box, by its width's bits.
    tail_meshes: HashMap<u32, Handle<Mesh>>,
    /// The outline of each hollow mark, made when first drawn.
    hollow_meshes: HashMap<arcs::HollowMark, Handle<Mesh>>,
    /// One material per colour an arc's filled marks are drawn in, by its
    /// sRGB bytes: a theme change moves each mark to its new colour's.
    mark_fills: HashMap<[u8; 4], Handle<ColorMaterial>>,
}

impl ViewAssets {
    /// The meshes for `layout`'s sizes and the materials in `palette`'s
    /// colours.
    fn new(
        meshes: &mut Assets<Mesh>,
        materials: &mut Assets<ColorMaterial>,
        layout: &Layout,
        palette: &Palette,
    ) -> Self {
        let mut material = |colour: Color| materials.add(ColorMaterial::from_color(colour));
        let (_, badge) = badge_disc(layout);
        ViewAssets {
            place_mesh: meshes.add(Circle::new(layout.place_radius)),
            port_mesh: meshes.add(Circle::new(layout.port_radius)),
            token_mesh: meshes.add(Circle::new(layout.token_radius)),
            ghost_mesh: meshes.add(Circle::new(layout.ghost_radius)),
            ghost_idle: material(ghost_fill(palette.place_fill)),
            ghost_input: material(ghost_fill(palette.place_input)),
            ghost_output: material(ghost_fill(palette.place_output)),
            place_idle: material(palette.place_fill),
            place_input: material(palette.place_input),
            place_output: material(palette.place_output),
            token: material(palette.token),
            nets_ring_mesh: meshes.add(nets_ring(layout)),
            nets_ring: material(palette.nets_ring()),
            badge_mesh: meshes.add(Circle::new(badge)),
            badge_outline_mesh: meshes.add(Circle::new(badge + BADGE_OUTLINE)),
            badge: material(palette.badge()),
            badge_outline: material(palette.badge_text()),
            token_outline_mesh: meshes.add(Circle::new(layout.token_radius + OUTLINE_WIDTH)),
            plate_mesh: meshes.add(Rectangle::new(1.0, 1.0)),
            token_fills: HashMap::new(),
            place_fills: HashMap::new(),
            arrow_mesh: None,
            tail_meshes: HashMap::new(),
            hollow_meshes: HashMap::new(),
            mark_fills: HashMap::new(),
        }
    }

    /// Every handle the default one, for a test that draws nothing.
    #[cfg(test)]
    fn blank() -> Self {
        ViewAssets {
            place_mesh: Handle::default(),
            port_mesh: Handle::default(),
            token_mesh: Handle::default(),
            ghost_mesh: Handle::default(),
            ghost_idle: Handle::default(),
            ghost_input: Handle::default(),
            ghost_output: Handle::default(),
            place_idle: Handle::default(),
            place_input: Handle::default(),
            place_output: Handle::default(),
            token: Handle::default(),
            nets_ring_mesh: Handle::default(),
            nets_ring: Handle::default(),
            badge_mesh: Handle::default(),
            badge_outline_mesh: Handle::default(),
            badge: Handle::default(),
            badge_outline: Handle::default(),
            token_outline_mesh: Handle::default(),
            plate_mesh: Handle::default(),
            token_fills: HashMap::new(),
            place_fills: HashMap::new(),
            arrow_mesh: None,
            tail_meshes: HashMap::new(),
            hollow_meshes: HashMap::new(),
            mark_fills: HashMap::new(),
        }
    }

    pub(crate) fn place_material(&self, state: PlaceState) -> Handle<ColorMaterial> {
        match state {
            PlaceState::Idle => self.place_idle.clone(),
            PlaceState::InputSelected => self.place_input.clone(),
            PlaceState::OutputSelected => self.place_output.clone(),
        }
    }
}

impl ViewAssets {
    /// The material a token is drawn with: its own fill's, made the first
    /// time that colour is met, or the theme's.
    fn token_material(
        &mut self,
        colour: Option<&TokenFill>,
        materials: &mut Assets<ColorMaterial>,
    ) -> Handle<ColorMaterial> {
        let Some(TokenFill(colour)) = colour else {
            return self.token.clone();
        };
        self.token_fills
            .entry(colour.to_srgba().to_u8_array())
            .or_insert_with(|| materials.add(ColorMaterial::from_color(*colour)))
            .clone()
    }
}

impl ViewAssets {
    /// The material a place tinted with its token's fill, `colour`, is filled
    /// with, as see-through as the theme's place fill: made the first time
    /// that colour is met.
    fn place_fill(
        &mut self,
        colour: Color,
        materials: &mut Assets<ColorMaterial>,
    ) -> Handle<ColorMaterial> {
        let colour = colour.with_alpha(f32::from(NODE_ALPHA) / 255.0);
        self.place_fills
            .entry(colour.to_srgba().to_u8_array())
            .or_insert_with(|| materials.add(ColorMaterial::from_color(colour)))
            .clone()
    }
}

impl ViewAssets {
    /// The material an arc's filled marks of `colour` are drawn with: made
    /// the first time that colour is met.
    pub(crate) fn mark_material(
        &mut self,
        colour: Color,
        materials: &mut Assets<ColorMaterial>,
    ) -> Handle<ColorMaterial> {
        self.mark_fills
            .entry(colour.to_srgba().to_u8_array())
            .or_insert_with(|| materials.add(ColorMaterial::from_color(colour)))
            .clone()
    }

    /// An arc's filled arrowhead ([`arcs::ARROW_LENGTH`] long, its tip at
    /// the origin, pointing along x).
    pub(crate) fn arrow_mesh(&mut self, meshes: &mut Assets<Mesh>) -> Handle<Mesh> {
        self.arrow_mesh
            .get_or_insert_with(|| {
                let (length, half) = (arcs::ARROW_LENGTH, arcs::ARROW_HALF_WIDTH);
                meshes.add(Triangle2d::new(
                    Vec2::ZERO,
                    Vec2::new(-length, half),
                    Vec2::new(-length, -half),
                ))
            })
            .clone()
    }

    /// A tail's filled square or least's box, `width` wide and
    /// [`arcs::TAIL_BOX`] tall, its corners rounded.
    pub(crate) fn tail_mesh(&mut self, width: f32, meshes: &mut Assets<Mesh>) -> Handle<Mesh> {
        self.tail_meshes
            .entry(width.to_bits())
            .or_insert_with(|| {
                meshes.add(rounded_box_mesh(
                    Vec2::new(width, arcs::TAIL_BOX),
                    arcs::TAIL_CORNER,
                ))
            })
            .clone()
    }

    /// The outline of a hollow mark, the band between its edge and its
    /// inside's ([`arcs::HollowMark::outlines`]).
    pub(crate) fn hollow_mesh(
        &mut self,
        mark: arcs::HollowMark,
        meshes: &mut Assets<Mesh>,
    ) -> Handle<Mesh> {
        self.hollow_meshes
            .entry(mark)
            .or_insert_with(|| {
                let (outer, inner) = mark.outlines();
                meshes.add(band_mesh(&outer, &inner))
            })
            .clone()
    }
}

impl ViewAssets {
    fn ghost_material(&self, state: PlaceState) -> Handle<ColorMaterial> {
        match state {
            PlaceState::Idle => self.ghost_idle.clone(),
            PlaceState::InputSelected => self.ghost_input.clone(),
            PlaceState::OutputSelected => self.ghost_output.clone(),
        }
    }
}

/// A place's fill, fainter, for its ghosts.
fn ghost_fill(colour: Color) -> Color {
    colour.with_alpha(colour.alpha() * GHOST_FILL)
}

/// The text beside a place showing how many tokens it holds.
#[derive(Component, Debug)]
pub(crate) struct PlaceCountText;

/// The ring round a token that holds nets, so that it reads as one that
/// opens: a child of the token entity, so it moves and hides with it.
#[derive(Component, Debug)]
struct NetsRing;

/// The badge on a token that holds nets while it is hovered or selected: a
/// disc at its corner with the number of tokens its nets hold, a child of
/// the token entity, so it moves and hides with it.
#[derive(Component, Debug)]
struct TokenBadge;

/// The count on a [`TokenBadge`].
#[derive(Component, Debug)]
struct BadgeText;

/// The ring behind a token drawn in its own fill: the theme's token
/// colour, a little larger, so that the token reads on either theme
/// whatever its colour (DESIGN §10).
#[derive(Component, Debug)]
struct TokenOutline;

/// How much wider than a token its outline ring is, in world units.
const OUTLINE_WIDTH: f32 = 1.5;

/// Draws whatever [`MirrorPlugin`](crate::MirrorPlugin) has mirrored, and
/// adds the control bar, the hover tooltip, the inspector panel, the mouse
/// and the keyboard.
///
/// Needs `DefaultPlugins`. It provides its own `Camera2d` unless the app
/// already has one, and frames the net in it whenever the layout, the
/// window size or the inspector changes, until the user pans or zooms.
/// Includes [`ThemePlugin`] and [`CameraPlugin`].
#[derive(Debug, Default, Clone, Copy)]
pub struct RenderPlugin;

impl Plugin for RenderPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<ThemePlugin>() {
            app.add_plugins(ThemePlugin);
        }
        if !app.is_plugin_added::<CameraPlugin>() {
            app.add_plugins(CameraPlugin);
        }
        app.add_plugins((
            InspectorPlugin,
            FilterBarPlugin,
            PaneRenderPlugin,
            DividerPlugin,
            LegendPlugin,
        ));
        app.init_gizmo_group::<ArcGizmos>()
            .init_gizmo_group::<GhostGizmos>();
        app.add_systems(
            Update,
            ring_history_discs
                .after(attach_token_visuals)
                .after(history_view::follow_tokens),
        );
        app.add_systems(
            Update,
            (attach_arc_marks, arcs::repaint_arc_marks)
                .chain()
                .after(MirrorSystems::Refresh),
        );
        app.add_systems(
            Update,
            (
                draw_abandoned,
                draw_waiting,
                draw_reserved,
                (light_holders.after(controls::hover), draw_held_marks).chain(),
                count_holders,
                mark_not_returned.after(attach_transition_visuals),
                mark_due
                    .after(attach_transition_visuals)
                    .after(mark_not_returned),
            )
                .after(MirrorSystems::Refresh)
                .after(history_view::follow_tokens),
        );
        app.add_systems(Startup, setup_render)
            .add_systems(
                PostUpdate,
                (attach_arc_cameras, follow_arc_cameras)
                    .chain()
                    .before(CameraUpdateSystems),
            )
            .add_systems(
                Update,
                (
                    attach_place_visuals,
                    attach_transition_visuals,
                    attach_token_visuals,
                    restyle_token_fills.after(attach_token_visuals),
                    fade_history_discs
                        .after(attach_token_visuals)
                        .after(restyle_token_fills),
                    (attach_group_visuals, attach_caption_visuals),
                    (
                        attach_ghost_visuals,
                        attach_cell_visuals,
                        repaint_name_plates.after(attach_cell_visuals),
                    ),
                    restyle_places,
                    restyle_group_boxes.after(attach_group_visuals),
                    restyle_ghosts,
                    restyle_transitions,
                    recolour_materials,
                    // After the mesh, whose `Visibility` comes with it, so a
                    // token is judged in the frame it is first drawn.
                    token_visibility.after(attach_token_visuals),
                    update_place_counts,
                    update_group_counts.after(attach_group_visuals),
                    // After the token's mesh, so the ring and the badge are
                    // drawn with it; the badge after the hovers, so that it
                    // follows the pointer in the frame it moves.
                    ring_tokens.after(attach_token_visuals),
                    show_badges
                        .after(attach_token_visuals)
                        .after(controls::hover)
                        .after(crate::pane_render::hover_panes),
                    draw_arcs,
                    draw_outer_flashes,
                    legend::draw_lit_node,
                )
                    .after(MirrorSystems::Refresh)
                    // The places and transitions take the frame's levels
                    // under Activate or from the history's fold, and the
                    // tokens the history hides and its discs are known.
                    .after(ThumbnailSystems)
                    .after(history_view::follow_tokens),
            );
        controls::build(app);
        history_view::build(app);
    }
}

/// Creates the shared assets, and the camera if nothing else has.
fn setup_render(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    cameras: Query<(), With<Camera2d>>,
    mut gizmo_store: ResMut<GizmoConfigStore>,
) {
    let (arc_gizmos, _) = gizmo_store.config_mut::<ArcGizmos>();
    arc_gizmos.render_layers = RenderLayers::layer(ARC_LAYER);
    let (ghost_gizmos, _) = gizmo_store.config_mut::<GhostGizmos>();
    ghost_gizmos.line.width = GHOST_LINE_WIDTH;
    let palette = theme.palette();
    commands.insert_resource(ViewAssets::new(
        &mut meshes,
        &mut materials,
        &layout,
        &palette,
    ));
    if cameras.is_empty() {
        // The UI is the canvas camera's: a pane's camera, drawn after it in
        // the panel's viewport, must not take it over.
        commands.spawn((Camera2d, IsDefaultUiCamera, Name::new("petritype camera")));
    }
}

/// Gives every `Camera2d` an [`ArcCamera`] child that renders the arcs
/// just before it, and stops the camera clearing what that child drew.
#[allow(clippy::type_complexity)]
fn attach_arc_cameras(
    mut commands: Commands,
    mut cameras: Query<
        (Entity, &mut Camera, Option<&RenderTarget>, Has<PaneCamera>),
        (With<Camera2d>, Without<ArcCamera>, Without<HasArcCamera>),
    >,
) {
    for (entity, mut camera, target, pane) in &mut cameras {
        let arc_camera = Camera {
            order: camera.order - 1,
            clear_color: camera.clear_color,
            viewport: camera.viewport.clone(),
            is_active: camera.is_active,
            ..default()
        };
        camera.clear_color = ClearColorConfig::None;
        // A pane's arcs are on a layer of their own.
        let layer = if pane { PANE_ARC_LAYER } else { ARC_LAYER };
        let mut child = commands.spawn((
            Camera2d,
            arc_camera,
            RenderLayers::layer(layer),
            ArcCamera,
            Transform::IDENTITY,
            ChildOf(entity),
            Name::new("petritype arc camera"),
        ));
        if let Some(target) = target {
            child.insert(target.clone());
        }
        commands.entity(entity).insert(HasArcCamera);
    }
}

/// Keeps each [`ArcCamera`]'s projection, viewport and activity equal to
/// its parent's; the transform follows by itself, as a child's does.
#[allow(clippy::type_complexity)]
fn follow_arc_cameras(
    parents: Query<(Ref<Camera>, Ref<Projection>), Without<ArcCamera>>,
    mut arc_cameras: Query<(&ChildOf, Ref<ArcCamera>, &mut Camera, &mut Projection)>,
) {
    for (parent, marker, mut camera, mut projection) in &mut arc_cameras {
        let Ok((parent_camera, parent_projection)) = parents.get(parent.parent()) else {
            continue;
        };
        if marker.is_added() || parent_projection.is_changed() {
            *projection = (*parent_projection).clone();
        }
        if marker.is_added() || parent_camera.is_changed() {
            camera.viewport = parent_camera.viewport.clone();
            camera.is_active = parent_camera.is_active;
        }
    }
}

/// A filled circle, with the place's name and token count beside it: to
/// the left in a top-down layout, where nothing else is, and above and
/// below in a left-right one. A subnet place is its box, and a port of one
/// its circle in the box (DESIGN §3.12).
#[allow(clippy::type_complexity)]
fn attach_place_visuals(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    mut meshes: ResMut<Assets<Mesh>>,
    net: NetReader,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    places: Query<(Entity, &PlaceView), (Added<PlaceView>, Without<InPane>)>,
) {
    let net = net.view();
    let label = theme.palette().label;
    for (entity, view) in &places {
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
            &layout,
            label,
            entity,
            (view, kind),
            name,
            count,
        );
    }
}

/// What the count beside a place says (DESIGN §3.12): for a subnet place,
/// the tokens inside its subnet, `3 tokens`; for a port in its box, the
/// bare number the room beside its circle holds, `3`, or under a token
/// filter `1/3`; for every other place, its count as
/// [`count_label`] gives it. A port's and a place's count the tokens drawn
/// there and say how many a firing holds, `2 (1 held)` (DESIGN §3.19),
/// as `held` gives them.
pub(crate) fn place_count(
    hidden: &HiddenTokens,
    net: &NetView,
    place: PlaceId,
    held: HeldInPlace,
) -> String {
    let Some(summary) = net.place(place) else {
        return count_label(hidden, net, place, held);
    };
    let drawn = net.count(place) + held.reserved;
    match summary.kind {
        PlaceKind::Subnet => count_text(net.subnet(place).map_or(0, |subnet| subnet.count)),
        PlaceKind::Port(_) if hidden.is_active() => {
            with_held(format!("{}/{drawn}", hidden.matching(net, place)), held)
        }
        PlaceKind::Port(_) => with_held(drawn.to_string(), held),
        PlaceKind::Ordinary => count_label(hidden, net, place, held),
    }
}

/// The circle a port is drawn as in its subnet place's box, or `None` for
/// any other place, and for a port whose box the layout did not draw (a
/// part of the net without it), which is drawn as a place.
pub(crate) fn port_circle(layout: &Layout, place: PlaceId, kind: PlaceKind) -> Option<&PortCircle> {
    let PlaceKind::Port(subnet) = kind else {
        return None;
    };
    layout
        .subnet_box(subnet)?
        .ports
        .iter()
        .find(|circle| circle.place == place)
}

/// A filled box with rounded corners, `size` across and its corners of
/// radius `corner`: a subnet place's box. Convex, so a fan from its first
/// corner fills it.
pub(crate) fn rounded_box_mesh(size: Vec2, corner: f32) -> Mesh {
    ConvexPolygonMeshBuilder {
        vertices: rounded_outline(size, corner),
    }
    .build()
}

/// The band between two closed outlines of as many points each, `outer`
/// and `inner` inside it, the k-th point of one facing the k-th of the
/// other: two triangles to each side of `outer`.
pub(crate) fn band_mesh(outer: &[Vec2], inner: &[Vec2]) -> Mesh {
    debug_assert_eq!(outer.len(), inner.len(), "two outlines of as many points");
    let n = outer.len().min(inner.len());
    let positions: Vec<[f32; 3]> = outer[..n]
        .iter()
        .chain(&inner[..n])
        .map(|point| [point.x, point.y, 0.0])
        .collect();
    let count = n as u32;
    let indices: Vec<u32> = (0..count)
        .flat_map(|k| {
            let next = (k + 1) % count;
            [k, next, count + k, count + k, next, count + next]
        })
        .collect();
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 2 * n])
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0, 0.0]; 2 * n])
    .with_inserted_indices(Indices::U32(indices))
}

/// The outline of a box of `size` centred on the origin, with corners
/// rounded to `corner` (no more than half its shorter side), as points
/// counter-clockwise from the top of its right side: each corner's arc
/// from where the side before it ends. The last point is not the first
/// again.
pub(crate) fn rounded_outline(size: Vec2, corner: f32) -> Vec<Vec2> {
    const STEPS: usize = 8;
    let half = size / 2.0;
    let r = corner.clamp(0.0, half.x.min(half.y));
    let quarter = std::f32::consts::FRAC_PI_2;
    let corners = [
        (Vec2::new(half.x - r, half.y - r), 0.0),
        (Vec2::new(r - half.x, half.y - r), quarter),
        (Vec2::new(r - half.x, r - half.y), 2.0 * quarter),
        (Vec2::new(half.x - r, r - half.y), 3.0 * quarter),
    ];
    corners
        .into_iter()
        .flat_map(|(centre, from)| {
            (0..=STEPS).map(move |k| {
                centre + Vec2::from_angle(from + quarter * k as f32 / STEPS as f32) * r
            })
        })
        .collect()
}

/// Draws the outline of a box of `size` centred on `centre`, its corners
/// rounded to `corner`, dotted all the way round ([`Line::Dotted`]): a
/// group's frame, or a closed group's box (DESIGN §3.13), as the
/// libraries' Graphviz drawings draw a group, and never solid like a
/// subnet place's box.
pub(crate) fn dotted_rounded_rect<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    centre: Vec2,
    size: Vec2,
    corner: f32,
    colour: Color,
) {
    let mut points: Vec<Vec2> = rounded_outline(size, corner)
        .into_iter()
        .map(|point| centre + point)
        .collect();
    if let Some(&first) = points.first() {
        points.push(first);
    }
    broken_round(gizmos, &points, DOTTED, colour);
}

/// A place's circle, its name and its count text, on `entity`: for a
/// subnet place its box, with its title and the count inside within it,
/// and for a port in a box its circle with its count beside it, toward the
/// middle of the box (DESIGN §3.12). A port has no name drawn: the box has
/// no room for one, and the tooltip names it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_visuals(
    commands: &mut Commands,
    assets: &ViewAssets,
    meshes: &mut Assets<Mesh>,
    layout: &Layout,
    label: Color,
    entity: Entity,
    (view, kind): (&PlaceView, PlaceKind),
    name: String,
    count: String,
) {
    if let (PlaceKind::Subnet, Some(drawn)) = (kind, layout.subnet_box(view.id)) {
        let centre = drawn.centre.to_bevy();
        let mesh = meshes.add(rounded_box_mesh(drawn.size.to_bevy(), drawn.corner_radius));
        commands.entity(entity).insert((
            Mesh2d(mesh),
            MeshMaterial2d(assets.place_material(view.state)),
        ));
        commands.spawn((
            Text2d::new(name),
            TextFont::from_font_size(15.0),
            TextColor(label),
            Paint::Label,
            Anchor::CENTER,
            Transform::from_translation((drawn.title.center().to_bevy() - centre).extend(1.0)),
            ChildOf(entity),
            Name::new("subnet place title"),
        ));
        commands.spawn((
            PlaceCountText,
            Text2d::new(count),
            TextFont::from_font_size(12.0),
            TextColor(label),
            Paint::Label,
            Anchor::CENTER,
            Transform::from_translation((drawn.count.center().to_bevy() - centre).extend(1.0)),
            ChildOf(entity),
            Name::new("subnet place count"),
        ));
        return;
    }
    let circle = port_circle(layout, view.id, kind).cloned();
    if let Some(circle) = circle {
        // In front of its box, which is at the same z.
        commands.entity(entity).insert((
            Mesh2d(assets.port_mesh.clone()),
            MeshMaterial2d(assets.place_material(view.state)),
        ));
        commands.spawn((
            PlaceCountText,
            Text2d::new(count),
            TextFont::from_font_size(10.0),
            TextColor(label),
            Paint::Label,
            Anchor::CENTER,
            Transform::from_translation(
                (circle.count.center().to_bevy() - circle.centre.to_bevy()).extend(1.0),
            ),
            ChildOf(entity),
            Name::new("port count"),
        ));
        return;
    }
    let r = layout.place_radius;
    let (name_at, count_at, anchor) = match layout.direction {
        Direction::TopDown => (
            Vec2::new(-r - 10.0, 9.0),
            Vec2::new(-r - 10.0, -9.0),
            Anchor::CENTER_RIGHT,
        ),
        Direction::LeftRight => (
            Vec2::new(0.0, r + 14.0),
            Vec2::new(0.0, -r - 12.0),
            Anchor::CENTER,
        ),
    };
    commands.entity(entity).insert((
        Mesh2d(assets.place_mesh.clone()),
        MeshMaterial2d(assets.place_material(view.state)),
    ));
    commands.spawn((
        Text2d::new(name),
        TextFont::from_font_size(15.0),
        TextColor(label),
        Paint::Label,
        anchor,
        Transform::from_translation(name_at.extend(1.0)),
        ChildOf(entity),
        Name::new("place name"),
    ));
    commands.spawn((
        PlaceCountText,
        Text2d::new(count),
        TextFont::from_font_size(12.0),
        TextColor(label),
        Paint::Label,
        anchor,
        Transform::from_translation(count_at.extend(1.0)),
        ChildOf(entity),
        Name::new("place count"),
    ));
}

/// A small faint circle with the place's name, for every ghost.
fn attach_ghost_visuals(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    net: NetReader,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    ghosts: Query<(Entity, &GhostView), Added<GhostView>>,
) {
    let net = net.view();
    let label = theme.palette().label;
    for (entity, view) in &ghosts {
        let name = net.place(view.place).map(|p| p.name).unwrap_or_default();
        // The name goes beyond the ghost, away from its transition; beside
        // a left-right layout's stacked ghosts, above.
        let (offset, anchor) = match (layout.direction, view.side) {
            (Direction::TopDown, crate::GhostSide::Output) => (
                Vec2::new(0.0, -layout.ghost_radius - 2.0),
                Anchor::TOP_CENTER,
            ),
            _ => (
                Vec2::new(0.0, layout.ghost_radius + 2.0),
                Anchor::BOTTOM_CENTER,
            ),
        };
        commands.entity(entity).insert((
            Mesh2d(assets.ghost_mesh.clone()),
            MeshMaterial2d(assets.ghost_material(view.state)),
        ));
        commands.spawn((
            Text2d::new(name),
            TextFont::from_font_size(SMALL_NAME_FONT),
            TextColor(label),
            Paint::Label,
            anchor,
            Transform::from_translation(offset.extend(1.0)),
            ChildOf(entity),
            Name::new("ghost name"),
        ));
    }
}

/// The plate behind a cell's name (DESIGN §3.16): a box in the page's
/// colour, in front of the arcs and behind the name, so that an arc
/// passing under the name is broken there and the letters stay clean. The
/// page is the ground of every view, the side panel's drawing and an inner
/// window's too, whose cameras clear to it. A theme change repaints it
/// ([`repaint_name_plates`]).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NamePlate;

/// A cell of a place that holds nets, on the canvas and in a pane alike
/// (DESIGN §3.16), filled as a port's circle in its subnet place's box is,
/// at the port's size and with the place's fill at rest, and with no
/// count, since it stands for a place in every net the place's tokens
/// carry. Its name is drawn as a ghost's is, centred in the room its
/// layout leaves for it
/// ([`ReachCell::label`](petritype_layout::ReachCell::label)), on a
/// [`NamePlate`] that room's size and [`NAME_PLATE_MARGIN`] more each
/// side. A port's cells in its subnet place's box have no room for names,
/// as the port has none, and only the tooltip names them.
#[allow(clippy::type_complexity)]
fn attach_cell_visuals(
    mut commands: Commands,
    (mut assets, mut materials): (ResMut<ViewAssets>, ResMut<Assets<ColorMaterial>>),
    (layout, theme): (Res<LayoutRes>, Res<Theme>),
    panes: Query<&Pane>,
    cells: Query<(Entity, &ReachCellView, Option<&InPane>), Added<ReachCellView>>,
) {
    let palette = theme.palette();
    for (entity, view, in_pane) in &cells {
        commands.entity(entity).insert((
            Mesh2d(assets.port_mesh.clone()),
            MeshMaterial2d(assets.place_material(PlaceState::Idle)),
        ));
        let layout = match in_pane.map(|in_pane| panes.get(in_pane.0)) {
            Some(Ok(pane)) => pane.layout(),
            Some(Err(_)) => continue,
            None => &**layout,
        };
        let Some((drawn, room)) = layout
            .reach_cell(view.place, &view.name)
            .and_then(|drawn| Some((drawn, drawn.label?)))
        else {
            continue;
        };
        let at = room.center().to_bevy() - drawn.centre.to_bevy();
        let size = room.size().to_bevy() + Vec2::splat(2.0 * NAME_PLATE_MARGIN);
        commands.spawn((
            NamePlate,
            Mesh2d(assets.plate_mesh.clone()),
            MeshMaterial2d(assets.mark_material(palette.page, &mut materials)),
            Transform::from_translation(at.extend(NAME_PLATE_Z)).with_scale(size.extend(1.0)),
            ChildOf(entity),
            Name::new("cell name plate"),
        ));
        commands.spawn((
            Text2d::new(view.name.clone()),
            TextFont::from_font_size(SMALL_NAME_FONT),
            TextColor(palette.label),
            Paint::Label,
            Anchor::CENTER,
            Transform::from_translation(at.extend(1.0)),
            ChildOf(entity),
            Name::new("cell name"),
        ));
    }
}

/// Repaints every cell name's plate when the theme changes, in the new
/// page's colour.
fn repaint_name_plates(
    theme: Res<Theme>,
    (mut assets, mut materials): (ResMut<ViewAssets>, ResMut<Assets<ColorMaterial>>),
    mut plates: Query<&mut MeshMaterial2d<ColorMaterial>, With<NamePlate>>,
) {
    if !theme.is_changed() {
        return;
    }
    let wanted = assets.mark_material(theme.palette().page, &mut materials);
    for mut fill in &mut plates {
        if fill.0 != wanted {
            fill.0 = wanted.clone();
        }
    }
}

/// Swaps a ghost's material when the highlight it mirrors changes. While
/// the drawing follows the history a canvas ghost is drawn at rest, the
/// live highlight being a live thing, or by event in the highlight the
/// entry shown gives its place, as live it mirrors its place's; every one
/// again when that starts or stops, and every frame while it lasts.
fn restyle_ghosts(
    assets: Res<ViewAssets>,
    source: DrawingSource,
    mut following: Local<bool>,
    mut ghosts: Query<(
        Ref<GhostView>,
        &mut MeshMaterial2d<ColorMaterial>,
        Has<InPane>,
    )>,
) {
    let follows = source.follows_history();
    let switched = *following != follows;
    *following = follows;
    for (view, mut material, in_pane) in &mut ghosts {
        if !view.is_changed() && !switched && !follows {
            continue;
        }
        let state = if follows && !in_pane {
            source.highlight(view.place).unwrap_or(PlaceState::Idle)
        } else {
            view.state
        };
        let wanted = assets.ghost_material(state);
        if material.0 != wanted {
            material.0 = wanted;
        }
    }
}

/// An open group's title, its name whole, at the top-left corner of its
/// frame; a closed group's box, filled as a place is, with its name as its
/// title and the count of the tokens in its places under it (DESIGN
/// §3.13). On the canvas and in a pane alike, a pane's entities carrying
/// the pane's render layer from their root, and its box laid out by the
/// pane's layout and counted from the pane's net.
#[allow(clippy::too_many_arguments)]
fn attach_group_visuals(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    mut meshes: ResMut<Assets<Mesh>>,
    theme: Res<Theme>,
    (layout, net, inner): (Res<LayoutRes>, NetReader, InnerNets),
    panes: Query<&Pane>,
    groups: Query<(Entity, &GroupView, Option<&InPane>), Added<GroupView>>,
) {
    let palette = theme.palette();
    let canvas = net.view();
    for (entity, view, in_pane) in &groups {
        if !view.closed {
            commands.entity(entity).insert((
                Text2d::new(view.name.clone()),
                TextFont::from_font_size(18.0),
                TextColor(palette.group_title),
                Paint::GroupTitle,
                Anchor::TOP_LEFT,
                // Inside the frame, off its corner.
                Visibility::Inherited,
            ));
            continue;
        }
        let pane = in_pane.and_then(|in_pane| panes.get(in_pane.0).ok());
        let pane_net = pane
            .and_then(Pane::built)
            .and_then(|id| inner.get()?.net_view(id));
        let (layout, net) = match (pane, &pane_net) {
            (Some(pane), Some(net)) => (pane.layout(), net),
            (Some(_), None) => continue,
            (None, _) => (&**layout, &canvas),
        };
        let Some(drawn) = layout.group_box(&view.name) else {
            continue;
        };
        let count = count_text(group_count(net, &view.name));
        group_box_visuals(
            &mut commands,
            &assets,
            &mut meshes,
            drawn,
            palette.label,
            entity,
            (view.name.clone(), count),
        );
    }
}

/// The text inside a closed group's box saying how many tokens its places
/// hold (DESIGN §3.13).
#[derive(Component, Debug)]
pub(crate) struct GroupCountText;

/// A closed group's box on `entity`, which sits at its centre: a fill with
/// rounded corners, under the dotted outline `draw_net` draws, the group's
/// name as its title and the count under it, where the layout left room
/// for them.
fn group_box_visuals(
    commands: &mut Commands,
    assets: &ViewAssets,
    meshes: &mut Assets<Mesh>,
    drawn: &GroupBox,
    label: Color,
    entity: Entity,
    (name, count): (String, String),
) {
    let centre = drawn.centre.to_bevy();
    let mesh = meshes.add(rounded_box_mesh(drawn.size.to_bevy(), drawn.corner_radius));
    commands.entity(entity).insert((
        Mesh2d(mesh),
        MeshMaterial2d(assets.place_material(PlaceState::Idle)),
    ));
    commands.spawn((
        Text2d::new(name),
        TextFont::from_font_size(15.0),
        TextColor(label),
        Paint::Label,
        Anchor::CENTER,
        Transform::from_translation((drawn.title.center().to_bevy() - centre).extend(1.0)),
        ChildOf(entity),
        Name::new("closed group title"),
    ));
    commands.spawn((
        GroupCountText,
        Text2d::new(count),
        TextFont::from_font_size(12.0),
        TextColor(label),
        Paint::Label,
        Anchor::CENTER,
        Transform::from_translation((drawn.count.center().to_bevy() - centre).extend(1.0)),
        ChildOf(entity),
        Name::new("closed group count"),
    ));
}

/// Keeps the count inside each closed group's box equal to the tokens its
/// places hold (DESIGN §3.13): on the canvas, from the net it shows, or,
/// while the drawing follows the history, from the history's fold at the
/// moment shown; in a pane, from the pane's net, live.
fn update_group_counts(
    net: NetReader,
    inner: InnerNets,
    source: DrawingSource,
    panes: Query<&Pane>,
    groups: Query<(&GroupView, Option<&InPane>)>,
    mut texts: Query<(&ChildOf, &mut Text2d), With<GroupCountText>>,
) {
    let canvas = net.view();
    let history = source.history();
    for (parent, mut text) in &mut texts {
        let Ok((view, in_pane)) = groups.get(parent.parent()) else {
            continue;
        };
        let count = match in_pane {
            None => match history {
                Some(fold) => history_group_count(&canvas, fold, &view.name),
                None => group_count(&canvas, &view.name),
            },
            Some(in_pane) => {
                let Some(net) = panes
                    .get(in_pane.0)
                    .ok()
                    .and_then(Pane::built)
                    .and_then(|id| inner.get()?.net_view(id))
                else {
                    continue;
                };
                group_count(&net, &view.name)
            }
        };
        let count = count_text(count);
        if text.0 != count {
            text.0 = count;
        }
    }
}

/// The outline of the group called `group` in `layout`, grown by `grow`
/// all round and shifted by `origin`: a closed group's box with its
/// rounded corners, or an open group's frame. What the selection, a lit
/// node hidden in a box and a closed box's flash ring a group with.
pub(crate) fn group_outline<G: GizmoConfigGroup>(
    gizmos: &mut Gizmos<G>,
    layout: &Layout,
    group: &str,
    origin: Vec2,
    grow: f32,
    colour: Color,
) {
    let (centre, size, corner) = match (layout.group_box(group), layout.group_bounds(group)) {
        (Some(drawn), _) => (
            drawn.centre.to_bevy(),
            drawn.size.to_bevy(),
            drawn.corner_radius,
        ),
        (None, Some(frame)) => {
            let frame = frame.to_bevy();
            (frame.center(), frame.size(), FRAME_CORNER)
        }
        (None, None) => return,
    };
    gizmos
        .rounded_rect_2d(
            Isometry2d::from_translation(origin + centre),
            size + Vec2::splat(2.0 * grow),
            colour,
        )
        .corner_radius(corner + grow);
}

/// A box with the transition's rows on it ([`transition_rows`]).
#[allow(clippy::type_complexity)]
fn attach_transition_visuals(
    mut commands: Commands,
    net: NetReader,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    transitions: Query<(Entity, &TransitionView), (Added<TransitionView>, Without<InPane>)>,
) {
    let net = net.view();
    let palette = theme.palette();
    for (entity, view) in &transitions {
        let summary = net.transition(view.id);
        transition_visuals(&mut commands, &layout, &palette, entity, view, summary);
    }
}

/// One row of a transition's box: what it shows, what it is in the words
/// the hover gives it, its font size and the name its text carries.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BoxRow {
    pub(crate) text: String,
    pub(crate) what: String,
    pub(crate) font: f32,
    pub(crate) name: &'static str,
}

/// The rows of a transition's box, in order, as the drawings of
/// petritype-dot have them: its name; its auto-concurrency above 1, `x3`,
/// as 1 draws nothing; its batch firing as the library's [`Batch`]
/// writes itself, `batch`, `batch 5..any`, `batch 1..10`, `batch 5..10`;
/// how many of its calls share a thread other than 1,
/// `10 per thread`; its priority, `priority 5` for a number other than
/// 0, which draws nothing, or `priority urgency` for a function named
/// `urgency`; its binding function, `binding heaviest_two` for a designer's,
/// `binding declaration order`, `binding even shares` or `binding parcels as
/// much as fits, at least 1, up to <load>` ([`binding_label`]); its guard (`[parcel.zone = van.zone]`, [`guard_line`]);
/// `reads external state` for one that declares it, with `: the clock`
/// where it says what and `, rechecked every 1s` where it says how often;
/// its timing as the library's timing writes itself, `after 5min`, `every
/// 30min from 2026-12-12T06:10:00.000Z`, `daily at 08:00 +01:00`, a
/// designer's function by its name, a parameter as `<rising>`; its
/// net-time deadline as `lands by` and the same words; for one of more
/// than 1 try, `tries 3,` and its wait between tries as the library's wait
/// writes itself ([`petritype::Timing::wait_words`]), `at once`, `waits
/// 30s`, `waits 1s doubling`, `waits until every 5min`, `waits` and a
/// designer's by its name; `switched off when failed` for one whose
/// failure switches it off; and `waits for launch` for one whose firings
/// wait for their launch. A length is written as the library writes one
/// ([`petritype::Timing::length_words`]). The parameters a transition
/// function reads, which those drawings add last, are no row here.
#[allow(clippy::too_many_arguments)]
pub(crate) fn transition_rows(
    name: &str,
    auto_concurrency: Option<u32>,
    batch: Option<Batch>,
    per_thread: Option<u32>,
    priority: Option<&PrioritySummary>,
    binding: Option<&BindingSummary>,
    guard: Option<&GuardSummary>,
    external: Option<&petritype::ExternalState>,
    timing: Option<&petritype::Timing>,
    deadline: Option<&petritype::Timing>,
    tries: Tries<'_>,
    waits_for_launch: bool,
) -> Vec<BoxRow> {
    let mut rows = vec![BoxRow {
        text: name.to_string(),
        what: "the transition's name".to_string(),
        font: TRANSITION_NAME_FONT,
        name: "transition name",
    }];
    if let Some(firings) = auto_concurrency.filter(|&firings| firings > 1) {
        rows.push(BoxRow {
            text: format!("{TIMES}{firings}"),
            what: format!(
                "auto-concurrency, up to {firings} firings reserved, in flight or between tries at once"
            ),
            font: ROW_FONT,
            name: "transition auto-concurrency",
        });
    }
    if let Some(batch) = batch {
        let bounds = match (batch.at_least, batch.at_most) {
            (1, None) => String::new(),
            (least, None) => format!(", at least {least}"),
            (1, Some(most)) => format!(", at most {most}"),
            (least, Some(most)) => format!(", from {least} to {most}"),
        };
        rows.push(BoxRow {
            text: batch.to_string(),
            what: format!(
                "batch firing: each firing does the transition as many times as fit{bounds}, as \
                 one firing"
            ),
            font: ROW_FONT,
            name: "transition batch",
        });
    }
    if let Some(calls) = per_thread.filter(|&calls| calls != 1) {
        rows.push(BoxRow {
            text: format!("{calls} per thread"),
            what: format!("{calls} of its calls share one of the run's threads"),
            font: ROW_FONT,
            name: "transition per thread",
        });
    }
    let drawn = match priority {
        Some(PrioritySummary::Function { name }) => Some(name.clone()),
        Some(PrioritySummary::Number(number)) if *number != 0.0 => Some(number.to_string()),
        _ => None,
    };
    if let Some(drawn) = drawn {
        rows.push(BoxRow {
            text: format!("priority {drawn}"),
            what: "holds back transitions of lower priority in this net".to_string(),
            font: ROW_FONT,
            name: "transition priority",
        });
    }
    if let Some(binding) = binding {
        rows.push(BoxRow {
            text: format!("binding {}", binding_label(binding)),
            what: "binding function, which says what a firing takes from each arc with a double \
                   outline at its place"
                .to_string(),
            font: ROW_FONT,
            name: "transition binding function",
        });
    }
    if let Some(guard) = guard {
        rows.push(BoxRow {
            text: guard_line(guard),
            what: "guard, which must pass for the transition to be enabled".to_string(),
            font: ROW_FONT,
            name: "transition guard",
        });
    }
    if let Some(external) = external {
        let mut text = "reads external state".to_string();
        if let Some(what) = &external.what {
            text.push_str(&format!(": {what}"));
        }
        if let Some(every) = external.recheck_every {
            text.push_str(&format!(
                ", rechecked every {}",
                petritype::Timing::length_words(every)
            ));
        }
        rows.push(BoxRow {
            text,
            what: "its guard, a filter, its priority or its binding function reads what the net \
                   does not hold, so the net asks again rather than keeping the answer"
                .to_string(),
            font: ROW_FONT,
            name: "transition reads external state",
        });
    }
    if let Some(timing) = timing {
        rows.push(BoxRow {
            text: timing.to_string(),
            what: "timing: due then, counted from the instant it became enabled, and firable no \
                   sooner"
                .to_string(),
            font: ROW_FONT,
            name: "transition timing",
        });
    }
    if let Some(deadline) = deadline {
        rows.push(BoxRow {
            text: format!("lands by {deadline}"),
            what: "net-time deadline: each firing must have landed by then, counted from its \
                   launch, or it fails"
                .to_string(),
            font: ROW_FONT,
            name: "transition net-time deadline",
        });
    }
    if tries.tries > 1 {
        let wait = tries
            .wait
            .map_or_else(|| "waits".to_string(), petritype::Timing::wait_words);
        rows.push(BoxRow {
            text: format!("tries {}, {wait}", tries.tries),
            what: format!(
                "tries: a firing's function is started up to {} times, each try after one that \
                 failed or ran out of its real-time limit once the wait is over",
                tries.tries
            ),
            font: ROW_FONT,
            name: "transition tries",
        });
    }
    if tries.switched_off_when_failed {
        rows.push(BoxRow {
            text: "switched off when failed".to_string(),
            what: "a firing that fails, a cancel excepted, switches the transition off".to_string(),
            font: ROW_FONT,
            name: "transition switched off when failed",
        });
    }
    if waits_for_launch {
        rows.push(BoxRow {
            text: "waits for launch".to_string(),
            what:
                "a firing chosen is reserved, its tokens taken, and its transition function runs \
                   once it is launched"
                    .to_string(),
            font: ROW_FONT,
            name: "transition waits for launch",
        });
    }
    rows
}

/// What a transition's box draws of its tries: how many, its wait between
/// them, and whether a failure switches it off.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Tries<'a> {
    pub(crate) tries: u32,
    pub(crate) wait: Option<&'a petritype::Timing>,
    pub(crate) switched_off_when_failed: bool,
}

impl Tries<'_> {
    /// One try, not switched off when it fails: nothing drawn.
    pub(crate) const ONE: Tries<'static> = Tries {
        tries: 1,
        wait: None,
        switched_off_when_failed: false,
    };
}

/// The line under a net's drawing that says how it settles a conflict
/// among the transitions it could launch, as petritype-dot's caption does,
/// or `None` for the default, first declared with no selector:
/// `selector: prefer_urgent` alone where the net has a selector, since it
/// then uses no tie-break, else `ties: last declared` or `ties: round
/// robin`.
pub(crate) fn conflict_caption(
    tie_break: &crate::reader::TieBreakSummary,
    selector: Option<&str>,
) -> Option<String> {
    match (selector, tie_break) {
        (Some(name), _) => Some(format!("selector: {name}")),
        (None, crate::reader::TieBreakSummary::FirstDeclared) => None,
        (None, other) => Some(format!("ties: {}", other.words())),
    }
}

/// A net's caption ([`conflict_caption`]), the text of its [`NetCaption`],
/// centred under the drawing in the label colour, on the canvas and in a
/// pane alike, a pane's taking the pane's render layer from its root.
fn attach_caption_visuals(
    mut commands: Commands,
    theme: Res<Theme>,
    captions: Query<(Entity, &NetCaption), Added<NetCaption>>,
) {
    let palette = theme.palette();
    for (entity, caption) in &captions {
        commands.entity(entity).insert((
            Text2d::new(caption.0.clone()),
            TextFont::from_font_size(ROW_FONT),
            TextColor(palette.label),
            Paint::Label,
            Visibility::Inherited,
        ));
    }
}

/// The rows of a transition's box the inspector repeats, in the hover's
/// words, beside what it says of the transition otherwise: its batch
/// firing, what it reads outside the net, its timing, its net-time
/// deadline, its tries and whether a failure switches it off.
pub(crate) const INSPECTED_ROWS: [&str; 6] = [
    "transition batch",
    "transition reads external state",
    "transition timing",
    "transition net-time deadline",
    "transition tries",
    "transition switched off when failed",
];

/// [`transition_rows`] of a transition as its net describes it.
pub(crate) fn rows_of(summary: &TransitionSummary) -> Vec<BoxRow> {
    transition_rows(
        &summary.name,
        summary.auto_concurrency,
        summary.batch,
        summary.per_thread,
        summary.priority.as_ref(),
        summary.binding_function.as_ref(),
        summary.guard.as_ref(),
        summary.reads_external_state.as_ref(),
        summary.timing.as_ref(),
        summary.net_time_deadline.as_ref(),
        Tries {
            tries: summary.tries,
            wait: summary.wait_between_tries.as_ref(),
            switched_off_when_failed: summary.switched_off_when_failed,
        },
        summary.waits_for_launch,
    )
}

/// How far above its box's centre each row is drawn, so that the rows, each
/// 1.2 times its font size tall, are centred on the box together: half the
/// height of every row below it, less half that of every row above.
fn row_offsets(rows: &[BoxRow]) -> Vec<f32> {
    let halves: Vec<f32> = rows.iter().map(|row| six_tenths(row.font)).collect();
    (0..halves.len())
        .map(|i| halves[i + 1..].iter().sum::<f32>() - halves[..i].iter().sum::<f32>())
        .collect()
}

/// A transition's box, on `entity`, with its rows ([`transition_rows`])
/// centred on it together, from `summary`, the transition as its net
/// describes it. The box is the layout's transition size, which
/// [`transition_size`] made room in for every row of the net.
pub(crate) fn transition_visuals(
    commands: &mut Commands,
    layout: &Layout,
    palette: &Palette,
    entity: Entity,
    view: &TransitionView,
    summary: Option<TransitionSummary>,
) {
    let rows = summary.map_or_else(
        || {
            transition_rows(
                "",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Tries::ONE,
                false,
            )
        },
        |summary| rows_of(&summary),
    );
    commands.entity(entity).insert(Sprite::from_color(
        transition_colour(palette, view.state),
        layout.transition_size.to_bevy(),
    ));
    for (row, y) in rows.iter().zip(row_offsets(&rows)) {
        commands.spawn((
            Text2d::new(row.text.clone()),
            TextFont::from_font_size(row.font),
            TextColor(palette.label),
            Paint::Label,
            Transform::from_xyz(0.0, y, 1.0),
            ChildOf(entity),
            Name::new(row.name),
        ));
    }
}

/// The size every transition box of a net is drawn at: `least`, the size
/// the layout was configured with, made wide enough for the widest row under
/// a name (`boxes`, each one box's [`transition_rows`]), its characters at
/// the bundled monospace font's advance, with a margin each side, and tall
/// enough for the most rows, with room above and below, each rounded up to
/// a whole unit, so that no row is ever cut short. One size for every box
/// of the net, since the layout spaces the nodes by one transition size: a
/// box of its own for each would reach into its neighbours'.
pub(crate) fn transition_size(least: Point, boxes: impl IntoIterator<Item = Vec<BoxRow>>) -> Point {
    let mut size = least;
    for rows in boxes {
        if rows.len() < 2 {
            continue;
        }
        for row in &rows[1..] {
            let chars = row.text.chars().count() as f32;
            let width = six_tenths(chars * row.font).ceil() + 2.0 * ROW_MARGIN;
            size.x = size.x.max(width);
        }
        let half: f32 = rows.iter().map(|row| six_tenths(row.font)).sum();
        size.y = size.y.max((2.0 * (half + ROW_PAD)).ceil());
    }
    size
}

/// The marks of every arc of the canvas drawn this frame, and of every
/// arrow of a reach: its filled shapes and its text ([`mark_visuals`]); a
/// pane's are made by its own drawing.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn attach_arc_marks(
    mut commands: Commands,
    mut assets: ResMut<ViewAssets>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    arcs: Query<(Entity, &ArcView), (Added<ArcView>, Without<InPane>)>,
    reaches: Query<(Entity, &ReachArrow), (Added<ReachArrow>, Without<InPane>)>,
    nodes: ArrowNodes,
) {
    let palette = theme.palette();
    let arrows = reaches.iter().map(|(entity, reach)| (entity, &reach.arrow));
    for (entity, arc) in arcs.iter().chain(arrows) {
        if let Some(points) = drawn_arrow(&layout, arc, &nodes) {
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
}

/// A small circle, for every token entity that has none yet, including a
/// token that was produced and consumed within one frame, which never had a
/// `TokenView` long enough to be seen as added, and for every history disc
/// ([`HistoryDisc`], [`InFlightDisc`]), which has no fill of its own. A
/// token with a [`TokenFill`] is filled with it and ringed in the theme's
/// token colour.
#[allow(clippy::type_complexity)]
fn attach_token_visuals(
    mut commands: Commands,
    mut assets: ResMut<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    tokens: Query<
        (Entity, Option<&TokenFill>),
        (
            Or<(
                With<TokenView>,
                With<Departing>,
                With<Entering>,
                With<HistoryDisc>,
                With<InFlightDisc>,
                With<Motion>,
            )>,
            Without<Mesh2d>,
        ),
    >,
) {
    for (entity, colour) in &tokens {
        let material = assets.token_material(colour, &mut materials);
        commands
            .entity(entity)
            .insert((Mesh2d(assets.token_mesh.clone()), MeshMaterial2d(material)));
        if colour.is_some() {
            spawn_outline(&mut commands, &assets, entity);
        }
    }
}

/// The theme-coloured ring behind a token with a fill.
fn spawn_outline(commands: &mut Commands, assets: &ViewAssets, token: Entity) {
    commands.spawn((
        TokenOutline,
        Mesh2d(assets.token_outline_mesh.clone()),
        MeshMaterial2d(assets.token.clone()),
        Transform::from_xyz(0.0, 0.0, -0.05),
        Visibility::Inherited,
        ChildOf(token),
        Name::new("token outline"),
    ));
}

/// Keeps a drawn token's material on its fill as it changes (a `mutated`, an
/// `added`), and back on the theme's with its ring gone when it has none.
#[allow(clippy::type_complexity)]
fn restyle_token_fills(
    mut commands: Commands,
    mut assets: ResMut<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    mut coloured: Query<
        (
            Entity,
            &TokenFill,
            &mut MeshMaterial2d<ColorMaterial>,
            Option<&Children>,
        ),
        Changed<TokenFill>,
    >,
    mut plain: Query<(&mut MeshMaterial2d<ColorMaterial>, Option<&Children>), Without<TokenFill>>,
    outlines: Query<(), With<TokenOutline>>,
    mut lost: RemovedComponents<TokenFill>,
) {
    for (entity, colour, mut material, children) in &mut coloured {
        let wanted = assets.token_material(Some(colour), &mut materials);
        if material.0 != wanted {
            material.0 = wanted;
        }
        let ringed = children
            .into_iter()
            .flatten()
            .any(|child| outlines.contains(*child));
        if !ringed {
            spawn_outline(&mut commands, &assets, entity);
        }
    }
    for entity in lost.read() {
        let Ok((mut material, children)) = plain.get_mut(entity) else {
            continue;
        };
        if material.0 != assets.token {
            material.0 = assets.token.clone();
        }
        for child in children.into_iter().flatten() {
            if outlines.contains(*child) {
                commands.entity(*child).despawn();
            }
        }
    }
}

/// Fades each history disc whose [`Motion`] has it appear or disappear: a
/// material of its own while it fades, its colour at the motion's opacity,
/// and its shared material again once it is whole: the fill its token
/// had at the moment shown ([`TokenFill`], kept by `ThumbnailPlugin` with
/// the disc's [`HistoryToken`](crate::HistoryToken)), or the theme's. A disc
/// not shown at all is hidden by `ThumbnailPlugin`, headless, and keeps the
/// material it has.
#[allow(clippy::type_complexity)]
fn fade_history_discs(
    time: Res<Time>,
    theme: Res<Theme>,
    mut assets: ResMut<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    mut discs: Query<
        (
            Option<&Motion>,
            Option<&TokenFill>,
            &mut MeshMaterial2d<ColorMaterial>,
        ),
        Or<(With<HistoryDisc>, With<InFlightDisc>, With<Motion>)>,
    >,
) {
    for (motion, coloured, mut material) in &mut discs {
        let opacity = motion.map_or(1.0, |motion| motion.opacity(time.elapsed()));
        if opacity <= 0.0 {
            continue;
        }
        let whole = assets.token_material(coloured, &mut materials);
        if opacity >= 1.0 {
            if material.0 != whole {
                material.0 = whole;
            }
            continue;
        }
        let token = coloured.map_or(theme.palette().token, |colour| colour.0);
        let colour = token.with_alpha(token.alpha() * opacity);
        let shared = material.0 == assets.token
            || assets.token_fills.values().any(|fill| *fill == material.0);
        if shared {
            material.0 = materials.add(ColorMaterial::from_color(colour));
        } else if let Some(mut own) = materials.get_mut(&material.0)
            && own.color != colour
        {
            own.color = colour;
        }
    }
}

/// The material a canvas place is filled with while the drawing takes its
/// levels from a model ([`DrawingSource`]): its own, recoloured every frame
/// from its levels.
#[derive(Component, Debug)]
pub(crate) struct GlowFill(Handle<ColorMaterial>);

/// Swaps a place's material when its highlight changes, and keeps a place
/// whose style fills it with its token's fill ([`Fill::Token`], protocol
/// §5.1, DESIGN §3.11) in that colour while it holds exactly one token that
/// has one: a material per colour, shared, as the tokens' are. A firing's
/// input or output highlight wins while it lasts; otherwise, and for every
/// other place, the theme's fill. The places so styled are found once per
/// net and looked at every frame, the others only when their highlight
/// changes.
///
/// Under Activate, with the activity's
/// [`decay_in_drawing`](petritype_activity::ActivitySettings::decay_in_drawing)
/// on, every canvas place is filled by its glow and, under the flow hue,
/// tinted by its flow, every frame, in a material of its own
/// ([`GlowFill`]); a place filled by its token keeps its token's fill.
/// While the drawing follows the history, every canvas place is filled by
/// the fold's levels so, whatever its style: its token is a live thing; by
/// event, the places the entry shown took from and put into take the
/// input and the output colour instead, as a live firing lights them
/// ([`DrawingSource::highlight`]), for as long as that entry is shown. The
/// live highlights are not drawn then, and come back when the decay or the
/// history stops.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn restyle_places(
    mut commands: Commands,
    mut assets: ResMut<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    net: NetReader,
    (theme, source): (Option<Res<Theme>>, DrawingSource),
    mut styled: Local<(Option<Epoch>, HashSet<PlaceId>)>,
    mut decayed: Local<bool>,
    mut places: Query<
        (
            Entity,
            Ref<PlaceView>,
            &mut MeshMaterial2d<ColorMaterial>,
            Option<&GlowFill>,
        ),
        Without<InPane>,
    >,
) {
    let net = net.view();
    let epoch = net.epoch();
    if styled.0 != Some(epoch) {
        styled.1 = net
            .places()
            .into_iter()
            .filter(|place| {
                net.place_style(place.id)
                    .is_some_and(|style| style.fill == Fill::Token)
            })
            .map(|place| place.id)
            .collect();
        styled.0 = Some(epoch);
    }
    let theme = theme.map_or_else(Theme::default, |theme| *theme);
    let drawing = source.get();
    // Every place once more when the decay starts or stops.
    let switched = *decayed != drawing.is_some();
    *decayed = drawing.is_some();
    for (entity, view, mut material, glow) in &mut places {
        let tinted = styled.1.contains(&view.id);
        if !tinted && !view.is_changed() && drawing.is_none() && !switched {
            continue;
        }
        let token = tinted.then(|| token_fill(&net, view.id)).flatten();
        let lit = source.highlight(view.id);
        let wanted = match (drawing, token, lit) {
            (Some(Drawing::Decay(_)), Some(colour), _) => assets.place_fill(colour, &mut materials),
            // By event, a place the entry shown took from or put into, as a
            // live firing lights it, whatever its style.
            (Some(Drawing::History(_)), _, Some(state)) => assets.place_material(state),
            (Some(shown), _, _) => glow_fill(
                &mut commands,
                &mut materials,
                entity,
                glow,
                shown.place_colour(view.id, &drawing_palette(theme)),
            ),
            (None, _, _) => match view.state {
                PlaceState::Idle if tinted => match token {
                    Some(colour) => assets.place_fill(colour, &mut materials),
                    None => assets.place_material(PlaceState::Idle),
                },
                state => assets.place_material(state),
            },
        };
        if material.0 != wanted {
            material.0 = wanted;
        }
    }
}

/// A canvas place's own material, or a closed group's box's, made the
/// first time the drawing takes its levels from a model, in `colour`, the
/// node's levels now.
pub(crate) fn glow_fill(
    commands: &mut Commands,
    materials: &mut Assets<ColorMaterial>,
    entity: Entity,
    glow: Option<&GlowFill>,
    colour: Color,
) -> Handle<ColorMaterial> {
    let Some(GlowFill(handle)) = glow else {
        let handle = materials.add(ColorMaterial::from_color(colour));
        commands.entity(entity).insert(GlowFill(handle.clone()));
        return handle;
    };
    if materials.get(handle).is_some_and(|m| m.color != colour)
        && let Some(mut material) = materials.get_mut(handle)
    {
        material.color = colour;
    }
    handle.clone()
}

/// While the drawing follows the history, fills each closed group's box on
/// the canvas as the history marks the transitions hidden in it, from the
/// fold's levels ([`Drawing::group_colour`], DESIGN §3.13): a box whose
/// transition fired flashes and fades as the transition would, one with a
/// transition in flight takes the running colour, and one with a fresh
/// failure the failed colour; at rest it is a place's fill. In a material
/// of its own ([`GlowFill`]), and the shared place fill again when the
/// history stops. A pane's boxes are live, as the panes are; the live
/// decay under Activate leaves a box as it is.
#[allow(clippy::type_complexity)]
fn restyle_group_boxes(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    layout: Res<LayoutRes>,
    (theme, source): (Option<Res<Theme>>, DrawingSource),
    mut following: Local<bool>,
    mut boxes: Query<
        (
            Entity,
            &GroupView,
            &mut MeshMaterial2d<ColorMaterial>,
            Option<&GlowFill>,
        ),
        Without<InPane>,
    >,
) {
    let history = source.history().map(Drawing::History);
    let switched = *following != history.is_some();
    *following = history.is_some();
    if history.is_none() && !switched {
        return;
    }
    let palette = drawing_palette(theme.map_or_else(Theme::default, |theme| *theme));
    for (entity, view, mut material, glow) in &mut boxes {
        if !view.closed {
            continue;
        }
        let wanted = match history {
            Some(shown) => glow_fill(
                &mut commands,
                &mut materials,
                entity,
                glow,
                shown.group_colour(&view.name, &layout, &palette),
            ),
            None => assets.place_material(PlaceState::Idle),
        };
        if material.0 != wanted {
            material.0 = wanted;
        }
    }
}

/// The colour a place filled by its token is tinted with: its one token's,
/// while it holds exactly one that has a colour.
fn token_fill(net: &NetView, place: PlaceId) -> Option<Color> {
    if net.count(place) != 1 {
        return None;
    }
    let token = *net.tokens(place).first()?;
    net.fill(place, token)
}

/// Recolours a transition whose state changed, or every one when the theme
/// did.
///
/// Under Activate, with the activity's
/// [`decay_in_drawing`](petritype_activity::ActivitySettings::decay_in_drawing)
/// on, and while the drawing follows the history, every canvas transition
/// is recoloured every frame: by its glow, see [`decaying_colour`]. A pane's
/// transition while the pane follows the history is too, by its net's fold
/// at the moment (DESIGN §3.14).
fn restyle_transitions(
    theme: Res<Theme>,
    source: DrawingSource,
    (folds, panes): (Res<crate::pane_history::PaneFolds>, Query<&crate::Pane>),
    mut decayed: Local<bool>,
    mut transitions: Query<(Ref<TransitionView>, &mut Sprite, Option<&InPane>)>,
) {
    let palette = theme.palette();
    let drawing = source.get();
    // Every transition once more when the decay starts or stops, or the
    // panes start or stop following the history.
    let following = drawing.is_some() || folds.following();
    let switched = *decayed != following;
    *decayed = following;
    for (view, mut sprite, in_pane) in &mut transitions {
        let decays = match in_pane {
            None => drawing,
            Some(in_pane) => panes
                .get(in_pane.0)
                .ok()
                .and_then(crate::Pane::built)
                .and_then(|id| folds.of_view(id))
                .map(|fold| Drawing::History(&fold.activity)),
        };
        if decays.is_none() && !view.is_changed() && !theme.is_changed() && !switched {
            continue;
        }
        let colour = match decays {
            Some(shown) => decaying_colour(&palette, shown, *theme, view.id, view.state),
            None => transition_colour(&palette, view.state),
        };
        if sprite.color != colour {
            sprite.color = colour;
        }
    }
}

/// How a canvas transition is filled while the drawing takes its levels
/// from a model: by its glow
/// ([`Palette::transition`](petritype_activity::Palette::transition)) in
/// the [drawing palette](drawing_palette), from the theme's idle colour
/// toward the enabled green, and toward the failed colour while its
/// failure level lasts. Under the decay, so when it is idle, waiting or
/// could fire; in flight, failing now, chosen by a step or switched off,
/// as it always is. From the history's fold, whatever its live state: in the running
/// colour while the fold has it in flight, and never as enabled, which
/// the fold does not know.
pub(crate) fn decaying_colour(
    palette: &Palette,
    shown: Drawing,
    theme: Theme,
    transition: petritype::TransitionId,
    state: TransitionState,
) -> Color {
    match (shown, state) {
        (Drawing::History(_), _)
        | (_, TransitionState::Idle | TransitionState::Enabled | TransitionState::Waiting) => {
            shown.transition_colour(transition, &drawing_palette(theme))
        }
        (_, state) => transition_colour(palette, state),
    }
}

/// The fill for each transition state.
pub(crate) fn transition_colour(palette: &Palette, state: TransitionState) -> Color {
    match state {
        // Waiting is filled as idle, and outlined in the enabled colour
        // ([`draw_waiting`]).
        TransitionState::Idle | TransitionState::Waiting => palette.transition_idle,
        TransitionState::Enabled => palette.transition_enabled,
        TransitionState::Selected => palette.transition_selected,
        TransitionState::Running => palette.transition_running,
        TransitionState::Reserved => palette.transition_reserved,
        TransitionState::Failed => palette.transition_failed,
        TransitionState::SwitchedOff => palette.transition_switched_off,
    }
}

/// Repaints the shared materials when the theme changes.
fn recolour_materials(
    theme: Res<Theme>,
    assets: Res<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
) {
    if !theme.is_changed() {
        return;
    }
    let palette = theme.palette();
    for (handle, colour) in [
        (&assets.ghost_idle, ghost_fill(palette.place_fill)),
        (&assets.ghost_input, ghost_fill(palette.place_input)),
        (&assets.ghost_output, ghost_fill(palette.place_output)),
        (&assets.place_idle, palette.place_fill),
        (&assets.place_input, palette.place_input),
        (&assets.place_output, palette.place_output),
        (&assets.token, palette.token),
        (&assets.nets_ring, palette.nets_ring()),
        (&assets.badge, palette.badge()),
        (&assets.badge_outline, palette.badge_text()),
    ] {
        if let Some(mut material) = materials.get_mut(handle) {
            material.color = colour;
        }
    }
}

/// How far from its centre the drawing of a token at rest may reach: half
/// the distance between the two nearest slots of a place, so that no part
/// of one token's drawing covers another's. Neighbours sit one diameter
/// and a unit apart, so with the default layout this is half a unit past
/// the token's edge.
pub(crate) fn token_room(layout: &Layout) -> f32 {
    let slots: Vec<Vec2> = (0..TOKENS_DRAWN)
        .filter_map(|slot| layout.token_offset(slot))
        .map(|offset| offset.to_bevy())
        .collect();
    let nearest = slots
        .iter()
        .enumerate()
        .flat_map(|(k, a)| slots[k + 1..].iter().map(move |b| a.distance(*b)))
        .fold(f32::INFINITY, f32::min);
    if nearest.is_finite() {
        nearest / 2.0
    } else {
        layout.token_radius
    }
}

/// The ring round a token that holds nets: [`RING_WIDTH`] wide, its outer
/// edge at [`token_room`], the rest over the token's own rim.
pub(crate) fn nets_ring(layout: &Layout) -> Annulus {
    let outer = token_room(layout);
    Annulus::new((outer - RING_WIDTH).max(0.0), outer)
}

/// What a badge says: the count, or `99+`.
fn badge_text(count: usize) -> String {
    if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    }
}

/// The font size a badge's text is drawn at.
fn badge_font(text: &str) -> f32 {
    if text.len() > 2 {
        BADGE_FONT_SMALL
    } else {
        BADGE_FONT
    }
}

/// Rings a token that holds nets, and takes the ring off one that no
/// longer holds any (DESIGN §3.5): [`nets_ring`] in
/// [`Palette::nets_ring`], over the token's rim and within the room the
/// layout gives it ([`token_room`]), a child of the token, so that it
/// moves and hides with it. Every view's tokens are ringed, the canvas's
/// and the panes'; a history disc, which stands for no token, never is. A
/// ring whose token went before it was put on is taken away.
#[allow(clippy::type_complexity)]
fn ring_tokens(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    tokens: Query<(Entity, &TokenView, Option<&Children>), Changed<TokenView>>,
    rings: Query<(), With<NetsRing>>,
    orphans: Query<Entity, (With<NetsRing>, Without<ChildOf>)>,
) {
    for orphan in &orphans {
        commands.entity(orphan).despawn();
    }
    for (entity, view, children) in &tokens {
        let ring = children
            .into_iter()
            .flatten()
            .copied()
            .find(|child| rings.contains(*child));
        match (view.inner_count, ring) {
            (Some(_), None) => {
                commands.spawn((
                    NetsRing,
                    Mesh2d(assets.nets_ring_mesh.clone()),
                    MeshMaterial2d(assets.nets_ring.clone()),
                    Transform::from_xyz(0.0, 0.0, RING_Z),
                    Visibility::Inherited,
                    ChildOf(entity),
                    Name::new("token ring"),
                ));
            }
            (None, Some(ring)) => commands.entity(ring).despawn(),
            _ => {}
        }
    }
}

/// Rings a history disc whose token held nets at the moment the history
/// shows ([`HistoryToken::nets`](crate::HistoryToken::nets)), as a live
/// token that holds nets is ringed, and takes the ring off when the disc
/// stands for another token or none.
#[allow(clippy::type_complexity)]
fn ring_history_discs(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    discs: Query<
        (Entity, Option<&crate::HistoryToken>, Option<&Children>),
        (
            With<HistoryDisc>,
            Or<(Changed<crate::HistoryToken>, Added<Mesh2d>)>,
        ),
    >,
    plain: Query<(Entity, Option<&Children>), (With<HistoryDisc>, Without<crate::HistoryToken>)>,
    mut lost: RemovedComponents<crate::HistoryToken>,
    rings: Query<(), With<NetsRing>>,
) {
    let ring_of = |children: Option<&Children>| {
        children
            .into_iter()
            .flatten()
            .copied()
            .find(|child| rings.contains(*child))
    };
    for (entity, token, children) in &discs {
        let wanted = token.is_some_and(|token| !token.nets.is_empty());
        match (wanted, ring_of(children)) {
            (true, None) => {
                commands.spawn((
                    NetsRing,
                    Mesh2d(assets.nets_ring_mesh.clone()),
                    MeshMaterial2d(assets.nets_ring.clone()),
                    Transform::from_xyz(0.0, 0.0, RING_Z),
                    Visibility::Inherited,
                    ChildOf(entity),
                    Name::new("history disc ring"),
                ));
            }
            (false, Some(ring)) => commands.entity(ring).despawn(),
            _ => {}
        }
    }
    for entity in lost.read() {
        if let Ok((_, children)) = plain.get(entity)
            && let Some(ring) = ring_of(children)
        {
            commands.entity(ring).despawn();
        }
    }
}

/// The tokens whose badges are wanted now, with the count each shows: of
/// the tokens that hold nets, the one hovered on the canvas and the one
/// selected there, the one selected in the side panel and the one under
/// the pointer in a pane ([`PaneHover`]).
fn wanted_badges(
    selection: &Selection,
    hovered: &Hovered,
    panel: &SidePanel,
    pane_hover: &PaneHover,
    index: &ViewIndex,
    panes: &Query<&Pane>,
    tokens: &Query<&TokenView>,
) -> HashMap<Entity, usize> {
    let token_of = |picked: &Selection| match picked {
        Selection::Token { token, .. } => Some(*token),
        _ => None,
    };
    let mut wanted = HashMap::new();
    let mut want = |index: &ViewIndex, token: Option<TokenId>| {
        if let Some(&entity) = token.and_then(|token| index.tokens.get(&token))
            && let Some(count) = tokens.get(entity).ok().and_then(|view| view.inner_count)
        {
            wanted.insert(entity, count);
        }
    };
    want(index, token_of(selection));
    want(index, token_of(&hovered.0));
    if let Some(pane) = panel.pane().and_then(|root| panes.get(root).ok()) {
        want(pane.index(), token_of(&panel.selection));
    }
    if let Some((root, token)) = pane_hover.0
        && let Ok(pane) = panes.get(root)
    {
        want(pane.index(), Some(token));
    }
    wanted
}

/// Shows the badge of a token that holds nets while it is hovered or
/// selected, in any view ([`wanted_badges`]), keeps its count, and takes it
/// off once the token is neither or holds no nets: a disc in the palette's
/// badge colour, outlined in the badge text's colour so that it stands off
/// the token and the place, at the token's top-right and above its
/// neighbours, with the number of tokens its nets hold (DESIGN §3.5). The
/// token carries a [`CountShown`] while its badge is drawn, so that a click
/// on the badge picks it. A badge whose token went is taken away.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn show_badges(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    (selection, hovered, panel, pane_hover): (
        Res<Selection>,
        Res<Hovered>,
        Res<SidePanel>,
        Res<PaneHover>,
    ),
    index: Res<ViewIndex>,
    panes: Query<&Pane>,
    tokens: Query<&TokenView>,
    badges: Query<(Entity, Option<&ChildOf>, Option<&Children>), With<TokenBadge>>,
    mut texts: Query<(&mut Text2d, &mut TextFont, &mut TextColor), With<BadgeText>>,
) {
    let colour = theme.palette().badge_text();
    if theme.is_changed() {
        for (_, _, mut text_colour) in &mut texts {
            text_colour.0 = colour;
        }
    }
    let mut wanted = wanted_badges(
        &selection,
        &hovered,
        &panel,
        &pane_hover,
        &index,
        &panes,
        &tokens,
    );
    for (badge, token, parts) in &badges {
        let token = token.map(ChildOf::parent);
        let Some(count) = token.and_then(|token| wanted.remove(&token)) else {
            commands.entity(badge).despawn();
            if let Some(token) = token {
                commands.entity(token).try_remove::<CountShown>();
            }
            continue;
        };
        let wanted = badge_text(count);
        let text = parts
            .into_iter()
            .flatten()
            .copied()
            .find(|part| texts.contains(*part));
        if let Some((mut text, mut font, _)) = text.and_then(|part| texts.get_mut(part).ok())
            && text.0 != wanted
        {
            font.font_size = bevy::text::FontSize::Px(badge_font(&wanted));
            text.0 = wanted;
        }
    }
    let (corner, _) = badge_disc(&layout);
    for (token, count) in wanted {
        let text = badge_text(count);
        commands.entity(token).try_insert(CountShown);
        commands
            .spawn((
                TokenBadge,
                Mesh2d(assets.badge_mesh.clone()),
                MeshMaterial2d(assets.badge.clone()),
                Transform::from_translation(corner.extend(BADGE_Z)),
                Visibility::Inherited,
                ChildOf(token),
                Name::new("token badge"),
            ))
            .with_children(|badge| {
                badge.spawn((
                    Mesh2d(assets.badge_outline_mesh.clone()),
                    MeshMaterial2d(assets.badge_outline.clone()),
                    Transform::from_xyz(0.0, 0.0, -0.05),
                ));
                badge.spawn((
                    BadgeText,
                    TextFont::from_font_size(badge_font(&text)),
                    Text2d::new(text),
                    TextColor(colour),
                    Transform::from_xyz(0.0, 0.0, 0.1),
                ));
            });
    }
}

/// Hides the tokens a full place has no room to draw, the ones the token
/// filter hides (on their way out too), a token whose tween is still
/// waiting: drawn, it would sit on its transition before the tokens it came
/// from had arrived (DESIGN §4.4), and every canvas token while the drawing
/// follows the history, which draws its own discs.
#[allow(clippy::type_complexity)]
fn token_visibility(
    mut tokens: Query<
        (
            &mut Visibility,
            Has<TokenOverflow>,
            Has<FilteredOut>,
            Has<HiddenForHistory>,
            Option<&Tween>,
        ),
        Or<(With<TokenView>, With<Departing>, With<Entering>)>,
    >,
) {
    for (mut visibility, overflow, filtered, history, tween) in &mut tokens {
        let hidden = overflow || filtered || history || tween.is_some_and(Tween::is_waiting);
        let wanted = if hidden {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}

/// Keeps the count beside each place equal to what the net holds: `3
/// tokens`, or while a token filter is active `1 / 3 tokens`, the tokens
/// that match over all of them (DESIGN §3.6), and how many of them a firing
/// holds (DESIGN §3.19). While the drawing follows the history, the fold's
/// count, plainly: the filter does not know those tokens.
fn update_place_counts(
    net: NetReader,
    hidden: Res<HiddenTokens>,
    source: DrawingSource,
    places: Query<&PlaceView, Without<InPane>>,
    mut texts: Query<(&ChildOf, &mut Text2d), With<PlaceCountText>>,
    mut tally: Local<HeldTally>,
) {
    let net = net.view();
    let history = source.history();
    for (parent, mut text) in &mut texts {
        let Ok(view) = places.get(parent.parent()) else {
            continue;
        };
        let count = match history {
            Some(fold) => history_count(&net, fold, view.id),
            None => place_count(&hidden, &net, view.id, tally.of(&net, view.id)),
        };
        if text.0 != count {
            text.0 = count;
        }
    }
}

/// What the count beside a place says while the drawing follows the
/// history: the fold's count, plainly, a port's as a bare number. A subnet
/// place's tokens inside are not in the record, so its box says how many
/// there are now.
pub(crate) fn history_count(
    net: &NetView,
    fold: &petritype_activity::Activity,
    place: PlaceId,
) -> String {
    let count = fold.place(place).map_or(0, |p| p.count);
    match net.place(place).map(|info| info.kind) {
        Some(PlaceKind::Port(_)) => count.to_string(),
        Some(PlaceKind::Subnet) => {
            place_count(&HiddenTokens::default(), net, place, HeldInPlace::default())
        }
        _ => count_text(count),
    }
}

/// Draws every arc, and the outline of every place, as gizmos: immediate
/// mode, so a theme change is just a different colour next frame. The
/// arcs go to the [`ArcCamera`], under the nodes; the outlines stay on
/// top of the fills.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn draw_arcs(
    mut gizmos: Gizmos,
    mut arc_gizmos: Gizmos<ArcGizmos>,
    mut ghost_gizmos: Gizmos<GhostGizmos>,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    (arcs, reaches): (
        Query<&ArcView, Without<InPane>>,
        Query<&ReachArrow, Without<InPane>>,
    ),
    nodes: ArrowNodes,
    places: Query<(&GlobalTransform, &PlaceView, Option<&PlaceLine>), Without<InPane>>,
    cells: Query<(&GlobalTransform, &ReachCellView), Without<InPane>>,
    ghosts: Query<&GlobalTransform, (With<GhostView>, Without<InPane>)>,
) {
    let palette = theme.palette();
    draw_net(
        &mut gizmos,
        &mut arc_gizmos,
        &layout,
        &palette,
        arcs.iter().chain(reaches.iter().map(|reach| &reach.arrow)),
        &nodes,
        places.iter().map(|(at, view, line)| {
            (
                view.id,
                at.translation().truncate(),
                line.copied().unwrap_or_default(),
            )
        }),
        cells
            .iter()
            .map(|(at, cell)| (at.translation().truncate(), cell_radius(&layout, cell))),
        Vec2::ZERO,
    );
    draw_ghosts(
        &mut ghost_gizmos,
        &layout,
        &palette,
        ghosts.iter().map(|at| at.translation().truncate()),
    );
}

/// The radius of a cell of a place that holds nets, as the layout put it:
/// a port's.
pub(crate) fn cell_radius(layout: &Layout, cell: &ReachCellView) -> f32 {
    layout
        .reach_cell(cell.place, &cell.name)
        .map_or(layout.port_radius, |drawn| drawn.radius)
}

/// Draws one drawing's group frames and closed groups' boxes, dotted, and
/// its places' outlines, each by its [`PlaceLine`], and its cells' (with
/// `outlines`), and arcs (with `arcs_with`), its layout's positions
/// shifted by `origin`: the canvas's at the world's origin, a pane's at
/// its own.
///
/// Each arc is drawn through the points [`route::arrow`] gives for its
/// two nodes, read from their own translations, which are their layout
/// positions: the points a token travelling the arc moves through, so the
/// two cannot disagree (DESIGN §3.8). A closed group's arrow is drawn the
/// same way, from or to its box, and so is a reach's arrow
/// ([`ReachArrow::arrow`]), from or to its cell. A cell, given by its
/// centre and radius, is outlined solid, as a port in its subnet place's
/// box is (DESIGN §3.16).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn draw_net<'a, A: GizmoConfigGroup, B: GizmoConfigGroup>(
    outlines: &mut GizmoBuffer<A, ()>,
    arcs_with: &mut GizmoBuffer<B, ()>,
    layout: &Layout,
    palette: &Palette,
    arcs: impl Iterator<Item = &'a ArcView>,
    nodes: &ArrowNodes,
    places: impl Iterator<Item = (PlaceId, Vec2, PlaceLine)>,
    cells: impl Iterator<Item = (Vec2, f32)>,
    origin: Vec2,
) {
    // An open group's frame, dotted, under the nodes; a closed group's box,
    // dotted too, over its fill, in the places' outline colour, since it
    // stands for nodes (DESIGN §3.13).
    for name in layout.group_names() {
        if let Some(bounds) = layout.group_bounds(name).map(ToBevy::to_bevy) {
            dotted_rounded_rect(
                arcs_with,
                origin + bounds.center(),
                bounds.size(),
                FRAME_CORNER,
                palette.group_frame,
            );
        } else if let Some(drawn) = layout.group_box(name) {
            dotted_rounded_rect(
                outlines,
                origin + drawn.centre.to_bevy(),
                drawn.size.to_bevy(),
                drawn.corner_radius,
                palette.place_outline,
            );
        }
    }
    for (place, centre, line) in places {
        let colour = palette.place_outline;
        match line {
            PlaceLine::Solid => place_outline(outlines, layout, place, centre, 0.0, colour),
            PlaceLine::Dashed => {
                broken_place_outline(outlines, layout, place, centre, DASHED, colour)
            }
            PlaceLine::Dotted => {
                broken_place_outline(outlines, layout, place, centre, DOTTED, colour)
            }
        }
    }
    for (centre, radius) in cells {
        outlines
            .circle_2d(centre, radius, palette.place_outline)
            .resolution(OUTLINE_SEGMENTS);
    }
    for arc in arcs {
        let Some(points) = drawn_arrow(layout, arc, nodes) else {
            continue;
        };
        let points: Vec<Vec2> = points.into_iter().map(|point| origin + point).collect();
        draw_arc(arcs_with, arc.kind, &points, arc_colour(palette, arc));
    }
}

/// The gizmos a ghost's outline is drawn with, thin ([`GHOST_LINE_WIDTH`]),
/// on the places' render layer.
#[derive(Debug, Default, Reflect, GizmoConfigGroup)]
pub(crate) struct GhostGizmos;

/// Draws each ghost (DESIGN §3.13) at its centre in `ghosts`: one thin,
/// faint, solid circle of the ghost's radius, solid since a dashed one
/// would read as a place of a net declared exposed.
pub(crate) fn draw_ghosts<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    layout: &Layout,
    palette: &Palette,
    ghosts: impl Iterator<Item = Vec2>,
) {
    let outline = palette.place_outline.with_alpha(0.7);
    for centre in ghosts {
        gizmos
            .circle_2d(centre, layout.ghost_radius, outline)
            .resolution(OUTLINE_SEGMENTS);
    }
}

/// Draws the outline of `place` at `centre` broken by `pattern`, at the
/// place's own size, one outline and nothing beside it, the pattern fitted
/// to close round it without a seam ([`broken_round`]).
fn broken_place_outline<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    layout: &Layout,
    place: PlaceId,
    centre: Vec2,
    pattern: &[[f32; 2]],
    colour: Color,
) {
    let mut points: Vec<Vec2> = match layout.subnet_box(place) {
        Some(drawn) => rounded_outline(drawn.size.to_bevy(), drawn.corner_radius)
            .into_iter()
            .map(|point| centre + point)
            .collect(),
        None => {
            let radius = layout.radius_of_place(place).unwrap_or(layout.place_radius);
            (0..OUTLINE_SEGMENTS)
                .map(|k| {
                    let angle = std::f32::consts::TAU * k as f32 / OUTLINE_SEGMENTS as f32;
                    centre + Vec2::from_angle(angle) * radius
                })
                .collect()
        }
    };
    if let Some(&first) = points.first() {
        points.push(first);
    }
    broken_round(gizmos, &points, pattern, colour);
}

/// The outline of `place` at `centre`, grown by `grow` all round, solid: a
/// circle of the place's own radius (a port's circle's is smaller than a
/// place's), or a subnet place's box with its rounded corners (DESIGN
/// §3.12). What every ring around a place is drawn with: its outline, the
/// selection, a lit node, an outer touch.
pub(crate) fn place_outline<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    layout: &Layout,
    place: PlaceId,
    centre: Vec2,
    grow: f32,
    colour: Color,
) {
    match layout.subnet_box(place) {
        Some(drawn) => {
            gizmos
                .rounded_rect_2d(
                    Isometry2d::from_translation(centre),
                    drawn.size.to_bevy() + Vec2::splat(2.0 * grow),
                    colour,
                )
                .corner_radius(drawn.corner_radius + grow);
        }
        None => {
            let radius = layout.radius_of_place(place).unwrap_or(layout.place_radius);
            gizmos
                .circle_2d(centre, radius + grow, colour)
                .resolution(OUTLINE_SEGMENTS);
        }
    }
}

/// The entities an arc's arrow can end at, as [`drawn_arrow`] reads them:
/// where each is, and what it is, a place, a ghost, a closed group's box, a
/// cell of a place that holds nets, or else a transition.
pub(crate) type ArrowNodes<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        Option<&'static PlaceView>,
        Has<GhostView>,
        Option<&'static GroupView>,
        Option<&'static ReachCellView>,
    ),
>;

/// The points an arc is drawn through, in its drawing's own coordinates
/// (a pane's relative to its root): [`route::arrow`] between its two nodes,
/// fanned out from the others joining them by its [`Fan`](crate::Fan),
/// from their own translations, which are their layout positions, a closed
/// group's box at its centre (DESIGN §3.13). `None` for an arc whose nodes
/// are gone.
pub(crate) fn drawn_arrow(layout: &Layout, arc: &ArcView, nodes: &ArrowNodes) -> Option<Vec<Vec2>> {
    // Each place by its own shape: a port's circle is smaller than a
    // place's (DESIGN §3.12); a closed group's box by its size; a cell by
    // its circle (DESIGN §3.16).
    let shape_of = |(_, place, is_ghost, group, cell): (
        &Transform,
        Option<&PlaceView>,
        bool,
        Option<&GroupView>,
        Option<&ReachCellView>,
    )| {
        if is_ghost {
            Shape::Circle(layout.ghost_radius)
        } else if let Some(place) = place {
            Shape::place(layout, place.id)
        } else if let Some(cell) = cell {
            Shape::Circle(cell_radius(layout, cell))
        } else if let Some(drawn) = group.and_then(|group| layout.group_box(&group.name)) {
            Shape::Rect(drawn.size.to_bevy() / 2.0)
        } else {
            Shape::Box
        }
    };
    let from = nodes.get(arc.from).ok()?;
    let to = nodes.get(arc.to).ok()?;
    Some(route::arrow(
        layout,
        (from.0.translation.truncate(), shape_of(from)),
        (to.0.translation.truncate(), shape_of(to)),
        arc.back,
        arc.fan,
    ))
}

/// A ring in the theme's firing colour around every place of the canvas an
/// outer firing just touched, inside the inner net the canvas shows
/// (DESIGN §3.5), around every subnet place's box a firing inside it just
/// flashed ([`SubnetFlash`], DESIGN §3.12), and around every closed
/// group's box one of whose transitions just fired ([`GroupFlash`], DESIGN
/// §3.13); none while the drawing follows the history, the flash being a
/// live thing.
#[allow(clippy::type_complexity)]
fn draw_outer_flashes(
    mut gizmos: Gizmos,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    source: DrawingSource,
    places: Query<(&GlobalTransform, &PlaceView), (With<OuterFlash>, Without<InPane>)>,
    boxes: Query<(&GlobalTransform, &PlaceView), (With<SubnetFlash>, Without<InPane>)>,
    groups: Query<&GroupView, (With<GroupFlash>, Without<InPane>)>,
) {
    if source.follows_history() {
        return;
    }
    let colour = theme.palette().firing();
    for view in &groups {
        for k in 0..2 {
            group_outline(
                &mut gizmos,
                &layout,
                &view.name,
                Vec2::ZERO,
                9.0 + k as f32,
                colour,
            );
        }
    }
    for (at, view) in places.iter().chain(&boxes) {
        outer_ring(
            &mut gizmos,
            &layout,
            view.id,
            at.translation().truncate(),
            colour,
        );
    }
}

/// The words under the box of a transition whose abandoned function has
/// not returned.
pub(crate) const NOT_RETURNED: &str = "not returned";

/// How far outside a transition's box the outline of one whose abandoned
/// function has not returned is drawn: outside the legend's lit outline.
pub(crate) const ABANDONED_GROW: f32 = 8.0;
/// How far inside a transition's box the outermost line of the outline of
/// one that is waiting is drawn, and how many lines, a unit apart, make the
/// outline: a band along the inside of the box's edge, clear of the rings
/// drawn outside it.
const WAITING_INSET: f32 = 1.0;
const WAITING_LINES: usize = 3;

/// Outlines every canvas transition that is enabled and not launching
/// ([`TransitionState::Waiting`]), whatever the reason: its box is filled
/// as an idle one is, and outlined just inside its edge in the enabled
/// colour, opaque ([`waiting_outline`]), the one look between idle and lit
/// (DESIGN §3.18). None while the drawing takes its fills from a model,
/// under the decay or from the history, which draws no enabled colour
/// either.
fn draw_waiting(
    mut gizmos: Gizmos,
    theme: Res<Theme>,
    layout: Res<LayoutRes>,
    source: DrawingSource,
    transitions: Query<(&TransitionView, &GlobalTransform), Without<InPane>>,
) {
    if source.get().is_some() {
        return;
    }
    let colour = waiting_colour(&theme.palette());
    let size = layout.transition_size.to_bevy();
    for (view, at) in &transitions {
        if view.state == TransitionState::Waiting {
            waiting_outline(&mut gizmos, at.translation().truncate(), size, colour);
        }
    }
}

/// The colour of a waiting transition's outline: the enabled fill, opaque.
pub(crate) fn waiting_colour(palette: &Palette) -> Color {
    palette.transition_enabled.with_alpha(1.0)
}

/// The outline [`draw_waiting`] draws inside a transition's box of `size`
/// at `centre`, on the canvas and in a pane alike: [`WAITING_LINES`] lines
/// a unit apart, the outermost [`WAITING_INSET`] inside the box.
pub(crate) fn waiting_outline<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    centre: Vec2,
    size: Vec2,
    colour: Color,
) {
    for k in 0..WAITING_LINES {
        let inset = WAITING_INSET + k as f32;
        gizmos.rect_2d(centre, size - Vec2::splat(2.0 * inset), colour);
    }
}

/// Outlines the box of every transition of the canvas drawn
/// [`TransitionState::Reserved`] in dashes, in
/// [`Palette::held_reserved`], just inside its edge ([`dashed_outline`]):
/// with its fill, the look of a transition that waits for someone, apart
/// from a running one's by more than its colour. None while the drawing
/// takes its fills from a model.
fn draw_reserved(
    mut gizmos: Gizmos,
    theme: Res<Theme>,
    layout: Res<LayoutRes>,
    source: DrawingSource,
    transitions: Query<(&TransitionView, &GlobalTransform), Without<InPane>>,
) {
    if source.get().is_some() {
        return;
    }
    let colour = theme.palette().held_reserved;
    let size = layout.transition_size.to_bevy();
    for (view, at) in &transitions {
        if view.state == TransitionState::Reserved {
            dashed_outline(&mut gizmos, at.translation().truncate(), size, colour);
        }
    }
}

/// How long each dash of [`dashed_outline`] is, and each gap, in world
/// units.
const OUTLINE_DASH: f32 = 6.0;

/// A dashed outline [`WAITING_INSET`] inside a box of `size` at
/// `centre`: dashes of [`OUTLINE_DASH`] with gaps as long, along each side.
pub(crate) fn dashed_outline<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    centre: Vec2,
    size: Vec2,
    colour: Color,
) {
    let half = size / 2.0 - Vec2::splat(WAITING_INSET);
    let corners = [
        centre + Vec2::new(-half.x, -half.y),
        centre + Vec2::new(half.x, -half.y),
        centre + Vec2::new(half.x, half.y),
        centre + Vec2::new(-half.x, half.y),
    ];
    for k in 0..4 {
        let (from, to) = (corners[k], corners[(k + 1) % 4]);
        let length = from.distance(to);
        let along = (to - from).normalize_or_zero();
        let mut at = 0.0;
        while at < length {
            let end = (at + OUTLINE_DASH).min(length);
            gizmos.line_2d(from + along * at, from + along * end, colour);
            at += 2.0 * OUTLINE_DASH;
        }
    }
}

/// The colour of the ring round a token a firing holds
/// ([`HeldMark`]): a reservation's, or a running firing's.
pub(crate) fn held_colour(palette: &Palette, reserved: bool) -> Color {
    if reserved {
        palette.held_reserved
    } else {
        palette.held_running
    }
}

/// How far outside a token's room its held ring is drawn, in world units,
/// clear of the ring of a token that holds nets.
const HELD_RING_GAP: f32 = 2.0;

/// How many dashes the ring of a token a reservation holds has.
const HELD_DASHES: u32 = 8;

/// The radius of the ring round a token a firing holds, for a drawing laid
/// out by `layout`: just outside the room it gives a token.
pub(crate) fn held_ring_radius(layout: &Layout) -> f32 {
    token_room(layout) + HELD_RING_GAP
}

/// The ring round a token a firing holds, at `centre`, of `radius`, in
/// `colour`: in dashes for a reservation, `reserved`, and solid for a
/// firing in flight, so that the two read apart by more than their colour.
pub(crate) fn held_ring<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    centre: Vec2,
    radius: f32,
    colour: Color,
    reserved: bool,
) {
    if reserved {
        let dash = std::f32::consts::TAU / (2 * HELD_DASHES) as f32;
        for k in 0..HELD_DASHES {
            let turn = Rot2::radians(2.0 * dash * k as f32);
            gizmos.arc_2d(Isometry2d::new(centre, turn), dash, radius, colour);
        }
    } else {
        gizmos.circle_2d(Isometry2d::from_translation(centre), radius, colour);
    }
}

/// The outline round the box of a transition, `size` laid out, at
/// `centre`, that holds the token under the pointer, in its ring's colour.
pub(crate) fn holder_outline<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    centre: Vec2,
    size: Vec2,
    colour: Color,
) {
    gizmos.rect_2d(centre, size + Vec2::splat(2.0 * HELD_RING_GAP), colour);
}

/// The transitions of the canvas lit because the token under the pointer
/// is held by their firings ([`HeldMark::transitions`]); empty otherwise.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct HoldersLit(pub Vec<petritype::TransitionId>);

/// Lights the transitions that hold the token under the pointer, when a
/// firing holds it ([`HoldersLit`]).
fn light_holders(
    mut commands: Commands,
    hovered: Option<Res<Hovered>>,
    lit: Option<ResMut<HoldersLit>>,
    tokens: Query<(&TokenView, &HeldMark), Without<InPane>>,
) {
    let wanted = match hovered.as_deref() {
        Some(Hovered(Selection::Token { place, token })) => tokens
            .iter()
            .find(|(view, _)| view.id == *token && view.place == *place)
            .map(|(_, mark)| mark.transitions.clone())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    match lit {
        Some(mut lit) if lit.0 != wanted => lit.0 = wanted,
        Some(_) => {}
        None => commands.insert_resource(HoldersLit(wanted)),
    }
}

/// Rings every token of the canvas a firing holds ([`HeldMark`]), over
/// the room the layout gives a token: solid in
/// [`Palette::held_running`] for a firing in flight, in dashes in
/// [`Palette::held_reserved`] for a reservation, so that the two read apart
/// by more than their colour; and outlines each transition
/// [`HoldersLit`] names in the colour of the hovered token's ring. A token
/// not drawn (filtered out, or past the tokens its place draws) is not ringed.
#[allow(clippy::too_many_arguments)]
fn draw_held_marks(
    mut gizmos: Gizmos,
    theme: Res<Theme>,
    layout: Res<LayoutRes>,
    hovered: Option<Res<Hovered>>,
    lit: Option<Res<HoldersLit>>,
    index: Res<ViewIndex>,
    tokens: Query<
        (
            &TokenView,
            &HeldMark,
            &GlobalTransform,
            &InheritedVisibility,
        ),
        Without<InPane>,
    >,
    boxes: Query<&GlobalTransform, With<TransitionView>>,
) {
    let palette = theme.palette();
    let radius = held_ring_radius(&layout);
    let mut hovered_ring = None;
    for (view, mark, at, visible) in &tokens {
        if !visible.get() {
            continue;
        }
        let centre = at.translation().truncate();
        let colour = held_colour(&palette, mark.reserved);
        if matches!(hovered.as_deref(), Some(Hovered(Selection::Token { token, .. })) if *token == view.id)
        {
            hovered_ring = Some(colour);
        }
        held_ring(&mut gizmos, centre, radius, colour, mark.reserved);
    }
    let (Some(lit), Some(colour)) = (lit, hovered_ring) else {
        return;
    };
    let size = layout.transition_size.to_bevy();
    for transition in &lit.0 {
        if let Some(at) = index
            .transitions
            .get(transition)
            .and_then(|entity| boxes.get(*entity).ok())
        {
            holder_outline(&mut gizmos, at.translation().truncate(), size, colour);
        }
    }
}

/// The number beside a token more than one firing holds: how many do
/// ([`HeldMark::holders`]), a child of the token, so that it moves and
/// hides with it.
#[derive(Component, Debug)]
pub struct HeldCount;

/// Puts the number of its holders beside a token more than one firing
/// holds, keeps it to the count, and takes it off one held by one or none:
/// on the canvas and in a pane, by the layout of the drawing it is in.
fn count_holders(
    mut commands: Commands,
    theme: Res<Theme>,
    layout: Res<LayoutRes>,
    marked: Query<(Entity, &HeldMark, Option<&InPane>), Changed<HeldMark>>,
    marks: Query<&HeldMark>,
    mut counts: Query<(Entity, &ChildOf, &mut Text2d), With<HeldCount>>,
    panes: Query<&crate::pane::Pane>,
) {
    let mut shown: HashSet<Entity> = HashSet::new();
    for (count, parent, mut text) in &mut counts {
        match marks.get(parent.parent()) {
            Ok(mark) if mark.holders > 1 => {
                let wanted = mark.holders.to_string();
                if text.0 != wanted {
                    text.0 = wanted;
                }
                shown.insert(parent.parent());
            }
            _ => commands.entity(count).despawn(),
        }
    }
    let palette = theme.palette();
    let canvas = held_ring_radius(&layout);
    for (entity, mark, in_pane) in &marked {
        if mark.holders > 1 && !shown.contains(&entity) {
            let room = match in_pane.and_then(|in_pane| panes.get(in_pane.0).ok()) {
                Some(pane) => held_ring_radius(pane.layout()),
                None => canvas,
            };
            commands.spawn((
                HeldCount,
                Text2d::new(mark.holders.to_string()),
                TextFont::from_font_size(BADGE_FONT),
                TextColor(held_colour(&palette, mark.reserved)),
                Transform::from_xyz(room, room, BADGE_Z),
                Visibility::Inherited,
                ChildOf(entity),
                Name::new("held count"),
            ));
        }
    }
}

/// The words [`NOT_RETURNED`] under a transition's box, a child of its
/// entity, while its abandoned function has not returned.
#[derive(Component, Debug)]
pub(crate) struct NotReturnedMark;

/// The line `due 06:30` under the box of a timed transition that waits for
/// the clock, a child of its entity, while it waits.
#[derive(Component, Debug)]
pub(crate) struct DueMark;

/// Puts `due 06:30` ([`crate::clock::due_words`]) under the box of every
/// transition of the canvas or of a pane (the side panel's, an inner
/// window's) that waits for the clock, drawn waiting and not yet due by the
/// clock's reading, where `not returned` goes, or under it where that is
/// there too; nothing for one that is due. None for one hidden in a closed
/// group, nor while the canvas's drawing, or the pane, follows the history.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn mark_due(
    mut commands: Commands,
    net: NetReader,
    abandoned: Res<Abandoned>,
    inner: InnerNets,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    source: DrawingSource,
    (panes, folds): (Query<&Pane>, Option<Res<crate::pane_history::PaneFolds>>),
    transitions: Query<(Entity, &TransitionView, Option<&Children>, Option<&InPane>)>,
    mut marks: Query<(&mut Text2d, &mut TextColor, &mut Transform), With<DueMark>>,
) {
    let canvas = net.view();
    let canvas_running = match Within::canvas(inner.get()) {
        Some(within) => abandoned.transitions(&within),
        None => Vec::new(),
    };
    // A pane's net, its abandoned functions that have not returned and its
    // layout, while it does not follow the history.
    let of_pane = |root: Entity| {
        let pane = panes.get(root).ok()?;
        let view = pane.built()?;
        if folds
            .as_ref()
            .is_some_and(|folds| folds.of_view(view).is_some())
        {
            return None;
        }
        let net = inner.get()?.net_view(view)?;
        let running = Within::of(inner.get(), Some(view))
            .map(|within| abandoned.transitions(&within))
            .unwrap_or_default();
        Some((net, running, pane.layout()))
    };
    let colour = due_colour(&theme.palette());
    for (entity, view, children, in_pane) in &transitions {
        let drawn = match in_pane {
            None => {
                (!source.follows_history()).then(|| (canvas, canvas_running.clone(), &**layout))
            }
            Some(in_pane) => of_pane(in_pane.0),
        };
        let layout = drawn.as_ref().map_or(&**layout, |(_, _, layout)| *layout);
        let running = drawn
            .as_ref()
            .is_some_and(|(_, running, _)| running.contains(&view.id));
        let wanted = drawn
            .as_ref()
            .filter(|_| {
                view.state == TransitionState::Waiting
                    && layout
                        .hidden_in(crate::LayoutNode::Transition(view.id))
                        .is_none()
            })
            .and_then(|(net, _, _)| {
                let reading = net.reading();
                net.due(view.id)
                    .filter(|due| *due > reading)
                    .map(|due| crate::clock::due_words(due, reading))
            });
        // Where `not returned` goes, or a row under it while it is there.
        let below = -(layout.transition_size.y / 2.0 + 0.6 * ROW_FONT + 4.0)
            - if running { 1.2 * ROW_FONT } else { 0.0 };
        let mark =
            children.and_then(|children| children.iter().find(|child| marks.contains(*child)));
        match (wanted, mark) {
            (Some(words), None) => {
                commands.spawn((
                    Text2d::new(words),
                    TextFont::from_font_size(ROW_FONT),
                    TextColor(colour),
                    Transform::from_xyz(0.0, below, 1.0),
                    DueMark,
                    ChildOf(entity),
                    Name::new("transition due"),
                ));
            }
            (None, Some(mark)) => commands.entity(mark).despawn(),
            (Some(words), Some(mark)) => {
                if let Ok((mut text, mut text_colour, mut at)) = marks.get_mut(mark) {
                    if text.0 != words {
                        text.0 = words;
                    }
                    if text_colour.0 != colour {
                        text_colour.0 = colour;
                    }
                    if at.translation.y != below {
                        at.translation.y = below;
                    }
                }
            }
            (None, None) => {}
        }
    }
}

/// The colour of the line under the box of a transition that waits for
/// the clock: the label colour, as the box's rows.
pub(crate) fn due_colour(palette: &Palette) -> Color {
    palette.label
}

/// An outline in the failure colour around the box of every transition of
/// the canvas whose abandoned function has not returned, until it returns:
/// till then the net launches nothing (DESIGN §5). Around a closed
/// group's box for one hidden in it; none while the drawing follows the
/// history, the function being a live thing.
#[allow(clippy::too_many_arguments)]
fn draw_abandoned(
    mut gizmos: Gizmos,
    abandoned: Res<Abandoned>,
    inner: InnerNets,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    source: DrawingSource,
    index: Res<ViewIndex>,
    nodes: Query<&GlobalTransform>,
) {
    if source.follows_history() || !abandoned.refusing() {
        return;
    }
    let Some(within) = Within::canvas(inner.get()) else {
        return;
    };
    let colour = theme.palette().transition_failed;
    for transition in abandoned.transitions(&within) {
        if let Some(group) = layout.hidden_in(crate::LayoutNode::Transition(transition)) {
            for k in 0..2 {
                group_outline(
                    &mut gizmos,
                    &layout,
                    group,
                    Vec2::ZERO,
                    ABANDONED_GROW + k as f32,
                    colour,
                );
            }
            continue;
        }
        let Some(at) = index
            .transitions
            .get(&transition)
            .and_then(|&entity| nodes.get(entity).ok())
        else {
            continue;
        };
        abandoned_outline(
            &mut gizmos,
            at.translation().truncate(),
            layout.transition_size.to_bevy(),
            colour,
        );
    }
}

/// The outline [`draw_abandoned`] draws around a transition's box of
/// `size` at `centre`: two lines, [`ABANDONED_GROW`] outside the box and a
/// unit beyond.
pub(crate) fn abandoned_outline<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    centre: Vec2,
    size: Vec2,
    colour: Color,
) {
    for k in 0..2 {
        gizmos.rect_2d(
            centre,
            size + Vec2::splat(2.0 * (ABANDONED_GROW + k as f32)),
            colour,
        );
    }
}

/// Puts [`NOT_RETURNED`] under the box of every transition of the canvas
/// or of a pane whose abandoned function has not returned, in the failure
/// colour, and takes it away when the function returns; none for a
/// transition hidden in a closed group, nor while the canvas's drawing, or
/// the pane, follows the history. The box's rows are sized once for the
/// whole net, so the words go under it, not in it.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn mark_not_returned(
    mut commands: Commands,
    abandoned: Res<Abandoned>,
    inner: InnerNets,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    source: DrawingSource,
    (panes, folds): (Query<&Pane>, Option<Res<crate::pane_history::PaneFolds>>),
    transitions: Query<(Entity, &TransitionView, Option<&Children>, Option<&InPane>)>,
    mut marks: Query<(&mut TextColor, &mut Transform), With<NotReturnedMark>>,
) {
    // The abandoned functions that have not returned and the layout, of the
    // canvas's net or of a pane's.
    let canvas = match Within::canvas(inner.get()) {
        Some(within) if !source.follows_history() => abandoned.transitions(&within),
        _ => Vec::new(),
    };
    let of_pane = |root: Entity| -> Option<(Vec<petritype::TransitionId>, &Layout)> {
        let pane = panes.get(root).ok()?;
        let view = pane.built()?;
        let running = match Within::of(inner.get(), Some(view)) {
            Some(within)
                if folds
                    .as_ref()
                    .is_none_or(|folds| folds.of_view(view).is_none()) =>
            {
                abandoned.transitions(&within)
            }
            _ => Vec::new(),
        };
        Some((running, pane.layout()))
    };
    let colour = theme.palette().transition_failed;
    for (entity, view, children, in_pane) in &transitions {
        let (running, layout) = match in_pane {
            None => (canvas.clone(), &**layout),
            Some(in_pane) => match of_pane(in_pane.0) {
                Some(drawn) => drawn,
                None => (Vec::new(), &**layout),
            },
        };
        let below = -(layout.transition_size.y / 2.0 + 0.6 * ROW_FONT + 4.0);
        let wanted = running.contains(&view.id)
            && layout
                .hidden_in(crate::LayoutNode::Transition(view.id))
                .is_none();
        let mark =
            children.and_then(|children| children.iter().find(|child| marks.contains(*child)));
        match (wanted, mark) {
            (true, None) => {
                commands.spawn((
                    Text2d::new(NOT_RETURNED),
                    TextFont::from_font_size(ROW_FONT),
                    TextColor(colour),
                    Transform::from_xyz(0.0, below, 1.0),
                    NotReturnedMark,
                    ChildOf(entity),
                    Name::new("transition not returned"),
                ));
            }
            (false, Some(mark)) => commands.entity(mark).despawn(),
            (true, Some(mark)) => {
                if let Ok((mut text_colour, mut at)) = marks.get_mut(mark) {
                    if text_colour.0 != colour {
                        text_colour.0 = colour;
                    }
                    if at.translation.y != below {
                        at.translation.y = below;
                    }
                }
            }
            (false, None) => {}
        }
    }
}

/// The ring an outer touch, or a firing inside a subnet place, puts around
/// a place, by its own shape.
pub(crate) fn outer_ring<G: GizmoConfigGroup>(
    gizmos: &mut Gizmos<G>,
    layout: &Layout,
    place: PlaceId,
    centre: Vec2,
    colour: Color,
) {
    for k in 0..2 {
        place_outline(gizmos, layout, place, centre, 9.0 + k as f32, colour);
    }
}

/// Dashes, [`DASH`] on and [`DASH`] off: the line of an arc with a filter and the
/// outline of a place of a net declared exposed, the libraries' Graphviz
/// `dashed`.
pub(crate) const DASHED: &[[f32; 2]] = &[[DASH, DASH]];
/// Dots, [`DOT`] on and [`DOT_GAP`] off: the line of an arc whose tokens stay, a port's
/// outline and a group's frame, the libraries' Graphviz `dotted`.
pub(crate) const DOTTED: &[[f32; 2]] = &[[DOT, DOT_GAP]];

/// Draws the closed polyline through `points`, its first point again last,
/// broken by `pattern` with every length stretched or shrunk alike so that
/// a whole number of its periods, at least one, goes round it: the pattern
/// closes where it starts, without a seam.
fn broken_round<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    points: &[Vec2],
    pattern: &[[f32; 2]],
    colour: Color,
) {
    let perimeter: f32 = points
        .windows(2)
        .map(|pair| pair[0].distance(pair[1]))
        .sum();
    let period: f32 = pattern.iter().flatten().sum();
    if perimeter <= 0.0 || period <= 0.0 {
        return;
    }
    let scale = perimeter / ((perimeter / period).round().max(1.0) * period);
    let fitted: Vec<[f32; 2]> = pattern
        .iter()
        .map(|[stroke, gap]| [stroke * scale, gap * scale])
        .collect();
    broken(gizmos, points, &fitted, colour);
}

/// Draws the polyline through `points` broken by `pattern`: each pair a
/// stroke drawn and the gap after it, the pairs in turn and then again
/// from the first, carried across its corners. Every length must be above
/// zero.
pub(crate) fn broken<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    points: &[Vec2],
    pattern: &[[f32; 2]],
    colour: Color,
) {
    if pattern.is_empty()
        || pattern
            .iter()
            .flatten()
            .any(|&part| !part.is_finite() || part <= 0.0)
    {
        return;
    }
    // Which length of the pattern the pen is in, a stroke at an even
    // count and a gap at an odd one, and how far into it.
    let mut at = 0;
    let mut into = 0.0;
    let length = |at: usize| pattern[at / 2][at % 2];
    for pair in points.windows(2) {
        let (mut from, to) = (pair[0], pair[1]);
        if !from.is_finite() || !to.is_finite() {
            continue;
        }
        let mut left = from.distance(to);
        if !left.is_finite() {
            continue;
        }
        let direction = (to - from).normalize_or_zero();
        if direction == Vec2::ZERO {
            continue;
        }
        while left > 0.0 {
            let step = (length(at) - into).min(left);
            let remaining = left - step;
            if !step.is_finite() || step <= 0.0 || !remaining.is_finite() || remaining >= left {
                break;
            }
            let next = from + direction * step;
            if !next.is_finite() {
                break;
            }
            // A stroke rounding leaves at a closed outline's end is no stroke.
            if at % 2 == 0 && step > 1e-3 {
                gizmos.line_2d(from, next, colour);
            }
            into += step;
            left = remaining;
            from = next;
            if into >= length(at) {
                into = 0.0;
                at = (at + 1) % (2 * pattern.len());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::ecs::system::RunSystemOnce;
    use petritype::{Count, PlaceId, TokenId, TransitionId};

    use super::*;
    use crate::view::{ArcViewKind, Fan, InputArc, InputDoes};

    fn token(world: &mut World, tween: Option<Tween>, overflow: bool) -> Entity {
        let mut entity = world.spawn((
            TokenView {
                id: TokenId::new(0),
                place: PlaceId::new(0),
                label: String::new(),
                inner_count: None,
            },
            Visibility::Inherited,
        ));
        if let Some(tween) = tween {
            entity.insert(tween);
        }
        if overflow {
            entity.insert(TokenOverflow);
        }
        entity.id()
    }

    /// The text on `token`'s badge, if it has one.
    fn badge_on(world: &mut World, token: Entity) -> Option<String> {
        let children: Vec<Entity> = world
            .get::<Children>(token)
            .map(|c| c.iter().collect())
            .unwrap_or_default();
        let badge = children
            .into_iter()
            .find(|child| world.get::<TokenBadge>(*child).is_some())?;
        let parts: Vec<Entity> = world
            .get::<Children>(badge)
            .map(|c| c.iter().collect())
            .unwrap_or_default();
        parts
            .into_iter()
            .find_map(|part| world.get::<Text2d>(part).map(|text| text.0.clone()))
    }

    #[test]
    fn a_box_is_filled_with_rounded_corners_and_its_counts_say_what_is_inside() {
        use bevy::mesh::VertexAttributeValues;
        let mesh = rounded_box_mesh(Vec2::new(200.0, 80.0), 12.0);
        let Some(VertexAttributeValues::Float32x3(points)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("positions");
        };
        let (mut low, mut high) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        for [x, y, _] in points {
            low = low.min(Vec2::new(*x, *y));
            high = high.max(Vec2::new(*x, *y));
        }
        assert!((low - Vec2::new(-100.0, -40.0)).length() < 1e-3);
        assert!((high - Vec2::new(100.0, 40.0)).length() < 1e-3);
        // No point reaches a corner of the square: they are rounded.
        assert!(
            points
                .iter()
                .all(|[x, y, _]| x.abs() < 100.0 - 1.0 || y.abs() < 40.0 - 1.0)
        );

        // `levels` once every hero has cleared level 1: all three in its
        // exit hall, none at the door.
        let mut net = crate::levels_net::build_levels().expect("the levels build");
        for _ in 0..12 {
            let fired = net
                .fire_with(None, petritype::Launch::WAIT)
                .expect("a firing launches")
                .expect("a firing");
            assert!(
                fired.outcome().is_some_and(petritype::Outcome::landed),
                "no transition function fails"
            );
        }
        let door = net.place_named("Door").expect("the door");
        let level_1 = net.place_named("Level 1").expect("level 1");
        let exit_hall = net
            .port_ref::<crate::levels_net::Hero>(level_1, "Exit Hall")
            .expect("its exit hall")
            .id();
        let view = NetView::of_local(&net);
        let hidden = HiddenTokens::default();
        let count = |place| place_count(&hidden, &view, place, view.held_in(place));
        assert_eq!(count(level_1), "3 tokens");
        assert_eq!(count(exit_hall), "3", "a bare number");
        assert_eq!(count(door), "0 tokens");
    }

    /// Whether `token` has the ring of a token that holds nets.
    fn ringed(world: &World, token: Entity) -> bool {
        world
            .get::<Children>(token)
            .is_some_and(|children| children.iter().any(|c| world.get::<NetsRing>(c).is_some()))
    }

    /// How many entities of the kind `C` there are.
    fn how_many<C: Component>(world: &mut World) -> usize {
        world.query_filtered::<(), With<C>>().iter(world).count()
    }

    /// The canvas's token `id` in place 0, holding nets with `inner_count`
    /// tokens between them, indexed as the mirror indexes it.
    fn indexed_token(world: &mut World, id: u64, inner_count: Option<usize>, at: Vec2) -> Entity {
        let entity = world
            .spawn((
                TokenView {
                    id: TokenId::new(id),
                    place: PlaceId::new(0),
                    label: String::new(),
                    inner_count,
                },
                Transform::from_translation(at.extend(crate::mirror::TOKEN_Z)),
                Visibility::Inherited,
            ))
            .id();
        world
            .resource_mut::<ViewIndex>()
            .tokens
            .insert(TokenId::new(id), entity);
        entity
    }

    /// A world with what the ring and the badge read: no handles, nothing
    /// hovered or selected, no pane.
    fn badge_world() -> World {
        let mut world = World::new();
        world.init_resource::<Theme>();
        world.init_resource::<LayoutRes>();
        world.init_resource::<ViewIndex>();
        world.init_resource::<Selection>();
        world.init_resource::<Hovered>();
        world.init_resource::<SidePanel>();
        world.init_resource::<PaneHover>();
        world.insert_resource(ViewAssets::blank());
        world
    }

    /// Rings and badges the tokens of `world`, as `RenderPlugin` does each
    /// frame.
    fn draw_rings_and_badges(world: &mut World) {
        world.run_system_once(ring_tokens).unwrap();
        world.run_system_once(show_badges).unwrap();
    }

    #[test]
    fn a_token_that_holds_nets_is_ringed_and_shows_its_badge_only_while_hovered_or_selected() {
        let mut world = badge_world();
        let plain = indexed_token(&mut world, 1, None, Vec2::ZERO);
        let bus = indexed_token(&mut world, 2, Some(3), Vec2::new(13.0, 0.0));
        let on = |token: u64| Selection::Token {
            place: PlaceId::new(0),
            token: TokenId::new(token),
        };
        draw_rings_and_badges(&mut world);
        assert!(ringed(&world, bus), "a token that holds nets is ringed");
        assert!(!ringed(&world, plain), "a token without nets is not");
        assert_eq!(badge_on(&mut world, bus), None, "at rest, no count");
        assert!(world.get::<CountShown>(bus).is_none());

        // Hovered: the badge, and the token says so, for the click.
        world.resource_mut::<Hovered>().0 = on(2);
        draw_rings_and_badges(&mut world);
        assert_eq!(badge_on(&mut world, bus).as_deref(), Some("3"));
        assert!(world.get::<CountShown>(bus).is_some());
        // The pointer moves to the plain token: the badge goes, and the
        // plain token has none to show.
        world.resource_mut::<Hovered>().0 = on(1);
        draw_rings_and_badges(&mut world);
        assert_eq!(badge_on(&mut world, bus), None);
        assert_eq!(badge_on(&mut world, plain), None);
        assert!(world.get::<CountShown>(bus).is_none());
        world.resource_mut::<Hovered>().0 = Selection::None;

        // Selected: the badge, which follows the count.
        *world.resource_mut::<Selection>() = on(2);
        draw_rings_and_badges(&mut world);
        assert_eq!(badge_on(&mut world, bus).as_deref(), Some("3"));
        world.get_mut::<TokenView>(bus).unwrap().inner_count = Some(140);
        draw_rings_and_badges(&mut world);
        assert_eq!(badge_on(&mut world, bus).as_deref(), Some("99+"));
        assert_eq!(how_many::<TokenBadge>(&mut world), 1, "one badge");
        // The selection moves on: it goes.
        *world.resource_mut::<Selection>() = on(1);
        draw_rings_and_badges(&mut world);
        assert_eq!(badge_on(&mut world, bus), None);

        // Selected while it stops holding nets: ring and badge go; and come
        // back when it starts again.
        *world.resource_mut::<Selection>() = on(2);
        draw_rings_and_badges(&mut world);
        world.get_mut::<TokenView>(bus).unwrap().inner_count = None;
        draw_rings_and_badges(&mut world);
        assert!(!ringed(&world, bus), "no nets, no ring");
        assert_eq!(badge_on(&mut world, bus), None, "no nets, no badge");
        world.get_mut::<TokenView>(bus).unwrap().inner_count = Some(1);
        draw_rings_and_badges(&mut world);
        assert!(ringed(&world, bus));
        assert_eq!(badge_on(&mut world, bus).as_deref(), Some("1"));

        // Its entity going takes its ring and badge with it.
        world.despawn(bus);
        draw_rings_and_badges(&mut world);
        assert_eq!(how_many::<NetsRing>(&mut world), 0);
        assert_eq!(how_many::<TokenBadge>(&mut world), 0);
        assert_eq!(how_many::<BadgeText>(&mut world), 0);
    }

    #[test]
    fn five_ringed_tokens_in_one_place_overlap_nowhere_and_each_is_picked_at_its_own_centre() {
        use crate::selection::pick;
        use bevy::mesh::VertexAttributeValues;

        let layout = Layout::default();
        let mut meshes = Assets::<Mesh>::default();
        let mut materials = Assets::<ColorMaterial>::default();
        let palette = Theme::default().palette();
        let assets = ViewAssets::new(&mut meshes, &mut materials, &layout, &palette);
        // How far a mesh reaches from its centre, as drawn.
        let reach = |handle: &Handle<Mesh>| {
            let Some(VertexAttributeValues::Float32x3(points)) = meshes
                .get(handle)
                .expect("a mesh")
                .attribute(Mesh::ATTRIBUTE_POSITION)
            else {
                panic!("positions");
            };
            points
                .iter()
                .map(|[x, y, _]| Vec2::new(*x, *y).length())
                .fold(0.0, f32::max)
        };
        let room = token_room(&layout);
        let ring = nets_ring(&layout);
        assert!(
            ring.inner_circle.radius < layout.token_radius
                && layout.token_radius < ring.outer_circle.radius,
            "round the token's rim: {ring:?}"
        );
        assert!((ring.thickness() - RING_WIDTH).abs() < 1e-4);
        assert!(reach(&assets.nets_ring_mesh) <= room + 1e-4);
        assert!(reach(&assets.token_mesh) <= room + 1e-4);
        // Every two slots of a place are two rooms apart or more.
        let slots: Vec<Vec2> = (0..TOKENS_DRAWN)
            .map(|k| layout.token_offset(k).expect("a slot").to_bevy())
            .collect();
        for (k, a) in slots.iter().enumerate() {
            for b in &slots[k + 1..] {
                assert!(a.distance(*b) >= 2.0 * room - 1e-4, "{a} and {b}");
            }
        }

        // Five in a place: each ringed and nothing else at rest.
        let mut world = badge_world();
        let five: Vec<Entity> = (0..5)
            .map(|k| indexed_token(&mut world, k as u64, Some(3), slots[k]))
            .collect();
        draw_rings_and_badges(&mut world);
        for token in &five {
            let children: Vec<Entity> = world
                .get::<Children>(*token)
                .map(|c| c.iter().collect())
                .unwrap_or_default();
            assert_eq!(children.len(), 1, "only its ring");
            assert!(world.get::<NetsRing>(children[0]).is_some());
        }
        assert_eq!(how_many::<TokenBadge>(&mut world), 0);

        // Each is picked at its centre, and at its ring's edge toward its
        // nearest neighbour.
        let drawn: Vec<(PlaceId, TokenId, Vec2, bool)> = (0..5)
            .map(|k| (PlaceId::new(0), TokenId::new(k as u64), slots[k], false))
            .collect();
        let at = |world: Vec2| {
            pick(
                &layout,
                world,
                drawn.iter().copied(),
                std::iter::empty(),
                std::iter::empty(),
                std::iter::empty(),
            )
        };
        for (k, centre) in slots.iter().take(5).enumerate() {
            let token = Selection::Token {
                place: PlaceId::new(0),
                token: TokenId::new(k as u64),
            };
            assert_eq!(at(*centre), token);
            let nearest = slots
                .iter()
                .take(5)
                .filter(|other| *other != centre)
                .min_by(|a, b| a.distance(*centre).total_cmp(&b.distance(*centre)))
                .expect("a neighbour");
            let edge = *centre + (*nearest - *centre).normalize() * (room - 0.05);
            assert_eq!(at(edge), token, "the edge of its ring is its own");
        }
    }

    #[test]
    fn a_fading_history_disc_takes_a_material_of_its_own_and_the_shared_one_again_once_whole() {
        use crate::history_view::Shown;

        let mut world = World::new();
        world.init_resource::<Theme>();
        world.init_resource::<Time>();
        world.init_resource::<Assets<ColorMaterial>>();
        let token = Theme::default().palette().token;
        let shared = world
            .resource_mut::<Assets<ColorMaterial>>()
            .add(ColorMaterial::from_color(token));
        world.insert_resource(ViewAssets {
            token: shared.clone(),
            ..ViewAssets::blank()
        });
        let second = Duration::from_secs(1);
        let disc = world
            .spawn((
                HistoryDisc {
                    place: PlaceId::new(0),
                    slot: 0,
                },
                Motion::fade(
                    Vec2::ZERO,
                    (Duration::ZERO, second),
                    Shown::FadeIn(0.0, 1.0),
                ),
                MeshMaterial2d(shared.clone()),
            ))
            .id();
        let material = |world: &World| {
            world
                .get::<MeshMaterial2d<ColorMaterial>>(disc)
                .expect("a material")
                .0
                .clone()
        };

        // Half way in: its own material, the token colour at half alpha.
        world.resource_mut::<Time>().advance_by(second / 2);
        world.run_system_once(fade_history_discs).unwrap();
        let own = material(&world);
        assert_ne!(own, shared, "a material of its own");
        let colour = world
            .resource::<Assets<ColorMaterial>>()
            .get(&own)
            .expect("the material")
            .color;
        assert!(
            (colour.alpha() - token.alpha() / 2.0).abs() < 1e-3,
            "{colour:?}"
        );
        assert_eq!(
            colour.with_alpha(token.alpha()),
            token,
            "the token's colour"
        );

        // Whole, the motion over: the shared material again.
        world.entity_mut(disc).remove::<Motion>();
        world.run_system_once(fade_history_discs).unwrap();
        assert_eq!(material(&world), shared);
    }

    #[test]
    fn a_token_with_a_fill_is_filled_with_it_and_ringed_in_the_themes() {
        let mut world = World::new();
        world.init_resource::<Assets<ColorMaterial>>();
        let palette = Theme::default().palette();
        let token_material = world
            .resource_mut::<Assets<ColorMaterial>>()
            .add(ColorMaterial::from_color(palette.token));
        world.insert_resource(ViewAssets {
            token: token_material.clone(),
            ..ViewAssets::blank()
        });
        let red = Color::srgb_u8(0xd9, 0x4f, 0x4f);
        let plain = token(&mut world, None, false);
        let coloured = token(&mut world, None, false);
        world.entity_mut(coloured).insert(TokenFill(red));
        let twin = token(&mut world, None, false);
        world.entity_mut(twin).insert(TokenFill(red));
        world.run_system_once(attach_token_visuals).unwrap();

        let fill = |world: &World, entity: Entity| {
            let handle = world
                .get::<MeshMaterial2d<ColorMaterial>>(entity)
                .expect("a material")
                .0
                .clone();
            (
                handle.clone(),
                world
                    .resource::<Assets<ColorMaterial>>()
                    .get(&handle)
                    .map(|material| material.color),
            )
        };
        let outlines = |world: &mut World, entity: Entity| {
            let children: Vec<Entity> = world
                .get::<Children>(entity)
                .map(|c| c.iter().collect())
                .unwrap_or_default();
            children
                .into_iter()
                .filter(|child| world.get::<TokenOutline>(*child).is_some())
                .map(|child| {
                    world
                        .get::<MeshMaterial2d<ColorMaterial>>(child)
                        .expect("a ring material")
                        .0
                        .clone()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            fill(&world, plain),
            (token_material.clone(), Some(palette.token))
        );
        assert!(
            outlines(&mut world, plain).is_empty(),
            "no ring on a plain one"
        );
        let (handle, colour) = fill(&world, coloured);
        assert_eq!(colour, Some(red), "filled with its own fill");
        assert_eq!(fill(&world, twin).0, handle, "one material per colour");
        assert_eq!(
            outlines(&mut world, coloured),
            vec![token_material.clone()],
            "ringed in the theme's token colour"
        );

        // Its fill going takes the material and the ring back to the theme.
        world.entity_mut(coloured).remove::<TokenFill>();
        world.run_system_once(restyle_token_fills).unwrap();
        assert_eq!(fill(&world, coloured).0, token_material);
        assert!(outlines(&mut world, coloured).is_empty());
        // And a new fill on a drawn token is taken up, ring and all.
        let blue = Color::srgb_u8(0, 0, 0xff);
        world.entity_mut(plain).insert(TokenFill(blue));
        world.run_system_once(restyle_token_fills).unwrap();
        assert_eq!(fill(&world, plain).1, Some(blue));
        assert_eq!(outlines(&mut world, plain).len(), 1);
    }

    /// The kitchen's arcs, and one of each other form, over a connection:
    /// each arc's shapes and text are spawned on its entity where its shape
    /// puts them, in its colour, its numbers and a least's box in the full
    /// colour on every line, a least's number in the page's; a list of 1
    /// has its number, one token none, and a take that reaches is drawn as
    /// any take, with no mark for its reach. A theme change repaints them.
    #[test]
    fn each_arcs_marks_are_spawned_on_it_as_its_shape_says() {
        use crate::arcs::{ArcMark, ArcShape, HeadShape, repaint_arc_marks};
        use crate::remote::testing::{live_on, no_progress, place, transition};

        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "kitchen", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("Eggs"), place("Recipes"), place("Closed"),
                           {"name": "Orders", "type_name": null, "serializable": false, "keys": [{"name": "priority", "kind": "string"}]},
                           place("Crates"), place("Staff"), place("Waste"),
                           {"name": "Field", "type_name": null, "serializable": false, "nested": true, "stepping": "inner_first"}, place("Log")],
                "tie_break": "first_declared",
                "transitions": [transition("Cook"), transition("Serve Routine"),
                                transition("Clear Crates"), transition("Brief Staff"),
                                transition("Sweep"), transition("Hand Over"), transition("Mystery")],
                "arcs": [
                    {"name": "eggs", "place": "Eggs", "transition": "Cook", "direction": "in",
                     "does": "take", "list_of": 3},
                    {"name": "recipes", "place": "Recipes", "transition": "Cook",
                     "direction": "in", "does": "read", "list_of": 2},
                    {"name": "closed", "place": "Closed", "transition": "Cook",
                     "direction": "in", "does": "inhibit", "count": 1},
                    {"name": "order", "place": "Orders", "transition": "Serve Routine",
                     "direction": "in", "does": "take",
                     "filter": {"function": "equal", "key": "priority", "value": "routine"}},
                    {"name": "urgent", "place": "Orders", "transition": "Serve Routine",
                     "direction": "in", "does": "inhibit", "count": 2,
                     "filter": {"function": "equal", "key": "priority", "value": "urgent"}},
                    {"name": "crates", "place": "Crates", "transition": "Clear Crates",
                     "direction": "in", "does": "take", "list_of": "all", "at_least": 2},
                    {"name": "staff", "place": "Staff", "transition": "Brief Staff",
                     "direction": "in", "does": "read", "list_of": "all", "at_least": 1},
                    {"name": "rota", "place": "Recipes", "transition": "Brief Staff",
                     "direction": "in", "does": "read", "list_of": "all", "at_least": 3},
                    {"name": "waste", "place": "Waste", "transition": "Sweep",
                     "direction": "in", "does": "take", "list_of": "all", "at_least": 0},
                    {"name": "bin", "place": "Crates", "transition": "Sweep",
                     "direction": "in", "does": "take", "list_of": 1},
                    {"name": "unit", "place": "Field", "transition": "Hand Over",
                     "direction": "in", "does": "take",
                     "reaches": [{"place": "Orders In"}]},
                    {"name": "thing", "place": "Waste", "transition": "Mystery",
                     "direction": "in", "does": "consume", "count": 1},
                    {"name": "omelette", "place": "Log", "transition": "Cook",
                     "direction": "out", "count": 1},
                ],
            },
            "marking": {"places": {}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(remote);
            },
            Theme::Light,
        );
        app.init_resource::<Assets<Mesh>>();
        let world = app.world_mut();
        world.run_system_once(attach_arc_marks).unwrap();
        world.flush();

        /// One mark as drawn: its name, its text, whether it is a mesh,
        /// its colour and where it is.
        type Drawn = (String, Option<String>, bool, Color, Vec2);
        let marks = |world: &mut World| -> Vec<(ArcView, Vec<Drawn>)> {
            let arcs: Vec<(Entity, ArcView)> = world
                .query::<(Entity, &ArcView)>()
                .iter(world)
                .map(|(entity, arc)| (entity, *arc))
                .collect();
            let materials = world.resource::<Assets<ColorMaterial>>();
            let mut found: Vec<(ArcView, Vec<Drawn>)> = Vec::new();
            for (entity, arc) in arcs {
                let mut drawn: Vec<Drawn> = Vec::new();
                for child in world
                    .get::<Children>(entity)
                    .map(|c| c.iter().collect::<Vec<_>>())
                    .unwrap_or_default()
                {
                    let Some(_) = world.get::<ArcMark>(child) else {
                        continue;
                    };
                    let name = world.get::<Name>(child).unwrap().as_str().to_string();
                    let text = world.get::<Text2d>(child).map(|text| text.0.clone());
                    let fill = world
                        .get::<MeshMaterial2d<ColorMaterial>>(child)
                        .and_then(|fill| materials.get(&fill.0))
                        .map(|material| material.color);
                    let colour = world
                        .get::<TextColor>(child)
                        .map(|colour| colour.0)
                        .or(fill)
                        .expect("a colour");
                    let at = world
                        .get::<Transform>(child)
                        .unwrap()
                        .translation
                        .truncate();
                    drawn.push((name, text, fill.is_some(), colour, at));
                }
                drawn.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
                found.push((arc, drawn));
            }
            found
        };
        let hand_over = world
            .query::<(Entity, &Name)>()
            .iter(world)
            .find(|(_, name)| name.as_str() == "transition Hand Over")
            .map(|(entity, _)| entity)
            .expect("Hand Over drawn");
        let check = |world: &mut World, theme: Theme| {
            let palette = theme.palette();
            let mark = |name: &str, text: Option<&str>, mesh: bool, colour: Color| {
                (name.to_string(), text.map(str::to_string), mesh, colour)
            };
            let head = |colour| mark("arc head", None, true, colour);
            let found = marks(world);
            let of = |does: InputDoes, count: Count| {
                found
                    .iter()
                    .find(|(arc, _)| {
                        matches!(arc.kind, ArcViewKind::Input(input)
                            if input.does == does && input.count == count && arc.to != hand_over)
                    })
                    .unwrap_or_else(|| panic!("an arc that does {does:?} {count:?}: {found:?}"))
            };
            let without_place =
                |(_, drawn): &(ArcView, Vec<Drawn>)| -> Vec<(String, Option<String>, bool, Color)> {
                    drawn
                        .iter()
                        .map(|(name, text, mesh, colour, _)| {
                            (name.clone(), text.clone(), *mesh, *colour)
                        })
                        .collect()
                };
            let (arc, read, grey) = (palette.arc, palette.arc_read, palette.arc_unknown());
            for (does, count, expected) in [
                (
                    InputDoes::Take,
                    Count::Number(3),
                    vec![head(arc), mark("arc tail", Some("3"), false, arc)],
                ),
                (
                    InputDoes::Read,
                    Count::Number(2),
                    vec![head(read), mark("arc tail", Some("2"), false, arc)],
                ),
                (InputDoes::Inhibit, Count::Number(1), vec![head(read)]),
                (InputDoes::Take, Count::One, vec![head(arc)]),
                (
                    InputDoes::Take,
                    Count::Number(1),
                    vec![head(arc), mark("arc tail", Some("1"), false, arc)],
                ),
                (
                    InputDoes::Inhibit,
                    Count::Number(2),
                    vec![head(read), mark("arc tail", Some("2"), false, arc)],
                ),
                (
                    InputDoes::Take,
                    Count::All { at_least: 2 },
                    vec![
                        head(arc),
                        mark("arc tail", None, true, arc),
                        mark("arc tail", Some("2"), false, palette.page),
                    ],
                ),
                (
                    InputDoes::Read,
                    Count::All { at_least: 1 },
                    vec![head(read), mark("arc tail", None, true, read)],
                ),
                (
                    InputDoes::Read,
                    Count::All { at_least: 3 },
                    vec![
                        head(read),
                        mark("arc tail", None, true, arc),
                        mark("arc tail", Some("3"), false, palette.page),
                    ],
                ),
                (
                    InputDoes::Take,
                    Count::All { at_least: 0 },
                    vec![head(arc), mark("arc tail", None, true, arc)],
                ),
                (
                    InputDoes::Unknown,
                    Count::Number(1),
                    vec![mark("arc head", Some("?"), false, grey)],
                ),
            ] {
                assert_eq!(
                    without_place(of(does, count)),
                    expected,
                    "{theme:?}: {does:?} {count:?}"
                );
            }
            // The take that reaches is drawn as a take of one: its head
            // alone, its reach drawn at the cells.
            let reaching = found
                .iter()
                .find(|(arc, _)| arc.to == hand_over)
                .expect("the arc that reaches");
            assert_eq!(
                reaching.0.kind,
                ArcViewKind::Input(InputArc::new(InputDoes::Take, Count::One))
            );
            assert_eq!(without_place(reaching), [head(arc)], "{theme:?}");
            let output = found
                .iter()
                .find(|(arc, _)| matches!(arc.kind, ArcViewKind::Output))
                .expect("the output arc");
            assert_eq!(without_place(output), [head(arc)], "{theme:?}");
        };
        check(world, Theme::Light);

        // Each where its arc's shape puts it: the arrowhead's mesh at the
        // tip, turned along the arrow; a tail at its centre.
        let eggs = marks(world)
            .into_iter()
            .find(|(arc, _)| {
                arc.kind == ArcViewKind::Input(InputArc::new(InputDoes::Take, Count::Number(3)))
            })
            .expect("the eggs' arc");
        let arc = eggs.0;
        let points = world
            .run_system_once(move |layout: Res<LayoutRes>, nodes: ArrowNodes| {
                drawn_arrow(&layout, &arc, &nodes)
            })
            .unwrap()
            .expect("drawn");
        let shape = ArcShape::of(arc.kind, &points).expect("a shape");
        let HeadShape::Arrow([tip, ..]) = shape.head else {
            panic!("an arrowhead");
        };
        let (_, tail_at) = shape.tail.expect("a tail");
        let at = |name: &str| {
            eggs.1
                .iter()
                .find(|(n, ..)| n == name)
                .map(|(.., at)| *at)
                .expect("a mark")
        };
        assert!(at("arc head").distance(tip) < 1e-3);
        assert!(at("arc tail").distance(tail_at) < 1e-3);
        // Every arc with marks is visible through its entity.
        let visible = world
            .query_filtered::<&Visibility, With<ArcView>>()
            .iter(world)
            .all(|visibility| *visibility == Visibility::Inherited);
        assert!(visible);

        // The other theme: every mark repainted.
        world.insert_resource(Theme::Dark);
        world.run_system_once(repaint_arc_marks).unwrap();
        check(world, Theme::Dark);
    }

    /// A take or read arc that declares a list of 1 has its number at its
    /// tail, saying its transition function gets a list, and one that
    /// declares none has none, as an inhibitor arc's count of 1 has none
    /// (DESIGN §3.10): the same net in process and over a connection.
    #[test]
    fn a_list_of_1_is_drawn_with_its_number_and_one_token_with_none() {
        use crate::arcs::ArcMark;
        use crate::mirror::NetRes;
        use crate::remote::testing::{live_on, no_progress, place, transition};
        use petritype::{InhibitorArc, Lent, NetBuilder, ReadArc, TakeArc};

        let mut b = NetBuilder::new();
        let [shelf, crates, glazes, rules, alarms] =
            ["Shelf", "Crates", "Glazes", "Rules", "Alarms"].map(|name| b.place::<u32>(name));
        b.transition(
            "Pack",
            (
                TakeArc::new(shelf).list_of(1).named("pot"),
                TakeArc::new(crates).named("crate"),
                ReadArc::new(glazes).list_of(1).named("glaze"),
                ReadArc::new(rules).named("rule"),
            ),
            (),
            |_: Vec<Lent<u32>>, _: Lent<u32>, _: Vec<&u32>, _: &u32| {},
        )
        .inhibitor(InhibitorArc::new(alarms).named("alarm"));
        let net = b.build().expect("the net builds");
        let arc = |name: &str, place: &str, fields: serde_json::Value| {
            let mut arc = serde_json::json!({"name": name, "place": place, "transition": "Pack",
                                             "direction": "in"});
            if let (Some(arc), serde_json::Value::Object(fields)) = (arc.as_object_mut(), fields) {
                arc.extend(fields);
            }
            arc
        };
        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "pack", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("Shelf"), place("Crates"), place("Glazes"), place("Rules"),
                           place("Alarms")],
                "tie_break": "first_declared",
                "transitions": [transition("Pack")],
                "arcs": [
                    arc("pot", "Shelf", serde_json::json!({"does": "take", "list_of": 1})),
                    arc("crate", "Crates", serde_json::json!({"does": "take"})),
                    arc("glaze", "Glazes", serde_json::json!({"does": "read", "list_of": 1})),
                    arc("rule", "Rules", serde_json::json!({"does": "read"})),
                    arc("alarm", "Alarms", serde_json::json!({"does": "inhibit", "count": 1})),
                ],
            },
            "marking": {"places": {}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let (take, read) = (InputDoes::Take, InputDoes::Read);
        let expected = [
            (InputArc::new(take, Count::Number(1)), vec!["1".to_string()]),
            (InputArc::new(take, Count::One), vec![]),
            (InputArc::new(read, Count::Number(1)), vec!["1".to_string()]),
            (InputArc::new(read, Count::One), vec![]),
            (InputArc::new(InputDoes::Inhibit, Count::Number(1)), vec![]),
        ];
        // Each input arc drawn, by what it declares, with the numbers
        // written at its tail.
        let tails_of = |mut app: App| -> Vec<(InputArc, Vec<String>)> {
            app.init_resource::<Assets<Mesh>>();
            let world = app.world_mut();
            world.run_system_once(attach_arc_marks).unwrap();
            world.flush();
            let arcs: Vec<(Entity, ArcViewKind)> = world
                .query::<(Entity, &ArcView)>()
                .iter(world)
                .map(|(entity, arc)| (entity, arc.kind))
                .collect();
            let mut tails = Vec::new();
            for (entity, kind) in arcs {
                let ArcViewKind::Input(input) = kind else {
                    continue;
                };
                let written: Vec<String> = world
                    .get::<Children>(entity)
                    .map(|children| children.iter().collect::<Vec<_>>())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|&child| {
                        world.get::<ArcMark>(child).is_some()
                            && world.get::<Name>(child).map(Name::as_str) == Some("arc tail")
                    })
                    .filter_map(|child| world.get::<Text2d>(child).map(|text| text.0.clone()))
                    .collect();
                tails.push((input, written));
            }
            tails
        };
        let in_process = drawn_app_of(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            Theme::Light,
        );
        let over_a_connection = drawn_app_of(
            move |app| {
                app.insert_resource(remote);
            },
            Theme::Light,
        );
        for (source, tails) in [
            ("in process", tails_of(in_process)),
            ("over a connection", tails_of(over_a_connection)),
        ] {
            for (arc, written) in &expected {
                assert!(
                    tails.contains(&(*arc, written.clone())),
                    "{source}: {arc:?} with {written:?} among {tails:?}"
                );
            }
            assert_eq!(tails.len(), expected.len(), "{source}: {tails:?}");
        }
    }

    /// The marks spawned for arcs with a number or a hollow mark, straight
    /// down from a place onto a transition, each alone and across a group's
    /// frame, and repainted by a theme change: a bare number and a least's
    /// box in the full colour on every line, as faint across a frame as
    /// the rest of the arc, the least's number in the page's; a square that
    /// holds no number in its line's colour; and each hollow mark, an
    /// inhibitor arc's circle and a hollow square, its band mesh in its
    /// line's colour, where the arc's shape puts it.
    #[test]
    fn numbers_are_in_the_full_colour_and_hollow_marks_are_bands_where_the_shape_puts_them() {
        use crate::arcs::{ArcMark, ArcShape, HollowMark, Tail, least_width, repaint_arc_marks};
        use bevy::mesh::VertexAttributeValues;

        /// What a mark is drawn as: an arrowhead, a hollow mark's band, a
        /// filled box of this width, or this text.
        #[derive(Debug, Clone, Copy, PartialEq)]
        enum Drawn {
            Arrow,
            Band(HollowMark),
            Filled(f32),
            Written(&'static str),
        }
        /// Which colour it is painted in: its line's, the full colour, or
        /// the page's.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Ink {
            OfLine,
            Full,
            Page,
        }
        /// One mark an arc should have: its name, what it is drawn as and
        /// its colour.
        type Expected = Vec<(&'static str, Drawn, Ink)>;
        /// One mark as spawned: its name, its text, its mesh and its
        /// colour.
        type Spawned = (String, Option<String>, Option<Handle<Mesh>>, Color);
        use Drawn::{Arrow, Band, Filled, Written};
        use Ink::{Full, OfLine, Page};
        let (head, tail, chosen) = ("arc head", "arc tail", "arc chosen");
        let all = |at_least| Count::All { at_least };
        let (hollow, filled) = (
            Tail::Square { filled: false },
            Tail::Square { filled: true },
        );
        let two = Tail::Number(2);
        let rows: Vec<(InputArc, Expected)> = vec![
            (
                InputArc::new(InputDoes::Take, Count::Number(3)),
                vec![(head, Arrow, OfLine), (tail, Written("3"), Full)],
            ),
            (
                InputArc::new(InputDoes::Read, Count::Number(2)),
                vec![(head, Arrow, OfLine), (tail, Written("2"), Full)],
            ),
            (
                InputArc::new(InputDoes::Inhibit, Count::Number(2)).with_filter(),
                vec![
                    (head, Band(HollowMark::Circle), OfLine),
                    (tail, Written("2"), Full),
                ],
            ),
            (
                InputArc::new(InputDoes::Read, all(3)),
                vec![
                    (head, Arrow, OfLine),
                    (tail, Filled(least_width(3)), Full),
                    (tail, Written("3"), Page),
                ],
            ),
            (
                InputArc::new(InputDoes::Read, all(1)),
                vec![
                    (head, Arrow, OfLine),
                    (tail, Filled(arcs::TAIL_BOX), OfLine),
                ],
            ),
            (
                InputArc::new(InputDoes::Read, all(0)),
                vec![
                    (head, Arrow, OfLine),
                    (tail, Band(HollowMark::Square), OfLine),
                ],
            ),
            (
                InputArc::new(InputDoes::Take, all(0)),
                vec![
                    (head, Arrow, OfLine),
                    (tail, Band(HollowMark::Square), OfLine),
                ],
            ),
            (
                InputArc::new(InputDoes::Take, all(0)).with_chosen(),
                vec![
                    (head, Arrow, OfLine),
                    (tail, Band(HollowMark::Square), OfLine),
                    (chosen, Band(HollowMark::Chosen(hollow)), OfLine),
                ],
            ),
            (
                InputArc::new(InputDoes::Take, all(1)).with_chosen(),
                vec![
                    (head, Arrow, OfLine),
                    (tail, Filled(arcs::TAIL_BOX), OfLine),
                    (chosen, Band(HollowMark::Chosen(filled)), OfLine),
                ],
            ),
            (
                InputArc::new(InputDoes::Take, all(3)).with_chosen(),
                vec![
                    (head, Arrow, OfLine),
                    (tail, Filled(least_width(3)), Full),
                    (tail, Written("3"), Page),
                    (chosen, Band(HollowMark::Chosen(Tail::Least(3))), Full),
                ],
            ),
            (
                InputArc::new(InputDoes::Take, Count::Number(2)).with_chosen(),
                vec![
                    (head, Arrow, OfLine),
                    (tail, Written("2"), Full),
                    (chosen, Band(HollowMark::ChosenNumber(two)), Full),
                    (chosen, Band(HollowMark::Chosen(two)), Full),
                ],
            ),
        ];
        let points = [Vec2::new(0.0, 100.0), Vec2::ZERO];
        let mut world = World::new();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<ColorMaterial>>();
        world.insert_resource(ViewAssets::blank());
        world.insert_resource(Theme::Light);
        let mut drawn: Vec<(Entity, ArcView, Expected)> = Vec::new();
        for cross_group in [false, true] {
            for (input, marks) in &rows {
                let arc = ArcView {
                    from: Entity::PLACEHOLDER,
                    to: Entity::PLACEHOLDER,
                    kind: ArcViewKind::Input(*input),
                    back: false,
                    cross_group,
                    fan: crate::Fan::LONE,
                };
                let entity = world.spawn(arc).id();
                world
                    .run_system_once(
                        move |mut commands: Commands,
                              mut assets: ResMut<ViewAssets>,
                              mut meshes: ResMut<Assets<Mesh>>,
                              mut materials: ResMut<Assets<ColorMaterial>>,
                              theme: Res<Theme>| {
                            mark_visuals(
                                &mut commands,
                                &mut assets,
                                &mut meshes,
                                &mut materials,
                                &theme.palette(),
                                entity,
                                &arc,
                                &points,
                            );
                        },
                    )
                    .unwrap();
                drawn.push((entity, arc, marks.clone()));
            }
        }

        let check = |world: &mut World, theme: Theme| {
            let palette = theme.palette();
            let assets = world.resource::<ViewAssets>();
            let materials = world.resource::<Assets<ColorMaterial>>();
            let meshes = world.resource::<Assets<Mesh>>();
            let mesh_of = |drawn: Drawn| match drawn {
                Arrow => assets.arrow_mesh.clone(),
                Band(mark) => assets.hollow_meshes.get(&mark).cloned(),
                Filled(width) => assets.tail_meshes.get(&width.to_bits()).cloned(),
                Written(_) => None,
            };
            for (entity, arc, expected) in &drawn {
                let ArcViewKind::Input(input) = arc.kind else {
                    unreachable!("input arcs only");
                };
                let fade = |colour: Color| {
                    let share = if arc.cross_group {
                        CROSS_GROUP_ALPHA
                    } else {
                        1.0
                    };
                    colour.with_alpha(colour.alpha() * share)
                };
                let line = fade(match input.does {
                    InputDoes::Take => palette.arc,
                    _ => palette.arc_read,
                });
                let paint = |ink: Ink| match ink {
                    OfLine => line,
                    Full => fade(palette.arc),
                    Page => palette.page,
                };
                let mut found: Vec<Spawned> = Vec::new();
                let mut placed: Vec<(String, Option<Handle<Mesh>>, Transform)> = Vec::new();
                let children: Vec<Entity> = world
                    .get::<Children>(*entity)
                    .expect("marks")
                    .iter()
                    .collect();
                for child in children {
                    assert!(world.get::<ArcMark>(child).is_some(), "an arc mark");
                    let name = world.get::<Name>(child).unwrap().as_str().to_string();
                    let text = world.get::<Text2d>(child).map(|text| text.0.clone());
                    let mesh = world.get::<Mesh2d>(child).map(|mesh| mesh.0.clone());
                    let colour = match world.get::<TextColor>(child) {
                        Some(colour) => colour.0,
                        None => {
                            let fill = world.get::<MeshMaterial2d<ColorMaterial>>(child);
                            materials
                                .get(&fill.expect("a fill").0)
                                .expect("a material")
                                .color
                        }
                    };
                    placed.push((
                        name.clone(),
                        mesh.clone(),
                        *world.get::<Transform>(child).unwrap(),
                    ));
                    found.push((name, text, mesh, colour));
                }
                let mut wanted: Vec<Spawned> = expected
                    .iter()
                    .map(|&(name, drawn, how)| {
                        let text = match drawn {
                            Written(text) => Some(text.to_string()),
                            _ => None,
                        };
                        let mesh = match drawn {
                            Written(_) => None,
                            _ => Some(mesh_of(drawn).expect("a mesh made")),
                        };
                        (name.to_string(), text, mesh, paint(how))
                    })
                    .collect();
                let key = |m: &Spawned| (m.0.clone(), m.1.clone(), format!("{:?}", m.2));
                found.sort_by_key(key);
                wanted.sort_by_key(key);
                assert_eq!(
                    found, wanted,
                    "{theme:?} {input:?} crossing {}",
                    arc.cross_group
                );
                // On a fainter line the number is not the line's colour.
                if input.does != InputDoes::Take && !arc.cross_group {
                    assert_ne!(paint(Full), line);
                }

                // Each hollow mark is its band, where the shape puts it.
                for (name, mesh, at) in placed {
                    for mark in [
                        HollowMark::Circle,
                        HollowMark::Square,
                        HollowMark::Chosen(hollow),
                        HollowMark::Chosen(filled),
                        HollowMark::Chosen(Tail::Least(3)),
                        HollowMark::ChosenNumber(two),
                        HollowMark::Chosen(two),
                    ] {
                        if mesh != mesh_of(Band(mark)) {
                            continue;
                        }
                        let (outer, inner) = mark.outlines();
                        let Some(VertexAttributeValues::Float32x3(positions)) = meshes
                            .get(mesh.as_ref().unwrap())
                            .unwrap()
                            .attribute(Mesh::ATTRIBUTE_POSITION)
                        else {
                            panic!("positions");
                        };
                        let band: Vec<Vec2> = outer.iter().chain(&inner).copied().collect();
                        assert_eq!(positions.len(), band.len());
                        assert!(
                            positions
                                .iter()
                                .zip(&band)
                                .all(|([x, y, _], p)| Vec2::new(*x, *y).distance(*p) < 1e-5),
                            "{mark:?}"
                        );
                        let world_of = |p: Vec2| at.transform_point(p.extend(0.0)).truncate();
                        match mark {
                            HollowMark::Circle => {
                                assert_eq!(name, head);
                                assert!(
                                    world_of(Vec2::ZERO)
                                        .distance(Vec2::new(0.0, arcs::INHIBITOR_RADIUS))
                                        < 1e-4
                                );
                            }
                            HollowMark::Square if !input.chosen => {
                                assert_eq!(name, tail);
                                let centre =
                                    Vec2::new(0.0, 100.0 - arcs::TAIL_GAP - arcs::TAIL_BOX / 2.0);
                                assert!(world_of(Vec2::ZERO).distance(centre) < 1e-4);
                            }
                            // All of a chosen arc's marks round one centre.
                            _ => {
                                assert_eq!(name == tail, mark == HollowMark::Square);
                                let shape = ArcShape::of(arc.kind, &points).expect("drawn");
                                let (_, centre) = shape.tail.expect("a tail");
                                assert!(world_of(Vec2::ZERO).distance(centre) < 1e-4);
                            }
                        }
                    }
                }
            }
        };
        check(&mut world, Theme::Light);
        world.insert_resource(Theme::Dark);
        world.run_system_once(repaint_arc_marks).unwrap();
        check(&mut world, Theme::Dark);
    }

    /// How far `point` is from the polyline through `points`.
    fn off(points: &[Vec2], point: Vec2) -> f32 {
        points
            .windows(2)
            .map(|pair| {
                let (a, b) = (pair[0], pair[1]);
                let along = ((point - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
                point.distance(a + (b - a) * along)
            })
            .fold(f32::MAX, f32::min)
    }

    /// Each run of `lines` drawn end to end, in order, as one stroke: where
    /// it starts and ends, and how long it is along the lines. A stroke
    /// that turns a corner of its polyline is two lines meeting there.
    fn strokes(lines: &[[Vec2; 2]]) -> Vec<(Vec2, Vec2, f32)> {
        let mut runs: Vec<(Vec2, Vec2, f32)> = Vec::new();
        for &[a, b] in lines {
            match runs.last_mut() {
                Some((_, end, length)) if end.distance(a) < 1e-3 => {
                    *end = b;
                    *length += a.distance(b);
                }
                _ => runs.push((a, b, a.distance(b))),
            }
        }
        runs
    }

    /// Asserts that `lines` are the closed outline through `outline` (its
    /// first point again last) broken by `[stroke, gap]` fitted to close
    /// round it: every line on the outline, as many strokes as whole
    /// periods go round, at least one, each as long as the fitted stroke,
    /// so that none is cut short at a seam.
    #[track_caller]
    fn assert_broken_round(lines: &[[Vec2; 2]], outline: &[Vec2], [stroke, gap]: [f32; 2]) {
        for [a, b] in lines {
            assert!(
                off(outline, *a) < 1e-3 && off(outline, *b) < 1e-3,
                "{a} {b}"
            );
            assert!(off(outline, a.lerp(*b, 0.5)) < 0.5, "{a} {b}");
        }
        let perimeter: f32 = outline
            .windows(2)
            .map(|pair| pair[0].distance(pair[1]))
            .sum();
        let periods = (perimeter / (stroke + gap)).round().max(1.0);
        let fitted = stroke * perimeter / (periods * (stroke + gap));
        let runs = strokes(lines);
        assert_eq!(runs.len() as f32, periods, "{perimeter} round");
        for (from, to, length) in &runs {
            assert!(
                (length - fitted).abs() < 1e-2,
                "{from} to {to}: {length}, not {fitted}"
            );
        }
    }

    /// The strips `gizmos` holds, each as its points: Bevy parts one strip
    /// from the next with a point of NaN.
    fn strips_of<G: GizmoConfigGroup>(gizmos: &GizmoBuffer<G, ()>) -> Vec<Vec<Vec2>> {
        gizmos
            .strip_positions
            .split(|point| point.is_nan())
            .filter(|strip| !strip.is_empty())
            .map(|strip| strip.iter().map(|point| point.truncate()).collect())
            .collect()
    }

    /// The lines `gizmos` holds, each as its two ends.
    fn lines_of<G: GizmoConfigGroup>(gizmos: &GizmoBuffer<G, ()>) -> Vec<[Vec2; 2]> {
        gizmos
            .list_positions
            .chunks(2)
            .map(|ends| [ends[0].truncate(), ends[1].truncate()])
            .collect()
    }

    /// The outline of a transition whose abandoned function has not
    /// returned: two closed rectangles in the colour given, outside its box.
    #[test]
    fn an_abandoned_functions_transition_is_outlined_outside_its_box() {
        let (centre, size) = (Vec2::new(10.0, -5.0), Vec2::new(80.0, 40.0));
        let mut gizmos = GizmoBuffer::<ArcGizmos, ()>::new();
        let colour = Palette::LIGHT.transition_failed;
        abandoned_outline(&mut gizmos, centre, size, colour);
        let strips = strips_of(&gizmos);
        assert_eq!(strips.len(), 2, "{strips:?}");
        for (strip, grow) in strips.iter().zip([ABANDONED_GROW, ABANDONED_GROW + 1.0]) {
            let half = size / 2.0 + Vec2::splat(grow);
            for corner in [
                half,
                half * Vec2::new(-1.0, 1.0),
                -half,
                half * Vec2::new(1.0, -1.0),
            ] {
                assert!(
                    strip
                        .iter()
                        .any(|point| point.distance(centre + corner) < 1e-3),
                    "round every corner, {grow} outside: {strip:?}"
                );
            }
            for point in strip {
                let off = (*point - centre).abs();
                assert!(
                    (off.x - half.x).abs() < 1e-3 || (off.y - half.y).abs() < 1e-3,
                    "{point} on the rectangle {grow} outside"
                );
                assert!(off.x <= half.x + 1e-3 && off.y <= half.y + 1e-3);
            }
        }
        let wanted = LinearRgba::from(colour);
        assert!(
            gizmos
                .strip_colors
                .iter()
                .all(|c| c.red.is_nan() || *c == wanted)
        );
    }

    /// `not returned` stands under the box of a transition of the canvas
    /// while its abandoned function has not returned, in the failure
    /// colour, and goes once it returns.
    #[test]
    fn not_returned_stands_under_the_box_until_the_function_returns() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        use petritype::{Lent, NetBuilder, TakeArc};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace, Stepper};

        let gate = Arc::new(AtomicBool::new(false));
        let held = Arc::clone(&gate);
        let mut b = NetBuilder::new();
        let rack = b.place::<u32>("Rack");
        let shelf = b.place::<u32>("Shelf");
        b.seed(rack, [1]);
        let dry = b
            .transition(
                "Dry",
                (TakeArc::new(rack).named("pot"),),
                (shelf.named("pot").passing_on("pot"),),
                move |pot: Lent<u32>| {
                    while !held.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    (pot.pass_on(),)
                },
            )
            .real_time_limit(Duration::from_millis(20))
            .id();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(b.build().expect("it builds")))
            .insert_resource(Executor::Threads)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>()
            .add_systems(Update, mark_not_returned.after(MirrorSystems::Refresh));
        app.update();
        let marks = |app: &mut App| {
            let mut query = app
                .world_mut()
                .query_filtered::<(&Text2d, &TextColor, &ChildOf), With<NotReturnedMark>>();
            query
                .iter(app.world())
                .map(|(text, colour, parent)| (text.0.clone(), colour.0, parent.parent()))
                .collect::<Vec<_>>()
        };
        assert!(marks(&mut app).is_empty());

        app.world_mut().resource_mut::<Stepper>().request_fire();
        let started = std::time::Instant::now();
        while app.world().resource::<NetRes>().0.counts().failed == 0 {
            assert!(started.elapsed() < Duration::from_secs(2), "no time-out");
            app.update();
            std::thread::sleep(Duration::from_millis(1));
        }
        app.update();
        let box_of = app.world().resource::<ViewIndex>().transitions[&dry];
        let failed = app.world().resource::<Theme>().palette().transition_failed;
        assert_eq!(
            marks(&mut app),
            [("not returned".to_string(), failed, box_of)]
        );

        gate.store(true, Ordering::SeqCst);
        let started = std::time::Instant::now();
        while !app.world().resource::<NetRes>().0.abandoned().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(2), "no return");
            app.update();
            std::thread::sleep(Duration::from_millis(1));
        }
        app.update();
        assert!(marks(&mut app).is_empty(), "returned");
    }

    /// C2: `due 06:10` stands under the box of a timed transition that
    /// waits for the clock, in the label colour, and nothing once it is
    /// due: `bakery` on a clock that stands still at 06:00, then advanced.
    #[test]
    fn the_due_instant_stands_under_a_box_that_waits_for_the_clock_and_goes_once_due() {
        use std::time::Duration;

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::remote::testing::bakery_net;
        use crate::run::{Executor, Pace};

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(bakery_net(0.0)))
            .insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>()
            .add_systems(Update, mark_due.after(MirrorSystems::Refresh));
        app.update();
        app.update();
        let marks = |app: &mut App| {
            let index = app.world().resource::<ViewIndex>().transitions.clone();
            let mut query = app
                .world_mut()
                .query_filtered::<(&Text2d, &TextColor, &ChildOf), With<DueMark>>();
            let mut marks: Vec<(u32, String, Color)> = query
                .iter(app.world())
                .map(|(text, colour, parent)| {
                    let id = index
                        .iter()
                        .find(|(_, entity)| **entity == parent.parent())
                        .map(|(id, _)| id.index())
                        .expect("a transition's box");
                    (id, text.0.clone(), colour.0)
                })
                .collect();
            marks.sort_by_key(|(id, ..)| *id);
            marks
        };
        let label = app.world().resource::<Theme>().palette().label;
        assert_eq!(
            marks(&mut app),
            [
                (1, "due 07:00".to_string(), label),
                (2, "due 06:10".to_string(), label),
                (3, "due 06:30".to_string(), label),
            ],
            "Rise, Stir and Open wait for the clock"
        );
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .advance()
            .expect("to 06:10");
        app.update();
        app.update();
        let lines: Vec<String> = marks(&mut app)
            .into_iter()
            .map(|(_, text, _)| text)
            .collect();
        assert_eq!(lines, ["due 07:00", "due 06:30"], "Stir is due: no line");

        // On a clock that moves, to 06:40: Open came due at 06:30 and waits,
        // outranked by Stir; a transition due has no line, waiting or not.
        let time = petritype::ManualTime::new(crate::remote::testing::six());
        let mut net = bakery_net(0.0);
        net.set_clock(
            petritype::Clock::simulated(crate::remote::testing::six())
                .rate(60.0)
                .source(time.clone()),
        )
        .expect("a clock that moves");
        app.world_mut().resource_mut::<NetRes>().0 = net;
        time.move_on(Duration::from_secs(40));
        app.update();
        app.update();
        let open =
            app.world().resource::<ViewIndex>().transitions[&petritype::TransitionId::new(3)];
        let waiting = app
            .world()
            .get::<TransitionView>(open)
            .map(|view| view.state);
        assert_eq!(waiting, Some(TransitionState::Waiting), "Open, outranked");
        let lines: Vec<String> = marks(&mut app)
            .into_iter()
            .map(|(_, text, _)| text)
            .collect();
        assert_eq!(lines, ["due 07:00"], "only Rise is not yet due");
    }

    /// C2 in a pane: `due 06:10` stands under the box of a timed transition
    /// that waits for the clock in the side panel's pane and in an inner
    /// window's, as on the canvas, and goes once it is due, the box then
    /// drawn firable: `bakery` carried by a token of a net on a clock that
    /// stands still at 06:00, then advanced, which the net inside goes by.
    #[test]
    fn the_due_instant_stands_under_a_box_in_a_pane_and_goes_once_due() {
        use petritype::{Clock, Net, NetBuilder};

        use crate::inner_views::{InnerWindows, OpenInnerWindow};
        use crate::mirror::NetRes;
        use crate::remote::testing::{bakery_net, six};

        let mut b = NetBuilder::new();
        let desk = b.place_nested::<Net>("Desk");
        b.seed(desk, [bakery_net(0.0)]);
        b.clock(Clock::simulated(six()).rate(0.0));
        let mut app = ringed_app(b.build().expect("the net builds"));
        let (token, _, _) = drawn_tokens(&mut app, None, desk.id())[0];
        app.world_mut().resource_mut::<SidePanel>().open = true;
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: desk.id(),
            token,
        };
        app.world_mut().write_message(OpenInnerWindow {
            place: desk.id(),
            token,
        });
        for _ in 0..3 {
            app.update();
        }
        let panel = app
            .world()
            .resource::<SidePanel>()
            .pane()
            .expect("the panel's pane");
        let window = app
            .world()
            .resource::<InnerWindows>()
            .iter()
            .next()
            .expect("an inner window")
            .pane;
        assert_ne!(panel, window, "two panes");
        // The lines `mark_due` leaves under the boxes of each pane, by
        // transition, and the number of lines in all.
        let lines = |app: &mut App| {
            let world = app.world_mut();
            world.run_system_once(mark_due).unwrap();
            let mut marks =
                world.query_filtered::<(&Text2d, &TextColor, &ChildOf), With<DueMark>>();
            let marks: Vec<(Entity, String, Color)> = marks
                .iter(world)
                .map(|(text, colour, parent)| (parent.parent(), text.0.clone(), colour.0))
                .collect();
            let of = |pane: Entity| {
                let boxes = &world.get::<Pane>(pane).expect("a pane").index().transitions;
                let mut lines: Vec<(u32, String, Color)> = marks
                    .iter()
                    .filter_map(|(parent, text, colour)| {
                        boxes
                            .iter()
                            .find(|(_, entity)| *entity == parent)
                            .map(|(id, _)| (id.index(), text.clone(), *colour))
                    })
                    .collect();
                lines.sort_by_key(|(id, ..)| *id);
                lines
            };
            (of(panel), of(window), marks.len())
        };
        // How each pane draws Stir's box.
        let stir = |app: &App| {
            [panel, window].map(|pane| {
                let boxes = &app
                    .world()
                    .get::<Pane>(pane)
                    .expect("a pane")
                    .index()
                    .transitions;
                app.world()
                    .get::<TransitionView>(boxes[&petritype::TransitionId::new(2)])
                    .expect("Stir's box")
                    .state
            })
        };
        assert_eq!(stir(&app), [TransitionState::Waiting; 2]);
        let label = app.world().resource::<Theme>().palette().label;
        let waiting = vec![
            (1, "due 07:00".to_string(), label),
            (2, "due 06:10".to_string(), label),
            (3, "due 06:30".to_string(), label),
        ];
        assert_eq!(
            lines(&mut app),
            (waiting.clone(), waiting, 6),
            "Rise, Stir and Open wait for the clock, in the panel and in the window"
        );

        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .advance()
            .expect("to 06:10");
        app.update();
        app.update();
        let waiting = vec![
            (1, "due 07:00".to_string(), label),
            (3, "due 06:30".to_string(), label),
        ];
        assert_eq!(
            lines(&mut app),
            (waiting.clone(), waiting, 4),
            "Stir is due: no line, in either pane"
        );
        assert_eq!(
            stir(&app),
            [TransitionState::Enabled; 2],
            "and its box is drawn so"
        );
    }

    #[test]
    fn a_groups_frame_is_dotted_all_the_way_round_its_rounded_outline() {
        let (centre, size) = (Vec2::new(50.0, -20.0), Vec2::new(300.0, 120.0));
        let mut gizmos = GizmoBuffer::<ArcGizmos, ()>::new();
        dotted_rounded_rect(&mut gizmos, centre, size, FRAME_CORNER, Color::WHITE);
        let lines = lines_of(&gizmos);
        assert!(gizmos.strip_positions.is_empty(), "dots, no strip");
        let mut outline: Vec<Vec2> = rounded_outline(size, FRAME_CORNER)
            .into_iter()
            .map(|point| centre + point)
            .collect();
        outline.push(outline[0]);
        // Every dot lies on the rounded outline, which keeps clear of the
        // square corners, and the dots close round it with no seam.
        let corner = centre + size / 2.0;
        assert!(
            lines
                .iter()
                .all(|[a, b]| a.distance(corner) > 3.0 && b.distance(corner) > 3.0)
        );
        assert_broken_round(&lines, &outline, [DOT, DOT_GAP]);
        for side in [
            centre + Vec2::new(0.0, size.y / 2.0),
            centre + Vec2::new(size.x / 2.0, 0.0),
            centre - Vec2::new(0.0, size.y / 2.0),
            centre - Vec2::new(size.x / 2.0, 0.0),
        ] {
            assert!(
                lines
                    .iter()
                    .any(|[a, b]| a.distance(side) < DOT + DOT_GAP
                        || b.distance(side) < DOT + DOT_GAP),
                "a dot near {side}"
            );
        }
    }

    /// What `draw_net` draws with its outline gizmos for `places` in a
    /// default layout, with no arcs and no groups: its lines and strips.
    fn outlines_drawn(places: Vec<(PlaceId, Vec2, PlaceLine)>) -> GizmoBuffer<ArcGizmos, ()> {
        outlines_and_cells_drawn(places, Vec::new())
    }

    /// [`outlines_drawn`], with `cells`, each by its centre and radius.
    fn outlines_and_cells_drawn(
        places: Vec<(PlaceId, Vec2, PlaceLine)>,
        cells: Vec<(Vec2, f32)>,
    ) -> GizmoBuffer<ArcGizmos, ()> {
        let mut world = World::new();
        world
            .run_system_once(move |nodes: ArrowNodes| {
                let (mut outlines, mut arcs) = (GizmoBuffer::new(), GizmoBuffer::new());
                draw_net::<ArcGizmos, ArcGizmos>(
                    &mut outlines,
                    &mut arcs,
                    &Layout::default(),
                    &Theme::default().palette(),
                    std::iter::empty(),
                    &nodes,
                    places.clone().into_iter(),
                    cells.clone().into_iter(),
                    Vec2::ZERO,
                );
                assert!(arcs.list_positions.is_empty() && arcs.strip_positions.is_empty());
                outlines
            })
            .unwrap()
    }

    /// A place's outline by its line, at its own radius and nothing beside
    /// it: one solid circle for a place of an encapsulated net that is no port,
    /// dotted for a port, dashed for a place of a net declared exposed, each
    /// pattern closing round the circle with no seam.
    #[test]
    fn a_places_outline_is_solid_dotted_for_a_port_and_dashed_in_a_net_declared_exposed() {
        let layout = Layout::default();
        let r = layout.place_radius;
        let [solid, port, exposed] = [0.0, 200.0, 400.0].map(|x| Vec2::new(x, 30.0));
        let drawn = outlines_drawn(vec![
            (PlaceId::new(0), solid, PlaceLine::Solid),
            (PlaceId::new(1), port, PlaceLine::Dotted),
            (PlaceId::new(2), exposed, PlaceLine::Dashed),
        ]);
        let (lines, strips) = (lines_of(&drawn), strips_of(&drawn));
        // The solid one: one strip round its own radius, no stroke.
        assert_eq!(
            strips.len(),
            1,
            "one solid outline, the encapsulated net's place's"
        );
        assert!(
            strips[0]
                .iter()
                .all(|p| (p.distance(solid) - r).abs() < 1e-3)
        );
        let near = |centre: Vec2| -> Vec<[Vec2; 2]> {
            lines
                .iter()
                .filter(|[a, _]| a.distance(centre) < 2.0 * r)
                .copied()
                .collect()
        };
        assert!(near(solid).is_empty());
        let circle = |centre: Vec2| -> Vec<Vec2> {
            (0..=OUTLINE_SEGMENTS)
                .map(|k| {
                    let angle = std::f32::consts::TAU * k as f32 / OUTLINE_SEGMENTS as f32;
                    centre + Vec2::from_angle(angle) * r
                })
                .collect()
        };
        // The port dotted, the exposed net's place dashed, each at the place's
        // own radius only.
        for (centre, pattern) in [(port, [DOT, DOT_GAP]), (exposed, [DASH, DASH])] {
            let broken = near(centre);
            assert!(
                broken
                    .iter()
                    .flatten()
                    .all(|p| (p.distance(centre) - r).abs() < 0.1),
                "one outline, no second ring"
            );
            assert_broken_round(&broken, &circle(centre), pattern);
        }
    }

    /// A cell of a place that holds nets is outlined as a port in its
    /// subnet place's box is: one solid circle of its own radius, beside
    /// the places' outlines (DESIGN §3.16).
    #[test]
    fn a_cell_is_outlined_solid_at_its_own_radius() {
        let layout = Layout::default();
        let (place, cell) = (Vec2::new(0.0, 30.0), Vec2::new(60.0, 30.0));
        let r = layout.port_radius;
        let drawn = outlines_and_cells_drawn(
            vec![(PlaceId::new(0), place, PlaceLine::Solid)],
            vec![(cell, r)],
        );
        assert!(lines_of(&drawn).is_empty(), "nothing broken");
        let strips = strips_of(&drawn);
        assert_eq!(strips.len(), 2, "the place's and the cell's");
        assert!(
            strips[1]
                .iter()
                .all(|p| (p.distance(cell) - r).abs() < 1e-3),
            "{:?}",
            strips[1]
        );
    }

    /// A ghost's outline: one solid circle of its radius, no dash, drawn
    /// with the thin ghost gizmos.
    #[test]
    fn a_ghost_is_one_thin_solid_circle() {
        use bevy::gizmos::config::GizmoLineConfig;

        let layout = Layout::default();
        let centre = Vec2::new(10.0, -5.0);
        let mut gizmos = GizmoBuffer::<GhostGizmos, ()>::new();
        draw_ghosts(
            &mut gizmos,
            &layout,
            &Theme::default().palette(),
            std::iter::once(centre),
        );
        assert!(gizmos.list_positions.is_empty(), "no dash");
        let strips = strips_of(&gizmos);
        assert_eq!(strips.len(), 1);
        assert!(
            strips[0]
                .iter()
                .all(|p| (p.distance(centre) - layout.ghost_radius).abs() < 1e-3)
        );
        assert!(GHOST_LINE_WIDTH < GizmoLineConfig::default().width);
    }

    /// Every transition box of a net is the configured size made room in
    /// for the widest guard line, at the bundled font's advance and with a
    /// margin each side, and tall enough for a name and a guard; a net with
    /// no guard, or only short ones, keeps the configured size.
    #[test]
    fn a_transition_box_makes_room_for_the_widest_guard() {
        use petritype::ArcKey;

        let least = Point::new(120.0, 50.0);
        let named = |name: &str| GuardSummary::Function { name: name.into() };
        let couriers = GuardSummary::SameKey {
            arcs: [
                ArcKey {
                    arc: "order".into(),
                    key: "courier".into(),
                },
                ArcKey {
                    arc: "courier".into(),
                    key: "name".into(),
                },
            ],
        };
        let guarded = |guard: &GuardSummary| {
            transition_rows(
                "T",
                None,
                None,
                None,
                None,
                None,
                Some(guard),
                None,
                None,
                None,
                Tries::ONE,
                false,
            )
        };
        assert_eq!(transition_size(least, []), least);
        let seat_free = named("seat_free");
        assert_eq!(
            transition_size(least, [guarded(&seat_free)]),
            least,
            "it fits"
        );
        // `[order.courier = courier.name]`: 30 characters of 7.2, and 8 a
        // side.
        let wide = Point::new(216.0 + 16.0, 50.0);
        assert_eq!(
            transition_size(least, [guarded(&seat_free), guarded(&couriers)]),
            wide
        );
        assert_eq!(
            transition_size(least, [guarded(&couriers), guarded(&seat_free)]),
            wide
        );
        // A configured box narrower and lower than a guard needs:
        // `[seat_free]`, 11 characters of 7.2 rounded up, and 8 a side; a
        // name of 14 and a guard of 12, each 1.2 times its size, and 4
        // above and below, rounded up.
        let small = Point::new(60.0, 20.0);
        assert_eq!(
            transition_size(small, [guarded(&seat_free)]),
            Point::new(80.0 + 16.0, 40.0)
        );
    }

    /// A transition's auto-concurrency above 1 is a row of its box straight
    /// under its name, `x3`, before any guard, which the box makes room
    /// for; at 1, or unsaid, there is no such row. Each row says what it
    /// is, in petritype-dot's words.
    #[test]
    fn a_transition_box_has_a_row_for_an_auto_concurrency_above_one() {
        let fits = GuardSummary::Function {
            name: "fits".into(),
        };
        let texts = |rows: Vec<BoxRow>| -> Vec<(String, &'static str)> {
            rows.into_iter().map(|row| (row.text, row.name)).collect()
        };
        assert_eq!(
            texts(transition_rows(
                "Check",
                Some(3),
                None,
                None,
                None,
                None,
                Some(&fits),
                None,
                None,
                None,
                Tries::ONE,
                false
            )),
            [
                ("Check".to_string(), "transition name"),
                ("x3".to_string(), "transition auto-concurrency"),
                ("[fits]".to_string(), "transition guard"),
            ]
        );
        for one in [Some(1), None] {
            assert_eq!(
                texts(transition_rows(
                    "Check",
                    one,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Tries::ONE,
                    false
                )),
                [("Check".to_string(), "transition name")],
                "{one:?}: nothing drawn"
            );
        }
        let whats: Vec<String> = transition_rows(
            "Check",
            Some(3),
            None,
            None,
            None,
            None,
            Some(&fits),
            None,
            None,
            None,
            Tries::ONE,
            false,
        )
        .into_iter()
        .map(|row| row.what)
        .collect();
        assert_eq!(
            whats,
            [
                "the transition's name",
                "auto-concurrency, up to 3 firings reserved, in flight or between tries at once",
                "guard, which must pass for the transition to be enabled",
            ]
        );

        // A name of 14 and two rows of 12, each 1.2 times its size, and 4
        // above and below, rounded up; `x12`, 3 characters of 7.2 rounded
        // up, and 8 a side.
        let small = Point::new(20.0, 20.0);
        assert_eq!(
            transition_size(
                small,
                [transition_rows(
                    "T",
                    Some(12),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Tries::ONE,
                    false
                )]
            ),
            Point::new(22.0 + 16.0, 40.0)
        );
        assert_eq!(
            transition_size(
                small,
                [transition_rows(
                    "T",
                    Some(3),
                    None,
                    None,
                    None,
                    None,
                    Some(&fits),
                    None,
                    None,
                    None,
                    Tries::ONE,
                    false
                )]
            ),
            Point::new(44.0 + 16.0, 54.0),
            "`[fits]` the wider"
        );
        assert_eq!(
            transition_size(
                small,
                [transition_rows(
                    "A long name",
                    Some(1),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Tries::ONE,
                    false
                )]
            ),
            small,
            "a name alone keeps the configured size"
        );
    }

    /// A transition's declared priority is a row of its box after the
    /// auto-concurrency and before the guard, `priority 5` for a number
    /// other than 0 and `priority urgency` for a function named `urgency`,
    /// which the box makes room for; at 0, or unsaid, there is no such row.
    /// The row says what it is, in petritype-dot's words.
    #[test]
    fn a_transition_box_has_a_row_for_a_priority_other_than_the_default() {
        let fits = GuardSummary::Function {
            name: "fits".into(),
        };
        let texts = |rows: Vec<BoxRow>| -> Vec<(String, &'static str)> {
            rows.into_iter().map(|row| (row.text, row.name)).collect()
        };
        let five = PrioritySummary::Number(5.0);
        let urgency = PrioritySummary::Function {
            name: "urgency".into(),
        };
        assert_eq!(
            texts(transition_rows(
                "Cook",
                Some(2),
                None,
                None,
                Some(&five),
                None,
                Some(&fits),
                None,
                None,
                None,
                Tries::ONE,
                false
            )),
            [
                ("Cook".to_string(), "transition name"),
                ("x2".to_string(), "transition auto-concurrency"),
                ("priority 5".to_string(), "transition priority"),
                ("[fits]".to_string(), "transition guard"),
            ]
        );
        assert_eq!(
            texts(transition_rows(
                "Cook",
                None,
                None,
                None,
                Some(&urgency),
                None,
                None,
                None,
                None,
                None,
                Tries::ONE,
                false
            )),
            [
                ("Cook".to_string(), "transition name"),
                ("priority urgency".to_string(), "transition priority"),
            ]
        );
        assert_eq!(
            texts(transition_rows(
                "Cook",
                None,
                None,
                None,
                Some(&PrioritySummary::Number(-1.5)),
                None,
                None,
                None,
                None,
                None,
                Tries::ONE,
                false
            )),
            [
                ("Cook".to_string(), "transition name"),
                ("priority -1.5".to_string(), "transition priority"),
            ]
        );
        for default in [Some(PrioritySummary::Number(0.0)), None] {
            assert_eq!(
                texts(transition_rows(
                    "Cook",
                    None,
                    None,
                    None,
                    default.as_ref(),
                    None,
                    None,
                    None,
                    None,
                    None,
                    Tries::ONE,
                    false
                )),
                [("Cook".to_string(), "transition name")],
                "{default:?}: nothing drawn"
            );
        }
        let whats: Vec<String> = transition_rows(
            "Cook",
            Some(2),
            None,
            None,
            Some(&five),
            None,
            Some(&fits),
            None,
            None,
            None,
            Tries::ONE,
            false,
        )
        .into_iter()
        .map(|row| row.what)
        .collect();
        assert_eq!(
            whats,
            [
                "the transition's name",
                "auto-concurrency, up to 2 firings reserved, in flight or between tries at once",
                "holds back transitions of lower priority in this net",
                "guard, which must pass for the transition to be enabled",
            ]
        );

        // A name of 14 and a row of 12, each 1.2 times its size, and 4
        // above and below, rounded up; `priority urgency`, 16 characters
        // of 7.2, and 8 a side.
        let small = Point::new(20.0, 20.0);
        assert_eq!(
            transition_size(
                small,
                [transition_rows(
                    "T",
                    None,
                    None,
                    None,
                    Some(&urgency),
                    None,
                    None,
                    None,
                    None,
                    None,
                    Tries::ONE,
                    false
                )]
            ),
            Point::new(116.0 + 16.0, 40.0)
        );
    }

    /// A transition of more than 1 try has a row for its tries and its
    /// wait between them, in the library's words for the wait, `at once`,
    /// `waits 30s`, `waits 1s doubling`, `waits until every 5min`, `waits
    /// until daily at 08:00 +01:00`, `waits` and a designer's by its name, a
    /// parameter in angle brackets; and one switched off when a firing
    /// fails has a row `switched off when failed`: both after its deadline
    /// and before `waits for launch`, as petritype-dot draws them. One try,
    /// not switched off, draws neither, whatever its wait.
    #[test]
    fn tries_are_a_row_with_their_wait_and_a_switch_off_another() {
        let texts = |tries: Tries<'_>, waits_for_launch: bool| -> Vec<String> {
            transition_rows(
                "Charge",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                tries,
                waits_for_launch,
            )
            .into_iter()
            .skip(1)
            .map(|row| row.text)
            .collect()
        };
        let waits = |wait: &petritype::Timing| {
            texts(
                Tries {
                    tries: 3,
                    wait: Some(wait),
                    switched_off_when_failed: false,
                },
                false,
            )
        };
        let designer = petritype::Timing::function("backoff", (), |_: petritype::SystemTime| {
            None::<petritype::SystemTime>
        });
        for (wait, row) in [
            (petritype::Timing::after(Duration::ZERO), "tries 3, at once"),
            (
                petritype::Timing::after(Duration::from_secs(30)),
                "tries 3, waits 30s",
            ),
            (
                petritype::Timing::after(petritype::TimingArgument::Parameter("pause".into())),
                "tries 3, waits <pause>",
            ),
            (
                petritype::Timing::doubling(Duration::from_secs(1)),
                "tries 3, waits 1s doubling",
            ),
            (
                petritype::Timing::every(Duration::from_secs(300)).into(),
                "tries 3, waits until every 5min",
            ),
            (
                petritype::Timing::daily_at("08:00", "+01:00"),
                "tries 3, waits until daily at 08:00 +01:00",
            ),
            (designer, "tries 3, waits backoff"),
        ] {
            assert_eq!(waits(&wait), [row]);
        }
        let doubling = petritype::Timing::doubling(Duration::from_secs(1));
        assert_eq!(
            texts(
                Tries {
                    tries: 2,
                    wait: Some(&doubling),
                    switched_off_when_failed: true,
                },
                true,
            ),
            [
                "tries 2, waits 1s doubling",
                "switched off when failed",
                "waits for launch"
            ]
        );
        assert_eq!(
            texts(
                Tries {
                    tries: 1,
                    wait: Some(&doubling),
                    switched_off_when_failed: true,
                },
                false,
            ),
            ["switched off when failed"]
        );
        assert!(texts(Tries::ONE, false).is_empty());
    }

    /// How many of a transition's calls share one of a run's threads,
    /// other than 1, is a row of its box straight after the auto-concurrency
    /// and before the priority, `10 per thread`, which the box makes room
    /// for; at 1, or unsaid, there is no such row. The row says what it is,
    /// in petritype-dot's words.
    #[test]
    fn a_transition_box_has_a_row_for_a_per_thread_other_than_one() {
        let texts = |rows: Vec<BoxRow>| -> Vec<(String, &'static str)> {
            rows.into_iter().map(|row| (row.text, row.name)).collect()
        };
        let five = PrioritySummary::Number(5.0);
        assert_eq!(
            texts(transition_rows(
                "Dry",
                Some(3),
                None,
                Some(10),
                Some(&five),
                None,
                None,
                None,
                None,
                None,
                Tries::ONE,
                false
            )),
            [
                ("Dry".to_string(), "transition name"),
                ("x3".to_string(), "transition auto-concurrency"),
                ("10 per thread".to_string(), "transition per thread"),
                ("priority 5".to_string(), "transition priority"),
            ]
        );
        assert_eq!(
            texts(transition_rows(
                "Dry",
                None,
                None,
                Some(2),
                None,
                None,
                None,
                None,
                None,
                None,
                Tries::ONE,
                false
            )),
            [
                ("Dry".to_string(), "transition name"),
                ("2 per thread".to_string(), "transition per thread"),
            ]
        );
        for one in [Some(1), None] {
            assert_eq!(
                texts(transition_rows(
                    "Dry",
                    None,
                    None,
                    one,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Tries::ONE,
                    false
                )),
                [("Dry".to_string(), "transition name")],
                "{one:?}: nothing drawn"
            );
        }
        let whats: Vec<String> = transition_rows(
            "Dry",
            None,
            None,
            Some(10),
            None,
            None,
            None,
            None,
            None,
            None,
            Tries::ONE,
            false,
        )
        .into_iter()
        .map(|row| row.what)
        .collect();
        assert_eq!(
            whats,
            [
                "the transition's name",
                "10 of its calls share one of the run's threads",
            ]
        );

        // A name of 14 and a row of 12, each 1.2 times its size, and 4
        // above and below, rounded up; `10 per thread`, 13 characters of
        // 7.2 rounded up, and 8 a side.
        let small = Point::new(20.0, 20.0);
        assert_eq!(
            transition_size(
                small,
                [transition_rows(
                    "T",
                    None,
                    None,
                    Some(10),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Tries::ONE,
                    false
                )]
            ),
            Point::new(94.0 + 16.0, 40.0)
        );
    }

    /// A transition that fires in batches has a row of its box straight
    /// after the auto-concurrency and before the calls per thread, written
    /// as the library's batch writes itself, `batch`, `batch 5..any`,
    /// `batch 1..10`, `batch 5..10`, and saying what it is in
    /// petritype-dot's words; one that does not has no such row. The
    /// inspector repeats it.
    #[test]
    fn a_batch_is_a_row_after_the_auto_concurrency_and_before_the_per_thread() {
        let rows = |batch: Option<Batch>| -> Vec<(String, String, &'static str)> {
            transition_rows(
                "Throw",
                Some(3),
                batch,
                Some(10),
                None,
                None,
                None,
                None,
                None,
                None,
                Tries::ONE,
                false,
            )
            .into_iter()
            .map(|row| (row.text, row.what, row.name))
            .collect()
        };
        let batch = |at_least, at_most| Some(Batch { at_least, at_most });
        let row = |text: &str, bounds: &str| {
            (
                text.to_string(),
                format!(
                    "batch firing: each firing does the transition as many times as fit{bounds}, \
                     as one firing"
                ),
                "transition batch",
            )
        };
        for (declared, drawn) in [
            (batch(1, None), row("batch", "")),
            (batch(5, None), row("batch 5..any", ", at least 5")),
            (batch(1, Some(10)), row("batch 1..10", ", at most 10")),
            (batch(5, Some(10)), row("batch 5..10", ", from 5 to 10")),
        ] {
            let rows = rows(declared);
            let names: Vec<&str> = rows.iter().map(|(_, _, name)| *name).collect();
            assert_eq!(
                names,
                [
                    "transition name",
                    "transition auto-concurrency",
                    "transition batch",
                    "transition per thread",
                ],
                "{declared:?}"
            );
            assert_eq!(rows[2], drawn, "{declared:?}");
        }
        assert!(
            rows(None)
                .iter()
                .all(|(_, _, name)| *name != "transition batch"),
            "nothing drawn"
        );
        assert!(INSPECTED_ROWS.contains(&"transition batch"));
    }

    /// A guarded transition is drawn with its guard as one bracketed line
    /// under its name, whole, the two lines centred on its box together;
    /// an unguarded one with its name alone at the centre. Every box is the
    /// layout's transition size, made room in for the widest guard, which
    /// the layout spaced the nodes for.
    #[test]
    fn a_guarded_transition_is_drawn_with_its_guard_under_its_name() {
        use petritype::{Guard, Lent, NetBuilder, TakeArc};

        use crate::mirror::NetRes;
        use crate::view::ViewIndex;

        let long = "a_guard_whose_name_is_long_enough_to_be_cut_short_if_anything_were";
        let mut b = NetBuilder::new();
        let parcels = b.place::<(u32, i64)>("Parcels");
        let vans = b.place::<(u32, i64)>("Vans");
        let loaded = b.place::<u32>("Loaded");
        b.key(parcels, "zone", |parcel: &(u32, i64)| parcel.1);
        b.key(vans, "zone", |van: &(u32, i64)| van.1);
        let load = b
            .transition(
                "Load",
                (
                    TakeArc::new(parcels).named("parcel"),
                    TakeArc::new(vans).named("van"),
                ),
                (loaded.named("loaded"),),
                |parcel: Lent<(u32, i64)>, _: Lent<(u32, i64)>| (parcel.0,),
            )
            .guard(Guard::all_of([
                Guard::same_key(("parcel", "zone"), ("van", "zone")),
                Guard::all_of([
                    Guard::function(
                        "fits",
                        ("parcel", "van"),
                        |_: &(u32, i64), _: &(u32, i64)| true,
                    ),
                    Guard::function(long, ("parcel",), |_: &(u32, i64)| true),
                ]),
            ]))
            .id();
        let unload = b
            .transition(
                "Unload",
                (TakeArc::new(loaded).named("loaded"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        let net = b.build().expect("the net builds");
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            Theme::default(),
        );
        app.update();
        let world = app.world_mut();
        world.run_system_once(attach_transition_visuals).unwrap();
        let line = format!("[parcel.zone = van.zone and (fits and {long})]");
        let size = world.resource::<LayoutRes>().transition_size;
        assert_eq!(
            size,
            Point::new((line.len() * 36).div_ceil(5) as f32 + 16.0, 50.0),
            "the layout spaced the nodes for the widest box"
        );
        let index = world.resource::<ViewIndex>();
        let (load, unload) = (index.transitions[&load], index.transitions[&unload]);
        let mut texts = world.query::<(&Text2d, &TextFont, &Name, &Transform, &ChildOf)>();
        let mut lines = |of: Entity| -> Vec<(String, String, bevy::text::FontSize, f32)> {
            let mut lines: Vec<_> = texts
                .iter(world)
                .filter(|(.., parent)| parent.parent() == of)
                .map(|(text, font, name, at, _)| {
                    (
                        name.as_str().to_string(),
                        text.0.clone(),
                        font.font_size,
                        at.translation.y,
                    )
                })
                .collect();
            lines.sort_by(|a, b| a.0.cmp(&b.0));
            lines
        };
        let px = bevy::text::FontSize::Px;
        assert_eq!(
            lines(load),
            [
                ("transition guard".to_string(), line.clone(), px(12.0), -8.4),
                (
                    "transition name".to_string(),
                    "Load".to_string(),
                    px(14.0),
                    7.2
                ),
            ]
        );
        assert_eq!(
            lines(unload),
            [(
                "transition name".to_string(),
                "Unload".to_string(),
                px(14.0),
                0.0
            )]
        );
        for box_of in [load, unload] {
            let sprite = world.get::<Sprite>(box_of).expect("a box");
            assert_eq!(sprite.custom_size, Some(size.to_bevy()));
        }
    }

    /// A transition whose auto-concurrency is above 1 is drawn with it as a
    /// row straight after its name, `x3`, before its guard, the rows
    /// centred on the box together, and the box made room in for three
    /// rows; at 1 nothing is drawn for it.
    #[test]
    fn a_transitions_auto_concurrency_above_one_is_drawn_after_its_name() {
        use petritype::{Guard, Lent, NetBuilder, TakeArc};

        use crate::mirror::NetRes;
        use crate::view::ViewIndex;

        let mut b = NetBuilder::new();
        let orders = b.place::<u32>("Orders");
        let plates = b.place::<u32>("Plates");
        let served = b.place::<u32>("Served");
        let cook = b
            .transition(
                "Cook",
                (TakeArc::new(orders).named("order"),),
                (plates.named("plate"),),
                |order: Lent<u32>| (*order,),
            )
            .auto_concurrency(3)
            .guard(Guard::function("hot", ("order",), |_: &u32| true))
            .id();
        let plate = b
            .transition(
                "Plate",
                (TakeArc::new(plates).named("plate"),),
                (served.named("served"),),
                |plate: Lent<u32>| (*plate,),
            )
            .auto_concurrency(2)
            .id();
        let serve = b
            .transition(
                "Serve",
                (TakeArc::new(served).named("served"),),
                (),
                |_: Lent<u32>| {},
            )
            .auto_concurrency(1)
            .id();
        let net = b.build().expect("the net builds");
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            Theme::default(),
        );
        app.update();
        let world = app.world_mut();
        world.run_system_once(attach_transition_visuals).unwrap();
        let size = world.resource::<LayoutRes>().transition_size;
        assert_eq!(
            size,
            Point::new(120.0, 54.0),
            "the configured width, and three rows high"
        );
        let index = world.resource::<ViewIndex>();
        let boxes = [cook, plate, serve].map(|t| index.transitions[&t]);
        let mut texts = world.query::<(&Text2d, &TextFont, &Name, &Transform, &ChildOf)>();
        let mut lines = |of: Entity| -> Vec<(String, String, bevy::text::FontSize, f32)> {
            let mut lines: Vec<_> = texts
                .iter(world)
                .filter(|(.., parent)| parent.parent() == of)
                .map(|(text, font, name, at, _)| {
                    (
                        name.as_str().to_string(),
                        text.0.clone(),
                        font.font_size,
                        at.translation.y,
                    )
                })
                .collect();
            // Top to bottom.
            lines.sort_by(|a, b| b.3.total_cmp(&a.3));
            lines
        };
        let px = bevy::text::FontSize::Px;
        let near = |drawn: Vec<(String, String, bevy::text::FontSize, f32)>,
                    wanted: &[(&str, &str, f32, f32)]| {
            assert_eq!(drawn.len(), wanted.len(), "{drawn:?}");
            for (drawn, wanted) in drawn.iter().zip(wanted) {
                assert_eq!(
                    (drawn.0.as_str(), drawn.1.as_str(), drawn.2),
                    (wanted.0, wanted.1, px(wanted.2))
                );
                assert!((drawn.3 - wanted.3).abs() < 1e-4, "{drawn:?} at {wanted:?}");
            }
        };
        // Lines of 16.8, 14.4 and 14.4, centred together.
        near(
            lines(boxes[0]),
            &[
                ("transition name", "Cook", 14.0, 14.4),
                ("transition auto-concurrency", "x3", 12.0, -1.2),
                ("transition guard", "[hot]", 12.0, -15.6),
            ],
        );
        near(
            lines(boxes[1]),
            &[
                ("transition name", "Plate", 14.0, 7.2),
                ("transition auto-concurrency", "x2", 12.0, -8.4),
            ],
        );
        near(lines(boxes[2]), &[("transition name", "Serve", 14.0, 0.0)]);
        for box_of in boxes {
            let sprite = world.get::<Sprite>(box_of).expect("a box");
            assert_eq!(sprite.custom_size, Some(size.to_bevy()));
        }
    }

    /// Each transition's rows in a drawn app, top to bottom, by name and
    /// text, in declaration order.
    fn rows_drawn(app: &mut App) -> Vec<Vec<(String, String)>> {
        app.update();
        let world = app.world_mut();
        world.run_system_once(attach_transition_visuals).unwrap();
        let mut boxes: Vec<_> = world
            .resource::<crate::view::ViewIndex>()
            .transitions
            .iter()
            .map(|(id, entity)| (*id, *entity))
            .collect();
        boxes.sort_by_key(|(id, _)| *id);
        let mut texts = world.query::<(&Text2d, &Name, &Transform, &ChildOf)>();
        boxes
            .into_iter()
            .map(|(_, of)| {
                let mut rows: Vec<_> = texts
                    .iter(world)
                    .filter(|(.., parent)| parent.parent() == of)
                    .map(|(text, name, at, _)| {
                        (name.as_str().to_string(), text.0.clone(), at.translation.y)
                    })
                    .collect();
                rows.sort_by(|a, b| b.2.total_cmp(&a.2));
                rows.into_iter()
                    .map(|(name, text, _)| (name, text))
                    .collect()
            })
            .collect()
    }

    /// A transition's priority other than 0 is drawn as a row after its
    /// auto-concurrency and before its guard, `priority 5` for a number and
    /// `priority urgency` for a function, alike for a net in process and a
    /// net on a runner, whose topology carries it; the default draws
    /// nothing.
    #[test]
    fn a_transitions_priority_is_drawn_after_its_auto_concurrency() {
        use petritype::{Guard, Lent, NetBuilder, Priority, TakeArc};

        use crate::mirror::NetRes;
        use crate::remote::testing::{live_on, no_progress, place, transition_with};

        let row = |name: &str, text: &str| (name.to_string(), text.to_string());
        let wanted = vec![
            vec![
                row("transition name", "Cook"),
                row("transition auto-concurrency", "x2"),
                row("transition priority", "priority 5"),
                row("transition guard", "[hot]"),
            ],
            vec![
                row("transition name", "Rush"),
                row("transition priority", "priority urgency"),
            ],
            vec![row("transition name", "Serve")],
        ];

        let mut b = NetBuilder::new();
        let orders = b.place::<u32>("Orders");
        let plates = b.place::<u32>("Plates");
        b.transition(
            "Cook",
            (TakeArc::new(orders).named("order"),),
            (plates.named("plate"),),
            |order: Lent<u32>| (*order,),
        )
        .auto_concurrency(2)
        .priority(5.0)
        .guard(Guard::function("hot", ("order",), |_: &u32| true));
        b.transition(
            "Rush",
            (TakeArc::new(orders).named("order"),),
            (),
            |_: Lent<u32>| {},
        )
        .priority(Priority::function("urgency", ("order",), |order: &u32| {
            f64::from(*order)
        }));
        b.transition(
            "Serve",
            (TakeArc::new(plates).named("plate"),),
            (),
            |_: Lent<u32>| {},
        );
        let net = b.build().expect("the net builds");
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            Theme::default(),
        );
        assert_eq!(rows_drawn(&mut app), wanted, "in process");

        let (remote, _handle) = live_on(serde_json::json!({
            "protocol_version": 4, "runtime": "rust", "net": "kitchen", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("Orders"), place("Plates")],
                "tie_break": "first_declared",
                "transitions": [
                    transition_with("Cook", serde_json::json!({"auto_concurrency": 2, "priority": 5.0,
                     "guard": {"function": "hot"}})),
                    transition_with("Rush", serde_json::json!({"priority": "urgency"})),
                    transition_with("Serve", serde_json::json!({"auto_concurrency": 1, "priority": 0.0})),
                ],
                "arcs": [
                    {"name": "order", "place": "Orders", "transition": "Cook",
                     "direction": "in", "does": "take"},
                    {"name": "plate", "place": "Plates", "transition": "Cook",
                     "direction": "out", "count": 1},
                    {"name": "order", "place": "Orders", "transition": "Rush",
                     "direction": "in", "does": "take"},
                    {"name": "plate", "place": "Plates", "transition": "Serve",
                     "direction": "in", "does": "take"},
                ],
            },
            "marking": {"places": {}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(remote);
            },
            Theme::default(),
        );
        assert_eq!(rows_drawn(&mut app), wanted, "on a runner");
    }

    /// A whole state, every field the protocol always sends, of a net with
    /// one place `Orders` and the `transitions` given, each taking an order,
    /// its topology carrying `extra`'s members too (a `tie_break` there
    /// replaces the default).
    fn whole_state(transitions: serde_json::Value, extra: serde_json::Value) -> serde_json::Value {
        use serde_json::json;
        let names: Vec<String> = transitions
            .as_array()
            .expect("a list")
            .iter()
            .map(|t| t["name"].as_str().expect("a name").to_string())
            .collect();
        let arcs: Vec<serde_json::Value> = names
            .iter()
            .map(|name| {
                json!({"name": "order", "place": "Orders", "transition": name,
                       "direction": "in", "does": "take"})
            })
            .collect();
        let states: serde_json::Map<String, serde_json::Value> = names
            .iter()
            .map(|name| {
                (
                    name.clone(),
                    json!({"switched_on": true, "enabled": false, "reserved": [], "in_flight": [], "between_tries": [],
                                      "enabling_degree": 0, "waiting_for_free_token": false,
                                      "firable": false, "waiting_for_thread": false,
                                      "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}}),
                )
            })
            .collect();
        let mut topology = json!({
            "places": [{"name": "Orders", "type_name": "u32", "serializable": true}],
            "transitions": transitions, "arcs": arcs, "tie_break": "first_declared",
        });
        for (key, value) in extra.as_object().expect("an object") {
            topology[key] = value.clone();
        }
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "kitchen", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": topology,
            "transitions": states,
            "marking": {"places": {"Orders": {"count": 0, "tokens": []}}},
            "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                         "last_landed": null, "last_progress_at": null},
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    /// How many of a transition's calls share one of a run's threads,
    /// other than 1, is drawn as a row straight after its auto-concurrency
    /// and before its priority, `10 per thread`, alike for a net in process
    /// and a net on a runner, whose topology carries it; 1 draws nothing.
    #[test]
    fn a_transitions_per_thread_is_drawn_after_its_auto_concurrency() {
        use petritype::{Lent, NetBuilder, TakeArc};
        use serde_json::json;

        use crate::mirror::NetRes;
        use crate::remote::testing::live_on;

        let row = |name: &str, text: &str| (name.to_string(), text.to_string());
        let wanted = vec![
            vec![
                row("transition name", "Dry"),
                row("transition auto-concurrency", "x3"),
                row("transition per thread", "10 per thread"),
                row("transition priority", "priority 5"),
            ],
            vec![
                row("transition name", "Fire"),
                row("transition per thread", "2 per thread"),
            ],
            vec![row("transition name", "Glaze")],
        ];

        let mut b = NetBuilder::new();
        let orders = b.place::<u32>("Orders");
        b.transition(
            "Dry",
            (TakeArc::new(orders).named("order"),),
            (),
            |_: Lent<u32>| {},
        )
        .auto_concurrency(3)
        .per_thread(10)
        .priority(5.0);
        b.transition(
            "Fire",
            (TakeArc::new(orders).named("order"),),
            (),
            |_: Lent<u32>| {},
        )
        .per_thread(2);
        b.transition(
            "Glaze",
            (TakeArc::new(orders).named("order"),),
            (),
            |_: Lent<u32>| {},
        )
        .per_thread(1);
        let net = b.build().expect("the net builds");
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            Theme::default(),
        );
        assert_eq!(rows_drawn(&mut app), wanted, "in process");

        let declared = |name: &str, firings: u32, calls: u32, priority: f64| {
            json!({"name": name, "runs": "thread", "waits_for_launch": false, "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false,
                   "auto_concurrency": firings, "per_thread": calls, "priority": priority})
        };
        let (remote, _handle) = live_on(whole_state(
            json!([
                declared("Dry", 3, 10, 5.0),
                declared("Fire", 1, 2, 0.0),
                declared("Glaze", 1, 1, 0.0)
            ]),
            json!({}),
        ));
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(remote);
            },
            Theme::default(),
        );
        assert_eq!(rows_drawn(&mut app), wanted, "on a runner");
    }

    /// `selector: pick` alone for a net with a selector, `ties: last
    /// declared` or `ties: round robin` for one without that breaks ties
    /// otherwise than by the first declared, and nothing for the default;
    /// a word this version does not know is written as it came.
    #[test]
    fn a_nets_conflict_caption_names_its_selector_or_a_tie_break_other_than_the_default() {
        use crate::reader::TieBreakSummary;
        let caption = conflict_caption;
        assert_eq!(caption(&TieBreakSummary::FirstDeclared, None), None);
        assert_eq!(
            caption(&TieBreakSummary::LastDeclared, None).as_deref(),
            Some("ties: last declared")
        );
        assert_eq!(
            caption(&TieBreakSummary::RoundRobin, None).as_deref(),
            Some("ties: round robin")
        );
        assert_eq!(
            caption(&TieBreakSummary::LastDeclared, Some("prefer_urgent")).as_deref(),
            Some("selector: prefer_urgent"),
            "the tie-break unused"
        );
        assert_eq!(
            caption(&TieBreakSummary::Other("coin_flip".into()), None).as_deref(),
            Some("ties: coin flip")
        );
    }

    /// The caption of the net on the canvas, the text of each
    /// [`NetCaption`] there, and where it stands against the lowest box.
    fn canvas_caption(app: &mut App) -> Option<(String, f32, f32)> {
        app.update();
        let world = app.world_mut();
        world.run_system_once(attach_caption_visuals).unwrap();
        let lowest = world
            .query_filtered::<&Transform, (With<TransitionView>, Without<InPane>)>()
            .iter(world)
            .map(|at| at.translation.y)
            .fold(f32::INFINITY, f32::min);
        let half = world.resource::<LayoutRes>().transition_size.y / 2.0;
        let mut captions =
            world.query_filtered::<(&Text2d, &Transform), (With<NetCaption>, Without<InPane>)>();
        let found: Vec<_> = captions
            .iter(world)
            .map(|(text, at)| (text.0.clone(), at.translation.y, lowest - half))
            .collect();
        assert!(found.len() <= 1, "one caption at most: {found:?}");
        found.into_iter().next()
    }

    /// A net that settles a conflict otherwise than by the first declared
    /// with no selector has one caption line under its drawing, the same
    /// for a net in process and a net on a runner, whose topology carries
    /// its `tie_break` and `selector`; the default draws none.
    #[test]
    fn a_nets_caption_under_its_drawing_says_how_it_settles_a_conflict() {
        use petritype::{Lent, NetBuilder, Offered, Selector, TakeArc, TieBreak};
        use serde_json::json;

        use crate::mirror::NetRes;
        use crate::remote::testing::live_on;

        let in_process = |tie_break: Option<TieBreak>, selector: bool| {
            let mut b = NetBuilder::new();
            let orders = b.place::<u32>("Orders");
            for name in ["Cook", "Serve"] {
                b.transition(
                    name,
                    (TakeArc::new(orders).named("order"),),
                    (),
                    |_: Lent<u32>| {},
                );
            }
            if let Some(tie_break) = tie_break {
                b.tie_break(tie_break);
            }
            if selector {
                b.selector(Selector::function("pick", (), |offered: &[Offered]| {
                    offered.first().map(|o| o.transition)
                }));
            }
            let net = b.build().expect("the net builds");
            let mut app = drawn_app_of(
                move |app| {
                    app.insert_resource(NetRes(net));
                },
                Theme::default(),
            );
            canvas_caption(&mut app)
        };
        let on_a_runner = |extra: serde_json::Value| {
            let declared = |name: &str| {
                json!({"name": name, "runs": "thread", "waits_for_launch": false, "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false,
                       "auto_concurrency": 1, "per_thread": 1, "priority": 0.0})
            };
            let (remote, _handle) = live_on(whole_state(
                json!([declared("Cook"), declared("Serve")]),
                extra,
            ));
            let mut app = drawn_app_of(
                move |app| {
                    app.insert_resource(remote);
                },
                Theme::default(),
            );
            canvas_caption(&mut app)
        };
        let text = |found: Option<(String, f32, f32)>| {
            if let Some((_, y, bottom)) = &found {
                assert!(y < bottom, "{found:?}: under the lowest box");
            }
            found.map(|(text, _, _)| text)
        };

        assert_eq!(text(in_process(None, false)), None);
        assert_eq!(text(in_process(Some(TieBreak::FirstDeclared), false)), None);
        assert_eq!(
            text(in_process(Some(TieBreak::LastDeclared), false)).as_deref(),
            Some("ties: last declared")
        );
        assert_eq!(
            text(in_process(Some(TieBreak::RoundRobin), false)).as_deref(),
            Some("ties: round robin")
        );
        assert_eq!(
            text(in_process(Some(TieBreak::LastDeclared), true)).as_deref(),
            Some("selector: pick")
        );

        assert_eq!(text(on_a_runner(json!({}))), None);
        assert_eq!(
            text(on_a_runner(json!({"tie_break": "last_declared"}))).as_deref(),
            Some("ties: last declared")
        );
        assert_eq!(
            text(on_a_runner(json!({"tie_break": "round_robin"}))).as_deref(),
            Some("ties: round robin")
        );
        assert_eq!(
            text(on_a_runner(
                json!({"tie_break": "last_declared", "selector": "prefer_urgent"})
            ))
            .as_deref(),
            Some("selector: prefer_urgent")
        );
    }

    /// The outline of a transition that is enabled and not launching: three
    /// closed rectangles a unit apart in the colour given, the outermost a
    /// unit inside its box, so that the band runs along the inside of its
    /// edge; the colour is the enabled fill, opaque, and the box is filled
    /// as an idle one is.
    #[test]
    fn a_waiting_transition_is_outlined_inside_its_box_in_the_enabled_colour() {
        let (centre, size) = (Vec2::new(10.0, -5.0), Vec2::new(80.0, 40.0));
        let mut gizmos = GizmoBuffer::<ArcGizmos, ()>::new();
        let palette = Palette::LIGHT;
        let colour = waiting_colour(&palette);
        assert_eq!(colour, palette.transition_enabled.with_alpha(1.0));
        waiting_outline(&mut gizmos, centre, size, colour);
        let strips = strips_of(&gizmos);
        assert_eq!(strips.len(), 3, "{strips:?}");
        for (strip, inset) in strips.iter().zip([1.0, 2.0, 3.0]) {
            let half = size / 2.0 - Vec2::splat(inset);
            for point in strip {
                let off = (*point - centre).abs();
                assert!(
                    (off.x - half.x).abs() < 1e-3 || (off.y - half.y).abs() < 1e-3,
                    "{point} on the rectangle {inset} inside"
                );
                assert!(off.x <= half.x + 1e-3 && off.y <= half.y + 1e-3);
            }
        }
        let wanted = LinearRgba::from(colour);
        assert!(
            gizmos
                .strip_colors
                .iter()
                .all(|c| c.red.is_nan() || *c == wanted)
        );
        assert_eq!(
            transition_colour(&palette, TransitionState::Waiting),
            palette.transition_idle
        );
    }

    /// A net drawn in a pane, here the side panel's view of a net a token
    /// carries, is drawn as the canvas draws its net: its caption under it,
    /// a transition that is enabled and not launching waiting, and `not
    /// returned` under the box of a transition whose abandoned function has
    /// not returned; the canvas's net, with a selector, has its own caption.
    #[test]
    fn a_net_in_a_pane_has_its_caption_its_waiting_look_and_its_not_returned_mark() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        use petritype::{Lent, Net, NetBuilder, Offered, Selector, TakeArc, TieBreak};

        let gate = Arc::new(AtomicBool::new(false));
        let held = Arc::clone(&gate);
        let mut shop = NetBuilder::new();
        let rack = shop.place::<u32>("Rack");
        let shelf = shop.place::<u32>("Shelf");
        let jobs = shop.place::<u32>("Jobs");
        shop.seed(rack, [1]);
        let dry = shop
            .transition(
                "Dry",
                (TakeArc::new(rack).named("pot"),),
                (shelf.named("pot").passing_on("pot"),),
                move |pot: Lent<u32>| {
                    while !held.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    (pot.pass_on(),)
                },
            )
            .real_time_limit(Duration::from_millis(20))
            .id();
        let glaze = shop
            .transition(
                "Glaze",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .priority(1.0)
            .id();
        let wash = shop
            .transition(
                "Wash",
                (TakeArc::new(jobs).named("job"),),
                (),
                |_: Lent<u32>| {},
            )
            .id();
        shop.tie_break(TieBreak::LastDeclared).exposed();
        let mut shop = shop.build().expect("the shop builds");
        shop.fire_with(dry, petritype::Launch::WAIT)
            .expect("Dry launches");
        assert_eq!(shop.abandoned().len(), 1, "Dry's function has not returned");
        // The jobs come once Dry has timed out, which Glaze would outrank.
        shop.put(jobs, 1);
        shop.put(jobs, 2);

        let mut b = NetBuilder::new();
        let desk = b.place_nested::<Net>("Desk");
        b.seed(desk, [shop]);
        b.selector(Selector::function("pick", (), |offered: &[Offered]| {
            offered.first().map(|o| o.transition)
        }));
        let mut app = ringed_app(b.build().expect("the net builds"));
        let (token, _, _) = drawn_tokens(&mut app, None, desk.id())[0];
        app.world_mut().resource_mut::<SidePanel>().open = true;
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: desk.id(),
            token,
        };
        for _ in 0..3 {
            app.update();
        }
        let pane = app
            .world()
            .resource::<SidePanel>()
            .pane()
            .expect("the panel's pane");
        let world = app.world_mut();
        world.run_system_once(attach_caption_visuals).unwrap();
        world.run_system_once(mark_not_returned).unwrap();
        let mut captions = world.query_filtered::<(&Text2d, Option<&InPane>), With<NetCaption>>();
        let mut found: Vec<_> = captions
            .iter(world)
            .map(|(text, in_pane)| (text.0.clone(), in_pane.map(|p| p.0)))
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                ("selector: pick".to_string(), None),
                ("ties: last declared".to_string(), Some(pane))
            ]
        );
        let boxes = world
            .get::<Pane>(pane)
            .expect("a pane")
            .index()
            .transitions
            .clone();
        let state = |id| {
            world
                .get::<TransitionView>(boxes[&id])
                .expect("a box")
                .state
        };
        assert_eq!(state(wash), TransitionState::Waiting, "outranked by Glaze");
        assert_eq!(state(glaze), TransitionState::Enabled);
        let mut marks = world.query_filtered::<(&Text2d, &ChildOf), With<NotReturnedMark>>();
        let marks: Vec<_> = marks
            .iter(world)
            .map(|(text, parent)| (text.0.clone(), parent.parent()))
            .collect();
        assert_eq!(marks, [("not returned".to_string(), boxes[&dry])]);
        gate.store(true, Ordering::SeqCst);
    }

    #[test]
    fn a_groups_title_and_its_nodes_names_are_drawn_whole() {
        use serde_json::json;

        use crate::remote::testing::{live_on, no_progress, transition_with};
        use crate::view::ViewIndex;

        // No character in a name means anything: the slashes stay, and the
        // empty name is a group's like any other. Both libraries refuse the
        // empty name at build, so the net comes over a connection, as a
        // runner from before they did could send it.
        let (remote, _handle) = live_on(json!({
            "protocol_version": 4, "runtime": "python", "net": "walk", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "groups": ["Walk/Eat", ""],
                "places": [
                    {"name": "Walk/Trail", "type_name": null, "serializable": false, "group": "Walk/Eat"},
                    {"name": "Walk Paid", "type_name": null, "serializable": false, "group": ""},
                ],
                "tie_break": "first_declared",
                "transitions": [transition_with("Walk/Leg", serde_json::json!({"group": "Walk/Eat"}))],
                "arcs": [
                    {"name": "walk_trail", "place": "Walk/Trail", "transition": "Walk/Leg",
                     "direction": "in", "does": "take"},
                    {"name": "walk_paid", "place": "Walk Paid", "transition": "Walk/Leg",
                     "direction": "out", "count": 1},
                ],
            },
            "marking": {"places": {}},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(remote);
            },
            Theme::default(),
        );
        // The open drawing: every group in its frame.
        app.world_mut()
            .resource_mut::<crate::ClosedGroups>()
            .open_all();
        app.update();
        app.init_resource::<Assets<Mesh>>();
        let world = app.world_mut();
        world.run_system_once(attach_place_visuals).unwrap();
        world.run_system_once(attach_transition_visuals).unwrap();
        world.run_system_once(attach_group_visuals).unwrap();
        let mut labels: Vec<String> = world
            .query::<(&Text2d, &Name)>()
            .iter(world)
            .filter(|(_, name)| ["place name", "transition name"].contains(&name.as_str()))
            .map(|(text, _)| text.0.clone())
            .collect();
        labels.sort();
        assert_eq!(labels, ["Walk Paid", "Walk/Leg", "Walk/Trail"]);
        let titles: Vec<(String, Paint)> = world
            .resource::<ViewIndex>()
            .groups
            .iter()
            .map(|&entity| {
                (
                    world.get::<Text2d>(entity).expect("a title").0.clone(),
                    *world.get::<Paint>(entity).expect("painted"),
                )
            })
            .collect();
        assert_eq!(
            titles,
            [
                ("Walk/Eat".to_string(), Paint::GroupTitle),
                (String::new(), Paint::GroupTitle)
            ]
        );
    }

    #[test]
    fn a_closed_groups_box_is_filled_titled_and_counts_its_tokens_live_and_from_the_history() {
        use petritype::{Lent, NetBuilder, TakeArc};

        use crate::mirror::NetRes;
        use crate::thumbnail::History;
        use crate::view::ViewIndex;

        // `Home -Leave-> On Road`, `Leave` and `On Road` in `Road`, closed
        // at the start; three at home.
        let mut b = NetBuilder::new();
        let road = b.group("Road");
        let home = b.place::<u32>("Home");
        let on_road = b.place::<u32>("On Road");
        b.in_group(road, on_road);
        b.seed(home, [1, 2, 3]);
        b.transition(
            "Leave",
            (TakeArc::new(home).named("n"),),
            (on_road.named("on_road").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        )
        .group(road);
        let mut app = drawn_app(b.build().expect("the net builds"));
        app.init_resource::<Assets<Mesh>>().add_systems(
            Update,
            (attach_group_visuals, update_group_counts)
                .chain()
                .after(ThumbnailSystems)
                .after(history_view::follow_tokens),
        );
        app.update();
        let entity = app.world().resource::<ViewIndex>().groups[0];
        assert!(app.world().get::<GroupView>(entity).unwrap().closed);
        assert!(app.world().get::<Mesh2d>(entity).is_some(), "filled");
        let texts = |app: &mut App| {
            let world = app.world_mut();
            let mut texts: Vec<(String, String)> = world
                .query::<(&Text2d, &Name, &ChildOf)>()
                .iter(world)
                .filter(|(_, _, parent)| parent.parent() == entity)
                .map(|(text, name, _)| (name.as_str().to_string(), text.0.clone()))
                .collect();
            texts.sort();
            texts
        };
        let shown = |title: &str, count: &str| {
            vec![
                ("closed group count".to_string(), count.to_string()),
                ("closed group title".to_string(), title.to_string()),
            ]
        };
        assert_eq!(texts(&mut app), shown("Road", "0 tokens"));

        // Two on the road: the box counts them.
        for _ in 0..2 {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .fire_with(None, petritype::Launch::WAIT)
                .expect("Leave fires");
            app.update();
        }
        app.update();
        assert_eq!(texts(&mut app), shown("Road", "2 tokens"));

        // The history at its first landing: the box counts what the fold
        // has there, one, and the live count again when it stops; at the
        // launch before it, none yet.
        {
            let mut history = app.world_mut().resource_mut::<History>();
            history.toggle();
        }
        app.update();
        let first = app
            .world()
            .resource::<History>()
            .range()
            .expect("a range")
            .0;
        app.world_mut().resource_mut::<History>().seek(first);
        app.update();
        assert_eq!(texts(&mut app), shown("Road", "0 tokens"));
        app.world_mut().resource_mut::<History>().seek(first + 1);
        app.update();
        assert_eq!(texts(&mut app), shown("Road", "1 token"));
        app.world_mut().resource_mut::<History>().toggle();
        app.update();
        assert_eq!(texts(&mut app), shown("Road", "2 tokens"));
    }

    #[test]
    fn a_closed_groups_box_takes_the_mark_the_history_gives_the_transitions_hidden_in_it() {
        use petritype::{Lent, NetBuilder, TakeArc};

        use crate::mirror::NetRes;
        use crate::thumbnail::{Drawing, History};
        use crate::view::ViewIndex;

        // `Home -Leave-> On Road`, `Leave` and `On Road` in `Road`, closed
        // at the start; three at home.
        let mut b = NetBuilder::new();
        let road = b.group("Road");
        let home = b.place::<u32>("Home");
        let on_road = b.place::<u32>("On Road");
        b.in_group(road, on_road);
        b.seed(home, [1, 2, 3]);
        // Each Leave waits at the gate, so that the third stays in flight.
        let gate = crate::gate::Gate::default();
        let leaving = gate.clone();
        let leave = b
            .transition(
                "Leave",
                (TakeArc::new(home).named("n"),),
                (on_road.named("on_road").passing_on("n"),),
                move |n: Lent<u32>| {
                    leaving.wait();
                    (n.pass_on(),)
                },
            )
            .group(road)
            .id();
        let mut app = drawn_app(b.build().expect("the net builds"));
        app.init_resource::<Assets<Mesh>>().add_systems(
            Update,
            (attach_group_visuals, restyle_group_boxes)
                .chain()
                .after(ThumbnailSystems)
                .after(history_view::follow_tokens),
        );
        app.update();
        let entity = app.world().resource::<ViewIndex>().groups[0];
        let fill = |app: &App| {
            let handle = &app
                .world()
                .get::<MeshMaterial2d<ColorMaterial>>(entity)
                .expect("a fill")
                .0;
            let colour = app
                .world()
                .resource::<Assets<ColorMaterial>>()
                .get(handle)
                .expect("the material")
                .color;
            (handle.clone(), colour)
        };
        let idle = app
            .world()
            .resource::<ViewAssets>()
            .place_material(PlaceState::Idle);
        let at_rest = Theme::default().palette().place_fill;
        assert_eq!(fill(&app), (idle.clone(), at_rest), "live, a place's fill");

        // Two fired, then a third launched and in flight.
        gate.let_through(2);
        for _ in 0..2 {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .fire_with(None, petritype::Launch::WAIT)
                .expect("Leave fires");
            app.update();
        }
        let firing = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire(leave)
            .expect("Leave can fire")
            .expect("named");
        app.update();
        {
            let mut history = app.world_mut().resource_mut::<History>();
            history.toggle();
        }
        app.update();
        app.update();
        let palette = drawing_palette(Theme::default());
        let fold = |app: &mut App| {
            app.world_mut()
                .resource_mut::<History>()
                .fold()
                .cloned()
                .expect("a fold")
        };
        let layout = app.world().resource::<LayoutRes>().0.clone();

        // At the launch, the newest entry: `Leave` in flight in the fold,
        // and the box in the running colour, as `Leave` would be drawn.
        let shown = fold(&mut app);
        let running = Drawing::History(&shown).transition_colour(leave, &palette);
        assert_eq!(
            running,
            Drawing::History(&shown).group_colour("Road", &layout, &palette)
        );
        assert_eq!(fill(&app).1, running, "in flight");
        assert_ne!(fill(&app).0, idle, "a material of its own");

        // At the second firing, before the launch: lit by the firing, as
        // `Leave` flashes and fades, and no longer in the running colour.
        let (first, last) = app.world().resource::<History>().range().expect("a range");
        let fired = (first..last)
            .rev()
            .find(|&k| {
                matches!(
                    app.world()
                        .resource::<History>()
                        .events()
                        .unwrap()
                        .get(k)
                        .map(|logged| &logged.entry),
                    Some(petritype_activity::Entry::Landed { .. })
                )
            })
            .expect("a firing before the launch");
        app.world_mut().resource_mut::<History>().seek(fired);
        app.update();
        let shown = fold(&mut app);
        let lit = Drawing::History(&shown).group_colour("Road", &layout, &palette);
        assert_eq!(fill(&app).1, lit);
        assert_ne!(lit, running);
        assert_ne!(lit, at_rest, "lit by the firing");

        // The history off: the shared place fill again.
        app.world_mut().resource_mut::<History>().toggle();
        app.update();
        assert_eq!(fill(&app), (idle, at_rest));
        gate.open();
        let landed = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .wait(&[firing])
            .unwrap();
        assert!(landed[0].landed());
    }

    fn visibility(world: &World, entity: Entity) -> Visibility {
        *world.get::<Visibility>(entity).unwrap()
    }

    #[test]
    fn a_waiting_or_filtered_token_is_hidden() {
        let mut world = World::new();
        let second = Duration::from_secs(1);
        let waiting = token(
            &mut world,
            Some(Tween::new(Vec2::ZERO, Vec2::X, second).delayed(second)),
            false,
        );
        let moving = token(
            &mut world,
            Some(Tween::new(Vec2::ZERO, Vec2::X, second)),
            false,
        );
        let resting = token(&mut world, None, false);
        let overflow = token(&mut world, None, true);
        let filtered = token(&mut world, None, false);
        world.entity_mut(filtered).insert(FilteredOut);

        world.run_system_once(token_visibility).unwrap();
        assert_eq!(visibility(&world, waiting), Visibility::Hidden);
        assert_eq!(visibility(&world, moving), Visibility::Inherited);
        assert_eq!(visibility(&world, resting), Visibility::Inherited);
        assert_eq!(visibility(&world, overflow), Visibility::Hidden);
        assert_eq!(visibility(&world, filtered), Visibility::Hidden);
        world.entity_mut(filtered).remove::<FilteredOut>();
        world.run_system_once(token_visibility).unwrap();
        assert_eq!(visibility(&world, filtered), Visibility::Inherited);

        world.get_mut::<Tween>(waiting).unwrap().elapsed = second;
        world.run_system_once(token_visibility).unwrap();
        assert_eq!(visibility(&world, waiting), Visibility::Inherited);
    }

    /// Gives a place without a material the theme's idle fill, as
    /// `attach_place_visuals` does with its mesh.
    fn fill_places(
        mut commands: Commands,
        assets: Res<ViewAssets>,
        places: Query<Entity, (With<PlaceView>, Without<MeshMaterial2d<ColorMaterial>>)>,
    ) {
        for place in &places {
            commands
                .entity(place)
                .insert(MeshMaterial2d(assets.place_idle.clone()));
        }
    }

    #[test]
    fn a_place_filled_by_its_token_takes_its_one_tokens_fill_and_loses_it_with_two_or_none() {
        use crate::mirror::MirrorPlugin;
        use crate::remote::testing::{live_on, no_progress, transition};
        use crate::view::ViewIndex;
        use serde_json::json;
        let state = json!({
            "protocol_version": 4, "runtime": "rust", "net": "traffic-light", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Light", "serializable": false, "type_name": "Colour", "style": {"fill": "token"}},
                    {"name": "Waiting", "serializable": false, "type_name": "String"},
                ],
                "tie_break": "first_declared",
                "transitions": [transition("Change")],
                "arcs": [
                    {"name": "light", "place": "Light", "transition": "Change", "direction": "in",
                     "does": "take"},
                    {"name": "light", "place": "Light", "transition": "Change", "direction": "out", "count": 1},
                ],
            },
            "marking": {"places": {
                "Light": {"count": 1, "tokens": [{"id": "1", "label": "\"red\"", "fill": "#ff6347"}]},
                "Waiting": {"count": 1, "tokens": [{"id": "2", "label": "\"Car 1\"", "fill": "#ff6347"}]},
            }},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        });
        let (remote, handle) = live_on(state);
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(remote)
            .init_resource::<Assets<ColorMaterial>>();
        let palette = Theme::default().palette();
        let mut material = |colour: Color| {
            app.world_mut()
                .resource_mut::<Assets<ColorMaterial>>()
                .add(ColorMaterial::from_color(colour))
        };
        let (idle, input, output) = (
            material(palette.place_fill),
            material(palette.place_input),
            material(palette.place_output),
        );
        app.insert_resource(ViewAssets {
            place_idle: idle.clone(),
            place_input: input.clone(),
            place_output: output,
            ..ViewAssets::blank()
        })
        .add_systems(
            Update,
            (fill_places, restyle_places)
                .chain()
                .after(MirrorSystems::Refresh),
        );
        app.update();
        app.update();
        let (light, waiting) = (PlaceId::new(0), PlaceId::new(1));
        let fill = |app: &mut App, place: PlaceId| {
            let entity = app.world().resource::<ViewIndex>().places[&place];
            let handle = app
                .world()
                .get::<MeshMaterial2d<ColorMaterial>>(entity)
                .expect("a material")
                .0
                .clone();
            let colour = app
                .world()
                .resource::<Assets<ColorMaterial>>()
                .get(&handle)
                .map(|material| material.color);
            (handle, colour)
        };
        let tint = |r, g, b| Color::srgba_u8(r, g, b, NODE_ALPHA);
        let notify = |app: &mut App, method: &str, params: serde_json::Value| {
            handle.push(json!({"method": method, "params": params}).to_string());
            app.update();
            app.update();
        };

        assert_eq!(
            fill(&mut app, light).1,
            Some(tint(0xff, 0x63, 0x47)),
            "red, as see-through as the theme's fill"
        );
        assert_eq!(
            fill(&mut app, waiting).0,
            idle,
            "a place without the style keeps the theme's fill, whatever its token"
        );
        let red = fill(&mut app, light).0;

        // Two tokens: the theme's fill.
        notify(
            &mut app,
            "added",
            json!({"place": "Light", "id": "3", "label": "\"green\"", "fill": "#32cd32",
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        assert_eq!(fill(&mut app, light).0, idle, "two tokens");
        // One again, green.
        notify(
            &mut app,
            "removed",
            json!({"place": "Light", "id": "1", "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        assert_eq!(fill(&mut app, light).1, Some(tint(0x32, 0xcd, 0x32)));
        // None: the theme's fill.
        notify(
            &mut app,
            "removed",
            json!({"place": "Light", "id": "3", "marking_stamp": 6, "running": false, "running_stamp": 0}),
        );
        assert_eq!(fill(&mut app, light).0, idle, "empty");
        // One without a fill: the theme's fill.
        notify(
            &mut app,
            "added",
            json!({"place": "Light", "id": "4", "label": "\"off\"",
                   "marking_stamp": 7, "running": false, "running_stamp": 0}),
        );
        assert_eq!(fill(&mut app, light).0, idle, "a token without a fill");
        // Red again, the material it had: one per colour.
        notify(
            &mut app,
            "removed",
            json!({"place": "Light", "id": "4", "marking_stamp": 8, "running": false, "running_stamp": 0}),
        );
        notify(
            &mut app,
            "added",
            json!({"place": "Light", "id": "5", "label": "\"red\"", "fill": "#ff6347",
                   "marking_stamp": 9, "running": false, "running_stamp": 0}),
        );
        assert_eq!(fill(&mut app, light).0, red, "one material per colour");

        // A firing's highlight wins while it lasts.
        let entity = app.world().resource::<ViewIndex>().places[&light];
        app.world_mut().get_mut::<PlaceView>(entity).unwrap().state = PlaceState::InputSelected;
        app.world_mut()
            .entity_mut(entity)
            .remove::<crate::view::PlaceFlash>();
        app.update();
        assert_eq!(fill(&mut app, light).0, input, "the input highlight");
        app.world_mut().get_mut::<PlaceView>(entity).unwrap().state = PlaceState::Idle;
        app.update();
        assert_eq!(fill(&mut app, light).0, red, "and the colour after it");
    }

    /// Gives every transition a sprite, as `attach_transition_visuals` does.
    fn sprite_transitions(
        mut commands: Commands,
        transitions: Query<Entity, (With<TransitionView>, Without<Sprite>)>,
    ) {
        for transition in &transitions {
            commands.entity(transition).insert(Sprite::default());
        }
    }

    #[test]
    fn under_activate_a_fired_transition_is_brighter_than_an_idle_one_and_as_before_without_the_decay()
     {
        use bevy::time::TimeUpdateStrategy;
        use petritype::style::Rgb;
        use petritype::{Lent, NetBuilder, TakeArc, TransitionId};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace, RunMode};
        use crate::thumbnail::{Activities, ThumbnailPlugin, cell_palette};
        use crate::view::ViewIndex;

        // `Loop` would pass a token round `Ring` for ever; its transition
        // function waits at the gate, so that it stays in flight and keeps
        // Activate running. `Once` fires once; `Never` waits on an empty
        // `Dry`. The functions run on threads: a frame that waits for them
        // lands them within it, and nothing is in flight when it ends.
        let gate = crate::gate::Gate::default();
        let circling = gate.clone();
        let mut b = NetBuilder::new();
        let ring = b.place::<u32>("Ring");
        let source = b.place::<u32>("Source");
        let dry = b.place::<u32>("Dry");
        let sink = b.place::<u32>("Sink");
        b.seed(ring, [1]);
        b.seed(source, [1]);
        let looping = b
            .transition(
                "Loop",
                (TakeArc::new(ring).named("n"),),
                (ring.named("ring").passing_on("n"),),
                move |n: Lent<u32>| {
                    circling.wait();
                    (n.pass_on(),)
                },
            )
            .id();
        let once = b
            .transition(
                "Once",
                (TakeArc::new(source).named("n"),),
                (sink.named("sink").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .id();
        let never = b
            .transition(
                "Never",
                (TakeArc::new(dry).named("n"),),
                (sink.named("sink").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .id();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(b.build().expect("the net builds")))
            .insert_resource(Executor::Threads)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .init_resource::<Theme>()
            .add_systems(
                Update,
                (sprite_transitions, restyle_transitions)
                    .chain()
                    .after(ThumbnailSystems),
            );
        app.update();
        *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
        for _ in 0..6 {
            app.update();
        }
        let started = std::time::Instant::now();
        while app
            .world()
            .resource::<NetRes>()
            .0
            .transition_counts(once)
            .landed
            == 0
        {
            assert!(started.elapsed() < Duration::from_secs(2), "Once lands");
            std::thread::sleep(Duration::from_millis(1));
            app.update();
        }
        app.update();
        assert_eq!(*app.world().resource::<RunMode>(), RunMode::Activate);
        let drawn = |app: &App, id: TransitionId| {
            let entity = app.world().resource::<ViewIndex>().transitions[&id];
            let colour = app.world().get::<Sprite>(entity).expect("a sprite").color;
            let state = app
                .world()
                .get::<TransitionView>(entity)
                .expect("a view")
                .state;
            (colour, state)
        };
        let brightness = |colour: Color| {
            let c = colour.to_srgba();
            c.red + c.green + c.blue
        };
        let palette = Theme::default().palette();
        let (fired, state) = drawn(&app, once);
        assert_eq!(state, TransitionState::Idle, "Once fired and cannot again");
        let (idle, _) = drawn(&app, never);
        assert!(
            brightness(fired) > brightness(idle),
            "the fired one is brighter: {fired:?}, {idle:?}"
        );
        assert_ne!(fired, transition_colour(&palette, state), "and decaying");
        // Never fired: the theme's idle colour in the drawing, and the
        // crate's dim green in the thumbnail, which tells a place from a
        // transition at rest.
        assert_eq!(idle, palette.transition_idle, "Never at rest, drawn idle");
        let activities = app.world().resource::<Activities>();
        let shown = activities.canvas().expect("the canvas's activity");
        let cell = shown
            .grid()
            .cell_of(petritype_layout::LayoutNode::Transition(never))
            .expect("Never's cell");
        assert_eq!(
            shown
                .thumbnail(Theme::default())
                .colour_at(cell.column, cell.row),
            Some(petritype_activity::Palette::DARK.transition_dim),
            "Never at rest in the thumbnail"
        );
        // The drawing's palette differs from the thumbnail's in that colour
        // alone, the theme's idle one.
        for (theme, rest) in [
            (Theme::Light, Rgb(226, 232, 240)),
            (Theme::Dark, Rgb(45, 55, 72)),
        ] {
            let drawing = drawing_palette(theme);
            assert_eq!(drawing.transition_dim, rest, "{theme:?}");
            assert_eq!(
                petritype_activity::Palette {
                    transition_dim: cell_palette(theme).transition_dim,
                    ..drawing
                },
                cell_palette(theme),
                "{theme:?}"
            );
        }
        let (running, state) = drawn(&app, looping);
        assert_eq!(state, TransitionState::Running);
        assert_eq!(running, palette.transition_running, "in flight as ever");

        app.world_mut()
            .resource_mut::<Activities>()
            .settings_mut()
            .decay_in_drawing = false;
        app.update();
        for id in [looping, once, never] {
            let (colour, state) = drawn(&app, id);
            assert_eq!(
                colour,
                transition_colour(&palette, state),
                "{id:?} as before"
            );
        }
        gate.open();
    }

    // ----- the drawing following the history -------------------------------------

    /// `A -> Move -> B -> Pass -> C`, `seed` tokens in `A`.
    fn chain(seed: u32) -> petritype::Net {
        use petritype::{Lent, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let b_place = b.place::<u32>("B");
        let c = b.place::<u32>("C");
        b.seed(a, 1..=seed);
        b.transition(
            "Move",
            (TakeArc::new(a).named("n"),),
            (b_place.named("b_place").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        b.transition(
            "Pass",
            (TakeArc::new(b_place).named("n"),),
            (c.named("c").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        b.build().expect("the net builds")
    }

    /// Gives every canvas place a count text, as `attach_place_visuals`
    /// does.
    fn count_places(
        mut commands: Commands,
        places: Query<Entity, (Added<PlaceView>, Without<InPane>)>,
    ) {
        for place in &places {
            commands.spawn((PlaceCountText, Text2d::new(String::new()), ChildOf(place)));
        }
    }

    /// The mirror and the thumbnail's model on `net` in process, with the
    /// systems that colour the canvas's places and transitions and write
    /// their counts, as `RenderPlugin` orders them, headless.
    fn drawn_app(net: petritype::Net) -> App {
        drawn_app_in(net, Theme::default())
    }

    /// [`drawn_app`] under `theme`, its materials in that theme's colours,
    /// and an `Assets<Image>` for the thumbnail's texture.
    fn drawn_app_in(net: petritype::Net, theme: Theme) -> App {
        drawn_app_of(
            move |app| {
                app.insert_resource(crate::mirror::NetRes(net));
            },
            theme,
        )
    }

    /// [`drawn_app_in`] on the source `source` inserts, a net in process
    /// or a remote one.
    fn drawn_app_of(source: impl FnOnce(&mut App), theme: Theme) -> App {
        use bevy::time::TimeUpdateStrategy;

        use crate::mirror::MirrorPlugin;
        use crate::run::{Executor, Pace};
        use crate::thumbnail::ThumbnailPlugin;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .init_resource::<Assets<Image>>()
            .add_plugins((MirrorPlugin, ThumbnailPlugin));
        source(&mut app);
        app.insert_resource(Executor::Blocking)
            .insert_resource(Pace {
                step_tween: Duration::ZERO,
                activate_tween: Duration::ZERO,
            })
            .insert_resource(theme)
            .init_resource::<Assets<ColorMaterial>>();
        let palette = theme.palette();
        let mut materials = app.world_mut().resource_mut::<Assets<ColorMaterial>>();
        let mut material = |colour: Color| materials.add(ColorMaterial::from_color(colour));
        let assets = ViewAssets {
            place_idle: material(palette.place_fill),
            place_input: material(palette.place_input),
            place_output: material(palette.place_output),
            token: material(palette.token),
            ..ViewAssets::blank()
        };
        app.insert_resource(assets).add_systems(
            Update,
            (
                (fill_places, sprite_transitions, count_places),
                (restyle_places, restyle_transitions, update_place_counts),
            )
                .chain()
                .after(ThumbnailSystems)
                .after(history_view::follow_tokens),
        );
        app.update();
        app
    }

    /// A place's fill and a transition's sprite as drawn, and each place's
    /// count text, by id.
    #[allow(clippy::type_complexity)]
    fn drawn(app: &mut App) -> (Vec<Color>, Vec<Color>, Vec<String>) {
        use crate::view::ViewIndex;
        let index = app.world().resource::<ViewIndex>();
        let (places, transitions) = (index.place_order.clone(), index.transition_order.clone());
        let entity_of_place = index.places.clone();
        let entity_of_transition = index.transitions.clone();
        let world = app.world();
        let fills = places
            .iter()
            .map(|id| {
                let handle = &world
                    .get::<MeshMaterial2d<ColorMaterial>>(entity_of_place[id])
                    .expect("a material")
                    .0;
                world
                    .resource::<Assets<ColorMaterial>>()
                    .get(handle)
                    .expect("the material")
                    .color
            })
            .collect();
        let sprites = transitions
            .iter()
            .map(|id| {
                world
                    .get::<Sprite>(entity_of_transition[id])
                    .expect("a sprite")
                    .color
            })
            .collect();
        let counts = places
            .iter()
            .map(|id| {
                let children = world.get::<Children>(entity_of_place[id]).expect("a count");
                children
                    .iter()
                    .find_map(|child| world.get::<Text2d>(child).map(|text| text.0.clone()))
                    .expect("a count text")
            })
            .collect();
        (fills, sprites, counts)
    }

    /// Whether every channel of `colour` lies between those of `a` and `b`,
    /// a rounding either way allowed.
    fn between(colour: Color, a: Color, b: Color) -> bool {
        let [c, a, b] = [colour, a, b].map(|c| c.to_srgba().to_u8_array());
        (0..4).all(|k| {
            let (low, high) = (a[k].min(b[k]), a[k].max(b[k]));
            low.saturating_sub(1) <= c[k] && c[k] <= high.saturating_add(1)
        })
    }

    #[test]
    fn at_the_newest_entry_the_drawing_takes_the_live_decayed_colours_within_one_dwell() {
        use crate::mirror::NetRes;
        use crate::thumbnail::{Activities, Drawing, History, HistoryMode, RecordSettings};
        use crate::view::ViewIndex;

        let mut app = drawn_app(chain(2));
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire_with(None, petritype::Launch::WAIT)
            .expect("Move fires");
        // Three frames on, less than a dwell.
        for _ in 0..3 {
            app.update();
        }
        let dwell = app.world().resource::<RecordSettings>().dwell;
        assert!(Duration::from_millis(16 * 4) < dwell);
        {
            let mut history = app.world_mut().resource_mut::<History>();
            history.toggle();
        }
        app.update();
        assert_eq!(
            app.world().resource::<History>().mode(),
            HistoryMode::Events
        );
        let (places, transitions, _) = drawn(&mut app);
        let fold = app
            .world_mut()
            .resource_mut::<History>()
            .fold()
            .expect("a fold")
            .clone();
        let mut later = fold.clone();
        later.tick(dwell);
        let live = app
            .world()
            .resource::<Activities>()
            .canvas()
            .expect("the canvas's activity")
            .activity()
            .clone();
        let theme = Theme::default();
        let (palette, colours) = (theme.palette(), drawing_palette(theme));
        // The entry shown is Move's landing: B, put into, in the output
        // colour, as live; A, taken from at its launch, from the fold; and
        // every other place from the fold within a dwell of the live
        // colour.
        assert_eq!(places[1], palette.place_output, "B put into");
        let index = app.world().resource::<ViewIndex>();
        let a = index.place_order[0];
        assert_eq!(
            places[0],
            Drawing::History(&fold).place_colour(a, &colours),
            "A from the fold"
        );
        for (k, id) in index.place_order.iter().enumerate().skip(2) {
            let shown = Drawing::History(&fold).place_colour(*id, &colours);
            assert_eq!(places[k], shown, "{id:?} is drawn from the fold");
            let decayed = Drawing::Decay(&live).place_colour(*id, &colours);
            let a_dwell_on = Drawing::History(&later).place_colour(*id, &colours);
            assert!(
                between(decayed, shown, a_dwell_on),
                "{id:?}: the live {decayed:?} within a dwell of {shown:?} and {a_dwell_on:?}"
            );
        }
        for (k, id) in index.transition_order.iter().enumerate() {
            let state = app
                .world()
                .get::<TransitionView>(index.transitions[id])
                .expect("a view")
                .state;
            let shown = Drawing::History(&fold).transition_colour(*id, &colours);
            assert_eq!(transitions[k], shown, "{id:?} is drawn from the fold");
            let decayed = decaying_colour(&palette, Drawing::Decay(&live), theme, *id, state);
            let a_dwell_on = Drawing::History(&later).transition_colour(*id, &colours);
            assert!(
                between(decayed, shown, a_dwell_on),
                "{id:?}: the live {decayed:?} within a dwell of {shown:?} and {a_dwell_on:?}"
            );
        }
        // Move fired: brighter than a dwell on.
        let first = index.transition_order[0];
        assert_ne!(
            Drawing::History(&fold).transition_colour(first, &colours),
            Drawing::History(&later).transition_colour(first, &colours)
        );
    }

    #[test]
    fn stepping_onto_a_fired_entry_draws_its_transition_at_its_brightest_and_the_counts_read_the_fold()
     {
        use crate::mirror::NetRes;
        use crate::run::RunMode;
        use crate::thumbnail::{History, RecordSettings};

        let mut app = drawn_app(chain(2));
        // Two steps, then a firing under Repeat Fire.
        for _ in 0..2 {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .fire_with(None, petritype::Launch::WAIT)
                .expect("it fires");
            app.update();
        }
        let theme = Theme::default();
        let (palette, colours) = (theme.palette(), drawing_palette(theme));
        let fill = |rgb: petritype::style::Rgb| {
            Color::srgba_u8(rgb.0, rgb.1, rgb.2, crate::theme::NODE_ALPHA)
        };
        let brightest = fill(colours.transition_bright);
        assert_eq!(fill(colours.transition_dim), palette.transition_idle);
        {
            let mut history = app.world_mut().resource_mut::<History>();
            history.toggle();
        }
        app.update();
        let first = app
            .world()
            .resource::<History>()
            .range()
            .expect("a range")
            .0;
        // At Move's first launch: in flight in the fold, in the running
        // colour, its token gone from A and not yet in B.
        app.world_mut().resource_mut::<History>().seek(first);
        app.update();
        let (_, transitions, counts) = drawn(&mut app);
        assert_eq!(counts, ["1 token", "0 tokens", "0 tokens"]);
        assert_eq!(transitions[0], palette.transition_running, "Move in flight");
        // At its landing: one token in A and one in B, and Move at full
        // brightness; Pass, enabled now, at rest in the idle grey, since
        // the fold does not know what can fire.
        app.world_mut().resource_mut::<History>().seek(first + 1);
        app.update();
        let (_, transitions, counts) = drawn(&mut app);
        assert_eq!(counts, ["1 token", "1 token", "0 tokens"]);
        assert_eq!(transitions[0], brightest, "Move at its brightest");
        assert_eq!(transitions[1], palette.transition_idle, "Pass at rest");
        let live_pass = app
            .world()
            .get::<TransitionView>(
                app.world().resource::<crate::view::ViewIndex>().transitions
                    [&petritype::TransitionId::new(1)],
            )
            .expect("Pass's view")
            .state;
        assert_eq!(live_pass, TransitionState::Enabled, "live, Pass could fire");

        // Two on, the second firing's landing: it at its brightest, and the
        // first a dwell dimmer unless it is the same transition.
        app.world_mut().resource_mut::<History>().step_forward();
        app.world_mut().resource_mut::<History>().step_forward();
        app.update();
        let (_, after, counts) = drawn(&mut app);
        let lit: Vec<bool> = after.iter().map(|c| *c == brightest).collect();
        assert_eq!(lit.iter().filter(|l| **l).count(), 1, "{after:?}");
        assert_ne!(
            counts,
            ["1 token", "1 token", "0 tokens"],
            "the counts moved"
        );

        // The firing under Repeat Fire: in flight in the fold at its launch,
        // it takes the running colour.
        app.world_mut().resource_mut::<History>().toggle();
        *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
        let fired = app.world().resource::<NetRes>().0.counts().landed;
        for _ in 0..40 {
            app.update();
            if app.world().resource::<NetRes>().0.counts().landed > fired {
                break;
            }
        }
        *app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
        app.update();
        {
            let mut history = app.world_mut().resource_mut::<History>();
            history.toggle();
        }
        app.update();
        let launched = {
            let history = app.world().resource::<History>();
            let events = history.events().expect("the log's player");
            let (first, last) = history.range().expect("a range");
            (first..=last)
                .rev()
                .find(|&k| {
                    matches!(
                        events.get(k).map(|logged| &logged.entry),
                        Some(petritype_activity::Entry::Launched { .. })
                    )
                })
                .expect("its launch")
        };
        app.world_mut().resource_mut::<History>().seek(launched);
        app.update();
        let (_, during, _) = drawn(&mut app);
        assert!(
            during.contains(&palette.transition_running),
            "in flight in the fold: {during:?}"
        );
        assert!(app.world().resource::<RecordSettings>().drawing);

        // Off: the live states' colours again.
        app.world_mut().resource_mut::<History>().toggle();
        app.update();
        let (_, live, counts) = drawn(&mut app);
        let views: Vec<TransitionState> = {
            let index = app.world().resource::<crate::view::ViewIndex>();
            index
                .transition_order
                .iter()
                .map(|id| {
                    app.world()
                        .get::<TransitionView>(index.transitions[id])
                        .expect("a view")
                        .state
                })
                .collect()
        };
        for (colour, state) in live.iter().zip(views) {
            assert_eq!(*colour, transition_colour(&palette, state));
        }
        let live_counts: Vec<String> = {
            let net = &app.world().resource::<NetRes>().0;
            (0..3)
                .map(|k| crate::filter::count_text(net.count(PlaceId::new(k))))
                .collect()
        };
        assert_eq!(counts, live_counts);
    }

    /// The fill of each canvas place as drawn, by id in the view's order.
    fn place_fills(app: &mut App) -> Vec<Color> {
        drawn(app).0
    }

    /// The thumbnail's texture, as painted.
    fn thumbnail_pixels(app: &App) -> Vec<u8> {
        let handle = app
            .world()
            .resource::<crate::thumbnail::ThumbnailImage>()
            .handle()
            .cloned()
            .expect("a texture");
        app.world()
            .resource::<Assets<Image>>()
            .get(&handle)
            .and_then(|image| image.data.clone())
            .expect("pixels")
    }

    /// The thumbnail of the history's fold under `theme`, as the painter
    /// paints it: what the thumbnail shows while the history is on.
    fn fold_pixels(app: &mut App, theme: Theme) -> Vec<u8> {
        use crate::thumbnail::{Activities, History, cell_palette};
        let fold = app
            .world_mut()
            .resource_mut::<History>()
            .fold()
            .cloned()
            .expect("a fold");
        let activities = app.world().resource::<Activities>();
        let grid = activities.canvas().expect("the canvas's activity").grid();
        petritype_activity::Thumbnail::new(&fold, grid, fold.settings().hue, &cell_palette(theme))
            .cells()
            .flat_map(|(_, _, c)| [c.0, c.1, c.2, 255])
            .collect()
    }

    #[test]
    fn by_event_the_entry_shown_fills_its_places_as_a_live_firing_does_and_a_step_moves_the_colours_on()
     {
        use crate::mirror::NetRes;
        use crate::thumbnail::{Drawing, History, HistoryMode};

        for theme in [Theme::Light, Theme::Dark] {
            // One token: Move takes it from A to B, then Pass from B to C.
            let mut app = drawn_app_in(chain(1), theme);
            for _ in 0..2 {
                app.world_mut()
                    .resource_mut::<NetRes>()
                    .0
                    .fire_with(None, petritype::Launch::WAIT)
                    .expect("it fires");
                app.update();
            }
            let palette = theme.palette();
            let colours = drawing_palette(theme);
            let (input, output) = (palette.place_input, palette.place_output);
            {
                let mut history = app.world_mut().resource_mut::<History>();
                history.toggle();
            }
            app.update();
            let (first, last) = app.world().resource::<History>().range().expect("a range");
            assert_eq!(
                last,
                first + 3,
                "{theme:?}: two firings, each launched and landed"
            );
            let fold_colour = |app: &mut App, place: u32| {
                let mut history = app.world_mut().resource_mut::<History>();
                let fold = history.fold().expect("a fold").clone();
                Drawing::History(&fold).place_colour(PlaceId::new(place), &colours)
            };

            // Move's launch: A taken from, B and C from the fold; and so it
            // stays while the history stands still.
            app.world_mut().resource_mut::<History>().seek(first);
            app.update();
            let (b, c) = (fold_colour(&mut app, 1), fold_colour(&mut app, 2));
            assert_eq!(place_fills(&mut app), [input, b, c], "{theme:?}");
            for _ in 0..30 {
                app.update();
            }
            let (b, c) = (fold_colour(&mut app, 1), fold_colour(&mut app, 2));
            assert_eq!(
                place_fills(&mut app),
                [input, b, c],
                "{theme:?}: no fade while it stands"
            );
            assert_eq!(thumbnail_pixels(&app), fold_pixels(&mut app, theme));

            // A step on, its landing: B put into, and A's colour gone.
            app.world_mut().resource_mut::<History>().step_forward();
            app.update();
            let (a, c) = (fold_colour(&mut app, 0), fold_colour(&mut app, 2));
            assert_eq!(place_fills(&mut app), [a, output, c], "{theme:?}");
            assert_ne!(a, input);
            assert_eq!(thumbnail_pixels(&app), fold_pixels(&mut app, theme));

            // Two on, Pass's launch and landing: its places take the
            // colours in turn.
            app.world_mut().resource_mut::<History>().step_forward();
            app.update();
            let (a, c) = (fold_colour(&mut app, 0), fold_colour(&mut app, 2));
            assert_eq!(place_fills(&mut app), [a, input, c], "{theme:?}");
            app.world_mut().resource_mut::<History>().step_forward();
            app.update();
            let (a, b) = (fold_colour(&mut app, 0), fold_colour(&mut app, 1));
            assert_eq!(place_fills(&mut app), [a, b, output], "{theme:?}");
            assert_ne!(b, input);
            assert_eq!(thumbnail_pixels(&app), fold_pixels(&mut app, theme));

            // By time: every place from the fold, as before.
            app.world_mut().resource_mut::<History>().toggle_mode();
            app.update();
            assert_eq!(app.world().resource::<History>().mode(), HistoryMode::Bins);
            let folded: Vec<Color> = (0..3).map(|place| fold_colour(&mut app, place)).collect();
            assert_eq!(place_fills(&mut app), folded, "{theme:?}: by time");
            assert!(!folded.contains(&input) && !folded.contains(&output));
            assert_eq!(thumbnail_pixels(&app), fold_pixels(&mut app, theme));

            // Off: the live colours again, each place's own highlight or the
            // theme's fill.
            app.world_mut().resource_mut::<History>().toggle_mode();
            app.update();
            app.world_mut().resource_mut::<History>().toggle();
            app.update();
            let live: Vec<Color> = {
                let index = app.world().resource::<crate::view::ViewIndex>();
                index
                    .place_order
                    .iter()
                    .map(|id| {
                        match app
                            .world()
                            .get::<PlaceView>(index.places[id])
                            .expect("a view")
                            .state
                        {
                            PlaceState::Idle => palette.place_fill,
                            PlaceState::InputSelected => input,
                            PlaceState::OutputSelected => output,
                        }
                    })
                    .collect()
            };
            assert_eq!(place_fills(&mut app), live, "{theme:?}: live");
        }
    }

    #[test]
    fn a_place_filled_by_its_token_takes_the_entrys_colour_and_a_place_both_taken_from_and_put_into_the_output_colour()
     {
        use petritype::style::{PlaceStyle, Rgb, Style};
        use petritype::{Lent, NetBuilder};

        use crate::mirror::NetRes;
        use crate::thumbnail::History;

        // A lamp filled by its one token's fill, which `Change` takes and
        // puts back.
        let mut b = NetBuilder::new();
        let lamp = b.place::<String>("Lamp");
        b.seed(lamp, ["red".to_string()]);
        b.style(lamp, |_: &String| {
            Style::default().with_fill(Rgb(0xff, 0x63, 0x47))
        });
        b.place_style(lamp, PlaceStyle::fill_token());
        b.transition(
            "Change",
            (petritype::TakeArc::new(lamp).named("c"),),
            (lamp.named("lamp").passing_on("c"),),
            |c: Lent<String>| (c.pass_on(),),
        );
        let mut app = drawn_app(b.build().expect("the lamp builds"));
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire_with(None, petritype::Launch::WAIT)
            .expect("it fires");
        app.update();
        {
            let mut history = app.world_mut().resource_mut::<History>();
            history.toggle();
        }
        app.update();
        // A live firing lights it as taken from and then as put into, the
        // last winning over its token's fill: so does the entry shown, its
        // landing.
        let palette = Theme::default().palette();
        assert_eq!(place_fills(&mut app), [palette.place_output]);
    }

    // ----- the ring and the badge in a view -----------------------------------------

    /// A yard of five ships, each a net holding two tokens in its `Cargo`,
    /// and a `Gate` with one plain token, which `Leave` takes to `Road`.
    fn yard_of_five() -> petritype::Net {
        use petritype::{Lent, Net, NetBuilder, TakeArc};
        let ships: Vec<Net> = (0..5)
            .map(|_| {
                let mut ship = NetBuilder::new();
                let cargo = ship.place::<u32>("Cargo");
                ship.seed(cargo, [1, 2]);
                ship.build().expect("a ship")
            })
            .collect();
        let mut b = NetBuilder::new();
        let yard = b.place_nested::<Net>("Yard");
        let gate = b.place::<u32>("Gate");
        let road = b.place::<u32>("Road");
        b.seed(yard, ships);
        b.seed(gate, [7]);
        b.transition(
            "Leave",
            (TakeArc::new(gate).named("n"),),
            (road.named("road").passing_on("n"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        b.build().expect("the yard builds")
    }

    /// The mirror and the thumbnail's model on `net` in process, with the
    /// systems that ring the tokens that hold nets and show their badges,
    /// after the clicks and the history, as `RenderPlugin` orders them,
    /// headless.
    fn ringed_app(net: petritype::Net) -> App {
        use bevy::time::TimeUpdateStrategy;

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::Executor;
        use crate::thumbnail::ThumbnailPlugin;

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Blocking)
            .init_resource::<Theme>()
            .init_resource::<PaneHover>()
            .insert_resource(ViewAssets::blank())
            .add_systems(
                Update,
                (ring_tokens, show_badges)
                    .after(MirrorSystems::Refresh)
                    .after(ThumbnailSystems)
                    .after(history_view::follow_tokens),
            );
        app.update();
        app
    }

    /// The tokens a view draws in `place`, the canvas's (`pane` `None`) or
    /// a pane's, by id, with their entities and centres in the view's own
    /// coordinates.
    fn drawn_tokens(
        app: &mut App,
        pane: Option<Entity>,
        place: PlaceId,
    ) -> Vec<(TokenId, Entity, Vec2)> {
        let mut query = app
            .world_mut()
            .query::<(Entity, &TokenView, &Transform, Option<&InPane>)>();
        let mut tokens: Vec<(TokenId, Entity, Vec2)> = query
            .iter(app.world())
            .filter(|(_, view, _, in_pane)| view.place == place && in_pane.map(|p| p.0) == pane)
            .map(|(entity, view, at, _)| (view.id, entity, at.translation.truncate()))
            .collect();
        tokens.sort_by_key(|(id, _, _)| *id);
        tokens
    }

    /// A point on the badge of the token at `at` that no token's disc and
    /// ring reach, `others` the centres of the tokens around it.
    fn lone_point_on_badge(layout: &Layout, at: Vec2, others: &[Vec2]) -> Vec2 {
        let (corner, radius) = badge_disc(layout);
        let reach = layout.token_radius + 1.0;
        (0..32)
            .map(|k| {
                let angle = k as f32 * std::f32::consts::TAU / 32.0;
                at + corner + Vec2::from_angle(angle) * radius * 0.8
            })
            .find(|point| {
                others
                    .iter()
                    .chain([&at])
                    .all(|centre| centre.distance(*point) > reach + 0.5)
            })
            .expect("a point on the badge clear of every token")
    }

    #[test]
    fn a_badge_shows_for_the_hovered_and_the_selected_token_and_a_click_on_it_picks_that_token() {
        use crate::selection::CanvasClick;

        let mut app = ringed_app(yard_of_five());
        let (yard, gate) = (PlaceId::new(0), PlaceId::new(1));
        let layout = app.world().resource::<LayoutRes>().0.clone();
        let ships = drawn_tokens(&mut app, None, yard);
        assert_eq!(ships.len(), 5);
        let (plain, _, _) = drawn_tokens(&mut app, None, gate)[0];
        let entity_of = |app: &App, id: TokenId| app.world().resource::<ViewIndex>().tokens[&id];
        for (_, ship, _) in &ships {
            assert!(ringed(app.world(), *ship));
        }
        assert!(!ringed(app.world(), entity_of(&app, plain)));
        assert_eq!(how_many::<TokenBadge>(app.world_mut()), 0, "none at rest");
        let on = |token: TokenId| Selection::Token { place: yard, token };
        let centres: Vec<Vec2> = ships.iter().map(|(_, _, at)| *at).collect();

        // Hovered: its badge alone, and gone when the pointer leaves.
        let (first, first_entity, first_at) = ships[1];
        app.world_mut().resource_mut::<Hovered>().0 = on(first);
        app.update();
        assert_eq!(
            badge_on(app.world_mut(), first_entity).as_deref(),
            Some("2")
        );
        assert_eq!(how_many::<TokenBadge>(app.world_mut()), 1);
        app.world_mut().resource_mut::<Hovered>().0 = Selection::None;
        app.update();
        assert_eq!(how_many::<TokenBadge>(app.world_mut()), 0);

        // Selected by a click on it: its badge, and a click on the badge,
        // where no token's own disc reaches, keeps it selected. Far enough
        // apart not to be a double-click.
        let apart = |app: &mut App| {
            let frames = crate::selection::DOUBLE_CLICK.as_millis() / 16 + 2;
            for _ in 0..frames {
                app.update();
            }
        };
        app.world_mut()
            .write_message(CanvasClick { world: first_at });
        app.update();
        assert_eq!(*app.world().resource::<Selection>(), on(first));
        assert_eq!(
            badge_on(app.world_mut(), first_entity).as_deref(),
            Some("2")
        );
        apart(&mut app);
        let on_first = lone_point_on_badge(&layout, first_at, &centres);
        app.world_mut()
            .write_message(CanvasClick { world: on_first });
        app.update();
        assert_eq!(*app.world().resource::<Selection>(), on(first));
        assert_eq!(
            crate::selection::pick(
                &layout,
                on_first,
                ships.iter().map(|(id, _, at)| (yard, *id, *at, false)),
                std::iter::empty(),
                std::iter::empty(),
                std::iter::empty(),
            ),
            Selection::None,
            "without its badge, no token's drawing is there"
        );
        apart(&mut app);

        // Another hovered beside it: both badges. A click on the hovered
        // one's badge selects it, and the first's goes.
        let (second, second_entity, second_at) = ships[3];
        app.world_mut().resource_mut::<Hovered>().0 = on(second);
        app.update();
        assert_eq!(how_many::<TokenBadge>(app.world_mut()), 2);
        let on_second = lone_point_on_badge(&layout, second_at, &centres);
        app.world_mut().resource_mut::<Hovered>().0 = Selection::None;
        app.world_mut()
            .write_message(CanvasClick { world: on_second });
        app.update();
        assert_eq!(*app.world().resource::<Selection>(), on(second));
        assert_eq!(badge_on(app.world_mut(), first_entity), None);
        assert_eq!(
            badge_on(app.world_mut(), second_entity).as_deref(),
            Some("2")
        );

        // A double-click there does what one on the token does: the canvas
        // shows its net, and nothing of the yard's drawing is left.
        app.world_mut()
            .write_message(CanvasClick { world: on_second });
        app.update();
        app.update();
        let names: Vec<String> = app
            .world_mut()
            .run_system_once(|net: NetReader| {
                net.view()
                    .places()
                    .into_iter()
                    .map(|place| place.name)
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(names, ["Cargo"]);
        assert_eq!(how_many::<NetsRing>(app.world_mut()), 0);
        assert_eq!(how_many::<TokenBadge>(app.world_mut()), 0);
    }

    #[test]
    fn a_badge_never_shows_on_a_token_the_filter_hides_nor_on_the_historys_discs() {
        use crate::filter::TokenFilter;
        use crate::mirror::NetRes;
        use crate::thumbnail::History;

        let mut app = ringed_app(yard_of_five());
        let yard = PlaceId::new(0);
        let ships = drawn_tokens(&mut app, None, yard);
        let (ship, entity, _) = ships[0];
        let on = Selection::Token {
            place: yard,
            token: ship,
        };
        *app.world_mut().resource_mut::<Selection>() = on.clone();
        app.world_mut().resource_mut::<Hovered>().0 = on;
        app.update();
        assert!(badge_on(app.world_mut(), entity).is_some());

        // The history drawn: its discs, one per ship, have neither ring
        // nor badge.
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire_with(None, petritype::Launch::WAIT)
            .expect("Leave fires");
        app.update();
        app.world_mut().resource_mut::<History>().toggle();
        app.update();
        app.update();
        let mut discs = app
            .world_mut()
            .query_filtered::<(Entity, &HistoryDisc), ()>();
        let in_yard: Vec<Entity> = discs
            .iter(app.world())
            .filter(|(_, disc)| disc.place == yard)
            .map(|(disc, _)| disc)
            .collect();
        assert_eq!(in_yard.len(), 5, "a disc per ship");
        for disc in in_yard {
            assert!(!ringed(app.world(), disc), "no ring on a disc");
            assert_eq!(badge_on(app.world_mut(), disc), None, "no badge on a disc");
        }
        app.world_mut().resource_mut::<History>().toggle();
        app.update();

        // A token filter that hides the ships: the selection is refused,
        // and the badge goes with it.
        let mut filter = TokenFilter::default();
        filter.toggle("class", "Bird".into());
        *app.world_mut().resource_mut::<TokenFilter>() = filter;
        app.world_mut().resource_mut::<Hovered>().0 = Selection::None;
        app.update();
        app.update();
        assert_eq!(*app.world().resource::<Selection>(), Selection::None);
        assert_eq!(badge_on(app.world_mut(), entity), None);
    }

    #[test]
    fn in_the_side_panel_a_token_that_holds_nets_is_ringed_and_its_badge_shows_and_takes_clicks() {
        use petritype::{Net, NetBuilder};

        use crate::inner_views::PaneClick;

        // A desk holding a net with a `Drawers` place, whose drawer holds
        // three papers, and a plain token in `Todo`.
        let mut drawer = NetBuilder::new();
        let papers = drawer.place::<u32>("Papers");
        drawer.seed(papers, [7, 8, 9]);
        let drawer = drawer.build().expect("the drawer builds");
        let mut inner = NetBuilder::new();
        let todo = inner.place::<u32>("Todo");
        let drawers = inner.place_nested::<Net>("Drawers");
        inner.seed(todo, [1]);
        inner.seed(drawers, [drawer]);
        let inner = inner.build().expect("the desk's net builds");
        let mut b = NetBuilder::new();
        let desk = b.place_nested::<Net>("Desk");
        b.seed(desk, [inner]);
        let mut app = ringed_app(b.build().expect("the net builds"));

        let (desk_token, _, _) = drawn_tokens(&mut app, None, desk.id())[0];
        app.world_mut().resource_mut::<SidePanel>().open = true;
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: desk.id(),
            token: desk_token,
        };
        for _ in 0..3 {
            app.update();
        }
        let pane = app
            .world()
            .resource::<SidePanel>()
            .pane()
            .expect("the panel's pane");
        let [(drawer, drawer_entity, drawer_at)] =
            drawn_tokens(&mut app, Some(pane), drawers.id())[..]
        else {
            panic!("one drawer in the pane");
        };
        let [(_, plain_entity, plain_at)] = drawn_tokens(&mut app, Some(pane), todo.id())[..]
        else {
            panic!("one plain token in the pane");
        };
        assert!(ringed(app.world(), drawer_entity), "ringed in the pane");
        assert!(!ringed(app.world(), plain_entity));
        assert_eq!(badge_on(app.world_mut(), drawer_entity), None, "at rest");

        // Selected in the panel: its badge; the selection gone, the badge.
        let on = Selection::Token {
            place: drawers.id(),
            token: drawer,
        };
        app.world_mut().resource_mut::<SidePanel>().selection = on.clone();
        app.update();
        assert_eq!(
            badge_on(app.world_mut(), drawer_entity).as_deref(),
            Some("3")
        );
        app.world_mut().resource_mut::<SidePanel>().selection = Selection::None;
        app.update();
        assert_eq!(badge_on(app.world_mut(), drawer_entity), None);

        // Under the pointer in the pane: its badge, which a click picks.
        app.world_mut().resource_mut::<PaneHover>().0 = Some((pane, drawer));
        app.update();
        assert_eq!(
            badge_on(app.world_mut(), drawer_entity).as_deref(),
            Some("3")
        );
        let layout = app.world().get::<Pane>(pane).unwrap().layout().clone();
        let at = lone_point_on_badge(&layout, drawer_at, &[plain_at]);
        app.world_mut().write_message(PaneClick { pane, at });
        app.update();
        assert_eq!(app.world().resource::<SidePanel>().selection, on);
        app.world_mut().resource_mut::<PaneHover>().0 = None;
        app.world_mut().resource_mut::<SidePanel>().selection = Selection::None;
        app.update();
        assert_eq!(badge_on(app.world_mut(), drawer_entity), None);
        // The canvas's desk, selected all along, has its own badge there.
        let desk_entity = app.world().resource::<ViewIndex>().tokens[&desk_token];
        assert!(ringed(app.world(), desk_entity));
        assert_eq!(badge_on(app.world_mut(), desk_entity).as_deref(), Some("2"));
    }

    /// The desk: `Approve` waits for its launch, taking from `Inbox` and
    /// reading `Rules`; `Check` and `Recheck` read the rule, their
    /// transition functions waiting at `gate`.
    fn desk(gate: &crate::gate::Gate) -> (petritype::Net, [petritype::TransitionId; 3]) {
        use petritype::{Lent, NetBuilder, ReadArc, TakeArc};

        let mut b = NetBuilder::new();
        let inbox = b.place::<u32>("Inbox");
        let rules = b.place::<u32>("Rules");
        let done = b.place::<u32>("Done");
        b.seed(inbox, [7]);
        b.seed(rules, [1]);
        let approve = b
            .transition(
                "Approve",
                (
                    TakeArc::new(inbox).named("order"),
                    ReadArc::new(rules).named("rule"),
                ),
                (done.named("done").passing_on("order"),),
                |order: Lent<u32>, _: &u32| (order.pass_on(),),
            )
            .waits_for_launch()
            .id();
        let mut readers = ["Check", "Recheck"].map(|name| {
            let checking = gate.clone();
            b.transition(
                name,
                (ReadArc::new(rules).named("rule"),),
                (),
                move |_: &u32| checking.wait(),
            )
            .id()
        });
        readers.sort();
        let net = b.build().expect("the desk builds");
        (net, [approve, readers[0], readers[1]])
    }

    /// A transition whose firings wait for their launch has a row saying
    /// so, after the rest, with what it means on hover; one that does not
    /// has none; and the box of such a transition in process draws it.
    #[test]
    fn a_transition_that_waits_for_its_launch_has_a_row_saying_so() {
        let texts = |rows: &[BoxRow]| -> Vec<(String, &'static str)> {
            rows.iter()
                .map(|row| (row.text.clone(), row.name))
                .collect()
        };
        let rows = transition_rows(
            "Approve",
            Some(2),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Tries::ONE,
            true,
        );
        assert_eq!(
            texts(&rows),
            [
                ("Approve".to_string(), "transition name"),
                ("x2".to_string(), "transition auto-concurrency"),
                (
                    "waits for launch".to_string(),
                    "transition waits for launch"
                ),
            ]
        );
        assert_eq!(
            rows[2].what,
            "a firing chosen is reserved, its tokens taken, and its transition function runs once \
             it is launched"
        );
        assert_eq!(
            texts(&transition_rows(
                "Approve",
                Some(2),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Tries::ONE,
                false
            ))
            .len(),
            2
        );

        use crate::mirror::NetRes;
        let (net, [approve, check, _]) = desk(&crate::gate::Gate::opened());
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            Theme::default(),
        );
        app.update();
        let world = app.world_mut();
        world.run_system_once(attach_transition_visuals).unwrap();
        let index = world.resource::<ViewIndex>();
        let boxes = [approve, check].map(|t| index.transitions[&t]);
        let mut named = world.query::<(&Text2d, &Name, &ChildOf)>();
        let mut rows = |of: Entity| -> Vec<String> {
            named
                .iter(world)
                .filter(|(.., parent)| parent.parent() == of)
                .filter(|(_, name, _)| name.as_str() == "transition waits for launch")
                .map(|(text, ..)| text.0.clone())
                .collect()
        };
        assert_eq!(rows(boxes[0]), ["waits for launch"]);
        assert!(rows(boxes[1]).is_empty());
    }

    /// The look of a transition with a reservation reads apart from a
    /// running one's and from every other state's, in either theme, and
    /// the two rings of a held token read apart from each other (and are
    /// drawn one dashed, one solid, `draw_held_marks`).
    #[test]
    fn a_reservation_has_a_look_of_its_own_and_its_ring_another_than_a_running_firings() {
        use TransitionState::*;
        for theme in [Theme::Light, Theme::Dark] {
            let palette = theme.palette();
            let reserved = transition_colour(&palette, Reserved);
            for other in [Idle, Enabled, Selected, Running, Failed, SwitchedOff] {
                assert_ne!(
                    reserved,
                    transition_colour(&palette, other),
                    "{theme:?} {other:?}"
                );
            }
            assert_ne!(held_colour(&palette, true), held_colour(&palette, false));
            assert_eq!(held_colour(&palette, true), palette.held_reserved);
            assert_eq!(held_colour(&palette, false), palette.held_running);
        }
    }

    /// A token two firings read shows the number of its holders beside it,
    /// and hovering it lights the transitions that hold it; once they land
    /// the number goes and nothing is lit.
    #[test]
    fn a_token_more_than_one_firing_holds_shows_how_many_and_its_hover_lights_them() {
        use crate::inner_views::Hovered;
        use crate::mirror::NetRes;

        let gate = crate::gate::Gate::default();
        let (net, [_, check, recheck]) = desk(&gate);
        let rules = PlaceId::new(1);
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            Theme::default(),
        );
        app.add_systems(
            Update,
            (count_holders, light_holders).after(MirrorSystems::Refresh),
        );
        app.update();
        for transition in [check, recheck] {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .fire(transition)
                .expect("launches");
        }
        app.update();
        let rule = app
            .world()
            .resource::<NetRes>()
            .0
            .tokens(rules)
            .next()
            .expect("the rule")
            .0;
        let entity = app.world().resource::<ViewIndex>().tokens[&rule];
        let count = |world: &mut World| -> Option<String> {
            let mut counts = world.query::<(&Text2d, &ChildOf, &HeldCount)>();
            counts
                .iter(world)
                .find(|(_, parent, _)| parent.parent() == entity)
                .map(|(text, ..)| text.0.clone())
        };
        // Frames on: the number is put on, and kept.
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(count(app.world_mut()).as_deref(), Some("2"));
        app.insert_resource(Hovered(Selection::Token {
            place: rules,
            token: rule,
        }));
        app.update();
        assert_eq!(app.world().resource::<HoldersLit>().0, [check, recheck]);

        gate.open();
        let started = std::time::Instant::now();
        while app.world().resource::<NetRes>().0.counts().landed < 2 {
            assert!(started.elapsed() < Duration::from_secs(10), "both land");
            app.update();
        }
        for _ in 0..2 {
            app.update();
        }
        assert_eq!(count(app.world_mut()), None);
        assert!(app.world().resource::<HoldersLit>().0.is_empty());
    }

    /// The count beside a place counts the tokens drawn there, a token a
    /// firing reserved took among them, and says how many of them a firing
    /// holds, for a reservation and for a running firing that reads, so
    /// that the number and the discs agree; with none held it reads as
    /// before. In process.
    #[test]
    fn the_count_beside_a_place_counts_what_is_drawn_and_how_many_are_held() {
        use petritype::Launch;
        use petritype::control::Value;

        use crate::mirror::NetRes;

        let gate = crate::gate::Gate::default();
        let (net, [approve, check, _]) = desk(&gate);
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(NetRes(net));
            },
            Theme::default(),
        );
        app.update();
        let counts = |app: &mut App| drawn(app).2;
        assert_eq!(counts(&mut app), ["1 token", "1 token", "0 tokens"]);
        let fire = |app: &mut App, transition| {
            let firing = app
                .world_mut()
                .resource_mut::<NetRes>()
                .0
                .fire(transition)
                .expect("chosen")
                .expect("named");
            app.update();
            firing
        };
        let reserved = fire(&mut app, approve);
        assert_eq!(
            counts(&mut app),
            ["1 token (1 held)", "1 token (1 held)", "0 tokens"],
            "the order the reservation took, drawn where it stood, and the rule it reads"
        );
        let checking = fire(&mut app, check);
        assert_eq!(
            counts(&mut app),
            ["1 token (1 held)", "1 token (1 held)", "0 tokens"],
            "a token two firings hold is one held token"
        );
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .launch_with(reserved.id(), Value::None, Launch::WAIT)
            .expect("launched");
        app.update();
        assert_eq!(
            counts(&mut app),
            ["0 tokens", "1 token (1 held)", "1 token"],
            "landed, the rule still read by Check"
        );
        gate.open();
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .wait(&[checking])
            .expect("of this net");
        app.update();
        assert_eq!(counts(&mut app), ["0 tokens", "1 token", "1 token"]);
    }

    /// The same over the wire: the count beside a place counts a token the
    /// state's reservation took where it stood, and the token it reads as
    /// held, as the notifications move them.
    #[test]
    fn over_the_wire_the_count_beside_a_place_counts_what_is_drawn_and_how_many_are_held() {
        use crate::remote::testing::{live_on, no_progress, transition, transition_with};
        use serde_json::json;

        let state = json!({
            "protocol_version": 4, "runtime": "rust", "net": "desk", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Inbox", "serializable": true, "type_name": "u32"},
                    {"name": "Rules", "serializable": true, "type_name": "u32"},
                    {"name": "Done", "serializable": true, "type_name": "u32"},
                ],
                "tie_break": "first_declared",
                "transitions": [transition_with("Approve", json!({"waits_for_launch": true})),
                                transition("Check")],
                "arcs": [
                    {"name": "order", "place": "Inbox", "transition": "Approve", "direction": "in",
                     "does": "take"},
                    {"name": "rule", "place": "Rules", "transition": "Approve", "direction": "in",
                     "does": "read"},
                    {"name": "done", "place": "Done", "transition": "Approve", "direction": "out", "count": 1},
                    {"name": "rule", "place": "Rules", "transition": "Check", "direction": "in",
                     "does": "read"},
                ],
            },
            "marking": {"places": {
                "Inbox": {"count": 1, "tokens": [{"id": "1", "label": "7"}]},
                "Rules": {"count": 1, "tokens": [{"id": "2", "label": "1"}]},
                "Done": {"count": 0, "tokens": []},
            }},
            "transitions": {}, "progress": no_progress(), "abandoned": [],
            "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        });
        let (remote, handle) = live_on(state);
        let mut app = drawn_app_of(
            move |app| {
                app.insert_resource(remote);
            },
            Theme::default(),
        );
        app.update();
        let tell = |app: &mut App, method: &str, params: serde_json::Value| {
            handle.push(json!({"method": method, "params": params}).to_string());
            app.update();
            app.update();
        };
        let counts = |app: &mut App| drawn(app).2;
        assert_eq!(counts(&mut app), ["1 token", "1 token", "0 tokens"]);
        tell(
            &mut app,
            "reserved",
            json!({"firing": 1, "transition": "Approve", "reserved_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "order", "place": "Inbox", "id": "1", "does": "take"},
                              {"arc": "rule", "place": "Rules", "id": "2", "does": "read"}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        assert_eq!(
            counts(&mut app),
            ["1 token (1 held)", "1 token (1 held)", "0 tokens"]
        );
        tell(
            &mut app,
            "launched",
            json!({"firing": 2, "transition": "Check", "launched_at": "2026-12-08T10:00:01.000Z",
                   "tokens": [{"arc": "rule", "place": "Rules", "id": "2", "does": "read"}],
                   "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        tell(
            &mut app,
            "launched",
            json!({"firing": 1, "transition": "Approve", "launched_at": "2026-12-08T10:00:02.000Z",
                   "marking_stamp": 6, "running": false, "running_stamp": 0}),
        );
        assert_eq!(
            counts(&mut app),
            ["0 tokens", "1 token (1 held)", "0 tokens"],
            "the order gone in at the launch, the rule read by both"
        );
        tell(
            &mut app,
            "landed",
            json!({"firing": 1, "transition": "Approve",
                   "produced": [{"arc": "done", "place": "Done", "id": "3", "label": "7"}],
                   "duration_ms": 0.1, "marking_stamp": 7, "running": false, "running_stamp": 0}),
        );
        tell(
            &mut app,
            "landed",
            json!({"firing": 2, "transition": "Check", "produced": [], "duration_ms": 0.1,
                   "marking_stamp": 8, "running": false, "running_stamp": 0}),
        );
        assert_eq!(counts(&mut app), ["0 tokens", "1 token", "1 token"]);
    }

    /// The cellar: its subnet `Cellar` keeps a bottle in its port `Rack`,
    /// which `Inspect`, inside, reads and waits for its launch; `Taste`,
    /// around it, reads the rack through the port and waits for its launch,
    /// its transition function waiting at `gate`. With the subnet place,
    /// the window on the rack, and the two transitions.
    fn cellar(
        gate: &crate::gate::Gate,
    ) -> (
        petritype::Net,
        PlaceId,
        PlaceId,
        [petritype::TransitionId; 2],
    ) {
        use petritype::{NetBuilder, ReadArc};

        let mut inner = NetBuilder::new();
        let rack = inner.place::<u32>("Rack");
        inner.port(rack);
        inner.seed(rack, [1]);
        let inspect = inner
            .transition(
                "Inspect",
                (ReadArc::new(rack).named("bottle"),),
                (),
                |_: &u32| {},
            )
            .waits_for_launch()
            .id();
        let inner = inner.build().expect("the cellar builds");
        let mut b = NetBuilder::new();
        let cellar = b.subnet_place("Cellar", inner);
        let window = b.port_of::<u32>(cellar, "Rack");
        let tasting = gate.clone();
        let taste = b
            .transition(
                "Taste",
                (ReadArc::new(window).named("bottle"),),
                (),
                move |_: &u32| tasting.wait(),
            )
            .waits_for_launch()
            .id();
        let net = b.build().expect("the house builds");
        (net, cellar.id(), window.id(), [inspect, taste])
    }

    /// In a pane, as on the canvas, a token a firing holds is ringed in its
    /// holders' state, counted beside its place, has the number of its
    /// holders beside it when more than one, and lights the pane's
    /// transitions that hold it while it is under the pointer; a holder on
    /// the other side of the port, a firing of the net around, says whether
    /// it is reserved, as it does on the canvas of the net around. In
    /// process.
    #[test]
    fn in_a_pane_a_held_token_is_ringed_counted_and_lights_its_holders() {
        use petritype::control::Value;

        use crate::inner_views::SidePanel;
        use crate::mirror::NetRes;
        use crate::pane::Pane;
        use crate::pane_render::{PaneHoldersLit, attach_pane_visuals, update_pane_counts};

        let gate = crate::gate::Gate::default();
        let (net, cellar, window, [inspect, taste]) = cellar(&gate);
        let mut app = ringed_app(net);
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<ColorMaterial>>()
            .init_resource::<PaneHoldersLit>()
            .add_systems(
                Update,
                (
                    (attach_pane_visuals, update_pane_counts).chain(),
                    crate::pane_render::light_pane_holders,
                    count_holders,
                )
                    .after(MirrorSystems::Refresh),
            );
        app.world_mut().resource_mut::<SidePanel>().open = true;
        *app.world_mut().resource_mut::<Selection>() = Selection::Place(cellar);
        for _ in 0..3 {
            app.update();
        }
        let pane = app
            .world()
            .resource::<SidePanel>()
            .pane()
            .expect("the panel's pane");
        let rack = PlaceId::new(0);
        let [(bottle, in_pane, _)] = drawn_tokens(&mut app, Some(pane), rack)[..] else {
            panic!("one bottle in the pane");
        };
        let mark = |app: &App, entity: Entity| app.world().get::<HeldMark>(entity).cloned();
        let count = |app: &mut App| -> String {
            let place = app
                .world()
                .get::<Pane>(pane)
                .expect("a pane")
                .index()
                .places[&rack];
            let mut texts = app
                .world_mut()
                .query_filtered::<(&Text2d, &ChildOf), With<PlaceCountText>>();
            texts
                .iter(app.world())
                .find(|(_, parent)| parent.parent() == place)
                .map(|(text, _)| text.0.clone())
                .expect("its count")
        };
        let holders_shown = |app: &mut App, entity: Entity| -> Option<String> {
            let mut texts = app
                .world_mut()
                .query_filtered::<(&Text2d, &ChildOf), With<HeldCount>>();
            texts
                .iter(app.world())
                .find(|(_, parent)| parent.parent() == entity)
                .map(|(text, _)| text.0.clone())
        };
        assert_eq!(mark(&app, in_pane), None, "free");
        assert_eq!(count(&mut app), "1 token");

        // Inspect, inside, reserved: the bottle is ringed as a
        // reservation's in the pane and counted held.
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .subnet_scope(cellar, |inside| inside.fire(inspect))
            .expect("the cellar")
            .expect("reserves");
        for _ in 0..2 {
            app.update();
        }
        assert_eq!(
            mark(&app, in_pane),
            Some(HeldMark {
                reserved: true,
                holders: 1,
                transitions: vec![inspect],
            })
        );
        assert_eq!(count(&mut app), "1 token (1 held)");
        // Under the pointer in the pane, it lights Inspect there.
        app.world_mut().resource_mut::<PaneHover>().0 = Some((pane, bottle));
        app.update();
        assert_eq!(
            app.world().resource::<PaneHoldersLit>().0,
            Some((pane, vec![inspect]))
        );

        // Taste, around it, reserved, reads the bottle through the port: a
        // holder on the other side, reserved too, and two of them.
        let tasting = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire(taste)
            .expect("chosen")
            .expect("reserves");
        for _ in 0..2 {
            app.update();
        }
        assert_eq!(
            mark(&app, in_pane),
            Some(HeldMark {
                reserved: true,
                holders: 2,
                transitions: vec![inspect],
            }),
            "both reserved"
        );
        assert_eq!(holders_shown(&mut app, in_pane).as_deref(), Some("2"));
        assert_eq!(count(&mut app), "1 token (1 held)", "one token, held twice");
        assert_eq!(
            app.world().resource::<PaneHoldersLit>().0,
            Some((pane, vec![inspect])),
            "the pane's own holder alone"
        );
        let house = NetView::of_local(&app.world().resource::<NetRes>().0);
        let around: Vec<(String, bool)> = house
            .token_holders(window, bottle)
            .iter()
            .map(|holder| (holder.to_string(), holder.reserved))
            .collect();
        assert_eq!(
            around,
            [
                ("firing 1 of Inspect in the subnet Cellar".to_string(), true),
                ("firing 1 of Taste".to_string(), true),
            ],
            "the net around says the same"
        );
        assert_eq!(
            place_count(
                &HiddenTokens::default(),
                &house,
                window,
                house.held_in(window)
            ),
            "1 (1 held)",
            "the window's count in the subnet place's box"
        );

        // Taste launched, its transition function held at the gate: one
        // holder runs.
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .launch(tasting.id(), Value::None)
            .expect("launched");
        for _ in 0..2 {
            app.update();
        }
        assert_eq!(
            mark(&app, in_pane).map(|mark| (mark.reserved, mark.holders)),
            Some((false, 2)),
            "ringed as running"
        );
        gate.open();
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .wait(&[tasting])
            .expect("of this net");
        for _ in 0..2 {
            app.update();
        }
        assert_eq!(
            mark(&app, in_pane).map(|mark| (mark.reserved, mark.holders)),
            Some((true, 1)),
            "Inspect's reservation alone"
        );
        assert_eq!(holders_shown(&mut app, in_pane), None);
    }

    /// What a drawing shows of its reaches (DESIGN §3.16): each cell by the
    /// place that holds it, its name and its centre, and each arrow by its
    /// transition, its cell, how it is drawn, whether it goes into the
    /// cell, its fan and the points it is drawn through.
    type ReachesDrawn = (
        Vec<(PlaceId, String, Vec2)>,
        Vec<(TransitionId, String, ArcViewKind, bool, Fan, Vec<Vec2>)>,
    );

    /// The canvas's reaches as drawn: its cells in the order of the places
    /// and then of the layout, each the one the layout gives, and every
    /// arrow in the order spawned, each checked to join its transition's
    /// entity and its cell's and to end on the cell's circle.
    fn reaches_drawn(app: &mut App) -> ReachesDrawn {
        let index = app.world().resource::<ViewIndex>();
        let (by_name, reaches, transitions, places) = (
            index.cells.clone(),
            index.reaches.clone(),
            index.transitions.clone(),
            index.place_order.clone(),
        );
        let layout = app.world().resource::<LayoutRes>().0.clone();
        let mut cells = Vec::new();
        for place in places {
            for cell in layout.reach_cells(place) {
                let entity = by_name[&(place, cell.name.clone())];
                let world = app.world();
                assert_eq!(
                    world.get::<ReachCellView>(entity),
                    Some(&ReachCellView {
                        place,
                        name: cell.name.clone()
                    })
                );
                let at = world.get::<Transform>(entity).expect("placed").translation;
                assert_eq!(
                    at.truncate(),
                    cell.centre.to_bevy(),
                    "where the layout puts it"
                );
                cells.push((place, cell.name.clone(), at.truncate()));
            }
        }
        assert_eq!(
            cells.len(),
            by_name.len(),
            "the cells the layout gives, no other"
        );
        let arrows = reaches
            .iter()
            .map(|&entity| {
                let reach = app
                    .world()
                    .get::<ReachArrow>(entity)
                    .expect("an arrow")
                    .clone();
                let cell = by_name[&(reach.place, reach.cell.clone())];
                let at = transitions[&reach.transition];
                let into = reach.arrow.to == cell;
                assert_eq!(
                    (reach.arrow.from, reach.arrow.to),
                    if into { (at, cell) } else { (cell, at) },
                    "{reach:?}"
                );
                let arrow = reach.arrow;
                let points = app
                    .world_mut()
                    .run_system_once(move |layout: Res<LayoutRes>, nodes: ArrowNodes| {
                        drawn_arrow(&layout, &arrow, &nodes)
                    })
                    .unwrap()
                    .expect("drawn");
                let drawn = layout.reach_cell(reach.place, &reach.cell).expect("a cell");
                let on_cell = if into { points.last() } else { points.first() };
                let off = on_cell.expect("points").distance(drawn.centre.to_bevy());
                assert!(
                    (off - drawn.radius - route::OUTLINE_CLEARANCE).abs() < 1e-3,
                    "{reach:?} ends on its cell's circle: {off}"
                );
                (
                    reach.transition,
                    reach.cell,
                    arrow.kind,
                    into,
                    arrow.fan,
                    points,
                )
            })
            .collect();
        (cells, arrows)
    }

    /// The arrows of `drawn` without their points.
    fn arrows_of(drawn: &ReachesDrawn) -> Vec<(TransitionId, String, ArcViewKind, bool, Fan)> {
        drawn
            .1
            .iter()
            .map(|(transition, cell, kind, into, fan, _)| {
                (*transition, cell.clone(), *kind, *into, *fan)
            })
            .collect()
    }

    /// What is put, drawn as an output arc; what is removed, as an arc
    /// that takes that many.
    const PUT: ArcViewKind = ArcViewKind::Output;
    fn removes(count: Count) -> ArcViewKind {
        ArcViewKind::Input(InputArc::new(InputDoes::Take, count))
    }

    /// The conformance nets `trays` and `transit`, in process and over the
    /// Rust runner's state machine, draw their reaches alike (DESIGN §3.16):
    /// a cell for each place a reach of an arc at a place of nets names,
    /// where the layout puts it, and for each entry an arrow from the
    /// transition into the cell for what the transition function puts and
    /// one out of it to the transition for what it removes, ending on the
    /// cell's circle. In `trays`, `Field`'s cells are `Orders In` and
    /// `Shots Out`, in the order first named; `Hand Over` only puts,
    /// `Collect` only removes, at least one, and `Change Order` does both,
    /// its two arrows bowed to either side of the line between the two. In
    /// `transit`, `Arrive` removes any number from `Doors Closed` and puts
    /// into `Doors Open` and `Announcements`, each `Alight` removes one
    /// from `Door` and each `Board` puts there.
    #[test]
    fn a_reach_is_drawn_at_its_cells_alike_in_process_and_over_the_wire() {
        use crate::mirror::NetRes;
        use crate::remote::testing::conformance_net;

        let lone = Fan::LONE;
        for name in ["trays", "transit"] {
            let (built, remote) = conformance_net(name);
            let transition = |name: &str| built.transition_named(name).expect("a transition");
            let field = built.place_named("Field");
            let named: Vec<(String, TransitionId)> = built
                .transitions()
                .map(|(id, info)| (info.name.to_string(), id))
                .collect();
            let (hand_over, collect, change, arrive) = if name == "trays" {
                (
                    Some(transition("Hand Over")),
                    Some(transition("Collect")),
                    Some(transition("Change Order")),
                    None,
                )
            } else {
                (None, None, None, Some(transition("Arrive")))
            };
            let mut here = drawn_app_of(
                |app| {
                    app.insert_resource(NetRes(built));
                },
                Theme::Light,
            );
            let mut there = drawn_app_of(
                |app| {
                    app.insert_resource(remote);
                },
                Theme::Light,
            );
            let drawn = reaches_drawn(&mut here);
            assert_eq!(
                reaches_drawn(&mut there),
                drawn,
                "{name}: the same over the wire"
            );
            let arrows = arrows_of(&drawn);
            let cell = |name: &str| name.to_string();
            if let (Some(field), Some(hand_over), Some(collect), Some(change)) =
                (field, hand_over, collect, change)
            {
                let cells: Vec<(PlaceId, String)> = drawn
                    .0
                    .iter()
                    .map(|(place, name, _)| (*place, name.clone()))
                    .collect();
                assert_eq!(
                    cells,
                    [(field, cell("Orders In")), (field, cell("Shots Out"))]
                );
                assert_eq!(
                    arrows,
                    [
                        (hand_over, cell("Orders In"), PUT, true, lone),
                        (
                            collect,
                            cell("Shots Out"),
                            removes(Count::All { at_least: 1 }),
                            false,
                            lone
                        ),
                        (
                            change,
                            cell("Orders In"),
                            PUT,
                            true,
                            Fan { nth: 0, count: 2 }
                        ),
                        (
                            change,
                            cell("Orders In"),
                            removes(Count::One),
                            false,
                            Fan { nth: 0, count: 2 }
                        ),
                    ]
                );
                // Change Order's two arrows bow to either side of the line
                // from the transition to the cell: both can be seen.
                let layout = here.world().resource::<LayoutRes>().0.clone();
                let from = layout
                    .position_of_transition(change)
                    .expect("placed")
                    .to_bevy();
                let to = layout
                    .reach_cell(field, "Orders In")
                    .expect("a cell")
                    .centre
                    .to_bevy();
                let side = |points: &[Vec2]| {
                    let middle = points[points.len() / 2];
                    (to - from).perp_dot(middle - from)
                };
                let [put, removal] = [&drawn.1[2].5, &drawn.1[3].5];
                assert!(
                    side(put) * side(removal) < 0.0 && side(put).abs() > 10.0,
                    "apart: {} and {}",
                    side(put),
                    side(removal)
                );
            }
            if let Some(arrive) = arrive {
                let of = |transition: TransitionId| -> Vec<(String, ArcViewKind, bool, Fan)> {
                    arrows
                        .iter()
                        .filter(|arrow| arrow.0 == transition)
                        .map(|(_, cell, kind, into, fan)| (cell.clone(), *kind, *into, *fan))
                        .collect()
                };
                assert_eq!(
                    of(arrive),
                    [
                        (
                            cell("Doors Closed"),
                            removes(Count::All { at_least: 0 }),
                            false,
                            lone
                        ),
                        (cell("Doors Open"), PUT, true, lone),
                        (cell("Announcements"), PUT, true, lone),
                    ]
                );
                let (mut alights, mut boards) = (0, 0);
                for (name, id) in &named {
                    if name.starts_with("Alight") {
                        assert_eq!(of(*id), [(cell("Door"), removes(Count::One), false, lone)]);
                        alights += 1;
                    } else if name.starts_with("Board") {
                        assert_eq!(of(*id), [(cell("Door"), PUT, true, lone)]);
                        boards += 1;
                    }
                }
                assert!(alights > 0 && boards > 0, "{named:?}");
            }
        }
    }

    /// Each arrow of a reach has the marks an arc of its kind and number
    /// has, and no other (DESIGN §3.10, §3.16): a put's arrowhead at its
    /// cell, and no number; a removal's arrowhead at its transition and
    /// its number at the cell as an input arc's tail, nothing for exactly
    /// one and the filled square for one or more, in `trays` in process.
    /// The arcs that take the units have their arrowheads alone. A theme
    /// change repaints the arrows' marks. Each cell is filled as a port's
    /// circle is.
    #[test]
    fn a_reachs_arrows_have_the_marks_of_an_arc_of_their_kind_and_number() {
        use crate::arcs::{ArcMark, repaint_arc_marks};
        use crate::mirror::NetRes;
        use crate::remote::testing::conformance_net;

        let (built, _) = conformance_net("trays");
        let mut app = drawn_app_of(
            |app| {
                app.insert_resource(NetRes(built));
            },
            Theme::Light,
        );
        app.init_resource::<Assets<Mesh>>();
        let drawn = reaches_drawn(&mut app);
        let world = app.world_mut();
        world.run_system_once(attach_arc_marks).unwrap();
        world.run_system_once(attach_cell_visuals).unwrap();
        world.flush();
        // Each cell filled as a port's circle is, the place's fill at rest.
        let assets = world.resource::<ViewAssets>();
        let (port, fill) = (assets.port_mesh.clone(), assets.place_idle.clone());
        let cells: Vec<Entity> = world
            .resource::<ViewIndex>()
            .cells
            .values()
            .copied()
            .collect();
        assert_eq!(cells.len(), 2);
        for cell in cells {
            assert_eq!(world.get::<Mesh2d>(cell).map(|mesh| &mesh.0), Some(&port));
            assert_eq!(
                world
                    .get::<MeshMaterial2d<ColorMaterial>>(cell)
                    .map(|fill| &fill.0),
                Some(&fill)
            );
        }
        let marks = |world: &mut World| -> Vec<Vec<(String, bool, Color, Vec2)>> {
            let entities = world.resource::<ViewIndex>().reaches.clone();
            entities
                .iter()
                .map(|&entity| {
                    let children: Vec<Entity> = world
                        .get::<Children>(entity)
                        .map(|c| c.iter().collect())
                        .unwrap_or_default();
                    let mut found: Vec<(String, bool, Color, Vec2)> = children
                        .into_iter()
                        .filter(|&child| world.get::<ArcMark>(child).is_some())
                        .map(|child| {
                            let name = world.get::<Name>(child).unwrap().as_str().to_string();
                            let fill = world
                                .get::<MeshMaterial2d<ColorMaterial>>(child)
                                .and_then(|fill| {
                                    world.resource::<Assets<ColorMaterial>>().get(&fill.0)
                                })
                                .map(|material| material.color);
                            let colour = world
                                .get::<TextColor>(child)
                                .map(|colour| colour.0)
                                .or(fill)
                                .expect("a colour");
                            let at = world
                                .get::<Transform>(child)
                                .unwrap()
                                .translation
                                .truncate();
                            (name, fill.is_some(), colour, at)
                        })
                        .collect();
                    found.sort_by(|a, b| a.0.cmp(&b.0));
                    found
                })
                .collect()
        };
        let check = |world: &mut World, theme: Theme| {
            let arc = theme.palette().arc;
            let found = marks(world);
            let names: Vec<Vec<(&str, bool, Color)>> = found
                .iter()
                .map(|marks| {
                    marks
                        .iter()
                        .map(|(name, mesh, colour, _)| (name.as_str(), *mesh, *colour))
                        .collect()
                })
                .collect();
            let head = ("arc head", true, arc);
            assert_eq!(
                names,
                [
                    vec![head],
                    vec![head, ("arc tail", true, arc)],
                    vec![head],
                    vec![head],
                ],
                "{theme:?}: Hand Over's put, Collect's removal, Change Order's put and removal"
            );
            found
        };
        let found = check(world, Theme::Light);
        // A put's head at the cell, a removal's at the transition, and
        // Collect's square at the cell end.
        for ((_, _, _, into, _, points), marks) in drawn.1.iter().zip(&found) {
            let head = marks
                .iter()
                .find(|mark| mark.0 == "arc head")
                .expect("a head")
                .3;
            assert!(head.distance(*points.last().unwrap()) < 1e-3, "at the tip");
            if let Some(tail) = marks.iter().find(|mark| mark.0 == "arc tail") {
                assert!(!into);
                assert!(tail.3.distance(points[0]) < tail.3.distance(*points.last().unwrap()));
            }
        }
        // And repainted with the theme.
        world.insert_resource(Theme::Dark);
        world.run_system_once(repaint_arc_marks).unwrap();
        check(world, Theme::Dark);
        // The arcs that take the units are drawn as any take of one: no
        // mark of the reach on them.
        let named: Vec<String> = world
            .query::<(&ArcMark, &Name)>()
            .iter(world)
            .map(|(_, name)| name.as_str().to_string())
            .collect();
        assert!(
            named
                .iter()
                .all(|name| name == "arc head" || name == "arc tail"),
            "{named:?}"
        );
    }

    /// A place that holds nets drawn as ghosts beside its transitions keeps
    /// its cells at its home, where the layout puts them, and its reach's
    /// arrows are drawn there, from each transition to the home's cells, as
    /// when it is not ghosted, while its arcs are drawn at the ghosts.
    #[test]
    fn a_ghosted_place_of_nets_has_its_cells_and_its_reachs_arrows_at_home() {
        use petritype_layout::Ghosting;

        use crate::mirror::NetRes;
        use crate::remote::testing::conformance_net;

        let (built, _) = conformance_net("trays");
        let field = built.place_named("Field").expect("Field");
        let mut plain = drawn_app_of(
            {
                let built = conformance_net("trays").0;
                move |app| {
                    app.insert_resource(NetRes(built));
                }
            },
            Theme::Light,
        );
        let mut ghosted = drawn_app_of(
            |app| {
                app.insert_resource(NetRes(built));
                app.insert_resource(LayoutRes(
                    Layout::default().with_ghosting(Ghosting::named(["Field"])),
                ));
            },
            Theme::Light,
        );
        assert!(ghosted.world().resource::<LayoutRes>().0.is_ghosted(field));
        // Field's three arcs are drawn at its ghosts.
        let world = ghosted.world_mut();
        let at_ghosts = world
            .query::<&ArcView>()
            .iter(world)
            .filter(|arc| {
                world
                    .get::<GhostView>(arc.from)
                    .or_else(|| world.get::<GhostView>(arc.to))
                    .is_some_and(|ghost| ghost.place == field)
            })
            .count();
        assert_eq!(
            at_ghosts, 6,
            "three taking arcs and three passing the unit back"
        );
        // Its cells at home, and every arrow to them, as unghosted.
        let drawn = reaches_drawn(&mut ghosted);
        let home = ghosted.world().resource::<ViewIndex>().places[&field];
        assert!(ghosted.world().get::<PlaceView>(home).is_some());
        let names: Vec<&str> = drawn.0.iter().map(|(_, name, _)| name.as_str()).collect();
        assert_eq!(names, ["Orders In", "Shots Out"]);
        assert_eq!(arrows_of(&drawn), arrows_of(&reaches_drawn(&mut plain)));
    }

    /// A click on a cell selects the place that holds it, as a click on a
    /// ghost selects its place; just past the cell's circle it does not.
    #[test]
    fn a_click_on_a_cell_selects_the_place_that_holds_it() {
        use crate::remote::testing::conformance_net;
        use crate::selection::CanvasClick;

        let (built, _) = conformance_net("trays");
        let field = built.place_named("Field").expect("Field");
        let mut app = ringed_app(built);
        let layout = app.world().resource::<LayoutRes>().0.clone();
        let cell = layout
            .reach_cell(field, "Shots Out")
            .expect("a cell")
            .clone();
        let centre = cell.centre.to_bevy();
        let apart = |app: &mut App| {
            let frames = crate::selection::DOUBLE_CLICK.as_millis() / 16 + 2;
            for _ in 0..frames {
                app.update();
            }
        };
        app.world_mut().write_message(CanvasClick {
            world: centre + Vec2::new(cell.radius - 0.5, 0.0),
        });
        app.update();
        assert_eq!(
            *app.world().resource::<Selection>(),
            Selection::Place(field)
        );
        apart(&mut app);
        // Away from Field, the cell and everything else: nothing.
        let past = centre
            + (centre - layout.position_of_place(field).unwrap().to_bevy()).normalize()
                * (cell.radius + 1.0);
        app.world_mut().write_message(CanvasClick { world: past });
        app.update();
        assert_eq!(*app.world().resource::<Selection>(), Selection::None);
        // On its name, nothing either, as on a ghost's name or a place's.
        apart(&mut app);
        let name = cell.label.expect("room for its name").center().to_bevy();
        assert!(name.distance(centre) > cell.radius);
        app.world_mut().write_message(CanvasClick { world: name });
        app.update();
        assert_eq!(*app.world().resource::<Selection>(), Selection::None);
    }

    // ----- a cell's name -------------------------------------------------------------

    /// A cell's name as a view draws it: the place that holds the cell,
    /// the cell's name, the text drawn, its font size, its anchor, its
    /// colour, its paint, and where it sits from the cell's centre.
    type CellNameDrawn = (
        PlaceId,
        String,
        String,
        bevy::text::FontSize,
        Anchor,
        Color,
        Paint,
        Vec3,
    );

    /// Every cell's name drawn in one view, the canvas's (`pane` `None`) or
    /// a pane's, sorted by the place and the cell, each checked to be a
    /// child of a cell and the only name of its cell; and the cells of that
    /// view, by the place and the name, sorted.
    fn cell_names(
        app: &mut App,
        pane: Option<Entity>,
    ) -> (Vec<CellNameDrawn>, Vec<(PlaceId, String)>) {
        let world = app.world_mut();
        let all: HashMap<Entity, (ReachCellView, Option<Entity>)> = world
            .query::<(Entity, &ReachCellView, Option<&InPane>)>()
            .iter(world)
            .map(|(entity, view, in_pane)| {
                (entity, (view.clone(), in_pane.map(|in_pane| in_pane.0)))
            })
            .collect();
        let named: Vec<Entity> = world
            .query::<(Entity, &Name)>()
            .iter(world)
            .filter(|(_, name)| name.as_str() == "cell name")
            .map(|(entity, _)| entity)
            .collect();
        let mut names: Vec<(Entity, CellNameDrawn)> = Vec::new();
        for entity in named {
            let parent = world.get::<ChildOf>(entity).expect("a child").parent();
            let (cell, in_pane) = all.get(&parent).expect("a child of a cell");
            if *in_pane != pane {
                continue;
            }
            let font = world.get::<TextFont>(entity).expect("a font");
            names.push((
                parent,
                (
                    cell.place,
                    cell.name.clone(),
                    world.get::<Text2d>(entity).expect("a text").0.clone(),
                    font.font_size,
                    *world.get::<Anchor>(entity).expect("an anchor"),
                    world.get::<TextColor>(entity).expect("a colour").0,
                    *world.get::<Paint>(entity).expect("a paint"),
                    world.get::<Transform>(entity).expect("placed").translation,
                ),
            ));
        }
        let owners: HashSet<Entity> = names.iter().map(|(owner, _)| *owner).collect();
        assert_eq!(owners.len(), names.len(), "one name a cell");
        let mut names: Vec<CellNameDrawn> = names.into_iter().map(|(_, name)| name).collect();
        names.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let mut cells: Vec<(PlaceId, String)> = all
            .into_values()
            .filter(|(_, in_pane)| *in_pane == pane)
            .map(|(cell, _)| (cell.place, cell.name))
            .collect();
        cells.sort();
        (names, cells)
    }

    /// The names `layout` has room for among `cells`, as a view draws each:
    /// its own text, 10-point as a ghost's, centred in the room in the
    /// label colour of `theme`, in front of the cell.
    fn names_with_room(
        layout: &Layout,
        cells: &[(PlaceId, String)],
        theme: Theme,
    ) -> Vec<CellNameDrawn> {
        cells
            .iter()
            .filter_map(|(place, name)| {
                let drawn = layout.reach_cell(*place, name).expect("a cell");
                let room = drawn.label?;
                Some((
                    *place,
                    name.clone(),
                    name.clone(),
                    bevy::text::FontSize::Px(10.0),
                    Anchor::CENTER,
                    theme.palette().label,
                    Paint::Label,
                    (room.center().to_bevy() - drawn.centre.to_bevy()).extend(1.0),
                ))
            })
            .collect()
    }

    /// The plate behind a cell's name as a view draws it: the place that
    /// holds the cell, the cell's name, the plate's size, where it sits
    /// from the cell's centre, its depth there included, and its colour.
    type PlateDrawn = (PlaceId, String, Vec2, Vec3, Color);

    /// Every plate behind a cell's name drawn in one view, the canvas's
    /// (`pane` `None`) or a pane's, sorted by the place and the cell, each
    /// checked to be a child of a cell, the only plate of its cell, and a
    /// unit square scaled to its size.
    fn cell_plates(app: &mut App, pane: Option<Entity>) -> Vec<PlateDrawn> {
        let world = app.world_mut();
        let square = world.resource::<ViewAssets>().plate_mesh.clone();
        let plates: Vec<Entity> = world
            .query_filtered::<Entity, With<NamePlate>>()
            .iter(world)
            .collect();
        let mut found: Vec<(Entity, PlateDrawn)> = Vec::new();
        for entity in plates {
            let parent = world.get::<ChildOf>(entity).expect("a child").parent();
            let cell = world
                .get::<ReachCellView>(parent)
                .expect("a child of a cell");
            if world.get::<InPane>(parent).map(|in_pane| in_pane.0) != pane {
                continue;
            }
            assert_eq!(
                world.get::<Mesh2d>(entity).map(|mesh| &mesh.0),
                Some(&square)
            );
            let fill = &world
                .get::<MeshMaterial2d<ColorMaterial>>(entity)
                .expect("filled")
                .0;
            let colour = world
                .resource::<Assets<ColorMaterial>>()
                .get(fill)
                .expect("a material")
                .color;
            let at = world.get::<Transform>(entity).expect("placed");
            assert_eq!(at.scale.z, 1.0);
            found.push((
                parent,
                (
                    cell.place,
                    cell.name.clone(),
                    at.scale.truncate(),
                    at.translation,
                    colour,
                ),
            ));
        }
        let owners: HashSet<Entity> = found.iter().map(|(owner, _)| *owner).collect();
        assert_eq!(owners.len(), found.len(), "one plate a cell");
        let mut plates: Vec<PlateDrawn> = found.into_iter().map(|(_, plate)| plate).collect();
        plates.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        plates
    }

    /// The plates behind the names `layout` has room for among `cells`:
    /// each the room and 1.5 more on every side, centred on the room, half
    /// a unit in front of its cell, between the arcs and the name, in the
    /// page's colour of `theme`.
    fn plates_with_room(
        layout: &Layout,
        cells: &[(PlaceId, String)],
        theme: Theme,
    ) -> Vec<PlateDrawn> {
        cells
            .iter()
            .filter_map(|(place, name)| {
                let drawn = layout.reach_cell(*place, name).expect("a cell");
                let room = drawn.label?;
                Some((
                    *place,
                    name.clone(),
                    room.size().to_bevy() + Vec2::splat(3.0),
                    (room.center().to_bevy() - drawn.centre.to_bevy()).extend(0.5),
                    theme.palette().page,
                ))
            })
            .collect()
    }

    /// [`drawn_app_of`] with the cells' visuals attached every frame, as
    /// `RenderPlugin` attaches them.
    fn named_app_of(source: impl FnOnce(&mut App), theme: Theme) -> App {
        let mut app = drawn_app_of(source, theme);
        app.add_systems(Update, attach_cell_visuals.after(MirrorSystems::Refresh));
        app.update();
        app
    }

    /// Each cell of an ordinary place has its name drawn as a ghost's is,
    /// 10-point in the label colour, centred in the room the layout leaves
    /// for it, in front of the cell (DESIGN §3.16). In `trays`, in process
    /// and over the Rust runner's state machine alike, `Orders In`, named
    /// by transitions before `Field` and after it, sits beside its circle,
    /// to its right top down, its name to its right; `Shots Out`, named by
    /// `Collect` alone, after it, under the circle, its name between the
    /// cell and the circle.
    #[test]
    fn a_cells_name_is_drawn_centred_in_the_room_the_layout_leaves_it() {
        use crate::mirror::NetRes;
        use crate::remote::testing::conformance_net;

        let (built, remote) = conformance_net("trays");
        let field = built.place_named("Field").expect("Field");
        let mut here = named_app_of(
            |app| {
                app.insert_resource(NetRes(built));
            },
            Theme::Light,
        );
        let mut there = named_app_of(
            |app| {
                app.insert_resource(remote);
            },
            Theme::Light,
        );
        let layout = here.world().resource::<LayoutRes>().0.clone();
        let (names, cells) = cell_names(&mut here, None);
        assert_eq!(
            cells,
            [
                (field, "Orders In".to_string()),
                (field, "Shots Out".to_string())
            ]
        );
        assert_eq!(names, names_with_room(&layout, &cells, Theme::Light));
        assert_eq!(names.len(), 2, "both named");
        assert_eq!(
            cell_names(&mut there, None),
            (names, cells),
            "the same over the wire"
        );

        assert_eq!(layout.direction, Direction::TopDown);
        let (at, r) = (
            layout.position_of_place(field).expect("placed").to_bevy(),
            layout.place_radius,
        );
        let cell = |name: &str| {
            let drawn = layout.reach_cell(field, name).expect("a cell");
            let room = drawn.label.expect("room for its name").to_bevy();
            (drawn.centre.to_bevy(), drawn.radius, room)
        };
        let (orders_in, radius, room) = cell("Orders In");
        assert!(
            orders_in.x - radius > at.x + r && (orders_in.y - at.y).abs() < r,
            "Orders In beside Field: {orders_in} by {at}"
        );
        assert!(room.min.x > orders_in.x + radius, "its name to its right");
        let (shots_out, radius, room) = cell("Shots Out");
        assert!(
            shots_out.y + radius < at.y - r && (shots_out.x - at.x).abs() < r,
            "Shots Out under Field: {shots_out} by {at}"
        );
        assert!(
            room.min.y > shots_out.y + radius && room.max.y < at.y - r,
            "its name between it and the circle: {room:?}"
        );
    }

    /// Behind each cell's name is a plate in the page's colour, the room
    /// the layout leaves for the name and 1.5 more each side, clear of the
    /// cell and of the place's circle and token, so that an arc passing
    /// under the name is broken there (DESIGN §3.16): in front of every
    /// mark of an arc and reach arrow, whose lines a camera of their own
    /// draws first, and behind the name and every token. A theme change
    /// repaints it. In `trays`, in process and over the Rust runner's
    /// state machine alike.
    #[test]
    fn a_cells_name_has_a_plate_in_the_pages_colour_between_the_arcs_and_the_name() {
        use crate::arcs::ArcMark;
        use crate::mirror::NetRes;
        use crate::remote::testing::conformance_net;

        let (built, remote) = conformance_net("trays");
        let field = built.place_named("Field").expect("Field");
        let mut here = named_app_of(
            |app| {
                app.insert_resource(NetRes(built));
            },
            Theme::Light,
        );
        let mut there = named_app_of(
            |app| {
                app.insert_resource(remote);
            },
            Theme::Light,
        );
        let layout = here.world().resource::<LayoutRes>().0.clone();
        let (_, cells) = cell_names(&mut here, None);
        let plates = cell_plates(&mut here, None);
        assert_eq!(plates, plates_with_room(&layout, &cells, Theme::Light));
        assert_eq!(plates.len(), 2, "one behind each name");
        assert_eq!(
            cell_plates(&mut there, None),
            plates,
            "the same over the wire"
        );

        // Clear of its cell, a little more than the margin, and of the
        // place's circle, which holds the token.
        let home = layout.position_of_place(field).expect("placed").to_bevy();
        for (_, name, size, at, _) in &plates {
            let cell = layout.reach_cell(field, name).expect("a cell");
            let centre = cell.centre.to_bevy();
            let plate = Rect::from_center_size(centre + at.truncate(), *size);
            let off = |point: Vec2| point.clamp(plate.min, plate.max).distance(point);
            assert!(off(centre) > cell.radius + 2.0, "{name}: {}", off(centre));
            assert!(off(home) > layout.place_radius, "{name}: {}", off(home));
        }

        // In front of the arcs' marks, behind the name and every token.
        here.init_resource::<Assets<Mesh>>();
        let world = here.world_mut();
        world.run_system_once(attach_arc_marks).unwrap();
        world.flush();
        let z = |world: &World, entity: Entity| {
            let own = world
                .get::<Transform>(entity)
                .expect("placed")
                .translation
                .z;
            match world.get::<ChildOf>(entity) {
                Some(parent) => {
                    own + world
                        .get::<Transform>(parent.parent())
                        .expect("placed")
                        .translation
                        .z
                }
                None => own,
            }
        };
        let depths = |world: &mut World, name: &str| -> Vec<f32> {
            let named: Vec<Entity> = world
                .query::<(Entity, &Name)>()
                .iter(world)
                .filter(|(_, n)| n.as_str() == name)
                .map(|(entity, _)| entity)
                .collect();
            named.into_iter().map(|entity| z(world, entity)).collect()
        };
        let marks: Vec<Entity> = world
            .query_filtered::<Entity, With<ArcMark>>()
            .iter(world)
            .collect();
        assert!(!marks.is_empty());
        let front_mark = marks
            .iter()
            .map(|&mark| z(world, mark))
            .fold(f32::MIN, f32::max);
        let tokens: Vec<Entity> = world
            .query_filtered::<Entity, With<TokenView>>()
            .iter(world)
            .collect();
        assert!(!tokens.is_empty());
        let back_token = tokens
            .iter()
            .map(|&token| z(world, token))
            .fold(f32::MAX, f32::min);
        let (plate_z, name_z) = (depths(world, "cell name plate"), depths(world, "cell name"));
        assert_eq!((plate_z.len(), name_z.len()), (2, 2));
        for (plate, name) in plate_z.iter().zip(&name_z) {
            assert!(
                front_mark < *plate && plate < name && *plate < back_token,
                "marks {front_mark}, plate {plate}, name {name}, tokens {back_token}"
            );
        }

        // Repainted with the theme.
        world.insert_resource(Theme::Dark);
        world.run_system_once(repaint_name_plates).unwrap();
        let dark = cell_plates(&mut here, None);
        assert_eq!(dark, plates_with_room(&layout, &cells, Theme::Dark));
        assert_ne!(Theme::Dark.palette().page, Theme::Light.palette().page);
    }

    /// A yard of buses, each a net, as petritype-layout's tests have one: a
    /// subnet place `Yard` whose port `Lot` holds buses, and `Depot`, which
    /// holds them too. `Tidy`, in the group `Front`, moves a bus from `Lot`
    /// to `Depot`, reaching `Bays`, and `Service`, in the group `Back` with
    /// `Depot`, moves one back, reaching `Engine` and `Seats`. Given with
    /// the ids of `Lot` and `Depot`.
    fn bus_yard() -> (petritype::Net, PlaceId, PlaceId) {
        use petritype::{Lent, Net, NetBuilder, TakeArc};

        let mut inner = NetBuilder::new();
        let lot = inner.place_nested::<Net>("Lot");
        inner.port(lot);
        let mut b = NetBuilder::new();
        let (front, back) = (b.group("Front"), b.group("Back"));
        let yard = b.subnet_place("Yard", inner.build().expect("the yard builds"));
        let lot = b.port_of::<Net>(yard, "Lot");
        let depot = b.place_nested::<Net>("Depot");
        b.in_group(back, depot);
        b.transition(
            "Tidy",
            (TakeArc::new(lot).reaching(["Bays"]).named("bus"),),
            (depot.named("bus").passing_on("bus"),),
            |bus: Lent<Net>| (bus.pass_on(),),
        )
        .group(front);
        b.transition(
            "Service",
            (TakeArc::new(depot)
                .reaching(["Engine", "Seats"])
                .named("bus"),),
            (lot.named("bus").passing_on("bus"),),
            |bus: Lent<Net>| (bus.pass_on(),),
        )
        .group(back);
        (b.build().expect("the net builds"), lot.id(), depot.id())
    }

    /// A port's cells in its subnet place's box have no names drawn, since
    /// the box has no room for them, nor plates, and an ordinary place's
    /// do, each on its plate; a cell's name and plate go with its cell,
    /// under a closed group and under a view filter that leaves its place
    /// out (DESIGN §3.13, §3.16).
    #[test]
    fn a_ports_cells_are_unnamed_and_a_cells_name_goes_with_its_cell() {
        use crate::mirror::NetRes;

        let (net, lot, depot) = bus_yard();
        let yard = net.place_named("Yard").expect("Yard");
        let mut app = named_app_of(
            |app| {
                app.insert_resource(NetRes(net));
            },
            Theme::Light,
        );
        let check = |app: &mut App| {
            let layout = app.world().resource::<LayoutRes>().0.clone();
            let (names, cells) = cell_names(app, None);
            assert_eq!(names, names_with_room(&layout, &cells, Theme::Light));
            let plates = cell_plates(app, None);
            assert_eq!(plates, plates_with_room(&layout, &cells, Theme::Light));
            let named: Vec<(PlaceId, String)> = names
                .into_iter()
                .map(|(place, cell, ..)| (place, cell))
                .collect();
            let plated: Vec<(PlaceId, String)> = plates
                .into_iter()
                .map(|(place, cell, ..)| (place, cell))
                .collect();
            assert_eq!(plated, named, "a plate behind each name, and no other");
            (named, cells)
        };
        let of = |place: PlaceId, names: &[&str]| -> Vec<(PlaceId, String)> {
            names.iter().map(|name| (place, name.to_string())).collect()
        };

        // Both groups open: Lot's cell in Yard's box, unnamed, and Depot's
        // two, named.
        app.world_mut()
            .resource_mut::<crate::ClosedGroups>()
            .open_all();
        app.update();
        app.update();
        let (named, cells) = check(&mut app);
        let layout = app.world().resource::<LayoutRes>().0.clone();
        assert!(layout.subnet_box(yard).is_some());
        assert_eq!(
            layout.reach_cell(lot, "Bays").map(|cell| cell.label),
            Some(None)
        );
        let mut all = of(lot, &["Bays"]);
        all.extend(of(depot, &["Engine", "Seats"]));
        all.sort();
        assert_eq!(cells, all);
        assert_eq!(named, of(depot, &["Engine", "Seats"]));

        // Back closed: Depot is in its box, with no cells and no names.
        app.world_mut()
            .resource_mut::<crate::ClosedGroups>()
            .close("Back");
        app.update();
        app.update();
        let (named, cells) = check(&mut app);
        assert!(cells.iter().all(|(place, _)| *place != depot), "{cells:?}");
        assert!(named.is_empty(), "{named:?}");

        // Open again, then a filter that shows Front alone: Depot is left
        // out, and so are its cells and their names.
        app.world_mut()
            .resource_mut::<crate::ClosedGroups>()
            .open_all();
        app.update();
        app.update();
        assert_eq!(check(&mut app).0, of(depot, &["Engine", "Seats"]));
        app.insert_resource(crate::view::ViewFilter::group("Front"));
        app.update();
        app.update();
        let (named, cells) = check(&mut app);
        assert!(cells.iter().all(|(place, _)| *place != depot), "{cells:?}");
        assert!(named.is_empty(), "{named:?}");
    }

    /// In a pane, here the side panel's view of the `trays` a token holds,
    /// each cell is named as on the canvas, on its plate, where the pane's
    /// own layout leaves room for its name. The pane's drawing sits on the
    /// page, as the canvas's does, so the plate is the page's colour.
    #[test]
    fn in_a_pane_a_cell_is_named_where_the_panes_layout_leaves_room() {
        use petritype::{Net, NetBuilder};

        use crate::remote::testing::conformance_net;

        let mut b = NetBuilder::new();
        let desk = b.place_nested::<Net>("Desk");
        b.seed(desk, [conformance_net("trays").0]);
        let mut app = ringed_app(b.build().expect("the net builds"));
        let (token, _, _) = drawn_tokens(&mut app, None, desk.id())[0];
        app.world_mut().resource_mut::<SidePanel>().open = true;
        *app.world_mut().resource_mut::<Selection>() = Selection::Token {
            place: desk.id(),
            token,
        };
        for _ in 0..3 {
            app.update();
        }
        let pane = app
            .world()
            .resource::<SidePanel>()
            .pane()
            .expect("the panel's pane");
        app.init_resource::<Assets<ColorMaterial>>();
        app.world_mut()
            .run_system_once(attach_cell_visuals)
            .unwrap();
        app.world_mut().flush();
        let layout = app
            .world()
            .get::<Pane>(pane)
            .expect("a pane")
            .layout()
            .clone();
        let (names, cells) = cell_names(&mut app, Some(pane));
        let named: Vec<&str> = cells.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(named, ["Orders In", "Shots Out"]);
        assert_eq!(names.len(), 2, "both named");
        assert_eq!(names, names_with_room(&layout, &cells, Theme::default()));
        let plates = cell_plates(&mut app, Some(pane));
        assert_eq!(plates.len(), 2, "one behind each name");
        assert_eq!(plates, plates_with_room(&layout, &cells, Theme::default()));
        assert_eq!(
            cell_names(&mut app, None),
            (vec![], vec![]),
            "none on the canvas"
        );
        assert_eq!(cell_plates(&mut app, None), vec![]);
    }

    #[test]
    fn broken_terminates_on_degenerate_patterns_huge_lengths_and_non_finite_points() {
        let run = |points: &[Vec2], pattern: &[[f32; 2]]| {
            let mut gizmos = GizmoBuffer::<ArcGizmos, ()>::new();
            broken(&mut gizmos, points, pattern, Color::WHITE);
            assert!(gizmos.list_positions.iter().all(|p| p.is_finite()));
            gizmos.list_positions.len()
        };
        let line = [Vec2::ZERO, Vec2::new(100.0, 0.0)];
        assert_eq!(run(&line, &[]), 0);
        assert_eq!(run(&line, &[[0.0, 4.0]]), 0);
        assert_eq!(run(&line, &[[4.0, 0.0]]), 0);
        assert_eq!(run(&line, &[[-2.0, 4.0]]), 0);
        assert_eq!(run(&line, &[[f32::NAN, 4.0]]), 0);
        assert_eq!(run(&line, &[[4.0, f32::INFINITY]]), 0);

        // Huge f32 segment where `left - step == left` must terminate cleanly.
        assert_eq!(run(&[Vec2::ZERO, Vec2::new(1e12, 0.0)], DASHED), 0);
        // Overflowing segment distance and non-finite endpoints must terminate cleanly.
        assert_eq!(
            run(&[Vec2::new(-3e38, 0.0), Vec2::new(3e38, 0.0)], DASHED),
            0
        );
        assert_eq!(run(&[Vec2::ZERO, Vec2::NAN], DASHED), 0);
        assert_eq!(run(&[Vec2::NEG_INFINITY, Vec2::INFINITY], DASHED), 0);
    }

    mod broken_prop_tests {
        use proptest::prelude::*;

        use super::*;

        fn point() -> impl Strategy<Value = Vec2> {
            (-200.0f32..200.0f32, -200.0f32..200.0f32).prop_map(|(x, y)| Vec2::new(x, y))
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn broken_preserves_dash_gap_structure_on_straight_segments(
                len in 0.0f32..500.0f32,
                stroke in 1.0f32..40.0f32,
                gap in 1.0f32..40.0f32,
            ) {
                let mut gizmos = GizmoBuffer::<ArcGizmos, ()>::new();
                broken(
                    &mut gizmos,
                    &[Vec2::ZERO, Vec2::new(len, 0.0)],
                    &[[stroke, gap]],
                    Color::WHITE,
                );
                prop_assert_eq!(gizmos.list_positions.len() % 2, 0);
                let segments: Vec<[Vec2; 2]> = gizmos
                    .list_positions
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|ends| [ends[0].truncate(), ends[1].truncate()])
                    .collect();
                if let Some(&first) = segments.first() {
                    prop_assert!(first[0].x.abs() <= 1e-3);
                }
                for (idx, &[a, b]) in segments.iter().enumerate() {
                    prop_assert!(a.is_finite() && b.is_finite());
                    prop_assert!(a.y.abs() <= 1e-4 && b.y.abs() <= 1e-4);
                    prop_assert!(a.x >= -1e-2 && b.x <= len + 1e-2 && a.x < b.x);
                    let seg_len = b.x - a.x;
                    prop_assert!(seg_len > 1e-3 && seg_len <= stroke + 1e-2);
                    if idx + 1 < segments.len() {
                        prop_assert!((seg_len - stroke).abs() <= 1e-2);
                        let spacing = segments[idx + 1][0].x - b.x;
                        prop_assert!((spacing - gap).abs() <= 1e-2);
                    }
                }
            }

            #[test]
            fn broken_emits_finite_bounded_segments_on_polylines(
                points in proptest::collection::vec(point(), 0..=8),
                pattern in proptest::collection::vec(
                    (1.0f32..30.0f32, 1.0f32..30.0f32).prop_map(|(s, g)| [s, g]),
                    1..=3,
                ),
            ) {
                let mut gizmos = GizmoBuffer::<ArcGizmos, ()>::new();
                broken(&mut gizmos, &points, &pattern, Color::WHITE);
                prop_assert_eq!(gizmos.list_positions.len() % 2, 0);
                prop_assert!(gizmos.list_positions.iter().all(|p| p.is_finite()));

                let max_stroke = pattern.iter().map(|[s, _]| *s).fold(0.0f32, f32::max);
                let mut drawn_total = 0.0f32;
                let mut count = 0usize;
                for ends in gizmos.list_positions.as_chunks::<2>().0 {
                    let seg_len = ends[0].truncate().distance(ends[1].truncate());
                    prop_assert!(seg_len <= max_stroke + 1e-2);
                    drawn_total += seg_len;
                    count += 1;
                }
                let poly_len: f32 = points
                    .windows(2)
                    .map(|pair| pair[0].distance(pair[1]))
                    .sum();
                let tol = 1e-2 * (count as f32 + 1.0);
                prop_assert!(drawn_total <= poly_len + tol);
            }
        }
    }
}
