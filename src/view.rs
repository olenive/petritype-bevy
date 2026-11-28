//! What the mirror spawns.
//!
//! The components here are the *view*: one entity per place, transition,
//! edge and token, each carrying the net-side identifier it stands for, plus
//! the highlight state and the tweens that animate tokens between places.
//! They hold no rendering of their own, so the whole mirror runs under
//! `MinimalPlugins` and the tests need no window.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use bevy::prelude::*;
use petritype::{EdgeKind, PlaceId, TokenId, TransitionId};
use petritype_layout::{GhostSide, PlaceKind};

use crate::reader::{Epoch, PlaceSummary};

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
    /// How many tokens the nets it holds hold between them, or `None` for
    /// a token that holds no nets: read with
    /// [`NetView::inner_count`](crate::NetView::inner_count) and refreshed
    /// when an inner net moves (DESIGN §3.5). A token with a count is drawn
    /// with a ring round it, and its badge shows the count while it is
    /// hovered or selected.
    pub inner_count: Option<usize>,
}

/// The colour a token's runtime gave it (`color`, `#rrggbb`, protocol
/// §5.3), which it is drawn with in place of the theme's token colour,
/// ringed in the theme's so that it reads on either theme.
///
/// Kept by the mirror on the token's entity, from the state, a produced
/// entry's fourth element, an `added` and a `mutated` that carries one; a
/// token without one, with one that is not `#rrggbb`, or of a net in
/// process has none, and is drawn in the theme's colour.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct TokenColour(
    /// The colour, opaque.
    pub Color,
);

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

/// A token on its way into a place whose tokens the view does not draw: a
/// port of a subnet place, whose circle holds no tokens of its own (DESIGN
/// §3.12), or a place hidden in a closed group's box (DESIGN §3.13). It
/// travels the arrow to the circle, or to the edge of the box, and is
/// despawned when its [`Tween`] ends there. It stands for no token the view
/// keeps: the port's tokens are the subnet's, under the subnet's ids, and a
/// closed group's are counted on its box.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entering {
    /// The place it goes into: the port, or the place hidden in the box.
    pub place: PlaceId,
}

/// A countdown on a subnet place whose subnet, or a net inside it, just
/// fired a transition (DESIGN §3.12): its box is ringed in the theme's
/// firing colour until it runs out.
#[derive(Component, Debug)]
pub struct SubnetFlash(
    /// The countdown, ticked with `Time::delta`.
    pub Timer,
);

impl Default for SubnetFlash {
    fn default() -> Self {
        Self(Timer::new(FLASH_DURATION, TimerMode::Once))
    }
}

/// A countdown on a closed group's box, one of whose transitions just fired
/// (DESIGN §3.13): the box is ringed in the theme's firing colour until it
/// runs out.
#[derive(Component, Debug)]
pub struct GroupFlash(
    /// The countdown, ticked with `Time::delta`.
    pub Timer,
);

impl Default for GroupFlash {
    fn default() -> Self {
        Self(Timer::new(FLASH_DURATION, TimerMode::Once))
    }
}

/// How a place's outline is drawn (DESIGN §3.17): the line vocabulary of
/// the libraries' Graphviz drawings, one meaning to each pattern, so that
/// nothing looks nested but a nested net. Every place entity has one, set
/// from its own net when the view is built, the same in every view of
/// that net.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaceLine {
    /// One solid outline: a place of a closed net that is no port, a
    /// subnet place's box, and a port's circle on that box.
    #[default]
    Solid,
    /// Dashed: a place of a net declared open that is neither a port nor
    /// a subnet place, which anyone outside may write.
    Dashed,
    /// Dotted: a port, a place its own net's definition marks, seen in
    /// that net, open or closed.
    Dotted,
}

impl PlaceLine {
    /// The line of `place` in a net that declares itself `open` or not.
    pub(crate) fn of(place: &PlaceSummary, open: bool) -> PlaceLine {
        match place.kind {
            PlaceKind::Ordinary if place.port => PlaceLine::Dotted,
            PlaceKind::Ordinary if open => PlaceLine::Dashed,
            _ => PlaceLine::Solid,
        }
    }
}

/// An entity of a pane's drawing rather than the canvas's: a place,
/// transition, edge or token of the inner net a pane shows (the side panel
/// or an inner window, DESIGN §3.5), a child of the pane's root, which it
/// names.
///
/// The canvas's entities are the ones without it: its systems, and the
/// invariant that the canvas's [`TokenView`]s are the marking of the net
/// shown, leave pane entities alone, and each pane keeps its own index and
/// layout ([`Pane`](crate::Pane)).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct InPane(
    /// The pane's root entity.
    pub Entity,
);

