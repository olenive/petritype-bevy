//! The headless half: the net as a resource, the run modes, and the event
//! mirror that keeps the view entities equal to the net and animates tokens
//! between places.
//!
//! Nothing here touches a window, a mesh or a font, so [`MirrorPlugin`] runs
//! under `MinimalPlugins` and every rule it enforces is testable without one.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use bevy::prelude::*;
use petritype::{EdgeInfo, Event as NetEvent, Net, PlaceId, TokenId, TransitionId};
use petritype_layout::{ArrowEnd, GhostSide, Layout, LayoutNode, LayoutTransition, PlaceKind};

use crate::convert::ToBevy;
use crate::filter;
use crate::groups::{self, ClosedGroups, GroupsAtStart};
use crate::inner_views;
use crate::local_views::{self, LocalViews};
use crate::pane;
use crate::reader::{
    self, Epoch, NetEvents, NetReader, NetView, PlaceSummary, SubnetActivity, TransitionSummary,
};
use crate::remote::{self, RemoteNet};
use crate::reset::{self, ResetNet};
use crate::route;
use crate::run::{
    self, Completions, Executor, Generation, Pace, RunMode, StepPhase, Stepper, ViewMode,
};
use crate::selection;
use crate::view::{
    Departing, EdgeReach, EdgeView, EdgeViewKind, Entering, Fan, FilteredOut, Flash, GhostBeside,
    GhostView, GroupFlash, GroupView, InPane, PlaceFlash, PlaceLine, PlaceState, PlaceView,
    SubnetFlash, TokenColour, TokenOverflow, TokenView, TransitionState, TransitionView, Tween,
    ViaGhost, ViewFilter, ViewIndex,
};

