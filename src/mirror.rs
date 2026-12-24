//! The headless half: the net as a resource, the run modes, and the event
//! mirror that keeps the view entities equal to the net and animates tokens
//! between places.
//!
//! Nothing here touches a window, a mesh or a font, so [`MirrorPlugin`] runs
//! under `MinimalPlugins` and every rule it enforces is testable without one.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use bevy::prelude::*;
use petritype::{
    Count, Does, Event as NetEvent, FailureKind, FiringId, InputToken, Net, PlaceId, PlacedToken,
    Removal, TokenId, TransitionId,
};
use petritype_layout::{
    ArrowEnd, GhostSide, Layout, LayoutNode, LayoutTransition, PlaceKind, Point,
};

use crate::convert::ToBevy;
use crate::filter;
use crate::groups::{self, ClosedGroups, GroupsAtStart};
use crate::inner_views;
use crate::local_views::{self, LocalViews};
use crate::pane;
use crate::reader::{
    self, ArcSummary, Epoch, NetEvents, NetReader, NetView, PlaceSummary, ReachSummary,
    SubnetActivity, TransitionSummary,
};
use crate::remote::{self, RemoteNet};
use crate::reset::{self, ResetNet};
use crate::route;
use crate::run::{
    self, Executor, FiringPhase, Generation, HeldFailures, Launches, Pace, RunMode, Stepper,
    ViewMode,
};
use crate::selection;
use crate::view::{
    ArcView, ArcViewKind, Departing, Entering, Fan, FilteredOut, Flash, FlashAfter, GhostBeside,
    GhostView, GroupFlash, GroupView, HeldMark, InPane, InputArc, InputDoes, NetCaption,
    PlaceFlash, PlaceLine, PlaceState, PlaceView, ReachArrow, ReachCellView, SubnetFlash, TakenBy,
    TokenFill, TokenOverflow, TokenView, TransitionState, TransitionView, Tween, ViaGhost,
    ViewFilter, ViewIndex,
};
use crate::viewer_log::{self, LogSettings, SaveLog, ViewerLog};
use crate::waiting::Ready;

/// The z a place or transition is drawn at.
pub(crate) const NODE_Z: f32 = 0.0;
/// The z a port's circle is drawn at: in front of its subnet place's box.
pub(crate) const PORT_Z: f32 = 0.1;
/// The z a token is drawn at: in front of the place holding it and of the
/// transition absorbing it.
pub(crate) const TOKEN_Z: f32 = 2.0;
/// The z an arc entity sits at: behind everything else.
pub(crate) const ARC_Z: f32 = -1.0;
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
/// default, the layout's own but with its ghosts far enough from their
/// transitions for the marks of an arc to one (DESIGN §3.10); insert one
/// with the layout's configuration set before the app runs, and the mirror
/// computes the positions with it whenever it builds the view, with the
/// groups the net declares (DESIGN §3.13):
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
#[derive(Resource, Debug, Clone, PartialEq, Deref, DerefMut)]
pub struct LayoutRes(
    /// The layout: its configuration, and what it last computed.
    pub Layout,
);

impl Default for LayoutRes {
    /// The layout's defaults, with the ghost gap an arc to a ghost needs
    /// for its marks and a whole period of its line.
    fn default() -> Self {
        let mut layout = Layout::default();
        layout.ghost_gap = crate::arcs::ghost_gap();
        LayoutRes(layout)
    }
}

/// The places whose token stacks changed this frame and must be laid out
/// again.
#[derive(Resource, Debug, Default)]
pub(crate) struct DirtyPlaces(pub(crate) HashSet<PlaceId>);

/// The token entities whose label, or inner count, the net has changed
/// under them: a replace (`Mutated`), which may have changed their keys
/// too, or something done inside a net a token carries (`Nested`).
#[derive(Component, Debug)]
pub(crate) struct StaleLabel;

/// A token entity that appeared from outside the net (seeded, `put`, ...)
/// and has no position yet, or one the token filter shows again: it snaps
/// into its slot instead of travelling.
#[derive(Component, Debug)]
pub(crate) struct Unplaced;

/// A token entity coming out of a transition whose firing's inputs may
/// still be travelling to it: its first move waits this long, so that the
/// firing plays as in, then out, or in, then back (DESIGN §4.4).
#[derive(Component, Debug)]
pub(crate) struct Held(Duration);

/// A token entity that has just come out of a transition, with the route it
/// takes from there along the drawn arrow ([`route::route_out`]): its first
/// move follows it, on to its slot once the layout pass knows the slot
/// (DESIGN §3.8).
#[derive(Component, Debug)]
pub(crate) struct Inbound(Vec<Vec2>);

/// A token passed on whose disc was still on its way in to the transition:
/// its [`Inbound`] route begins with the rest of that way, which takes the
/// place of the wait a token coming out of the transition has ([`Held`]),
/// and so adds that wait to its move.
#[derive(Component, Debug)]
pub(crate) struct Onward(Duration);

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
    /// For a net in process, land what has returned, then launch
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
            .init_resource::<crate::abandoned::Abandoned>()
            .init_resource::<Pace>()
            .init_resource::<Executor>()
            .init_resource::<Stepper>()
            .init_resource::<ViewerLog>()
            .init_resource::<LogSettings>()
            .init_resource::<Launches>()
            .init_resource::<HeldFailures>()
            .init_resource::<run::ClockSleep>()
            .init_resource::<run::SpawnerSeenTo>()
            .init_resource::<Generation>()
            .init_resource::<ViewIndex>()
            .init_resource::<LayoutRes>()
            .init_resource::<BoxSizes>()
            .init_resource::<ViewFilter>()
            .init_resource::<GroupsAtStart>()
            .init_resource::<ViewMode>()
            .init_resource::<DirtyPlaces>()
            .init_resource::<LocalViews>()
            .add_message::<PetritypeEvent>()
            .add_message::<ResetNet>()
            .add_message::<SaveLog>()
            .add_message::<run::ClockRequest>()
            .add_systems(
                Startup,
                (
                    reader::check_source,
                    reader::keep_record.run_if(resource_exists::<NetRes>),
                    run::give_spawner.run_if(resource_exists::<NetRes>),
                    remote::pump.run_if(resource_exists::<RemoteNet>),
                    build_view,
                    // What the first frame's lines or the log handed over
                    // told, which the next frame's would forget.
                    crate::abandoned::tell_late,
                )
                    .chain(),
            )
            .add_systems(
                Update,
                (
                    (
                        // A net swapped in since the last frame keeps its
                        // record too.
                        reader::keep_record.run_if(resource_exists::<NetRes>),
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
                        // For a net swapped in since the last frame, or
                        // built by the reset.
                        run::give_spawner.run_if(resource_exists::<NetRes>),
                        remote::drive::reset
                            .run_if(resource_exists::<RemoteNet>)
                            .run_if(run::interactive),
                        run::move_clock
                            .run_if(resource_exists::<NetRes>)
                            .run_if(run::interactive),
                        remote::drive::move_clock
                            .run_if(resource_exists::<RemoteNet>)
                            .run_if(run::interactive),
                        build_view,
                    )
                        .chain()
                        .in_set(MirrorSystems::Build),
                    (
                        run::catch_up.run_if(resource_exists::<NetRes>),
                        (run::activate, run::step)
                            .chain()
                            .after(run::catch_up)
                            .run_if(resource_exists::<NetRes>)
                            .run_if(run::interactive),
                        (remote::drive::activate, remote::drive::step)
                            .chain()
                            .run_if(resource_exists::<RemoteNet>)
                            .run_if(run::interactive),
                        run::discard_requests.run_if(run::read_only),
                    )
                        .in_set(MirrorSystems::Step),
                    (
                        // Again, for a canvas that changed net since: a
                        // descend or an ascend asked by the controls.
                        build_view,
                        mirror_events,
                        crate::abandoned::track,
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
                        run::release_failures,
                        tick_place_flash,
                        mirror_ghost_states,
                        derive_transition_states,
                        mark_held_tokens,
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
                            pane::mark_pane_held_tokens,
                            pane::note_outer_touches,
                            (inner_views::fetch_panel_token, inner_views::peek_selected)
                                .chain()
                                .run_if(resource_exists::<RemoteNet>),
                        )
                            .chain(),
                        // Once more, for a double-click that descended: the
                        // canvas is the net it shows at the end of a frame;
                        // and after the frame's last drain, the abandoned
                        // functions that went wrong as they ended.
                        (
                            build_view,
                            crate::abandoned::tell_late,
                            // What the frame told, for the viewer's log.
                            viewer_log::keep_lines,
                            viewer_log::save_log,
                        )
                            .chain(),
                    )
                        .chain()
                        .in_set(MirrorSystems::Refresh),
                )
                    .chain(),
            );
    }
}

/// Lays the net out, spawns one entity per place, transition, arc and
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
    mut boxes: ResMut<BoxSizes>,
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
        .chain(index.arcs.iter())
        .chain(index.cells.values())
        .chain(index.reaches.iter())
        .chain(index.groups.iter())
        .chain(index.ghosts.values())
        .chain(index.caption.iter())
        .copied()
        .chain(departing.iter())
    {
        commands.entity(entity).despawn();
    }
    dirty.0.clear();
    let shown = groups::shown_net(epoch, view.remote().and_then(RemoteNet::canvas_net));
    closed.follow(shown, view.groups(), *start);
    let least = boxes.least(layout.transition_size);
    *index = spawn_view(
        &mut commands,
        &view,
        &mut layout,
        least,
        &filter,
        closed.closed(),
        None,
    );
    *boxes = BoxSizes {
        configured: least,
        given: Some(layout.transition_size),
    };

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