/// On a token whose badge is drawn now: a token that holds nets, hovered or
/// selected, with the count of the tokens its nets hold in a disc at its
/// top-right (DESIGN §3.5). Kept by [`RenderPlugin`](crate::RenderPlugin)
/// with the badge, and read by the click and the hover, so that a click on
/// the badge picks its token. Headless, no token has one.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CountShown;

/// A token past the [`TOKEN_CAPACITY`](crate::TOKEN_CAPACITY)th in its place:
/// it sits at the place's centre and is not drawn. The place's count says it
/// is there.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenOverflow;

/// A token the [`TokenFilter`](crate::TokenFilter) hides: it keeps its
/// entity, with its [`TokenView`], but is not drawn, not picked by a click
/// or the tooltip, and takes no slot in its place (it waits at the place's
/// centre, as a [`TokenOverflow`] does). Counted by
/// [`HiddenTokens`](crate::HiddenTokens), so that the view says how many are
/// hidden (DESIGN §3.6).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FilteredOut;

/// A move of an entity's translation along a path of points, eased in and
/// out over the whole move, after an optional wait.
///
/// The path runs from [`from`](Tween::from) through its corners to
/// [`to`](Tween::to), and the entity covers it at an even pace: equal
/// times cover equal lengths of the path, whatever the lengths of its
/// segments, and the ease (slow away, fast through the middle, slow
/// arriving) is over the whole move, not each segment. The duration is the
/// move's whatever its length, so a long path is covered faster. A tween
/// made with [`new`](Tween::new) has no corners: the straight move it
/// always was. A token's moves follow the arrows the canvas draws: the
/// mirror makes them with [`along`](Tween::along) (DESIGN §3.8).
///
/// The mirror puts one on a token entity whenever its target changes, always
/// starting from where the entity is *now*, so a token retargeted mid-flight
/// turns from where it was rather than jumping. A token taken by a
/// transition while it is still on an arrow into its place does not turn at
/// all: it goes the rest of that arrow, then the arrow into the transition
/// ([`remaining`](Tween::remaining)).
///
/// The wait, [`delay`](Tween::delay), is zero everywhere but one place: a
/// remote firing reported in one piece under a step, whose produced tokens
/// wait at the transition until its consumed tokens have arrived, so that
/// the firing plays as in, then out (DESIGN §4.4). `elapsed` counts the
/// wait too; the entity stays at `from` until it is over.
///
/// The corners are held inline, up to [`Tween::MAX_POINTS`] points in all,
/// so that a `Tween` stays `Copy`.
#[derive(Component, Clone, Copy, PartialEq)]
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
    /// The points between `from` and `to`, in order: the first
    /// `corner_count`, the rest zero.
    corners: [Vec2; Tween::MAX_POINTS - 2],
    /// How many of `corners` the path has.
    corner_count: usize,
}

impl std::fmt::Debug for Tween {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tween")
            .field("from", &self.from)
            .field("corners", &self.corners())
            .field("to", &self.to)
            .field("elapsed", &self.elapsed)
            .field("duration", &self.duration)
            .field("delay", &self.delay)
            .finish()
    }
}

impl Tween {
    /// The most points a path holds, its two ends included: more than a
    /// token's longest route along a drawn arrow needs.
    pub const MAX_POINTS: usize = 32;

    /// A straight move that has not started yet and starts without
    /// waiting: the path of two points.
    pub fn new(from: Vec2, to: Vec2, duration: Duration) -> Self {
        Self {
            from,
            to,
            elapsed: Duration::ZERO,
            duration,
            delay: Duration::ZERO,
            corners: [Vec2::ZERO; Tween::MAX_POINTS - 2],
            corner_count: 0,
        }
    }

    /// A move along `path`, from its first point to its last, taking
    /// `duration` however long the path is; not started yet, and starting
    /// without waiting.
    ///
    /// One point is a move that stays there, and no points one that stays at
    /// the origin. A path of more than [`MAX_POINTS`](Tween::MAX_POINTS)
    /// keeps that many of its points, evenly chosen, its ends among them.
    pub fn along(path: impl IntoIterator<Item = Vec2>, duration: Duration) -> Self {
        let points: Vec<Vec2> = path.into_iter().collect();
        let (Some(&from), Some(&to)) = (points.first(), points.last()) else {
            return Self::new(Vec2::ZERO, Vec2::ZERO, duration);
        };
        let mut tween = Self::new(from, to, duration);
        let inner: Vec<Vec2> = if points.len() <= 2 {
            Vec::new()
        } else if points.len() <= Tween::MAX_POINTS {
            points[1..points.len() - 1].to_vec()
        } else {
            let last = points.len() - 1;
            let keep = Tween::MAX_POINTS - 1;
            (1..keep).map(|k| points[k * last / keep]).collect()
        };
        tween.corners[..inner.len()].copy_from_slice(&inner);
        tween.corner_count = inner.len();
        tween
    }

