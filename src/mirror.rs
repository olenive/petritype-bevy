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

use crate::layout::{Layout, LayoutNode};
use crate::reader::{self, Epoch, NetEvents, NetReader, NetView};
use crate::remote::{self, RemoteNet};
use crate::reset::{self, ResetNet};
use crate::run::{self, Completions, Executor, Generation, Pace, RunMode, StepPhase, Stepper};
use crate::selection;
use crate::view::{
    ClusterView, Departing, EdgeView, EdgeViewKind, Flash, PlaceFlash, PlaceState, PlaceView,
    TokenOverflow, TokenView, TransitionState, TransitionView, Tween, ViewIndex,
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

/// The places whose token stacks changed this frame and must be laid out
/// again.
#[derive(Resource, Debug, Default)]
struct DirtyPlaces(HashSet<PlaceId>);

/// The token entities whose label the net has changed under them.
#[derive(Component, Debug)]
struct StaleLabel;

/// A token entity that appeared from outside the net (seeded, `put`, ...)
/// and has no position yet: it snaps into its slot instead of travelling.
#[derive(Component, Debug)]
struct Unplaced;

/// A token entity produced by a remote firing whose inputs are still
/// travelling to it: its first move waits this long, so that the firing
/// plays as in, then out (DESIGN §4.4).
#[derive(Component, Debug)]
struct Held(Duration);

/// One drained [`petritype::Event`], re-emitted so that other systems can
/// react to the same change the mirror did.
///
/// Read it with `MessageReader<PetritypeEvent>` in a system ordered after
/// [`MirrorSystems::Mirror`]. (Bevy 0.19 calls a buffered event a *message*;
/// `Event` is the observer-side trait.)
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
    /// Refresh labels, move tokens, time out the flashes, work out how each
    /// transition is drawn, count firings for the inspector, and turn
    /// canvas clicks into a [`Selection`](crate::Selection).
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
        app.init_resource::<RunMode>()
            .init_resource::<Pace>()
            .init_resource::<Executor>()
            .init_resource::<Stepper>()
            .init_resource::<Completions>()
            .init_resource::<Generation>()
            .init_resource::<ViewIndex>()
            .init_resource::<Layout>()
            .init_resource::<DirtyPlaces>()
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
                        reset::reset_net.run_if(resource_exists::<NetRes>),
                        remote::drive::reset.run_if(resource_exists::<RemoteNet>),
                        build_view,
                    )
                        .chain()
                        .in_set(MirrorSystems::Build),
                    (
                        (run::collect_completions, run::activate, run::step)
                            .chain()
                            .run_if(resource_exists::<NetRes>),
                        (remote::drive::activate, remote::drive::step)
                            .chain()
                            .run_if(resource_exists::<RemoteNet>),
                    )
                        .in_set(MirrorSystems::Step),
                    mirror_events.in_set(MirrorSystems::Mirror),
                    (
                        refresh_labels,
                        layout_tokens,
                        tick_tweens,
                        tick_flash,
                        tick_place_flash,
                        derive_transition_states,
                        selection::track_firings,
                        selection::forget_stale_selection,
                        selection::select_at,
                        remote::drive::fetch_selected_token.run_if(resource_exists::<RemoteNet>),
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
/// A no-op unless the net's [`Epoch`] differs from the one the view was
/// built from, which is how it can sit in both `Startup` and `Update`.
/// A rebuild despawns everything first and then discards the pending events,
/// because the fresh view was read from the state those events led to.
fn build_view(
    mut commands: Commands,
    mut net: NetEvents,
    mut index: ResMut<ViewIndex>,
    mut layout: ResMut<Layout>,
    mut dirty: ResMut<DirtyPlaces>,
    departing: Query<Entity, With<Departing>>,
) {
    let view = net.view();
    let epoch = view.epoch();
    if index.epoch == Some(epoch) {
        return;
    }

    for entity in index
        .places
        .values()
        .chain(index.transitions.values())
        .chain(index.tokens.values())
        .chain(index.edges.iter())
        .chain(index.clusters.iter())
        .copied()
        .chain(departing.iter())
    {
        commands.entity(entity).despawn();
    }
    *index = ViewIndex::default();
    dirty.0.clear();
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
    let edges = view.edges();
    layout.compute_named(
        places.iter().cloned(),
        transitions.iter().cloned(),
        edges.iter().copied(),
    );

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
        let entity = commands
            .spawn((
                Name::new(format!("cluster {name}")),
                Transform::from_translation(corner.extend(CLUSTER_Z)),
                ClusterView { name },
            ))
            .id();
        index.clusters.push(entity);
    }

    for (place, name) in &places {
        let centre = layout.position_of_place(*place).unwrap_or_default();
        let entity = commands
            .spawn((
                PlaceView {
                    id: *place,
                    state: PlaceState::Idle,
                },
                Name::new(format!("place {name}")),
                Transform::from_translation(centre.extend(NODE_Z)),
            ))
            .id();
        index.places.insert(*place, entity);
        index.place_order.push(*place);

        for (k, token) in view.tokens(*place).into_iter().enumerate() {
            let label = view.label(*place, token).unwrap_or_default();
            let slot = layout.position_of_token(*place, k);
            let mut entity = commands.spawn((
                TokenView {
                    id: token,
                    place: *place,
                    label: label.clone(),
                },
                Name::new(format!("token {label}")),
                Transform::from_translation(slot.unwrap_or(centre).extend(TOKEN_Z)),
            ));
            if slot.is_none() {
                entity.insert(TokenOverflow);
            }
            index.tokens.insert(token, entity.id());
        }
    }

    for (transition, name) in &transitions {
        let centre = layout
            .position_of_transition(*transition)
            .unwrap_or_default();
        let entity = commands
            .spawn((
                TransitionView {
                    id: *transition,
                    state: TransitionState::Idle,
                },
                Name::new(format!("transition {name}")),
                Transform::from_translation(centre.extend(NODE_Z)),
            ))
            .id();
        index.transitions.insert(*transition, entity);
        index.transition_order.push(*transition);
    }

    for edge in edges {
        let (from, to, kind) = match edge {
            EdgeInfo::Input {
                place,
                transition,
                kind,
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
        let entity_of = |node: LayoutNode| match node {
            LayoutNode::Place(p) => index.places.get(&p).copied(),
            LayoutNode::Transition(t) => index.transitions.get(&t).copied(),
        };
        let (Some(from_entity), Some(to_entity)) = (entity_of(from), entity_of(to)) else {
            continue;
        };
        let entity = commands
            .spawn((
                EdgeView {
                    from: from_entity,
                    to: to_entity,
                    kind,
                    back: layout.is_back_edge(from, to),
                },
                Name::new("edge"),
                Transform::from_xyz(0.0, 0.0, EDGE_Z),
            ))
            .id();
        index.edges.push(entity);
    }

    index.epoch = Some(epoch);
    // The view was read from the state these events produced, so replaying
    // them would double-count.
    net.drain();
}

/// Everything one pass of [`mirror_events`] writes through, gathered so
/// that the per-event helpers take one argument instead of eight.
struct Apply<'a> {
    commands: Commands<'a, 'a>,
    index: &'a mut ViewIndex,
    dirty: &'a mut DirtyPlaces,
    layout: &'a Layout,
    view: &'a NetView<'a>,
    transforms: &'a Query<'a, 'a, &'static Transform>,
    /// The places to light up, applied once the pass is over.
    highlights: Vec<(PlaceId, PlaceState)>,
    /// Where the entities spawned during this pass start out: they are not
    /// in the world until the commands are applied, so a token produced and
    /// consumed in one frame is found here.
    spawned: HashMap<Entity, Vec2>,
    /// How long a move started now takes.
    tween: Duration,
    /// How long a token arriving from a transition waits before it moves:
    /// zero, except for a remote net while a step's inputs may still be
    /// travelling (DESIGN §4.4).
    hold: Duration,
}

impl Apply<'_> {
    /// Spawns the entity for a token that is now in `place`, unless it
    /// already has one. It starts at `origin` and travels to its slot, or —
    /// with no origin — snaps into its slot. One that travels waits
    /// [`hold`](Apply::hold) before it moves.
    fn arrive(&mut self, place: PlaceId, token: TokenId, origin: Option<Vec2>) {
        self.dirty.0.insert(place);
        if self.index.tokens.contains_key(&token) {
            return;
        }
        let label = self.view.label(place, token).unwrap_or_default();
        let start = origin
            .or_else(|| self.layout.position_of_place(place))
            .unwrap_or_default();
        let mut entity = self.commands.spawn((
            TokenView {
                id: token,
                place,
                label: label.clone(),
            },
            Name::new(format!("token {label}")),
            Transform::from_translation(start.extend(TOKEN_Z)),
        ));
        if origin.is_none() {
            entity.insert(Unplaced);
        } else if !self.hold.is_zero() {
            entity.insert(Held(self.hold));
        }
        let entity = entity.id();
        self.spawned.insert(entity, start);
        self.index.tokens.insert(token, entity);
    }

    /// Turns the entity for a consumed token into a [`Departing`] one,
    /// travelling from wherever it is now to the transition that took it.
    fn depart(&mut self, place: PlaceId, token: TokenId, transition: TransitionId) {
        self.dirty.0.insert(place);
        let Some(entity) = self.index.tokens.remove(&token) else {
            return;
        };
        let from = self
            .transforms
            .get(entity)
            .map(|t| t.translation.truncate())
            .ok()
            .or_else(|| self.spawned.get(&entity).copied())
            .unwrap_or_default();
        let to = self
            .layout
            .position_of_transition(transition)
            .unwrap_or(from);
        self.commands
            .entity(entity)
            .remove::<(TokenView, TokenOverflow, Unplaced, StaleLabel)>()
            .insert((
                Departing { transition, token },
                Tween::new(from, to, self.tween),
            ));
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

    /// Where a transition sits, which is where its outputs start from.
    fn centre_of(&self, transition: TransitionId) -> Option<Vec2> {
        self.layout.position_of_transition(transition)
    }

    fn consumed(&mut self, transition: TransitionId, consumed: &[(PlaceId, TokenId)]) {
        for &(place, token) in consumed {
            self.depart(place, token, transition);
            self.highlight(place, PlaceState::InputSelected);
        }
    }

    fn produced(&mut self, transition: TransitionId, produced: &[(PlaceId, TokenId)]) {
        let origin = self.centre_of(transition);
        for &(place, token) in produced {
            self.arrive(place, token, origin);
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
#[allow(clippy::too_many_arguments)]
fn mirror_events(
    commands: Commands,
    mut net: NetEvents,
    mut index: ResMut<ViewIndex>,
    mut dirty: ResMut<DirtyPlaces>,
    layout: Res<Layout>,
    mode: Res<RunMode>,
    pace: Res<Pace>,
    stepper: Res<Stepper>,
    transforms: Query<&'static Transform>,
    mut places: Query<&mut PlaceView>,
    mut out: MessageWriter<PetritypeEvent>,
) {
    let events = net.drain();
    if events.is_empty() {
        return;
    }
    let view = net.view();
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
    let mut apply = Apply {
        commands,
        index: &mut index,
        dirty: &mut dirty,
        layout: &layout,
        view: &view,
        transforms: &transforms,
        highlights: Vec::new(),
        spawned: HashMap::new(),
        tween,
        hold,
    };

    for event in events {
        match &event {
            NetEvent::Fired {
                transition,
                consumed,
                produced,
            } => {
                apply.consumed(*transition, consumed);
                apply.produced(*transition, produced);
            }
            NetEvent::Launched {
                transition,
                consumed,
            } => apply.consumed(*transition, consumed),
            NetEvent::Distributed {
                transition,
                produced,
            } => apply.produced(*transition, produced),
            NetEvent::Failed {
                transition,
                consumed,
                restored,
                ..
            } => {
                for &(place, token) in consumed {
                    if *restored {
                        // Back at the front of their places with the ids
                        // they had: travel back from the transition, or stay
                        // put if a sequential `step` never moved them.
                        let origin = apply.centre_of(*transition);
                        apply.arrive(place, token, origin);
                    } else {
                        apply.depart(place, token, *transition);
                    }
                }
                if let Some(&entity) = apply.index.transitions.get(transition) {
                    apply.commands.entity(entity).insert(Flash::default());
                }
            }
            NetEvent::Added { place, token } => apply.arrive(*place, *token, None),
            NetEvent::Removed { place, token } => apply.vanish(*place, *token),
            NetEvent::Mutated { token, .. } => {
                if let Some(&entity) = apply.index.tokens.get(token) {
                    apply.commands.entity(entity).insert(StaleLabel);
                }
            }
            // `Toggled` is read straight off the net when the transition's
            // state is derived; `ParamChanged` names a type, not a node; and
            // `Event` is `#[non_exhaustive]`.
            _ => {}
        }
        out.write(PetritypeEvent(event));
    }

    let Apply {
        mut commands,
        highlights,
        index,
        ..
    } = apply;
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

/// Re-reads the label of every token the net mutated under us.
fn refresh_labels(
    mut commands: Commands,
    net: NetReader,
    mut tokens: Query<(Entity, &mut TokenView), With<StaleLabel>>,
) {
    let net = net.view();
    for (entity, mut view) in &mut tokens {
        if let Some(label) = net.label(view.place, view.id)
            && view.label != label
        {
            view.label = label;
        }
        commands.entity(entity).remove::<StaleLabel>();
    }
}

/// Sends every token of every place whose contents changed this frame to
/// its slot: a new [`Tween`] from where it is now, unless it is already
/// there or already heading there.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn layout_tokens(
    mut commands: Commands,
    net: NetReader,
    layout: Res<Layout>,
    index: Res<ViewIndex>,
    mode: Res<RunMode>,
    pace: Res<Pace>,
    mut dirty: ResMut<DirtyPlaces>,
    mut tokens: Query<
        (
            &mut Transform,
            Option<&Tween>,
            Option<&Held>,
            Has<Unplaced>,
            Has<TokenOverflow>,
        ),
        With<TokenView>,
    >,
) {
    let net = net.view();
    let duration = pace.tween_for(*mode);
    let places: Vec<PlaceId> = dirty.0.drain().collect();
    for place in places {
        let centre = layout.position_of_place(place).unwrap_or_default();
        for (k, token) in net.tokens(place).into_iter().enumerate() {
            let Some(&entity) = index.tokens.get(&token) else {
                continue;
            };
            let Ok((mut transform, tween, held, unplaced, overflow)) = tokens.get_mut(entity)
            else {
                continue;
            };
            let mut entity = commands.entity(entity);
            if held.is_some() {
                entity.remove::<Held>();
            }
            let Some(slot) = layout.position_of_token(place, k) else {
                // Not drawn: park it at the centre, out of everyone's way.
                transform.translation = centre.extend(TOKEN_Z);
                entity.remove::<(Tween, Unplaced)>();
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
                entity.remove::<(Tween, Unplaced)>();
                continue;
            }
            let here = transform.translation.truncate();
            let heading = tween.map_or(here, |t| t.to);
            if heading.distance(slot) > 0.01 {
                let delay = held.map_or(Duration::ZERO, |Held(delay)| *delay);
                entity.insert(Tween::new(here, slot, duration).delayed(delay));
            }
        }
    }
}

/// Moves every tweening entity along its path, and despawns a departing
/// token when it reaches its transition.
fn tick_tweens(
    mut commands: Commands,
    time: Res<Time>,
    mut tweens: Query<(Entity, &mut Tween, &mut Transform, Has<Departing>)>,
) {
    for (entity, mut tween, mut transform, departing) in &mut tweens {
        tween.elapsed += time.delta();
        let z = transform.translation.z;
        transform.translation = tween.position().extend(z);
        if tween.is_finished() {
            if departing {
                commands.entity(entity).despawn();
            } else {
                commands.entity(entity).remove::<Tween>();
            }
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
    mut transitions: Query<(&mut TransitionView, Has<Flash>)>,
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
        let state = if failed {
            TransitionState::Failed
        } else if chosen == Some(view.id) {
            TransitionState::Selected
        } else if net.is_in_flight(view.id) {
            TransitionState::Running
        } else if !net.is_enabled(view.id) {
            TransitionState::Disabled
        } else if cache.fireable.contains(&view.id) {
            TransitionState::Fireable
        } else {
            TransitionState::Idle
        };
        if view.state != state {
            view.state = state;
        }
    }
}
