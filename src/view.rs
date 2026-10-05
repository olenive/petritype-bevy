//! What the mirror spawns.
//!
//! The components here are the *view*: one entity per place, transition,
//! edge and token, each carrying the net-side identifier it stands for, plus
//! the highlight state and the tweens that animate tokens between places.
//! They hold no rendering of their own, so the whole mirror runs under
//! `MinimalPlugins` and the tests need no window.

use std::collections::HashMap;
use std::time::Duration;

use bevy::prelude::*;
use petritype::{EdgeKind, PlaceId, TokenId, TransitionId};

use crate::layout::GhostSide;
use crate::reader::Epoch;

/// How long a [`Flash`] or a [`PlaceFlash`] lasts.
pub const FLASH_DURATION: Duration = Duration::from_millis(400);

/// The entity for one place of the net.
///
/// The name and the token count are *not* copied here: they are read from
/// the net through [`NetReader`](crate::NetReader), which can never go
/// stale.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaceView {
    /// The place this entity stands for.
    pub id: PlaceId,
    /// How it is highlighted.
    pub state: PlaceState,
}

/// How a place is highlighted.
///
/// Set by the event mirror when a firing takes tokens out of the place or
/// puts tokens into it. Under Repeat Step the highlight lasts until the
/// step's animation is over; otherwise a [`PlaceFlash`] clears it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PlaceState {
    /// Nothing is happening here.
    #[default]
    Idle,
    /// A firing just took its inputs from here.
    InputSelected,
    /// A firing just put its outputs here.
    OutputSelected,
}

/// A countdown on a highlighted place, after which it goes back to
/// [`PlaceState::Idle`]. It does not tick while a Repeat Step firing is
/// under way, because that firing clears its own highlights when its
/// animation ends.
#[derive(Component, Debug)]
pub struct PlaceFlash(
    /// The countdown, ticked with `Time::delta`.
    pub Timer,
);

impl Default for PlaceFlash {
    fn default() -> Self {
        Self(Timer::new(FLASH_DURATION, TimerMode::Once))
    }
}

/// The entity for one transition of the net, with how it should be drawn.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionView {
    /// The transition this entity stands for.
    pub id: TransitionId,
    /// How it is drawn right now.
    pub state: TransitionState,
}

/// How a transition is drawn.
///
/// Derived every frame from the net and the run state, in this order of
/// precedence: a failure [`Flash`] wins, then being the one Repeat Step
/// chose, then being in flight, then the switch, then fireability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TransitionState {
    /// Switched on, but cannot fire right now.
    #[default]
    Idle,
    /// Could fire right now.
    Fireable,
    /// Chosen by Repeat Step: its inputs are travelling to it, or its
    /// outputs are travelling away from it.
    Selected,
    /// In flight: its body is running.
    Running,
    /// Its last firing failed, for the length of a [`Flash`].
    Failed,
    /// Switched off with `Net::disable`.
    Disabled,
}

/// A countdown on a transition whose firing failed, during which it is
/// drawn [`TransitionState::Failed`].
#[derive(Component, Debug)]
pub struct Flash(
    /// The countdown, ticked with `Time::delta`.
    pub Timer,
);

impl Default for Flash {
    fn default() -> Self {
        Self(Timer::new(FLASH_DURATION, TimerMode::Once))
    }
}

/// The entity for one token, in the place that holds it.
///
/// A `TokenView` lives exactly as long as its token is in a place: it is
/// added by the event that put the token there and taken off by the event
/// that took it out, so the set of these components is the net's marking. A
/// consumed token's entity is not despawned at once, though: it loses its
/// `TokenView`, gains a [`Departing`], and travels to the transition that
/// took it before it goes.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct TokenView {
    /// The token this entity stands for.
    pub id: TokenId,
    /// The place holding it.
    pub place: PlaceId,
    /// The token rendered with `Net::label`, refreshed when it is mutated.
    pub label: String,
}

/// A token entity whose token has been consumed, travelling to the
/// transition that consumed it. It is despawned when its [`Tween`] ends:
/// the transition "absorbs" it.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Departing {
    /// The transition it is travelling to.
    pub transition: TransitionId,
    /// The token it stood for, which is no longer in its place.
    pub token: TokenId,
}

/// A token past the [`TOKEN_CAPACITY`](crate::TOKEN_CAPACITY)th in its place:
/// it sits at the place's centre and is not drawn. The place's count says it
/// is there.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenOverflow;