    /// The same move, waiting `delay` at `from` before it starts.
    pub fn delayed(self, delay: Duration) -> Self {
        Self { delay, ..self }
    }

    /// The points the path passes through between `from` and `to`: none
    /// for a straight move.
    pub fn corners(&self) -> &[Vec2] {
        &self.corners[..self.corner_count]
    }

    /// Every point of the path in order, `from` first and `to` last.
    pub fn points(&self) -> impl Iterator<Item = Vec2> + '_ {
        std::iter::once(self.from)
            .chain(self.corners().iter().copied())
            .chain(std::iter::once(self.to))
    }

    /// Whether the move is a straight line, with no corners.
    pub fn is_straight(&self) -> bool {
        self.corner_count == 0
    }

    /// How long the path is.
    pub fn length(&self) -> f32 {
        let mut points = self.points();
        let Some(mut at) = points.next() else {
            return 0.0;
        };
        points
            .map(|next| {
                let step = at.distance(next);
                at = next;
                step
            })
            .sum()
    }

    /// How far along the path, from 0 to 1, after easing: 0 throughout the
    /// wait. The share of the path's length covered, not of its points.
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

    /// Where the entity is right now: as far along the path, by length, as
    /// [`progress`](Tween::progress) says.
    pub fn position(&self) -> Vec2 {
        let progress = self.progress();
        if self.is_straight() {
            return self.from.lerp(self.to, progress);
        }
        let mut left = progress * self.length();
        let mut at = self.from;
        for next in self.corners().iter().copied().chain([self.to]) {
            let step = at.distance(next);
            if step > 0.0 && left <= step {
                return at.lerp(next, left / step);
            }
            left -= step;
            at = next;
        }
        self.to
    }

    /// The path still ahead: where the entity is right now, then every
    /// point it has yet to pass, `to` last. The whole path while it waits,
    /// and `to` alone once it is over.
    pub fn remaining(&self) -> Vec<Vec2> {
        let mut left = self.progress() * self.length();
        let mut at = self.from;
        let mut ahead = self.corners().iter().copied().chain([self.to]);
        for next in ahead.by_ref() {
            let step = at.distance(next);
            if step > 0.0 && left <= step {
                let mut rest = vec![at.lerp(next, left / step), next];
                rest.extend(ahead);
                rest.dedup_by(|a, b| a.distance(*b) < f32::EPSILON);
                return rest;
            }
            left -= step;
            at = next;
        }
        vec![self.to]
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
/// transition, which the edge between the two runs to instead of the place,
/// or beside a closed group's box, which the arrow between the place and
/// the box runs from or to (DESIGN §3.13).
///
/// A ghost holds no tokens. It mirrors the highlight of the place it
/// belongs to, and hovering or selecting it is hovering or selecting that
/// place. See [`Ghosting`](crate::Ghosting).
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct GhostView {
    /// The place this is a ghost of.
    pub place: PlaceId,
    /// What it sits beside.
    pub beside: GhostBeside,
    /// Which side of the transition or the box: the ghost of an input or
    /// of an output.
    pub side: GhostSide,
    /// The home place's highlight, copied every frame.
    pub state: PlaceState,
}

/// What a [`GhostView`] sits beside.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GhostBeside {
    /// A transition joined to the place.
    Transition(TransitionId),
    /// The box of the closed group of this name, whose members are joined
    /// to the place: one ghost on each side the place needs, whatever the
    /// number of members.
    Group(String),
}

/// A token on its way through a ghosted edge into its place: it travels to
/// the ghost at this position, and when it gets there it snaps to its slot in
/// the place instead of crossing the drawing.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct ViaGhost(
    /// Where the ghost is.
    pub Vec2,
);

/// The entity for one group of the [`Layout`](crate::Layout) a view is
/// drawn with (DESIGN §3.13): an open group's frame, or a closed group's
/// box.
///
/// A group is a named set of places and transitions of one net, set in its
/// definition, that only drawings read. Open, it is the frame the renderer
/// draws with a dotted outline around the group's places and transitions,
/// and its title: the entity sits just inside the frame's top-left corner,
/// where the title starts, and the frame itself is read from the layout
/// with [`group_bounds`](crate::Layout::group_bounds). Closed, it is one
/// box with a dotted outline, the group's name and the count of tokens in
/// its places, which the arrows of its members end at: the entity sits at
/// the box's centre, read from the layout with
/// [`group_box`](crate::Layout::group_box), and the members have no entity
/// of their own. The nodes in no group have no entity of this kind.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct GroupView {
    /// The group's name, as the net declares it, whole: any string, the
    /// empty one included.
    pub name: String,
    /// Whether the view draws it closed, as one box.
    pub closed: bool,
}

