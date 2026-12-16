//! What the mirror spawns.
//!
//! The components here are the *view*: one entity per place, transition,
//! arc and token, each carrying the net-side identifier it stands for, plus
//! the highlight state and the tweens that animate tokens between places.
//! They hold no rendering of their own, so the whole mirror runs under
//! `MinimalPlugins` and the tests need no window.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use bevy::prelude::*;
use petritype::{ArcKind, Count, Does, FiringId, PlaceId, TokenId, TransitionId};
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
/// puts tokens into it. Under a Fire or a Step the highlight lasts until its
/// animation is over; otherwise a [`PlaceFlash`] clears it.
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
/// [`PlaceState::Idle`]. It does not tick while a Fire or a Step is under
/// way, because it clears its own highlights when its animation ends.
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
/// precedence: a failure [`Flash`] wins, then being one the Fire or Step
/// under way launched, then being in flight, then having a firing
/// reserved, then the switch, then being enabled and not launching, then
/// being firable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TransitionState {
    /// Switched on, but cannot fire right now: not enabled.
    #[default]
    Idle,
    /// Could fire right now: firable, enabled and held back by no
    /// transition of higher priority, and a token free for it.
    Enabled,
    /// Enabled and not launching, whatever the reason: held back by a
    /// transition of higher priority, or firable and waiting for a free
    /// token or for a thread (DESIGN §3.18). Drawn between idle and lit, the reason said on
    /// hover and in the inspector.
    Waiting,
    /// Launched by the Fire or Step under way: its inputs are travelling to it, or its
    /// outputs are travelling away from it.
    Selected,
    /// In flight: a firing of it is, however many are.
    Running,
    /// A firing of it is reserved and waits for its launch, or is between
    /// tries and waits for its next, and none is in flight: it is not
    /// working.
    Reserved,
    /// Its last firing failed, for the length of a [`Flash`].
    Failed,
    /// Switched off with `Net::switch_off`.
    SwitchedOff,
}

/// The mark of a token a firing holds (DESIGN §3.19): a token a firing
/// reserved took, drawn in its place until the launch, or a token a read
/// arc holds while its firing runs. One mark for both: a ring round it in
/// the colour of its holders' state, a small number of them when more
/// than one holds it, and its holders lit while it is hovered. Kept on the
/// token entities of the canvas and of each pane by the mirror; a token
/// free has none.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct HeldMark {
    /// Whether every firing that holds it waits, reserved or between
    /// tries; one in flight among them rings it as running.
    pub reserved: bool,
    /// How many firings hold it, in this net and in the net on the other
    /// side of a port.
    pub holders: usize,
    /// The transitions of this net whose firings hold it, lit while it is
    /// hovered.
    pub transitions: Vec<TransitionId>,
}

impl HeldMark {
    /// The mark of a token held by `holders`, the transitions of this net
    /// found by name with `own`; `None` for a token free.
    pub(crate) fn of(
        holders: &[crate::reader::HolderSummary],
        own: impl Fn(&str) -> Option<TransitionId>,
    ) -> Option<Self> {
        if holders.is_empty() {
            return None;
        }
        let mut seen = HashSet::new();
        let transitions: Vec<TransitionId> = holders
            .iter()
            .filter(|holder| holder.net.is_none())
            .filter_map(|holder| own(&holder.transition))
            .filter(|&transition| seen.insert(transition))
            .collect();
        Some(HeldMark {
            reserved: holders
                .iter()
                .all(|holder| holder.reserved || holder.between_tries),
            holders: holders.len(),
            transitions,
        })
    }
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

/// A failure's flash, held until the tokens its firing took are in at its
/// transition (DESIGN §4.4): when the countdown runs out, a transition
/// takes a [`Flash`], and the box of the closed group hiding one a
/// [`GroupFlash`].
#[derive(Component, Debug)]
pub(crate) struct FlashAfter {
    /// The countdown, ticked with `Time::delta`.
    pub(crate) left: Timer,
    /// Whether it is a closed group's box.
    pub(crate) group: bool,
}

impl FlashAfter {
    /// A flash `wait` from now, of a transition or of a group's box.
    pub(crate) fn new(wait: Duration, group: bool) -> Self {
        Self {
            left: Timer::new(wait, TimerMode::Once),
            group,
        }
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
    /// The token rendered with `Net::label`, refreshed by a `Mutated`, a
    /// replace of the token.
    pub label: String,
    /// How many tokens the nets it holds hold between them, or `None` for
    /// a token that holds no nets: read with
    /// [`NetView::inner_count`](crate::NetView::inner_count) and refreshed
    /// when an inner net moves (DESIGN §3.5). A token with a count is drawn
    /// with a ring round it, and its badge shows the count while it is
    /// hovered or selected.
    pub inner_count: Option<usize>,
}

/// The fill a token's runtime gave it (`fill`, `#rrggbb`, protocol
/// §5.3), which it is drawn with in place of the theme's token colour,
/// ringed in the theme's so that it reads on either theme.
///
/// Kept by the mirror on the token's entity, from the state, a produced
/// entry's fourth element, an `added` and a `mutated` that carries one; a
/// token without one, with one that is not `#rrggbb`, or of a net in
/// process has none, and is drawn in the theme's colour.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct TokenFill(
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

/// The firing a [`Departing`] token's transition took it for: of several
/// firings of one transition in flight at once, a step waits for its own
/// firing's tokens alone.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TakenBy(pub(crate) FiringId);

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
    /// One solid outline: a place of an encapsulated net that is no port, a
    /// subnet place's box, and a port's circle on that box.
    #[default]
    Solid,
    /// Dashed: a place of a net declared exposed that is neither a port nor
    /// a subnet place, which anyone outside may write.
    Dashed,
    /// Dotted: a port, a place its own net's definition marks, seen in
    /// that net, exposed or encapsulated.
    Dotted,
}

impl PlaceLine {
    /// The line of `place` in a net that declares itself `exposed` or not.
    pub(crate) fn of(place: &PlaceSummary, exposed: bool) -> PlaceLine {
        match place.kind {
            PlaceKind::Ordinary if place.port => PlaceLine::Dotted,
            PlaceKind::Ordinary if exposed => PlaceLine::Dashed,
            _ => PlaceLine::Solid,
        }
    }
}

/// An entity of a pane's drawing rather than the canvas's: a place,
/// transition, arc or token of the inner net a pane shows (the side panel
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
/// firing whose tokens come out while those it took may still be on their
/// way in (a remote step, a landing told with its launch, or a failure),
/// whose produced tokens, or those it gives back, wait at the transition
/// until its taken tokens have arrived, so that the firing plays as in,
/// then out, or in, then back (DESIGN §4.4). `elapsed` counts the wait too;
/// the entity stays at `from` until it is over.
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
    /// token passed on needs, in along one drawn arrow and out along
    /// another.
    pub const MAX_POINTS: usize = 64;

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
        self.elapsed >= self.delay.saturating_add(self.duration)
    }

    /// How long until the move is over, the wait included.
    pub(crate) fn time_left(&self) -> Duration {
        self.delay
            .saturating_add(self.duration)
            .saturating_sub(self.elapsed)
    }
}