/// A straight-line move of an entity's translation, eased in and out, after
/// an optional wait.
///
/// The mirror puts one on a token entity whenever its target changes, always
/// starting from where the entity is *now*, so a token retargeted mid-flight
/// turns from where it was rather than jumping.
///
/// The wait, [`delay`](Tween::delay), is zero everywhere but one place: a
/// remote firing reported in one piece under a step, whose produced tokens
/// wait at the transition until its consumed tokens have arrived, so that
/// the firing plays as in, then out (DESIGN §4.4). `elapsed` counts the
/// wait too; the entity stays at `from` until it is over.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct Tween {
    /// Where the move starts.
    pub from: Vec2,
    /// Where it ends.
    pub to: Vec2,
    /// How long since the tween was made, the wait included.
    pub elapsed: Duration,
    /// How long it takes once it moves. Zero means "arrive on the first
    /// tick after the wait".
    pub duration: Duration,
    /// How long it waits at `from` before it moves.
    pub delay: Duration,
}

impl Tween {
    /// A move that has not started yet and starts without waiting.
    pub fn new(from: Vec2, to: Vec2, duration: Duration) -> Self {
        Self {
            from,
            to,
            elapsed: Duration::ZERO,
            duration,
            delay: Duration::ZERO,
        }
    }

    /// The same move, waiting `delay` at `from` before it starts.
    pub fn delayed(self, delay: Duration) -> Self {
        Self { delay, ..self }
    }

    /// How far along the path, from 0 to 1, after easing: 0 throughout the
    /// wait.
    pub fn progress(&self) -> f32 {
        if self.elapsed < self.delay {
            return 0.0;
        }
        if self.duration.is_zero() {
            return 1.0;
        }
        let moving = self.elapsed - self.delay;
        let t = (moving.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        // Smoothstep: slow away, fast through the middle, slow arriving.
        t * t * (3.0 - 2.0 * t)
    }

    /// Where the entity is right now.
    pub fn position(&self) -> Vec2 {
        self.from.lerp(self.to, self.progress())
    }

    /// Whether the move is still waiting at `from`. A token that waits is
    /// not drawn: it would sit on its transition before the tokens it came
    /// from had arrived.
    pub fn is_waiting(&self) -> bool {
        self.elapsed < self.delay
    }

    /// Whether the move is over, the wait included.
    pub fn is_finished(&self) -> bool {
        self.elapsed >= self.delay + self.duration
    }
}

/// The entity for one ghost of a ghosted place: a small copy of it beside one
/// transition, which the edge between the two runs to instead of the place.
///
/// A ghost holds no tokens. It mirrors the highlight of the place it
/// belongs to, and hovering or selecting it is hovering or selecting that
/// place. See [`Ghosting`](crate::Ghosting).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct GhostView {
    /// The place this is a ghost of.
    pub place: PlaceId,
    /// The transition it sits beside.
    pub transition: TransitionId,
    /// Which side of the transition: the ghost of an input or of an output.
    pub side: GhostSide,
    /// The home place's highlight, copied every frame.
    pub state: PlaceState,
}

/// A token on its way through a ghosted edge into its place: it travels to
/// the ghost at this position, and when it gets there it snaps to its slot in
/// the place instead of crossing the drawing.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct ViaGhost(
    /// Where the ghost is.
    pub Vec2,
);

/// The entity for one cluster of a clustered [`Layout`](crate::Layout): the
/// frame the renderer draws around a subsystem, and its title.
///
/// It sits just inside the frame's top-left corner, where the title starts;
/// the frame itself is read from the layout with
/// [`cluster_bounds`](crate::Layout::cluster_bounds).
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct ClusterView {
    /// The cluster's name: the text before the separator, `""` for the
    /// unnamed one.
    pub name: String,
}

/// The entity for one edge, between the two entities it joins.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeView {
    /// Where the arrow starts: the place (or its ghost, if the place is
    /// ghosted) for an input edge, the transition for an output one.
    pub from: Entity,
    /// Where the arrow ends.
    pub to: Entity,
    /// Which direction this is, and what it carries.
    pub kind: EdgeViewKind,
    /// Whether the layout set this edge aside to break a cycle, in which
    /// case it is drawn as a curve bowing out to one side.
    pub back: bool,
    /// Whether it joins a place and a transition of different clusters of a
    /// clustered layout, so it crosses between frames: drawn fainter, since
    /// it took no part in the layout. Never true for an edge to a ghost.
    pub cross_cluster: bool,
}

/// The two directions an [`EdgeView`] can have, carrying what each one knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdgeViewKind {
    /// place → transition, with how the transition reads the place.
    Input(EdgeKind),
    /// transition → place, with the output slot it writes into.
    Output {
        /// The place's index among the transition's declared outputs.
        slot: usize,
    },
}