/// The entity for one edge, between the two entities it joins, or for one
/// arrow of a closed group's box, which stands for every edge in one
/// direction between the box and one node or between two boxes (DESIGN
/// §3.13).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeView {
    /// Where the arrow starts: the place (or its ghost, if the place is
    /// ghosted) for an input edge, the transition for an output one, or a
    /// closed group's box ([`GroupView`]).
    pub from: Entity,
    /// Where the arrow ends.
    pub to: Entity,
    /// Which direction this is, and what it carries.
    pub kind: EdgeViewKind,
    /// Whether the layout set this edge aside to break a cycle, in which
    /// case it is drawn as a curve bowing out to one side.
    pub back: bool,
    /// Whether it crosses a group's frame: its place and its transition are
    /// drawn in different parts of the layout, one open group and another,
    /// or an open group and the nodes in no group. It took no part in the
    /// layout, and is drawn fainter. Never true for an edge to a ghost.
    pub cross_group: bool,
    /// Where it stands among the edges joining its two nodes in its
    /// direction, which are drawn as arrows of their own. A closed group's
    /// arrow is [`Fan::LONE`], whatever it stands for.
    pub fan: Fan,
}

/// Where an edge stands among the edges that join its two nodes in one
/// direction: the `nth` of `count`, from 0, in the order the net declares
/// them, over a connection the order of `edges[]` (protocol §5.1). Two
/// take edges of one transition on one place, each taking a token of its
/// own, are two; each is drawn as an arrow of its own, a quadratic curve
/// through the layout's control point for it
/// ([`Layout::fan`](crate::Layout::fan)), and a lone edge straight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fan {
    /// Which of them, from 0.
    pub nth: usize,
    /// How many there are: 1 for a lone edge.
    pub count: usize,
}

impl Fan {
    /// A lone edge, drawn straight.
    pub const LONE: Fan = Fan { nth: 0, count: 1 };

    /// The `nth` of the edges `layout` counts from `from` to `to`, the last
    /// of them for an `nth` past the count.
    pub(crate) fn of(
        layout: &petritype_layout::Layout,
        (from, to): (petritype_layout::LayoutNode, petritype_layout::LayoutNode),
        nth: usize,
    ) -> Fan {
        let count = layout.edges_between(from, to).max(1);
        Fan {
            nth: nth.min(count - 1),
            count,
        }
    }
}

impl Default for Fan {
    fn default() -> Self {
        Fan::LONE
    }
}

/// The two directions an [`EdgeView`] can have, carrying what each one
/// knows, and the arrow of a closed group that stands for edges of both.
///
/// A closed group's arrow is drawn as the edges it stands for would be
/// when they are all of one kind: input edges that read their place in one
/// way, or output edges, its slot then its first edge's. Otherwise it is
/// [`Merged`](EdgeViewKind::Merged).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdgeViewKind {
    /// place → transition, with how the transition reads the place.
    Input(EdgeKind),
    /// transition → place, with the output slot it writes into.
    Output {
        /// The place's index among the transition's declared outputs.
        slot: usize,
    },
    /// A closed group's arrow standing for edges of more than one kind,
    /// between two boxes or between a box and a node: drawn plainly, solid,
    /// in the edge colour with an open head.
    Merged,
}

/// The ports of its tokens' nets an input edge says its body reaches, as
/// the net declares them (petritype's `reaching`, the protocol's
/// `reaches`, §5.1), in their declared order, on that edge's
/// [`EdgeView`]: written on the canvas beside the edge, `reaches Orders
/// In`, so that the outer drawing shows where the edge ends inside. Only
/// an edge that names some has it. A closed group's arrow, which may stand
/// for several edges, has none; the inspector still lists each edge's.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct EdgeReach(
    /// The port names, never empty.
    pub Vec<String>,
);

