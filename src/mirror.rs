//! The headless half: the net as a resource, the run modes, and the event
//! mirror that keeps the view entities equal to the net and animates tokens
//! between places.
//!
//! Nothing here touches a window, a mesh or a font, so [`MirrorPlugin`] runs
//! under `MinimalPlugins` and every rule it enforces is testable without one.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use bevy::prelude::*;
use petritype::{EdgeInfo, Event as NetEvent, Net, PlaceId, TokenId, TransitionId};
use petritype_layout::{Clustering, GhostSide, Layout, LayoutNode};

use crate::convert::ToBevy;
use crate::filter;
use crate::inner_views;
use crate::local_views::{self, LocalViews};
use crate::pane;
use crate::reader::{self, Epoch, NetEvents, NetReader, NetView};
use crate::remote::{self, RemoteNet};
use crate::reset::{self, ResetNet};
use crate::route;
use crate::run::{
    self, Completions, Executor, Generation, Pace, RunMode, StepPhase, Stepper, ViewMode,
};
use crate::selection;
use crate::view::{
    ClusterView, Departing, EdgeView, EdgeViewKind, FilteredOut, Flash, GhostView, InPane,
    PlaceFlash, PlaceState, PlaceView, TokenColour, TokenOverflow, TokenView, TransitionState,
    TransitionView, Tween, ViaGhost, ViewFilter, ViewIndex,
};

/// The z a place or transition is drawn at.
pub(crate) const NODE_Z: f32 = 0.0;
/// The z a token is drawn at: in front of the place holding it and of the
/// transition absorbing it.
pub(crate) const TOKEN_Z: f32 = 2.0;
/// The z an edge entity sits at: behind everything else.
pub(crate) const EDGE_Z: f32 = -1.0;
/// The z a cluster's title is drawn at: behind the nodes.
pub(crate) const CLUSTER_Z: f32 = -0.5;

/// The net itself, as a Bevy resource: the in-process source.
///
/// A newtype because [`Net`] lives in another crate and `Resource` in a
/// third; insert one before the app runs and the mirror does the rest:
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use petritype::NetBuilder;
/// # use petritype_bevy::{NetRes, PetritypePlugin};
/// # let net = NetBuilder::new().build().unwrap();
/// App::new()
///     .add_plugins((DefaultPlugins, PetritypePlugin))
///     .insert_resource(NetRes(net))
///     .run();
/// ```
///
/// Systems that only look at the net read it through
/// [`NetReader`](crate::NetReader), which answers from whichever source is
/// present. The view never writes to the net except through the net's own
/// API, and holding `ResMut<NetRes>` is what makes a system the single
/// writer for that frame.
#[derive(Resource, Debug)]
pub struct NetRes(
    /// The net being mirrored.
    pub Net,
);

/// The [`Layout`] the view is drawn with, as a Bevy resource.
///
/// A newtype for the same reason as [`NetRes`]: [`Layout`] lives in
/// petritype-layout and `Resource` in Bevy. The mirror starts from the
/// default; insert one with the layout's configuration set before the app
/// runs, and the mirror computes the positions with it whenever it builds
/// the view:
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use petritype::NetBuilder;
/// # use petritype_bevy::{Clustering, Layout, LayoutRes, NetRes, PetritypePlugin};
/// # let net = NetBuilder::new().build().unwrap();
/// App::new()
///     .add_plugins((DefaultPlugins, PetritypePlugin))
///     .insert_resource(NetRes(net))
///     .insert_resource(LayoutRes(
///         Layout::default().with_clustering(Clustering::NamePrefix('/')),
///     ))
///     .run();
/// ```
///
/// It derefs to the [`Layout`], so a system reads positions straight off a
/// `Res<LayoutRes>`, and converts them with [`ToBevy`](crate::ToBevy).
#[derive(Resource, Debug, Clone, PartialEq, Default, Deref, DerefMut)]
pub struct LayoutRes(
    /// The layout: its configuration, and what it last computed.
    pub Layout,
);

/// The places whose token stacks changed this frame and must be laid out
/// again.
#[derive(Resource, Debug, Default)]
pub(crate) struct DirtyPlaces(pub(crate) HashSet<PlaceId>);

/// The token entities whose label, or inner count, the net has changed
/// under them: a mutation, which may have changed their keys too.
#[derive(Component, Debug)]
pub(crate) struct StaleLabel;

/// A token entity that appeared from outside the net (seeded, `put`, ...)
/// and has no position yet, or one the token filter shows again: it snaps
/// into its slot instead of travelling.
#[derive(Component, Debug)]
pub(crate) struct Unplaced;

/// A token entity produced by a remote firing whose inputs are still
/// travelling to it: its first move waits this long, so that the firing
/// plays as in, then out (DESIGN §4.4).
#[derive(Component, Debug)]
pub(crate) struct Held(Duration);

/// A token entity that has just come out of a transition, with the route it
/// takes from there along the drawn arrow ([`route::route_out`]): its first
/// move follows it, on to its slot once the layout pass knows the slot
/// (DESIGN §3.8).
#[derive(Component, Debug)]
pub(crate) struct Inbound(Vec<Vec2>);

/// One drained [`petritype::Event`], re-emitted so that other systems can
/// react to the same change the mirror did.
///
/// Read it with `MessageReader<PetritypeEvent>` in a system ordered after
/// [`MirrorSystems::Mirror`]. (Bevy 0.19 calls a buffered event a *message*;
/// `Event` is the observer-side trait.)
///
/// Under a [`ViewFilter`], an event may name a place, a transition or a token
/// the view does not show, and so [`ViewIndex`] has no entry for it: look
/// ids up with `get`, never by indexing or unwrapping. The same goes for the
/// events re-emitted when the view is rebuilt for a new filter: they were
/// not applied to the new view, and the tokens they name may be gone.
#[derive(Message, Debug, Clone)]
pub struct PetritypeEvent(
    /// The event, exactly as the net logged it.
    pub NetEvent,
);

