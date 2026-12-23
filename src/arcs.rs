//! How an arc is drawn: no words on it, one number at most, and each part
//! of it saying one thing (DESIGN §3.10).
//!
//! - **The head**, at the transition for an input arc, says what the arc
//!   does ([`Head`]): a filled arrowhead for an arc that takes or reads,
//!   and for every output arc; the literature's small hollow circle for an
//!   inhibitor arc; a `?` for an arc whose `does` this version does not
//!   know.
//! - **The line** says whether tokens stay and whether there is a filter
//!   ([`Line`]), in the arc's colour ([`arc_colour`]): solid in the arc
//!   colour for an arc that takes, dotted in the fainter colour for one
//!   whose tokens stay (a read, survey or inhibitor arc), dashed for a
//!   filter, a dash and a dot by turns for both; grey and solid for an arc
//!   this version does not know.
//! - **The tail**, at the place, says how many ([`Tail`]): nothing for one
//!   token; a number for a list a take or read arc declares, a 1 included,
//!   so that a number into a transition says its transition function gets a
//!   list, and for an inhibitor arc's count above 1; for every token a
//!   small square, hollow when the place may be empty and filled when one
//!   token is needed, and a least above 1 written inside it in the page's
//!   colour, the square grown into a rounded box as wide as the number. A
//!   bare number is exact and a number in a filled box a least. A number,
//!   and a box that holds one, is in the full colour ([`full_colour`]), also
//!   on a fainter line, so that it can be read. An arc whose tokens its
//!   transition's binding function chooses has a double outline round that:
//!   a second outline round its square or least's box, two round its bare
//!   number ([`chosen_marks`]). The libraries' Graphviz drawing writes
//!   `chosen` there. Such an arc of one token has no mark at its tail to
//!   outline.
//!
//! An arc that reaches into the nets its tokens carry is drawn as any arc.
//! Each entry of its reach is drawn with the same parts, between its
//! transition and a cell of the place that holds the nets
//! ([`ReachArrow`](crate::ReachArrow), DESIGN §3.16): what the transition
//! function puts as an output arc, what it removes as an arc that takes as
//! many.
//!
//! The lines are gizmos, drawn every frame under the nodes ([`draw_arc`]),
//! a fixed number of pixels wide. Every other mark is an entity, a child of
//! the arc's entity, made once when it is drawn ([`mark_visuals`]) and
//! repainted with the theme: the filled shapes, the text, and the hollow
//! circle and square, whose outlines are bands in world units
//! ([`HollowMark`]), so that they thin with the mark as the view zooms out
//! and its inside stays open. Both are placed by one [`ArcShape`], so the
//! two cannot disagree.

use bevy::gizmos::gizmos::GizmoBuffer;
use bevy::prelude::*;
use petritype::Count;

use crate::render::{DASH, DASHED, DOT, DOT_GAP, DOTTED, ViewAssets, broken, rounded_outline};
use crate::route::OUTLINE_CLEARANCE;
use crate::theme::{Palette, Theme};
use crate::view::{ArcView, ArcViewKind, InputDoes, ReachArrow};

/// How long a filled arrowhead is, from its tip back to its base, in world
/// units: about six pixels where a large net fits its window, a little
/// over the place outline's width at the scale a small one fits.
pub(crate) const ARROW_LENGTH: f32 = 10.0;
/// Half the width of a filled arrowhead's base.
pub(crate) const ARROW_HALF_WIDTH: f32 = 4.0;
/// The radius of an inhibitor arc's hollow circle, which touches the
/// transition.
pub(crate) const INHIBITOR_RADIUS: f32 = 4.5;
/// The font size of the `?` at the head of an arc this version does not
/// know.
pub(crate) const UNKNOWN_FONT: f32 = 14.0;
/// How much of the line, back from the tip, the `?` stands in.
pub(crate) const UNKNOWN_ROOM: f32 = 12.0;
/// The gap between the place and the mark at an arc's tail, and between a
/// bare number and the line.
pub(crate) const TAIL_GAP: f32 = 3.0;
/// The font size of a bare number at a tail: the size the ports an arc
/// reaches were written in.
pub(crate) const TAIL_NUMBER_FONT: f32 = 11.0;
/// The side of a tail's square, and the height of a least's box.
pub(crate) const TAIL_BOX: f32 = 11.0;
/// The font size of a least written in its box.
pub(crate) const LEAST_FONT: f32 = 10.0;
/// How far a least's box reaches past its number on either side together.
pub(crate) const LEAST_PADDING: f32 = 5.0;
/// The radius of the corners of a tail's square or box.
pub(crate) const TAIL_CORNER: f32 = 2.0;
/// The height of the outline round an exact number a binding function
/// chooses that many tokens for, the inner of its two.
pub(crate) const CHOSEN_BOX: f32 = 13.0;
/// The gap between the two outlines of an arc whose tokens a binding
/// function chooses, or between a filled mark and the outline round it.
pub(crate) const CHOSEN_GAP: f32 = 1.5;
/// How wide a digit is, as a share of its font size: the default font,
/// Fira Mono, sets every character 0.6 em wide.
pub(crate) const DIGIT_WIDTH: f32 = 0.6;
/// How tall a digit stands, as a share of its font size, about Fira
/// Mono's: what keeps a bare number clear of the line.
pub(crate) const DIGIT_HEIGHT: f32 = 0.75;
/// How far along the line from the place the direction of its tail is
/// read, so that a curve's first short segment does not tilt the mark.
const TAIL_PROBE: f32 = 20.0;
/// How far above the arc's entity, at
/// [`ARC_Z`](crate::mirror::ARC_Z), its filled shapes are drawn: under the
/// nodes, over the lines, which another camera draws before them.
const MARK_Z: f32 = 0.5;
/// How far above it the text of its marks is drawn: over a least's box.
const MARK_TEXT_Z: f32 = 0.6;
/// How many segments an inhibitor arc's circle is drawn with.
const CIRCLE_SEGMENTS: u32 = 24;
/// How wide the outline of a hollow mark is ([`HollowMark`]), in world
/// units, inside the mark's edge: a part of the mark, as the ring round a
/// token that holds nets is, so that it thins with the mark as the view
/// zooms out and the inside stays open at every zoom. About a pixel where
/// a large net fits its window.
pub(crate) const HOLLOW_STROKE: f32 = 1.5;

/// The colour `arc` is drawn in: the palette's arc colour for one that
/// takes tokens, for every output arc and for a closed group's plain
/// arrow; its fainter [`arc_read`](Palette::arc_read) for an input arc
/// whose tokens stay in their place (a read, survey or inhibitor arc); a
/// neutral grey,
/// [`arc_unknown`](Palette::arc_unknown), for one whose `does` this
/// version does not know; and each fainter still for an arc that crosses
/// a group's frame.
pub(crate) fn arc_colour(palette: &Palette, arc: &ArcView) -> Color {
    let colour = match arc.kind {
        ArcViewKind::Input(input) => match input.does {
            InputDoes::Take => palette.arc,
            InputDoes::Unknown => palette.arc_unknown(),
            InputDoes::Read | InputDoes::Inhibit => palette.arc_read,
        },
        ArcViewKind::Output | ArcViewKind::Merged => palette.arc,
    };
    across_groups(colour, arc)
}

/// The full colour of `arc`, the palette's arc colour that the line of an
/// arc that takes is drawn in, fainter for an arc that crosses a group's
/// frame as everything of that arc is: what a number at its tail, and a
/// least's box that holds one, are drawn in, whatever its line, so that a
/// number on a fainter line can be read.
pub(crate) fn full_colour(palette: &Palette, arc: &ArcView) -> Color {
    across_groups(palette.arc, arc)
}

/// `colour`, fainter for an arc that crosses a group's frame.
fn across_groups(colour: Color, arc: &ArcView) -> Color {
    if arc.cross_group {
        colour.with_alpha(colour.alpha() * crate::render::CROSS_GROUP_ALPHA)
    } else {
        colour
    }
}

/// What an arc's head says, at its tip: what the arc does ([`Head::of`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Head {
    /// A filled arrowhead: an input arc that takes or reads, every output
    /// arc, and a closed group's arrow.
    Arrow,
    /// The literature's small hollow circle: an inhibitor arc.
    Circle,
    /// A `?`: an arc whose `does` this version does not know.
    Unknown,
}

impl Head {
    /// The head an arc of `kind` is drawn with.
    pub(crate) fn of(kind: ArcViewKind) -> Self {
        let ArcViewKind::Input(input) = kind else {
            return Head::Arrow;
        };
        match input.does {
            InputDoes::Take | InputDoes::Read => Head::Arrow,
            InputDoes::Inhibit => Head::Circle,
            InputDoes::Unknown => Head::Unknown,
        }
    }
}

/// How an arc's line is drawn ([`Line::of`]): whether its tokens stay and
/// whether it has a filter, each its own mark, so that a read with a
/// filter has both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line {
    /// Unbroken: an arc that takes with no filter, every output arc, a
    /// closed group's arrow, and an arc this version does not know.
    Solid,
    /// Dashes, [`DASHED`]: an arc that takes with a filter.
    Dashed,
    /// Dots, [`DOTTED`]: an arc whose tokens stay, with no filter: a read,
    /// survey or inhibitor arc.
    Dotted,
    /// A dash and a dot by turns, each followed by [`DOT_GAP`]: an arc
    /// whose tokens stay, with a filter.
    DashDotted,
}