/// Which part of the net the view shows.
///
/// The default shows everything. [`Group`](ViewFilter::Group) shows one
/// group of the net and [`Groups`](ViewFilter::Groups) a set of them
/// together (build one with [`ViewFilter::groups`], which turns no names
/// into `All` and one into `Group`). Of each shown group the view has the
/// transitions of that group, its places, and the places those transitions
/// touch, which may be in other groups or in none and are drawn like any
/// other place (a [ghosted](crate::Ghosting) one still as a home node with
/// ghosts at the transitions). A port of a subnet place is in its subnet
/// place's group. The filter names groups only: a node in no group is
/// shown when a shown transition touches it, as the part's layout shows
/// it. The edges drawn are those of the shown transitions. The shown part
/// is laid out on its own by
/// [`Layout::compute_subgraph`](crate::Layout::compute_subgraph): one group
/// is a plain drawing with no frame and no packing of the others; two or
/// more are packed side by side, each in its own frame, and the foreign
/// places the shown transitions touch sit in a frameless block of their
/// own. The camera frames the part again when the filter changes.
///
/// With a set, the ghosting rules apply to the set as a whole. A ghosted
/// place of a group outside the set has ghosts and no home node; one inside
/// the set keeps its home. Every node is drawn under its whole name.
///
/// A group the filter shows is drawn open whatever the view closes
/// ([`ClosedGroups`](crate::ClosedGroups)); another group of the part that
/// the view closes is drawn as its box, as the layout draws it.
///
/// A group the net does not have shows everything, and so does an empty
/// set or one none of whose names match anything, so a typo does not blank
/// the view. A set with some unmatched names shows the ones that match.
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
    /// One group, by name.
    Group(String),
    /// A set of groups, by name, shown together. Prefer
    /// [`ViewFilter::groups`], which keeps the filter in its canonical
    /// form: a set built directly from one name is not equal to the `Group`
    /// of that name, so changing between the two refits the camera.
    Groups(BTreeSet<String>),
}

impl ViewFilter {
    /// A filter showing the group called `name`.
    pub fn group(name: impl Into<String>) -> Self {
        Self::Group(name.into())
    }

    /// A filter showing the groups called `names` together: no names give
    /// [`All`](ViewFilter::All), one gives [`Group`](ViewFilter::Group),
    /// and a repeated name counts once.
    pub fn groups<S: Into<String>>(names: impl IntoIterator<Item = S>) -> Self {
        let mut set: BTreeSet<String> = names.into_iter().map(Into::into).collect();
        match set.len() {
            0 => Self::All,
            1 => Self::Group(set.pop_first().unwrap_or_default()),
            _ => Self::Groups(set),
        }
    }

    /// Whether the group called `group` is shown. Everything is shown under
    /// [`All`](ViewFilter::All), and under an empty `Groups` set, as the
    /// mirror does.
    pub fn includes(&self, group: &str) -> bool {
        match self {
            Self::All => true,
            Self::Group(name) => name == group,
            Self::Groups(set) => set.is_empty() || set.contains(group),
        }
    }

    /// The groups this filter shows, in name order, or `None` for
    /// everything. An empty `Groups` set gives `Some` of nothing, which the
    /// mirror treats as everything.
    pub fn group_names(&self) -> Option<Vec<&str>> {
        match self {
            Self::All => None,
            Self::Group(name) => Some(vec![name]),
            Self::Groups(set) => Some(set.iter().map(String::as_str).collect()),
        }
    }

    /// The one group this filter shows, or `None` for everything **and for
    /// a [`Groups`](ViewFilter::Groups) set**; use
    /// [`group_names`](ViewFilter::group_names) to cover sets.
    pub fn group_name(&self) -> Option<&str> {
        match self {
            Self::Group(name) => Some(name),
            Self::All | Self::Groups(_) => None,
        }
    }
}