/// The mirror's systems, in the order they run, so that other plugins can
/// order themselves against them.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MirrorSystems {
    /// Exchange lines with a remote net, reset the net if a [`ResetNet`]
    /// asks (rebuild a net in process, or send `reset` to a remote one),
    /// then spawn the view entities and lay them out, if the net is not the
    /// one the view was built from.
    Build,
    /// For a net in process, distribute finished bodies, then launch
    /// whatever the [`RunMode`] says; for a remote net, send `start`,
    /// `stop` or `step` as the mode says and follow the step's phases.
    Step,
    /// Drain the event log and apply it to the view.
    Mirror,
    /// Mark the tokens the [`TokenFilter`](crate::TokenFilter) hides and
    /// count them, refresh labels, move tokens, time out the flashes, work
    /// out how each transition is drawn, count firings for the inspector,
    /// and turn canvas clicks into a [`Selection`](crate::Selection).
    Refresh,
}

/// The net, the view entities, the run modes, and nothing that needs a
/// window.
///
/// Add this instead of [`PetritypePlugin`](crate::PetritypePlugin) to mirror
/// a net without drawing it: a test, a headless server, or a renderer of
/// your own.
#[derive(Debug, Default, Clone, Copy)]
pub struct MirrorPlugin;

impl Plugin for MirrorPlugin {
    fn build(&self, app: &mut App) {
        selection::build(app);
        filter::build(app);
        inner_views::build(app);
        app.init_resource::<RunMode>()
            .init_resource::<Pace>()
            .init_resource::<Executor>()
            .init_resource::<Stepper>()
            .init_resource::<Completions>()
            .init_resource::<Generation>()
            .init_resource::<ViewIndex>()
            .init_resource::<LayoutRes>()
            .init_resource::<ViewFilter>()
            .init_resource::<ViewMode>()
            .init_resource::<DirtyPlaces>()
            .init_resource::<LocalViews>()
            .add_message::<PetritypeEvent>()
            .add_message::<ResetNet>()
            .add_systems(
                Startup,
                (
                    reader::check_source,
                    remote::pump.run_if(resource_exists::<RemoteNet>),
                    build_view,
                )
                    .chain(),
            )
            .add_systems(
                Update,
                (
                    (
                        remote::pump.run_if(resource_exists::<RemoteNet>),
                        local_views::new_frame.run_if(resource_exists::<NetRes>),
                        // Before the canvas drains the events of the net it
                        // shows, which a pane may draw too.
                        (pane::build_panes, pane::mirror_panes)
                            .chain()
                            .run_if(resource_exists::<RemoteNet>),
                        reset::reset_net
                            .run_if(resource_exists::<NetRes>)
                            .run_if(run::interactive),
                        remote::drive::reset
                            .run_if(resource_exists::<RemoteNet>)
                            .run_if(run::interactive),
                        build_view,
                    )
                        .chain()
                        .in_set(MirrorSystems::Build),
                    (
                        run::collect_completions.run_if(resource_exists::<NetRes>),
                        (run::activate, run::step)
                            .chain()
                            .after(run::collect_completions)
                            .run_if(resource_exists::<NetRes>)
                            .run_if(run::interactive),
                        (remote::drive::activate, remote::drive::step)
                            .chain()
                            .run_if(resource_exists::<RemoteNet>)
                            .run_if(run::interactive),
                        run::discard_step_requests.run_if(run::read_only),
                    )
                        .in_set(MirrorSystems::Step),
                    (
                        // Again, for a canvas that changed net since: a
                        // descend or an ascend asked by the controls.
                        build_view,
                        mirror_events,
                        // A net in process logs as it is driven, and the
                        // canvas's drain routes its inner nets' events to
                        // their views: the panes follow it.
                        (local_views::follow, pane::build_panes, pane::mirror_panes)
                            .chain()
                            .run_if(resource_exists::<NetRes>),
                    )
                        .chain()
                        .in_set(MirrorSystems::Mirror),
                    (
                        filter::filter_tokens,
                        filter::count_hidden,
                        refresh_labels,
                        layout_tokens,
                        tick_tweens,
                        tick_flash,
                        tick_place_flash,
                        mirror_ghost_states,
                        derive_transition_states,
                        selection::track_firings,
                        selection::forget_stale_selection,
                        selection::forget_hidden_selection,
                        selection::refuse_filtered_selection,
                        selection::select_at,
                        remote::drive::fetch_selected_token.run_if(resource_exists::<RemoteNet>),
                        (filter::ask_distinct, filter::project)
                            .run_if(resource_exists::<RemoteNet>),
                        (
                            inner_views::select_in_panes,
                            inner_views::follow_selection,
                            inner_views::open_inner_windows,
                            inner_views::close_inner_windows,
                            pane::refresh_pane_labels,
                            pane::layout_pane_tokens,
                            pane::derive_pane_states,
                            pane::note_outer_touches,
                            (inner_views::fetch_panel_token, inner_views::peek_selected)
                                .chain()
                                .run_if(resource_exists::<RemoteNet>),
                        )
                            .chain(),
                        // Once more, for a double-click that descended: the
                        // canvas is the net it shows at the end of a frame.
                        build_view,
                    )
                        .chain()
                        .in_set(MirrorSystems::Refresh),
                )
                    .chain(),
            );
    }
}