impl Line {
    /// The line an arc of `kind` is drawn with.
    pub(crate) fn of(kind: ArcViewKind) -> Self {
        let ArcViewKind::Input(input) = kind else {
            return Line::Solid;
        };
        match (input.does, input.filtered) {
            (InputDoes::Take, false) => Line::Solid,
            (InputDoes::Take, true) => Line::Dashed,
            (InputDoes::Read | InputDoes::Inhibit, false) => Line::Dotted,
            (InputDoes::Read | InputDoes::Inhibit, true) => Line::DashDotted,
            (InputDoes::Unknown, _) => Line::Solid,
        }
    }

    /// The lengths drawn and left out by turns, each pair a stroke and the
    /// gap after it, repeated along the line; `None` for a solid line.
    pub(crate) fn pattern(self) -> Option<&'static [[f32; 2]]> {
        match self {
            Line::Solid => None,
            Line::Dashed => Some(DASHED),
            Line::Dotted => Some(DOTTED),
            Line::DashDotted => Some(&[[DASH, DOT_GAP], [DOT, DOT_GAP]]),
        }
    }
}

/// What an input arc's tail says, at its place: how many ([`Tail::of`]).
/// One token, and an inhibitor arc's count of 1, have no tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Tail {
    /// A bare number, exact: the list a take or read arc declares, a 1
    /// included, or an inhibitor arc's count other than 1.
    Number(u32),
    /// A small square for every token: hollow for a least of 0, when the
    /// place may be empty, and filled for a least of 1.
    Square {
        /// Whether at least one token is needed.
        filled: bool,
    },
    /// A least above 1, every token and at least this many: the number
    /// inside a filled rounded box.
    Least(u32),
}

impl Tail {
    /// The tail an arc of `kind` is drawn with: for an arc that takes,
    /// reads or inhibits, by its count. A number on an arc that takes or
    /// reads, a 1 included, says the transition function gets a list; an
    /// arc that declares none has no tail, and an inhibitor arc's count is
    /// drawn above 1. An arc this version does not know has none, since
    /// what its count means is what it does.
    pub(crate) fn of(kind: ArcViewKind) -> Option<Self> {
        let ArcViewKind::Input(input) = kind else {
            return None;
        };
        let inhibits = match input.does {
            InputDoes::Take | InputDoes::Read => false,
            InputDoes::Inhibit => true,
            InputDoes::Unknown => return None,
        };
        match input.count {
            Count::One => None,
            Count::Number(1) if inhibits => None,
            Count::Number(count) => Some(Tail::Number(count)),
            Count::All { at_least: 0 } => Some(Tail::Square { filled: false }),
            Count::All { at_least: 1 } => Some(Tail::Square { filled: true }),
            Count::All { at_least } => Some(Tail::Least(at_least)),
        }
    }

    /// Whether the tail of an arc of `kind` has a double outline: its
    /// transition's binding function chooses the arc's tokens.
    fn chosen(kind: ArcViewKind) -> bool {
        matches!(kind, ArcViewKind::Input(input) if input.chosen)
    }

    /// The size of the mark the outer of a chosen arc's two outlines goes
    /// round: its square, its least's box, or the inner outline round its
    /// exact number.
    fn boxed(self) -> Vec2 {
        match self {
            Tail::Number(count) => {
                let width = digits(count) as f32 * DIGIT_WIDTH * LEAST_FONT + LEAST_PADDING;
                Vec2::new(width.max(CHOSEN_BOX), CHOSEN_BOX)
            }
            Tail::Square { .. } => Vec2::splat(TAIL_BOX),
            Tail::Least(count) => Vec2::new(least_width(count), TAIL_BOX),
        }
    }

    /// The size of the outer of a chosen arc's two outlines.
    fn outlined(self) -> Vec2 {
        self.boxed() + Vec2::splat(2.0 * (CHOSEN_GAP + HOLLOW_STROKE))
    }

    /// Half the size of all that is drawn at the tail, the double outline
    /// of a chosen arc included.
    fn drawn_half_size(self, chosen: bool) -> Vec2 {
        if chosen {
            self.outlined() / 2.0
        } else {
            self.half_size()
        }
    }

    /// The gap between the tail and the line: a bare number's.
    fn gap_after(self, chosen: bool) -> f32 {
        match self {
            Tail::Number(_) if !chosen => TAIL_GAP,
            _ => 0.0,
        }
    }

    /// Half its size: a bare number's by its digits, a square's, and a
    /// least's box, as tall as a square and as wide as its number needs.
    pub(crate) fn half_size(self) -> Vec2 {
        match self {
            Tail::Number(count) => {
                Vec2::new(
                    digits(count) as f32 * DIGIT_WIDTH * TAIL_NUMBER_FONT,
                    DIGIT_HEIGHT * TAIL_NUMBER_FONT,
                ) / 2.0
            }
            Tail::Square { .. } => Vec2::splat(TAIL_BOX / 2.0),
            Tail::Least(count) => Vec2::new(least_width(count), TAIL_BOX) / 2.0,
        }
    }
}

/// How many digits `count` is written with.
fn digits(count: u32) -> usize {
    count.to_string().len()
}

/// How wide a least's box is: its number and the padding, and never
/// narrower than a square, so that one digit stays in a square.
pub(crate) fn least_width(count: u32) -> f32 {
    (digits(count) as f32 * DIGIT_WIDTH * LEAST_FONT + LEAST_PADDING).max(TAIL_BOX)
}

/// How far a ghost stands from its transition's box, the layout's
/// [`ghost_gap`](petritype_layout::Layout::ghost_gap), so that every arc to
/// it keeps a whole period of its line between its tail and its head and
/// every line can be told apart. It is the room of the widest tail of a
/// number of two digits with the widest head that stands with a tail (an
/// arrowhead or an inhibitor arc's circle), or the widest head of all (a
/// `?`, which never has a tail) if that is more; the [`OUTLINE_CLEARANCE`]
/// the arrow keeps off each of its two nodes; and one period of the longest
/// line, the dash and dot of a read with a filter, or, with the double
/// outline of an arc a binding function decides, which takes, the dash of
/// one.
///
/// A tail takes more of an arc that runs across the screen than of one
/// that runs down it, a number being wider than it is tall. The ghosts sit
/// along the layout's main axis, and the gap is taken for the direction
/// that needs more, since the direction of the canvas's layout is the
/// app's to set and change. A number of three digits or more may crowd its
/// line on an arc to a ghost.
pub(crate) fn ghost_gap() -> f32 {
    // The room a tail takes along a line running `along`, from the place
    // to where the line starts, as `ArcShape::of` leaves it.
    let tail_room = |tail: Tail, chosen: bool, along: Vec2| {
        let half = tail.drawn_half_size(chosen);
        let across = half.x * along.x.abs() + half.y * along.y.abs();
        TAIL_GAP + 2.0 * across + tail.gap_after(chosen)
    };
    let two_digits = 99;
    // Across the screen and down it, the main axes of the two directions.
    let widest_tail = |chosen: bool| {
        [Vec2::X, Vec2::Y]
            .into_iter()
            .flat_map(|along| {
                [
                    Tail::Number(two_digits),
                    Tail::Square { filled: false },
                    Tail::Least(two_digits),
                ]
                .map(|tail| tail_room(tail, chosen, along))
            })
            .fold(0.0, f32::max)
    };
    // Only an arc that takes, reads or inhibits has a tail.
    let head_with_tail = ARROW_LENGTH.max(2.0 * INHIBITOR_RADIUS);
    let widest_head = head_with_tail.max(UNKNOWN_ROOM);
    let longest_period = |lines: &[Line]| {
        lines
            .iter()
            .filter_map(|line| line.pattern())
            .map(|pattern| pattern.iter().flatten().sum::<f32>())
            .fold(0.0, f32::max)
    };
    let every = [Line::Solid, Line::Dashed, Line::Dotted, Line::DashDotted];
    let taking = [Line::Solid, Line::Dashed];
    let plain = (widest_tail(false) + head_with_tail).max(widest_head) + longest_period(&every);
    let chosen = widest_tail(true) + ARROW_LENGTH + longest_period(&taking);
    plain.max(chosen) + 2.0 * OUTLINE_CLEARANCE
}

/// Where each part of an arc is drawn, from the points of its arrow
/// ([`drawn_arrow`](crate::render::drawn_arrow)), in the arrow's
/// coordinates: what [`draw_arc`] draws and [`mark_visuals`] places.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ArcShape {
    /// The line, drawn with the arc's [`Line`]: from its tail to its head,
    /// one stretch, none where the head and the tail leave no room.
    pub(crate) stretches: Vec<Vec<Vec2>>,
    /// The head.
    pub(crate) head: HeadShape,
    /// The tail and where its centre is, for an arc that has one.
    pub(crate) tail: Option<(Tail, Vec2)>,
    /// Whether the tail has a double outline, its transition's binding
    /// function choosing the arc's tokens.
    pub(crate) chosen: bool,
}

/// Where an arc's head is drawn.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum HeadShape {
    /// A filled arrowhead: its tip and the two corners of its base.
    Arrow([Vec2; 3]),
    /// An inhibitor arc's hollow circle, by its centre.
    Circle(Vec2),
    /// A `?`, by its centre.
    Unknown(Vec2),
}

