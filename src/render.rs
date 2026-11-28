//! The drawing half: meshes, sprites, text and gizmos hung on the view
//! entities the mirror spawned, and a camera that frames them.
//!
//! Everything here needs `DefaultPlugins`. Places are filled circles with an
//! outline, transitions are boxes coloured by [`TransitionState`], tokens are
//! small circles packed inside their place (one that holds nets has a thin
//! ring round it, and while it is hovered or selected a badge at its corner
//! with the number of tokens inside; one the token filter hides is not
//! drawn, and its place's count reads `matching / count`), and edges are
//! gizmo arrows: straight for forward edges, curved for the back-edges the
//! layout set aside, dashed for a keyed edge, which takes or mutates the
//! oldest token its filter accepts, dotted for a read edge, which lends its
//! tokens to look at, a dash and a dot by turns for a read-where, which is
//! both ([`Line`]), and with a hollow head for an edge that accepts an
//! empty place, a drain, a survey or a read-all ([`Arrowhead`]). An edge
//! that names the ports it reaches in its tokens' nets has them written
//! beside it, halfway along, `reaches Orders In` ([`EdgeReach`],
//! [`reach_text`]). A place's outline is solid, dotted for a port of its
//! own net, dashed for another place of a net declared open ([`PlaceLine`]);
//! a group's frame is dotted. Every colour comes from the [`Theme`]'s
//! palette.
//!
//! Edges are drawn under the nodes and their labels. Bevy draws 2D gizmos
//! after everything else a camera draws, so the edges are [`EdgeGizmos`] on
//! their own render layer, [`EDGE_LAYER`], seen only by an [`EdgeCamera`]:
//! a child of the view's camera that renders just before it, with the same
//! projection. The view's camera then draws on top without clearing, and
//! the node fills and labels are slightly see-through, so an edge passing
//! under a node still shows faintly. The camera is
//! framed, panned and zoomed by [`CameraPlugin`], the inspector panel
//! is [`InspectorPlugin`], and the lines that set its width and the side
//! panel's are [`DividerPlugin`].

use std::collections::{HashMap, HashSet};

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraUpdateSystems, ClearColorConfig, RenderTarget};
use bevy::gizmos::gizmos::GizmoBuffer;
use bevy::mesh::ConvexPolygonMeshBuilder;
use bevy::prelude::*;
use bevy::sprite::Anchor;
use petritype::style::Fill;
use petritype::{EdgeKind, PlaceId, TokenId};
use petritype_layout::{Direction, GroupBox, Layout, PlaceKind, PortCircle, TOKEN_CAPACITY};

use crate::camera::CameraPlugin;
use crate::controls;
use crate::convert::ToBevy;
use crate::dividers::DividerPlugin;
use crate::filter::{HiddenTokens, count_label, count_text};
use crate::filter_bar::FilterBarPlugin;
use crate::groups::{group_count, history_group_count};
use crate::history_view::{self, HiddenForHistory, HistoryDisc, InFlightDisc, Motion};
use crate::inner_nets::InnerNets;
use crate::inner_views::{Hovered, SidePanel};
use crate::inspector::InspectorPlugin;
use crate::legend::{self, LegendPlugin};
use crate::mirror::{LayoutRes, MirrorSystems};
use crate::pane::{OuterFlash, Pane};
use crate::pane_render::{PANE_EDGE_LAYER, PaneCamera, PaneHover, PaneRenderPlugin};
use crate::reader::{Epoch, NetReader, NetView};
use crate::route::{self, Shape};
use crate::selection::{BADGE_OUTLINE, Selection, badge_disc};
use crate::theme::{NODE_ALPHA, Paint, Palette, Theme, ThemePlugin};
use crate::thumbnail::{Drawing, DrawingSource, ThumbnailSystems, drawing_palette};
use crate::view::{
    CountShown, Departing, EdgeReach, EdgeView, EdgeViewKind, Entering, FilteredOut, GhostView,
    GroupFlash, GroupView, InPane, PlaceLine, PlaceState, PlaceView, SubnetFlash, TokenColour,
    TokenOverflow, TokenView, TransitionState, TransitionView, Tween, ViewIndex,
};

/// How long an arrowhead is.
const TIP_LENGTH: f32 = 10.0;
/// How much of a place's fill alpha its ghosts keep.
const GHOST_FILL: f32 = 0.45;
/// How much of an edge's alpha an edge that crosses a group's frame keeps.
const CROSS_GROUP_ALPHA: f32 = 0.45;
/// How wide a ghost's outline is, in pixels: half a place outline's, the
/// gizmos' default two, so that a ghost stays quiet beside the place it
/// stands for.
const GHOST_LINE_WIDTH: f32 = 1.0;
/// How many straight segments a circle's outline is drawn with.
const OUTLINE_SEGMENTS: u32 = 64;
/// How long one dash is, and the gap after it, in world units: a keyed
/// edge's, and the outline of a place of a net declared open.
const DASH: f32 = 7.0;
/// How long one dot is, in world units: short enough beside a [`DASH`] to
/// read as a dot. A read edge's, a port's outline and a group's frame.
const DOT: f32 = 2.0;
/// The gap after a dot, and after a read-where's dash, in world units:
/// twice the dot, so that the gaps show as clearly as the dots.
const DOT_GAP: f32 = 4.0;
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
/// The font size of the ports an edge reaches, written beside it: smaller
/// than a place's or a transition's name, which it must not be read as.
const REACH_FONT: f32 = 11.0;
/// How far from its edge the ports it reaches are written, in world units.
const REACH_GAP: f32 = 4.0;
/// How far above its edge's entity, at [`EDGE_Z`](crate::mirror::EDGE_Z),
/// the ports it reaches are written: level with the names beside the
/// nodes, a unit above the nodes themselves.
const REACH_Z: f32 = 1.0 - crate::mirror::EDGE_Z;

/// The render layer the edges are drawn on. Keep it free of anything else:
/// only an [`EdgeCamera`] sees it.
pub const EDGE_LAYER: usize = 31;

/// The gizmos the edges are drawn with, on [`EDGE_LAYER`].
#[derive(Debug, Default, Reflect, GizmoConfigGroup)]
pub struct EdgeGizmos;

/// The camera that draws the edges: a child of a `Camera2d` that draws the
/// rest of the net, rendering just before it with the same projection.
/// Filter it out (`Without<EdgeCamera>`) of a query that moves or reads
/// "the" 2D camera; it follows its parent by itself.
#[derive(Component, Debug)]
pub struct EdgeCamera;

/// The view's own 2D camera, never its [`EdgeCamera`] nor a pane's
/// camera.
pub(crate) type ViewCameraFilter = (With<Camera2d>, Without<EdgeCamera>, Without<PaneCamera>);

/// On a `Camera2d` that has its [`EdgeCamera`].
#[derive(Component, Debug)]
struct HasEdgeCamera;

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
    /// One material per token colour met, by its sRGB bytes: shared by
    /// every token of that colour, and never repainted by the theme.
    token_fills: HashMap<[u8; 4], Handle<ColorMaterial>>,
    /// One material per colour a place is tinted with (`Fill::Token`,
    /// DESIGN §3.11), by its sRGB bytes, at the place fill's opacity:
    /// shared, and never repainted by the theme.
    place_fills: HashMap<[u8; 4], Handle<ColorMaterial>>,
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
            token_fills: HashMap::new(),
            place_fills: HashMap::new(),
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
            token_fills: HashMap::new(),
            place_fills: HashMap::new(),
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
    /// The material a token is drawn with: its own colour's, made the first
    /// time that colour is met, or the theme's.
    fn token_material(
        &mut self,
        colour: Option<&TokenColour>,
        materials: &mut Assets<ColorMaterial>,
    ) -> Handle<ColorMaterial> {
        let Some(TokenColour(colour)) = colour else {
            return self.token.clone();
        };
        self.token_fills
            .entry(colour.to_srgba().to_u8_array())
            .or_insert_with(|| materials.add(ColorMaterial::from_color(*colour)))
            .clone()
    }
}