/// The entity for one ghost of a ghosted place: a small copy of it beside one
/// transition, which the arc between the two runs to instead of the place,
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

/// A token on its way through a ghosted arc into its place: it travels to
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

/// The line under a net's drawing that says how the net settles a conflict
/// among the transitions it could launch, where it departs from the
/// default: `ties: last declared`, `ties: round robin`, or `selector:
/// prefer_urgent` (DESIGN §3.18). On the canvas and in a pane alike.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub(crate) struct NetCaption(pub(crate) String);

/// The entity for one cell of a place that holds nets (DESIGN §3.16): a
/// place of the nets its tokens carry that a reach of an arc at it names,
/// where the layout puts it ([`Layout::reach_cell`](crate::Layout::reach_cell)),
/// drawn as a port in a subnet place's box is, a small circle with its name
/// beside it where the layout leaves room, and in its tooltip. A port that
/// holds nets holds its cells in its box, where they have no names drawn.
#[derive(Component, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReachCellView {
    /// The place that holds the nets: the arcs' place, a port included.
    pub place: PlaceId,
    /// The place reached, by its name in the nets.
    pub name: String,
}

/// The entity for one arrow of a reach entry (DESIGN §3.16), between a
/// transition and a cell ([`ReachCellView`]): into the cell for what the
/// body puts there, drawn as an output arc is, and out of it to the
/// transition for what the body removes there, drawn as an arc that takes
/// as many. An entry that does both has both, drawn apart.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct ReachArrow {
    /// The place that holds the nets: the reaching arc's place.
    pub place: PlaceId,
    /// The place reached, by its name in the nets: the cell's.
    pub cell: String,
    /// The reaching arc's transition.
    pub transition: TransitionId,
    /// How it is drawn: from the transition's entity to the cell's as
    /// [`ArcViewKind::Output`] for a put, from the cell's to the
    /// transition's as an [`ArcViewKind::Input`] that takes for a removal,
    /// never curved as a back-arc, and fanned apart from the other arrows
    /// between the two.
    pub arrow: ArcView,
}

/// The entity for one arc, between the two entities it joins, or for one
/// arrow of a closed group's box, which stands for every arc in one
/// direction between the box and one node or between two boxes (DESIGN
/// §3.13).
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArcView {
    /// Where the arrow starts: the place (or its ghost, if the place is
    /// ghosted) for an input arc, the transition for an output one, or a
    /// closed group's box ([`GroupView`]).
    pub from: Entity,
    /// Where the arrow ends.
    pub to: Entity,
    /// Which direction this is, and what it carries.
    pub kind: ArcViewKind,
    /// Whether the layout set this arc aside to break a cycle, in which
    /// case it is drawn as a curve bowing out to one side.
    pub back: bool,
    /// Whether it crosses a group's frame: its place and its transition are
    /// drawn in different parts of the layout, one open group and another,
    /// or an open group and the nodes in no group. It took no part in the
    /// layout, and is drawn fainter. Never true for an arc to a ghost.
    pub cross_group: bool,
    /// Where it stands among the arcs joining its two nodes in its
    /// direction, which are drawn as arrows of their own. A closed group's
    /// arrow is [`Fan::LONE`], whatever it stands for.
    pub fan: Fan,
}

/// Where an arc stands among the arcs that join its two nodes in one
/// direction: the `nth` of `count`, from 0, in the order the net declares
/// them, over a connection the order of `arcs[]` (protocol §5.1). Two
/// take arcs of one transition on one place, each taking a token of its
/// own, are two; each is drawn as an arrow of its own, a quadratic curve
/// through the layout's control point for it
/// ([`Layout::fan`](crate::Layout::fan)), and a lone arc straight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fan {
    /// Which of them, from 0.
    pub nth: usize,
    /// How many there are: 1 for a lone arc.
    pub count: usize,
}

impl Fan {
    /// A lone arc, drawn straight.
    pub const LONE: Fan = Fan { nth: 0, count: 1 };