/// Lays the net out, spawns one entity per place, transition, edge and
/// token, and records them in [`ViewIndex`].
///
/// A no-op unless the net's [`Epoch`], or the [`ViewFilter`], differs from
/// the one the view was built from, which is how it can sit in both `Startup` and `Update`.
/// A rebuild despawns everything first. The fresh view was read from the
/// state the pending events led to, so they are not applied: when the net is
/// a new one they are discarded, and when only the filter changed they are
/// re-emitted as [`PetritypeEvent`]s for whoever counts them.
#[allow(clippy::too_many_arguments)]
fn build_view(
    mut commands: Commands,
    mut net: NetEvents,
    mut index: ResMut<ViewIndex>,
    mut layout: ResMut<LayoutRes>,
    mut dirty: ResMut<DirtyPlaces>,
    departing: Query<Entity, (With<Departing>, Without<InPane>)>,
    filter: Res<ViewFilter>,
    mut out: MessageWriter<PetritypeEvent>,
) {
    let epoch = net.view().epoch();
    let same_net = index.epoch == Some(epoch);
    if same_net && index.filter == *filter {
        return;
    }
    // Drained first: for a net in process whose canvas shows an inner net,
    // draining is what reads that net's mirror again, and the view is built
    // from the state the pending events led to.
    let events = net.drain();
    let view = net.view();
    let epoch = view.epoch();

    for entity in index
        .places
        .values()
        .chain(index.transitions.values())
        .chain(index.tokens.values())
        .chain(index.edges.iter())
        .chain(index.clusters.iter())
        .chain(index.ghosts.values())
        .copied()
        .chain(departing.iter())
    {
        commands.entity(entity).despawn();
    }
    dirty.0.clear();
    *index = spawn_view(&mut commands, &view, &mut layout, &filter, None);

    index.epoch = Some(epoch);
    index.filter = filter.clone();
    // The view was read from the state these events produced, so replaying
    // them would double-count. For the same net they are still news to
    // whoever counts firings, so they are passed on without being applied.
    if same_net {
        for event in events {
            out.write(PetritypeEvent(event));
        }
    }
}

