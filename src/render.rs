//! The drawing half: meshes, sprites, text and gizmos hung on the view
//! entities the mirror spawned, and a camera that frames them.
//!
//! Everything here needs `DefaultPlugins`. Places are filled circles with an
//! outline, transitions are boxes coloured by [`TransitionState`], tokens are
//! small circles packed inside their place (one that holds nets carries a
//! badge at its corner with the number of tokens inside; one the token
//! filter hides is not drawn, and its place's count reads `matching /
//! count`), and edges are gizmo arrows — straight for forward edges, curved
//! for the back-edges the layout set aside, dashed for a keyed edge, which
//! takes or mutates the oldest token its filter accepts. Every colour comes
//! from the [`Theme`]'s palette.
//!
//! Edges are drawn under the nodes and their labels. Bevy draws 2D gizmos
//! after everything else a camera draws, so the edges are [`EdgeGizmos`] on
//! their own render layer, [`EDGE_LAYER`], seen only by an [`EdgeCamera`]:
//! a child of the view's camera that renders just before it, with the same
//! projection. The view's camera then draws on top without clearing, and
//! the node fills and labels are slightly see-through, so an edge passing
//! under a node still shows faintly. The camera is
//! framed, panned and zoomed by [`CameraPlugin`], and the inspector panel
//! is [`InspectorPlugin`].

use std::collections::HashMap;

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraUpdateSystems, ClearColorConfig, RenderTarget};
use bevy::prelude::*;
use bevy::sprite::Anchor;

use crate::camera::CameraPlugin;
use crate::controls;
use crate::filter::{HiddenTokens, count_label};
use crate::filter_bar::FilterBarPlugin;
use crate::inspector::InspectorPlugin;
use crate::layout::{Direction, Layout, LayoutNode};
use crate::mirror::MirrorSystems;
use crate::pane::OuterFlash;
use crate::pane_render::{PANE_EDGE_LAYER, PaneCamera, PaneRenderPlugin};
use crate::reader::NetReader;
use crate::route::{self, Shape};
use crate::theme::{Paint, Palette, Theme, ThemePlugin};
use crate::view::{
    ClusterView, Departing, EdgeView, EdgeViewKind, FilteredOut, GhostView, InPane, PlaceState,
    PlaceView, TokenColour, TokenOverflow, TokenView, TransitionState, TransitionView, Tween,
};

/// How long an arrowhead is.
const TIP_LENGTH: f32 = 10.0;
/// How much of a place's fill alpha its ghosts keep.
const GHOST_FILL: f32 = 0.45;
/// How much of an edge's alpha an edge between clusters keeps.
const CROSS_CLUSTER_ALPHA: f32 = 0.45;
/// How many dashes a ghost's outline is drawn with.
const GHOST_DASHES: usize = 10;
/// How long one dash of a keyed edge is, and the gap after it, in world
/// units.
const DASH: f32 = 7.0;
/// How much larger than a token its badge's disc is. The transit city
/// fits a 1280 by 720 window at about 1.6 world units a pixel, so the
/// default disc is about 11 pixels across and its digits about 8 pixels
/// tall, as large as the transitions' names.
const BADGE_GROWTH: f32 = 3.0;
/// The badge's font size, in world units, for one or two digits.
const BADGE_FONT: f32 = 13.0;
/// The badge's font size for three characters (`99+`), which then still
/// fit the disc.
const BADGE_FONT_SMALL: f32 = 9.5;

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
    token_mesh: Handle<Mesh>,
    ghost_mesh: Handle<Mesh>,
    ghost_idle: Handle<ColorMaterial>,
    ghost_input: Handle<ColorMaterial>,
    ghost_output: Handle<ColorMaterial>,
    place_idle: Handle<ColorMaterial>,
    place_input: Handle<ColorMaterial>,
    place_output: Handle<ColorMaterial>,
    token: Handle<ColorMaterial>,
    badge_mesh: Handle<Mesh>,
    badge_ring_mesh: Handle<Mesh>,
    badge: Handle<ColorMaterial>,
    badge_ring: Handle<ColorMaterial>,
    /// The ring behind a coloured token, in the theme's token colour.
    token_ring_mesh: Handle<Mesh>,
    /// One material per token colour met, by its sRGB bytes: shared by
    /// every token of that colour, and never repainted by the theme.
    token_fills: HashMap<[u8; 4], Handle<ColorMaterial>>,
}