    /// The `nth` of the arcs `layout` counts from `from` to `to`, the last
    /// of them for an `nth` past the count.
    pub(crate) fn of(
        layout: &petritype_layout::Layout,
        (from, to): (petritype_layout::LayoutNode, petritype_layout::LayoutNode),
        nth: usize,
    ) -> Fan {
        let count = layout.arcs_between(from, to).max(1);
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

/// The two directions an [`ArcView`] can have, carrying what each one
/// knows, and the arrow of a closed group that stands for arcs of both.
///
/// A closed group's arrow is drawn as the arcs it stands for would be
/// when they are all alike: input arcs that declare the same
/// ([`InputArc`]), or output arcs. Otherwise it is
/// [`Merged`](ArcViewKind::Merged).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArcViewKind {
    /// place → transition, with what the arc declares.
    Input(InputArc),
    /// transition → place.
    Output,
    /// A closed group's arrow standing for arcs that are not all alike,
    /// between two boxes or between a box and a node: drawn plainly, a
    /// solid line in the arc colour with a filled arrowhead and nothing at
    /// its tail.
    Merged,
}

/// What an input arc does with the tokens of its place, as the viewer
/// draws and describes it: the core's [`Does`], and
/// [`Unknown`](InputDoes::Unknown) for what this version does not know,
/// which a newer runner may send (protocol §5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputDoes {
    /// Takes its tokens out of the place: a take arc, or a reset arc for
    /// every token.
    Take,
    /// Lends the body its tokens where they lie, to look at: a read arc,
    /// or a survey arc for every token.
    Read,
    /// Hands the body nothing, and enables its transition only while the
    /// place holds fewer than its count of tokens its filter accepts: an
    /// inhibitor arc.
    Inhibit,
    /// What this version does not know: drawn as unknown, never as an arc
    /// that takes, and no token travels it.
    Unknown,
}

impl InputDoes {
    /// The core's `does`, or [`Unknown`](InputDoes::Unknown) for one this
    /// version does not know.
    pub fn of(does: Does) -> Self {
        match does {
            Does::Take => InputDoes::Take,
            Does::Read => InputDoes::Read,
            Does::Inhibit => InputDoes::Inhibit,
            _ => InputDoes::Unknown,
        }
    }

    /// The wire's word for it (protocol §5.1), `"take"`, `"read"` or
    /// `"inhibit"`, and [`Unknown`](InputDoes::Unknown) for any other,
    /// `"mutate"` and `"snapshot"` from an older runner among them.
    pub fn named(word: &str) -> Self {
        match word {
            "take" => InputDoes::Take,
            "read" => InputDoes::Read,
            "inhibit" => InputDoes::Inhibit,
            _ => InputDoes::Unknown,
        }
    }

    /// The core's `does`, or `None` for [`Unknown`](InputDoes::Unknown).
    pub fn does(self) -> Option<Does> {
        match self {
            InputDoes::Take => Some(Does::Take),
            InputDoes::Read => Some(Does::Read),
            InputDoes::Inhibit => Some(Does::Inhibit),
            InputDoes::Unknown => None,
        }
    }
}

/// What an input arc declares, as the viewer draws it: what it does with
/// its tokens, how many and whether it has a filter. The same for a net in
/// process and a remote one, whose wire says it in `does`, `list_of` or
/// `count`, `at_least` and `filter` (protocol §5.1). The filter itself is
/// the arc's, in [`ArcSummary`](crate::ArcSummary), and so is its reach,
/// which is drawn at the place that holds the nets ([`ReachArrow`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InputArc {
    /// What it does with its tokens.
    pub does: InputDoes,
    /// How many: one token, a number, the literature's arc weight (a list
    /// declared on an arc that takes or reads, a 1 included; for an
    /// inhibitor arc the number of tokens that holds its transition back),
    /// or every token with a least.
    pub count: Count,
    /// Whether it has a filter.
    pub filtered: bool,
}

impl InputArc {
    /// An arc that does `does` with `count` tokens, with no filter.
    pub const fn new(does: InputDoes, count: Count) -> Self {
        InputArc {
            does,
            count,
            filtered: false,
        }
    }

    /// The core's arc, `kind`, with a filter or without, `filtered`.
    pub fn of(kind: ArcKind, filtered: bool) -> Self {
        InputArc {
            does: InputDoes::of(kind.does),
            count: kind.count,
            filtered,
        }
    }

    /// The same arc with a filter.
    pub const fn with_filter(self) -> Self {
        InputArc {
            filtered: true,
            ..self
        }
    }

    /// Whether firing through the arc removes tokens from its place: a
    /// take arc or a reset arc.
    pub fn consumes(self) -> bool {
        self.does == InputDoes::Take
    }
}

#[cfg(test)]
impl InputArc {
    /// A take arc of one token.
    pub(crate) const TAKE: InputArc = InputArc::new(InputDoes::Take, Count::One);
    /// A read arc of one token.
    pub(crate) const READ: InputArc = InputArc::new(InputDoes::Read, Count::One);
}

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
/// it. The arcs drawn are those of the shown transitions. The shown part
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
    /// One entity per arc, in the order the source reported them.
    pub arcs: Vec<Entity>,
    /// One entity per cell of a place that holds nets ([`ReachCellView`]),
    /// by that place and the name of the place reached.
    pub cells: HashMap<(PlaceId, String), Entity>,
    /// One entity per arrow of a reach entry ([`ReachArrow`]), in the
    /// order the arcs and their entries are declared, an entry's put before
    /// its removal.
    pub reaches: Vec<Entity>,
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
    /// The line under the drawing that says how the net settles a conflict
    /// ([`NetCaption`]), for a net that departs from the default.
    pub(crate) caption: Option<Entity>,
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
    /// What the input arcs between each place and transition declare, in
    /// the source's order, the `nth` being the arc whose [`Fan`] is the
    /// `nth`: what [`ViewIndex::arcs_travelled`] reads.
    pub(crate) inputs: HashMap<(PlaceId, TransitionId), Vec<InputArc>>,
    /// Each token a firing took whose disc may still be on its way in, by
    /// the token, with the firing's id and the disc: a token the firing
    /// passes on goes on as that disc while it is still drawn.
    pub(crate) taken: HashMap<TokenId, (FiringId, Entity)>,
    /// What each firing reserved or between tries took, by its id, from
    /// its reservation or its failed try, or the net's firings when the
    /// view was built: the tokens drawn where they stood, which its launch
    /// or its next try's sends in, and which neither `Launched` nor
    /// `TryLaunched` lists.
    pub(crate) waiting: HashMap<FiringId, Vec<(PlaceId, TokenId)>>,
    /// What each firing in flight took, by its id, from its launch or the
    /// net's firings when the view was built: the tokens a failed try sends
    /// back to be drawn where they stood, which `TryFailed` does not list.
    pub(crate) flying: HashMap<FiringId, Vec<(PlaceId, TokenId)>>,
}