impl ArcShape {
    /// The parts of an arc of `kind` drawn through `points`, its arrow's
    /// from the arc's place end (an input arc's tail) to its tip; `None`
    /// for fewer than two points.
    ///
    /// The head takes the end of the line: the line stops at a filled
    /// arrowhead's base, at the far side of an inhibitor arc's circle, and
    /// short of a `?`. A tail sits [`TAIL_GAP`] from the place, centred on
    /// the line, and the line starts at its far side, a bare number's with
    /// a gap.
    pub(crate) fn of(kind: ArcViewKind, points: &[Vec2]) -> Option<Self> {
        let [start, .., tip] = points[..] else {
            return None;
        };
        let total = length(points);
        // The direction the arrow arrives in over its last `room`.
        let arriving = |room: f32| (tip - point_at(points, total - room)).normalize_or_zero();
        let (head, head_room) = match Head::of(kind) {
            Head::Arrow => {
                let along = arriving(ARROW_LENGTH);
                let base = tip - along * ARROW_LENGTH;
                let side = along.perp() * ARROW_HALF_WIDTH;
                (
                    HeadShape::Arrow([tip, base + side, base - side]),
                    ARROW_LENGTH,
                )
            }
            Head::Circle => {
                let room = 2.0 * INHIBITOR_RADIUS;
                let centre = tip - arriving(room) * INHIBITOR_RADIUS;
                (HeadShape::Circle(centre), room)
            }
            Head::Unknown => {
                let centre = tip - arriving(UNKNOWN_ROOM) * UNKNOWN_ROOM / 2.0;
                (HeadShape::Unknown(centre), UNKNOWN_ROOM)
            }
        };
        let chosen = Tail::chosen(kind) && Tail::of(kind).is_some();
        let (tail, tail_room) = match Tail::of(kind) {
            Some(tail) => {
                let half = tail.drawn_half_size(chosen);
                let along = (point_at(points, TAIL_PROBE.min(total)) - start).normalize_or_zero();
                let extent = half.x * along.x.abs() + half.y * along.y.abs();
                (
                    Some((tail, point_at(points, TAIL_GAP + extent))),
                    TAIL_GAP + 2.0 * extent + tail.gap_after(chosen),
                )
            }
            None => (None, 0.0),
        };
        let line = stretch(points, tail_room, total - head_room);
        Some(ArcShape {
            stretches: [line].into_iter().filter(|s| s.len() >= 2).collect(),
            head,
            tail,
            chosen,
        })
    }
}

/// How long the polyline through `points` is.
pub(crate) fn length(points: &[Vec2]) -> f32 {
    points
        .windows(2)
        .map(|pair| pair[0].distance(pair[1]))
        .sum()
}

/// The point `s` along the polyline through `points`, from its first
/// point, clamped to its ends.
pub(crate) fn point_at(points: &[Vec2], s: f32) -> Vec2 {
    let Some(&first) = points.first() else {
        return Vec2::ZERO;
    };
    if !s.is_finite() {
        return if s.is_sign_positive() && s.is_infinite() {
            points.last().copied().unwrap_or(first)
        } else {
            first
        };
    }
    if s <= 0.0 {
        return first;
    }
    let mut left = s;
    for pair in points.windows(2) {
        let step = pair[0].distance(pair[1]);
        if !step.is_finite() {
            return pair[0];
        }
        if left <= step {
            return if step > 0.0 {
                if left >= step {
                    pair[1]
                } else {
                    pair[0].lerp(pair[1], left / step)
                }
            } else {
                pair[0]
            };
        }
        left -= step;
    }
    points.last().copied().unwrap_or(first)
}

/// The stretch of the polyline through `points` from `from` along it to
/// `to`, both clamped to its ends: its points in order, its corners
/// between; empty when it has no length or any input is not finite.
fn stretch(points: &[Vec2], from: f32, to: f32) -> Vec<Vec2> {
    let total = length(points);
    if !total.is_finite() || total <= 0.0 || !from.is_finite() || !to.is_finite() {
        return Vec::new();
    }
    let (from, to) = (from.clamp(0.0, total), to.clamp(0.0, total));
    if to - from <= 1e-4 {
        return Vec::new();
    }
    let mut kept = vec![point_at(points, from)];
    let mut at = 0.0;
    for pair in points.windows(2) {
        at += pair[0].distance(pair[1]);
        if at > from && at < to {
            kept.push(pair[1]);
        }
    }
    kept.push(point_at(points, to));
    kept
}

/// A hollow mark: its outline is a band [`HOLLOW_STROKE`] wide inside its
/// edge, a mesh in world units like the filled marks, which shrinks with
/// the mark as the view zooms out. A gizmo's line keeps its width in
/// pixels, and would close the mark up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum HollowMark {
    /// An inhibitor arc's circle, of [`INHIBITOR_RADIUS`].
    Circle,
    /// A tail's square for every token with none needed, [`TAIL_BOX`] a
    /// side, its corners rounded to [`TAIL_CORNER`].
    Square,
    /// The inner outline round the exact number of an arc whose tokens a
    /// binding function chooses ([`Tail::boxed`]).
    ChosenNumber(Tail),
    /// The outer outline round the tail of such an arc
    /// ([`Tail::outlined`]).
    Chosen(Tail),
}

impl HollowMark {
    /// Its edge, and its inside's edge [`HOLLOW_STROKE`] in from it: two
    /// closed outlines, counter-clockwise, the last point of each not the
    /// first again, of as many points each, the k-th of one facing the
    /// k-th of the other. In the mark's own coordinates, centred on the
    /// origin.
    pub(crate) fn outlines(self) -> (Vec<Vec2>, Vec<Vec2>) {
        match self {
            HollowMark::Circle => {
                let round = |radius: f32| {
                    (0..CIRCLE_SEGMENTS)
                        .map(|k| {
                            let angle = std::f32::consts::TAU * k as f32 / CIRCLE_SEGMENTS as f32;
                            Vec2::from_angle(angle) * radius
                        })
                        .collect()
                };
                (
                    round(INHIBITOR_RADIUS),
                    round(INHIBITOR_RADIUS - HOLLOW_STROKE),
                )
            }
            HollowMark::Square => box_band(Vec2::splat(TAIL_BOX), TAIL_CORNER),
            HollowMark::ChosenNumber(tail) => box_band(tail.boxed(), TAIL_CORNER),
            // Its corners go round those of the mark inside it.
            HollowMark::Chosen(tail) => {
                box_band(tail.outlined(), TAIL_CORNER + CHOSEN_GAP + HOLLOW_STROKE)
            }
        }
    }
}

/// The outlines of a hollow box of `size`, its corners rounded to `corner`.
fn box_band(size: Vec2, corner: f32) -> (Vec<Vec2>, Vec<Vec2>) {
    (
        rounded_outline(size, corner),
        rounded_outline(
            size - Vec2::splat(2.0 * HOLLOW_STROKE),
            (corner - HOLLOW_STROKE).max(0.0),
        ),
    )
}

/// The outlines of the double outline round `tail`, beside the mark the tail
/// itself is drawn as, which is the inner of the two for a square or a
/// least's box; each with the colour it is painted in, its tail's.
fn chosen_marks(tail: Tail) -> Vec<(HollowMark, ArcMark)> {
    match tail {
        Tail::Number(_) => vec![
            (HollowMark::ChosenNumber(tail), ArcMark::Full),
            (HollowMark::Chosen(tail), ArcMark::Full),
        ],
        Tail::Square { .. } => vec![(HollowMark::Chosen(tail), ArcMark::Line)],
        Tail::Least(_) => vec![(HollowMark::Chosen(tail), ArcMark::Full)],
    }
}

/// Draws the gizmo part of an arc of `kind` through `points` in `colour`
/// ([`ArcShape::of`]): its line, a broken one laid from the head back so
/// that the head always meets a stroke. The filled and hollow shapes and
/// the text are entities ([`mark_visuals`]).
pub(crate) fn draw_arc<G: GizmoConfigGroup>(
    gizmos: &mut GizmoBuffer<G, ()>,
    kind: ArcViewKind,
    points: &[Vec2],
    colour: Color,
) {
    let Some(shape) = ArcShape::of(kind, points) else {
        return;
    };
    let pattern = Line::of(kind).pattern();
    for stretch in &shape.stretches {
        match pattern {
            Some(pattern) => {
                let back: Vec<Vec2> = stretch.iter().rev().copied().collect();
                broken(gizmos, &back, pattern, colour);
            }
            None => gizmos.linestrip_2d(stretch.iter().copied(), colour),
        }
    }
}

/// One of an arc's shapes or numbers, an entity, a child of the arc's, by
/// the colour it is painted in.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArcMark {
    /// The arc's colour, its line's ([`arc_colour`]): its head, and a
    /// square that holds no number.
    Line,
    /// The full colour ([`full_colour`]): a bare number, and a least's box
    /// that holds one.
    Full,
    /// The page's: the number in a least's box.
    Ground,
}

/// The colour a mark of `arc` is painted in.
fn mark_colour(palette: &Palette, arc: &ArcView, mark: ArcMark) -> Color {
    match mark {
        ArcMark::Line => arc_colour(palette, arc),
        ArcMark::Full => full_colour(palette, arc),
        ArcMark::Ground => palette.page,
    }
}