/// The transition size the canvas's layout was configured with, and the
/// size its boxes' rows last made it ([`spawn_view`]): a size the layout
/// holds other than the one last given is a new configuration, set since.
/// A resource, since every instance of `build_view` reads and writes it.
#[derive(Resource, Debug, Default)]
pub(crate) struct BoxSizes {
    configured: Point,
    given: Option<Point>,
}

impl BoxSizes {
    /// The size the boxes start from before the guards widen them: the one
    /// configured, which is `held`, the layout's size now, unless `held` is
    /// the size last given.
    fn least(&self, held: Point) -> Point {
        if self.given == Some(held) {
            self.configured
        } else {
            held
        }
    }
}

/// Lays out the part of `view` the `filter` shows, with the groups the
/// net declares and those named in `closed` drawn closed, and spawns one
/// entity per place, transition, arc, ghost, group and token drawn,
/// returning the index of them (its epoch and filter left for the caller
/// to set). Each arc's entity carries what the arc declares
/// ([`ArcViewKind`]), which is what the drawing reads.
///
/// A node hidden in a closed group's box has no entity, nor do the tokens
/// of a place hidden there: the box is one entity, a [`GroupView`], and
/// each of its arrows one [`ArcView`], standing for every arc in one
/// direction between the box and one node or another box (DESIGN §3.13).
///
/// With a `root`, every entity is a child of it and carries [`InPane`]: a
/// pane's drawing of an inner view, which the canvas's systems leave
/// alone.
///
/// Every transition box is `least` made room in for the rows of the net's
/// boxes ([`transition_size`](crate::render::transition_size)), which the layout
/// is given as its transition size before it is computed, so that it
/// spaces the nodes for the boxes as drawn.
pub(crate) fn spawn_view(
    commands: &mut Commands,
    view: &NetView,
    layout: &mut Layout,
    least: Point,
    filter: &ViewFilter,
    closed: &BTreeSet<String>,
    root: Option<Entity>,
) -> ViewIndex {
    let mut index = ViewIndex {
        waiting: view.waiting_takes().into_iter().collect(),
        flying: view.in_flight_takes().into_iter().collect(),
        ..ViewIndex::default()
    };
    let in_pane = |entity: &mut EntityCommands| {
        if let Some(root) = root {
            entity.insert((InPane(root), ChildOf(root)));
        }
    };
    let places = view.places();
    // Whether the net shown declares itself exposed: how its places are
    // outlined, in every view of it.
    let exposed = view.is_exposed();
    // Every port of the net, shown or not: its tokens carry its subnet's
    // ids, which the net's own tokens may carry too, so none of them is
    // ever looked up by id among the net's (DESIGN §3.12).
    index.windows = places
        .iter()
        .filter(|place| place.is_window())
        .map(|place| place.id)
        .collect();
    let summaries = view.transitions();
    layout.transition_size =
        crate::render::transition_size(least, summaries.iter().map(crate::render::rows_of));
    let transitions: Vec<LayoutTransition> = summaries
        .iter()
        .map(TransitionSummary::layout_transition)
        .collect();
    let all_arcs = view.arcs();
    // Every arc, shown or not, for the arc a firing's token travels.
    index.arc_places = arc_places(&all_arcs);
    index.unknown_inputs = unknown_inputs(&all_arcs);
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
    let (places, transitions, arcs) = match shown(filter, &places, &transitions, &all_arcs) {
        Some(part) => {
            layout.compute_subgraph(
                part.0.iter().map(PlaceSummary::layout_place),
                part.1.iter().cloned(),
                part.2.iter().map(ArcSummary::layout_arc),
                all_arcs.iter().map(ArcSummary::layout_arc),
                &groups,
                filter.group_names().as_deref(),
            );
            part
        }
        None => {
            layout.compute_named(
                places.iter().map(PlaceSummary::layout_place),
                transitions.iter().cloned(),
                all_arcs.iter().map(ArcSummary::layout_arc),
                &groups,
            );
            (places, transitions, all_arcs)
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
        entity.insert(PlaceLine::of(summary, exposed));
        in_pane(&mut entity);
        let entity = entity.id();
        index.places.insert(*place, entity);
        index.place_order.push(*place);
        // Its cells, where the layout puts them, a port's in its box, drawn
        // over a box as the port is (DESIGN §3.16).
        for cell in layout.reach_cells(*place) {
            let mut entity = commands.spawn((
                ReachCellView {
                    place: *place,
                    name: cell.name.clone(),
                },
                Name::new(format!("cell {} of {name}", cell.name)),
                Transform::from_translation(cell.centre.to_bevy().extend(PORT_Z)),
            ));
            in_pane(&mut entity);
            index.cells.insert((*place, cell.name.clone()), entity.id());
        }
        // A port of a subnet place shows its count at its circle, and its
        // tokens, the subnet's, are not drawn out here.
        if summary.is_window() {
            continue;
        }

        for (k, token) in view.drawn_tokens(*place).into_iter().enumerate() {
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
            if let Some(colour) = view.fill(*place, token) {
                entity.insert(TokenFill(colour));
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

    // How each arc of the part is drawn, by its ends, for the closed
    // groups' arrows that stand for it: every arc's, two take arcs on one
    // place being two.
    let mut kinds: HashMap<(LayoutNode, LayoutNode), Vec<ArcViewKind>> = HashMap::new();
    for arc in &arcs {
        let (from, to, kind) = match (arc, arc.input()) {
            (_, Some(input)) => (
                LayoutNode::Place(arc.place()),
                LayoutNode::Transition(arc.transition()),
                ArcViewKind::Input(input),
            ),
            (ArcSummary::Output { .. }, None) => (
                LayoutNode::Transition(arc.transition()),
                LayoutNode::Place(arc.place()),
                ArcViewKind::Output,
            ),
            (ArcSummary::Input { .. }, None) => continue,
        };
        let ends = kinds.entry((from, to)).or_default();
        // Which of the arcs joining the two it is, in declaration order.
        let fan = Fan::of(layout, (from, to), ends.len());
        ends.push(kind);
        // An arc with an end hidden in a closed group's box is drawn as
        // one of its arrows, below, and one inside a box not at all.
        if layout.hidden_in(from).is_some() || layout.hidden_in(to).is_some() {
            continue;
        }
        let ghosted_arc = [from, to]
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
            ArcView {
                from: from_entity,
                to: to_entity,
                kind,
                back: layout.is_back_arc(from, to),
                // Its ends in two frames, or one in a frame and one among
                // the nodes in no group.
                cross_group: !ghosted_arc && layout.group_of(from) != layout.group_of(to),
                fan,
            },
            Name::new("arc"),
            Transform::from_xyz(0.0, 0.0, ARC_Z),
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.arcs.push(entity);
    }

    // Each arrow of a reach (DESIGN §3.16), between its transition and the
    // cell at the place that holds the nets: at the place's home, a
    // ghosted place's included, whose arcs are drawn at its ghosts. None
    // where the transition or the cell has no entity, hidden in a closed
    // group's box or out of the part shown; a closed group's arrows do not
    // stand for them.
    let mut arrows: Vec<(PlaceId, String, TransitionId, ArcViewKind)> = Vec::new();
    for arc in &arcs {
        let ArcSummary::Input {
            place,
            transition,
            does: InputDoes::Take,
            reaches,
            ..
        } = arc
        else {
            continue;
        };
        for reach in reaches {
            for kind in reach_kinds(reach) {
                arrows.push((*place, reach.place.clone(), *transition, kind));
            }
        }
    }
    // The arrows between one transition and one cell, fanned apart in the
    // order made, each by its slot counted from the transition toward the
    // cell, so that a put and a removal between the two are not drawn as
    // one.
    let mut between: HashMap<(TransitionId, PlaceId, &str), usize> = HashMap::new();
    for (place, cell, transition, _) in &arrows {
        *between.entry((*transition, *place, cell)).or_default() += 1;
    }
    let mut slots: HashMap<(TransitionId, PlaceId, &str), usize> = HashMap::new();
    for (place, cell, transition, kind) in &arrows {
        let key = (*transition, *place, cell.as_str());
        let count = between[&key];
        let slot = slots.entry(key).or_default();
        let nth = match kind {
            ArcViewKind::Output => *slot,
            _ => count - 1 - *slot,
        };
        *slot += 1;
        let (Some(&at), Some(&cell_entity)) = (
            index.transitions.get(transition),
            index.cells.get(&(*place, cell.clone())),
        ) else {
            continue;
        };
        let (from, to) = match kind {
            ArcViewKind::Output => (at, cell_entity),
            _ => (cell_entity, at),
        };
        let mut entity = commands.spawn((
            ReachArrow {
                place: *place,
                cell: cell.clone(),
                transition: *transition,
                arrow: ArcView {
                    from,
                    to,
                    kind: *kind,
                    back: false,
                    cross_group: layout.group_of(LayoutNode::Place(*place))
                        != layout.group_of(LayoutNode::Transition(*transition)),
                    fan: Fan { nth, count },
                },
            },
            Name::new("reach arrow"),
            Transform::from_xyz(0.0, 0.0, ARC_Z),
        ));
        in_pane(&mut entity);
        index.reaches.push(entity.id());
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
            ArcView {
                from,
                to,
                kind: merged_kind(
                    merged
                        .arcs
                        .iter()
                        .filter_map(|arc| kinds.get(arc))
                        .flatten(),
                ),
                back: merged.back,
                cross_group: !ghosted && part(&merged.from) != part(&merged.to),
                fan: Fan::LONE,
            },
            Name::new("closed group's arrow"),
            Transform::from_xyz(0.0, 0.0, ARC_Z),
        ));
        in_pane(&mut entity);
        let entity = entity.id();
        index.arcs.push(entity);
    }
    // How the net settles a conflict, one line under the drawing where it
    // departs from the default, centred under the nodes in the margin the
    // camera frames them with.
    let caption =
        crate::render::conflict_caption(&view.tie_break(), view.selector_name().as_deref());
    if let (Some(text), Some(nodes), Some(framed)) = (
        caption,
        layout.bounds(),
        crate::camera::framed_bounds(layout, index.place_order.iter().copied()),
    ) {
        let at = Vec2::new(
            nodes.to_bevy().center().x,
            framed.min.y + crate::render::CAPTION_DROP,
        );
        let mut entity = commands.spawn((
            NetCaption(text),
            Name::new("net caption"),
            Transform::from_translation(at.extend(NODE_Z)),
        ));
        in_pane(&mut entity);
        index.caption = Some(entity.id());
    }
    index
}

/// How the arrows of one reach entry are drawn (DESIGN §3.16), in order:
/// for what the transition function puts there, an output arc's, into the
/// cell; for what it removes there, an arc's that takes as many, out of it.
/// An entry that states no removal removes nothing, and one that states a
/// removal and no put puts nothing, so an entry has one arrow or both.
pub(crate) fn reach_kinds(reach: &ReachSummary) -> Vec<ArcViewKind> {
    let puts = reach.count.is_some() || reach.removes.is_none();
    let removes = reach
        .removes
        .map(|removal| ArcViewKind::Input(InputArc::new(InputDoes::Take, removal_count(removal))));
    puts.then_some(ArcViewKind::Output)
        .into_iter()
        .chain(removes)
        .collect()
}

/// The count an arc that takes would declare to be drawn with a removal's
/// marks: none for exactly one, the number for exactly that many, and for a
/// least with no most every token with that least, the hollow or filled
/// square or the boxed number. An input arc never has a most, so a removal
/// with one, and a form this version does not know, has no mark: it is
/// drawn as one token, and only the inspector says its numbers.
pub(crate) fn removal_count(removal: Removal) -> Count {
    match removal {
        Removal::Exactly(1) => Count::One,
        Removal::Exactly(count) => Count::Number(count),
        Removal::Range {
            at_least,
            at_most: None,
        } => Count::All { at_least },
        _ => Count::One,
    }
}

/// How a closed group's arrow is drawn, from the kinds of the arcs it
/// stands for: as they are when they are all alike (input arcs that
/// declare the same, what they do, how many and whether with a filter, or
/// output arcs), and plainly, [`ArcViewKind::Merged`], otherwise.
fn merged_kind<'a>(mut kinds: impl Iterator<Item = &'a ArcViewKind>) -> ArcViewKind {
    let Some(&first) = kinds.next() else {
        return ArcViewKind::Merged;
    };
    let alike = |kind: &ArcViewKind| match (first, kind) {
        (ArcViewKind::Input(a), ArcViewKind::Input(b)) => a == *b,
        (ArcViewKind::Output, ArcViewKind::Output) => true,
        _ => false,
    };
    if kinds.all(alike) {
        first
    } else {
        ArcViewKind::Merged
    }
}

/// The places, transitions and arcs a filter shows.
type Part = (Vec<PlaceSummary>, Vec<LayoutTransition>, Vec<ArcSummary>);

/// What a [`ViewFilter`] shows, as places, transitions and arcs in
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
    arcs: &[ArcSummary],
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
    let mine: Vec<ArcSummary> = arcs
        .iter()
        .filter(|arc| own.contains(&arc.transition()))
        .cloned()
        .collect();
    for arc in &mine {
        keep.insert(arc.place());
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

/// What a pass knows of a token entity it spawned, or sent on out of a
/// transition, whose components are not in the world yet.
pub(crate) struct Spawned {
    /// Where it starts out.
    at: Vec2,
    /// The arrow it is to take out of the transition that produced it, up
    /// to its place; empty for a token that snaps into its slot.
    inbound: Vec<Vec2>,
    /// How long it waits before it moves.
    hold: Duration,
}

/// The discs of taken tokens on their way in to their transitions, with the
/// firings that took them, their moves, and the panes they are drawn in.
pub(crate) type TakenDiscs<'w, 's> =
    Query<'w, 's, (&'static TakenBy, &'static Tween, Option<&'static InPane>), With<Departing>>;

/// Everything one pass of [`mirror_events`] writes through, gathered so
/// that the per-event helpers take one argument instead of eight.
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
    /// The way in to its transition of each token entity that departed
    /// during this pass: its [`Tween`] is not in the world yet.
    pub(crate) departed: HashMap<Entity, Vec<Vec2>>,
    /// The discs of taken tokens still on their way in to their
    /// transitions, the canvas's and the panes', by their firings.
    pub(crate) taken_discs: &'a TakenDiscs<'a, 'a>,
    /// Each disc sent in to a transition during this pass, by its firing,
    /// with how long it takes to get there: its [`Tween`] is not in the
    /// world yet.
    pub(crate) sent_in: Vec<(FiringId, Duration)>,
    /// How long a move started now takes.
    pub(crate) tween: Duration,
    /// How long a token a landing sends out of its transition waits before
    /// it moves: zero, except while a step's inputs may still be
    /// travelling (DESIGN §4.4), for the tokens of a remote firing whose
    /// landing came in the same pass as its launch outside Activate, and
    /// in a pane for those of any such firing. A failure's tokens wait for
    /// its own inputs instead ([`inputs_left`](Apply::inputs_left)).
    pub(crate) hold: Duration,
    /// The pane whose drawing this is, whose root every token spawned is a
    /// child of; `None` for the canvas.
    pub(crate) root: Option<Entity>,
}

/// The place of each of `arcs`, by its transition and side, in their
/// order: the order a firing's events number a transition's arcs on a
/// side in ([`ViewIndex::arc_places`]).
pub(crate) fn arc_places(arcs: &[ArcSummary]) -> HashMap<(TransitionId, GhostSide), Vec<PlaceId>> {
    let mut places: HashMap<(TransitionId, GhostSide), Vec<PlaceId>> = HashMap::new();
    for arc in arcs {
        let side = match arc {
            ArcSummary::Input { .. } => GhostSide::Input,
            ArcSummary::Output { .. } => GhostSide::Output,
        };
        places
            .entry((arc.transition(), side))
            .or_default()
            .push(arc.place());
    }
    places
}

/// The input arcs of `arcs` that do what this version does not know, by
/// their transition and their position among its input arcs
/// ([`ViewIndex::unknown_inputs`]).
pub(crate) fn unknown_inputs(arcs: &[ArcSummary]) -> HashSet<(TransitionId, usize)> {
    let mut seen: HashMap<TransitionId, usize> = HashMap::new();
    let mut unknown = HashSet::new();
    for arc in arcs {
        if let Some(input) = arc.input() {
            let k = seen.entry(arc.transition()).or_default();
            if input.does == InputDoes::Unknown {
                unknown.insert((arc.transition(), *k));
            }
            *k += 1;
        }
    }
    unknown
}

/// One arc a token travels, by its transition, its side and which of the
/// arcs between that transition and the token's place on that side it is,
/// from 0, in declaration order ([`Fan`]).
type TravelledArc = (TransitionId, GhostSide, usize);

/// What [`by_arc`] gives for a token: its place, the token, and which arc
/// it travels, `None` for none.
type ByArc = (PlaceId, TokenId, Option<usize>);

/// Each token of a firing of `transition` on `side`, `consumed` (or given
/// back) on the input side, `produced` on the output side, with the arc it
/// travels: the one its event names ([`ViewIndex::arc_travelled`],
/// protocol §5.1).
fn by_arc(
    index: &ViewIndex,
    transition: TransitionId,
    side: GhostSide,
    tokens: &[PlacedToken],
) -> Vec<ByArc> {
    tokens
        .iter()
        .map(|token| {
            let nth = index.arc_travelled(transition, (token.place, side, token.arc));
            (token.place, token.id, nth)
        })
        .collect()
}

impl Apply<'_, '_, '_> {
    /// Spawns the entity for a token that is now in `place`, unless it
    /// already has one. With `from`, it comes out of that transition along
    /// the arrow of the arc on that side ([`route::route_out`]): the output
    /// arc for a token the transition produced, the input arc backwards
    /// for one a failed firing gave back. It starts at the transition's
    /// centre and travels the arrow to its slot, after waiting
    /// [`hold`](Apply::hold). Without, or from a transition the view does
    /// not show, it snaps into its slot.
    ///
    /// Through a ghost of the place, the token travels the arrow to the
    /// ghost, and only then belongs to its slot.
    ///
    /// Across an arc with an end hidden in a closed group's box, the token
    /// travels the box's arrow instead ([`arrive_through_box`](Apply::arrive_through_box)).
    ///
    /// `from` names the arc as well: the `nth` of the arcs between the
    /// two on that side, in declaration order ([`TravelledArc`]). `firing`
    /// is the firing that placed it: a token that firing took goes on as
    /// the disc that went in.
    fn arrive(
        &mut self,
        place: PlaceId,
        token: TokenId,
        from: Option<TravelledArc>,
        firing: Option<FiringId>,
    ) {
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
            if let Some(arc) = from {
                self.enter_port(place, arc);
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
        // The same token coming out of the firing that took it, passed on
        // or given back: its own disc goes on, if it is still drawn.
        let taken = self.index.taken.remove(&token);
        if let (Some(firing), Some((took, entity)), Some(route)) = (firing, taken, &route)
            && took == firing
            && self.go_on(place, token, entity, route, via)
        {
            return;
        }
        self.spawn_arriving(place, token, route, via);
    }

    /// Sends the disc `entity` of a token on its way in to a transition on
    /// out of it along `route` into `place`, as the token it stands for:
    /// the rest of its way in first, then the way out, in one move that
    /// takes a move's time and the [`hold`](Apply::hold) the transition's
    /// other outputs wait. `false`, and nothing done, when the disc is no
    /// longer drawn: it reached the transition and was taken in.
    fn go_on(
        &mut self,
        place: PlaceId,
        token: TokenId,
        entity: Entity,
        route: &[Vec2],
        via: Option<Vec2>,
    ) -> bool {
        // The way it has left to go in.
        let rest = match (self.departed.get(&entity), self.transforms.get(entity)) {
            (Some(way), _) => way.clone(),
            (None, Ok((_, Some(tween)))) if !tween.is_finished() => tween.remaining(),
            _ => return false,
        };
        let at = rest.first().copied().unwrap_or_default();
        let inbound: Vec<Vec2> = rest
            .into_iter()
            .chain(route.iter().skip(1).copied())
            .collect();
        let label = self.view.label(place, token).unwrap_or_default();
        let mut disc = self.commands.entity(entity);
        disc.remove::<(Departing, Tween, TokenFill)>().insert((
            TokenView {
                id: token,
                place,
                label: label.clone(),
                inner_count: self.view.inner_count(place, token),
            },
            Name::new(format!("token {label}")),
            Inbound(inbound.clone()),
            Onward(self.hold),
        ));
        if let Some(colour) = self.view.fill(place, token) {
            disc.insert(TokenFill(colour));
        }
        if let Some(ghost) = via {
            disc.insert(ViaGhost(ghost));
        }
        self.departed.remove(&entity);
        self.spawned.insert(
            entity,
            Spawned {
                at,
                inbound,
                hold: Duration::ZERO,
            },
        );
        self.index.tokens.insert(token, entity);
        true
    }

    /// A token `transition` put into `place` (`side` being
    /// [`GhostSide::Output`]), or a failed firing gave back to it
    /// ([`GhostSide::Input`]), across an arc with an end hidden in a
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
        if let Some(colour) = self.view.fill(place, token) {
            entity.insert(TokenFill(colour));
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
    /// travelling from wherever it is now along the arrow of its input arc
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
    /// input arcs between the two, in declaration order; with no `nth`,
    /// taken by an arc no token travels, it vanishes where it is.
    fn depart(
        &mut self,
        place: PlaceId,
        token: TokenId,
        (firing, transition): (FiringId, TransitionId),
        nth: Option<usize>,
    ) {
        let Some(nth) = nth else {
            self.vanish(place, token);
            return;
        };
        // A port's tokens have no discs, nor do a hidden place's: one taken
        // leaves from the port's circle, or the box's edge, along the arrow.
        if self.index.windows.contains(&place)
            || self.layout.hidden_in(LayoutNode::Place(place)).is_some()
        {
            self.leave_unseen(place, token, (firing, transition), nth);
            return;
        }
        self.dirty.0.insert(place);
        let Some(entity) = self.index.tokens.remove(&token) else {
            return;
        };
        // The place is drawn, so the arc is a box's arrow when a box hides
        // the transition.
        let boxed = route::through_box(self.layout, place, transition);
        if self.layout.position_of_transition(transition).is_none() && !boxed {
            self.commands.entity(entity).despawn();
            return;
        }
        let ghost = route::ghost_beside(self.layout, place, transition, GhostSide::Input);
        // The way it still has to go to reach its place, and how long it
        // has yet to wait before going.
        // One this pass spawned or sent on is read from the pass, its
        // components not being in the world yet.
        let (mut route, wait) = match (
            ghost,
            self.spawned.get(&entity),
            self.transforms.get(entity),
        ) {
            (Some(ghost), ..) => (vec![ghost], Duration::ZERO),
            (None, Some(spawned), _) if !spawned.inbound.is_empty() => {
                (spawned.inbound.clone(), spawned.hold)
            }
            (None, Some(spawned), _) => (vec![spawned.at], Duration::ZERO),
            (None, None, Ok((_, Some(tween)))) if !tween.is_straight() && !tween.is_finished() => {
                (tween.remaining(), tween.delay.saturating_sub(tween.elapsed))
            }
            (None, None, Ok((transform, _))) => {
                (vec![transform.translation.truncate()], Duration::ZERO)
            }
            (None, None, Err(_)) => (vec![Vec2::ZERO], Duration::ZERO),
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
        self.sent_in.push((firing, wait + self.tween));
        self.index.taken.insert(token, (firing, entity));
        self.departed.insert(entity, route.clone());
        self.spawned.remove(&entity);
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
                Onward,
            )>()
            .insert((
                Departing { transition, token },
                TakenBy(firing),
                Tween::along(route, self.tween).delayed(wait),
            ));
        if ghost.is_some() {
            entity.insert(Transform::from_translation(from.extend(TOKEN_Z)));
        }
    }

    /// Despawns the entity for a token taken out from outside the net, or
    /// by an arc no token travels.
    fn vanish(&mut self, place: PlaceId, token: TokenId) {
        if self.index.windows.contains(&place) {
            return;
        }
        self.dirty.0.insert(place);
        if let Some(entity) = self.index.tokens.remove(&token) {
            self.commands.entity(entity).despawn();
        }
    }

    /// A token travelling out of the transition of `arc` along its arrow
    /// into the circle of the port `place`, where it goes out of sight
    /// ([`Entering`]): the output arc for a produced token, an input arc
    /// backwards for one a failed firing gave back. Nothing without an
    /// arrow to travel.
    fn enter_port(&mut self, place: PlaceId, (transition, side, nth): TravelledArc) {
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

    /// A token taken by the firing `firing` of `transition` from `place`,
    /// whose tokens the view does not draw: a port's circle (DESIGN §3.12),
    /// or a place hidden in a closed group's box (DESIGN §3.13). It leaves
    /// the circle, or the edge of the box, along the arrow to the
    /// transition's centre, or to the edge of the box hiding the
    /// transition, as a [`Departing`] token, which a step waits for as for
    /// any other. Between two nodes of one box nothing travels.
    fn leave_unseen(
        &mut self,
        place: PlaceId,
        token: TokenId,
        (firing, transition): (FiringId, TransitionId),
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
        self.sent_in.push((firing, self.tween));
        let start = route.first().copied().unwrap_or_default();
        let mut entity = self.commands.spawn((
            Departing { transition, token },
            TakenBy(firing),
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
            NetEvent::Reserved { tokens, .. }
            | NetEvent::Launched {
                tokens: Some(tokens),
                ..
            } => (
                self::taken(tokens).into_iter().map(|(p, _)| p).collect(),
                Vec::new(),
            ),
            NetEvent::Landed { produced, .. } => (
                Vec::new(),
                produced.iter().map(|token| token.place).collect(),
            ),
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

    /// The tokens the firing `firing` of `transition` took leave for it.
    fn consumed(
        &mut self,
        (firing, transition): (FiringId, TransitionId),
        consumed: &[PlacedToken],
    ) {
        for (place, token, nth) in by_arc(self.index, transition, GhostSide::Input, consumed) {
            self.depart(place, token, (firing, transition), nth);
            self.highlight(place, PlaceState::InputSelected);
        }
    }

    /// The tokens the firing `firing` of `transition` produced arrive.
    fn produced(
        &mut self,
        (firing, transition): (FiringId, TransitionId),
        produced: &[PlacedToken],
    ) {
        for (place, token, nth) in by_arc(self.index, transition, GhostSide::Output, produced) {
            let from = nth.map(|nth| (transition, GhostSide::Output, nth));
            self.arrive(place, token, from, Some(firing));
            self.highlight(place, PlaceState::OutputSelected);
        }
        self.done_with(firing);
    }

    /// Forgets the discs of what the firing `firing` took once it has
    /// landed or failed: what it did not send on is gone with it.
    fn done_with(&mut self, firing: FiringId) {
        self.index.taken.retain(|_, (took, _)| *took != firing);
    }
}

/// Drains the source's event log and applies every change to the view.
///
/// This is the whole update channel: O(changes) per frame, never O(state).
///
/// Under a Fire or a Step whose inputs may still be travelling (the stepper
/// is [`Requested`](FiringPhase::Requested) or
/// [`Absorbing`](FiringPhase::Absorbing)), the tokens a firing sends out of
/// its transition wait for the inputs' travel time before they move: a
/// fast firing can land in the same frame it launched, and the playback
/// still reads as in, then out (DESIGN §4.4).
///
/// So do those of a remote firing nobody here asked for whose landing comes
/// in the same pass as its launch, paired by the firing's id: a net whose
/// program fires it itself, or that another viewer steps. Under Activate
/// they do not wait, as nothing does there.
///
/// The tokens a failure gives back wait, in every mode, until the tokens
/// its firing took are in, and the failure flashes then: it plays as in,
/// then back.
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
    (transforms, taken_discs): (
        Query<(&'static Transform, Option<&'static Tween>)>,
        TakenDiscs,
    ),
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
        FiringPhase::Requested | FiringPhase::Absorbing
    );
    let hold = if inputs_travelling {
        tween
    } else {
        Duration::ZERO
    };
    let together_hold = if view.remote().is_some() && *mode != RunMode::Activate {
        tween
    } else {
        hold
    };
    let launched = launched_in(&events);
    let mut apply = Apply {
        commands: &mut commands,
        index: &mut index,
        dirty: &mut dirty,
        layout: &layout,
        view: &view,
        transforms: &transforms,
        highlights: Vec::new(),
        spawned: HashMap::new(),
        departed: HashMap::new(),
        taken_discs: &taken_discs,
        sent_in: Vec::new(),
        tween,
        hold,
        root: None,
    };
    for event in events {
        apply.hold = if ends_one_of(&event, &launched) {
            together_hold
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

    /// How long until every token the firing `firing` took is in at its
    /// transition: the most time any of its discs still on the way in has
    /// left, those sent in this pass among them; zero when none is.
    fn inputs_left(&self, firing: FiringId) -> Duration {
        let drawn = self
            .taken_discs
            .iter()
            .filter(|(by, _, pane)| by.0 == firing && pane.map(|pane| pane.0) == self.root)
            .map(|(_, tween, _)| tween.time_left());
        self.sent_in
            .iter()
            .filter(|(by, _)| *by == firing)
            .map(|(_, left)| *left)
            .chain(drawn)
            .max()
            .unwrap_or_default()
    }

    /// Flashes `transition` for a failure, or the box of the closed group
    /// hiding it, once `wait` is over: when the tokens its firing took are
    /// in.
    fn flash_failure(&mut self, transition: TransitionId, wait: Duration) {
        let group = self
            .layout
            .hidden_in(LayoutNode::Transition(transition))
            .and_then(|group| self.index.by_group.get(group));
        let flashes = self
            .index
            .transitions
            .get(&transition)
            .map(|&entity| (entity, false))
            .into_iter()
            .chain(group.map(|&entity| (entity, true)));
        for (entity, group) in flashes {
            let mut entity = self.commands.entity(entity);
            match (wait.is_zero(), group) {
                (true, false) => entity.insert(Flash::default()),
                (true, true) => entity.insert(GroupFlash::default()),
                (false, _) => entity.insert(FlashAfter::new(wait, group)),
            };
        }
    }

    /// Applies one event to the drawing. A launch's tokens taken leave for
    /// its transition, and those it reads stay where they are; its landing
    /// or failure, paired with it by the firing's id, sends its tokens out.
    pub(crate) fn event(&mut self, event: &NetEvent) {
        match event {
            // A reservation's tokens stay drawn where they stood, held,
            // until its launch, which sends them in.
            NetEvent::Reserved { firing, tokens, .. } => {
                self.index.waiting.insert(*firing, taken_by_arc(tokens));
            }
            NetEvent::Launched {
                firing,
                transition,
                tokens,
                ..
            } => {
                self.flash_group(LayoutNode::Transition(*transition));
                let took = match tokens {
                    Some(tokens) => taken_by_arc(tokens),
                    None => self.index.waiting.remove(firing).unwrap_or_default(),
                };
                self.consumed((*firing, *transition), &took);
                self.index.flying.insert(*firing, took);
            }
            // A try that failed while tries remain: its tokens come back out
            // of the transition as a failure's do, and stay drawn where they
            // stood, held, as a reservation's are, until its next try sends
            // them in. The failure of the try flashes.
            NetEvent::TryFailed {
                firing, transition, ..
            } => {
                let took = self.index.flying.remove(firing).unwrap_or_default();
                let wait = self.inputs_left(*firing);
                let hold = std::mem::replace(&mut self.hold, wait);
                for (place, token, nth) in by_arc(self.index, *transition, GhostSide::Input, &took)
                {
                    let from = nth.map(|nth| (*transition, GhostSide::Input, nth));
                    self.arrive(place, token, from, None);
                }
                self.hold = hold;
                self.done_with(*firing);
                self.index.waiting.insert(*firing, took);
                self.flash_failure(*transition, wait);
            }
            // Its next try: what it kept goes in, as a reservation's launch
            // sends it.
            NetEvent::TryLaunched {
                firing, transition, ..
            } => {
                self.flash_group(LayoutNode::Transition(*transition));
                let took = self.index.waiting.remove(firing).unwrap_or_default();
                self.consumed((*firing, *transition), &took);
                self.index.flying.insert(*firing, took);
            }
            NetEvent::Landed {
                firing,
                transition,
                produced,
                ..
            } => {
                self.index.flying.remove(firing);
                self.produced((*firing, *transition), produced);
            }
            NetEvent::Failed {
                firing,
                transition,
                kind,
                put_back,
                ..
            } => {
                // In, then back: a disc still on its way in goes on to the
                // transition, and the tokens come back out of it once the
                // last is in, as a landing's come out, along their input
                // arcs, with the ids they had, to where they stood (their
                // slots are the net's order, read when the place is laid
                // out, `place_tokens`). The failure flashes then.
                // A reservation, or a firing between tries, that a cancel
                // or its deadline ended leaves its tokens where they are
                // drawn: they are free again.
                self.index.waiting.remove(firing);
                self.index.flying.remove(firing);
                let wait = self.inputs_left(*firing);
                let hold = std::mem::replace(&mut self.hold, wait);
                for (place, token, nth) in
                    by_arc(self.index, *transition, GhostSide::Input, put_back)
                {
                    let from = nth.map(|nth| (*transition, GhostSide::Input, nth));
                    self.arrive(place, token, from, None);
                }
                self.hold = hold;
                self.done_with(*firing);
                // A firing a reset or a load cancelled is no failure of the
                // net's own: its tokens go back, and nothing flashes.
                if *kind != FailureKind::Cancelled {
                    self.flash_failure(*transition, wait);
                }
            }
            NetEvent::Added { place, token, .. } => self.arrive(*place, *token, None, None),
            NetEvent::Removed { place, token, .. } => self.vanish(*place, *token),
            // Something happened inside a token's net (a net in process
            // says so as it happens): its count is read again. A port's
            // token has no disc out here, and its id is its subnet's.
            NetEvent::Mutated { place, token, .. } | NetEvent::Nested { place, token, .. } => {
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
            // `Switched` is read straight off the net when the transition's
            // state is derived; `ParamChanged` names a type, not a node; and
            // `Event` is `#[non_exhaustive]`.
            _ => {}
        }
    }
}

/// Whether `event` is a transition firing, here or in a net inside, at any
/// depth: what flashes a subnet place's box. A try launched or failed is.
pub(crate) fn fires(event: &NetEvent) -> bool {
    match event {
        NetEvent::Launched { .. }
        | NetEvent::Failed { .. }
        | NetEvent::TryFailed { .. }
        | NetEvent::TryLaunched { .. } => true,
        NetEvent::Subnet { event, .. } | NetEvent::Nested { event, .. } => fires(event),
        _ => false,
    }
}

/// The tokens a launch took out of their places, not those it reads, and
/// where they were.
pub(crate) fn taken(tokens: &[InputToken]) -> Vec<(PlaceId, TokenId)> {
    tokens
        .iter()
        .filter(|token| token.does == Does::Take)
        .map(|token| (token.place, token.id))
        .collect()
}

/// The tokens a firing took, not those it read, each with the input arc
/// that took it, as a [`Failed`](NetEvent::Failed) lists them put back.
pub(crate) fn taken_by_arc(tokens: &[InputToken]) -> Vec<PlacedToken> {
    tokens
        .iter()
        .filter(|token| token.does == Does::Take)
        .map(|token| PlacedToken {
            arc: token.arc,
            place: token.place,
            id: token.id,
        })
        .collect()
}

/// Tokens a firing placed, produced or put back, and where they are.
pub(crate) fn placed(tokens: &[PlacedToken]) -> Vec<(PlaceId, TokenId)> {
    tokens.iter().map(|token| (token.place, token.id)).collect()
}

/// For tests: a launch's tokens, each taken by the input arc of its
/// position, as one token an arc in the order declared takes them.
#[cfg(test)]
pub(crate) fn takes(tokens: &[(PlaceId, TokenId)]) -> Vec<InputToken> {
    tokens
        .iter()
        .enumerate()
        .map(|(arc, &(place, id))| InputToken {
            arc,
            place,
            id,
            does: Does::Take,
        })
        .collect()
}

/// For tests: tokens a firing placed, each by the arc of its position, as
/// one token an arc in the order declared places them.
#[cfg(test)]
pub(crate) fn puts(tokens: &[(PlaceId, TokenId)]) -> Vec<PlacedToken> {
    tokens
        .iter()
        .enumerate()
        .map(|(arc, &(place, id))| PlacedToken { arc, place, id })
        .collect()
}

/// The firings `events` launch.
pub(crate) fn launched_in(events: &[NetEvent]) -> HashSet<FiringId> {
    events
        .iter()
        .filter_map(|event| match event {
            NetEvent::Launched { firing, .. } => Some(*firing),
            _ => None,
        })
        .collect()
}

/// Whether `event` lands or fails one of the firings `launched`.
pub(crate) fn ends_one_of(event: &NetEvent, launched: &HashSet<FiringId>) -> bool {
    match event {
        NetEvent::Landed { firing, .. } | NetEvent::Failed { firing, .. } => {
            launched.contains(firing)
        }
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

/// Re-reads one token's label, inner count and fill from `net`.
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
    match net.fill(view.place, view.id) {
        Some(colour) => {
            entity.insert(TokenFill(colour));
        }
        None => {
            entity.remove::<TokenFill>();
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
        Option<&'static Onward>,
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
/// ([`FilteredOut`]) waits at the place's centre, as one past the tokens
/// its place draws does.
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
        for token in net.drawn_tokens(place) {
            let Some(&entity) = index.tokens.get(&token) else {
                continue;
            };
            let Ok((
                mut transform,
                tween,
                held,
                unplaced,
                overflow,
                via,
                filtered,
                inbound,
                onward,
            )) = tokens.get_mut(entity)
            else {
                continue;
            };
            let mut entity = commands.entity(entity);
            if held.is_some() {
                entity.remove::<Held>();
            }
            let delay = held.map_or(Duration::ZERO, |Held(delay)| *delay);
            let here = transform.translation.truncate();
            // The route out of the transition, from where the token is,
            // with the rest of its way in first for one that went on
            // before it got there.
            let longer = onward.map_or(Duration::ZERO, |Onward(hold)| *hold);
            let route = |end: Option<Vec2>| {
                let rest = inbound.map_or(&[][..], |Inbound(route)| route.get(1..).unwrap_or(&[]));
                Tween::along(
                    [here].into_iter().chain(rest.iter().copied()).chain(end),
                    duration + longer,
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
                    entity.insert(tween).remove::<(Inbound, Onward)>();
                }
                continue;
            }
            if filtered {
                // Hidden by the token filter: parked at the centre, without
                // a slot, until it is shown again and snaps into one.
                transform.translation = centre.extend(TOKEN_Z);
                entity.remove::<(Tween, Unplaced, TokenOverflow, Inbound, Onward)>();
                continue;
            }
            let slot = layout.position_of_token(place, k).map(ToBevy::to_bevy);
            k += 1;
            let Some(slot) = slot else {
                // Not drawn: park it at the centre, out of everyone's way.
                transform.translation = centre.extend(TOKEN_Z);
                entity.remove::<(Tween, Unplaced, Inbound, Onward)>();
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
                entity.remove::<(Tween, Unplaced, Inbound, Onward)>();
                continue;
            }
            if inbound.is_some() {
                entity
                    .insert(route(Some(slot)))
                    .remove::<(Inbound, Onward)>();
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
/// fired, and those of the closed groups' boxes, and starts each failure's
/// flash held until its firing's tokens are in.
fn tick_flash(
    mut commands: Commands,
    time: Res<Time>,
    mut held: Query<(Entity, &mut FlashAfter)>,
    mut flashing: Query<(Entity, &mut Flash)>,
    mut boxes: Query<(Entity, &mut SubnetFlash)>,
    mut groups: Query<(Entity, &mut GroupFlash)>,
) {
    for (entity, mut after) in &mut held {
        after.left.tick(time.delta());
        if after.left.is_finished() {
            let mut entity = commands.entity(entity);
            entity.remove::<FlashAfter>();
            if after.group {
                entity.insert(GroupFlash::default());
            } else {
                entity.insert(Flash::default());
            }
        }
    }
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

/// Times out the place highlights — except during a Fire or a Step, which
/// clears its own when its animation is over.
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

/// The firable transitions and those enabled and not launching,
/// recomputed only when the net's state has moved: finding them runs the
/// guards and the priorities, and the version moves on every event that
/// could change their answer. A remote net's sets move with its `enabled`
/// notifications as well.
#[derive(Debug, Default)]
struct ReadyCache {
    key: Option<(Epoch, crate::reader::EnabledKey)>,
    ready: Ready,
}

/// Works out how each transition is drawn, from the net and the stepper.
///
/// See [`TransitionState`] for the order of precedence. Writes only what
/// changed, so `Changed<TransitionView>` means a restyle is due.
fn derive_transition_states(
    net: NetReader,
    stepper: Res<Stepper>,
    mut cache: Local<ReadyCache>,
    mut transitions: Query<(&mut TransitionView, Has<Flash>), Without<InPane>>,
) {
    let net = net.view();
    // The epoch too: after a reset, a fresh net starts its counters at zero
    // again. A remote net is told its firable set apart from the version,
    // so its key carries both.
    let key = (net.epoch(), net.enabled_key());
    if cache.key != Some(key) {
        cache.ready = Ready::of(&net);
        cache.key = Some(key);
    }
    let chosen = match stepper.phase() {
        FiringPhase::Absorbing | FiringPhase::Settling => stepper.transitions(),
        _ => Vec::new(),
    };
    for (mut view, failed) in &mut transitions {
        let state = transition_state(&net, view.id, failed, &chosen, &cache.ready);
        if view.state != state {
            view.state = state;
        }
    }
}

/// Marks each token of the canvas a firing holds, and unmarks one no
/// longer held ([`HeldMark`]): read again when the net has moved, or a
/// token entity is new.
fn mark_held_tokens(
    mut commands: Commands,
    net: NetReader,
    mut seen: Local<Option<crate::reader::EnabledKey>>,
    tokens: Query<(Entity, &TokenView, Option<&HeldMark>), Without<InPane>>,
    fresh: Query<(), (Added<TokenView>, Without<InPane>)>,
) {
    let net = net.view();
    let key = net.enabled_key();
    if *seen == Some(key) && fresh.is_empty() {
        return;
    }
    *seen = Some(key);
    let names: HashMap<String, TransitionId> = net
        .transitions()
        .into_iter()
        .map(|summary| (summary.name, summary.id))
        .collect();
    for (entity, view, marked) in &tokens {
        let holders = net.token_holders(view.place, view.id);
        let mark = HeldMark::of(&holders, |name| names.get(name).copied());
        if mark.as_ref() == marked {
            continue;
        }
        match mark {
            Some(mark) => commands.entity(entity).insert(mark),
            None => commands.entity(entity).remove::<HeldMark>(),
        };
    }
}

/// How a transition is drawn: a failure flash first, then being one the
/// Fire or Step under way launched (`chosen`), then in flight, then having
/// a firing reserved or between tries, which waits as a reservation does,
/// then its switch, then whether it is enabled
/// and not launching, then whether it is firable, as `ready` says: an
/// enabled transition that one of higher priority holds back, or a firable
/// one waiting for a free token, is drawn waiting.
pub(crate) fn transition_state(
    net: &NetView,
    transition: TransitionId,
    failed: bool,
    chosen: &[TransitionId],
    ready: &Ready,
) -> TransitionState {
    if failed {
        TransitionState::Failed
    } else if chosen.contains(&transition) {
        TransitionState::Selected
    } else if net.is_in_flight(transition) {
        TransitionState::Running
    } else if net.is_reserved(transition) || net.is_between_tries(transition) {
        TransitionState::Reserved
    } else if !net.is_switched_on(transition) {
        TransitionState::SwitchedOff
    } else if ready.waiting.contains_key(&transition) {
        TransitionState::Waiting
    } else if ready.firable.contains(&transition) {
        TransitionState::Enabled
    } else {
        TransitionState::Idle
    }
}

#[cfg(test)]
mod tests {
    use petritype::Count;

    use super::*;
    use crate::view::{InputArc, InputDoes};

    /// Each reach entry's arrows (DESIGN §3.16): one into the cell for an
    /// entry that puts, as an output arc, and one out of it for one that
    /// removes, as an arc that takes as many; an entry that states a
    /// removal and no put has the second alone, one that states nothing or
    /// only a put the first alone. A removal's number has the marks an
    /// input arc of it has: none for exactly one, the number for exactly
    /// more, the square or the boxed number for a least alone; a removal
    /// with a most has none, an input arc having no mark for a most.
    #[test]
    fn a_reach_entry_has_an_arrow_for_what_it_puts_and_one_for_what_it_removes() {
        use petritype::OutputCount;

        let put = ArcViewKind::Output;
        let removes = |count| ArcViewKind::Input(InputArc::new(InputDoes::Take, count));
        let range = |at_least, at_most| Removal::Range { at_least, at_most };
        let entry = |count: Option<OutputCount>, removal: Option<Removal>| {
            reach_kinds(&ReachSummary::new("Door", count, None, removal))
        };
        assert_eq!(entry(None, None), [put]);
        assert_eq!(entry(Some(OutputCount::Exactly(2)), None), [put]);
        assert_eq!(
            entry(None, Some(Removal::Exactly(1))),
            [removes(Count::One)]
        );
        assert_eq!(
            entry(Some(OutputCount::ONE), Some(Removal::Exactly(1))),
            [put, removes(Count::One)]
        );
        for (removal, count) in [
            (Removal::Exactly(1), Count::One),
            (Removal::Exactly(3), Count::Number(3)),
            (range(0, None), Count::All { at_least: 0 }),
            (range(1, None), Count::All { at_least: 1 }),
            (range(2, None), Count::All { at_least: 2 }),
            (range(0, Some(2)), Count::One),
            (range(1, Some(1)), Count::One),
        ] {
            assert_eq!(removal_count(removal), count, "{removal:?}");
        }
    }

    /// A closed group's arrow is drawn as the arcs it stands for when they
    /// declare the same, weight, least and filter included, and plainly
    /// when they differ in any of them; output arcs as the first. A reach
    /// is drawn at its cells, so it is no part of the arc's kind.
    #[test]
    fn a_boxs_arrow_is_drawn_as_its_arcs_when_they_declare_the_same() {
        let input = |arc: InputArc| ArcViewKind::Input(arc);
        let weighted = InputArc::new(InputDoes::Take, Count::Number(3));
        let least = InputArc::new(InputDoes::Read, Count::All { at_least: 2 });
        for alike in [
            weighted,
            least.with_filter(),
            InputArc::new(InputDoes::Inhibit, Count::Number(2)),
        ] {
            assert_eq!(
                merged_kind([input(alike), input(alike)].iter()),
                input(alike),
                "{alike:?}"
            );
        }
        for (a, b) in [
            (weighted, InputArc::TAKE),
            (weighted, weighted.with_filter()),
            (
                least,
                InputArc::new(InputDoes::Read, Count::All { at_least: 1 }),
            ),
            (
                InputArc::TAKE,
                InputArc::new(InputDoes::Inhibit, Count::Number(1)),
            ),
        ] {
            assert_eq!(
                merged_kind([input(a), input(b)].iter()),
                ArcViewKind::Merged,
                "{a:?} and {b:?}"
            );
        }
        assert_eq!(
            merged_kind([ArcViewKind::Output, ArcViewKind::Output].iter()),
            ArcViewKind::Output
        );
        assert_eq!(
            merged_kind([input(InputArc::TAKE), ArcViewKind::Output].iter()),
            ArcViewKind::Merged
        );
        assert_eq!(merged_kind([].iter()), ArcViewKind::Merged);
    }

    mod props {
        use super::*;
        use petritype::{Lent, NetBuilder, OutputCount, TakeArc};
        use proptest::prelude::*;

        use crate::waiting::WaitReason;

        const GROUPS: [&str; 4] = ["G0", "G1", "G2", "G3"];
        const FILTER_NAMES: [&str; 5] = ["G0", "G1", "G2", "G3", "Missing"];

        #[derive(Debug, Clone)]
        enum PlaceSpec {
            Ordinary(Option<usize>),
            Subnet { group: Option<usize>, ports: usize },
        }

        #[derive(Debug, Clone)]
        struct ArcSpec {
            is_output: bool,
            place_idx: usize,
            trans_idx: usize,
            does: InputDoes,
        }

        fn make_place(
            id: u32,
            name: String,
            kind: PlaceKind,
            group: Option<String>,
        ) -> PlaceSummary {
            PlaceSummary {
                id: PlaceId::new(id),
                name,
                type_name: "u32".to_string(),
                count: 0,
                serializable: false,
                nested: false,
                stepping: None,
                keys: Vec::new(),
                kind,
                port: false,
                group,
                capacity: None,
                minimum: 0,
                holding: None,
            }
        }

        fn group_opt_strategy() -> BoxedStrategy<Option<usize>> {
            prop::option::of(0usize..GROUPS.len()).boxed()
        }

        fn place_spec_strategy() -> BoxedStrategy<PlaceSpec> {
            prop_oneof![
                3 => group_opt_strategy().prop_map(PlaceSpec::Ordinary),
                2 => (group_opt_strategy(), 0usize..=3)
                    .prop_map(|(group, ports)| PlaceSpec::Subnet { group, ports }),
            ]
            .boxed()
        }

        fn input_does_strategy() -> BoxedStrategy<InputDoes> {
            prop_oneof![
                Just(InputDoes::Take),
                Just(InputDoes::Read),
                Just(InputDoes::Inhibit),
                Just(InputDoes::Unknown),
            ]
            .boxed()
        }

        fn count_strategy() -> BoxedStrategy<Count> {
            prop_oneof![
                Just(Count::One),
                (0u32..=5).prop_map(Count::Number),
                (0u32..=5).prop_map(|at_least| Count::All { at_least }),
            ]
            .boxed()
        }

        fn arc_view_kind_strategy() -> BoxedStrategy<ArcViewKind> {
            prop_oneof![
                4 => (input_does_strategy(), count_strategy(), any::<bool>(), any::<bool>())
                    .prop_map(|(does, count, filtered, chosen)| {
                        ArcViewKind::Input(InputArc {
                            does,
                            count,
                            filtered,
                            chosen,
                        })
                    }),
                2 => Just(ArcViewKind::Output),
                1 => Just(ArcViewKind::Merged),
            ]
            .boxed()
        }

        fn arc_spec_strategy() -> BoxedStrategy<ArcSpec> {
            (any::<bool>(), 0usize..24, 0usize..8, input_does_strategy())
                .prop_map(|(is_output, place_idx, trans_idx, does)| ArcSpec {
                    is_output,
                    place_idx,
                    trans_idx,
                    does,
                })
                .boxed()
        }

        fn view_filter_strategy() -> BoxedStrategy<ViewFilter> {
            prop_oneof![
                2 => Just(ViewFilter::All),
                3 => (0usize..FILTER_NAMES.len())
                    .prop_map(|i| ViewFilter::Group(FILTER_NAMES[i].to_string())),
                4 => prop::collection::btree_set(0usize..FILTER_NAMES.len(), 0..=4)
                    .prop_map(|set| {
                        ViewFilter::Groups(
                            set.into_iter()
                                .map(|i| FILTER_NAMES[i].to_string())
                                .collect(),
                        )
                    }),
            ]
            .boxed()
        }

        fn effective_group<'a>(
            places: &'a [PlaceSummary],
            place: &'a PlaceSummary,
        ) -> Option<&'a str> {
            match place.kind {
                PlaceKind::Port(subnet) => places
                    .iter()
                    .find(|other| other.id == subnet)
                    .and_then(|other| other.group.as_deref()),
                _ => place.group.as_deref(),
            }
        }

        fn template_reserved_mirror() -> (crate::remote::Mirror, TransitionId) {
            let mut b = NetBuilder::new();
            let p = b.place::<u32>("P");
            b.seed(p, [1]);
            let t = b
                .transition("T", (TakeArc::new(p).named("x"),), (), |_: Lent<u32>| {})
                .waits_for_launch()
                .id();
            let mut net = b.build().expect("template net builds");
            net.fire(t).expect("fires").expect("reserved");
            (crate::remote::Mirror::from_local(&net, "n"), t)
        }

        #[allow(clippy::too_many_arguments)]
        fn eval_transition_state(
            base: &crate::remote::Mirror,
            t: TransitionId,
            failed: bool,
            chosen_flag: bool,
            in_flight: bool,
            reserved: bool,
            between_tries: bool,
            switched_on: bool,
            waiting: bool,
            firable: bool,
            extra_chosen: &[TransitionId],
            extra_waiting: &[TransitionId],
            extra_firable: &[TransitionId],
        ) -> (TransitionState, TransitionState) {
            let mut mirror = base.clone();
            let sample = mirror
                .flights
                .values()
                .next()
                .expect("sample flight")
                .clone();
            mirror.transitions[0].in_flight = in_flight;
            mirror.transitions[0].switched_on = switched_on;
            mirror.flights.clear();
            if reserved {
                let mut f = sample.clone();
                f.reserved = true;
                f.between_tries = false;
                mirror.flights.insert(FiringId::new(1), f);
            }
            if between_tries {
                let mut f = sample;
                f.reserved = false;
                f.between_tries = true;
                mirror.flights.insert(FiringId::new(2), f);
            }
            #[allow(clippy::field_reassign_with_default)]
            let followed = {
                let mut f = crate::remote::Followed::default();
                f.mirror = mirror;
                f
            };
            let view = NetView::of_mirror(
                &followed,
                Epoch::Remote {
                    generation: 1,
                    sync: 1,
                },
                None,
            );
            let mut chosen: Vec<TransitionId> = extra_chosen
                .iter()
                .copied()
                .filter(|&other| other != t)
                .collect();
            if chosen_flag {
                chosen.push(t);
            }
            let mut ready = Ready::default();
            for &other in extra_waiting {
                if other != t {
                    ready.waiting.insert(other, WaitReason::FreeToken);
                }
            }
            if waiting {
                ready.waiting.insert(t, WaitReason::FreeToken);
            }
            for &other in extra_firable {
                if other != t {
                    ready.firable.insert(other);
                }
            }
            if firable {
                ready.firable.insert(t);
            }
            let actual = transition_state(&view, t, failed, &chosen, &ready);
            let expected = if failed {
                TransitionState::Failed
            } else if chosen_flag {
                TransitionState::Selected
            } else if in_flight {
                TransitionState::Running
            } else if reserved || between_tries {
                TransitionState::Reserved
            } else if !switched_on {
                TransitionState::SwitchedOff
            } else if waiting {
                TransitionState::Waiting
            } else if firable {
                TransitionState::Enabled
            } else {
                TransitionState::Idle
            };
            (actual, expected)
        }

        #[test]
        fn transition_state_precedence_is_exhaustive_over_all_256_flag_combinations() {
            let (base, t) = template_reserved_mirror();
            for mask in 0u16..256 {
                let failed = (mask & 1) != 0;
                let chosen = (mask & 2) != 0;
                let in_flight = (mask & 4) != 0;
                let reserved = (mask & 8) != 0;
                let between_tries = (mask & 16) != 0;
                let switched_on = (mask & 32) != 0;
                let waiting = (mask & 64) != 0;
                let firable = (mask & 128) != 0;
                let (actual, expected) = eval_transition_state(
                    &base,
                    t,
                    failed,
                    chosen,
                    in_flight,
                    reserved,
                    between_tries,
                    switched_on,
                    waiting,
                    firable,
                    &[],
                    &[],
                    &[],
                );
                assert_eq!(actual, expected, "mask={mask:#010b}");
            }
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn shown_subgraph_projection_invariants(
                place_specs in prop::collection::vec(place_spec_strategy(), 0..=6),
                trans_groups in prop::collection::vec(group_opt_strategy(), 0..=6),
                arc_specs in prop::collection::vec(arc_spec_strategy(), 0..=14),
                filter in view_filter_strategy(),
            ) {
                let mut places = Vec::new();
                let mut next_pid = 0u32;
                for spec in place_specs {
                    match spec {
                        PlaceSpec::Ordinary(g) => {
                            let id = next_pid;
                            next_pid += 1;
                            places.push(make_place(
                                id,
                                format!("P{id}"),
                                PlaceKind::Ordinary,
                                g.map(|i| GROUPS[i].to_string()),
                            ));
                        }
                        PlaceSpec::Subnet { group, ports } => {
                            let subnet_id = next_pid;
                            next_pid += 1;
                            places.push(make_place(
                                subnet_id,
                                format!("S{subnet_id}"),
                                PlaceKind::Subnet,
                                group.map(|i| GROUPS[i].to_string()),
                            ));
                            for k in 0..ports {
                                let port_id = next_pid;
                                next_pid += 1;
                                places.push(make_place(
                                    port_id,
                                    format!("Port{subnet_id}_{k}"),
                                    PlaceKind::Port(PlaceId::new(subnet_id)),
                                    None,
                                ));
                            }
                        }
                    }
                }

                let transitions: Vec<LayoutTransition> = trans_groups
                    .into_iter()
                    .enumerate()
                    .map(|(i, g)| {
                        let t = LayoutTransition::new(TransitionId::new(i as u32), format!("T{i}"));
                        match g {
                            Some(gi) => t.in_group(GROUPS[gi]),
                            None => t,
                        }
                    })
                    .collect();

                let mut arcs = Vec::new();
                if !places.is_empty() && !transitions.is_empty() {
                    for (i, spec) in arc_specs.into_iter().enumerate() {
                        let place = places[spec.place_idx % places.len()].id;
                        let transition = transitions[spec.trans_idx % transitions.len()].id;
                        if spec.is_output {
                            arcs.push(ArcSummary::Output {
                                name: format!("out{i}"),
                                transition,
                                place,
                                count: OutputCount::ONE,
                                passes_on: None,
                            });
                        } else {
                            arcs.push(ArcSummary::Input {
                                name: format!("in{i}"),
                                place,
                                transition,
                                does: spec.does,
                                count: Count::One,
                                filter: None,
                                reaches: Vec::new(),
                                cancels_reserved: false,
                                chosen: false,
                            });
                        }
                    }
                }

                let filter_active = filter.group_names().is_some_and(|names| !names.is_empty());
                let selects_any_transition = transitions.iter().any(|t| {
                    t.group
                        .as_deref()
                        .is_some_and(|g| filter.includes(g))
                });
                let selects_any_place = places.iter().any(|p| {
                    effective_group(&places, p).is_some_and(|g| filter.includes(g))
                });
                let should_return_some =
                    filter_active && (selects_any_transition || selects_any_place);

                let result = shown(&filter, &places, &transitions, &arcs);
                prop_assert_eq!(result.is_some(), should_return_some);

                if let Some((out_places, out_transitions, out_arcs)) = result {
                    let out_place_ids: HashSet<PlaceId> =
                        out_places.iter().map(|p| p.id).collect();
                    let out_trans_ids: HashSet<TransitionId> =
                        out_transitions.iter().map(|t| t.id).collect();

                    // Every returned arc's endpoints are present.
                    for arc in &out_arcs {
                        let has_place = out_place_ids.contains(&arc.place());
                        let has_trans = out_trans_ids.contains(&arc.transition());
                        prop_assert!(has_place);
                        prop_assert!(has_trans);
                    }

                    // Every input arc touching a returned transition is included.
                    let expected_arc_count = arcs
                        .iter()
                        .filter(|a| out_trans_ids.contains(&a.transition()))
                        .count();
                    prop_assert_eq!(out_arcs.len(), expected_arc_count);

                    // Subnet/port closure: a port is in out_places iff its subnet place is.
                    for place in &places {
                        if let PlaceKind::Port(subnet) = place.kind {
                            prop_assert_eq!(
                                out_place_ids.contains(&place.id),
                                out_place_ids.contains(&subnet)
                            );
                        }
                    }

                    // Declaration order preserved for places, transitions, and arcs.
                    let mut last_p: Option<usize> = None;
                    for p in &out_places {
                        let pos = places.iter().position(|orig| orig.id == p.id);
                        prop_assert!(pos.is_some());
                        let pos = pos.unwrap();
                        if let Some(prev) = last_p {
                            prop_assert!(pos > prev);
                        }
                        last_p = Some(pos);
                    }
                    let mut last_t: Option<usize> = None;
                    for t in &out_transitions {
                        let pos = transitions.iter().position(|orig| orig.id == t.id);
                        prop_assert!(pos.is_some());
                        let pos = pos.unwrap();
                        if let Some(prev) = last_t {
                            prop_assert!(pos > prev);
                        }
                        last_t = Some(pos);
                    }
                    let mut cursor = 0usize;
                    for a in &out_arcs {
                        let rel = arcs[cursor..].iter().position(|orig| orig == a);
                        prop_assert!(rel.is_some());
                        cursor += rel.unwrap() + 1;
                    }
                }
            }

            #[test]
            fn merged_kind_algebraic_properties(
                a in arc_view_kind_strategy(),
                b in arc_view_kind_strategy(),
                c in arc_view_kind_strategy(),
                xs in prop::collection::vec(arc_view_kind_strategy(), 0..=10),
                repeat in 1usize..=6,
            ) {
                let merge2 = |x: ArcViewKind, y: ArcViewKind| merged_kind([x, y].iter());

                // Idempotence, commutativity, associativity, and Merged absorbing.
                prop_assert_eq!(merge2(a, a), a);
                prop_assert_eq!(merge2(a, b), merge2(b, a));
                prop_assert_eq!(merge2(merge2(a, b), c), merge2(a, merge2(b, c)));
                prop_assert_eq!(merge2(a, ArcViewKind::Merged), ArcViewKind::Merged);
                prop_assert_eq!(merge2(ArcViewKind::Merged, a), ArcViewKind::Merged);

                // Uniform preservation for Input(k), Output, and Merged.
                let uniform = vec![a; repeat];
                prop_assert_eq!(merged_kind(uniform.iter()), a);

                // Fold equivalence and order independence over arbitrary slices.
                let whole = merged_kind(xs.iter());
                if xs.is_empty() {
                    prop_assert_eq!(whole, ArcViewKind::Merged);
                } else {
                    let folded = xs.iter().copied().reduce(merge2).unwrap();
                    prop_assert_eq!(whole, folded);
                    let reversed: Vec<ArcViewKind> = xs.iter().copied().rev().collect();
                    prop_assert_eq!(merged_kind(reversed.iter()), whole);
                    let has_merged = xs.contains(&ArcViewKind::Merged);
                    let all_equal = xs.iter().all(|k| *k == xs[0]);
                    if has_merged || !all_equal {
                        prop_assert_eq!(whole, ArcViewKind::Merged);
                    } else {
                        prop_assert_eq!(whole, xs[0]);
                    }
                }
            }

            #[test]
            fn transition_state_precedence_with_decoy_transitions(
                failed in any::<bool>(),
                chosen_flag in any::<bool>(),
                in_flight in any::<bool>(),
                reserved in any::<bool>(),
                between_tries in any::<bool>(),
                switched_on in any::<bool>(),
                waiting in any::<bool>(),
                firable in any::<bool>(),
                decoy_chosen in prop::collection::vec(1u32..=6, 0..=4),
                decoy_waiting in prop::collection::vec(1u32..=6, 0..=4),
                decoy_firable in prop::collection::vec(1u32..=6, 0..=4),
            ) {
                let (base, t) = template_reserved_mirror();
                let to_ids = |v: Vec<u32>| v.into_iter().map(TransitionId::new).collect::<Vec<_>>();
                let dc = to_ids(decoy_chosen);
                let dw = to_ids(decoy_waiting);
                let df = to_ids(decoy_firable);
                let (actual, expected) = eval_transition_state(
                    &base,
                    t,
                    failed,
                    chosen_flag,
                    in_flight,
                    reserved,
                    between_tries,
                    switched_on,
                    waiting,
                    firable,
                    &dc,
                    &dw,
                    &df,
                );
                prop_assert_eq!(actual, expected);
            }
        }
    }
}