impl ViewAssets {
    /// The material a place tinted with its token's `colour` is filled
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

/// The ring behind a token drawn in its own colour: the theme's token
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
        app.init_gizmo_group::<EdgeGizmos>()
            .init_gizmo_group::<GhostGizmos>();
        app.add_systems(
            Update,
            ring_history_discs
                .after(attach_token_visuals)
                .after(history_view::follow_tokens),
        );
        app.add_systems(Update, attach_edge_reaches.after(MirrorSystems::Refresh));
        app.add_systems(Startup, setup_render)
            .add_systems(
                PostUpdate,
                (attach_edge_cameras, follow_edge_cameras)
                    .chain()
                    .before(CameraUpdateSystems),
            )
            .add_systems(
                Update,
                (
                    attach_place_visuals,
                    attach_transition_visuals,
                    attach_token_visuals,
                    restyle_token_colours.after(attach_token_visuals),
                    fade_history_discs
                        .after(attach_token_visuals)
                        .after(restyle_token_colours),
                    attach_group_visuals,
                    attach_ghost_visuals,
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
                    draw_edges,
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
    let (edge_gizmos, _) = gizmo_store.config_mut::<EdgeGizmos>();
    edge_gizmos.render_layers = RenderLayers::layer(EDGE_LAYER);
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

/// Gives every `Camera2d` an [`EdgeCamera`] child that renders the edges
/// just before it, and stops the camera clearing what that child drew.
#[allow(clippy::type_complexity)]
fn attach_edge_cameras(
    mut commands: Commands,
    mut cameras: Query<
        (Entity, &mut Camera, Option<&RenderTarget>, Has<PaneCamera>),
        (With<Camera2d>, Without<EdgeCamera>, Without<HasEdgeCamera>),
    >,
) {
    for (entity, mut camera, target, pane) in &mut cameras {
        let edge_camera = Camera {
            order: camera.order - 1,
            clear_color: camera.clear_color,
            viewport: camera.viewport.clone(),
            is_active: camera.is_active,
            ..default()
        };
        camera.clear_color = ClearColorConfig::None;
        // A pane's edges are on a layer of their own.
        let layer = if pane { PANE_EDGE_LAYER } else { EDGE_LAYER };
        let mut child = commands.spawn((
            Camera2d,
            edge_camera,
            RenderLayers::layer(layer),
            EdgeCamera,
            Transform::IDENTITY,
            ChildOf(entity),
            Name::new("petritype edge camera"),
        ));
        if let Some(target) = target {
            child.insert(target.clone());
        }
        commands.entity(entity).insert(HasEdgeCamera);
    }
}

/// Keeps each [`EdgeCamera`]'s projection, viewport and activity equal to
/// its parent's; the transform follows by itself, as a child's does.
#[allow(clippy::type_complexity)]
fn follow_edge_cameras(
    parents: Query<(Ref<Camera>, Ref<Projection>), Without<EdgeCamera>>,
    mut edge_cameras: Query<(&ChildOf, Ref<EdgeCamera>, &mut Camera, &mut Projection)>,
) {
    for (parent, marker, mut camera, mut projection) in &mut edge_cameras {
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
        let count = place_count(&HiddenTokens::default(), &net, view.id);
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
/// [`count_label`] gives it.
pub(crate) fn place_count(hidden: &HiddenTokens, net: &NetView, place: PlaceId) -> String {
    let Some(summary) = net.place(place) else {
        return count_label(hidden, net, place);
    };
    match summary.kind {
        PlaceKind::Subnet => count_text(net.subnet(place).map_or(0, |subnet| subnet.count)),
        PlaceKind::Port(_) if hidden.is_active() => {
            format!("{}/{}", hidden.matching(net, place), net.count(place))
        }
        PlaceKind::Port(_) => net.count(place).to_string(),
        PlaceKind::Ordinary => count_label(hidden, net, place),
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
            TextFont::from_font_size(10.0),
            TextColor(label),
            Paint::Label,
            anchor,
            Transform::from_translation(offset.extend(1.0)),
            ChildOf(entity),
            Name::new("ghost name"),
        ));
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

/// A box with the transition's name on it.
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
        let name = net
            .transition(view.id)
            .map(|info| info.name)
            .unwrap_or_default();
        transition_visuals(&mut commands, &layout, &palette, entity, view, name);
    }
}

/// A transition's box and its name, on `entity`.
pub(crate) fn transition_visuals(
    commands: &mut Commands,
    layout: &Layout,
    palette: &Palette,
    entity: Entity,
    view: &TransitionView,
    name: String,
) {
    commands.entity(entity).insert(Sprite::from_color(
        transition_colour(palette, view.state),
        layout.transition_size.to_bevy(),
    ));
    commands.spawn((
        Text2d::new(name),
        TextFont::from_font_size(14.0),
        TextColor(palette.label),
        Paint::Label,
        Transform::from_xyz(0.0, 0.0, 1.0),
        ChildOf(entity),
        Name::new("transition name"),
    ));
}

/// The ports an edge reaches as the canvas writes them beside it, and the
/// inspector after its kind: `reaches Orders In`, or `reaches Orders In,
/// Shots Out` for two, in their declared order, as petritype-dot writes
/// the last line of its label; `None` for an edge that names none.
pub(crate) fn reach_text(ports: &[String]) -> Option<String> {
    (!ports.is_empty()).then(|| format!("reaches {}", ports.join(", ")))
}

/// Where an edge's reach is written, from the points its arrow is drawn
/// through ([`drawn_arrow`]): halfway along the arrow, [`REACH_GAP`] to one
/// side, the text running away from the line. Beside a stretch that runs
/// more up and down than across, to its right, the text's left end there;
/// above one that runs across, the text centred on it. So in a top-down
/// layout, whose edges run between ranks, it reads to the right of the
/// edge, and in a left-right one above it. `None` for fewer than two
/// points.
pub(crate) fn reach_label_at(points: &[Vec2]) -> Option<(Vec2, Anchor)> {
    let last = points.len().checked_sub(2)?;
    let length: f32 = points
        .windows(2)
        .map(|pair| pair[0].distance(pair[1]))
        .sum();
    let mut left = length / 2.0;
    for (k, pair) in points.windows(2).enumerate() {
        let (from, to) = (pair[0], pair[1]);
        let step = from.distance(to);
        if left <= step || k == last {
            let along = if step > 0.0 {
                from.lerp(to, (left / step).min(1.0))
            } else {
                from
            };
            let across = to - from;
            return Some(if across.y.abs() >= across.x.abs() {
                (along + Vec2::new(REACH_GAP, 0.0), Anchor::CENTER_LEFT)
            } else {
                (along + Vec2::new(0.0, REACH_GAP), Anchor::BOTTOM_CENTER)
            });
        }
        left -= step;
    }
    None
}

/// Writes the ports `reach` names beside the edge whose entity is
/// `entity`: [`reach_text`] at [`reach_label_at`] of the edge's arrow
/// `points`, in the `label` colour, as a child of that entity, which is at
/// its drawing's origin, so that the text goes with the edge when the view
/// is built again. Level with the names beside the nodes, over the edges.
pub(crate) fn reach_visuals(
    commands: &mut Commands,
    label: Color,
    entity: Entity,
    reach: &EdgeReach,
    points: &[Vec2],
) {
    let (Some(text), Some((at, anchor))) = (reach_text(&reach.0), reach_label_at(points)) else {
        return;
    };
    // The text inherits its visibility through the edge's entity.
    commands.entity(entity).insert(Visibility::Inherited);
    commands.spawn((
        Text2d::new(text),
        TextFont::from_font_size(REACH_FONT),
        TextColor(label),
        Paint::Label,
        anchor,
        Transform::from_translation(at.extend(REACH_Z)),
        ChildOf(entity),
        Name::new("edge reach"),
    ));
}

/// The ports an edge of the canvas reaches, written beside it when it is
/// drawn ([`reach_visuals`]); a pane's are written by its own drawing.
#[allow(clippy::type_complexity)]
fn attach_edge_reaches(
    mut commands: Commands,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    edges: Query<(Entity, &EdgeView, &EdgeReach), (Added<EdgeReach>, Without<InPane>)>,
    nodes: ArrowNodes,
) {
    let label = theme.palette().label;
    for (entity, edge, reach) in &edges {
        if let Some(points) = drawn_arrow(&layout, edge, &nodes) {
            reach_visuals(&mut commands, label, entity, reach, &points);
        }
    }
}

/// A small circle, for every token entity that has none yet, including a
/// token that was produced and consumed within one frame, which never had a
/// `TokenView` long enough to be seen as added, and for every history disc
/// ([`HistoryDisc`], [`InFlightDisc`]), which has no colour of its own. A
/// token with a [`TokenColour`] is filled with it and ringed in the theme's
/// token colour.
#[allow(clippy::type_complexity)]
fn attach_token_visuals(
    mut commands: Commands,
    mut assets: ResMut<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    tokens: Query<
        (Entity, Option<&TokenColour>),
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

/// The theme-coloured ring behind a coloured token.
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

/// Keeps a drawn token's fill on its colour as it changes (a `mutated`, an
/// `added`), and back on the theme's with its ring gone when it has none.
#[allow(clippy::type_complexity)]
fn restyle_token_colours(
    mut commands: Commands,
    mut assets: ResMut<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    mut coloured: Query<
        (
            Entity,
            &TokenColour,
            &mut MeshMaterial2d<ColorMaterial>,
            Option<&Children>,
        ),
        Changed<TokenColour>,
    >,
    mut plain: Query<(&mut MeshMaterial2d<ColorMaterial>, Option<&Children>), Without<TokenColour>>,
    outlines: Query<(), With<TokenOutline>>,
    mut lost: RemovedComponents<TokenColour>,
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
/// and its shared material again once it is whole: the colour its token
/// had at the moment shown ([`TokenColour`], kept by `ThumbnailPlugin` with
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
            Option<&TokenColour>,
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
/// whose style fills it with its token's colour ([`Fill::Token`], protocol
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
/// ([`GlowFill`]); a place filled by its token keeps its token's colour.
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
    net.colour(place, token)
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
/// toward the fireable green, and toward the failed colour while its
/// failure level lasts. Under the decay, so when it is idle or could fire;
/// in flight, failing now, chosen by a step or switched off, as it always
/// is. From the history's fold, whatever its live state: in the running
/// colour while the fold has it in flight, and never as fireable, which
/// the fold does not know.
pub(crate) fn decaying_colour(
    palette: &Palette,
    shown: Drawing,
    theme: Theme,
    transition: petritype::TransitionId,
    state: TransitionState,
) -> Color {
    match (shown, state) {
        (Drawing::History(_), _) | (_, TransitionState::Idle | TransitionState::Fireable) => {
            shown.transition_colour(transition, &drawing_palette(theme))
        }
        (_, state) => transition_colour(palette, state),
    }
}

/// The fill for each transition state.
pub(crate) fn transition_colour(palette: &Palette, state: TransitionState) -> Color {
    match state {
        TransitionState::Idle => palette.transition_idle,
        TransitionState::Fireable => palette.transition_fireable,
        TransitionState::Selected => palette.transition_selected,
        TransitionState::Running => palette.transition_running,
        TransitionState::Failed => palette.transition_failed,
        TransitionState::Disabled => palette.transition_disabled,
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
    let slots: Vec<Vec2> = (0..TOKEN_CAPACITY)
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
/// that match over all of them (DESIGN §3.6). While the drawing follows the
/// history, the fold's count, plainly: the filter does not know those
/// tokens.
fn update_place_counts(
    net: NetReader,
    hidden: Res<HiddenTokens>,
    source: DrawingSource,
    places: Query<&PlaceView, Without<InPane>>,
    mut texts: Query<(&ChildOf, &mut Text2d), With<PlaceCountText>>,
) {
    let net = net.view();
    let history = source.history();
    for (parent, mut text) in &mut texts {
        let Ok(view) = places.get(parent.parent()) else {
            continue;
        };
        let count = match history {
            Some(fold) => history_count(&net, fold, view.id),
            None => place_count(&hidden, &net, view.id),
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
        Some(PlaceKind::Subnet) => place_count(&HiddenTokens::default(), net, place),
        _ => count_text(count),
    }
}

/// Draws every edge, and the outline of every place, as gizmos: immediate
/// mode, so a theme change is just a different colour next frame. The
/// edges go to the [`EdgeCamera`], under the nodes; the outlines stay on
/// top of the fills.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn draw_edges(
    mut gizmos: Gizmos,
    mut edge_gizmos: Gizmos<EdgeGizmos>,
    mut ghost_gizmos: Gizmos<GhostGizmos>,
    layout: Res<LayoutRes>,
    theme: Res<Theme>,
    edges: Query<&EdgeView, Without<InPane>>,
    nodes: ArrowNodes,
    places: Query<(&GlobalTransform, &PlaceView, Option<&PlaceLine>), Without<InPane>>,
    ghosts: Query<&GlobalTransform, (With<GhostView>, Without<InPane>)>,
) {
    let palette = theme.palette();
    draw_net(
        &mut gizmos,
        &mut edge_gizmos,
        &layout,
        &palette,
        edges.iter(),
        &nodes,
        places.iter().map(|(at, view, line)| {
            (
                view.id,
                at.translation().truncate(),
                line.copied().unwrap_or_default(),
            )
        }),
        Vec2::ZERO,
    );
    draw_ghosts(
        &mut ghost_gizmos,
        &layout,
        &palette,
        ghosts.iter().map(|at| at.translation().truncate()),
    );
}

/// Draws one drawing's group frames and closed groups' boxes, dotted, and
/// its places' outlines, each by its [`PlaceLine`] (with `outlines`), and
/// edges (with `edges_with`), its layout's positions shifted by `origin`:
/// the canvas's at the world's origin, a pane's at its own.
///
/// Each edge is drawn through the points [`route::arrow`] gives for its
/// two nodes, read from their own translations, which are their layout
/// positions: the points a token travelling the edge moves through, so the
/// two cannot disagree (DESIGN §3.8). A closed group's arrow is drawn the
/// same way, from or to its box.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn draw_net<'a, A: GizmoConfigGroup, B: GizmoConfigGroup>(
    outlines: &mut GizmoBuffer<A, ()>,
    edges_with: &mut GizmoBuffer<B, ()>,
    layout: &Layout,
    palette: &Palette,
    edges: impl Iterator<Item = &'a EdgeView>,
    nodes: &ArrowNodes,
    places: impl Iterator<Item = (PlaceId, Vec2, PlaceLine)>,
    origin: Vec2,
) {
    // An open group's frame, dotted, under the nodes; a closed group's box,
    // dotted too, over its fill, in the places' outline colour, since it
    // stands for nodes (DESIGN §3.13).
    for name in layout.group_names() {
        if let Some(bounds) = layout.group_bounds(name).map(ToBevy::to_bevy) {
            dotted_rounded_rect(
                edges_with,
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
    for edge in edges {
        let Some(points) = drawn_arrow(layout, edge, nodes) else {
            continue;
        };
        let points: Vec<Vec2> = points.into_iter().map(|point| origin + point).collect();
        draw_edge(edges_with, edge.kind, &points, edge_colour(palette, edge));
    }
}

/// The gizmos a ghost's outline is drawn with, thin ([`GHOST_LINE_WIDTH`]),
/// on the places' render layer.
#[derive(Debug, Default, Reflect, GizmoConfigGroup)]
pub(crate) struct GhostGizmos;

/// Draws each ghost (DESIGN §3.13) at its centre in `ghosts`: one thin,
/// faint, solid circle of the ghost's radius, solid since a dashed one
/// would read as a place of a net declared open.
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

/// The colour `edge` is drawn in: the palette's edge colour for one that
/// moves tokens, its fainter [`edge_read`](Palette::edge_read) for a
/// non-consuming edge, an input edge that leaves its tokens in their place
/// (a snapshot, a survey, a mutation, a read edge), and either fainter
/// still for an edge that crosses a group's frame.
pub(crate) fn edge_colour(palette: &Palette, edge: &EdgeView) -> Color {
    let colour = match edge.kind {
        EdgeViewKind::Input(kind) if !kind.consumes() => palette.edge_read,
        _ => palette.edge,
    };
    if edge.cross_group {
        colour.with_alpha(colour.alpha() * CROSS_GROUP_ALPHA)
    } else {
        colour
    }
}

/// How an edge's arrowhead is drawn, by its kind ([`Arrowhead::of`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrowhead {
    /// Two strokes back from the tip, the line running into it: every edge
    /// whose transition waits for its place to hold something, and every
    /// output edge.
    Open,
    /// The same two strokes closed into a triangle by a third across their
    /// ends, the line stopping at that one, and nothing drawn inside: an
    /// input edge that accepts an empty place (`Drain`, `Survey`,
    /// `ReadAll`), which never holds its transition back. With nothing
    /// inside, the triangle shows whatever the edge is drawn on, the page,
    /// the side panel's backdrop or an inner window's, in either theme; so
    /// a drain reads apart from a `TakeAll`, a survey from a `Snapshot` and
    /// a read-all from a `Read`.
    Hollow,
}

impl Arrowhead {
    /// The head an edge of `kind` is drawn with: hollow for an input edge
    /// that does not require presence, open for every other. Independent of
    /// its [`Line`], so a read-all is dotted with a hollow head, and a kind
    /// both keyed and accepting an empty place would be dashed with one.
    pub(crate) fn of(kind: EdgeViewKind) -> Self {
        match kind {
            EdgeViewKind::Input(kind) if !kind.requires_presence() => Arrowhead::Hollow,
            _ => Arrowhead::Open,
        }
    }

    /// The head at `tip` of a segment arriving from `from`: where the line
    /// stops, and the head's strokes. Each stroke is [`TIP_LENGTH`] long,
    /// back from the tip at 45 degrees either side, as Bevy's `arrow_2d`
    /// draws them; a hollow head closes them with a stroke across their
    /// ends, at which its line stops.
    pub(crate) fn at(self, from: Vec2, tip: Vec2) -> (Vec2, Vec<[Vec2; 2]>) {
        let back = (from - tip).normalize_or_zero();
        let side = back.perp();
        let reach = TIP_LENGTH * std::f32::consts::FRAC_1_SQRT_2;
        let (left, right) = (tip + (back + side) * reach, tip + (back - side) * reach);
        match self {
            Arrowhead::Open => (tip, vec![[tip, left], [tip, right]]),
            Arrowhead::Hollow => (
                tip + back * reach,
                vec![[tip, left], [tip, right], [left, right]],
            ),
        }
    }
}

/// How an edge's line is drawn, by its kind ([`Line::of`]): what a keyed
/// edge and a read edge add to it, each its own mark, so that a read-where,
/// which is both, has both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line {
    /// Unbroken: a take, a take-all, a snapshot, a mutation, a drain and a
    /// survey, every output edge, and a closed group's arrow of edges of
    /// more than one kind.
    Solid,
    /// Dashes, [`DASHED`]: a keyed edge that takes or mutates the oldest
    /// token its filter accepts (`TakeWhere`, `MutateWhere`).
    Dashed,
    /// Dots, [`DOTTED`]: a read edge that is not keyed (`Read`,
    /// `ReadAll`), which lends its tokens to look at. Its colour is a
    /// snapshot's and a mutation's, and the dots tell it from both.
    Dotted,
    /// A dash and a dot by turns, each followed by [`DOT_GAP`]: a
    /// read-where, a read edge that is keyed.
    DashDotted,
}

impl Line {
    /// The line an edge of `kind` is drawn with: dashed for a keyed input
    /// edge, dotted for a read edge, both by turns for a read-where, and
    /// solid for every other.
    pub(crate) fn of(kind: EdgeViewKind) -> Self {
        let EdgeViewKind::Input(kind) = kind else {
            return Line::Solid;
        };
        match (kind.is_keyed(), is_read(kind)) {
            (true, true) => Line::DashDotted,
            (true, false) => Line::Dashed,
            (false, true) => Line::Dotted,
            (false, false) => Line::Solid,
        }
    }

    /// The lengths drawn and left out by turns, each pair a stroke and the
    /// gap after it, repeated along the line; `None` for a solid line.
    fn pattern(self) -> Option<&'static [[f32; 2]]> {
        match self {
            Line::Solid => None,
            Line::Dashed => Some(DASHED),
            Line::Dotted => Some(DOTTED),
            Line::DashDotted => Some(&[[DASH, DOT_GAP], [DOT, DOT_GAP]]),
        }
    }
}

/// Whether `kind` is a read edge, which lends its tokens to look at:
/// `Read`, `ReadWhere` or `ReadAll`.
fn is_read(kind: EdgeKind) -> bool {
    matches!(
        kind,
        EdgeKind::Read | EdgeKind::ReadWhere | EdgeKind::ReadAll
    )
}

/// Draws one edge through `points`, its arrow's (two for a forward edge,
/// more for a back-edge's curve), in `colour`: its line, solid, dashed,
/// dotted or both by turns ([`Line::of`]), then its head on the last
/// segment, open or hollow ([`Arrowhead::of`]). The line into the head is
/// solid: a curve's last segment, and a broken straight line's last
/// [`TIP_LENGTH`], so that a head never hangs off a gap.
pub(crate) fn draw_edge<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    kind: EdgeViewKind,
    points: &[Vec2],
    colour: Color,
) {
    let [.., last, tip] = points[..] else {
        return;
    };
    let pattern = Line::of(kind).pattern();
    // The line before the solid stretch into the head, and where that
    // stretch starts.
    let (body, neck) = match *points {
        [start, _] if pattern.is_none() => (Vec::new(), start),
        [start, _] => {
            let neck = tip - (tip - start).normalize_or_zero() * TIP_LENGTH;
            (vec![start, neck], neck)
        }
        _ => (points[..points.len() - 1].to_vec(), last),
    };
    if let Some(pattern) = pattern {
        broken(gizmos, &body, pattern, colour);
    } else if !body.is_empty() {
        gizmos.linestrip_2d(body, colour);
    }
    let (stop, strokes) = Arrowhead::of(kind).at(neck, tip);
    gizmos.line_2d(neck, stop, colour);
    for [from, to] in strokes {
        gizmos.line_2d(from, to, colour);
    }
}

/// The entities an edge's arrow can end at, as [`drawn_arrow`] reads them:
/// where each is, and what it is, a place, a ghost, a closed group's box or
/// else a transition.
pub(crate) type ArrowNodes<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        Option<&'static PlaceView>,
        Has<GhostView>,
        Option<&'static GroupView>,
    ),
>;

/// The points an edge is drawn through, in its drawing's own coordinates
/// (a pane's relative to its root): [`route::arrow`] between its two nodes,
/// fanned out from the others joining them by its [`Fan`](crate::Fan),
/// from their own translations, which are their layout positions, a closed
/// group's box at its centre (DESIGN §3.13). `None` for an edge whose nodes
/// are gone.
pub(crate) fn drawn_arrow(
    layout: &Layout,
    edge: &EdgeView,
    nodes: &ArrowNodes,
) -> Option<Vec<Vec2>> {
    // Each place by its own shape: a port's circle is smaller than a
    // place's (DESIGN §3.12); a closed group's box by its size.
    let shape_of = |place: Option<&PlaceView>, is_ghost: bool, group: Option<&GroupView>| {
        if is_ghost {
            Shape::Circle(layout.ghost_radius)
        } else if let Some(place) = place {
            Shape::place(layout, place.id)
        } else if let Some(drawn) = group.and_then(|group| layout.group_box(&group.name)) {
            Shape::Rect(drawn.size.to_bevy() / 2.0)
        } else {
            Shape::Box
        }
    };
    let (from, from_place, from_ghost, from_group) = nodes.get(edge.from).ok()?;
    let (to, to_place, to_ghost, to_group) = nodes.get(edge.to).ok()?;
    Some(route::arrow(
        layout,
        (
            from.translation.truncate(),
            shape_of(from_place, from_ghost, from_group),
        ),
        (
            to.translation.truncate(),
            shape_of(to_place, to_ghost, to_group),
        ),
        edge.back,
        edge.fan,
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

/// Dashes, [`DASH`] on and [`DASH`] off: a keyed edge's line and the
/// outline of a place of a net declared open, the libraries' Graphviz
/// `dashed`.
const DASHED: &[[f32; 2]] = &[[DASH, DASH]];
/// Dots, [`DOT`] on and [`DOT_GAP`] off: a read edge's line, a port's
/// outline and a group's frame, the libraries' Graphviz `dotted`.
const DOTTED: &[[f32; 2]] = &[[DOT, DOT_GAP]];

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
fn broken<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    points: &[Vec2],
    pattern: &[[f32; 2]],
    colour: Color,
) {
    // Which length of the pattern the pen is in, a stroke at an even
    // count and a gap at an odd one, and how far into it.
    let mut at = 0;
    let mut into = 0.0;
    let length = |at: usize| pattern[at / 2][at % 2];
    for pair in points.windows(2) {
        let (mut from, to) = (pair[0], pair[1]);
        let mut left = from.distance(to);
        let direction = (to - from).normalize_or_zero();
        while left > 0.0 {
            let step = (length(at) - into).min(left);
            let next = from + direction * step;
            // A stroke rounding leaves at a closed outline's end is no stroke.
            if at % 2 == 0 && step > 1e-3 {
                gizmos.line_2d(from, next, colour);
            }
            into += step;
            left -= step;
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
    use petritype::{EdgeKind, PlaceId, TokenId};

    use super::*;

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
        use petritype::{NetBuilder, TakeEdge};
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

        let mut level = NetBuilder::new();
        let lobby = level.place::<u32>("Lobby");
        level.port(lobby);
        level.seed(lobby, [1, 2, 3]);
        let level = level.build().expect("a level");
        let mut b = NetBuilder::new();
        let door = b.place::<u32>("Door");
        let level_1 = b.subnet_place("Level 1", level);
        let lobby = b.port_of::<u32>(level_1, "Lobby");
        b.transition("Enter", (TakeEdge(door),), (lobby,), |n: u32| (n,));
        let net = b.build().expect("a world");
        let view = NetView::of_local(&net);
        let hidden = HiddenTokens::default();
        assert_eq!(place_count(&hidden, &view, level_1.id()), "3 tokens");
        assert_eq!(
            place_count(&hidden, &view, lobby.id()),
            "3",
            "a bare number"
        );
        assert_eq!(place_count(&hidden, &view, door.id()), "0 tokens");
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
        let slots: Vec<Vec2> = (0..TOKEN_CAPACITY)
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
    fn a_coloured_token_is_filled_with_its_colour_and_ringed_in_the_themes() {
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
        world.entity_mut(coloured).insert(TokenColour(red));
        let twin = token(&mut world, None, false);
        world.entity_mut(twin).insert(TokenColour(red));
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
        assert_eq!(colour, Some(red), "filled with its own colour");
        assert_eq!(fill(&world, twin).0, handle, "one material per colour");
        assert_eq!(
            outlines(&mut world, coloured),
            vec![token_material.clone()],
            "ringed in the theme's token colour"
        );

        // Its colour going takes the fill and the ring back to the theme.
        world.entity_mut(coloured).remove::<TokenColour>();
        world.run_system_once(restyle_token_colours).unwrap();
        assert_eq!(fill(&world, coloured).0, token_material);
        assert!(outlines(&mut world, coloured).is_empty());
        // And a new colour on a drawn token is taken up, ring and all.
        let blue = Color::srgb_u8(0, 0, 0xff);
        world.entity_mut(plain).insert(TokenColour(blue));
        world.run_system_once(restyle_token_colours).unwrap();
        assert_eq!(fill(&world, plain).1, Some(blue));
        assert_eq!(outlines(&mut world, plain).len(), 1);
    }

    /// Every line `draw_edge` draws for an edge of `kind` through `points`
    /// in `colour`, as its two ends, and the colours it drew them in.
    fn drawn_lines(
        kind: EdgeViewKind,
        points: &[Vec2],
        colour: Color,
    ) -> (Vec<[Vec2; 2]>, Vec<LinearRgba>) {
        let mut gizmos = GizmoBuffer::<EdgeGizmos, ()>::new();
        draw_edge(&mut gizmos, kind, points, colour);
        let mut lines: Vec<[Vec2; 2]> = gizmos
            .list_positions
            .chunks(2)
            .map(|ends| [ends[0].truncate(), ends[1].truncate()])
            .collect();
        // A strip's points, one strip from the next parted by a NaN.
        lines.extend(
            gizmos
                .strip_positions
                .windows(2)
                .filter(|ends| !ends[0].is_nan() && !ends[1].is_nan())
                .map(|ends| [ends[0].truncate(), ends[1].truncate()]),
        );
        let colours = gizmos
            .list_colors
            .iter()
            .chain(gizmos.strip_colors.iter().filter(|c| !c.red.is_nan()))
            .copied()
            .collect();
        (lines, colours)
    }

    /// Whether `lines` has a line from `a` to `b`, either way round.
    fn has_line(lines: &[[Vec2; 2]], a: Vec2, b: Vec2) -> bool {
        let near = |p: Vec2, q: Vec2| p.abs_diff_eq(q, 1e-3);
        lines
            .iter()
            .any(|&[p, q]| (near(p, a) && near(q, b)) || (near(p, b) && near(q, a)))
    }

    /// Whether any of `lines` passes inside the triangle with corners `a`,
    /// `b` and `c`, off its sides.
    fn crosses_inside(lines: &[[Vec2; 2]], [a, b, c]: [Vec2; 3]) -> bool {
        let inside = |point: Vec2| {
            let side = |p: Vec2, q: Vec2| (q - p).perp_dot(point - p);
            let sides = [side(a, b), side(b, c), side(c, a)];
            sides.iter().all(|s| *s > 1e-2) || sides.iter().all(|s| *s < -1e-2)
        };
        lines
            .iter()
            .any(|&[p, q]| (1..100).any(|i| inside(p.lerp(q, i as f32 / 100.0))))
    }

    #[test]
    fn an_edge_that_accepts_an_empty_place_has_a_hollow_head() {
        // An edge straight down onto its tip at the origin, and the corners
        // of its head: back from the tip at 45 degrees either side.
        let (start, tip) = (Vec2::new(0.0, 100.0), Vec2::ZERO);
        let reach = TIP_LENGTH / 2f32.sqrt();
        let (left, right) = (Vec2::new(-reach, reach), Vec2::new(reach, reach));
        let head = [tip, left, right];
        let base = Vec2::new(0.0, reach);
        let input = EdgeViewKind::Input;

        for kind in [EdgeKind::Drain, EdgeKind::Survey, EdgeKind::ReadAll] {
            assert_eq!(Arrowhead::of(input(kind)), Arrowhead::Hollow, "{kind:?}");
            let (lines, _) = drawn_lines(input(kind), &[start, tip], Color::WHITE);
            for (a, b) in [(tip, left), (tip, right), (left, right)] {
                assert!(
                    has_line(&lines, a, b),
                    "{kind:?}: no {a} to {b} in {lines:?}"
                );
            }
            // A solid line runs whole to the base; the read-all's dots stop
            // where its solid stretch into the head starts.
            let from = match Line::of(input(kind)) {
                Line::Solid => start,
                _ => Vec2::new(0.0, TIP_LENGTH),
            };
            assert!(
                has_line(&lines, from, base),
                "{kind:?}: the line stops at the base"
            );
            assert!(!crosses_inside(&lines, head), "{kind:?}: nothing inside");
            // Along a back-edge's curve too.
            let curve = [Vec2::new(-40.0, 140.0), Vec2::new(-20.0, 60.0), start, tip];
            let (lines, _) = drawn_lines(input(kind), &curve, Color::WHITE);
            assert!(
                has_line(&lines, left, right),
                "{kind:?}: closed on the curve"
            );
            assert!(
                !crosses_inside(&lines, head),
                "{kind:?}: empty on the curve"
            );
        }

        // Every other edge, the take-all, the snapshot and the read among
        // them, has the open head, its line running into the tip.
        let open = [
            EdgeKind::TakeAll,
            EdgeKind::Snapshot,
            EdgeKind::Take,
            EdgeKind::Mutate,
            EdgeKind::TakeWhere,
            EdgeKind::MutateWhere,
            EdgeKind::Read,
            EdgeKind::ReadWhere,
        ]
        .map(input)
        .into_iter()
        .chain([EdgeViewKind::Output { slot: 0 }]);
        for kind in open {
            assert_eq!(Arrowhead::of(kind), Arrowhead::Open, "{kind:?}");
            let (lines, _) = drawn_lines(kind, &[start, tip], Color::WHITE);
            assert!(has_line(&lines, tip, left) && has_line(&lines, tip, right));
            assert!(!has_line(&lines, left, right), "{kind:?}: no base");
            assert!(crosses_inside(&lines, head), "{kind:?}: the line runs in");
        }
        // A keyed edge is still dashed, its head open: dashes, then the
        // solid stretch and the two strokes.
        let (lines, _) = drawn_lines(input(EdgeKind::TakeWhere), &[start, tip], Color::WHITE);
        assert!(lines.len() > 6, "{lines:?}");
        assert!(has_line(&lines, Vec2::new(0.0, TIP_LENGTH), tip));
    }

    #[test]
    fn a_keyed_edge_is_dashed_a_read_edge_dotted_and_a_read_where_both_by_turns() {
        let input = EdgeViewKind::Input;
        for (kind, line) in [
            (EdgeKind::Take, Line::Solid),
            (EdgeKind::TakeAll, Line::Solid),
            (EdgeKind::Snapshot, Line::Solid),
            (EdgeKind::Mutate, Line::Solid),
            (EdgeKind::Drain, Line::Solid),
            (EdgeKind::Survey, Line::Solid),
            (EdgeKind::TakeWhere, Line::Dashed),
            (EdgeKind::MutateWhere, Line::Dashed),
            (EdgeKind::Read, Line::Dotted),
            (EdgeKind::ReadAll, Line::Dotted),
            (EdgeKind::ReadWhere, Line::DashDotted),
        ] {
            assert_eq!(Line::of(input(kind)), line, "{kind:?}");
        }
        assert_eq!(Line::of(EdgeViewKind::Output { slot: 0 }), Line::Solid);
        assert_eq!(Line::of(EdgeViewKind::Merged), Line::Solid);

        // Straight down onto its tip at the origin: the strokes above the
        // solid stretch into the head, as their top and bottom ends, from
        // the top.
        let (start, tip) = (Vec2::new(0.0, 100.0), Vec2::ZERO);
        let strokes = |kind| {
            let (lines, _) = drawn_lines(input(kind), &[start, tip], Color::WHITE);
            let mut strokes: Vec<(f32, f32)> = lines
                .iter()
                .filter(|[a, b]| a.x.abs() < 1e-3 && b.x.abs() < 1e-3)
                .map(|[a, b]| (a.y.max(b.y), a.y.min(b.y)))
                .filter(|(top, bottom)| *bottom > TIP_LENGTH - 1e-3 && top - bottom > 1e-3)
                .collect();
            strokes.sort_by(|p, q| q.0.total_cmp(&p.0));
            strokes
        };
        // The strokes `pattern` lays from the start down to the solid
        // stretch, the last one cut short there.
        let laid = |pattern: &[[f32; 2]]| {
            let mut laid = Vec::new();
            let mut top = start.y;
            for [on, off] in pattern.iter().cycle() {
                if top <= TIP_LENGTH {
                    break;
                }
                laid.push((top, (top - on).max(TIP_LENGTH)));
                top -= on + off;
            }
            laid
        };
        let near = |drawn: &[(f32, f32)], expected: &[(f32, f32)]| {
            drawn.len() == expected.len()
                && drawn
                    .iter()
                    .zip(expected)
                    .all(|(d, e)| (d.0 - e.0).abs() < 1e-3 && (d.1 - e.1).abs() < 1e-3)
        };
        for (kind, pattern) in [
            (EdgeKind::TakeWhere, &[[DASH, DASH]][..]),
            (EdgeKind::Read, &[[DOT, DOT_GAP]][..]),
            (EdgeKind::ReadAll, &[[DOT, DOT_GAP]][..]),
            (EdgeKind::ReadWhere, &[[DASH, DOT_GAP], [DOT, DOT_GAP]][..]),
        ] {
            let (drawn, expected) = (strokes(kind), laid(pattern));
            assert!(expected.len() > 4, "{kind:?}: {expected:?}");
            assert!(
                near(&drawn, &expected),
                "{kind:?}: {drawn:?}, not {expected:?}"
            );
        }
        // A solid edge is one stroke, from the start into the head.
        let (lines, _) = drawn_lines(input(EdgeKind::Snapshot), &[start, tip], Color::WHITE);
        assert!(has_line(&lines, start, tip), "{lines:?}");
    }

    #[test]
    fn the_ports_an_edge_reaches_are_written_halfway_along_it_and_to_one_side() {
        let names =
            |names: &[&str]| -> Vec<String> { names.iter().map(|name| name.to_string()).collect() };
        assert_eq!(reach_text(&[]), None);
        assert_eq!(
            reach_text(&names(&["Orders In"])).as_deref(),
            Some("reaches Orders In")
        );
        assert_eq!(
            reach_text(&names(&["Shots Out", "Orders In"])).as_deref(),
            Some("reaches Shots Out, Orders In"),
            "in their declared order"
        );

        let near = |(at, anchor): (Vec2, Anchor), expected: Vec2, wanted: Anchor| {
            (at - expected).length() < 1e-3 && anchor == wanted
        };
        // Down a top-down layout's edge: to its right, the text running
        // away from it.
        let down = [Vec2::new(10.0, 100.0), Vec2::new(10.0, 0.0)];
        let at = reach_label_at(&down).expect("a place");
        assert!(
            near(at, Vec2::new(10.0 + REACH_GAP, 50.0), Anchor::CENTER_LEFT),
            "{at:?}"
        );
        // Across a left-right layout's edge, either way: above it, centred.
        for across in [
            [Vec2::new(0.0, 20.0), Vec2::new(100.0, 20.0)],
            [Vec2::new(100.0, 20.0), Vec2::new(0.0, 20.0)],
        ] {
            let at = reach_label_at(&across).expect("a place");
            assert!(
                near(at, Vec2::new(50.0, 20.0 + REACH_GAP), Anchor::BOTTOM_CENTER),
                "{at:?}"
            );
        }
        // A back-edge's curve, by the length along it: 30 up, then 40
        // across, its middle 5 into the stretch across.
        let curve = [Vec2::ZERO, Vec2::new(0.0, 30.0), Vec2::new(40.0, 30.0)];
        let at = reach_label_at(&curve).expect("a place");
        assert!(
            near(at, Vec2::new(5.0, 30.0 + REACH_GAP), Anchor::BOTTOM_CENTER),
            "{at:?}"
        );
        assert_eq!(reach_label_at(&[Vec2::ZERO]), None);
        assert_eq!(reach_label_at(&[]), None);
    }

    #[test]
    fn an_edge_that_reaches_ports_has_them_written_beside_it_and_no_other_edge_has_text() {
        use petritype::{MutateEdge, Net, NetBuilder, ReadEdge, TakeEdge};

        // The trays: `Hand Over` hands an order into a unit's `Orders In`,
        // `Collect` takes its shots from `Shots Out`, and `Count` reads a
        // unit and names nothing.
        let mut unit = NetBuilder::new();
        let orders_in = unit.place::<String>("Orders In");
        let shots_out = unit.place::<String>("Shots Out");
        unit.port(orders_in);
        unit.port(shots_out);
        let unit = unit.build().expect("a unit");
        let mut b = NetBuilder::new();
        let orders = b.place::<String>("Orders");
        let field = b.place_nested::<Net>("Field");
        let reports = b.place::<String>("Reports");
        b.seed(field, [unit]);
        b.transition(
            "Hand Over",
            (TakeEdge(orders), MutateEdge(field).reaching(["Orders In"])),
            (),
            |_: String, _: &mut Net| {},
        );
        b.transition(
            "Collect",
            (MutateEdge(field).reaching(["Shots Out"]),),
            (reports,),
            |_: &mut Net| (String::new(),),
        );
        b.transition("Count", (ReadEdge(field),), (reports,), |_: &Net| {
            (String::new(),)
        });
        let mut app = drawn_app(b.build().expect("the trays build"));
        app.update();
        let world = app.world_mut();
        world.run_system_once(attach_edge_reaches).unwrap();
        world.flush();

        let mut written: Vec<(String, Vec2, Anchor, EdgeView, Paint)> = world
            .query::<(&Text2d, &Name, &ChildOf, &Transform, &Anchor, &Paint)>()
            .iter(world)
            .filter(|(_, name, ..)| name.as_str() == "edge reach")
            .map(|(text, _, parent, at, anchor, paint)| {
                let edge = *world.get::<EdgeView>(parent.parent()).expect("an edge's");
                (
                    text.0.clone(),
                    at.translation.truncate(),
                    *anchor,
                    edge,
                    *paint,
                )
            })
            .collect();
        written.sort_by(|a, b| a.0.cmp(&b.0));
        let texts: Vec<&str> = written.iter().map(|(text, ..)| text.as_str()).collect();
        assert_eq!(texts, ["reaches Orders In", "reaches Shots Out"]);
        let index = world.resource::<ViewIndex>();
        let field_entity = index.places[&field.id()];
        let transition_entity = |k: u32| index.transitions[&petritype::TransitionId::new(k)];
        let ends = [transition_entity(0), transition_entity(1)];
        for ((_, at, anchor, edge, paint), to) in written.iter().zip(ends) {
            assert_eq!((edge.from, edge.to), (field_entity, to));
            assert_eq!(edge.kind, EdgeViewKind::Input(EdgeKind::Mutate));
            assert_eq!(*paint, Paint::Label);
            // Where the arrow drawn for it puts it.
            let edge = *edge;
            let points = world
                .run_system_once(move |layout: Res<LayoutRes>, nodes: ArrowNodes| {
                    drawn_arrow(&layout, &edge, &nodes)
                })
                .unwrap()
                .expect("drawn");
            let expected = reach_label_at(&points).expect("a place");
            assert!(
                (*at - expected.0).length() < 1e-3,
                "{at:?}, not {expected:?}"
            );
            assert_eq!(*anchor, expected.1);
        }
        // The component says what is written, and the read edge, which
        // names nothing, has none.
        let mut reaches: Vec<Vec<String>> = world
            .query::<&EdgeReach>()
            .iter(world)
            .map(|reach| reach.0.clone())
            .collect();
        reaches.sort();
        assert_eq!(
            reaches,
            [vec!["Orders In".to_string()], vec!["Shots Out".to_string()]]
        );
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

    #[test]
    fn a_groups_frame_is_dotted_all_the_way_round_its_rounded_outline() {
        let (centre, size) = (Vec2::new(50.0, -20.0), Vec2::new(300.0, 120.0));
        let mut gizmos = GizmoBuffer::<EdgeGizmos, ()>::new();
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
    /// default layout, with no edges and no groups: its lines and strips.
    fn outlines_drawn(places: Vec<(PlaceId, Vec2, PlaceLine)>) -> GizmoBuffer<EdgeGizmos, ()> {
        let mut world = World::new();
        world
            .run_system_once(move |nodes: ArrowNodes| {
                let (mut outlines, mut edges) = (GizmoBuffer::new(), GizmoBuffer::new());
                draw_net::<EdgeGizmos, EdgeGizmos>(
                    &mut outlines,
                    &mut edges,
                    &Layout::default(),
                    &Theme::default().palette(),
                    std::iter::empty(),
                    &nodes,
                    places.clone().into_iter(),
                    Vec2::ZERO,
                );
                assert!(edges.list_positions.is_empty() && edges.strip_positions.is_empty());
                outlines
            })
            .unwrap()
    }

    /// A place's outline by its line, at its own radius and nothing beside
    /// it: one solid circle for a place of a closed net that is no port,
    /// dotted for a port, dashed for a place of a net declared open, each
    /// pattern closing round the circle with no seam.
    #[test]
    fn a_places_outline_is_solid_dotted_for_a_port_and_dashed_in_a_net_declared_open() {
        let layout = Layout::default();
        let r = layout.place_radius;
        let [solid, port, open] = [0.0, 200.0, 400.0].map(|x| Vec2::new(x, 30.0));
        let drawn = outlines_drawn(vec![
            (PlaceId::new(0), solid, PlaceLine::Solid),
            (PlaceId::new(1), port, PlaceLine::Dotted),
            (PlaceId::new(2), open, PlaceLine::Dashed),
        ]);
        let (lines, strips) = (lines_of(&drawn), strips_of(&drawn));
        // The solid one: one strip round its own radius, no stroke.
        assert_eq!(
            strips.len(),
            1,
            "one solid outline, the closed net's place's"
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
        // The port dotted, the open net's place dashed, each at the place's
        // own radius only.
        for (centre, pattern) in [(port, [DOT, DOT_GAP]), (open, [DASH, DASH])] {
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

    #[test]
    fn a_groups_title_and_its_nodes_names_are_drawn_whole() {
        use serde_json::json;

        use crate::remote::testing::live_on;
        use crate::view::ViewIndex;

        // No character in a name means anything: the slashes stay, and the
        // empty name is a group's like any other. Both libraries refuse the
        // empty name at build, so the net comes over a connection, as a
        // runner from before they did could send it.
        let (remote, _handle) = live_on(json!({
            "protocol_version": 2, "runtime": "python", "net": "walk", "generation": 1,
            "marking_version": 3, "running": false,
            "topology": {
                "groups": ["Walk/Eat", ""],
                "places": [
                    {"name": "Walk/Trail", "group": "Walk/Eat"},
                    {"name": "Walk Paid", "group": ""},
                ],
                "transitions": [{"name": "Walk/Leg", "group": "Walk/Eat"}],
                "edges": [
                    {"place": "Walk/Trail", "transition": "Walk/Leg", "direction": "in",
                     "kind": "take"},
                    {"place": "Walk Paid", "transition": "Walk/Leg", "direction": "out"},
                ],
            },
            "marking": {"places": {}},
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
        use petritype::{NetBuilder, TakeEdge};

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
        b.transition("Leave", (TakeEdge(home),), (on_road,), |n: u32| (n,))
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
                .step()
                .expect("Leave fires");
            app.update();
        }
        app.update();
        assert_eq!(texts(&mut app), shown("Road", "2 tokens"));

        // The history at its first entry: the box counts what the fold has
        // there, one, and the live count again when it stops.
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
        assert_eq!(texts(&mut app), shown("Road", "1 token"));
        app.world_mut().resource_mut::<History>().toggle();
        app.update();
        assert_eq!(texts(&mut app), shown("Road", "2 tokens"));
    }

    #[test]
    fn a_closed_groups_box_takes_the_mark_the_history_gives_the_transitions_hidden_in_it() {
        use petritype::{NetBuilder, TakeEdge};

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
        let leave = b
            .transition("Leave", (TakeEdge(home),), (on_road,), |n: u32| (n,))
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
        for _ in 0..2 {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .step()
                .expect("Leave fires");
            app.update();
        }
        let firing = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .launch(leave)
            .expect("Leave can fire");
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
                    Some(petritype_activity::Entry::Fired { .. })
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
        let completed = firing.run();
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .distribute(completed)
            .unwrap();
    }

    #[test]
    fn a_hollow_head_is_drawn_in_its_edges_colour_in_either_theme() {
        let edge = |kind| EdgeView {
            from: Entity::PLACEHOLDER,
            to: Entity::PLACEHOLDER,
            kind: EdgeViewKind::Input(kind),
            back: false,
            cross_group: false,
            fan: crate::Fan::LONE,
        };
        let points = [Vec2::new(0.0, 100.0), Vec2::ZERO];
        for theme in [Theme::Light, Theme::Dark] {
            let palette = theme.palette();
            for (kind, expected) in [
                (EdgeKind::Drain, palette.edge),
                (EdgeKind::TakeAll, palette.edge),
                (EdgeKind::Survey, palette.edge_read),
                (EdgeKind::Snapshot, palette.edge_read),
                (EdgeKind::ReadAll, palette.edge_read),
                (EdgeKind::Read, palette.edge_read),
                (EdgeKind::ReadWhere, palette.edge_read),
            ] {
                let colour = edge_colour(&palette, &edge(kind));
                assert_eq!(colour, expected, "{theme:?} {kind:?}");
                let (_, colours) = drawn_lines(edge(kind).kind, &points, colour);
                assert!(!colours.is_empty());
                assert!(
                    colours.iter().all(|c| *c == LinearRgba::from(expected)),
                    "{theme:?} {kind:?}: every stroke in the edge's colour, none in the page's"
                );
            }
        }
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
    fn a_place_filled_by_its_token_takes_its_one_tokens_colour_and_loses_it_with_two_or_none() {
        use crate::mirror::MirrorPlugin;
        use crate::remote::testing::live_on;
        use crate::view::ViewIndex;
        use serde_json::json;
        let state = json!({
            "protocol_version": 2, "runtime": "rust", "net": "traffic-light", "generation": 1,
            "marking_version": 3, "running": false,
            "topology": {
                "places": [
                    {"name": "Light", "type_name": "Colour", "style": {"fill": "token"}},
                    {"name": "Waiting", "type_name": "String"},
                ],
                "transitions": [{"name": "Change"}],
                "edges": [
                    {"place": "Light", "transition": "Change", "direction": "in", "kind": "take"},
                    {"place": "Light", "transition": "Change", "direction": "out"},
                ],
            },
            "marking": {"places": {
                "Light": {"count": 1, "tokens": [{"id": "1", "label": "\"red\"", "color": "#ff6347"}]},
                "Waiting": {"count": 1, "tokens": [{"id": "2", "label": "\"Car 1\"", "color": "#ff6347"}]},
            }},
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
            json!({"place": "Light", "id": "3", "label": "\"green\"", "color": "#32cd32",
                   "marking_version": 4, "running": false}),
        );
        assert_eq!(fill(&mut app, light).0, idle, "two tokens");
        // One again, green.
        notify(
            &mut app,
            "removed",
            json!({"place": "Light", "id": "1", "marking_version": 5, "running": false}),
        );
        assert_eq!(fill(&mut app, light).1, Some(tint(0x32, 0xcd, 0x32)));
        // None: the theme's fill.
        notify(
            &mut app,
            "removed",
            json!({"place": "Light", "id": "3", "marking_version": 6, "running": false}),
        );
        assert_eq!(fill(&mut app, light).0, idle, "empty");
        // One without a colour: the theme's fill.
        notify(
            &mut app,
            "added",
            json!({"place": "Light", "id": "4", "label": "\"off\"",
                   "marking_version": 7, "running": false}),
        );
        assert_eq!(fill(&mut app, light).0, idle, "a token without a colour");
        // Red again, the material it had: one per colour.
        notify(
            &mut app,
            "removed",
            json!({"place": "Light", "id": "4", "marking_version": 8, "running": false}),
        );
        notify(
            &mut app,
            "added",
            json!({"place": "Light", "id": "5", "label": "\"red\"", "color": "#ff6347",
                   "marking_version": 9, "running": false}),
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
        use petritype::{NetBuilder, TakeEdge, TransitionId};

        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::{Executor, Pace, RunMode};
        use crate::thumbnail::{Activities, ThumbnailPlugin, cell_palette};
        use crate::view::ViewIndex;

        // `Loop` passes a token round `Ring` for ever, which keeps Activate
        // running; `Once` fires once; `Never` waits on an empty `Dry`.
        let mut b = NetBuilder::new();
        let ring = b.place::<u32>("Ring");
        let source = b.place::<u32>("Source");
        let dry = b.place::<u32>("Dry");
        let sink = b.place::<u32>("Sink");
        b.seed(ring, [1]);
        b.seed(source, [1]);
        let looping = b
            .transition("Loop", (TakeEdge(ring),), (ring,), |n: u32| (n,))
            .id();
        let once = b
            .transition("Once", (TakeEdge(source),), (sink,), |n: u32| (n,))
            .id();
        let never = b
            .transition("Never", (TakeEdge(dry),), (sink,), |n: u32| (n,))
            .id();
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins((MirrorPlugin, ThumbnailPlugin))
            .insert_resource(NetRes(b.build().expect("the net builds")))
            .insert_resource(Executor::Inline)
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
    }

    // ----- the drawing following the history -------------------------------------

    /// `A -> Move -> B -> Pass -> C`, `seed` tokens in `A`.
    fn chain(seed: u32) -> petritype::Net {
        use petritype::{NetBuilder, TakeEdge};
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let b_place = b.place::<u32>("B");
        let c = b.place::<u32>("C");
        b.seed(a, 1..=seed);
        b.transition("Move", (TakeEdge(a),), (b_place,), |n: u32| (n,));
        b.transition("Pass", (TakeEdge(b_place),), (c,), |n: u32| (n,));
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
        app.insert_resource(Executor::Inline)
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
            .step()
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
        // The entry shown is Move's firing: its places in the input and the
        // output colour, as live; every other place from the fold.
        let lit = [palette.place_input, palette.place_output];
        assert_eq!(&places[..2], &lit, "A taken from, B put into");
        let index = app.world().resource::<ViewIndex>();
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
        // Two firings in one piece, then a staged one under Repeat Step.
        for _ in 0..2 {
            app.world_mut()
                .resource_mut::<NetRes>()
                .0
                .step()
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
        app.world_mut().resource_mut::<History>().seek(first);
        app.update();
        // After Move's first firing: one token in A and one in B, and
        // Move at full brightness; Pass, fireable now, at rest in the idle
        // grey, since the fold does not know what can fire.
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
        assert_eq!(
            live_pass,
            TransitionState::Fireable,
            "live, Pass could fire"
        );

        // One on: the second firing at its brightest, and the first a dwell
        // dimmer unless it is the same transition.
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

        // A staged firing: in flight in the fold at its launch, it takes the
        // running colour.
        app.world_mut().resource_mut::<History>().toggle();
        *app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatStep;
        let fired = app.world().resource::<NetRes>().0.fired_count();
        for _ in 0..40 {
            app.update();
            if app.world().resource::<NetRes>().0.fired_count() > fired {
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
                .find(|&k| {
                    matches!(
                        events.get(k).map(|logged| &logged.entry),
                        Some(petritype_activity::Entry::Launched { .. })
                    )
                })
                .expect("a launch")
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
                    .step()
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
            assert_eq!(last, first + 1, "{theme:?}: two firings in one piece");
            let fold_colour = |app: &mut App, place: u32| {
                let mut history = app.world_mut().resource_mut::<History>();
                let fold = history.fold().expect("a fold").clone();
                Drawing::History(&fold).place_colour(PlaceId::new(place), &colours)
            };

            // Move's entry: A taken from, B put into, C from the fold; and
            // so it stays while the history stands still.
            app.world_mut().resource_mut::<History>().seek(first);
            app.update();
            let c = fold_colour(&mut app, 2);
            assert_eq!(place_fills(&mut app), [input, output, c], "{theme:?}");
            for _ in 0..30 {
                app.update();
            }
            let c = fold_colour(&mut app, 2);
            assert_eq!(
                place_fills(&mut app),
                [input, output, c],
                "{theme:?}: no fade while it stands"
            );
            assert_eq!(thumbnail_pixels(&app), fold_pixels(&mut app, theme));

            // A step on: Pass's places take the colours, and A's are gone.
            app.world_mut().resource_mut::<History>().step_forward();
            app.update();
            let a = fold_colour(&mut app, 0);
            assert_eq!(place_fills(&mut app), [a, input, output], "{theme:?}");
            assert_ne!(a, input);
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
        use petritype::NetBuilder;
        use petritype::style::{PlaceStyle, Rgb, Style};

        use crate::mirror::NetRes;
        use crate::thumbnail::History;

        // A lamp filled by its one token's colour, which `Change` takes and
        // puts back.
        let mut b = NetBuilder::new();
        let lamp = b.place::<String>("Lamp");
        b.seed(lamp, ["red".to_string()]);
        b.style(lamp, |_: &String| {
            Style::default().with_colour(Rgb(0xff, 0x63, 0x47))
        });
        b.place_style(lamp, PlaceStyle::fill_token());
        b.transition(
            "Change",
            (petritype::TakeEdge(lamp),),
            (lamp,),
            |c: String| (c,),
        );
        let mut app = drawn_app(b.build().expect("the lamp builds"));
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .step()
            .expect("it fires");
        app.update();
        {
            let mut history = app.world_mut().resource_mut::<History>();
            history.toggle();
        }
        app.update();
        // A live firing lights it as taken from and then as put into, the
        // last winning over its token's colour: so does the entry.
        let palette = Theme::default().palette();
        assert_eq!(place_fills(&mut app), [palette.place_output]);
    }

    // ----- the ring and the badge in a view -----------------------------------------

    /// A yard of five ships, each a net holding two tokens in its `Cargo`,
    /// and a `Gate` with one plain token, which `Leave` takes to `Road`.
    fn yard_of_five() -> petritype::Net {
        use petritype::{Net, NetBuilder, TakeEdge};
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
        b.transition("Leave", (TakeEdge(gate),), (road,), |n: u32| (n,));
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
            .insert_resource(Executor::Inline)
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
            .step()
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
}