/// Spawns the entities of the arc whose entity is `entity`, `arc`, drawn
/// through `points` ([`ArcShape::of`]), as children of it, which is at its
/// drawing's origin, so that they go with it when the view is built again:
/// a filled arrowhead, a hollow circle, a filled or hollow square or a
/// least's box, the double outline of an arc a binding function decides, and
/// the text, a bare number, a least or a `?`. Each is an
/// [`ArcMark`]. The same for an arrow of a reach ([`ReachArrow`](crate::ReachArrow)),
/// whose `arc` is its [`arrow`](crate::ReachArrow::arrow).
#[allow(clippy::too_many_arguments)]
pub(crate) fn mark_visuals(
    commands: &mut Commands,
    assets: &mut ViewAssets,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<ColorMaterial>,
    palette: &Palette,
    entity: Entity,
    arc: &ArcView,
    points: &[Vec2],
) {
    let Some(shape) = ArcShape::of(arc.kind, points) else {
        return;
    };
    // The direction from the middle of a head's base to its tip.
    let pointing =
        |tip: Vec2, left: Vec2, right: Vec2| (tip - (left + right) / 2.0).normalize_or_zero();
    let mut fills: Vec<(Handle<Mesh>, Vec2, Vec2, ArcMark, &'static str)> = Vec::new();
    match shape.head {
        HeadShape::Arrow([tip, left, right]) => {
            let along = pointing(tip, left, right);
            let mesh = assets.arrow_mesh(meshes);
            fills.push((mesh, tip, along, ArcMark::Line, "arc head"));
        }
        HeadShape::Circle(centre) => {
            let mesh = assets.hollow_mesh(HollowMark::Circle, meshes);
            fills.push((mesh, centre, Vec2::X, ArcMark::Line, "arc head"));
        }
        HeadShape::Unknown(_) => {}
    }
    match shape.tail {
        Some((Tail::Square { filled: true }, centre)) => {
            let mesh = assets.tail_mesh(TAIL_BOX, meshes);
            fills.push((mesh, centre, Vec2::X, ArcMark::Line, "arc tail"));
        }
        Some((Tail::Square { filled: false }, centre)) => {
            let mesh = assets.hollow_mesh(HollowMark::Square, meshes);
            fills.push((mesh, centre, Vec2::X, ArcMark::Line, "arc tail"));
        }
        Some((Tail::Least(count), centre)) => {
            let mesh = assets.tail_mesh(least_width(count), meshes);
            fills.push((mesh, centre, Vec2::X, ArcMark::Full, "arc tail"));
        }
        Some((Tail::Number(_), _)) | None => {}
    }
    if let Some((tail, centre)) = shape.tail.filter(|_| shape.chosen) {
        for (outline, mark) in chosen_marks(tail) {
            let mesh = assets.hollow_mesh(outline, meshes);
            fills.push((mesh, centre, Vec2::X, mark, "arc chosen"));
        }
    }
    for (mesh, at, along, mark, name) in fills {
        let material = assets.mark_material(mark_colour(palette, arc, mark), materials);
        commands.spawn((
            mark,
            Mesh2d(mesh),
            MeshMaterial2d(material),
            Transform::from_translation(at.extend(MARK_Z))
                .with_rotation(Quat::from_rotation_z(along.to_angle())),
            Name::new(name),
            ChildOf(entity),
        ));
    }
    let mut texts: Vec<(String, f32, Vec2, ArcMark)> = Vec::new();
    if let HeadShape::Unknown(centre) = shape.head {
        texts.push(("?".to_string(), UNKNOWN_FONT, centre, ArcMark::Line));
    }
    match shape.tail {
        Some((Tail::Number(count), centre)) => {
            // In its outlines as a least is in its box.
            let font = if shape.chosen {
                LEAST_FONT
            } else {
                TAIL_NUMBER_FONT
            };
            texts.push((count.to_string(), font, centre, ArcMark::Full));
        }
        Some((Tail::Least(count), centre)) => {
            texts.push((count.to_string(), LEAST_FONT, centre, ArcMark::Ground));
        }
        Some((Tail::Square { .. }, _)) | None => {}
    }
    for (text, font, at, mark) in texts {
        let name = if text == "?" { "arc head" } else { "arc tail" };
        commands.spawn((
            mark,
            Text2d::new(text),
            TextFont::from_font_size(font),
            TextColor(mark_colour(palette, arc, mark)),
            Transform::from_translation(at.extend(MARK_TEXT_Z)),
            Name::new(name),
            ChildOf(entity),
        ));
    }
    // The marks inherit their visibility through the arc's entity.
    commands.entity(entity).insert(Visibility::Inherited);
}

/// Repaints every arc's marks when the theme changes, a reach's arrows'
/// too: a filled shape takes the material of its new colour, a number its
/// colour.
#[allow(clippy::type_complexity)]
pub(crate) fn repaint_arc_marks(
    theme: Res<Theme>,
    mut assets: ResMut<ViewAssets>,
    mut materials: ResMut<Assets<ColorMaterial>>,
    arcs: Query<&ArcView>,
    reaches: Query<&ReachArrow>,
    mut marks: Query<(
        &ArcMark,
        &ChildOf,
        Option<&mut TextColor>,
        Option<&mut MeshMaterial2d<ColorMaterial>>,
    )>,
) {
    if !theme.is_changed() {
        return;
    }
    let palette = theme.palette();
    for (mark, parent, text, fill) in &mut marks {
        let Some(arc) = arcs
            .get(parent.parent())
            .ok()
            .or_else(|| reaches.get(parent.parent()).ok().map(|reach| &reach.arrow))
        else {
            continue;
        };
        let colour = mark_colour(&palette, arc, *mark);
        if let Some(mut text) = text {
            text.0 = colour;
        }
        if let Some(mut fill) = fill {
            fill.0 = assets.mark_material(colour, &mut materials);
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy::gizmos::gizmos::GizmoBuffer;

    use super::*;
    use crate::render::ArcGizmos;
    use crate::view::InputArc;
    use crate::{Fan, Theme};

    /// An input arc that does `does` with `count` tokens.
    fn input(does: InputDoes, count: Count) -> InputArc {
        InputArc::new(does, count)
    }

    /// Every token, with `at_least`.
    fn all(at_least: u32) -> Count {
        Count::All { at_least }
    }

    /// Which colour of the theme an arc is drawn in.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Ink {
        Arc,
        Faint,
        Grey,
    }

    /// Every rule of the drawing, arc by arc: the head, the line, the tail
    /// and the colour each form of arc is drawn with.
    #[test]
    fn each_arc_has_the_head_line_tail_and_colour_its_declaration_says() {
        use InputDoes::{Inhibit, Read, Take, Unknown};
        let one = Count::One;
        let square = |filled| Some(Tail::Square { filled });
        let rows: Vec<(ArcViewKind, Head, Line, Option<Tail>, Ink)> = [
            // Take one, take a list of 3 and of 1, the reset arcs with a
            // least of 0, 1 and 2.
            (input(Take, one), Head::Arrow, Line::Solid, None, Ink::Arc),
            (
                input(Take, Count::Number(3)),
                Head::Arrow,
                Line::Solid,
                Some(Tail::Number(3)),
                Ink::Arc,
            ),
            (
                input(Take, Count::Number(1)),
                Head::Arrow,
                Line::Solid,
                Some(Tail::Number(1)),
                Ink::Arc,
            ),
            (
                input(Take, all(0)),
                Head::Arrow,
                Line::Solid,
                square(false),
                Ink::Arc,
            ),
            (
                input(Take, all(1)),
                Head::Arrow,
                Line::Solid,
                square(true),
                Ink::Arc,
            ),
            (
                input(Take, all(2)),
                Head::Arrow,
                Line::Solid,
                Some(Tail::Least(2)),
                Ink::Arc,
            ),
            // Each of them with a filter: dashed, the rest as it was.
            (
                input(Take, one).with_filter(),
                Head::Arrow,
                Line::Dashed,
                None,
                Ink::Arc,
            ),
            (
                input(Take, Count::Number(3)).with_filter(),
                Head::Arrow,
                Line::Dashed,
                Some(Tail::Number(3)),
                Ink::Arc,
            ),
            (
                input(Take, all(0)).with_filter(),
                Head::Arrow,
                Line::Dashed,
                square(false),
                Ink::Arc,
            ),
            (
                input(Take, all(1)).with_filter(),
                Head::Arrow,
                Line::Dashed,
                square(true),
                Ink::Arc,
            ),
            (
                input(Take, all(2)).with_filter(),
                Head::Arrow,
                Line::Dashed,
                Some(Tail::Least(2)),
                Ink::Arc,
            ),
            // Read one, read a list of 2 and of 1, the survey arcs with a
            // least of 0 and 1: dotted and fainter.
            (
                input(Read, one),
                Head::Arrow,
                Line::Dotted,
                None,
                Ink::Faint,
            ),
            (
                input(Read, Count::Number(2)),
                Head::Arrow,
                Line::Dotted,
                Some(Tail::Number(2)),
                Ink::Faint,
            ),
            (
                input(Read, Count::Number(1)),
                Head::Arrow,
                Line::Dotted,
                Some(Tail::Number(1)),
                Ink::Faint,
            ),
            (
                input(Read, all(0)),
                Head::Arrow,
                Line::Dotted,
                square(false),
                Ink::Faint,
            ),
            (
                input(Read, all(1)),
                Head::Arrow,
                Line::Dotted,
                square(true),
                Ink::Faint,
            ),
            // Each with a filter: a dash and a dot by turns.
            (
                input(Read, one).with_filter(),
                Head::Arrow,
                Line::DashDotted,
                None,
                Ink::Faint,
            ),
            (
                input(Read, Count::Number(2)).with_filter(),
                Head::Arrow,
                Line::DashDotted,
                Some(Tail::Number(2)),
                Ink::Faint,
            ),
            (
                input(Read, all(0)).with_filter(),
                Head::Arrow,
                Line::DashDotted,
                square(false),
                Ink::Faint,
            ),
            (
                input(Read, all(1)).with_filter(),
                Head::Arrow,
                Line::DashDotted,
                square(true),
                Ink::Faint,
            ),
            // Inhibitor arcs: the circle, their tokens staying, a count of
            // 1 drawn as nothing.
            (
                input(Inhibit, Count::Number(1)),
                Head::Circle,
                Line::Dotted,
                None,
                Ink::Faint,
            ),
            (
                input(Inhibit, Count::Number(2)).with_filter(),
                Head::Circle,
                Line::DashDotted,
                Some(Tail::Number(2)),
                Ink::Faint,
            ),
            // What this version does not know: grey and plain, a `?` for a
            // head, whatever it says besides.
            (
                input(Unknown, one),
                Head::Unknown,
                Line::Solid,
                None,
                Ink::Grey,
            ),
            (
                input(Unknown, all(2)).with_filter(),
                Head::Unknown,
                Line::Solid,
                None,
                Ink::Grey,
            ),
        ]
        .into_iter()
        .map(|(arc, head, line, tail, ink)| (ArcViewKind::Input(arc), head, line, tail, ink))
        .chain([
            (
                ArcViewKind::Output,
                Head::Arrow,
                Line::Solid,
                None,
                Ink::Arc,
            ),
            (
                ArcViewKind::Merged,
                Head::Arrow,
                Line::Solid,
                None,
                Ink::Arc,
            ),
        ])
        .collect();
        for (kind, head, line, tail, ink) in rows {
            assert_eq!(Head::of(kind), head, "{kind:?}");
            assert_eq!(Line::of(kind), line, "{kind:?}");
            assert_eq!(Tail::of(kind), tail, "{kind:?}");
            for theme in [Theme::Light, Theme::Dark] {
                let palette = theme.palette();
                let expected = match ink {
                    Ink::Arc => palette.arc,
                    Ink::Faint => palette.arc_read,
                    Ink::Grey => palette.arc_unknown(),
                };
                assert_eq!(arc_colour(&palette, &arc(kind)), expected, "{kind:?}");
            }
        }
        // The grey is neither arc colour, in either theme.
        for theme in [Theme::Light, Theme::Dark] {
            let palette = theme.palette();
            let grey = palette.arc_unknown().to_srgba();
            assert!((grey.red - grey.green).abs() < 1e-6 && (grey.green - grey.blue).abs() < 1e-6);
            assert_ne!(palette.arc_unknown(), palette.arc);
            assert_ne!(palette.arc_unknown(), palette.arc_read);
        }
    }

    /// An arc of `kind` from nowhere to nowhere, straight.
    fn arc(kind: ArcViewKind) -> ArcView {
        ArcView {
            from: Entity::PLACEHOLDER,
            to: Entity::PLACEHOLDER,
            kind,
            back: false,
            cross_group: false,
            fan: Fan::LONE,
        }
    }

    /// Straight down from a place's edge at `(0, 100)` onto a transition's
    /// edge at the origin.
    const DOWN: [Vec2; 2] = [Vec2::new(0.0, 100.0), Vec2::ZERO];

    /// Whether `a` and `b` are the same point, near enough.
    fn near(a: Vec2, b: Vec2) -> bool {
        a.abs_diff_eq(b, 1e-3)
    }

    /// Where an arc's line starts and ends, straight down, when it is one
    /// stretch.
    fn ends(shape: &ArcShape) -> (Vec2, Vec2) {
        let [stretch] = &shape.stretches[..] else {
            panic!("one stretch: {shape:?}");
        };
        (stretch[0], *stretch.last().expect("a point"))
    }

    #[test]
    fn the_head_takes_the_end_of_the_line_and_says_what_the_arc_does() {
        use InputDoes::{Inhibit, Take, Unknown};
        let shape = |arc: InputArc| ArcShape::of(ArcViewKind::Input(arc), &DOWN).expect("drawn");

        // A filled arrowhead, its tip on the transition, the line up to its
        // base.
        let take = shape(input(Take, Count::One));
        let HeadShape::Arrow([tip, left, right]) = take.head else {
            panic!("an arrowhead: {take:?}");
        };
        assert!(near(tip, Vec2::ZERO));
        let base = Vec2::new(0.0, ARROW_LENGTH);
        assert!(near((left + right) / 2.0, base), "{left} {right}");
        assert!((left.distance(right) - 2.0 * ARROW_HALF_WIDTH).abs() < 1e-3);
        let (from, to) = ends(&take);
        assert!(near(from, DOWN[0]) && near(to, base), "{from} {to}");
        // Along a curve too, its base on the curve.
        let curve = [
            Vec2::new(-40.0, 140.0),
            Vec2::new(-20.0, 60.0),
            DOWN[0],
            DOWN[1],
        ];
        let curved =
            ArcShape::of(ArcViewKind::Input(input(Take, Count::One)), &curve).expect("drawn");
        let HeadShape::Arrow([tip, left, right]) = curved.head else {
            panic!("an arrowhead");
        };
        assert!(near(tip, Vec2::ZERO));
        assert!(near((left + right) / 2.0, base));
        assert!(near(*curved.stretches[0].last().unwrap(), base));
        assert!(near(curved.stretches[0][0], curve[0]));

        // An inhibitor arc's hollow circle touches the transition, the line
        // stopping at its far side.
        let inhibitor = shape(input(Inhibit, Count::Number(1)));
        assert_eq!(
            inhibitor.head,
            HeadShape::Circle(Vec2::new(0.0, INHIBITOR_RADIUS))
        );
        assert!(near(
            ends(&inhibitor).1,
            Vec2::new(0.0, 2.0 * INHIBITOR_RADIUS)
        ));

        // A `?` stands in the line's last stretch.
        let unknown = shape(input(Unknown, Count::One));
        assert_eq!(
            unknown.head,
            HeadShape::Unknown(Vec2::new(0.0, UNKNOWN_ROOM / 2.0))
        );
        assert!(near(ends(&unknown).1, Vec2::new(0.0, UNKNOWN_ROOM)));
    }

    #[test]
    fn the_tail_sits_off_the_place_and_the_line_starts_past_it() {
        use InputDoes::{Inhibit, Read, Take};
        let tail_of = |arc: InputArc, points: &[Vec2]| {
            let shape = ArcShape::of(ArcViewKind::Input(arc), points).expect("drawn");
            let (start, _) = ends(&shape);
            (shape.tail, start)
        };
        let (place_edge, below) = (DOWN[0].y, |y: f32| Vec2::new(0.0, DOWN[0].y - y));

        // A bare number, its digits' height from the place, a gap to the
        // line.
        let half = DIGIT_HEIGHT * TAIL_NUMBER_FONT / 2.0;
        assert_eq!(
            tail_of(input(Take, Count::Number(3)), &DOWN),
            (
                Some((Tail::Number(3), below(TAIL_GAP + half))),
                below(TAIL_GAP + 2.0 * half + TAIL_GAP)
            )
        );
        assert_eq!(
            tail_of(input(Inhibit, Count::Number(2)).with_filter(), &DOWN).0,
            Some((Tail::Number(2), below(TAIL_GAP + half)))
        );
        // A square, the line from its far side.
        let side = TAIL_BOX;
        for (arc, tail) in [
            (input(Take, all(0)), Tail::Square { filled: false }),
            (input(Read, all(1)), Tail::Square { filled: true }),
            (input(Take, all(2)), Tail::Least(2)),
        ] {
            assert_eq!(
                tail_of(arc, &DOWN),
                (
                    Some((tail, below(TAIL_GAP + side / 2.0))),
                    below(TAIL_GAP + side)
                ),
                "{arc:?}"
            );
        }
        // A least of two digits is wider than a square: across the line,
        // straight down, the square's height; along it, running across,
        // the number's width.
        assert!(least_width(12) > TAIL_BOX);
        assert_eq!(least_width(2), TAIL_BOX, "one digit stays in a square");
        let across = [Vec2::new(-100.0, 0.0), Vec2::ZERO];
        let width = least_width(12);
        assert_eq!(
            tail_of(input(Take, all(12)), &across),
            (
                Some((
                    Tail::Least(12),
                    Vec2::new(-100.0 + TAIL_GAP + width / 2.0, 0.0)
                )),
                Vec2::new(-100.0 + TAIL_GAP + width, 0.0)
            )
        );
        // One token: nothing, the line from the place; a list of 1 and an
        // inhibitor's count of 1 told apart, the number and nothing.
        assert_eq!(
            tail_of(input(Take, Count::One), &DOWN),
            (None, Vec2::new(0.0, place_edge))
        );
        assert_eq!(
            tail_of(input(Read, Count::Number(1)), &DOWN)
                .0
                .map(|(tail, _)| tail),
            Some(Tail::Number(1))
        );
        assert_eq!(
            tail_of(input(Inhibit, Count::Number(1)), &DOWN),
            (None, Vec2::new(0.0, place_edge))
        );
    }

    /// An arc that takes one token, a reaching one too, is one unbroken
    /// line from its place to its arrowhead's base: nothing parts it.
    #[test]
    fn a_take_of_one_is_one_line_from_its_place_to_its_head() {
        let shape = ArcShape::of(ArcViewKind::Input(InputArc::TAKE), &DOWN).expect("drawn");
        let [line] = &shape.stretches[..] else {
            panic!("one stretch: {shape:?}");
        };
        assert!(near(line[0], DOWN[0]));
        assert!(near(*line.last().unwrap(), Vec2::new(0.0, ARROW_LENGTH)));
    }

    /// A ghost stands far enough off for every tail and head that can be
    /// drawn together, with numbers of two digits, the clearance at each
    /// end and a whole period of the longest line between them. Each pair
    /// is taken from the drawing of every form of arc, straight down the
    /// screen and across it, and measured where its line starts and ends;
    /// the gap is no more than the widest of them needs.
    #[test]
    fn a_ghost_stands_off_for_every_tail_and_head_and_a_whole_period_of_line() {
        use InputDoes::{Inhibit, Read, Take, Unknown};
        let period = |line: Line| {
            line.pattern()
                .map_or(0.0, |p| p.iter().flatten().sum::<f32>())
        };
        // The longest line is the dash and dot of a read with a filter.
        let longest = period(Line::of(ArcViewKind::Input(
            input(Read, Count::One).with_filter(),
        )));
        assert_eq!(longest, DASH + DOT_GAP + DOT + DOT_GAP);
        for line in [Line::Solid, Line::Dashed, Line::Dotted] {
            assert!(period(line) < longest, "{line:?}");
        }
        let kinds: Vec<ArcViewKind> = [Take, Read, Inhibit, Unknown]
            .into_iter()
            .flat_map(|does| {
                [
                    Count::One,
                    Count::Number(1),
                    Count::Number(99),
                    all(0),
                    all(1),
                    all(99),
                ]
                .into_iter()
                .flat_map(move |count| [input(does, count), input(does, count).with_filter()])
            })
            .chain(
                [Count::Number(99), all(0), all(1), all(99)]
                    .map(|count| input(Take, count).with_chosen()),
            )
            .map(ArcViewKind::Input)
            .chain([ArcViewKind::Output, ArcViewKind::Merged])
            .collect();
        let gap = ghost_gap();
        let mut widest: f32 = 0.0;
        let mut pairs = Vec::new();
        for kind in kinds {
            for points in [DOWN, [Vec2::new(-100.0, 0.0), Vec2::ZERO]] {
                let shape = ArcShape::of(kind, &points).expect("drawn");
                let (from, to) = ends(&shape);
                let (tail, head) = (from.distance(points[0]), to.distance(points[1]));
                // An arc a binding function decides takes: dashed at most.
                let longest = match shape.chosen {
                    true => period(Line::Dashed),
                    false => longest,
                };
                let need = tail + head + 2.0 * OUTLINE_CLEARANCE + longest;
                assert!(gap >= need - 1e-3, "{kind:?} {points:?}: {gap} < {need}");
                widest = widest.max(need);
                pairs.push((Tail::of(kind), Head::of(kind)));
            }
        }
        assert!((gap - widest).abs() < 1e-3, "{gap}, not {widest}");
        // Among the pairs, the widest tails of two digits with an
        // arrowhead, and a `?` with none.
        for pair in [
            (Some(Tail::Number(99)), Head::Arrow),
            (Some(Tail::Least(99)), Head::Arrow),
            (None, Head::Unknown),
        ] {
            assert!(pairs.contains(&pair), "{pair:?}");
        }
        assert!(
            !pairs
                .iter()
                .any(|&(tail, head)| tail.is_some() && head == Head::Unknown),
            "a `?` has no tail"
        );
    }

    /// Every line `draw_arc` draws for an arc of `kind` through `points`
    /// in `colour`, as its two ends, and the colours it drew them in.
    fn drawn_lines(
        kind: ArcViewKind,
        points: &[Vec2],
        colour: Color,
    ) -> (Vec<[Vec2; 2]>, Vec<LinearRgba>) {
        let mut gizmos = GizmoBuffer::<ArcGizmos, ()>::new();
        draw_arc(&mut gizmos, kind, points, colour);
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

    /// The gizmos draw the line alone, up to the head and from the tail: no
    /// stroke inside a filled arrowhead, none on an inhibitor arc's circle
    /// or a hollow square's outline, which are meshes whose outlines thin
    /// with the zoom ([`HollowMark`]), and none for a filled square, a
    /// number or a `?`.
    #[test]
    fn the_gizmos_draw_the_line_and_leave_the_hollow_marks_to_their_meshes() {
        use InputDoes::{Inhibit, Take, Unknown};
        let lines = |arc: InputArc| drawn_lines(ArcViewKind::Input(arc), &DOWN, Color::WHITE).0;
        let head = [
            Vec2::ZERO,
            Vec2::new(-ARROW_HALF_WIDTH, ARROW_LENGTH),
            Vec2::new(ARROW_HALF_WIDTH, ARROW_LENGTH),
        ];

        // A take: one stroke, place to base, nothing inside the head.
        let take = lines(input(Take, Count::One));
        assert_eq!(take.len(), 1, "{take:?}");
        assert!(has_line(&take, DOWN[0], Vec2::new(0.0, ARROW_LENGTH)));
        assert!(!crosses_inside(&take, head));

        // An inhibitor arc: its dots stop at the circle, and no gizmo is
        // drawn on it or inside it.
        let inhibitor = lines(input(Inhibit, Count::Number(1)));
        let centre = Vec2::new(0.0, INHIBITOR_RADIUS);
        let on_circle: Vec<&[Vec2; 2]> = inhibitor
            .iter()
            .filter(|[a, b]| {
                (0..=10)
                    .any(|i| a.lerp(*b, i as f32 / 10.0).distance(centre) < INHIBITOR_RADIUS - 1e-3)
            })
            .collect();
        assert!(on_circle.is_empty(), "{on_circle:?}");
        let lowest_dot = inhibitor
            .iter()
            .filter(|[a, b]| a.x.abs() < 1e-3 && b.x.abs() < 1e-3)
            .map(|[a, b]| a.y.min(b.y))
            .fold(f32::MAX, f32::min);
        assert!(
            (lowest_dot - 2.0 * INHIBITOR_RADIUS).abs() < 1e-3,
            "the first dot touches the circle: {lowest_dot}"
        );

        // A reset arc with no least: no gizmo on its hollow square's
        // outline, the line from its far side; with a least of 1 none
        // either.
        let hollow = lines(input(Take, all(0)));
        let middle = Vec2::new(0.0, DOWN[0].y - TAIL_GAP - TAIL_BOX / 2.0);
        // A line on the square's outline: both its ends on it, as far
        // from its centre as its edge, or within its corners' rounding.
        let on_square = |lines: &[[Vec2; 2]]| {
            let edge = TAIL_BOX / 2.0;
            let on = |p: Vec2| {
                let off = (p - middle).abs().max_element();
                off <= edge + 1e-2 && off >= edge - TAIL_CORNER - 1e-2
            };
            lines.iter().filter(|[a, b]| on(*a) && on(*b)).count()
        };
        assert_eq!(on_square(&hollow), 0, "{hollow:?}");
        assert_eq!(hollow.len(), 1, "{hollow:?}");
        let line_from = Vec2::new(0.0, DOWN[0].y - TAIL_GAP - TAIL_BOX);
        assert!(
            hollow
                .iter()
                .any(|[a, b]| near(*a, line_from) && (b.y - ARROW_LENGTH).abs() < 1e-3),
            "{hollow:?}"
        );
        let filled = lines(input(Take, all(1)));
        assert_eq!(on_square(&filled), 0, "{filled:?}");
        assert_eq!(filled.len(), 1);

        // An unknown arc: one plain line, stopping short of its `?`.
        let unknown = lines(input(Unknown, Count::One));
        assert_eq!(unknown.len(), 1);
        assert!(has_line(&unknown, DOWN[0], Vec2::new(0.0, UNKNOWN_ROOM)));
    }

    /// A broken line is laid from the head back, so that a head always
    /// meets a stroke: dashes for a filter, dots for tokens that stay, both
    /// by turns for both, each `pattern` from the arrowhead's base up.
    #[test]
    fn a_broken_line_is_laid_from_the_head_back() {
        use InputDoes::{Inhibit, Read, Take};
        let base = ARROW_LENGTH;
        let laid = |pattern: &[[f32; 2]], from: f32, top: f32| {
            let mut laid = Vec::new();
            let mut bottom = from;
            for [on, off] in pattern.iter().cycle() {
                if bottom >= top - 1e-3 {
                    break;
                }
                laid.push((bottom, (bottom + on).min(top)));
                bottom += on + off;
            }
            laid
        };
        let strokes = |arc: InputArc| {
            let (lines, _) = drawn_lines(ArcViewKind::Input(arc), &DOWN, Color::WHITE);
            let mut strokes: Vec<(f32, f32)> = lines
                .iter()
                .filter(|[a, b]| a.x.abs() < 1e-3 && b.x.abs() < 1e-3)
                .map(|[a, b]| (a.y.min(b.y), a.y.max(b.y)))
                .collect();
            strokes.sort_by(|p, q| p.0.total_cmp(&q.0));
            strokes
        };
        let same = |drawn: &[(f32, f32)], expected: &[(f32, f32)]| {
            drawn.len() == expected.len()
                && drawn
                    .iter()
                    .zip(expected)
                    .all(|(d, e)| (d.0 - e.0).abs() < 1e-3 && (d.1 - e.1).abs() < 1e-3)
        };
        for (arc, pattern, from) in [
            (input(Take, Count::One).with_filter(), DASHED, base),
            (input(Read, Count::One), DOTTED, base),
            (
                input(Read, all(0)).with_filter(),
                &[[DASH, DOT_GAP], [DOT, DOT_GAP]][..],
                base,
            ),
            (
                input(Inhibit, Count::Number(1)),
                DOTTED,
                2.0 * INHIBITOR_RADIUS,
            ),
        ] {
            let top = match Tail::of(ArcViewKind::Input(arc)) {
                Some(_) => DOWN[0].y - TAIL_GAP - TAIL_BOX,
                None => DOWN[0].y,
            };
            let (drawn, expected) = (strokes(arc), laid(pattern, from, top));
            assert!(expected.len() > 4, "{arc:?}: {expected:?}");
            assert!(
                same(&drawn, &expected),
                "{arc:?}: {drawn:?}, not {expected:?}"
            );
        }
    }

    /// Every stroke an arc's gizmos draw is in the arc's colour, never the
    /// page's, in either theme.
    #[test]
    fn every_stroke_is_in_the_arcs_colour() {
        use InputDoes::{Inhibit, Read, Take, Unknown};
        for theme in [Theme::Light, Theme::Dark] {
            let palette = theme.palette();
            for arc_kind in [
                input(Take, all(0)),
                input(Take, all(1)),
                input(Read, all(0)).with_filter(),
                input(Inhibit, Count::Number(2)),
                input(Unknown, Count::One),
            ]
            .map(ArcViewKind::Input)
            {
                let colour = arc_colour(&palette, &arc(arc_kind));
                let (_, colours) = drawn_lines(arc_kind, &DOWN, colour);
                assert!(!colours.is_empty());
                assert!(
                    colours.iter().all(|c| *c == LinearRgba::from(colour)),
                    "{theme:?} {arc_kind:?}"
                );
            }
        }
        // An arc across a group's frame keeps under half its alpha.
        let palette = Theme::Dark.palette();
        let crossing = ArcView {
            cross_group: true,
            ..arc(ArcViewKind::Input(InputArc::READ))
        };
        assert!(arc_colour(&palette, &crossing).alpha() < 0.5);
    }

    /// A number, and a least's box that holds one, is painted in the full
    /// colour, the line colour of an arc that takes, on every arc with a
    /// tail, the fainter read, survey and inhibitor arcs included; the
    /// other marks in their line's colour, and the number in a box in the
    /// page's. Across a group's frame the full colour fades as the line
    /// does, and the page's colour stays.
    #[test]
    fn a_number_and_the_box_that_holds_one_are_in_the_full_colour() {
        use InputDoes::{Inhibit, Read, Take};
        for theme in [Theme::Light, Theme::Dark] {
            let palette = theme.palette();
            assert_ne!(palette.arc, palette.arc_read, "{theme:?}");
            for cross_group in [false, true] {
                let fade = if cross_group {
                    crate::render::CROSS_GROUP_ALPHA
                } else {
                    1.0
                };
                let faded = |colour: Color| colour.with_alpha(colour.alpha() * fade);
                for (kind, line) in [
                    (input(Take, Count::Number(3)), palette.arc),
                    (input(Take, all(2)), palette.arc),
                    (input(Read, Count::Number(2)), palette.arc_read),
                    (input(Read, all(3)).with_filter(), palette.arc_read),
                    (input(Inhibit, Count::Number(2)), palette.arc_read),
                    (
                        input(Inhibit, Count::Number(2)).with_filter(),
                        palette.arc_read,
                    ),
                ] {
                    let view = ArcView {
                        cross_group,
                        ..arc(ArcViewKind::Input(kind))
                    };
                    let paint = |mark| mark_colour(&palette, &view, mark);
                    let context = format!("{theme:?} {kind:?} crossing {cross_group}");
                    assert_eq!(paint(ArcMark::Full), faded(palette.arc), "{context}");
                    assert_eq!(full_colour(&palette, &view), faded(palette.arc));
                    assert_eq!(paint(ArcMark::Line), faded(line), "{context}");
                    assert_eq!(paint(ArcMark::Line), arc_colour(&palette, &view));
                    assert_eq!(paint(ArcMark::Ground), palette.page, "{context}");
                }
            }
        }
    }

    /// The triangles `mesh` is drawn with, by their corners.
    fn triangles_of(mesh: &Mesh) -> Vec<[Vec2; 3]> {
        use bevy::mesh::VertexAttributeValues;
        let Some(VertexAttributeValues::Float32x3(points)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("positions");
        };
        let points: Vec<Vec2> = points.iter().map(|[x, y, _]| Vec2::new(*x, *y)).collect();
        let indices: Vec<usize> = mesh.indices().expect("indices").iter().collect();
        indices
            .chunks(3)
            .map(|corners| [points[corners[0]], points[corners[1]], points[corners[2]]])
            .collect()
    }

    /// The area inside the closed outline through `points`, positive when
    /// they run counter-clockwise.
    fn area(points: &[Vec2]) -> f32 {
        let next = points.iter().cycle().skip(1);
        points
            .iter()
            .zip(next)
            .map(|(a, b)| a.perp_dot(*b))
            .sum::<f32>()
            / 2.0
    }

    /// How far `point` is from the closed outline through `points`.
    fn off_outline(points: &[Vec2], point: Vec2) -> f32 {
        let next = points.iter().cycle().skip(1);
        points
            .iter()
            .zip(next)
            .map(|(&a, &b)| {
                let along = ((point - a).dot(b - a) / (b - a).length_squared()).clamp(0.0, 1.0);
                point.distance(a + (b - a) * along)
            })
            .fold(f32::MAX, f32::min)
    }

    /// Whether `point` is inside the convex outline through `points`,
    /// counter-clockwise, or on it.
    fn within(points: &[Vec2], point: Vec2) -> bool {
        let next = points.iter().cycle().skip(1);
        points
            .iter()
            .zip(next)
            .all(|(&a, &b)| (b - a).perp_dot(point - a) >= -1e-4)
    }

    /// Each hollow mark is a band [`HOLLOW_STROKE`] wide inside the edge
    /// the mark has always had, a mesh in world units: on screen the band
    /// and the mark shrink together as the view zooms out, so the share of
    /// the mark left open is the same at every zoom, where a gizmo's line
    /// keeps its pixels and closes the mark up. The inside is wider than
    /// the band, and the band mesh covers the band exactly. A hollow square
    /// is the filled square's outline with its inside open, and covers
    /// under half of what the filled one does, so the two read apart even
    /// where the mark is only a few pixels across.
    #[test]
    fn a_hollow_mark_is_a_band_inside_its_edge_that_leaves_its_inside_open() {
        let chosen = Tail::Number(12);
        for mark in [
            HollowMark::Circle,
            HollowMark::Square,
            HollowMark::ChosenNumber(chosen),
            HollowMark::Chosen(chosen),
            HollowMark::Chosen(Tail::Square { filled: true }),
            HollowMark::Chosen(Tail::Least(3)),
        ] {
            let (outer, inner) = mark.outlines();
            assert_eq!(outer.len(), inner.len(), "{mark:?}");
            assert!(area(&outer) > 0.0 && area(&inner) > 0.0, "{mark:?}");
            // The edge it has always had.
            match mark {
                HollowMark::Circle => {
                    assert_eq!(outer.len(), CIRCLE_SEGMENTS as usize);
                    assert!(
                        outer
                            .iter()
                            .all(|p| (p.length() - INHIBITOR_RADIUS).abs() < 1e-4)
                    );
                }
                HollowMark::Square => {
                    assert_eq!(outer, rounded_outline(Vec2::splat(TAIL_BOX), TAIL_CORNER));
                }
                // As large as what they go round needs
                // (`binding_tests`).
                HollowMark::ChosenNumber(_) | HollowMark::Chosen(_) => {}
            }
            // The inside's edge, the band's width in from it.
            for point in &inner {
                assert!(within(&outer, *point), "{mark:?}: {point} outside");
                let off = off_outline(&outer, *point);
                assert!(
                    (off - HOLLOW_STROKE).abs() < 0.02,
                    "{mark:?}: {point} {off}"
                );
            }
            // The inside is open, wider than the band round it.
            let middle = inner.iter().copied().sum::<Vec2>() / inner.len() as f32;
            let open = 2.0 * off_outline(&inner, middle);
            assert!(
                within(&inner, middle) && open > HOLLOW_STROKE,
                "{mark:?}: {open}"
            );
            // The mesh is the band, every triangle counter-clockwise.
            let band = triangles_of(&crate::render::band_mesh(&outer, &inner));
            assert_eq!(band.len(), 2 * outer.len(), "{mark:?}");
            assert!(band.iter().all(|t| area(t) > -1e-6), "{mark:?}");
            let covered: f32 = band.iter().map(|t| area(t)).sum();
            let expected = area(&outer) - area(&inner);
            assert!(
                (covered - expected).abs() < 1e-3,
                "{mark:?}: {covered} {expected}"
            );
        }
        // A filled square covers its whole outline; a hollow one under half.
        let (outer, inner) = HollowMark::Square.outlines();
        let filled: f32 = triangles_of(&crate::render::rounded_box_mesh(
            Vec2::splat(TAIL_BOX),
            TAIL_CORNER,
        ))
        .iter()
        .map(|t| area(t))
        .sum();
        assert!((filled - area(&outer)).abs() < 1e-3, "{filled}");
        assert!(area(&outer) - area(&inner) < filled / 2.0);
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::*;

        fn finite_point() -> impl Strategy<Value = Vec2> {
            (-500.0f32..500.0f32, -500.0f32..500.0f32).prop_map(|(x, y)| Vec2::new(x, y))
        }

        fn polyline(min_len: usize, max_len: usize) -> impl Strategy<Value = Vec<Vec2>> {
            proptest::collection::vec(finite_point(), min_len..=max_len)
        }

        fn non_finite() -> impl Strategy<Value = f32> {
            prop_oneof![Just(f32::NAN), Just(f32::INFINITY), Just(f32::NEG_INFINITY),]
        }

        fn any_count() -> impl Strategy<Value = Count> {
            prop_oneof![
                Just(Count::One),
                (0u32..1000).prop_map(Count::Number),
                (0u32..1000).prop_map(|at_least| Count::All { at_least }),
            ]
        }

        fn any_input_does() -> impl Strategy<Value = InputDoes> {
            prop_oneof![
                Just(InputDoes::Take),
                Just(InputDoes::Read),
                Just(InputDoes::Inhibit),
                Just(InputDoes::Unknown),
            ]
        }

        fn any_arc_kind() -> impl Strategy<Value = ArcViewKind> {
            prop_oneof![
                (any_input_does(), any_count(), any::<bool>()).prop_map(
                    |(does, count, filtered)| {
                        let arc = InputArc::new(does, count);
                        let arc = if filtered { arc.with_filter() } else { arc };
                        ArcViewKind::Input(arc)
                    }
                ),
                Just(ArcViewKind::Output),
                Just(ArcViewKind::Merged),
            ]
        }

        proptest! {
            #![proptest_config(crate::prop::config(256))]

            #[test]
            fn length_is_non_negative_finite_reversal_invariant_and_obeys_triangle_inequality(
                points in polyline(0, 16),
            ) {
                let len = length(&points);
                prop_assert!(len.is_finite() && len >= 0.0);

                let mut rev = points.clone();
                rev.reverse();
                let rev_len = length(&rev);
                let tol = 1e-3 + 1e-4 * len;
                prop_assert!((len - rev_len).abs() <= tol);

                if let (Some(&first), Some(&last)) = (points.first(), points.last()) {
                    let chord = first.distance(last);
                    prop_assert!(len + tol >= chord);
                }
            }

            #[test]
            fn point_at_clamps_to_ends_is_finite_and_lipschitz_one(
                points in polyline(1, 16),
                a in -2000.0f32..2000.0f32,
                b in -2000.0f32..2000.0f32,
                neg in -1000.0f32..=0.0f32,
                extra in 0.0f32..1000.0f32,
            ) {
                let total = length(&points);
                let first = points[0];
                let last = *points.last().unwrap();
                let tol = 1e-2 + 1e-4 * total;

                prop_assert_eq!(point_at(&points, neg), first);
                let at_end = point_at(&points, total + extra);
                prop_assert!(at_end.distance(last) <= tol);

                let pa = point_at(&points, a);
                let pb = point_at(&points, b);
                prop_assert!(pa.is_finite() && pb.is_finite());
                prop_assert!(pa.distance(pb) <= (a - b).abs() + tol);

                prop_assert!(point_at(&points, f32::NAN).is_finite());
                prop_assert_eq!(point_at(&points, f32::NEG_INFINITY), first);
                prop_assert_eq!(point_at(&points, f32::INFINITY), last);
            }

            #[test]
            fn stretch_clamps_preserves_sublength_and_handles_non_finite(
                points in polyline(2, 12),
                f1 in -500.0f32..5000.0f32,
                f2 in -500.0f32..5000.0f32,
                bad in non_finite(),
            ) {
                let total = length(&points);
                prop_assert!(stretch(&points, bad, 1.0).is_empty());
                prop_assert!(stretch(&points, 0.0, bad).is_empty());
                prop_assert!(stretch(&points, bad, bad).is_empty());

                let bad_pts = [points[0], Vec2::new(bad, 0.0), points[1]];
                prop_assert!(stretch(&bad_pts, 0.0, 1.0).is_empty());

                let lo = f1.min(f2);
                let hi = f1.max(f2);
                prop_assert!(stretch(&points, hi, lo).is_empty());

                let raw = stretch(&points, lo, hi);
                let clamped_lo = lo.clamp(0.0, total);
                let clamped_hi = hi.clamp(0.0, total);
                let clamped = stretch(&points, clamped_lo, clamped_hi);
                prop_assert_eq!(raw.len(), clamped.len());
                for (p, q) in raw.iter().zip(&clamped) {
                    prop_assert!(p.is_finite() && p.distance(*q) <= 1e-4);
                }

                let expected = clamped_hi - clamped_lo;
                let got = length(&clamped);
                let tol = 1e-2 + 1e-4 * total;
                prop_assert!((got - expected).abs() <= tol);
            }

            #[test]
            fn arc_shape_of_has_finite_parts_and_respects_unknown_invariants(
                kind in any_arc_kind(),
                points in polyline(2, 12),
            ) {
                prop_assert!(ArcShape::of(kind, &[]).is_none());
                prop_assert!(ArcShape::of(kind, &[points[0]]).is_none());

                let shape = ArcShape::of(kind, &points);
                prop_assert!(shape.is_some());
                let shape = shape.unwrap();

                let total = length(&points);
                let tol = 1e-2 + 1e-4 * total;
                let stretch_total: f32 = shape.stretches.iter().map(|s| length(s)).sum();
                prop_assert!(stretch_total <= total + tol);
                for segment in &shape.stretches {
                    prop_assert!(segment.len() >= 2);
                    prop_assert!(segment.iter().all(|p| p.is_finite()));
                }

                let head_ok = match (Head::of(kind), &shape.head) {
                    (Head::Arrow, HeadShape::Arrow(corners)) => {
                        corners.iter().all(|p| p.is_finite())
                    }
                    (Head::Circle, HeadShape::Circle(c)) => c.is_finite(),
                    (Head::Unknown, HeadShape::Unknown(c)) => c.is_finite(),
                    _ => false,
                };
                prop_assert!(head_ok);

                prop_assert_eq!(shape.tail.map(|(t, _)| t), Tail::of(kind));
                if let Some((_, centre)) = shape.tail {
                    prop_assert!(centre.is_finite());
                }

                if let ArcViewKind::Input(input) = kind
                    && input.does == InputDoes::Unknown
                {
                    let is_unknown_head = matches!(shape.head, HeadShape::Unknown(_));
                    prop_assert!(is_unknown_head);
                    prop_assert!(shape.tail.is_none());
                    prop_assert_eq!(Line::of(kind), Line::Solid);
                    prop_assert_eq!(Head::of(kind), Head::Unknown);
                    prop_assert_eq!(Tail::of(kind), None);
                }
            }

            #[test]
            fn least_width_is_monotone_and_at_least_a_square(
                a in any::<u32>(),
                b in any::<u32>(),
            ) {
                let (lo, hi) = (a.min(b), a.max(b));
                let (w_lo, w_hi) = (least_width(lo), least_width(hi));
                prop_assert!(w_lo.is_finite() && w_hi.is_finite());
                prop_assert!(w_lo >= TAIL_BOX);
                prop_assert!(w_lo <= w_hi);
                if hi >= 10 {
                    prop_assert!(w_hi > TAIL_BOX);
                }
                if lo < 10 {
                    prop_assert_eq!(w_lo, TAIL_BOX);
                }
            }

            #[test]
            fn hollow_mark_outer_outline_strictly_encloses_inner(
                mark in prop_oneof![Just(HollowMark::Circle), Just(HollowMark::Square)],
                idx in 0usize..64,
            ) {
                let (outer, inner) = mark.outlines();
                prop_assert_eq!(outer.len(), inner.len());
                prop_assert!(outer.len() >= 3);
                prop_assert!(outer.iter().all(|p| p.is_finite()));
                prop_assert!(inner.iter().all(|p| p.is_finite()));
                prop_assert!(area(&outer) > area(&inner) && area(&inner) > 0.0);

                let k = idx % outer.len();
                prop_assert!(outer[k].length() > inner[k].length());
                prop_assert!(within(&outer, inner[k]));
                prop_assert!(off_outline(&outer, inner[k]) > 0.0);

                let bounds = |pts: &[Vec2]| {
                    pts.iter().fold(
                        (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY)),
                        |(lo, hi), &p| (lo.min(p), hi.max(p)),
                    )
                };
                let (o_min, o_max) = bounds(&outer);
                let (i_min, i_max) = bounds(&inner);
                prop_assert!(o_min.x < i_min.x && o_min.y < i_min.y);
                prop_assert!(o_max.x > i_max.x && o_max.y > i_max.y);
            }
        }
    }
}