impl ViewIndex {
    /// The [`Epoch`] this view was built from, or `None` if it has not been
    /// built yet.
    pub fn epoch(&self) -> Option<Epoch> {
        self.epoch
    }

    /// For each token of a firing of `transition`, in the order the firing
    /// names them, by its place and its side, which of the arcs between
    /// the two on that side it travels, as the `nth` ([`Fan`]), or `None`
    /// for none. A token put out goes by the `k`th output arc to its place.
    /// A token taken, or given back, goes by the arc that took it (protocol
    /// §5.1): the arcs that take, between the place and the transition,
    /// take in their order, each its count of tokens, or every token left
    /// for a reset arc, wherever the other input arcs stand among them.
    /// Between two the view has no input arc for, the `k`th token goes by
    /// the `k`th arc. No token goes by an arc whose `does` this version
    /// does not know.
    pub(crate) fn arcs_travelled(
        &self,
        transition: TransitionId,
        legs: impl IntoIterator<Item = (PlaceId, GhostSide)>,
    ) -> Vec<Option<usize>> {
        let mut seen: HashMap<(PlaceId, GhostSide), usize> = HashMap::new();
        legs.into_iter()
            .map(|(place, side)| {
                let k = seen.entry((place, side)).or_default();
                let nth = match (side, self.inputs.get(&(place, transition))) {
                    (GhostSide::Input, Some(arcs)) => taken_by(arcs, *k),
                    _ => Some(*k),
                };
                *k += 1;
                nth
            })
            .collect()
    }
}