/// Which part of the net the view shows.
///
/// The default shows everything. [`Cluster`](ViewFilter::Cluster) shows one
/// subsystem: the transitions of that [cluster](crate::Clustering), the places
/// of that cluster, and the places those transitions touch, which may belong to
/// other clusters and are drawn like any other place (a [ghosted](crate::Ghosting)
/// one still as a home node with ghosts at the transitions). The edges drawn
/// are those of the shown transitions. The shown part is laid out on its own
/// by [`Layout::compute_subgraph`](crate::Layout::compute_subgraph): no
/// clusters, no packing of the others, and the camera frames it again when
/// the filter changes.
///
/// A cluster the layout does not have (or any filter while
/// [`Layout::clustering`](crate::Layout::clustering) is off) shows
/// everything, so a typo does not blank the view.
///
/// # How hidden nodes stay hidden
///
/// Changing the filter makes the mirror rebuild the view, the way it does
/// for a new net: every view entity is despawned and the shown ones are
/// spawned again from the net's present state. A hidden node therefore has no
/// entity at all, so it cannot be drawn, hovered, picked or selected, and
/// nothing in the render or input systems needs to know about the filter.
/// The mirror skips the rest: a firing of a hidden transition has no
/// position to fly from or to, so the tokens it adds to or removes from a
/// shown place appear or vanish there instead of travelling, and tokens of
/// hidden places are not tracked. The events pending at the rebuild are
/// still re-emitted as [`PetritypeEvent`](crate::PetritypeEvent)s, so firing
/// statistics keep counting. A rebuild costs one pass over the net, which is
/// fine for a switch the user flips by hand and would not be for one flipped
/// every frame; tokens in flight at that moment are dropped. A selection of
/// something that is no longer shown is cleared.
#[derive(Resource, Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum ViewFilter {
    /// Everything.
    #[default]
    All,
    /// One cluster, by name: `""` is the unnamed one.
    Cluster(String),
}

impl ViewFilter {
    /// A filter showing the cluster called `name`.
    pub fn cluster(name: impl Into<String>) -> Self {
        Self::Cluster(name.into())
    }

    /// The cluster this filter shows, or `None` for everything.
    pub fn cluster_name(&self) -> Option<&str> {
        match self {
            Self::All => None,
            Self::Cluster(name) => Some(name),
        }
    }
}

/// Which view entity stands for which part of the net.
///
/// Rebuilt from scratch whenever the net's [`Epoch`] moves or the
/// [`ViewFilter`] changes, and holding only what the filter shows; the token map
/// is kept exact by the event mirror, so after every frame its keys are
/// precisely the tokens of the shown places.
#[derive(Resource, Debug, Default)]
pub struct ViewIndex {
    /// One entity per place.
    pub places: HashMap<PlaceId, Entity>,
    /// One entity per transition.
    pub transitions: HashMap<TransitionId, Entity>,
    /// One entity per token currently in the net.
    pub tokens: HashMap<TokenId, Entity>,
    /// One entity per edge, in the order the source reported them.
    pub edges: Vec<Entity>,
    /// One entity per ghost, by the place, the transition and the side.
    pub ghosts: HashMap<(PlaceId, TransitionId, GhostSide), Entity>,
    /// One entity per cluster, in the layout's packing order. Empty unless
    /// the layout is clustered.
    pub clusters: Vec<Entity>,
    /// The places in declaration order.
    pub place_order: Vec<PlaceId>,
    /// The transitions in declaration order.
    pub transition_order: Vec<TransitionId>,
    /// The epoch this view was built from, or `None` before the first build
    /// and after a reset.
    pub(crate) epoch: Option<Epoch>,
    /// The filter this view was built with.
    pub(crate) filter: ViewFilter,
}

impl ViewIndex {
    /// The [`Epoch`] this view was built from, or `None` if it has not been
    /// built yet.
    pub fn epoch(&self) -> Option<Epoch> {
        self.epoch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_delayed_tween_waits_then_moves_then_finishes() {
        let mut tween =
            Tween::new(Vec2::ZERO, Vec2::X, Duration::from_secs(1)).delayed(Duration::from_secs(1));
        assert!(tween.is_waiting());
        assert!(!tween.is_finished());
        assert_eq!(tween.position(), Vec2::ZERO);

        tween.elapsed = Duration::from_millis(1500);
        assert!(!tween.is_waiting());
        assert!(!tween.is_finished());
        assert_eq!(tween.position(), Vec2::X * 0.5);

        tween.elapsed = Duration::from_secs(2);
        assert!(!tween.is_waiting());
        assert!(tween.is_finished());
        assert_eq!(tween.position(), Vec2::X);
    }

    #[test]
    fn a_tween_without_a_delay_never_waits() {
        let tween = Tween::new(Vec2::ZERO, Vec2::X, Duration::from_secs(1));
        assert!(!tween.is_waiting());
        assert_eq!(tween.position(), Vec2::ZERO);
    }
}