/// The z a place or transition is drawn at.
pub(crate) const NODE_Z: f32 = 0.0;
/// The z a port's circle is drawn at: in front of its subnet place's box.
pub(crate) const PORT_Z: f32 = 0.1;
/// The z a token is drawn at: in front of the place holding it and of the
/// transition absorbing it.
pub(crate) const TOKEN_Z: f32 = 2.0;
/// The z an edge entity sits at: behind everything else.
pub(crate) const EDGE_Z: f32 = -1.0;
/// The z a group's title is drawn at: behind the nodes.
pub(crate) const GROUP_Z: f32 = -0.5;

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
/// the view, with the groups the net declares (DESIGN §3.13):
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use petritype::NetBuilder;
/// # use petritype_bevy::{Direction, Layout, LayoutRes, NetRes, PetritypePlugin};
/// # let net = NetBuilder::new().build().unwrap();
/// App::new()
///     .add_plugins((DefaultPlugins, PetritypePlugin))
///     .insert_resource(NetRes(net))
///     .insert_resource(LayoutRes(
///         Layout::default().with_direction(Direction::LeftRight),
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
            .init_resource::<GroupsAtStart>()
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
                            inner_views::drill_panel,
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
/// A no-op unless the net's [`Epoch`], the [`ViewFilter`] or the canvas's
/// [`ClosedGroups`] differs from the one the view was built from, which is
/// how it can sit in both `Startup` and `Update`. A rebuild despawns
/// everything first, the tokens on their way into a transition, a port or
/// a closed group's box among them. The fresh view was read from the
/// state the pending events led to, so they are not applied: when the net is
/// a new one they are discarded, and when only the filter or the closed
/// groups changed they are re-emitted as [`PetritypeEvent`]s for whoever
/// counts them. A net the canvas had not shown before starts with its
/// groups as [`GroupsAtStart`] says (DESIGN §3.13).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn build_view(
    mut commands: Commands,
    mut net: NetEvents,
    mut index: ResMut<ViewIndex>,
    mut layout: ResMut<LayoutRes>,
    mut dirty: ResMut<DirtyPlaces>,
    departing: Query<Entity, (Or<(With<Departing>, With<Entering>)>, Without<InPane>)>,
    (filter, mut closed, start): (Res<ViewFilter>, ResMut<ClosedGroups>, Res<GroupsAtStart>),
    mut out: MessageWriter<PetritypeEvent>,
) {
    let epoch = net.view().epoch();
    let same_net = index.epoch == Some(epoch);
    if same_net && index.filter == *filter && index.closed == *closed.closed() {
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
        .chain(index.groups.iter())
        .chain(index.ghosts.values())
        .copied()
        .chain(departing.iter())
    {
        commands.entity(entity).despawn();
    }
    dirty.0.clear();
    let shown = groups::shown_net(epoch, view.remote().and_then(RemoteNet::canvas_net));
    closed.follow(shown, view.groups(), *start);
    *index = spawn_view(
        &mut commands,
        &view,
        &mut layout,
        &filter,
        closed.closed(),
        None,
    );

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

/// Lays out the part of `view` the `filter` shows, with the groups the
/// net declares and those named in `closed` drawn closed, and spawns one
/// entity per place, transition, edge, ghost, group and token drawn,
/// returning the index of them (its epoch and filter left for the caller
/// to set). An input edge that names the ports it reaches in its tokens'
/// nets carries them ([`EdgeReach`]), for the drawing to write.
///
/// A node hidden in a closed group's box has no entity, nor do the tokens
/// of a place hidden there: the box is one entity, a [`GroupView`], and
/// each of its arrows one [`EdgeView`], standing for every edge in one
/// direction between the box and one node or another box (DESIGN §3.13).
///
/// With a `root`, every entity is a child of it and carries [`InPane`]: a
/// pane's drawing of an inner view, which the canvas's systems leave
/// alone.
pub(crate) fn spawn_view(
    commands: &mut Commands,
    view: &NetView,
    layout: &mut Layout,
    filter: &ViewFilter,
    closed: &BTreeSet<String>,
    root: Option<Entity>,
) -> ViewIndex {
    let mut index = ViewIndex::default();
    let in_pane = |entity: &mut EntityCommands| {
        if let Some(root) = root {
            entity.insert((InPane(root), ChildOf(root)));
        }
    };
    let places = view.places();
    // Whether the net shown declares itself open: how its places are
    // outlined, in every view of it.
    let open = view.is_open();
    // Every port of the net, shown or not: its tokens carry its subnet's
    // ids, which the net's own tokens may carry too, so none of them is
    // ever looked up by id among the net's (DESIGN §3.12).
    index.windows = places
        .iter()
        .filter(|place| place.is_window())
        .map(|place| place.id)
        .collect();
    let transitions: Vec<LayoutTransition> = view
        .transitions()
        .iter()
        .map(TransitionSummary::layout_transition)
        .collect();
    let all_edges = view.edges();
    // The net's groups, in the order it declares them: the open ones are
    // framed in it (DESIGN §3.13).
    let groups = view.groups();
    let groups: Vec<&str> = groups.iter().map(String::as_str).collect();
    // The view's own closed groups, each one box; a group the filter shows
    // is drawn open whatever this says.
    layout.closed.clone_from(closed);
    index.closed = closed.clone();
    // Each place goes to the layout with its kind, so that a subnet place
    // is one node, a box holding the circles of its ports (DESIGN §3.12),
    // and each node with its group.
    let (places, transitions, edges) = match shown(filter, &places, &transitions, &all_edges) {
        Some(part) => {
            layout.compute_subgraph(
                part.0.iter().map(PlaceSummary::layout_place),
                part.1.iter().cloned(),
                part.2.iter().cloned(),
                all_edges.iter().cloned(),
                &groups,
                filter.group_names().as_deref(),
            );
            part
        }
        None => {
            layout.compute_named(
                places.iter().map(PlaceSummary::layout_place),
                transitions.iter().cloned(),
                all_edges.iter().cloned(),
                &groups,
            );
            (places, transitions, all_edges)
        }
    };

    for name in layout.group_names().map(str::to_owned).collect::<Vec<_>>() {
        // An open group's entity is just inside its frame's top-left
        // corner, where the title starts; a closed one's at its box's
        // centre.
        let (at, closed) = match (layout.group_bounds(&name), layout.group_box(&name)) {
            (Some(bounds), _) => (Vec2::new(bounds.min.x + 12.0, bounds.max.y - 8.0), false),
            (None, Some(drawn)) => (drawn.centre.to_bevy(), true),
            (None, None) => continue,
        };
        let mut entity = commands.spawn((
            Name::new(format!("group {name}")),
            Transform::from_translation(at.extend(GROUP_Z)),
            GroupView {
                name: name.clone(),
                closed,
            },
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.groups.push(entity);
        index.by_group.insert(name, entity);
    }

    for summary in &places {
        let (place, name) = (&summary.id, &summary.name);
        // A ghosted place of another group has no home node in a filtered
        // view: its ghosts stand for it. A place hidden in a closed group's
        // box has none either, nor do its tokens.
        let Some(centre) = layout.position_of_place(*place).map(ToBevy::to_bevy) else {
            continue;
        };
        // A port's circle is drawn over its subnet place's box.
        let z = if summary.is_window() { PORT_Z } else { NODE_Z };
        let mut entity = commands.spawn((
            PlaceView {
                id: *place,
                state: PlaceState::Idle,
            },
            Name::new(format!("place {name}")),
            Transform::from_translation(centre.extend(z)),
        ));
        entity.insert(PlaceLine::of(summary, open));
        in_pane(&mut entity);
        let entity = entity.id();
        index.places.insert(*place, entity);
        index.place_order.push(*place);
        // A port of a subnet place shows its count at its circle, and its
        // tokens, the subnet's, are not drawn out here.
        if summary.is_window() {
            continue;
        }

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

    for LayoutTransition {
        id: transition,
        name,
        ..
    } in &transitions
    {
        // One hidden in a closed group's box has no entity.
        let Some(centre) = layout
            .position_of_transition(*transition)
            .map(ToBevy::to_bevy)
        else {
            continue;
        };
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
    let name_of = |place: PlaceId| {
        places
            .iter()
            .find(|summary| summary.id == place)
            .map(|summary| summary.name.clone())
            .unwrap_or_default()
    };
    for (key, at) in ghosts {
        let mut entity = commands.spawn((
            GhostView {
                place: key.0,
                beside: GhostBeside::Transition(key.1),
                side: key.2,
                state: PlaceState::Idle,
            },
            Name::new(format!("ghost {}", name_of(key.0))),
            Transform::from_translation(at.extend(NODE_Z)),
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.ghosts.insert(key, entity);
    }
    // A ghosted place joined to a closed group: one ghost on each side of
    // the box it needs.
    let group_ghosts: Vec<_> = layout
        .group_ghosts()
        .filter_map(|(place, group, side)| {
            let at = layout.group_ghost_position(place, group, side)?.to_bevy();
            Some(((place, group.to_owned(), side), at))
        })
        .collect();
    for ((place, group, side), at) in group_ghosts {
        let mut entity = commands.spawn((
            GhostView {
                place,
                beside: GhostBeside::Group(group.clone()),
                side,
                state: PlaceState::Idle,
            },
            Name::new(format!("ghost {}", name_of(place))),
            Transform::from_translation(at.extend(NODE_Z)),
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.group_ghosts.insert((place, group, side), entity);
    }

    // How each edge of the part is drawn, by its ends, for the closed
    // groups' arrows that stand for it: every edge's, two take edges on one
    // place being two.
    let mut kinds: HashMap<(LayoutNode, LayoutNode), Vec<EdgeViewKind>> = HashMap::new();
    for edge in edges {
        // The ports an input edge says it reaches, written beside it.
        let (from, to, kind, reaches) = match edge {
            EdgeInfo::Input {
                place,
                transition,
                kind,
                reaches,
                ..
            } => (
                LayoutNode::Place(place),
                LayoutNode::Transition(transition),
                EdgeViewKind::Input(kind),
                reaches,
            ),
            EdgeInfo::Output {
                transition,
                place,
                slot,
            } => (
                LayoutNode::Transition(transition),
                LayoutNode::Place(place),
                EdgeViewKind::Output { slot },
                Vec::new(),
            ),
            // `EdgeInfo` is `#[non_exhaustive]`: a direction this version
            // does not know about is simply not drawn.
            _ => continue,
        };
        let ends = kinds.entry((from, to)).or_default();
        // Which of the edges joining the two it is, in declaration order.
        let fan = Fan::of(layout, (from, to), ends.len());
        ends.push(kind);
        if let (
            LayoutNode::Place(place),
            LayoutNode::Transition(transition),
            EdgeViewKind::Input(kind),
        ) = (from, to, kind)
        {
            index
                .inputs
                .entry((place, transition))
                .or_default()
                .push(kind);
        }
        // An edge with an end hidden in a closed group's box is drawn as
        // one of its arrows, below, and one inside a box not at all.
        if layout.hidden_in(from).is_some() || layout.hidden_in(to).is_some() {
            continue;
        }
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
                // Its ends in two frames, or one in a frame and one among
                // the nodes in no group.
                cross_group: !ghosted_edge && layout.group_of(from) != layout.group_of(to),
                fan,
            },
            Name::new("edge"),
            Transform::from_xyz(0.0, 0.0, EDGE_Z),
        ));
        if !reaches.is_empty() {
            entity.insert(EdgeReach(reaches));
        }
        in_pane(&mut entity);
        let entity = entity.id();
        index.edges.push(entity);
    }

    // Each arrow of a closed group's box, between the box and the entity
    // of the node, the ghost beside the box of a ghosted place, or the
    // other box.
    for merged in layout.merged_arrows() {
        let entity_of = |end: &ArrowEnd, other: &ArrowEnd, side: GhostSide| match end {
            ArrowEnd::Group(group) => index.by_group.get(group).copied(),
            ArrowEnd::Node(LayoutNode::Transition(t)) => index.transitions.get(t).copied(),
            ArrowEnd::Node(LayoutNode::Place(p)) => match other {
                ArrowEnd::Group(group) if layout.is_ghosted(*p) => index
                    .group_ghosts
                    .get(&(*p, group.clone(), side))
                    .or_else(|| index.places.get(p))
                    .copied(),
                _ => index.places.get(p).copied(),
            },
        };
        let (Some(from), Some(to)) = (
            entity_of(&merged.from, &merged.to, GhostSide::Input),
            entity_of(&merged.to, &merged.from, GhostSide::Output),
        ) else {
            continue;
        };
        let ghosted = [&merged.from, &merged.to].into_iter().any(
            |end| matches!(end, ArrowEnd::Node(LayoutNode::Place(p)) if layout.is_ghosted(*p)),
        );
        // A box is among the nodes drawn without a frame; an arrow from it
        // into an open group crosses that group's frame.
        let part = |end: &ArrowEnd| match end {
            ArrowEnd::Group(_) => None,
            ArrowEnd::Node(node) => layout.group_of(*node),
        };
        let mut entity = commands.spawn((
            EdgeView {
                from,
                to,
                kind: merged_kind(
                    merged
                        .edges
                        .iter()
                        .filter_map(|edge| kinds.get(edge))
                        .flatten(),
                ),
                back: merged.back,
                cross_group: !ghosted && part(&merged.from) != part(&merged.to),
                fan: Fan::LONE,
            },
            Name::new("closed group's arrow"),
            Transform::from_xyz(0.0, 0.0, EDGE_Z),
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.edges.push(entity);
    }
    index
}

/// How a closed group's arrow is drawn, from the kinds of the edges it
/// stands for: as they are when they are all of one kind (input edges
/// reading their place one way, or output edges), and plainly,
/// [`EdgeViewKind::Merged`], otherwise.
fn merged_kind<'a>(mut kinds: impl Iterator<Item = &'a EdgeViewKind>) -> EdgeViewKind {
    let Some(&first) = kinds.next() else {
        return EdgeViewKind::Merged;
    };
    let alike = |kind: &EdgeViewKind| match (first, kind) {
        (EdgeViewKind::Input(a), EdgeViewKind::Input(b)) => a == *b,
        (EdgeViewKind::Output { .. }, EdgeViewKind::Output { .. }) => true,
        _ => false,
    };
    if kinds.all(alike) {
        first
    } else {
        EdgeViewKind::Merged
    }
}

/// The places, transitions and edges a filter shows.
type Part = (Vec<PlaceSummary>, Vec<LayoutTransition>, Vec<EdgeInfo>);

/// What a [`ViewFilter`] shows, as places, transitions and edges in
/// declaration order, or `None` for the whole net.
///
/// The filter names groups (DESIGN §3.13): a node in no group is in no
/// group it names. A subnet place and its ports are one node (DESIGN
/// §3.12): a port is in the group of its subnet place, and a part that
/// shows either shows the box with every one of its ports.
fn shown(
    filter: &ViewFilter,
    places: &[PlaceSummary],
    transitions: &[LayoutTransition],
    edges: &[EdgeInfo],
) -> Option<Part> {
    if filter.group_names()?.is_empty() {
        return None;
    }
    let in_shown = |group: Option<&str>| group.is_some_and(|group| filter.includes(group));
    // The group a place is in: a port's, its subnet place's.
    fn group_of<'a>(places: &'a [PlaceSummary], place: &'a PlaceSummary) -> Option<&'a str> {
        match place.kind {
            PlaceKind::Port(subnet) => places
                .iter()
                .find(|other| other.id == subnet)
                .and_then(|other| other.group.as_deref()),
            _ => place.group.as_deref(),
        }
    }
    let own: HashSet<TransitionId> = transitions
        .iter()
        .filter(|transition| in_shown(transition.group.as_deref()))
        .map(|transition| transition.id)
        .collect();
    let mut keep: HashSet<PlaceId> = places
        .iter()
        .filter(|place| in_shown(group_of(places, place)))
        .map(|place| place.id)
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
    // A port shown brings its box, and a box all its ports.
    let boxes: HashSet<PlaceId> = places
        .iter()
        .filter_map(|place| match place.kind {
            PlaceKind::Port(subnet) if keep.contains(&place.id) => Some(subnet),
            PlaceKind::Subnet if keep.contains(&place.id) => Some(place.id),
            _ => None,
        })
        .collect();
    for place in places {
        match place.kind {
            PlaceKind::Subnet if boxes.contains(&place.id) => {
                keep.insert(place.id);
            }
            PlaceKind::Port(subnet) if boxes.contains(&subnet) => {
                keep.insert(place.id);
            }
            _ => {}
        }
    }
    Some((
        places
            .iter()
            .filter(|place| keep.contains(&place.id))
            .cloned()
            .collect(),
        transitions
            .iter()
            .filter(|transition| own.contains(&transition.id))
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

/// One edge a token travels, by its transition, its side and which of the
/// edges between that transition and the token's place on that side it is,
/// from 0, in declaration order ([`Fan`]).
type Edge = (TransitionId, GhostSide, usize);

/// Each token of a firing of `transition` on `side`, `consumed` (or given
/// back) on the input side, `produced` on the output side, with the edge it
/// travels ([`ViewIndex::edges_travelled`]): a consumed token by the
/// consuming edge that took it, among the consuming edges between its
/// place and the transition (protocol §5.1).
fn by_edge(
    index: &ViewIndex,
    transition: TransitionId,
    side: GhostSide,
    tokens: &[(PlaceId, TokenId)],
) -> Vec<(PlaceId, TokenId, usize)> {
    let nths = index.edges_travelled(transition, tokens.iter().map(|&(place, _)| (place, side)));
    tokens
        .iter()
        .zip(nths)
        .map(|(&(place, token), nth)| (place, token, nth))
        .collect()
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
    ///
    /// Across an edge with an end hidden in a closed group's box, the token
    /// travels the box's arrow instead ([`arrive_through_box`](Apply::arrive_through_box)).
    ///
    /// `from` names the edge as well: the `nth` of the edges between the
    /// two on that side, in declaration order ([`Edge`]).
    fn arrive(&mut self, place: PlaceId, token: TokenId, from: Option<Edge>) {
        if let Some((transition, side, _)) = from
            && route::through_box(self.layout, place, transition)
        {
            self.arrive_through_box(place, token, transition, side);
            return;
        }
        // A place the view does not show has no tokens to draw.
        if !self.index.places.contains_key(&place) {
            return;
        }
        // A port's tokens are not drawn out here: one coming out of a
        // transition goes along the arrow into the port's circle, and no
        // further.
        if self.index.windows.contains(&place) {
            if let Some(edge) = from {
                self.enter_port(place, edge);
            }
            return;
        }
        self.dirty.0.insert(place);
        if self.index.tokens.contains_key(&token) {
            return;
        }
        let route = from.and_then(|(transition, side, nth)| {
            route::route_out(self.layout, transition, place, side, nth)
        });
        let via = from.and_then(|(transition, side, _)| {
            route::ghost_beside(self.layout, place, transition, side)
        });
        self.spawn_arriving(place, token, route, via);
    }

    /// A token `transition` put into `place` (`side` being
    /// [`GhostSide::Output`]), or a failed firing gave back to it
    /// ([`GhostSide::Input`]), across an edge with an end hidden in a
    /// closed group's box (DESIGN §3.13). It travels the box's arrow, from
    /// the transition's centre or from the edge of the box hiding the
    /// transition ([`route::merged_route_out`]). Into a place hidden in a
    /// box, or a port, it vanishes at the edge of the box or at the port's
    /// circle; into a place drawn, it goes on to its slot, through the
    /// place's ghost beside the box when it is ghosted. With both ends in
    /// one box nothing travels: the box's count says what changed.
    fn arrive_through_box(
        &mut self,
        place: PlaceId,
        token: TokenId,
        transition: TransitionId,
        side: GhostSide,
    ) {
        let Some(route) = route::merged_route_out(self.layout, transition, place, side) else {
            return;
        };
        let hidden = self.layout.hidden_in(LayoutNode::Place(place)).is_some();
        if hidden || self.index.windows.contains(&place) {
            self.spawn_entering(place, route);
            return;
        }
        // A place the view does not show has no tokens to draw.
        if !self.index.places.contains_key(&place) {
            return;
        }
        self.dirty.0.insert(place);
        if self.index.tokens.contains_key(&token) {
            return;
        }
        let via = route::ghost_beside(self.layout, place, transition, side);
        self.spawn_arriving(place, token, Some(route), via);
    }

    /// Spawns the entity for a token now in `place`: along `route` to its
    /// slot, which the layout pass adds, after waiting
    /// [`hold`](Apply::hold), through the ghost at `via` when it comes
    /// through one; without a route, snapping into its slot.
    fn spawn_arriving(
        &mut self,
        place: PlaceId,
        token: TokenId,
        route: Option<Vec<Vec2>>,
        via: Option<Vec2>,
    ) {
        let origin = route.as_ref().and_then(|route| route.first().copied());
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
    /// the token without a journey. A transition hidden in a closed group's
    /// box takes it along the box's arrow to the edge of the box, where it
    /// vanishes, from the place's ghost beside the box when the place is
    /// ghosted (DESIGN §3.13). It leaves along the arrow of the `nth` of the
    /// input edges between the two, in declaration order.
    fn depart(&mut self, place: PlaceId, token: TokenId, transition: TransitionId, nth: usize) {
        // A port's tokens have no discs, nor do a hidden place's: one taken
        // leaves from the port's circle, or the box's edge, along the arrow.
        if self.index.windows.contains(&place)
            || self.layout.hidden_in(LayoutNode::Place(place)).is_some()
        {
            self.leave_unseen(place, token, transition, nth);
            return;
        }
        self.dirty.0.insert(place);
        let Some(entity) = self.index.tokens.remove(&token) else {
            return;
        };
        // The place is drawn, so the edge is a box's arrow when a box hides
        // the transition.
        let boxed = route::through_box(self.layout, place, transition);
        if self.layout.position_of_transition(transition).is_none() && !boxed {
            self.commands.entity(entity).despawn();
            return;
        }
        let ghost = route::ghost_beside(self.layout, place, transition, GhostSide::Input);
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
        let onward = if boxed {
            route::merged_route_in(self.layout, Some(reached), place, transition)
        } else {
            route::route_in(self.layout, reached, place, transition, nth)
        }
        .unwrap_or_default();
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
        if self.index.windows.contains(&place) {
            return;
        }
        self.dirty.0.insert(place);
        if let Some(entity) = self.index.tokens.remove(&token) {
            self.commands.entity(entity).despawn();
        }
    }

    /// A token travelling out of the transition of `edge` along its arrow
    /// into the circle of the port `place`, where it goes out of sight
    /// ([`Entering`]): the output edge for a produced token, an input edge
    /// backwards for one a failed firing gave back. Nothing without an
    /// arrow to travel.
    fn enter_port(&mut self, place: PlaceId, (transition, side, nth): Edge) {
        let Some(route) = route::route_out(self.layout, transition, place, side, nth) else {
            return;
        };
        self.spawn_entering(place, route);
    }

    /// A token travelling `route` into `place`, whose tokens the view does
    /// not draw, a port or a place hidden in a closed group's box, and
    /// going out of sight at its end ([`Entering`]), after waiting
    /// [`hold`](Apply::hold).
    fn spawn_entering(&mut self, place: PlaceId, route: Vec<Vec2>) {
        let start = route.first().copied().unwrap_or_default();
        let mut entity = self.commands.spawn((
            Entering { place },
            Name::new("token entering"),
            Transform::from_translation(start.extend(TOKEN_Z)),
            Tween::along(route, self.tween).delayed(self.hold),
        ));
        if let Some(root) = self.root {
            entity.insert((InPane(root), ChildOf(root)));
        }
    }

    /// A token taken by `transition` from `place`, whose tokens the view
    /// does not draw: a port's circle (DESIGN §3.12), or a place hidden in
    /// a closed group's box (DESIGN §3.13). It leaves the circle, or the
    /// edge of the box, along the arrow to the transition's centre, or to
    /// the edge of the box hiding the transition, as a [`Departing`]
    /// token, which a step waits for as for any other. Between two nodes
    /// of one box nothing travels.
    fn leave_unseen(
        &mut self,
        place: PlaceId,
        token: TokenId,
        transition: TransitionId,
        nth: usize,
    ) {
        let at = self.layout.position_of_place(place).map(ToBevy::to_bevy);
        let route = if route::through_box(self.layout, place, transition) {
            route::merged_route_in(self.layout, at, place, transition)
        } else {
            at.and_then(|at| route::route_in(self.layout, at, place, transition, nth))
        };
        let Some(route) = route else {
            return;
        };
        let start = route.first().copied().unwrap_or_default();
        let mut entity = self.commands.spawn((
            Departing { transition, token },
            Name::new("token leaving"),
            Transform::from_translation(start.extend(TOKEN_Z)),
            Tween::along(route, self.tween),
        ));
        if let Some(root) = self.root {
            entity.insert((InPane(root), ChildOf(root)));
        }
    }

    /// Something happened inside the subnet of the subnet place `place`,
    /// told in the subnet's own ids (DESIGN §3.12): the box flashes when a
    /// transition fired in there, at whatever depth, and a port the event
    /// took from or put into lights up as a place a firing touches does.
    fn subnet_event(&mut self, place: PlaceId, event: &NetEvent) {
        let (taken, put): (Vec<PlaceId>, Vec<PlaceId>) = match event {
            NetEvent::Fired {
                consumed, produced, ..
            } => (
                consumed.iter().map(|(p, _)| *p).collect(),
                produced.iter().map(|(p, _)| *p).collect(),
            ),
            NetEvent::Launched { consumed, .. } => {
                (consumed.iter().map(|(p, _)| *p).collect(), Vec::new())
            }
            NetEvent::Distributed { produced, .. } => {
                (Vec::new(), produced.iter().map(|(p, _)| *p).collect())
            }
            NetEvent::Removed { place, .. } => (vec![*place], Vec::new()),
            NetEvent::Added { place, .. } => (Vec::new(), vec![*place]),
            _ => (Vec::new(), Vec::new()),
        };
        let window = |inner: PlaceId| self.view.window_of(place, inner);
        let activity = SubnetActivity {
            place,
            fired: fires(event),
            taken: taken.into_iter().filter_map(window).collect(),
            put: put.into_iter().filter_map(window).collect(),
        };
        self.subnet_activity(&activity);
    }

    /// What the subnet of the subnet place `activity.place` did (DESIGN
    /// §3.12), whether a net in process logged it or a remote one's mirror
    /// kept it: the box flashes for a firing, and each port it took from or
    /// put into lights up as a place a firing touches does. A subnet place
    /// hidden in a closed group's box has no box of its own, so the group's
    /// box flashes for the firing instead, as for one of the group's own
    /// transitions (DESIGN §3.13); its ports are hidden with it, and light
    /// nothing.
    pub(crate) fn subnet_activity(&mut self, activity: &SubnetActivity) {
        if activity.fired {
            match self.index.places.get(&activity.place) {
                Some(&entity) => {
                    self.commands.entity(entity).insert(SubnetFlash::default());
                }
                None => self.flash_group(LayoutNode::Place(activity.place)),
            }
        }
        for &window in &activity.taken {
            self.highlight(window, PlaceState::InputSelected);
        }
        for &window in &activity.put {
            self.highlight(window, PlaceState::OutputSelected);
        }
    }

    /// Lights a place up, until its [`PlaceFlash`] runs out or the Repeat
    /// Step that lit it clears it.
    fn highlight(&mut self, place: PlaceId, state: PlaceState) {
        self.highlights.push((place, state));
    }

    fn consumed(&mut self, transition: TransitionId, consumed: &[(PlaceId, TokenId)]) {
        for (place, token, nth) in by_edge(self.index, transition, GhostSide::Input, consumed) {
            self.depart(place, token, transition, nth);
            self.highlight(place, PlaceState::InputSelected);
        }
    }

    fn produced(&mut self, transition: TransitionId, produced: &[(PlaceId, TokenId)]) {
        for (place, token, nth) in by_edge(self.index, transition, GhostSide::Output, produced) {
            self.arrive(place, token, Some((transition, GhostSide::Output, nth)));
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
    let view = net.view();
    // What a remote net's subnets did in the frame, read where it is kept.
    let inside = view.subnet_activity();
    if events.is_empty() && touched.is_empty() && inside.is_empty() {
        return;
    }
    // A remote token whose inner net moved, or whose nets a read brought:
    // its count is read again.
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
    for activity in inside {
        apply.subnet_activity(activity);
    }
    let highlights = std::mem::take(&mut apply.highlights);
    light_up(&mut commands, &index, &mut places, highlights);
}

impl Apply<'_, '_, '_> {
    /// Flashes the box of the closed group hiding `node`, if one does
    /// (DESIGN §3.13): a transition that just fired, or a subnet place a
    /// transition just fired inside.
    fn flash_group(&mut self, node: LayoutNode) {
        if let Some(group) = self.layout.hidden_in(node)
            && let Some(&entity) = self.index.by_group.get(group)
        {
            self.commands.entity(entity).insert(GroupFlash::default());
        }
    }

    /// Applies one event to the drawing.
    pub(crate) fn event(&mut self, event: &NetEvent) {
        match event {
            NetEvent::Fired {
                transition,
                consumed,
                produced,
            } => {
                self.flash_group(LayoutNode::Transition(*transition));
                self.consumed(*transition, consumed);
                self.produced(*transition, produced);
            }
            NetEvent::Launched {
                transition,
                consumed,
            } => {
                self.flash_group(LayoutNode::Transition(*transition));
                self.consumed(*transition, consumed);
            }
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
                for (place, token, nth) in
                    by_edge(self.index, *transition, GhostSide::Input, consumed)
                {
                    if *restored {
                        // Back at the front of their places with the ids
                        // they had: travel back from the transition along
                        // their input edge, or stay put if a sequential
                        // `step` never moved them.
                        self.arrive(place, token, Some((*transition, GhostSide::Input, nth)));
                    } else {
                        self.depart(place, token, *transition, nth);
                    }
                }
                if let Some(&entity) = self.index.transitions.get(transition) {
                    self.commands.entity(entity).insert(Flash::default());
                }
                self.flash_group(LayoutNode::Transition(*transition));
            }
            NetEvent::Added { place, token } => self.arrive(*place, *token, None),
            NetEvent::Removed { place, token } => self.vanish(*place, *token),
            // Something happened inside a token's net (a net in process
            // says so as it happens): its count is read again. A port's
            // token has no disc out here, and its id is its subnet's.
            NetEvent::Mutated { place, token } | NetEvent::Nested { place, token, .. } => {
                if !self.index.windows.contains(place)
                    && let Some(&entity) = self.index.tokens.get(token)
                {
                    self.commands.entity(entity).insert(StaleLabel);
                }
            }
            // Something happened inside the subnet of a subnet place, told
            // in the subnet's own ids: its box flashes, and its ports light
            // up. Their counts are read from the net, which sees the ports.
            NetEvent::Subnet { place, event, .. } => self.subnet_event(*place, event),
            // `Toggled` is read straight off the net when the transition's
            // state is derived; `ParamChanged` names a type, not a node; and
            // `Event` is `#[non_exhaustive]`.
            _ => {}
        }
    }
}

/// Whether `event` is a transition firing, here or in a net inside, at any
/// depth: what flashes a subnet place's box.
pub(crate) fn fires(event: &NetEvent) -> bool {
    match event {
        NetEvent::Fired { .. } | NetEvent::Launched { .. } | NetEvent::Failed { .. } => true,
        NetEvent::Subnet { event, .. } | NetEvent::Nested { event, .. } => fires(event),
        _ => false,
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
        Has<Entering>,
        Option<&ViaGhost>,
        Option<&TokenView>,
    )>,
) {
    for (entity, mut tween, mut transform, departing, entering, via, token) in &mut tweens {
        tween.elapsed += time.delta();
        let z = transform.translation.z;
        transform.translation = tween.position().extend(z);
        if tween.is_finished() {
            if departing || entering {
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

/// Times out the failure flashes, the flashes of the boxes whose subnets
/// fired, and those of the closed groups' boxes.
fn tick_flash(
    mut commands: Commands,
    time: Res<Time>,
    mut flashing: Query<(Entity, &mut Flash)>,
    mut boxes: Query<(Entity, &mut SubnetFlash)>,
    mut groups: Query<(Entity, &mut GroupFlash)>,
) {
    for (entity, mut flash) in &mut groups {
        flash.0.tick(time.delta());
        if flash.0.is_finished() {
            commands.entity(entity).remove::<GroupFlash>();
        }
    }
    for (entity, mut flash) in &mut flashing {
        flash.0.tick(time.delta());
        if flash.0.is_finished() {
            commands.entity(entity).remove::<Flash>();
        }
    }
    for (entity, mut flash) in &mut boxes {
        flash.0.tick(time.delta());
        if flash.0.is_finished() {
            commands.entity(entity).remove::<SubnetFlash>();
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