impl ViewAssets {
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

/// The badge on a token that holds nets: a disc at its corner, a child of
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
        app.add_plugins((InspectorPlugin, FilterBarPlugin, PaneRenderPlugin));
        app.init_gizmo_group::<EdgeGizmos>();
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
                    attach_cluster_visuals,
                    attach_ghost_visuals,
                    restyle_places,
                    restyle_ghosts,
                    restyle_transitions,
                    recolour_materials,
                    // After the mesh, whose `Visibility` comes with it, so a
                    // token is judged in the frame it is first drawn.
                    token_visibility.after(attach_token_visuals),
                    update_place_counts,
                    // After the token's mesh, so the badge is drawn with it.
                    badge_tokens.after(attach_token_visuals),
                    draw_edges,
                    draw_outer_flashes,
                )
                    .after(MirrorSystems::Refresh),
            );
        controls::build(app);
    }
}

/// Creates the shared assets, and the camera if nothing else has.
fn setup_render(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    layout: Res<Layout>,
    theme: Res<Theme>,
    cameras: Query<(), With<Camera2d>>,
    mut gizmo_store: ResMut<GizmoConfigStore>,
) {
    let (edge_gizmos, _) = gizmo_store.config_mut::<EdgeGizmos>();
    edge_gizmos.render_layers = RenderLayers::layer(EDGE_LAYER);
    let palette = theme.palette();
    commands.insert_resource(ViewAssets {
        place_mesh: meshes.add(Circle::new(layout.place_radius)),
        token_mesh: meshes.add(Circle::new(layout.token_radius)),
        ghost_mesh: meshes.add(Circle::new(layout.ghost_radius)),
        ghost_idle: materials.add(ColorMaterial::from_color(ghost_fill(palette.place_fill))),
        ghost_input: materials.add(ColorMaterial::from_color(ghost_fill(palette.place_input))),
        ghost_output: materials.add(ColorMaterial::from_color(ghost_fill(palette.place_output))),
        place_idle: materials.add(ColorMaterial::from_color(palette.place_fill)),
        place_input: materials.add(ColorMaterial::from_color(palette.place_input)),
        place_output: materials.add(ColorMaterial::from_color(palette.place_output)),
        token: materials.add(ColorMaterial::from_color(palette.token)),
        badge_mesh: meshes.add(Circle::new(badge_radius(&layout))),
        badge_ring_mesh: meshes.add(Circle::new(badge_radius(&layout) + 1.0)),
        badge: materials.add(ColorMaterial::from_color(palette.badge())),
        badge_ring: materials.add(ColorMaterial::from_color(palette.badge_text())),
        token_ring_mesh: meshes.add(Circle::new(layout.token_radius + OUTLINE_WIDTH)),
        token_fills: HashMap::new(),
    });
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
/// below in a left-right one.
#[allow(clippy::type_complexity)]
fn attach_place_visuals(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    net: NetReader,
    layout: Res<Layout>,
    theme: Res<Theme>,
    places: Query<(Entity, &PlaceView), (Added<PlaceView>, Without<InPane>)>,
) {
    let net = net.view();
    let label = theme.palette().label;
    for (entity, view) in &places {
        let name = net.place(view.id).map(|info| info.name).unwrap_or_default();
        let name = layout
            .display_name(LayoutNode::Place(view.id), &name)
            .to_owned();
        let count = count_label(&HiddenTokens::default(), &net, view.id);
        place_visuals(
            &mut commands,
            &assets,
            &layout,
            label,
            entity,
            view,
            name,
            count,
        );
    }
}

/// A place's circle, its name and its count text, on `entity`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn place_visuals(
    commands: &mut Commands,
    assets: &ViewAssets,
    layout: &Layout,
    label: Color,
    entity: Entity,
    view: &PlaceView,
    name: String,
    count: String,
) {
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
    layout: Res<Layout>,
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

/// Swaps a ghost's material when the highlight it mirrors changes.
fn restyle_ghosts(
    assets: Res<ViewAssets>,
    mut ghosts: Query<(&GhostView, &mut MeshMaterial2d<ColorMaterial>), Changed<GhostView>>,
) {
    for (view, mut material) in &mut ghosts {
        let wanted = assets.ghost_material(view.state);
        if material.0 != wanted {
            material.0 = wanted;
        }
    }
}

/// A cluster's title, at the top-left corner of its frame.
fn attach_cluster_visuals(
    mut commands: Commands,
    theme: Res<Theme>,
    clusters: Query<(Entity, &ClusterView), Added<ClusterView>>,
) {
    let colour = theme.palette().cluster_title;
    for (entity, view) in &clusters {
        if view.name.is_empty() {
            continue;
        }
        commands.entity(entity).insert((
            Text2d::new(view.name.clone()),
            TextFont::from_font_size(18.0),
            TextColor(colour),
            Paint::ClusterTitle,
            Anchor::TOP_LEFT,
            // Inside the frame, off its corner.
            Visibility::Inherited,
        ));
    }
}

/// A box with the transition's name on it.
#[allow(clippy::type_complexity)]
fn attach_transition_visuals(
    mut commands: Commands,
    net: NetReader,
    layout: Res<Layout>,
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
        let name = layout
            .display_name(LayoutNode::Transition(view.id), &name)
            .to_owned();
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
        layout.transition_size,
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

/// A small circle, for every token entity that has none yet — including a
/// token that was produced and consumed within one frame, which never had a
/// `TokenView` long enough to be seen as added. A token with a
/// [`TokenColour`] is filled with it and ringed in the theme's token colour.
#[allow(clippy::type_complexity)]
fn attach_token_visuals(
    mut commands: Commands,
    mut assets: ResMut<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    tokens: Query<
        (Entity, Option<&TokenColour>),
        (Or<(With<TokenView>, With<Departing>)>, Without<Mesh2d>),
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
        Mesh2d(assets.token_ring_mesh.clone()),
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

/// Swaps a place's material when its highlight changes.
fn restyle_places(
    assets: Res<ViewAssets>,
    mut places: Query<(&PlaceView, &mut MeshMaterial2d<ColorMaterial>), Changed<PlaceView>>,
) {
    for (view, mut material) in &mut places {
        let wanted = assets.place_material(view.state);
        if material.0 != wanted {
            material.0 = wanted;
        }
    }
}

/// Recolours a transition whose state changed, or every one when the theme
/// did.
fn restyle_transitions(
    theme: Res<Theme>,
    mut transitions: Query<(Ref<TransitionView>, &mut Sprite)>,
) {
    let palette = theme.palette();
    for (view, mut sprite) in &mut transitions {
        if !view.is_changed() && !theme.is_changed() {
            continue;
        }
        let colour = transition_colour(&palette, view.state);
        if sprite.color != colour {
            sprite.color = colour;
        }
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
        (&assets.badge, palette.badge()),
        (&assets.badge_ring, palette.badge_text()),
    ] {
        if let Some(mut material) = materials.get_mut(handle) {
            material.color = colour;
        }
    }
}

/// How big a token's badge is: a little larger than the token, so its count
/// reads at the fitted zoom.
fn badge_radius(layout: &Layout) -> f32 {
    layout.token_radius + BADGE_GROWTH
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

/// Gives a token that holds nets its badge, keeps the count on it, and
/// takes it off a token that no longer holds any: a disc in the palette's
/// badge colour, ringed in the badge text's colour so it stands off the
/// token and the place, at the token's top-right, with the number of tokens
/// its nets hold (DESIGN §3.5).
#[allow(clippy::type_complexity)]
fn badge_tokens(
    mut commands: Commands,
    assets: Res<ViewAssets>,
    layout: Res<Layout>,
    theme: Res<Theme>,
    tokens: Query<(Entity, &TokenView, Option<&Children>), Changed<TokenView>>,
    badges: Query<&Children, With<TokenBadge>>,
    mut texts: Query<(&mut Text2d, &mut TextFont, &mut TextColor), With<BadgeText>>,
) {
    let colour = theme.palette().badge_text();
    if theme.is_changed() {
        for (_, _, mut text_colour) in &mut texts {
            text_colour.0 = colour;
        }
    }
    for (entity, view, children) in &tokens {
        let badge = children
            .into_iter()
            .flatten()
            .copied()
            .find(|child| badges.contains(*child));
        match (view.inner_count, badge) {
            (None, None) => {}
            (None, Some(badge)) => commands.entity(badge).despawn(),
            (Some(count), Some(badge)) => {
                let wanted = badge_text(count);
                let child = badges
                    .get(badge)
                    .into_iter()
                    .flatten()
                    .copied()
                    .find(|child| texts.contains(*child));
                if let Some((mut text, mut font, _)) = child.and_then(|c| texts.get_mut(c).ok())
                    && text.0 != wanted
                {
                    font.font_size = bevy::text::FontSize::Px(badge_font(&wanted));
                    text.0 = wanted;
                }
            }
            (Some(count), None) => {
                // Over the token's top-right, leaving most of it in sight.
                let corner = Vec2::splat(layout.token_radius);
                let text = badge_text(count);
                // Above the token, which is at `TOKEN_Z`, and above its
                // neighbours in the place.
                commands
                    .spawn((
                        TokenBadge,
                        Mesh2d(assets.badge_mesh.clone()),
                        MeshMaterial2d(assets.badge.clone()),
                        Transform::from_translation(corner.extend(0.5)),
                        Visibility::Inherited,
                        ChildOf(entity),
                        Name::new("token badge"),
                    ))
                    .with_children(|badge| {
                        badge.spawn((
                            Mesh2d(assets.badge_ring_mesh.clone()),
                            MeshMaterial2d(assets.badge_ring.clone()),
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
    }
}

/// Hides the tokens a full place has no room to draw, the ones the token
/// filter hides (on their way out too), and a token whose tween is still
/// waiting: drawn, it would sit on its transition before the tokens it came
/// from had arrived (DESIGN §4.4).
#[allow(clippy::type_complexity)]
fn token_visibility(
    mut tokens: Query<
        (
            &mut Visibility,
            Has<TokenOverflow>,
            Has<FilteredOut>,
            Option<&Tween>,
        ),
        Or<(With<TokenView>, With<Departing>)>,
    >,
) {
    for (mut visibility, overflow, filtered, tween) in &mut tokens {
        let hidden = overflow || filtered || tween.is_some_and(Tween::is_waiting);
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
/// that match over all of them (DESIGN §3.6).
fn update_place_counts(
    net: NetReader,
    hidden: Res<HiddenTokens>,
    places: Query<&PlaceView, Without<InPane>>,
    mut texts: Query<(&ChildOf, &mut Text2d), With<PlaceCountText>>,
) {
    let net = net.view();
    for (parent, mut text) in &mut texts {
        let Ok(view) = places.get(parent.parent()) else {
            continue;
        };
        let count = count_label(&hidden, &net, view.id);
        if text.0 != count {
            text.0 = count;
        }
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
    layout: Res<Layout>,
    theme: Res<Theme>,
    edges: Query<&EdgeView, Without<InPane>>,
    nodes: Query<(&Transform, Has<PlaceView>, Has<GhostView>)>,
    places: Query<&GlobalTransform, (With<PlaceView>, Without<InPane>)>,
    ghosts: Query<&GlobalTransform, (With<GhostView>, Without<InPane>)>,
) {
    draw_net(
        &mut gizmos,
        &mut edge_gizmos,
        &layout,
        &theme.palette(),
        edges.iter(),
        &nodes,
        places.iter().map(|at| at.translation().truncate()),
        ghosts.iter().map(|at| at.translation().truncate()),
        Vec2::ZERO,
    );
}

/// Draws one drawing's cluster frames, place and ghost outlines (with
/// `outlines`) and edges (with `edges_with`), its layout's positions
/// shifted by `origin`: the canvas's at the world's origin, a pane's at
/// its own.
///
/// Each edge is drawn through the points [`route::arrow`] gives for its
/// two nodes, read from their own translations, which are their layout
/// positions: the points a token travelling the edge moves through, so the
/// two cannot disagree (DESIGN §3.8).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn draw_net<'a, A: GizmoConfigGroup, B: GizmoConfigGroup>(
    outlines: &mut Gizmos<A>,
    edges_with: &mut Gizmos<B>,
    layout: &Layout,
    palette: &Palette,
    edges: impl Iterator<Item = &'a EdgeView>,
    nodes: &Query<(&Transform, Has<PlaceView>, Has<GhostView>)>,
    places: impl Iterator<Item = Vec2>,
    ghosts: impl Iterator<Item = Vec2>,
    origin: Vec2,
) {
    for name in layout.cluster_names() {
        if let Some(bounds) = layout.cluster_bounds(name) {
            edges_with
                .rounded_rect_2d(
                    Isometry2d::from_translation(origin + bounds.center()),
                    bounds.size(),
                    palette.cluster_frame,
                )
                .corner_radius(14.0);
        }
    }
    for place in places {
        outlines
            .circle_2d(place, layout.place_radius, palette.place_outline)
            .resolution(64);
    }
    // A ghost's outline is dashed, and thinner than a place's.
    let outline = palette.place_outline.with_alpha(0.7);
    for centre in ghosts {
        let step = std::f32::consts::TAU / GHOST_DASHES as f32;
        for k in 0..GHOST_DASHES {
            let from = k as f32 * step;
            let points = (0..=3).map(|i| {
                let angle = from + step * 0.6 * i as f32 / 3.0;
                centre + Vec2::from_angle(angle) * layout.ghost_radius
            });
            outlines.linestrip_2d(points, outline);
        }
    }
    for edge in edges {
        let Some(points) = drawn_arrow(layout, edge, nodes) else {
            continue;
        };
        let colour = match edge.kind {
            EdgeViewKind::Input(kind) if !kind.consumes() => palette.edge_read,
            _ => palette.edge,
        };
        let colour = if edge.cross_cluster {
            colour.with_alpha(colour.alpha() * CROSS_CLUSTER_ALPHA)
        } else {
            colour
        };
        let points: Vec<Vec2> = points.into_iter().map(|point| origin + point).collect();
        // A keyed edge takes or mutates the oldest token its filter
        // accepts: dashed, with its arrowhead.
        let keyed = matches!(edge.kind, EdgeViewKind::Input(kind) if kind.is_keyed());
        if let [start, end] = points[..] {
            if keyed {
                dashes(edges_with, &points, colour);
                let tip = end - (end - start).normalize_or_zero() * TIP_LENGTH;
                edges_with
                    .arrow_2d(tip, end, colour)
                    .with_tip_length(TIP_LENGTH);
            } else {
                edges_with
                    .arrow_2d(start, end, colour)
                    .with_tip_length(TIP_LENGTH);
            }
            continue;
        }
        // A back-edge's curve, then its arrowhead on the last segment.
        let Some((&end, curve)) = points.split_last() else {
            continue;
        };
        let Some(&last) = curve.last() else {
            continue;
        };
        if keyed {
            dashes(edges_with, curve, colour);
        } else {
            edges_with.linestrip_2d(curve.iter().copied(), colour);
        }
        edges_with
            .arrow_2d(last, end, colour)
            .with_tip_length(TIP_LENGTH);
    }
}

/// The points an edge is drawn through, in its drawing's own coordinates
/// (a pane's relative to its root): [`route::arrow`] between its two nodes,
/// from their own translations, which are their layout positions. `None`
/// for an edge whose nodes are gone.
pub(crate) fn drawn_arrow(
    layout: &Layout,
    edge: &EdgeView,
    nodes: &Query<(&Transform, Has<PlaceView>, Has<GhostView>)>,
) -> Option<Vec<Vec2>> {
    let shape_of = |is_place: bool, is_ghost: bool| {
        if is_ghost {
            Shape::Circle(layout.ghost_radius)
        } else if is_place {
            Shape::Circle(layout.place_radius)
        } else {
            Shape::Box
        }
    };
    let (from, from_place, from_ghost) = nodes.get(edge.from).ok()?;
    let (to, to_place, to_ghost) = nodes.get(edge.to).ok()?;
    Some(route::arrow(
        layout,
        from.translation.truncate(),
        shape_of(from_place, from_ghost),
        to.translation.truncate(),
        shape_of(to_place, to_ghost),
        edge.back,
    ))
}

/// A ring in the theme's firing colour around every place of the canvas an
/// outer firing just touched, inside the inner net the canvas shows
/// (DESIGN §3.5).
fn draw_outer_flashes(
    mut gizmos: Gizmos,
    layout: Res<Layout>,
    theme: Res<Theme>,
    places: Query<&GlobalTransform, (With<OuterFlash>, Without<InPane>)>,
) {
    let colour = theme.palette().firing();
    for at in &places {
        outer_ring(&mut gizmos, &layout, at.translation().truncate(), colour);
    }
}

/// The ring an outer touch puts around a place.
pub(crate) fn outer_ring<G: GizmoConfigGroup>(
    gizmos: &mut Gizmos<G>,
    layout: &Layout,
    centre: Vec2,
    colour: Color,
) {
    for k in 0..2 {
        gizmos
            .circle_2d(centre, layout.place_radius + 9.0 + k as f32, colour)
            .resolution(64);
    }
}

/// Draws the polyline through `points` dashed: [`DASH`] on, [`DASH`] off,
/// carried across its corners.
fn dashes<G: GizmoConfigGroup>(gizmos: &mut Gizmos<G>, points: &[Vec2], colour: Color) {
    // How far into the current dash or gap the pen is, and whether it is
    // drawing.
    let mut into = 0.0;
    let mut on = true;
    for pair in points.windows(2) {
        let (mut from, to) = (pair[0], pair[1]);
        let mut left = from.distance(to);
        let direction = (to - from).normalize_or_zero();
        while left > 0.0 {
            let step = (DASH - into).min(left);
            let next = from + direction * step;
            if on {
                gizmos.line_2d(from, next, colour);
            }
            into += step;
            left -= step;
            from = next;
            if into >= DASH {
                into = 0.0;
                on = !on;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::ecs::system::RunSystemOnce;
    use petritype::{PlaceId, TokenId};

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
    fn a_token_that_holds_nets_gets_a_badge_that_follows_its_count() {
        let mut world = World::new();
        world.init_resource::<Theme>();
        world.insert_resource(Layout::default());
        world.insert_resource(ViewAssets {
            place_mesh: Handle::default(),
            token_mesh: Handle::default(),
            ghost_mesh: Handle::default(),
            ghost_idle: Handle::default(),
            ghost_input: Handle::default(),
            ghost_output: Handle::default(),
            place_idle: Handle::default(),
            place_input: Handle::default(),
            place_output: Handle::default(),
            token: Handle::default(),
            badge_mesh: Handle::default(),
            badge_ring_mesh: Handle::default(),
            badge: Handle::default(),
            badge_ring: Handle::default(),
            token_ring_mesh: Handle::default(),
            token_fills: HashMap::new(),
        });
        let plain = token(&mut world, None, false);
        let bus = token(&mut world, None, false);
        world.get_mut::<TokenView>(bus).unwrap().inner_count = Some(3);
        world.run_system_once(badge_tokens).unwrap();
        assert_eq!(badge_on(&mut world, plain), None);
        assert_eq!(badge_on(&mut world, bus).as_deref(), Some("3"));

        world.get_mut::<TokenView>(bus).unwrap().inner_count = Some(140);
        world.run_system_once(badge_tokens).unwrap();
        assert_eq!(badge_on(&mut world, bus).as_deref(), Some("99+"));

        world.get_mut::<TokenView>(bus).unwrap().inner_count = None;
        world.run_system_once(badge_tokens).unwrap();
        assert_eq!(badge_on(&mut world, bus), None, "no nets, no badge");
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
            place_mesh: Handle::default(),
            token_mesh: Handle::default(),
            ghost_mesh: Handle::default(),
            ghost_idle: Handle::default(),
            ghost_input: Handle::default(),
            ghost_output: Handle::default(),
            place_idle: Handle::default(),
            place_input: Handle::default(),
            place_output: Handle::default(),
            token: token_material.clone(),
            badge_mesh: Handle::default(),
            badge_ring_mesh: Handle::default(),
            badge: Handle::default(),
            badge_ring: Handle::default(),
            token_ring_mesh: Handle::default(),
            token_fills: HashMap::new(),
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
}