/// Which view entity stands for which part of the net.
///
/// Rebuilt from scratch whenever the net's [`Epoch`] moves or the
/// [`ViewFilter`] changes, and holding only what the filter shows; the token map
/// is kept exact by the event mirror, so after every frame its keys are
/// precisely the tokens of the shown places, the ports of subnet places
/// aside: their tokens are the subnets', under the subnets' ids, and are
/// never drawn as discs in the net around them (DESIGN §3.12).
#[derive(Resource, Debug, Default)]
pub struct ViewIndex {
    /// One entity per place: a subnet place's is its box, and each of its
    /// ports has one too, at its circle.
    pub places: HashMap<PlaceId, Entity>,
    /// One entity per transition.
    pub transitions: HashMap<TransitionId, Entity>,
    /// One entity per token currently in the net's own shown places.
    pub tokens: HashMap<TokenId, Entity>,
    /// One entity per edge, in the order the source reported them.
    pub edges: Vec<Entity>,
    /// One entity per ghost beside a transition, by the place, the
    /// transition and the side.
    pub ghosts: HashMap<(PlaceId, TransitionId, GhostSide), Entity>,
    /// One entity per ghost beside a closed group's box, by the place, the
    /// group and the side.
    pub group_ghosts: HashMap<(PlaceId, String, GhostSide), Entity>,
    /// One entity per group drawn, an open one's frame or a closed one's
    /// box, in the layout's order: the order the net declares its groups
    /// in. Empty for a net with no groups.
    pub groups: Vec<Entity>,
    /// The same entities, by the group's name.
    pub(crate) by_group: HashMap<String, Entity>,
    /// The places in declaration order.
    pub place_order: Vec<PlaceId>,
    /// The transitions in declaration order.
    pub transition_order: Vec<TransitionId>,
    /// The places this net has for ports of its subnet places, shown or
    /// not, whose tokens the view does not draw.
    pub(crate) windows: HashSet<PlaceId>,
    /// The epoch this view was built from, or `None` before the first build
    /// and after a reset.
    pub(crate) epoch: Option<Epoch>,
    /// The filter this view was built with.
    pub(crate) filter: ViewFilter,
    /// The groups this view was built with closed (DESIGN §3.13).
    pub(crate) closed: BTreeSet<String>,
    /// The kinds of the input edges between each place and transition, in
    /// the source's order, the `nth` being the edge whose [`Fan`] is the
    /// `nth`: what [`ViewIndex::edges_travelled`] reads.
    pub(crate) inputs: HashMap<(PlaceId, TransitionId), Vec<EdgeKind>>,
}

impl ViewIndex {
    /// The [`Epoch`] this view was built from, or `None` if it has not been
    /// built yet.
    pub fn epoch(&self) -> Option<Epoch> {
        self.epoch
    }

    /// For each token of a firing of `transition`, in the order the firing
    /// names them, by its place and its side, which of the edges between
    /// the two on that side it travels, as the `nth` ([`Fan`]). A token put
    /// out goes by the `k`th output edge to its place. A token taken, or
    /// given back, goes by the consuming edge that took it (protocol §5.1):
    /// the consuming edges between the place and the transition take in
    /// their order, a take or a take-where one token, a take-all or a drain
    /// every token left, wherever the other input edges stand among them.
    /// Between two the view has no input edge for, the `k`th token goes by
    /// the `k`th edge.
    pub(crate) fn edges_travelled(
        &self,
        transition: TransitionId,
        legs: impl IntoIterator<Item = (PlaceId, GhostSide)>,
    ) -> Vec<usize> {
        let mut seen: HashMap<(PlaceId, GhostSide), usize> = HashMap::new();
        legs.into_iter()
            .map(|(place, side)| {
                let k = seen.entry((place, side)).or_default();
                let nth = match (side, self.inputs.get(&(place, transition))) {
                    (GhostSide::Input, Some(kinds)) => taken_by(kinds, *k),
                    _ => *k,
                };
                *k += 1;
                nth
            })
            .collect()
    }
}