/// Lays out the part of `view` the `filter` shows and spawns one entity
/// per place, transition, edge, ghost, cluster and token, returning the
/// index of them (its epoch and filter left for the caller to set).
///
/// With a `root`, every entity is a child of it and carries [`InPane`]: a
/// pane's drawing of an inner view, which the canvas's systems leave
/// alone.
pub(crate) fn spawn_view(
    commands: &mut Commands,
    view: &NetView,
    layout: &mut Layout,
    filter: &ViewFilter,
    root: Option<Entity>,
) -> ViewIndex {
    let mut index = ViewIndex::default();
    let in_pane = |entity: &mut EntityCommands| {
        if let Some(root) = root {
            entity.insert((InPane(root), ChildOf(root)));
        }
    };
    let places: Vec<(PlaceId, String)> = view
        .places()
        .into_iter()
        .map(|info| (info.id, info.name))
        .collect();
    let transitions: Vec<(TransitionId, String)> = view
        .transitions()
        .into_iter()
        .map(|info| (info.id, info.name))
        .collect();
    let all_edges = view.edges();
    let (places, transitions, edges) =
        match shown(filter, layout, &places, &transitions, &all_edges) {
            Some(part) => {
                layout.compute_subgraph(
                    part.0.iter().cloned(),
                    part.1.iter().cloned(),
                    part.2.iter().cloned(),
                    all_edges.iter().cloned(),
                    filter.cluster_names().as_deref(),
                );
                part
            }
            None => {
                layout.compute_named(
                    places.iter().cloned(),
                    transitions.iter().cloned(),
                    all_edges.iter().cloned(),
                );
                (places, transitions, all_edges)
            }
        };

    for name in layout
        .cluster_names()
        .map(str::to_owned)
        .collect::<Vec<_>>()
    {
        let Some(bounds) = layout.cluster_bounds(&name) else {
            continue;
        };
        // Just inside the frame's top-left corner, where the title starts.
        let corner = Vec2::new(bounds.min.x + 12.0, bounds.max.y - 8.0);
        let mut entity = commands.spawn((
            Name::new(format!("cluster {name}")),
            Transform::from_translation(corner.extend(CLUSTER_Z)),
            ClusterView { name },
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.clusters.push(entity);
    }

    for (place, name) in &places {
        // A ghosted place of another cluster has no home node in a filtered
        // view: its ghosts stand for it.
        let Some(centre) = layout.position_of_place(*place).map(ToBevy::to_bevy) else {
            continue;
        };
        let mut entity = commands.spawn((
            PlaceView {
                id: *place,
                state: PlaceState::Idle,
            },
            Name::new(format!("place {name}")),
            Transform::from_translation(centre.extend(NODE_Z)),
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.places.insert(*place, entity);
        index.place_order.push(*place);

        for (k, token) in view.tokens(*place).into_iter().enumerate() {
            let label = view.label(*place, token).unwrap_or_default();
            let slot = layout.position_of_token(*place, k).map(ToBevy::to_bevy);
            let mut entity = commands.spawn((
                TokenView {
                    id: token,
                    place: *place,
                    label: label.clone(),
                    inner_count: view.inner_count(*place, token),
                },
                Name::new(format!("token {label}")),
                Transform::from_translation(slot.unwrap_or(centre).extend(TOKEN_Z)),
            ));
            if slot.is_none() {
                entity.insert(TokenOverflow);
            }
            if let Some(colour) = view.colour(*place, token) {
                entity.insert(TokenColour(colour));
            }
            in_pane(&mut entity);
            index.tokens.insert(token, entity.id());
        }
    }

    for (transition, name) in &transitions {
        let centre = layout
            .position_of_transition(*transition)
            .unwrap_or_default()
            .to_bevy();
        let mut entity = commands.spawn((
            TransitionView {
                id: *transition,
                state: TransitionState::Idle,
            },
            Name::new(format!("transition {name}")),
            Transform::from_translation(centre.extend(NODE_Z)),
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.transitions.insert(*transition, entity);
        index.transition_order.push(*transition);
    }

    let ghosts: Vec<_> = layout
        .ghosts()
        .filter_map(|key| Some((key, layout.ghost_position(key.0, key.1, key.2)?.to_bevy())))
        .collect();
    for (key, at) in ghosts {
        let name = places
            .iter()
            .find(|(id, _)| *id == key.0)
            .map(|(_, name)| name.as_str())
            .unwrap_or_default();
        let mut entity = commands.spawn((
            GhostView {
                place: key.0,
                transition: key.1,
                side: key.2,
                state: PlaceState::Idle,
            },
            Name::new(format!("ghost {name}")),
            Transform::from_translation(at.extend(NODE_Z)),
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.ghosts.insert(key, entity);
    }

    for edge in edges {
        let (from, to, kind) = match edge {
            EdgeInfo::Input {
                place,
                transition,
                kind,
                ..
            } => (
                LayoutNode::Place(place),
                LayoutNode::Transition(transition),
                EdgeViewKind::Input(kind),
            ),
            EdgeInfo::Output {
                transition,
                place,
                slot,
            } => (
                LayoutNode::Transition(transition),
                LayoutNode::Place(place),
                EdgeViewKind::Output { slot },
            ),
            // `EdgeInfo` is `#[non_exhaustive]`: a direction this version
            // does not know about is simply not drawn.
            _ => continue,
        };
        let ghosted_edge = [from, to]
            .iter()
            .any(|n| matches!(n, LayoutNode::Place(p) if layout.is_ghosted(*p)));
        // A ghosted place is joined through its ghost beside the transition.
        let entity_of = |node: LayoutNode| match node {
            LayoutNode::Place(p) => match (from, to) {
                (LayoutNode::Transition(t), _) if layout.is_ghosted(p) => {
                    index.ghosts.get(&(p, t, GhostSide::Output)).copied()
                }
                (_, LayoutNode::Transition(t)) if layout.is_ghosted(p) => {
                    index.ghosts.get(&(p, t, GhostSide::Input)).copied()
                }
                _ => index.places.get(&p).copied(),
            },
            LayoutNode::Transition(t) => index.transitions.get(&t).copied(),
        };
        let (Some(from_entity), Some(to_entity)) = (entity_of(from), entity_of(to)) else {
            continue;
        };
        let mut entity = commands.spawn((
            EdgeView {
                from: from_entity,
                to: to_entity,
                kind,
                back: layout.is_back_edge(from, to),
                cross_cluster: !ghosted_edge
                    && layout
                        .cluster_of(from)
                        .is_some_and(|a| layout.cluster_of(to).is_some_and(|b| a != b)),
            },
            Name::new("edge"),
            Transform::from_xyz(0.0, 0.0, EDGE_Z),
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.edges.push(entity);
    }
    index
}

/// The places, transitions and edges a filter shows.
type Part = (
    Vec<(PlaceId, String)>,
    Vec<(TransitionId, String)>,
    Vec<EdgeInfo>,
);

/// What a [`ViewFilter`] shows, as places, transitions and edges in
/// declaration order, or `None` for the whole net.
fn shown(
    filter: &ViewFilter,
    layout: &Layout,
    places: &[(PlaceId, String)],
    transitions: &[(TransitionId, String)],
    edges: &[EdgeInfo],
) -> Option<Part> {
    if filter.cluster_names()?.is_empty() || layout.clustering == Clustering::None {
        return None;
    }
    let in_cluster = |name: &str| filter.includes(layout.clustering.prefix_of(name).unwrap_or(""));
    let own: HashSet<TransitionId> = transitions
        .iter()
        .filter(|(_, name)| in_cluster(name))
        .map(|(id, _)| *id)
        .collect();
    let mut keep: HashSet<PlaceId> = places
        .iter()
        .filter(|(_, name)| in_cluster(name))
        .map(|(id, _)| *id)
        .collect();
    if own.is_empty() && keep.is_empty() {
        return None;
    }
    let mine: Vec<EdgeInfo> = edges
        .iter()
        .filter(|edge| match edge {
            EdgeInfo::Input { transition, .. } | EdgeInfo::Output { transition, .. } => {
                own.contains(transition)
            }
            _ => false,
        })
        .cloned()
        .collect();
    for edge in &mine {
        if let EdgeInfo::Input { place, .. } | EdgeInfo::Output { place, .. } = edge {
            keep.insert(*place);
        }
    }
    Some((
        places
            .iter()
            .filter(|(id, _)| keep.contains(id))
            .cloned()
            .collect(),
        transitions
            .iter()
            .filter(|(id, _)| own.contains(id))
            .cloned()
            .collect(),
        mine,
    ))
}

/// Everything one pass of [`mirror_events`] writes through, gathered so
/// that the per-event helpers take one argument instead of eight.
/// What a pass knows of a token entity it spawned, whose components are not
/// in the world yet.
pub(crate) struct Spawned {
    /// Where it starts out.
    at: Vec2,
    /// The arrow it is to take out of the transition that produced it, up
    /// to its place; empty for a token that snaps into its slot.
    inbound: Vec<Vec2>,
    /// How long it waits before it moves.
    hold: Duration,
}

pub(crate) struct Apply<'a, 'w, 's> {
    pub(crate) commands: &'a mut Commands<'w, 's>,
    pub(crate) index: &'a mut ViewIndex,
    pub(crate) dirty: &'a mut DirtyPlaces,
    pub(crate) layout: &'a Layout,
    pub(crate) view: &'a NetView<'a>,
    pub(crate) transforms: &'a Query<'a, 'a, (&'static Transform, Option<&'static Tween>)>,
    /// The places to light up, applied once the pass is over.
    pub(crate) highlights: Vec<(PlaceId, PlaceState)>,
    /// The entities spawned during this pass: they are not in the world
    /// until the commands are applied, so a token produced and consumed in
    /// one frame is found here.
    pub(crate) spawned: HashMap<Entity, Spawned>,
    /// How long a move started now takes.
    pub(crate) tween: Duration,
    /// How long a token arriving from a transition waits before it moves:
    /// zero, except for a remote net while a step's inputs may still be
    /// travelling (DESIGN §4.4), for the outputs of a remote firing
    /// reported in one piece outside Activate, and in a pane for the
    /// outputs of any firing reported in one piece.
    pub(crate) hold: Duration,
    /// The pane whose drawing this is, whose root every token spawned is a
    /// child of; `None` for the canvas.
    pub(crate) root: Option<Entity>,
}

impl Apply<'_, '_, '_> {
    /// Spawns the entity for a token that is now in `place`, unless it
    /// already has one. With `from`, it comes out of that transition along
    /// the arrow of the edge on that side ([`route::route_out`]): the output
    /// edge for a token the transition produced, the input edge backwards
    /// for one a failed firing gave back. It starts at the transition's
    /// centre and travels the arrow to its slot, after waiting
    /// [`hold`](Apply::hold). Without, or from a transition the view does
    /// not show, it snaps into its slot.
    ///
    /// Through a ghost of the place, the token travels the arrow to the
    /// ghost, and only then belongs to its slot.
    fn arrive(&mut self, place: PlaceId, token: TokenId, from: Option<(TransitionId, GhostSide)>) {
        // A place the view does not show has no tokens to draw.
        if !self.index.places.contains_key(&place) {
            return;
        }
        self.dirty.0.insert(place);
        if self.index.tokens.contains_key(&token) {
            return;
        }
        let route = from
            .and_then(|(transition, side)| route::route_out(self.layout, transition, place, side));
        let origin = route.as_ref().and_then(|route| route.first().copied());
        let via = from
            .and_then(|(transition, side)| self.layout.ghost_position(place, transition, side))
            .map(ToBevy::to_bevy);
        let label = self.view.label(place, token).unwrap_or_default();
        let start = origin
            .or_else(|| self.layout.position_of_place(place).map(ToBevy::to_bevy))
            .unwrap_or_default();
        let mut entity = self.commands.spawn((
            TokenView {
                id: token,
                place,
                label: label.clone(),
                inner_count: self.view.inner_count(place, token),
            },
            Name::new(format!("token {label}")),
            Transform::from_translation(start.extend(TOKEN_Z)),
        ));
        if let Some(colour) = self.view.colour(place, token) {
            entity.insert(TokenColour(colour));
        }
        let mut inbound = Vec::new();
        match route {
            None => {
                entity.insert(Unplaced);
            }
            Some(route) => {
                if !self.hold.is_zero() {
                    entity.insert(Held(self.hold));
                }
                if let Some(ghost) = via {
                    entity.insert(ViaGhost(ghost));
                }
                inbound.clone_from(&route);
                entity.insert(Inbound(route));
            }
        }
        if let Some(root) = self.root {
            entity.insert((InPane(root), ChildOf(root)));
        }
        let entity = entity.id();
        self.spawned.insert(
            entity,
            Spawned {
                at: start,
                inbound,
                hold: self.hold,
            },
        );
        self.index.tokens.insert(token, entity);
    }

    /// Turns the entity for a consumed token into a [`Departing`] one,
    /// travelling from wherever it is now along the arrow of its input edge
    /// to the centre of the transition that took it ([`route::route_in`]).
    ///
    /// A token taken while it is still on its way into the place, on the
    /// arrow out of the transition that produced it, goes the rest of that
    /// arrow first, in the same move: it keeps to the arrows rather than
    /// cutting across the canvas, and keeps whatever wait it had left. A
    /// net that fires faster than the view plays does this all the time.
    ///
    /// Through a ghost of the place it starts at the ghost, not at its slot,
    /// and a transition the view does not show (it is filtered out) takes
    /// the token without a journey.
    fn depart(&mut self, place: PlaceId, token: TokenId, transition: TransitionId) {
        self.dirty.0.insert(place);
        let Some(entity) = self.index.tokens.remove(&token) else {
            return;
        };
        if self.layout.position_of_transition(transition).is_none() {
            self.commands.entity(entity).despawn();
            return;
        }
        let ghost = self
            .layout
            .ghost_position(place, transition, GhostSide::Input)
            .map(ToBevy::to_bevy);
        // The way it still has to go to reach its place, and how long it
        // has yet to wait before going.
        let (mut route, wait) = match (ghost, self.transforms.get(entity)) {
            (Some(ghost), _) => (vec![ghost], Duration::ZERO),
            (None, Ok((_, Some(tween)))) if !tween.is_straight() && !tween.is_finished() => {
                (tween.remaining(), tween.delay.saturating_sub(tween.elapsed))
            }
            (None, Ok((transform, _))) => (vec![transform.translation.truncate()], Duration::ZERO),
            (None, Err(_)) => match self.spawned.get(&entity) {
                Some(spawned) if !spawned.inbound.is_empty() => {
                    (spawned.inbound.clone(), spawned.hold)
                }
                Some(spawned) => (vec![spawned.at], Duration::ZERO),
                None => (vec![Vec2::ZERO], Duration::ZERO),
            },
        };
        let from = route.first().copied().unwrap_or_default();
        let reached = route.last().copied().unwrap_or_default();
        let onward = route::route_in(self.layout, reached, place, transition).unwrap_or_default();
        route.extend(onward.into_iter().skip(1));
        let mut entity = self.commands.entity(entity);
        entity
            .remove::<(
                TokenView,
                TokenOverflow,
                Unplaced,
                StaleLabel,
                ViaGhost,
                Held,
                Inbound,
            )>()
            .insert((
                Departing { transition, token },
                Tween::along(route, self.tween).delayed(wait),
            ));
        if ghost.is_some() {
            entity.insert(Transform::from_translation(from.extend(TOKEN_Z)));
        }
    }

    /// Despawns the entity for a token taken out from outside the net.
    fn vanish(&mut self, place: PlaceId, token: TokenId) {
        self.dirty.0.insert(place);
        if let Some(entity) = self.index.tokens.remove(&token) {
            self.commands.entity(entity).despawn();
        }
    }

    /// Lights a place up, until its [`PlaceFlash`] runs out or the Repeat
    /// Step that lit it clears it.
    fn highlight(&mut self, place: PlaceId, state: PlaceState) {
        self.highlights.push((place, state));
    }

    fn consumed(&mut self, transition: TransitionId, consumed: &[(PlaceId, TokenId)]) {
        for &(place, token) in consumed {
            self.depart(place, token, transition);
            self.highlight(place, PlaceState::InputSelected);
        }
    }

    fn produced(&mut self, transition: TransitionId, produced: &[(PlaceId, TokenId)]) {
        for &(place, token) in produced {
            self.arrive(place, token, Some((transition, GhostSide::Output)));
            self.highlight(place, PlaceState::OutputSelected);
        }
    }
}

/// Drains the source's event log and applies every change to the view.
///
/// This is the whole update channel: O(changes) per frame, never O(state).
///
/// For a remote net under a step whose inputs may still be travelling (the
/// stepper is [`Requested`](StepPhase::Requested) or
/// [`Absorbing`](StepPhase::Absorbing)), the tokens a firing sends out of
/// its transition wait for the inputs' travel time before they move. A
/// one-piece runtime reports a firing as one `fired`, and a fast body can
/// land in the same frame it launched; either way the playback reads as in,
/// then out (DESIGN §4.4).
///
/// So do the outputs of a remote firing told in one piece that nobody here
/// asked for: a net whose program fires it itself, or that another viewer
/// steps, tells each firing as one `fired` with both halves at once. Under
/// Activate they do not wait, as nothing does there.
#[allow(clippy::too_many_arguments)]
fn mirror_events(
    mut commands: Commands,
    mut net: NetEvents,
    mut index: ResMut<ViewIndex>,
    mut dirty: ResMut<DirtyPlaces>,
    layout: Res<LayoutRes>,
    mode: Res<RunMode>,
    pace: Res<Pace>,
    stepper: Res<Stepper>,
    transforms: Query<(&'static Transform, Option<&'static Tween>)>,
    mut places: Query<&mut PlaceView>,
    mut out: MessageWriter<PetritypeEvent>,
) {
    let events = net.drain();
    let touched = net.drain_touched();
    if events.is_empty() && touched.is_empty() {
        return;
    }
    let view = net.view();
    // A remote token whose inner net moved, or whose nets a read brought:
    // its badge is read again.
    for token in touched {
        if let Some(&entity) = index.tokens.get(&token) {
            commands.entity(entity).insert(StaleLabel);
        }
    }
    let tween = pace.tween_for(*mode);
    let inputs_travelling = matches!(
        stepper.phase(),
        StepPhase::Requested | StepPhase::Absorbing(_)
    );
    let hold = if view.remote().is_some() && inputs_travelling {
        tween
    } else {
        Duration::ZERO
    };
    let one_piece_hold = if view.remote().is_some() && *mode != RunMode::Activate {
        tween
    } else {
        hold
    };
    let mut apply = Apply {
        commands: &mut commands,
        index: &mut index,
        dirty: &mut dirty,
        layout: &layout,
        view: &view,
        transforms: &transforms,
        highlights: Vec::new(),
        spawned: HashMap::new(),
        tween,
        hold,
        root: None,
    };
    for event in events {
        apply.hold = if matches!(event, NetEvent::Fired { .. }) {
            one_piece_hold
        } else {
            hold
        };
        apply.event(&event);
        out.write(PetritypeEvent(event));
    }
    let highlights = std::mem::take(&mut apply.highlights);
    light_up(&mut commands, &index, &mut places, highlights);
}

impl Apply<'_, '_, '_> {
    /// Applies one event to the drawing.
    pub(crate) fn event(&mut self, event: &NetEvent) {
        match event {
            NetEvent::Fired {
                transition,
                consumed,
                produced,
            } => {
                self.consumed(*transition, consumed);
                self.produced(*transition, produced);
            }
            NetEvent::Launched {
                transition,
                consumed,
            } => self.consumed(*transition, consumed),
            NetEvent::Distributed {
                transition,
                produced,
            } => self.produced(*transition, produced),
            NetEvent::Failed {
                transition,
                consumed,
                restored,
                ..
            } => {
                for &(place, token) in consumed {
                    if *restored {
                        // Back at the front of their places with the ids
                        // they had: travel back from the transition along
                        // their input edge, or stay put if a sequential
                        // `step` never moved them.
                        self.arrive(place, token, Some((*transition, GhostSide::Input)));
                    } else {
                        self.depart(place, token, *transition);
                    }
                }
                if let Some(&entity) = self.index.transitions.get(transition) {
                    self.commands.entity(entity).insert(Flash::default());
                }
            }
            NetEvent::Added { place, token } => self.arrive(*place, *token, None),
            NetEvent::Removed { place, token } => self.vanish(*place, *token),
            // Something happened inside a token's net (a net in process
            // says so as it happens): its badge is read again.
            NetEvent::Mutated { token, .. } | NetEvent::Nested { token, .. } => {
                if let Some(&entity) = self.index.tokens.get(token) {
                    self.commands.entity(entity).insert(StaleLabel);
                }
            }
            // Something happened inside the subnet of a subnet place, told
            // in the subnet's own ids. Applied to nothing: subnet places are
            // drawn in a step of their own, and this is where what happens
            // inside one reaches the canvas.
            NetEvent::Subnet { .. } => {}
            // `Toggled` is read straight off the net when the transition's
            // state is derived; `ParamChanged` names a type, not a node; and
            // `Event` is `#[non_exhaustive]`.
            _ => {}
        }
    }
}

/// Lights up the places a pass over the events touched, each with a
/// [`PlaceFlash`] that times it out.
pub(crate) fn light_up(
    commands: &mut Commands,
    index: &ViewIndex,
    places: &mut Query<&mut PlaceView>,
    highlights: Vec<(PlaceId, PlaceState)>,
) {
    for (place, state) in highlights {
        let Some(&entity) = index.places.get(&place) else {
            continue;
        };
        if let Ok(mut view) = places.get_mut(entity)
            && view.state != state
        {
            view.state = state;
        }
        commands.entity(entity).insert(PlaceFlash::default());
    }
}

/// Re-reads the label and the inner count of every token the net changed
/// under us.
#[allow(clippy::type_complexity)]
fn refresh_labels(
    mut commands: Commands,
    net: NetReader,
    mut tokens: Query<(Entity, &mut TokenView), (With<StaleLabel>, Without<InPane>)>,
) {
    let net = net.view();
    for (entity, mut view) in &mut tokens {
        refresh_label(&mut commands, &net, entity, &mut view);
    }
}

/// Re-reads one token's label, inner count and colour from `net`.
pub(crate) fn refresh_label(
    commands: &mut Commands,
    net: &NetView,
    entity: Entity,
    view: &mut Mut<TokenView>,
) {
    if let Some(label) = net.label(view.place, view.id)
        && view.label != label
    {
        view.label = label;
    }
    let inner_count = net.inner_count(view.place, view.id);
    if view.inner_count != inner_count {
        view.inner_count = inner_count;
    }
    let mut entity = commands.entity(entity);
    entity.remove::<StaleLabel>();
    match net.colour(view.place, view.id) {
        Some(colour) => {
            entity.insert(TokenColour(colour));
        }
        None => {
            entity.remove::<TokenColour>();
        }
    }
}

/// Sends every token of every place whose contents changed this frame to
/// its slot (see [`place_tokens`]).
/// The token entities [`place_tokens`] moves: by entity, from an index.
pub(crate) type SlottedTokens<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Transform,
        Option<&'static mut Tween>,
        Option<&'static Held>,
        Has<Unplaced>,
        Has<TokenOverflow>,
        Option<&'static ViaGhost>,
        Has<FilteredOut>,
        Option<&'static Inbound>,
    ),
    With<TokenView>,
>;

#[allow(clippy::too_many_arguments)]
fn layout_tokens(
    mut commands: Commands,
    net: NetReader,
    layout: Res<LayoutRes>,
    index: Res<ViewIndex>,
    mode: Res<RunMode>,
    pace: Res<Pace>,
    mut dirty: ResMut<DirtyPlaces>,
    mut tokens: SlottedTokens,
) {
    let net = net.view();
    let places: Vec<PlaceId> = dirty.0.drain().collect();
    place_tokens(
        &mut commands,
        &net,
        &layout,
        &index,
        places,
        pace.tween_for(*mode),
        &mut tokens,
    );
}

/// Sends every token of `places` to its slot: a new [`Tween`] from where
/// it is now, unless it is already there or already heading there. Only
/// the drawn tokens take slots: a token the token filter hides
/// ([`FilteredOut`]) waits at the place's centre, as one past the place's
/// capacity does.
///
/// A token that has just come out of a transition takes its [`Inbound`]
/// route along the arrow and on to its slot. One already on such a route
/// whose slot moves (another token left the place) keeps its route and
/// its time, and only the route's end moves; a straight move is made
/// again from where the token is.
pub(crate) fn place_tokens(
    commands: &mut Commands,
    net: &NetView,
    layout: &Layout,
    index: &ViewIndex,
    places: Vec<PlaceId>,
    duration: Duration,
    tokens: &mut SlottedTokens,
) {
    for place in places {
        let centre = layout
            .position_of_place(place)
            .unwrap_or_default()
            .to_bevy();
        // The slot the next drawn token takes.
        let mut k = 0;
        for token in net.tokens(place) {
            let Some(&entity) = index.tokens.get(&token) else {
                continue;
            };
            let Ok((mut transform, tween, held, unplaced, overflow, via, filtered, inbound)) =
                tokens.get_mut(entity)
            else {
                continue;
            };
            let mut entity = commands.entity(entity);
            if held.is_some() {
                entity.remove::<Held>();
            }
            let delay = held.map_or(Duration::ZERO, |Held(delay)| *delay);
            let here = transform.translation.truncate();
            // The route out of the transition, from where the token is.
            let route = |end: Option<Vec2>| {
                let rest = inbound.map_or(&[][..], |Inbound(route)| route.get(1..).unwrap_or(&[]));
                Tween::along(
                    [here].into_iter().chain(rest.iter().copied()).chain(end),
                    duration,
                )
                .delayed(delay)
            };
            if let Some(&ViaGhost(ghost)) = via {
                // On its way through a ghost: leave it to travel there. It
                // goes to its slot once it arrives (see `tick_tweens`).
                if tween.is_none() {
                    let tween = match inbound {
                        Some(_) => route(None),
                        None => Tween::new(here, ghost, duration).delayed(delay),
                    };
                    entity.insert(tween).remove::<Inbound>();
                }
                continue;
            }
            if filtered {
                // Hidden by the token filter: parked at the centre, without
                // a slot, until it is shown again and snaps into one.
                transform.translation = centre.extend(TOKEN_Z);
                entity.remove::<(Tween, Unplaced, TokenOverflow, Inbound)>();
                continue;
            }
            let slot = layout.position_of_token(place, k).map(ToBevy::to_bevy);
            k += 1;
            let Some(slot) = slot else {
                // Not drawn: park it at the centre, out of everyone's way.
                transform.translation = centre.extend(TOKEN_Z);
                entity.remove::<(Tween, Unplaced, Inbound)>();
                if !overflow {
                    entity.insert(TokenOverflow);
                }
                continue;
            };
            if overflow {
                entity.remove::<TokenOverflow>();
            }
            if unplaced {
                transform.translation = slot.extend(TOKEN_Z);
                entity.remove::<(Tween, Unplaced, Inbound)>();
                continue;
            }
            if inbound.is_some() {
                entity.insert(route(Some(slot))).remove::<Inbound>();
                continue;
            }
            match tween {
                Some(mut tween) if tween.to.distance(slot) > 0.01 => {
                    if tween.is_straight() || tween.is_finished() {
                        *tween = Tween::new(here, slot, duration).delayed(delay);
                    } else {
                        // On its way along an arrow: the same route, ending
                        // at the new slot.
                        tween.to = slot;
                    }
                }
                Some(_) => {}
                None if here.distance(slot) > 0.01 => {
                    entity.insert(Tween::new(here, slot, duration).delayed(delay));
                }
                None => {}
            }
        }
    }
}

/// Moves every tweening entity along its path, and despawns a departing
/// token when it reaches its transition.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn tick_tweens(
    mut commands: Commands,
    time: Res<Time>,
    mut dirty: ResMut<DirtyPlaces>,
    mut tweens: Query<(
        Entity,
        &mut Tween,
        &mut Transform,
        Has<Departing>,
        Option<&ViaGhost>,
        Option<&TokenView>,
    )>,
) {
    for (entity, mut tween, mut transform, departing, via, token) in &mut tweens {
        tween.elapsed += time.delta();
        let z = transform.translation.z;
        transform.translation = tween.position().extend(z);
        if tween.is_finished() {
            if departing {
                commands.entity(entity).despawn();
            } else if let (Some(_), Some(token)) = (via, token) {
                // Arrived at the ghost: it belongs to its place now, and
                // the next layout pass snaps it to its slot.
                commands
                    .entity(entity)
                    .remove::<(Tween, ViaGhost)>()
                    .insert(Unplaced);
                dirty.0.insert(token.place);
            } else {
                commands.entity(entity).remove::<Tween>();
            }
        }
    }
}

/// Copies each place's highlight onto its ghosts.
fn mirror_ghost_states(
    index: Res<ViewIndex>,
    places: Query<&PlaceView>,
    mut ghosts: Query<&mut GhostView>,
) {
    for mut ghost in &mut ghosts {
        let Some(&entity) = index.places.get(&ghost.place) else {
            continue;
        };
        if let Ok(place) = places.get(entity)
            && ghost.state != place.state
        {
            ghost.state = place.state;
        }
    }
}

/// Times out the failure flashes.
fn tick_flash(mut commands: Commands, time: Res<Time>, mut flashing: Query<(Entity, &mut Flash)>) {
    for (entity, mut flash) in &mut flashing {
        flash.0.tick(time.delta());
        if flash.0.is_finished() {
            commands.entity(entity).remove::<Flash>();
        }
    }
}

/// Times out the place highlights — except during a Repeat Step firing,
/// which clears its own when its animation is over.
fn tick_place_flash(
    mut commands: Commands,
    time: Res<Time>,
    stepper: Res<Stepper>,
    mut flashing: Query<(Entity, &mut PlaceFlash, &mut PlaceView)>,
) {
    if stepper.is_busy() {
        return;
    }
    for (entity, mut flash, mut view) in &mut flashing {
        flash.0.tick(time.delta());
        if flash.0.is_finished() {
            view.state = PlaceState::Idle;
            commands.entity(entity).remove::<PlaceFlash>();
        }
    }
}

/// The fireable transitions, recomputed only when the net's state has moved:
/// fireability runs the guards, and the version moves on every event that
/// could change their answer. A remote net's set moves with its `fireable`
/// notifications as well.
#[derive(Debug, Default)]
struct FireableCache {
    key: Option<(Epoch, (u64, u64))>,
    fireable: HashSet<TransitionId>,
}

/// Works out how each transition is drawn, from the net and the stepper.
///
/// See [`TransitionState`] for the order of precedence. Writes only what
/// changed, so `Changed<TransitionView>` means a restyle is due.
fn derive_transition_states(
    net: NetReader,
    stepper: Res<Stepper>,
    mut cache: Local<FireableCache>,
    mut transitions: Query<(&mut TransitionView, Has<Flash>), Without<InPane>>,
) {
    let net = net.view();
    // The epoch too: after a reset, a fresh net starts its counters at zero
    // again. A remote net is told its fireable set apart from the version,
    // so its key carries both.
    let key = (net.epoch(), net.fireable_key());
    if cache.key != Some(key) {
        cache.fireable = net.fireable().into_iter().collect();
        cache.key = Some(key);
    }
    let chosen = match stepper.phase() {
        run::StepPhase::Absorbing(t) | run::StepPhase::Settling(t) => Some(t),
        _ => None,
    };
    for (mut view, failed) in &mut transitions {
        let state = transition_state(&net, view.id, failed, chosen, &cache.fireable);
        if view.state != state {
            view.state = state;
        }
    }
}

/// How a transition is drawn: a failure flash first, then being the one a
/// step chose, then in flight, then its switch, then fireability.
pub(crate) fn transition_state(
    net: &NetView,
    transition: TransitionId,
    failed: bool,
    chosen: Option<TransitionId>,
    fireable: &HashSet<TransitionId>,
) -> TransitionState {
    if failed {
        TransitionState::Failed
    } else if chosen == Some(transition) {
        TransitionState::Selected
    } else if net.is_in_flight(transition) {
        TransitionState::Running
    } else if !net.is_enabled(transition) {
        TransitionState::Disabled
    } else if fireable.contains(&transition) {
        TransitionState::Fireable
    } else {
        TransitionState::Idle
    }
}