/// Which of `arcs`, the input arcs between a place and a transition in
/// their order, took the `k`th token a firing consumed from the place: the
/// ones that take, in turn, each its count of tokens, a reset arc every
/// token left, and the others none. Past the last, the last that takes;
/// with none, the `k`th arc, unless the arc that is drawn as, the last
/// past the end, does what this version does not know: then `None`.
fn taken_by(arcs: &[InputArc], k: usize) -> Option<usize> {
    let mut before = k;
    let mut last = None;
    for (nth, arc) in arcs.iter().enumerate() {
        if !arc.consumes() {
            continue;
        }
        last = Some(nth);
        match arc.count.weight() {
            Some(count) if before >= count as usize => before -= count as usize,
            _ => return Some(nth),
        }
    }
    let nth = last.unwrap_or(k);
    let drawn = arcs.get(nth.min(arcs.len().saturating_sub(1)));
    drawn
        .is_none_or(|arc| arc.does != InputDoes::Unknown)
        .then_some(nth)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A place's line comes from its own net: a port dotted, in an encapsulated
    /// net or one declared exposed; another place solid in an encapsulated net
    /// and dashed in an exposed one; a subnet place's box, and the circle on it
    /// for its subnet's port, solid either way.
    #[test]
    fn a_places_line_says_whether_it_is_a_port_and_whether_its_net_is_exposed() {
        use petritype::{Lent, NetBuilder, TakeArc};

        use crate::reader::NetView;

        let world = |exposed: bool| {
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
            b.transition(
                "Enter",
                (TakeArc::new(hall).named("n"),),
                (lobby.named("lobby").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            );
            if exposed {
                b.exposed();
            }
            b.build().expect("the world builds")
        };
        for (exposed, hall) in [(false, PlaceLine::Solid), (true, PlaceLine::Dashed)] {
            let net = world(exposed);
            let view = NetView::of_local(&net);
            let lines: Vec<(String, PlaceLine)> = view
                .places()
                .iter()
                .map(|place| (place.name.clone(), PlaceLine::of(place, view.is_exposed())))
                .collect();
            let expected = [
                ("Door", PlaceLine::Dotted),
                ("Hall", hall),
                ("Level", PlaceLine::Solid),
                ("Lobby", PlaceLine::Solid),
            ]
            .map(|(name, line)| (name.to_string(), line));
            assert_eq!(lines, expected, "exposed {exposed}");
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

    /// Each input arc as petritype writes it is read as it declares: what
    /// it does, its count or its least and whether it has a filter, the
    /// weights, a list of 1 told from an arc that declares none, leasts,
    /// filters on reset and survey arcs, inhibitor arcs and a take that
    /// reaches, read as the same take without one, among them; the wire's
    /// words for what an arc does name the same, and any other word is
    /// unknown, an older runner's `"mutate"` and `"snapshot"` among them.
    #[test]
    fn each_input_arc_is_read_as_it_declares() {
        use InputDoes::{Inhibit, Read, Take};
        use petritype::{
            ArcInfo, Filter, InhibitorArc, Lent, Net, NetBuilder, ReadArc, ResetArc, SurveyArc,
            TakeArc,
        };

        let mut b = NetBuilder::new();
        let p: Vec<_> = (0..15).map(|i| b.place::<u32>(&format!("P{i}"))).collect();
        for &place in &p {
            b.key(place, "k", |n: &u32| *n);
        }
        let one = || Filter::equal("k", 1i64);
        b.transition(
            "Takes",
            (
                TakeArc::new(p[0]).named("n"),
                TakeArc::new(p[1]).list_of(3).named("three"),
                TakeArc::new(p[13]).list_of(1).named("listed"),
                TakeArc::new(p[2]).filter(one()).named("chosen"),
                ResetArc::new(p[3]).named("rest"),
                ResetArc::new(p[4]).at_least(1).named("batch"),
                ResetArc::new(p[5])
                    .at_least(2)
                    .filter(one())
                    .named("crates"),
            ),
            (),
            |_: Lent<u32>,
             _: Vec<Lent<u32>>,
             _: Vec<Lent<u32>>,
             _: Lent<u32>,
             _: Vec<Lent<u32>>,
             _: Vec<Lent<u32>>,
             _: Vec<Lent<u32>>| {},
        );
        b.transition(
            "Reads",
            (
                ReadArc::new(p[6]).named("n"),
                ReadArc::new(p[7]).list_of(2).named("two"),
                ReadArc::new(p[14]).list_of(1).named("listed"),
                ReadArc::new(p[8]).filter(one()).named("chosen"),
                SurveyArc::new(p[9]).named("all"),
                SurveyArc::new(p[10])
                    .at_least(1)
                    .filter(one())
                    .named("staff"),
            ),
            (),
            |_: &u32, _: Vec<&u32>, _: Vec<&u32>, _: &u32, _: Vec<&u32>, _: Vec<&u32>| {},
        )
        .inhibitor(InhibitorArc::new(p[11]).named("closed"))
        .inhibitor(
            InhibitorArc::new(p[12])
                .count(2)
                .filter(one())
                .named("urgent"),
        );
        let mut unit = NetBuilder::new();
        let tray = unit.place::<u32>("Tray");
        unit.port(tray);
        let field = b.place_nested::<Net>("Field");
        b.transition(
            "Reaches",
            (TakeArc::new(field).reaching(["Tray"]).named("unit"),),
            (),
            |_: Lent<Net>| {},
        );
        let net = b.build().expect("the net builds");

        let read: Vec<InputArc> = net
            .arcs()
            .filter_map(|arc| match arc {
                ArcInfo::Input { kind, filter, .. } => Some(InputArc::of(kind, filter.is_some())),
                _ => None,
            })
            .collect();
        let arc = |does, count| InputArc::new(does, count);
        let all = |at_least| Count::All { at_least };
        assert_eq!(
            read,
            [
                arc(Take, Count::One),
                arc(Take, Count::Number(3)),
                arc(Take, Count::Number(1)),
                arc(Take, Count::One).with_filter(),
                arc(Take, all(0)),
                arc(Take, all(1)),
                arc(Take, all(2)).with_filter(),
                arc(Read, Count::One),
                arc(Read, Count::Number(2)),
                arc(Read, Count::Number(1)),
                arc(Read, Count::One).with_filter(),
                arc(Read, all(0)),
                arc(Read, all(1)).with_filter(),
                arc(Inhibit, Count::Number(1)),
                arc(Inhibit, Count::Number(2)).with_filter(),
                // A reach changes nothing of how the arc itself is drawn.
                arc(Take, Count::One),
            ]
        );
        // Only an arc that takes takes.
        assert_eq!(
            read.iter().filter(|arc| arc.consumes()).count(),
            8,
            "{read:?}"
        );

        for (word, does) in [("take", Take), ("read", Read), ("inhibit", Inhibit)] {
            assert_eq!(InputDoes::named(word), does, "{word}");
            assert_eq!(does.does().map(InputDoes::of), Some(does), "{word}");
        }
        for word in ["mutate", "snapshot", "consume", "Take", ""] {
            assert_eq!(InputDoes::named(word), InputDoes::Unknown, "{word:?}");
        }
        assert_eq!(InputDoes::Unknown.does(), None);
        assert!(!arc(InputDoes::Unknown, Count::One).consumes());
    }

    /// A consumed token goes by the arc that took it, among the arcs
    /// between its place and its transition: the arcs that take, each its
    /// count of tokens in turn, a reset arc every token left, the others
    /// none, wherever they stand (protocol §5.1). A token put out goes by
    /// the `k`th output arc, and with no input arc known, the `k`th arc.
    /// None goes by an arc this version does not know.
    #[test]
    fn a_consumed_token_goes_by_the_arc_that_took_it() {
        let (place, other) = (PlaceId::new(0), PlaceId::new(1));
        let t = TransitionId::new(0);
        let travelled = |arcs: &[InputArc], legs: &[(PlaceId, GhostSide)]| {
            let mut index = ViewIndex::default();
            index.inputs.insert((place, t), arcs.to_vec());
            index.arcs_travelled(t, legs.iter().copied())
        };
        let taken = |n| vec![(place, GhostSide::Input); n];
        let some =
            |nths: &[usize]| -> Vec<Option<usize>> { nths.iter().map(|&n| Some(n)).collect() };
        let take = InputArc::TAKE;
        let take_where = InputArc::TAKE.with_filter();
        let read = InputArc::READ;
        let reset = |at_least| InputArc::new(InputDoes::Take, Count::All { at_least });
        let weighted = |count| InputArc::new(InputDoes::Take, Count::Number(count));
        let inhibitor = InputArc::new(InputDoes::Inhibit, Count::Number(1));
        let unknown = InputArc::new(InputDoes::Unknown, Count::One);
        assert_eq!(
            travelled(&[read, take, take_where], &taken(2)),
            some(&[1, 2])
        );
        assert_eq!(
            travelled(&[take, read, take, read], &taken(2)),
            some(&[0, 2])
        );
        assert_eq!(
            travelled(&[read, take, reset(0)], &taken(4)),
            some(&[1, 2, 2, 2]),
            "the take's one, then the reset arc's every one left"
        );
        assert_eq!(travelled(&[read, reset(1)], &taken(3)), some(&[1, 1, 1]));
        assert_eq!(
            travelled(&[take, take], &taken(3)),
            some(&[0, 1, 1]),
            "past the last"
        );
        assert_eq!(
            travelled(&[read], &taken(2)),
            some(&[0, 1]),
            "no arc that takes"
        );
        // A weighted arc's tokens all travel it, and the next arc's after.
        assert_eq!(
            travelled(&[weighted(3), take], &taken(4)),
            some(&[0, 0, 0, 1]),
            "a weight of 3"
        );
        assert_eq!(
            travelled(&[inhibitor, weighted(2), unknown, take], &taken(3)),
            some(&[1, 1, 3]),
            "an inhibitor arc and an unknown one take nothing"
        );
        // An arc this version does not know is travelled by nothing, even
        // where a token would otherwise go by the `k`th arc.
        assert_eq!(travelled(&[unknown], &taken(2)), [None, None]);
        assert_eq!(
            travelled(&[read, unknown], &taken(3)),
            [Some(0), None, None],
            "the second and after are drawn along the unknown one"
        );
        let mixed = [
            (other, GhostSide::Input),
            (place, GhostSide::Input),
            (place, GhostSide::Output),
            (place, GhostSide::Input),
        ];
        assert_eq!(
            travelled(&[read, take, take], &mixed),
            some(&[0, 1, 0, 2]),
            "each place and side counted apart, an output by position"
        );
    }

    #[test]
    fn held_mark_deduplicates_non_adjacent_transitions_in_first_seen_order() {
        let holder = |firing, transition: &str| crate::reader::HolderSummary {
            firing: FiringId::new(firing),
            transition: transition.to_string(),
            net: None,
            reserved: true,
            between_tries: false,
        };
        let holders = [holder(1, "T1"), holder(2, "T2"), holder(3, "T1")];
        let own = |name: &str| match name {
            "T1" => Some(TransitionId::new(1)),
            "T2" => Some(TransitionId::new(2)),
            _ => None,
        };
        let mark = HeldMark::of(&holders, own).expect("held");
        assert_eq!(mark.holders, 3);
        assert_eq!(
            mark.transitions,
            [TransitionId::new(1), TransitionId::new(2)]
        );
    }

    #[test]
    fn tween_handles_duration_max_without_overflow() {
        let mut tween =
            Tween::new(Vec2::ZERO, Vec2::X, Duration::from_secs(1)).delayed(Duration::MAX);
        assert!(tween.is_waiting());
        assert!(!tween.is_finished());
        assert_eq!(tween.time_left(), Duration::MAX);
        assert_eq!(tween.progress(), 0.0);

        tween.elapsed = Duration::MAX;
        assert!(!tween.is_waiting());
        assert!(tween.is_finished());
        assert_eq!(tween.time_left(), Duration::ZERO);
        assert_eq!(tween.progress(), 0.0);
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::*;

        fn finite_point() -> impl Strategy<Value = Vec2> {
            (-500.0f32..500.0f32, -500.0f32..500.0f32).prop_map(|(x, y)| Vec2::new(x, y))
        }

        fn small_duration() -> impl Strategy<Value = Duration> {
            (0u64..=10_000_000u64).prop_map(Duration::from_micros)
        }

        fn any_duration() -> impl Strategy<Value = Duration> {
            prop_oneof![
                Just(Duration::ZERO),
                Just(Duration::MAX),
                small_duration(),
                (any::<u64>(), 0u32..1_000_000_000u32).prop_map(|(s, ns)| Duration::new(s, ns)),
            ]
        }

        fn group_name() -> impl Strategy<Value = String> {
            prop_oneof![
                Just(String::new()),
                Just("Alpha".to_string()),
                Just("Beta".to_string()),
                Just("Gamma".to_string()),
                Just("Delta".to_string()),
                Just("A/B".to_string()),
            ]
        }

        fn input_arc() -> impl Strategy<Value = InputArc> {
            let does = prop_oneof![
                Just(InputDoes::Take),
                Just(InputDoes::Read),
                Just(InputDoes::Inhibit),
                Just(InputDoes::Unknown),
            ];
            let count = prop_oneof![
                Just(Count::One),
                (0u32..5).prop_map(Count::Number),
                (0u32..5).prop_map(|at_least| Count::All { at_least }),
            ];
            (does, count, any::<bool>()).prop_map(|(does, count, filtered)| {
                let arc = InputArc::new(does, count);
                if filtered { arc.with_filter() } else { arc }
            })
        }

        fn holder_summary() -> impl Strategy<Value = crate::reader::HolderSummary> {
            let transition = prop_oneof![
                Just("T0".to_string()),
                Just("T1".to_string()),
                Just("T2".to_string()),
                Just("T3".to_string()),
                Just("Unknown".to_string()),
            ];
            let net = prop_oneof![Just(None), Just(Some("the outer net".to_string()))];
            (any::<u64>(), transition, net, any::<bool>(), any::<bool>()).prop_map(
                |(firing, transition, net, reserved, between_tries)| crate::reader::HolderSummary {
                    firing: FiringId::new(firing),
                    transition,
                    net,
                    reserved,
                    between_tries,
                },
            )
        }

        fn poly_len(points: &[Vec2]) -> f32 {
            points
                .windows(2)
                .map(|pair| pair[0].distance(pair[1]))
                .sum()
        }

        proptest! {
            #![proptest_config(crate::prop::config(256))]

            #[test]
            fn tween_along_preserves_endpoints_bounds_point_count_and_stays_finite(
                path in proptest::collection::vec(finite_point(), 0..=150),
                duration in small_duration(),
            ) {
                let tween = Tween::along(path.iter().copied(), duration);
                let pts: Vec<Vec2> = tween.points().collect();
                prop_assert!(pts.len() >= 2 && pts.len() <= Tween::MAX_POINTS);
                prop_assert!(pts.iter().all(|p| p.is_finite()));

                if let (Some(&first), Some(&last)) = (path.first(), path.last()) {
                    prop_assert_eq!(tween.from, first);
                    prop_assert_eq!(tween.to, last);
                    prop_assert_eq!(pts[0], first);
                    prop_assert_eq!(*pts.last().unwrap(), last);
                } else {
                    prop_assert_eq!(tween.from, Vec2::ZERO);
                    prop_assert_eq!(tween.to, Vec2::ZERO);
                }

                if path.len() >= 2 && path.len() <= Tween::MAX_POINTS {
                    prop_assert_eq!(pts, path);
                }
            }

            #[test]
            fn tween_progress_bounds_monotonicity_smoothstep_symmetry_and_duration_max(
                delay in any_duration(),
                duration in any_duration(),
                e1 in any_duration(),
                e2 in any_duration(),
                sym_us in 1_000u64..=10_000_000u64,
                delta_frac in 0.0f64..=0.5f64,
            ) {
                let (lo, hi) = (e1.min(e2), e1.max(e2));
                let mut t_lo = Tween::new(Vec2::ZERO, Vec2::X, duration).delayed(delay);
                t_lo.elapsed = lo;
                let mut t_hi = t_lo;
                t_hi.elapsed = hi;

                let p_lo = t_lo.progress();
                let p_hi = t_hi.progress();
                prop_assert!(p_lo.is_finite() && (0.0..=1.0).contains(&p_lo));
                prop_assert!(p_hi.is_finite() && (0.0..=1.0).contains(&p_hi));
                prop_assert!(p_lo <= p_hi);

                // Duration::MAX combinations never panic on overflow.
                let _ = t_lo.is_finished();
                let _ = t_lo.time_left();
                let _ = t_hi.is_finished();
                let _ = t_hi.time_left();

                // Smoothstep symmetry around the midpoint when delay is zero.
                let dur = Duration::from_micros(sym_us);
                let secs = dur.as_secs_f64();
                let mut a = Tween::new(Vec2::ZERO, Vec2::X, dur);
                let mut b = a;
                a.elapsed = Duration::from_secs_f64((0.5 - delta_frac) * secs);
                b.elapsed = Duration::from_secs_f64((0.5 + delta_frac) * secs);
                let sum = a.progress() + b.progress();
                prop_assert!((sum - 1.0).abs() <= 1e-4);
            }

            #[test]
            fn tween_position_and_remaining_conserve_arc_length_and_shrink_monotonically(
                path in proptest::collection::vec(finite_point(), 2..=12),
                dur_us in 1_000u64..=5_000_000u64,
                delay_us in 0u64..=1_000_000u64,
                e1_us in 0u64..=6_000_000u64,
                e2_us in 0u64..=6_000_000u64,
            ) {
                let dur = Duration::from_micros(dur_us);
                let delay = Duration::from_micros(delay_us);
                let base = Tween::along(path.iter().copied(), dur).delayed(delay);

                // Insert zero-length and collinear segments while staying within MAX_POINTS.
                let mut aug_path = Vec::with_capacity(path.len() * 3);
                aug_path.push(path[0]);
                for pair in path.windows(2) {
                    aug_path.push(pair[0]);
                    aug_path.push(pair[0].lerp(pair[1], 0.5));
                    aug_path.push(pair[1]);
                }
                let mut aug = Tween::along(aug_path, dur).delayed(delay);

                let total = base.length();
                let tol = 1e-2 + 1e-4 * total;
                prop_assert!((aug.length() - total).abs() <= tol);

                let mut at_start = base;
                at_start.elapsed = delay;
                prop_assert!(at_start.position().distance(base.from) <= 1e-4);

                let mut at_end = base;
                at_end.elapsed = delay + dur;
                prop_assert!(at_end.position().distance(base.to) <= tol);
                let end_rem = at_end.remaining();
                prop_assert_eq!(*end_rem.last().unwrap(), base.to);
                prop_assert!(poly_len(&end_rem) <= tol);

                let (lo, hi) = (e1_us.min(e2_us), e1_us.max(e2_us));
                let mut t1 = base;
                t1.elapsed = Duration::from_micros(lo);
                let mut t2 = base;
                t2.elapsed = Duration::from_micros(hi);
                aug.elapsed = t1.elapsed;

                let pos1 = t1.position();
                let rem1 = t1.remaining();
                let rem2 = t2.remaining();
                prop_assert!(pos1.is_finite());
                prop_assert!(rem1.iter().all(|p| p.is_finite()));
                prop_assert!(rem2.iter().all(|p| p.is_finite()));
                prop_assert!(rem1[0].distance(pos1) <= tol);
                prop_assert_eq!(*rem1.last().unwrap(), base.to);
                prop_assert_eq!(*rem2.last().unwrap(), base.to);

                let len1 = poly_len(&rem1);
                let len2 = poly_len(&rem2);
                let expected1 = (1.0 - t1.progress()) * total;
                prop_assert!((len1 - expected1).abs() <= tol);
                prop_assert!(len2 <= len1 + tol);

                prop_assert!(aug.position().distance(pos1) <= tol);
                prop_assert!((poly_len(&aug.remaining()) - len1).abs() <= tol);
            }

            #[test]
            fn view_filter_groups_canonicalises_deduplicates_and_is_idempotent(
                names in proptest::collection::vec(group_name(), 0..=16),
                probe in group_name(),
            ) {
                let filter = ViewFilter::groups(names.iter().cloned());
                let unique: BTreeSet<String> = names.iter().cloned().collect();

                match unique.len() {
                    0 => prop_assert_eq!(&filter, &ViewFilter::All),
                    1 => {
                        let only = unique.iter().next().unwrap().clone();
                        prop_assert_eq!(&filter, &ViewFilter::Group(only));
                    }
                    n => {
                        let is_canonical_set = matches!(
                            &filter,
                            ViewFilter::Groups(set) if set.len() == n && set == &unique
                        );
                        prop_assert!(is_canonical_set);
                    }
                }

                let mut rev = names.clone();
                rev.reverse();
                prop_assert_eq!(&ViewFilter::groups(rev), &filter);

                let mut doubled = names.clone();
                doubled.extend(names.iter().cloned());
                prop_assert_eq!(&ViewFilter::groups(doubled), &filter);

                let roundtrip = ViewFilter::groups(filter.group_names().unwrap_or_default());
                prop_assert_eq!(&roundtrip, &filter);

                let expected_included = unique.is_empty() || unique.contains(&probe);
                prop_assert_eq!(filter.includes(&probe), expected_included);

                if let Some(listed) = filter.group_names() {
                    prop_assert!(listed.windows(2).all(|w| w[0] < w[1]));
                    prop_assert_eq!(listed.len(), unique.len());
                } else {
                    prop_assert!(unique.is_empty());
                }
            }

            #[test]
            fn held_mark_of_deduplicates_non_adjacent_transitions_and_preserves_order(
                holders in proptest::collection::vec(holder_summary(), 0..=24),
            ) {
                let own = |name: &str| match name {
                    "T0" => Some(TransitionId::new(0)),
                    "T1" => Some(TransitionId::new(1)),
                    "T2" => Some(TransitionId::new(2)),
                    "T3" => Some(TransitionId::new(3)),
                    _ => None,
                };
                let mark = HeldMark::of(&holders, own);
                if holders.is_empty() {
                    prop_assert!(mark.is_none());
                    return Ok(());
                }
                let mark = mark.unwrap();
                prop_assert_eq!(mark.holders, holders.len());
                let expected_reserved = holders.iter().all(|h| h.reserved || h.between_tries);
                prop_assert_eq!(mark.reserved, expected_reserved);

                let unique_transitions: HashSet<TransitionId> =
                    mark.transitions.iter().copied().collect();
                prop_assert_eq!(unique_transitions.len(), mark.transitions.len());

                let mut expected = Vec::new();
                for holder in &holders {
                    if holder.net.is_none()
                        && let Some(id) = own(&holder.transition)
                        && !expected.contains(&id)
                    {
                        expected.push(id);
                    }
                }
                prop_assert_eq!(mark.transitions, expected);
            }

            #[test]
            fn taken_by_and_arcs_travelled_are_consistent_and_never_pick_unknown(
                arcs in proptest::collection::vec(input_arc(), 0..=12),
                k1 in 0usize..24,
                k2 in 0usize..24,
                legs in proptest::collection::vec(
                    (0u32..3, prop_oneof![Just(GhostSide::Input), Just(GhostSide::Output)]),
                    0..=24,
                ),
            ) {
                let (lo, hi) = (k1.min(k2), k1.max(k2));
                let r_lo = taken_by(&arcs, lo);
                let r_hi = taken_by(&arcs, hi);

                for res in [r_lo, r_hi].into_iter().flatten() {
                    if !arcs.is_empty() {
                        let drawn = &arcs[res.min(arcs.len() - 1)];
                        prop_assert_ne!(drawn.does, InputDoes::Unknown);
                    }
                }

                let has_consuming = arcs.iter().any(|a| a.consumes());
                if has_consuming {
                    let i_lo = r_lo.unwrap();
                    let i_hi = r_hi.unwrap();
                    prop_assert!(i_lo < arcs.len() && arcs[i_lo].consumes());
                    prop_assert!(i_hi < arcs.len() && arcs[i_hi].consumes());
                    prop_assert!(i_lo <= i_hi);
                }

                let mut offset = 0usize;
                let mut hit_all = false;
                for (idx, arc) in arcs.iter().enumerate() {
                    if !arc.consumes() {
                        continue;
                    }
                    match arc.count.weight() {
                        Some(w) => {
                            let w = w as usize;
                            for k in offset..offset + w {
                                prop_assert_eq!(taken_by(&arcs, k), Some(idx));
                            }
                            offset += w;
                        }
                        None => {
                            prop_assert_eq!(taken_by(&arcs, offset), Some(idx));
                            prop_assert_eq!(taken_by(&arcs, offset + 10), Some(idx));
                            hit_all = true;
                            break;
                        }
                    }
                }
                if has_consuming && !hit_all {
                    let last_consuming = arcs.iter().rposition(|a| a.consumes()).unwrap();
                    prop_assert_eq!(taken_by(&arcs, offset), Some(last_consuming));
                }

                let t = TransitionId::new(0);
                let mut index = ViewIndex::default();
                index.inputs.insert((PlaceId::new(0), t), arcs.clone());
                let mapped_legs: Vec<(PlaceId, GhostSide)> = legs
                    .iter()
                    .map(|&(p, side)| (PlaceId::new(p), side))
                    .collect();
                let got = index.arcs_travelled(t, mapped_legs.iter().copied());
                prop_assert_eq!(got.len(), mapped_legs.len());

                let mut counts: HashMap<(PlaceId, GhostSide), usize> = HashMap::new();
                for (&(place, side), &result) in mapped_legs.iter().zip(&got) {
                    let k = counts.entry((place, side)).or_default();
                    let expected = match (side, place == PlaceId::new(0)) {
                        (GhostSide::Input, true) => taken_by(&arcs, *k),
                        _ => Some(*k),
                    };
                    prop_assert_eq!(result, expected);
                    *k += 1;
                }
            }
        }
    }
}