/// Which of `kinds`, the input edges between a place and a transition in
/// their order, took the `k`th token a firing consumed from the place: the
/// consuming ones take in turn, one token for a take or a take-where and
/// every token left for a take-all or a drain, and the others none. Past
/// the last, the last consuming edge; with none, the `k`th edge.
fn taken_by(kinds: &[EdgeKind], k: usize) -> usize {
    let mut before = k;
    let mut last = None;
    for (nth, kind) in kinds.iter().enumerate() {
        if !kind.consumes() {
            continue;
        }
        last = Some(nth);
        let takes_one = matches!(kind, EdgeKind::Take | EdgeKind::TakeWhere);
        if before == 0 || !takes_one {
            return nth;
        }
        before -= 1;
    }
    last.unwrap_or(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A place's line comes from its own net: a port dotted, in a closed
    /// net or one declared open; another place solid in a closed net and
    /// dashed in an open one; a subnet place's box, and the circle on it
    /// for its subnet's port, solid either way.
    #[test]
    fn a_places_line_says_whether_it_is_a_port_and_whether_its_net_is_open() {
        use petritype::{NetBuilder, TakeEdge};

        use crate::reader::NetView;

        let world = |open: bool| {
            let mut level = NetBuilder::new();
            let lobby = level.place::<u32>("Lobby");
            level.port(lobby);
            let level = level.build().expect("the level builds");
            let mut b = NetBuilder::new();
            let door = b.place::<u32>("Door");
            let hall = b.place::<u32>("Hall");
            b.port(door);
            let subnet = b.subnet_place("Level", level);
            let lobby = b.port_of::<u32>(subnet, "Lobby");
            b.transition("Enter", (TakeEdge(hall),), (lobby,), |n: u32| (n,));
            if open {
                b.open();
            }
            b.build().expect("the world builds")
        };
        for (open, hall) in [(false, PlaceLine::Solid), (true, PlaceLine::Dashed)] {
            let net = world(open);
            let view = NetView::of_local(&net);
            let lines: Vec<(String, PlaceLine)> = view
                .places()
                .iter()
                .map(|place| (place.name.clone(), PlaceLine::of(place, view.is_open())))
                .collect();
            let expected = [
                ("Door", PlaceLine::Dotted),
                ("Hall", hall),
                ("Level", PlaceLine::Solid),
                ("Lobby", PlaceLine::Solid),
            ]
            .map(|(name, line)| (name.to_string(), line));
            assert_eq!(lines, expected, "open {open}");
        }
    }

    #[test]
    fn a_set_of_groups_is_normalised_and_asked_by_name() {
        assert_eq!(ViewFilter::groups(Vec::<String>::new()), ViewFilter::All);
        assert_eq!(ViewFilter::groups(["A", "A"]), ViewFilter::group("A"));
        let both = ViewFilter::groups(["B", "A"]);
        assert_eq!(both, ViewFilter::groups(["A", "B"]));
        assert_eq!(both.group_names(), Some(vec!["A", "B"]));
        assert_eq!(both.group_name(), None);
        assert_eq!(ViewFilter::group("A").group_names(), Some(vec!["A"]));
        assert_eq!(ViewFilter::group("A").group_name(), Some("A"));
        assert_eq!(ViewFilter::All.group_names(), None);
        assert!(both.includes("A") && both.includes("B") && !both.includes("C"));
        // A name is whole: the empty one is a group's name like any other.
        assert!(ViewFilter::group("").includes("") && !ViewFilter::group("").includes("A"));
        assert!(!ViewFilter::group("A/B").includes("A"));
        assert!(ViewFilter::All.includes("anything"));
        assert!(ViewFilter::Groups(BTreeSet::new()).includes("A"));
    }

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

    /// How far along `tween`'s path, by length, the point it is at lies.
    fn covered(tween: &Tween) -> f32 {
        let at = tween.position();
        let points: Vec<Vec2> = tween.points().collect();
        let mut so_far = 0.0;
        for pair in points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let step = a.distance(b);
            let along = (at - a).dot(b - a) / step;
            if (0.0..=step + 1e-3).contains(&along)
                && (a + (b - a) * along / step).distance(at) < 1e-3
            {
                return so_far + along;
            }
            so_far += step;
        }
        panic!("{at} is not on the path");
    }

    #[test]
    fn a_path_is_paced_evenly_by_length_and_eased_over_the_whole_move() {
        // An L, 10 long then 30: a quarter of the length by the corner.
        let path = [Vec2::ZERO, Vec2::new(10.0, 0.0), Vec2::new(10.0, 30.0)];
        let mut tween = Tween::along(path, Duration::from_secs(1));
        assert_eq!(tween.corners(), [Vec2::new(10.0, 0.0)]);
        assert_eq!(tween.length(), 40.0);
        // The same move straight, as long.
        let mut straight = Tween::new(Vec2::ZERO, Vec2::new(40.0, 0.0), Duration::from_secs(1));
        for millis in (0..=1000).step_by(50) {
            tween.elapsed = Duration::from_millis(millis);
            straight.elapsed = tween.elapsed;
            let t = millis as f32 / 1000.0;
            let eased = t * t * (3.0 - 2.0 * t);
            assert!(
                (covered(&tween) - eased * 40.0).abs() < 1e-3,
                "at {millis} ms: equal times, equal lengths, eased once"
            );
            assert!((covered(&tween) - straight.position().x).abs() < 1e-3);
        }
        tween.elapsed = Duration::from_millis(500);
        assert!(
            tween.position().distance(Vec2::new(10.0, 10.0)) < 1e-3,
            "halfway by length"
        );
    }

    #[test]
    fn two_points_are_the_straight_move_as_before() {
        let (from, to) = (Vec2::new(1.0, 2.0), Vec2::new(7.0, -3.0));
        let mut straight = Tween::new(from, to, Duration::from_secs(1));
        let mut path = Tween::along([from, to], Duration::from_secs(1));
        assert_eq!(path, straight);
        assert!(straight.is_straight());
        for millis in [0, 130, 500, 870, 1000, 1200] {
            straight.elapsed = Duration::from_millis(millis);
            path.elapsed = straight.elapsed;
            assert_eq!(straight.position(), from.lerp(to, straight.progress()));
            assert_eq!(path.position(), straight.position());
        }
    }

    #[test]
    fn a_move_takes_its_duration_whatever_its_length() {
        let second = Duration::from_secs(1);
        let short = Tween::along([Vec2::ZERO, Vec2::X], second);
        let long = Tween::along(
            [Vec2::ZERO, Vec2::new(500.0, 0.0), Vec2::new(500.0, 900.0)],
            second,
        );
        for mut tween in [short, long] {
            tween.elapsed = Duration::from_millis(999);
            assert!(!tween.is_finished());
            tween.elapsed = second;
            assert!(tween.is_finished());
            assert_eq!(tween.position(), tween.to);
        }
    }

    #[test]
    fn a_path_longer_than_a_tween_holds_keeps_its_ends_and_evenly_chosen_points() {
        let path: Vec<Vec2> = (0..100).map(|i| Vec2::new(i as f32, 0.0)).collect();
        let tween = Tween::along(path, Duration::from_secs(1));
        assert_eq!(tween.points().count(), Tween::MAX_POINTS);
        assert_eq!((tween.from, tween.to), (Vec2::ZERO, Vec2::new(99.0, 0.0)));
        let xs: Vec<f32> = tween.points().map(|p| p.x).collect();
        assert!(xs.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(Tween::along([], Duration::ZERO).position(), Vec2::ZERO);
        assert_eq!(
            Tween::along([Vec2::ONE], Duration::ZERO).position(),
            Vec2::ONE
        );
    }

    #[test]
    fn the_path_still_ahead_starts_where_the_move_is() {
        let path = [
            Vec2::ZERO,
            Vec2::X,
            Vec2::new(1.0, 1.0),
            Vec2::new(2.0, 1.0),
        ];
        let mut tween = Tween::along(path, Duration::from_secs(2));
        assert_eq!(tween.remaining(), path, "nothing covered yet");

        // Half the time is half the length under smoothstep: the middle of
        // the second leg.
        tween.elapsed = Duration::from_secs(1);
        assert_eq!(
            tween.remaining(),
            [
                Vec2::new(1.0, 0.5),
                Vec2::new(1.0, 1.0),
                Vec2::new(2.0, 1.0)
            ]
        );

        tween.elapsed = Duration::from_secs(2);
        assert_eq!(tween.remaining(), [Vec2::new(2.0, 1.0)]);

        let waiting = Tween::along(path, Duration::from_secs(2)).delayed(Duration::from_secs(1));
        assert_eq!(waiting.remaining(), path, "the whole path while it waits");
    }

    #[test]
    fn a_tween_without_a_delay_never_waits() {
        let tween = Tween::new(Vec2::ZERO, Vec2::X, Duration::from_secs(1));
        assert!(!tween.is_waiting());
        assert_eq!(tween.position(), Vec2::ZERO);
    }

    /// A consumed token goes by the consuming edge that took it, among the
    /// edges between its place and its transition: the takes one token
    /// each in turn, a take-all or a drain every token left, the others
    /// none, wherever they stand (protocol §5.1). A token put out goes by
    /// the `k`th output edge, and with no input edge known, the `k`th edge.
    #[test]
    fn a_consumed_token_goes_by_the_consuming_edge_that_took_it() {
        use EdgeKind::{Drain, Mutate, Read, Snapshot, Take, TakeAll, TakeWhere};
        let (place, other) = (PlaceId::new(0), PlaceId::new(1));
        let t = TransitionId::new(0);
        let travelled = |kinds: &[EdgeKind], legs: &[(PlaceId, GhostSide)]| {
            let mut index = ViewIndex::default();
            index.inputs.insert((place, t), kinds.to_vec());
            index.edges_travelled(t, legs.iter().copied())
        };
        let taken = |n| vec![(place, GhostSide::Input); n];
        assert_eq!(travelled(&[Snapshot, Take, TakeWhere], &taken(2)), [1, 2]);
        assert_eq!(travelled(&[Take, Mutate, Take, Read], &taken(2)), [0, 2]);
        assert_eq!(
            travelled(&[Snapshot, Take, Drain], &taken(4)),
            [1, 2, 2, 2],
            "the take's one, then the drain's every one left"
        );
        assert_eq!(travelled(&[Mutate, TakeAll], &taken(3)), [1, 1, 1]);
        assert_eq!(
            travelled(&[Take, Take], &taken(3)),
            [0, 1, 1],
            "past the last"
        );
        assert_eq!(
            travelled(&[Snapshot], &taken(2)),
            [0, 1],
            "no consuming edge"
        );
        let mixed = [
            (other, GhostSide::Input),
            (place, GhostSide::Input),
            (place, GhostSide::Output),
            (place, GhostSide::Input),
        ];
        assert_eq!(
            travelled(&[Snapshot, Take, Take], &mixed),
            [0, 1, 0, 2],
            "each place and side counted apart, an output by position"
        );
    }
}
