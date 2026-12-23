//! Where an arc's arrow runs, and the route a token takes along it.
//!
//! [`arrow`] is the one place the shape of an arc is worked out: straight
//! between the two nodes' outlines for a forward arc, a quadratic curve
//! bowing out to the side for a back-arc the layout set aside, a quadratic
//! curve through the layout's control point for each of several arcs
//! joining the same two nodes in one direction ([`Fan`]), and from a ghost
//! to its transition for a ghosted place. The renderer draws every
//! arc, the canvas's and the panes', through the points it returns, and
//! the mirror moves every token through the same points, so that a token
//! can never leave the arrow it travels (DESIGN §3.8).
//!
//! A consumed token's route ([`route_in`]) runs from where it is to the
//! arrow's start on its place's outline, along the arrow to its end on the
//! transition's, and on to the transition's centre, where it is absorbed.
//! A produced token's ([`route_out`]) is the reverse: from the transition's
//! centre to the arrow's start on the transition's outline, along it, and
//! from its end on the place's outline to the token's slot, which the
//! mirror adds once it knows it. A token that comes through a ghost goes to
//! the ghost's centre instead, and snaps into its slot from there.
//!
//! An arc with an end hidden in a closed group's box is drawn as one of
//! the box's arrows, which may stand for several arcs ([`merged_arrow`],
//! DESIGN §3.13), and a token crossing it travels that arrow: one going
//! into the box vanishes at its edge, and one coming out starts there
//! ([`merged_route_in`], [`merged_route_out`]). Which way a token goes, and
//! whether through a ghost, is [`through_box`]'s and [`ghost_beside`]'s to
//! say, for the live tokens and the history's discs alike.

use bevy::prelude::*;
use petritype::{PlaceId, TransitionId};
use petritype_layout::{ArrowEnd, GhostSide, Layout, LayoutNode, MergedArrow};

use crate::convert::ToBevy;
use crate::view::{Fan, Tween};

/// How many straight segments a curved arc is drawn with.
pub(crate) const CURVE_SEGMENTS: usize = 20;
/// How far an arrow stops short of the outline of the node at each of its
/// ends ([`boundary`]), so that its head is not hidden under the outline.
pub(crate) const OUTLINE_CLEARANCE: f32 = 2.0;

// A route along a curved arc is its arrow and the two ends beyond it, and a
// token passed on takes two such routes, joined at the transition.
const _: () = assert!(2 * (CURVE_SEGMENTS + 3) - 1 <= Tween::MAX_POINTS);

/// The outline of a node, as far as an arrow is concerned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shape {
    /// A place, a port's circle or a ghost, of this radius.
    Circle(f32),
    /// A transition.
    Box,
    /// A subnet place's box, of these half sizes (DESIGN §3.12). No arc
    /// names a subnet place, so no arrow ends on one; it is here so that
    /// every place has a shape.
    Rect(Vec2),
}

impl Shape {
    /// The outline of `place` as the layout drew it: its own radius, which
    /// for a port in its subnet place's box is the port's circle's, or the
    /// box of a subnet place.
    pub(crate) fn place(layout: &Layout, place: PlaceId) -> Shape {
        match layout.radius_of_place(place) {
            Some(radius) => Shape::Circle(radius),
            None => match layout.subnet_box(place) {
                Some(drawn) => Shape::Rect(drawn.size.to_bevy() / 2.0),
                None => Shape::Circle(layout.place_radius),
            },
        }
    }
}

/// Where a ray from a node's centre toward `toward` leaves the node's
/// shape, so that an arrow starts and ends on the outline and its head is
/// not hidden under the node.
pub(crate) fn boundary(layout: &Layout, centre: Vec2, shape: Shape, toward: Vec2) -> Vec2 {
    let direction = (toward - centre).normalize_or_zero();
    if direction == Vec2::ZERO {
        return centre;
    }
    let reach = if let Shape::Circle(radius) = shape {
        if radius.is_finite() {
            radius.max(0.0)
        } else {
            0.0
        }
    } else {
        let half = match shape {
            Shape::Rect(half) => half,
            _ => layout.transition_size.to_bevy() / 2.0,
        };
        let half = Vec2::new(
            if half.x.is_finite() {
                half.x.max(0.0)
            } else {
                0.0
            },
            if half.y.is_finite() {
                half.y.max(0.0)
            } else {
                0.0
            },
        );
        let along_x = if direction.x.abs() > f32::EPSILON {
            half.x / direction.x.abs()
        } else {
            f32::INFINITY
        };
        let along_y = if direction.y.abs() > f32::EPSILON {
            half.y / direction.y.abs()
        } else {
            f32::INFINITY
        };
        let reach = along_x.min(along_y);
        if reach.is_finite() { reach } else { 0.0 }
    };
    centre + direction * (reach + OUTLINE_CLEARANCE)
}

/// The points the arrow of an arc from the node at `from` to the node at
/// `to` is drawn through, from its start on `from`'s outline to its tip on
/// `to`'s; the last segment is the one the arrowhead is drawn on.
///
/// A lone forward arc is two points. A back-arc bows out to the side the
/// ranks do not grow toward, as a quadratic curve through a control point
/// off to that side; each of several forward arcs from one node to the
/// other is a quadratic curve through its own control point,
/// [`Layout::fan`]'s, to one side of the chord or the other, the middle one
/// of an odd count straight. A curve is [`CURVE_SEGMENTS`] samples of it and
/// then its end, so `CURVE_SEGMENTS + 1` points, its last segment along its
/// tangent at the tip, where the arrowhead goes. Of several back-arcs from
/// one node to the other, the first bows by [`Layout::bow`] and each next
/// a quarter of [`node_sep`](Layout::node_sep) further out, the spacing of
/// the forward ones ([`back_control`]).
pub(crate) fn arrow(
    layout: &Layout,
    (from, from_shape): (Vec2, Shape),
    (to, to_shape): (Vec2, Shape),
    back: bool,
    fan: Fan,
) -> Vec<Vec2> {
    let (a, b) = (from.to_array().into(), to.to_array().into());
    let control = if back {
        back_control(layout, from, to, fan.nth)
    } else {
        layout.fan(a, b, fan.nth, fan.count).to_bevy()
    };
    if !back && control.distance((from + to) / 2.0) < 1e-3 {
        return vec![
            boundary(layout, from, from_shape, to),
            boundary(layout, to, to_shape, from),
        ];
    }
    let start = boundary(layout, from, from_shape, control);
    let end = boundary(layout, to, to_shape, control);
    let at = |t: f32| {
        let u = 1.0 - t;
        u * u * start + 2.0 * u * t * control + t * t * end
    };
    let mut points: Vec<Vec2> = (0..CURVE_SEGMENTS)
        .map(|i| at(i as f32 / CURVE_SEGMENTS as f32))
        .collect();
    points.push(end);
    points
}

/// The control point of the `nth` (from zero) back-arc from the node at
/// `from` to the node at `to`: off the chord's midpoint to the layout's
/// [`bow_side`](Layout::bow_side), by its [`bow`](Layout::bow) for the
/// first, and a quarter of [`node_sep`](Layout::node_sep) further for
/// each next, so that each is drawn as an arrow of its own.
pub(crate) fn back_control(layout: &Layout, from: Vec2, to: Vec2, nth: usize) -> Vec2 {
    let (a, b) = (from.to_array().into(), to.to_array().into());
    let bow = layout.bow(a, b) + nth as f32 * 0.25 * layout.node_sep;
    (from + to) / 2.0 + layout.bow_side().to_bevy() * bow
}

/// The arrow of the `nth` arc joining `place` and `transition` on `side`,
/// in declaration order, as the renderer draws it: from the place to the
/// transition for an input arc, the other way for an output one; through
/// the place's ghost beside the transition when it has one there; curved
/// when the layout set the arc aside, or when several join the two
/// ([`Fan`]). `None` when the layout has placed neither the place nor a
/// ghost of it, or not the transition.
pub(crate) fn arc_arrow(
    layout: &Layout,
    place: PlaceId,
    transition: TransitionId,
    side: GhostSide,
    nth: usize,
) -> Option<Vec<Vec2>> {
    let (end, shape) = match layout.ghost_position(place, transition, side) {
        Some(ghost) => (ghost.to_bevy(), Shape::Circle(layout.ghost_radius)),
        None => (
            layout.position_of_place(place)?.to_bevy(),
            Shape::place(layout, place),
        ),
    };
    let centre = layout.position_of_transition(transition)?.to_bevy();
    let (place, transition) = (LayoutNode::Place(place), LayoutNode::Transition(transition));
    Some(match side {
        GhostSide::Input => arrow(
            layout,
            (end, shape),
            (centre, Shape::Box),
            layout.is_back_arc(place, transition),
            Fan::of(layout, (place, transition), nth),
        ),
        GhostSide::Output => arrow(
            layout,
            (centre, Shape::Box),
            (end, shape),
            layout.is_back_arc(transition, place),
            Fan::of(layout, (transition, place), nth),
        ),
    })
}

/// The route a token consumed from `place` takes into `transition`: from
/// `at`, where it is (its slot, or the ghost it leaves from), along the
/// arrow of the `nth` input arc between them to the transition's centre.
/// Straight from `at` to the centre when the layout has no arrow for the
/// arc, and `None` when it has not placed the transition.
pub(crate) fn route_in(
    layout: &Layout,
    at: Vec2,
    place: PlaceId,
    transition: TransitionId,
    nth: usize,
) -> Option<Vec<Vec2>> {
    let centre = layout.position_of_transition(transition)?.to_bevy();
    let mut route = vec![at];
    route.extend(arc_arrow(layout, place, transition, GhostSide::Input, nth).unwrap_or_default());
    route.push(centre);
    Some(route)
}

/// The route a token takes out of `transition` toward `place`, up to the
/// place: from the transition's centre along the arrow of the `nth` arc
/// between them on `side` (the output arc's for a token the transition
/// produced, `side` being [`GhostSide::Output`]; an input arc's backwards
/// for one a failed firing gave back, [`GhostSide::Input`]) to where it meets the place's
/// outline, or on to the centre of the place's ghost when the token comes
/// through one. The slot it then goes to is the caller's to add. `None`
/// when the layout has not placed the transition.
pub(crate) fn route_out(
    layout: &Layout,
    transition: TransitionId,
    place: PlaceId,
    side: GhostSide,
    nth: usize,
) -> Option<Vec<Vec2>> {
    let centre = layout.position_of_transition(transition)?.to_bevy();
    let mut arrow = arc_arrow(layout, place, transition, side, nth).unwrap_or_default();
    if side == GhostSide::Input {
        arrow.reverse();
    }
    let mut route = vec![centre];
    route.extend(arrow);
    if let Some(ghost) = layout.ghost_position(place, transition, side) {
        route.push(ghost.to_bevy());
    }
    Some(route)
}

/// Where one end of a closed group's arrow is drawn, and its outline: the
/// box of the closed group, the ghost of a ghosted place beside the box at
/// the other end (an input ghost at the arrow's start, `side` being
/// [`GhostSide::Input`], an output ghost at its end), a place or a port's
/// circle, or a transition. `None` for an end the layout did not place.
fn arrow_end(
    layout: &Layout,
    end: &ArrowEnd,
    other: &ArrowEnd,
    side: GhostSide,
) -> Option<(Vec2, Shape)> {
    match end {
        ArrowEnd::Group(group) => {
            let drawn = layout.group_box(group)?;
            Some((
                drawn.centre.to_bevy(),
                Shape::Rect(drawn.size.to_bevy() / 2.0),
            ))
        }
        ArrowEnd::Node(LayoutNode::Transition(transition)) => Some((
            layout.position_of_transition(*transition)?.to_bevy(),
            Shape::Box,
        )),
        ArrowEnd::Node(LayoutNode::Place(place)) => {
            if let ArrowEnd::Group(group) = other
                && let Some(ghost) = layout.group_ghost_position(*place, group, side)
            {
                return Some((ghost.to_bevy(), Shape::Circle(layout.ghost_radius)));
            }
            Some((
                layout.position_of_place(*place)?.to_bevy(),
                Shape::place(layout, *place),
            ))
        }
    }
}

/// The points a closed group's arrow is drawn through (DESIGN §3.13), from
/// its start on the outline of the box or node at its `from` end to its tip
/// on the one at its `to` end, as [`arrow`] gives them for those two:
/// curved when the layout set it aside to break a cycle, the bow taken
/// from the box's centre. `None` when the layout did not place an end.
pub(crate) fn merged_arrow(layout: &Layout, merged: &MergedArrow) -> Option<Vec<Vec2>> {
    let from = arrow_end(layout, &merged.from, &merged.to, GhostSide::Input)?;
    let to = arrow_end(layout, &merged.to, &merged.from, GhostSide::Output)?;
    Some(arrow(layout, from, to, merged.back, Fan::LONE))
}

/// The route a token consumed from `place` takes into `transition` when
/// the arc between them is drawn as a closed group's arrow (DESIGN
/// §3.13): from `at`, where it is while its place is drawn (its slot, the
/// ghost it leaves from, a port's circle), or from the edge of the box
/// hiding its place, along the arrow to the transition's centre, or to the
/// edge of the box hiding the transition, where it vanishes. `None` when
/// the arc is drawn as itself, or is inside one closed group and not
/// drawn at all.
pub(crate) fn merged_route_in(
    layout: &Layout,
    at: Option<Vec2>,
    place: PlaceId,
    transition: TransitionId,
) -> Option<Vec<Vec2>> {
    let merged =
        layout.merged_arrow_for(LayoutNode::Place(place), LayoutNode::Transition(transition))?;
    let points = merged_arrow(layout, merged)?;
    let mut route = Vec::new();
    if matches!(merged.from, ArrowEnd::Node(_)) {
        route.extend(at);
    }
    route.extend(points);
    if matches!(merged.to, ArrowEnd::Node(_)) {
        route.push(layout.position_of_transition(transition)?.to_bevy());
    }
    Some(route)
}

/// The route a token takes out of `transition` toward `place` when the
/// arc between them is drawn as a closed group's arrow, as [`route_out`]
/// gives it for an arc drawn as itself: from the transition's centre, or
/// from the edge of the box hiding it, along the arrow (the output arc's
/// for a produced token, `side` being [`GhostSide::Output`]; the input
/// arc's backwards for one a failed firing gave back), to the place's
/// outline, on to the centre of its ghost beside the box when it has one,
/// or to the edge of the box hiding the place, where it vanishes. `None`
/// when the arc is drawn as itself, or is not drawn at all.
pub(crate) fn merged_route_out(
    layout: &Layout,
    transition: TransitionId,
    place: PlaceId,
    side: GhostSide,
) -> Option<Vec<Vec2>> {
    let (place_node, transition_node) =
        (LayoutNode::Place(place), LayoutNode::Transition(transition));
    let merged = match side {
        GhostSide::Output => layout.merged_arrow_for(transition_node, place_node),
        GhostSide::Input => layout.merged_arrow_for(place_node, transition_node),
    }?;
    let mut points = merged_arrow(layout, merged)?;
    let (start, end) = match side {
        GhostSide::Output => (&merged.from, &merged.to),
        GhostSide::Input => {
            points.reverse();
            (&merged.to, &merged.from)
        }
    };
    let mut route = Vec::new();
    if matches!(start, ArrowEnd::Node(_)) {
        route.push(layout.position_of_transition(transition)?.to_bevy());
    }
    route.extend(points);
    if let (ArrowEnd::Node(_), ArrowEnd::Group(group)) = (end, start)
        && let Some(ghost) = layout.group_ghost_position(place, group, side)
    {
        route.push(ghost.to_bevy());
    }
    Some(route)
}

/// Whether the arc between `place` and `transition` has an end hidden in a
/// closed group's box, and so is drawn as one of the box's arrows or, with
/// both ends in one box, not at all (DESIGN §3.13): a token crossing it
/// takes [`merged_route_in`] or [`merged_route_out`], and otherwise
/// [`route_in`] or [`route_out`]. The live tokens and the history's discs
/// both ask here.
pub(crate) fn through_box(layout: &Layout, place: PlaceId, transition: TransitionId) -> bool {
    layout.hidden_in(LayoutNode::Place(place)).is_some()
        || layout
            .hidden_in(LayoutNode::Transition(transition))
            .is_some()
}

/// The centre of the ghost of `place` that a token crossing the arc on
/// `side` between `place` and `transition` comes through: the place's
/// ghost beside the transition, or beside the box of the closed group
/// hiding the transition. `None` when the place has no such ghost, as for
/// a place drawn as itself.
pub(crate) fn ghost_beside(
    layout: &Layout,
    place: PlaceId,
    transition: TransitionId,
    side: GhostSide,
) -> Option<Vec2> {
    match layout.hidden_in(LayoutNode::Transition(transition)) {
        Some(group) => layout.group_ghost_position(place, group, side),
        None => layout.ghost_position(place, transition, side),
    }
    .map(ToBevy::to_bevy)
}

#[cfg(test)]
mod tests {
    use petritype::{ArcInfo, OutputCount};
    use petritype_layout::Ghosting;

    use super::*;
    use crate::mirror::LayoutRes;
    use crate::view::InputArc;

    /// `A -> T -> B`, and `T -> A` too, which the layout sets aside to
    /// break the cycle: a forward input arc, a forward output arc and a
    /// back-arc. With `ghosted`, `T` reads `Hub` too, ghosted.
    fn laid_out(ghosted: bool) -> (Layout, PlaceId, PlaceId, PlaceId, TransitionId) {
        let (a, b, hub, t) = (
            PlaceId::new(0),
            PlaceId::new(1),
            PlaceId::new(2),
            TransitionId::new(0),
        );
        let mut layout = if ghosted {
            Layout::default().with_ghosting(Ghosting::named(["Hub"]))
        } else {
            Layout::default()
        };
        let input = |place, name: &str| ArcInfo::Input {
            name: name.to_owned(),
            place,
            transition: t,
            kind: petritype::ArcKind {
                does: petritype::Does::Take,
                count: petritype::Count::One,
            },
            filter: None,
            reaches: Vec::new(),
            cancels_reserved: false,
        };
        let output = |place, name: &str| ArcInfo::Output {
            name: name.to_owned(),
            transition: t,
            place,
            count: OutputCount::ONE,
            passes_on: None,
        };
        layout.compute_named(
            [
                (a, "A".to_string()),
                (b, "B".to_string()),
                (hub, "Hub".to_string()),
            ],
            [(t, "T".to_string())],
            [input(a, "a"), output(b, "b"), output(a, "a")]
                .into_iter()
                .chain(ghosted.then(|| input(hub, "hub"))),
            &[],
        );
        (layout, a, b, hub, t)
    }

    /// The distance from `point` to the segment `a`-`b`.
    fn off_segment(point: Vec2, a: Vec2, b: Vec2) -> f32 {
        let along = (point - a).dot(b - a) / (b - a).length_squared();
        point.distance(a + (b - a) * along.clamp(0.0, 1.0))
    }

    #[test]
    fn a_forward_arc_is_straight_between_the_two_outlines() {
        let (layout, a, _, _, t) = laid_out(false);
        let (place, centre) = (
            layout.position_of_place(a).unwrap().to_bevy(),
            layout.position_of_transition(t).unwrap().to_bevy(),
        );
        let points = arc_arrow(&layout, a, t, GhostSide::Input, 0).unwrap();
        assert_eq!(
            points,
            [
                boundary(&layout, place, Shape::Circle(layout.place_radius), centre),
                boundary(&layout, centre, Shape::Box, place),
            ]
        );
        assert!((points[0].distance(place) - (layout.place_radius + 2.0)).abs() < 1e-3);
    }

    #[test]
    fn a_back_arc_bows_off_its_chord_by_the_bow() {
        let (layout, a, _, _, t) = laid_out(false);
        assert!(layout.is_back_arc(LayoutNode::Transition(t), LayoutNode::Place(a)));
        let points = arc_arrow(&layout, a, t, GhostSide::Output, 0).unwrap();
        assert_eq!(points.len(), CURVE_SEGMENTS + 1);
        let (start, end) = (points[0], points[CURVE_SEGMENTS]);
        let (from, to) = (
            layout.position_of_transition(t).unwrap(),
            layout.position_of_place(a).unwrap(),
        );
        let (bow, side) = (layout.bow(from, to), layout.bow_side().to_bevy());
        let (from, to) = (from.to_bevy(), to.to_bevy());
        // The curve's midpoint is half the control point's offset off the
        // chord, to the bow's side.
        let middle = points[CURVE_SEGMENTS / 2];
        let control = (from + to) / 2.0 + side * bow;
        let expected = 0.25 * start + 0.5 * control + 0.25 * end;
        assert!(middle.distance(expected) < 1e-3);
        assert!(off_segment(middle, start, end) > bow / 4.0);
        assert!((middle - (start + end) / 2.0).dot(side) > 0.0);
    }

    #[test]
    fn a_consumed_tokens_route_runs_from_its_slot_along_the_arrow_to_the_centre() {
        let (layout, a, _, _, t) = laid_out(false);
        let slot = layout.position_of_token(a, 3).unwrap().to_bevy();
        let arrow = arc_arrow(&layout, a, t, GhostSide::Input, 0).unwrap();
        let route = route_in(&layout, slot, a, t, 0).unwrap();
        assert_eq!(route.first(), Some(&slot));
        assert_eq!(
            route[1..route.len() - 1],
            arrow[..],
            "the arrow, start to tip"
        );
        assert_eq!(
            route.last(),
            layout
                .position_of_transition(t)
                .map(ToBevy::to_bevy)
                .as_ref()
        );
    }

    #[test]
    fn a_produced_tokens_route_is_the_reverse_ending_where_the_arrow_meets_the_place() {
        let (layout, a, b, _, t) = laid_out(false);
        let centre = layout.position_of_transition(t).unwrap().to_bevy();
        // Forward, `T -> B`.
        let arrow = arc_arrow(&layout, b, t, GhostSide::Output, 0).unwrap();
        let route = route_out(&layout, t, b, GhostSide::Output, 0).unwrap();
        assert_eq!(route[0], centre);
        assert_eq!(route[1..], arrow[..]);
        let place = layout.position_of_place(b).unwrap().to_bevy();
        assert!(
            (route.last().unwrap().distance(place) - (layout.place_radius + 2.0)).abs() < 1e-3,
            "it stops on the outline; the slot is added later"
        );
        // A token a failed firing gives back goes back along its input arc:
        // the consumed route turned round, slot aside.
        let slot = layout.position_of_token(a, 0).unwrap().to_bevy();
        let mut back = route_in(&layout, slot, a, t, 0).unwrap();
        back.reverse();
        assert_eq!(
            route_out(&layout, t, a, GhostSide::Input, 0).unwrap()[..],
            back[..back.len() - 1]
        );
        // And along the back-arc, `T -> A`, the curve.
        let curved = route_out(&layout, t, a, GhostSide::Output, 0).unwrap();
        assert_eq!(curved.len(), CURVE_SEGMENTS + 2);
        assert_eq!(
            curved[1..],
            arc_arrow(&layout, a, t, GhostSide::Output, 0).unwrap()[..]
        );
    }

    #[test]
    fn a_ghosted_arc_runs_from_the_ghost_to_the_transition() {
        let (layout, _, _, hub, t) = laid_out(true);
        let ghost = layout
            .ghost_position(hub, t, GhostSide::Input)
            .unwrap()
            .to_bevy();
        let centre = layout.position_of_transition(t).unwrap().to_bevy();
        let arrow = arc_arrow(&layout, hub, t, GhostSide::Input, 0).unwrap();
        assert_eq!(
            arrow,
            [
                boundary(&layout, ghost, Shape::Circle(layout.ghost_radius), centre),
                boundary(&layout, centre, Shape::Box, ghost),
            ]
        );
        let route = route_in(&layout, ghost, hub, t, 0).unwrap();
        assert_eq!(route, [ghost, arrow[0], arrow[1], centre]);
    }

    /// On the canvas's layout, in either direction, an arc to a ghost keeps
    /// a whole period of the longest line between the widest tail of two
    /// digits and its arrowhead: measured on the arrow from the ghost's
    /// circle to the transition's box, for a lone ghost and for each of
    /// three spread across their transition, whose arcs run aslant.
    #[test]
    fn an_arc_to_a_ghost_keeps_a_whole_period_of_its_line_between_tail_and_head() {
        use petritype::{Count, Lent, NetBuilder, TakeArc};
        use petritype_layout::Direction;

        use crate::arcs::{ArcShape, Head, Line, Tail, length};
        use crate::view::{ArcViewKind, InputDoes};

        // `One` takes from the hub `H`; `Three` from `H`, `H2` and `H3`.
        let mut b = NetBuilder::new();
        let (h, h2, h3) = (
            b.place::<u32>("H"),
            b.place::<u32>("H2"),
            b.place::<u32>("H3"),
        );
        let out = b.place::<u32>("Out");
        b.transition(
            "One",
            (TakeArc::new(h).named("h"),),
            (out.named("out").passing_on("h"),),
            |n: Lent<u32>| (n.pass_on(),),
        );
        b.transition(
            "Three",
            (
                TakeArc::new(h).named("h"),
                TakeArc::new(h2).named("h2"),
                TakeArc::new(h3).named("h3"),
            ),
            (out.named("out").passing_on("h"),),
            |n: Lent<u32>, _: Lent<u32>, _: Lent<u32>| (n.pass_on(),),
        );
        let net = b.build().expect("the net builds");
        // A read with a filter, the longest line, of two digits: a bare
        // number, the widest tail down the screen, and a least's box, the
        // widest across it.
        let read = |count| ArcViewKind::Input(InputArc::new(InputDoes::Read, count).with_filter());
        let widest = [read(Count::Number(99)), read(Count::All { at_least: 99 })];
        let longest: f32 = Line::DashDotted
            .pattern()
            .expect("broken")
            .iter()
            .flatten()
            .sum();
        for direction in [Direction::TopDown, Direction::LeftRight] {
            let mut layout = LayoutRes::default()
                .0
                .with_direction(direction)
                .with_ghosting(Ghosting::named(["H", "H2", "H3"]));
            layout.compute(&net);
            let ghosts: Vec<_> = layout.ghosts().collect();
            assert_eq!(ghosts.len(), 4, "{direction:?}");
            for (place, transition, side) in ghosts {
                let ghost = layout
                    .ghost_position(place, transition, side)
                    .unwrap()
                    .to_bevy();
                let centre = layout.position_of_transition(transition).unwrap().to_bevy();
                let points = [
                    boundary(&layout, ghost, Shape::Circle(layout.ghost_radius), centre),
                    boundary(&layout, centre, Shape::Box, ghost),
                ];
                assert_eq!(
                    arc_arrow(&layout, place, transition, side, 0).unwrap(),
                    points
                );
                for kind in widest {
                    assert_eq!(
                        (Line::of(kind), Head::of(kind)),
                        (Line::DashDotted, Head::Arrow)
                    );
                    assert!(matches!(
                        Tail::of(kind),
                        Some(Tail::Number(99) | Tail::Least(99))
                    ));
                    let shape = ArcShape::of(kind, &points).expect("drawn");
                    let line: f32 = shape.stretches.iter().map(|s| length(s)).sum();
                    assert!(
                        line >= longest - 1e-3,
                        "{direction:?} {kind:?}: {line} of line on an arrow {} long",
                        length(&points)
                    );
                }
            }
        }
    }

    /// `A -> Go -> B` and `B -> Back -> A`, with `Go` taking from a
    /// ghosted `Hub` too: `Back -> A` is the back-arc. One token in `B`,
    /// one in `Hub`.
    fn looped(gate: &crate::gate::Gate) -> petritype::Net {
        use petritype::{Lent, NetBuilder, TakeArc};
        let backing = gate.clone();
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let bb = b.place::<u32>("B");
        let hub = b.place::<u32>("Hub");
        b.seed(bb, [1]);
        b.seed(hub, [2]);
        b.transition(
            "Go",
            (TakeArc::new(a).named("n"), TakeArc::new(hub).named("hub")),
            (bb.named("bb").passing_on("n"),),
            |n: Lent<u32>, _: Lent<u32>| (n.pass_on(),),
        );
        b.transition(
            "Back",
            (TakeArc::new(bb).named("n"),),
            (a.named("a").passing_on("n"),),
            move |n: Lent<u32>| {
                backing.wait();
                (n.pass_on(),)
            },
        );
        b.build().expect("the net builds")
    }

    /// The mirror on [`looped`], headless, with the default pace and `Hub`
    /// ghosted, built, `Back`'s transition function waiting at `gate`.
    fn looped_app(gate: &crate::gate::Gate) -> App {
        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::Executor;
        use bevy::time::TimeUpdateStrategy;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(16),
            ))
            .add_plugins(MirrorPlugin)
            .insert_resource(LayoutRes(
                Layout::default().with_ghosting(Ghosting::named(["Hub"])),
            ))
            .insert_resource(NetRes(looped(gate)))
            .insert_resource(Executor::Blocking);
        app.update();
        app
    }

    #[test]
    fn the_renderer_draws_every_arc_through_the_points_the_tokens_move_along() {
        use crate::render::{ArrowNodes, drawn_arrow};
        use crate::view::{ArcView, ArcViewKind, GhostView, PlaceView, TransitionView};
        use bevy::ecs::system::RunSystemOnce;
        let mut app = looped_app(&crate::gate::Gate::opened());
        let checked = app
            .world_mut()
            .run_system_once(
                |layout: Res<LayoutRes>,
                 arcs: Query<&ArcView>,
                 nodes: ArrowNodes,
                 places: Query<&PlaceView>,
                 ghosts: Query<&GhostView>,
                 transitions: Query<&TransitionView>| {
                    let place_of = |entity| {
                        places
                            .get(entity)
                            .map(|view| view.id)
                            .or_else(|_| ghosts.get(entity).map(|ghost| ghost.place))
                            .expect("a place or a ghost")
                    };
                    let mut back = 0;
                    for arc in &arcs {
                        let (place, transition, side) = match arc.kind {
                            ArcViewKind::Input(_) => (
                                place_of(arc.from),
                                transitions.get(arc.to).unwrap().id,
                                GhostSide::Input,
                            ),
                            ArcViewKind::Output => (
                                place_of(arc.to),
                                transitions.get(arc.from).unwrap().id,
                                GhostSide::Output,
                            ),
                            ArcViewKind::Merged => panic!("this net has no groups"),
                        };
                        let drawn = drawn_arrow(&layout, arc, &nodes).expect("drawn");
                        assert_eq!(
                            drawn,
                            arc_arrow(&layout, place, transition, side, 0).unwrap(),
                            "{arc:?}: the same points, to the bit"
                        );
                        back += usize::from(arc.back);
                    }
                    (arcs.iter().count(), back)
                },
            )
            .unwrap();
        assert_eq!(checked, (5, 1), "every arc, the back-arc among them");
    }

    #[test]
    fn a_firing_moves_its_tokens_along_the_arrows_the_canvas_draws() {
        use crate::mirror::NetRes;
        use crate::run::Pace;
        use crate::view::{Departing, TokenView, ViewIndex};
        // Back waits at the gate, so that it stays in flight until the test
        // lands it.
        let gate = crate::gate::Gate::default();
        let mut app = looped_app(&gate);
        let (a, b, back) = (PlaceId::new(0), PlaceId::new(1), TransitionId::new(1));
        let layout = app.world().resource::<LayoutRes>().clone();
        let firing = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire(back)
            .expect("Back can fire")
            .expect("named");
        app.update();

        // In: from its slot in `B`, along the straight arrow, into `Back`.
        let mut departing = app.world_mut().query::<(Entity, &Departing, &Tween)>();
        let (disc, _, tween) = departing.single(app.world()).expect("one token departs");
        let slot = layout.position_of_token(b, 0).unwrap().to_bevy();
        let way_in = route_in(&layout, slot, b, back, 0).unwrap();
        let points: Vec<Vec2> = tween.points().collect();
        assert_eq!(points, way_in);
        assert_eq!(points.len(), 4, "slot, the arrow's two ends, the centre");
        assert_eq!(tween.duration, Pace::default().step_tween);

        // Out: passed on before it got there, the same disc goes the rest
        // of its way into `Back`, then from `Back`'s centre along the curve
        // of the back-arc to the token's slot in `A`, in one move at the
        // pace.
        gate.open();
        let landed = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .wait(&[firing])
            .unwrap();
        assert!(landed[0].landed());
        app.update();
        let token = app
            .world()
            .resource::<NetRes>()
            .0
            .tokens(a)
            .next()
            .expect("a token in A")
            .0;
        let entity = app.world().resource::<ViewIndex>().tokens[&token];
        assert_eq!(entity, disc, "the disc that went in");
        assert!(app.world().get::<Departing>(entity).is_none());
        assert_eq!(app.world().get::<TokenView>(entity).unwrap().place, a);
        let tween = app.world().get::<Tween>(entity).expect("on its way");
        let mut way_out = route_out(&layout, back, a, GhostSide::Output, 0).unwrap();
        way_out.push(layout.position_of_token(a, 0).unwrap().to_bevy());
        let points: Vec<Vec2> = tween.points().collect();
        // The rest of the way in: from where the disc is, the points of the
        // straight arrow it has yet to pass, then the centre the way out
        // starts from.
        let turn = points.len() - way_out.len();
        assert_eq!(
            points[1..=turn],
            way_in[way_in.len() - turn..],
            "the rest of the way in: {points:?}"
        );
        assert_ne!(points[0], slot, "from where the disc is");
        assert_eq!(points[turn..], way_out[..], "the whole way out");
        assert_eq!(
            tween.corners().len(),
            turn + CURVE_SEGMENTS + 1,
            "the whole curve"
        );
        assert_eq!(tween.duration, Pace::default().step_tween);
    }

    #[test]
    fn an_arc_the_layout_does_not_have_is_crossed_straight() {
        let (layout, _, _, _, t) = laid_out(false);
        let stranger = PlaceId::new(9);
        let centre = layout.position_of_transition(t).unwrap().to_bevy();
        assert_eq!(
            route_in(&layout, Vec2::ONE, stranger, t, 0).unwrap(),
            [Vec2::ONE, centre]
        );
        assert_eq!(
            route_out(&layout, t, stranger, GhostSide::Output, 0).unwrap(),
            [centre]
        );
        assert!(route_in(&layout, Vec2::ONE, stranger, TransitionId::new(9), 0).is_none());
    }

    #[test]
    fn an_arrow_on_a_port_ends_on_its_circle_and_a_token_goes_in_there() {
        // `levels`: `Enter` puts a hero from the door into level 1's lobby.
        let net = crate::levels_net::build_levels().expect("the levels build");
        let door = net.place_named("Door").expect("the door");
        let level_1 = net.place_named("Level 1").expect("level 1");
        let lobby = net
            .port_ref::<crate::levels_net::Hero>(level_1, "Lobby")
            .expect("its lobby");
        let enter = net.transition_named("Enter").expect("Enter");
        let mut layout = Layout::default();
        layout.compute(&net);
        let circle = layout
            .position_of_place(lobby.id())
            .expect("a circle")
            .to_bevy();
        assert_eq!(
            Shape::place(&layout, lobby.id()),
            Shape::Circle(layout.port_radius)
        );
        assert_eq!(
            Shape::place(&layout, door),
            Shape::Circle(layout.place_radius)
        );
        let arrow = arc_arrow(&layout, lobby.id(), enter, GhostSide::Output, 0).expect("an arrow");
        let tip = *arrow.last().expect("a tip");
        assert!(
            (tip.distance(circle) - (layout.port_radius + 2.0)).abs() < 1e-3,
            "the tip is on the port's circle, not a place's"
        );
        let route = route_out(&layout, enter, lobby.id(), GhostSide::Output, 0).expect("a route");
        assert_eq!(route.last().copied(), Some(tip));
        // A subnet place's own shape is its box.
        let drawn = layout.subnet_box(level_1).expect("a box");
        assert_eq!(
            Shape::place(&layout, level_1),
            Shape::Rect(drawn.size.to_bevy() / 2.0)
        );
    }

    #[test]
    fn a_closed_groups_arrow_ends_on_its_boxs_outline_and_a_token_crosses_it() {
        use petritype::{Lent, NetBuilder, TakeArc};
        // `Home -Leave-> On Road -Arrive-> Out`, the transitions and `On
        // Road` in `Road`, closed.
        let mut b = NetBuilder::new();
        let road = b.group("Road");
        let home = b.place::<u32>("Home");
        let on_road = b.place::<u32>("On Road");
        let out = b.place::<u32>("Out");
        b.in_group(road, on_road);
        let leave = b
            .transition(
                "Leave",
                (TakeArc::new(home).named("n"),),
                (on_road.named("on_road").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .group(road)
            .id();
        let arrive = b
            .transition(
                "Arrive",
                (TakeArc::new(on_road).named("n"),),
                (out.named("out").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .group(road)
            .id();
        let net = b.build().expect("the trip builds");
        let mut layout = Layout::default().with_closed(["Road"]);
        layout.compute(&net);
        let drawn = layout.group_box("Road").expect("a box");
        let (centre, half) = (drawn.centre.to_bevy(), drawn.size.to_bevy() / 2.0);
        let at = |place: PlaceId| layout.position_of_place(place).unwrap().to_bevy();
        let (home, on_road, out) = (home.id(), on_road.id(), out.id());

        // Into the box: from `Home`'s outline to the box's.
        let into = layout
            .merged_arrow_for(LayoutNode::Place(home), LayoutNode::Transition(leave))
            .expect("an arrow");
        let points = merged_arrow(&layout, into).expect("drawn");
        assert_eq!(
            points,
            arrow(
                &layout,
                (at(home), Shape::place(&layout, home)),
                (centre, Shape::Rect(half)),
                false,
                Fan::LONE
            )
        );
        assert_eq!(
            points.last().copied(),
            Some(boundary(&layout, centre, Shape::Rect(half), at(home))),
            "the tip on the box's outline"
        );
        // A token taken: from its slot along the arrow to the box's edge,
        // where it vanishes.
        let slot = layout.position_of_token(home, 0).unwrap().to_bevy();
        assert_eq!(
            merged_route_in(&layout, Some(slot), home, leave).unwrap(),
            [slot, points[0], points[1]]
        );
        // One a failed firing gives back: out of the box along the same
        // arrow, the other way.
        let mut back = points.clone();
        back.reverse();
        assert_eq!(
            merged_route_out(&layout, leave, home, GhostSide::Input).unwrap(),
            back
        );

        // Out of the box: from its edge to `Out`'s outline, the slot the
        // caller's to add.
        let outward = layout
            .merged_arrow_for(LayoutNode::Transition(arrive), LayoutNode::Place(out))
            .expect("an arrow");
        let route = merged_route_out(&layout, arrive, out, GhostSide::Output).unwrap();
        assert_eq!(route, merged_arrow(&layout, outward).unwrap());
        assert_eq!(
            route[0],
            boundary(&layout, centre, Shape::Rect(half), at(out))
        );

        // Inside the box: no arrow, and nothing travels.
        assert!(merged_route_in(&layout, None, on_road, arrive).is_none());
        assert!(merged_route_out(&layout, leave, on_road, GhostSide::Output).is_none());
        // An arc drawn as itself has no merged route.
        let mut open = Layout::default();
        open.compute(&net);
        assert!(merged_route_in(&open, Some(slot), home, leave).is_none());
    }

    // ----- several arcs between two nodes
    // --------------------------------------

    /// Oxygen radicals: `Bond` takes two at once from `Radicals`, each
    /// through a take arc of its own, and makes a molecule in `Molecules`;
    /// `Ozone` takes three. Four radicals to start with.
    fn oxygen() -> petritype::Net {
        oxygen_gated(&crate::gate::Gate::opened())
    }

    /// [`oxygen`], `Bond`'s transition function waiting at `gate`.
    fn oxygen_gated(gate: &crate::gate::Gate) -> petritype::Net {
        use petritype::{Lent, NetBuilder, TakeArc};
        let bonding = gate.clone();
        let mut b = NetBuilder::new();
        let radicals = b.place::<String>("Radicals");
        let molecules = b.place::<String>("Molecules");
        b.seed(radicals, ["O1", "O2", "O3", "O4"].map(String::from));
        b.transition(
            "Bond",
            (
                TakeArc::new(radicals).named("a"),
                TakeArc::new(radicals).named("b"),
            ),
            (molecules.named("molecules"),),
            move |a: Lent<String>, b: Lent<String>| {
                bonding.wait();
                (format!("{a}{b}"),)
            },
        );
        b.transition(
            "Ozone",
            (
                TakeArc::new(radicals).named("a"),
                TakeArc::new(radicals).named("b"),
                TakeArc::new(radicals).named("c"),
            ),
            (molecules.named("molecules"),),
            |a: Lent<String>, b: Lent<String>, c: Lent<String>| (format!("{a}{b}{c}"),),
        );
        b.build().expect("the net builds")
    }

    const RADICALS: PlaceId = PlaceId::new(0);
    const MOLECULES: PlaceId = PlaceId::new(1);
    const BOND: TransitionId = TransitionId::new(0);

    /// A ballroom: `Pair` takes a lady through a keyed take arc and anyone
    /// through a plain one from `Dancers`, which keys each dancer by
    /// `role`, and puts the couple in `Couples`. With `grouped`, `Pair` and
    /// `Couples` are the group `Floor`.
    fn ballroom(grouped: bool) -> petritype::Net {
        use petritype::{Filter, Lent, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let dancers = b.place::<(String, String)>("Dancers");
        let couples = b.place::<String>("Couples");
        b.key(dancers, "role", |(_, role): &(String, String)| role.clone());
        b.seed(
            dancers,
            [("Ann", "lady"), ("Bob", "gentleman")].map(|(n, r)| (n.to_string(), r.to_string())),
        );
        let floor = grouped.then(|| b.group("Floor"));
        if let Some(floor) = floor {
            b.in_group(floor, couples);
        }
        let mut pair = b.transition(
            "Pair",
            (
                TakeArc::new(dancers)
                    .filter(Filter::equal("role", "lady"))
                    .named("lady"),
                TakeArc::new(dancers).named("other"),
            ),
            (couples.named("couples"),),
            |lady: Lent<(String, String)>, other: Lent<(String, String)>| {
                (format!("{} and {}", lady.0, other.0),)
            },
        );
        if let Some(floor) = floor {
            pair.group(floor);
        }
        b.build().expect("the ballroom builds")
    }

    /// `point` reflected in the line through `a` and `b`.
    fn reflected(point: Vec2, a: Vec2, b: Vec2) -> Vec2 {
        let along = (b - a).normalize();
        let v = point - a;
        a + 2.0 * v.dot(along) * along - v
    }

    /// `oxygen` with only the transition `kept`, so that it sits right
    /// under the radicals and the chord between them is upright.
    fn oxygen_with(kept: &str) -> petritype::Net {
        use petritype::{Lent, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let radicals = b.place::<String>("Radicals");
        let molecules = b.place::<String>("Molecules");
        if kept == "Bond" {
            b.transition(
                "Bond",
                (
                    TakeArc::new(radicals).named("a"),
                    TakeArc::new(radicals).named("b"),
                ),
                (molecules.named("molecules"),),
                |a: Lent<String>, b: Lent<String>| (format!("{a}{b}"),),
            );
        } else {
            b.transition(
                "Ozone",
                (
                    TakeArc::new(radicals).named("a"),
                    TakeArc::new(radicals).named("b"),
                    TakeArc::new(radicals).named("c"),
                ),
                (molecules.named("molecules"),),
                |a: Lent<String>, b: Lent<String>, c: Lent<String>| (format!("{a}{b}{c}"),),
            );
        }
        b.build().expect("the net builds")
    }

    /// Two take arcs of one transition on one place are two arrows: each
    /// a curve through its own control point, distinct, the mirror images
    /// of each other in the chord between the two nodes; of three, the
    /// middle one is the chord itself, straight, and the other two mirror
    /// each other. The output arc, alone, stays the straight line it was.
    /// The chord here is upright, so the transition's box is as symmetric
    /// about it as the place's circle, and the arrows' ends mirror too.
    #[test]
    fn several_take_arcs_on_one_place_are_arrows_of_their_own_fanned_about_the_chord() {
        let t = TransitionId::new(0);
        let laid_out = |kept| {
            let mut layout = Layout::default();
            layout.compute(&oxygen_with(kept));
            layout
        };
        let chord = |layout: &Layout| {
            let (a, b) = (
                layout.position_of_place(RADICALS).unwrap().to_bevy(),
                layout.position_of_transition(t).unwrap().to_bevy(),
            );
            assert!((a.x - b.x).abs() < 1e-3, "upright: {a} {b}");
            (a, b)
        };
        let arrows = |layout: &Layout, count| -> Vec<Vec<Vec2>> {
            (0..count)
                .map(|nth| arc_arrow(layout, RADICALS, t, GhostSide::Input, nth).unwrap())
                .collect()
        };
        let (radicals, transition) = (LayoutNode::Place(RADICALS), LayoutNode::Transition(t));

        let layout = laid_out("Bond");
        assert_eq!(layout.arcs_between(radicals, transition), 2);
        let bond = arrows(&layout, 2);
        let (a, b) = chord(&layout);
        for arrow in &bond {
            assert_eq!(arrow.len(), CURVE_SEGMENTS + 1, "a curve");
            assert!(
                off_segment(arrow[CURVE_SEGMENTS / 2], a, b) > 5.0,
                "off the chord"
            );
        }
        assert_ne!(bond[0], bond[1]);
        for (p, q) in bond[0].iter().zip(&bond[1]) {
            assert!(reflected(*p, a, b).distance(*q) < 1e-2, "{p} mirrors {q}");
        }
        // The lone output arc is straight, and an `nth` past the arcs
        // there are is the last of them.
        assert_eq!(
            layout.arcs_between(transition, LayoutNode::Place(MOLECULES)),
            1
        );
        let out = arc_arrow(&layout, MOLECULES, t, GhostSide::Output, 0).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            arc_arrow(&layout, RADICALS, t, GhostSide::Input, 5).unwrap(),
            bond[1]
        );

        let layout = laid_out("Ozone");
        assert_eq!(layout.arcs_between(radicals, transition), 3);
        let ozone = arrows(&layout, 3);
        let (a, b) = chord(&layout);
        assert_eq!(
            ozone[1],
            [
                boundary(&layout, a, Shape::Circle(layout.place_radius), b),
                boundary(&layout, b, Shape::Box, a),
            ],
            "the middle one of three is the chord"
        );
        for (p, q) in ozone[0].iter().zip(&ozone[2]) {
            assert!(reflected(*p, a, b).distance(*q) < 1e-2, "{p} mirrors {q}");
        }
    }

    /// The mirror and its index on `net`, headless, the default pace.
    fn app_on(net: petritype::Net) -> App {
        use crate::mirror::{MirrorPlugin, NetRes};
        use crate::run::Executor;
        use bevy::time::TimeUpdateStrategy;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(16),
            ))
            .add_plugins(MirrorPlugin)
            .insert_resource(NetRes(net))
            .insert_resource(Executor::Blocking);
        app.update();
        app
    }

    /// Every arc the view spawned, as `(kind, fan, points drawn)`, and
    /// whether each is drawn through the points its tokens travel, the
    /// arrow of the arc it is among those joining its two nodes.
    fn drawn_arcs(app: &mut App) -> Vec<(crate::ArcViewKind, Fan, Vec<Vec2>)> {
        use crate::render::{ArrowNodes, drawn_arrow};
        use crate::view::{ArcView, ArcViewKind, PlaceView, TransitionView};
        use bevy::ecs::system::RunSystemOnce;
        app.world_mut()
            .run_system_once(
                |layout: Res<LayoutRes>,
                 arcs: Query<&ArcView>,
                 nodes: ArrowNodes,
                 places: Query<&PlaceView>,
                 transitions: Query<&TransitionView>| {
                    let mut drawn = Vec::new();
                    for arc in &arcs {
                        let points = drawn_arrow(&layout, arc, &nodes).expect("drawn");
                        let ends = match arc.kind {
                            ArcViewKind::Input(_) => places
                                .get(arc.from)
                                .ok()
                                .zip(transitions.get(arc.to).ok())
                                .map(|(p, t)| (p.id, t.id, GhostSide::Input)),
                            ArcViewKind::Output => places
                                .get(arc.to)
                                .ok()
                                .zip(transitions.get(arc.from).ok())
                                .map(|(p, t)| (p.id, t.id, GhostSide::Output)),
                            ArcViewKind::Merged => None,
                        };
                        if let Some((place, transition, side)) = ends {
                            assert_eq!(
                                points,
                                arc_arrow(&layout, place, transition, side, arc.fan.nth).unwrap(),
                                "{arc:?}: drawn as its tokens travel"
                            );
                        }
                        drawn.push((arc.kind, arc.fan, points));
                    }
                    drawn
                },
            )
            .unwrap()
    }

    /// The canvas spawns one arc for each of the take arcs on one place,
    /// each knowing which of them it is, drawn through its own arrow's
    /// points, the points its tokens travel; a keyed take and a plain one
    /// keep their own kinds.
    #[test]
    fn each_of_the_arcs_on_one_place_is_spawned_and_drawn_as_its_own_arrow() {
        use crate::view::ArcViewKind;
        let mut app = app_on(oxygen());
        let mut fans: Vec<Fan> = drawn_arcs(&mut app)
            .into_iter()
            .filter(|(kind, ..)| matches!(kind, ArcViewKind::Input(_)))
            .map(|(_, fan, _)| fan)
            .collect();
        fans.sort_by_key(|fan| (fan.count, fan.nth));
        let fan = |nth, count| Fan { nth, count };
        assert_eq!(
            fans,
            [fan(0, 2), fan(1, 2), fan(0, 3), fan(1, 3), fan(2, 3)]
        );

        let mut app = app_on(ballroom(false));
        let mut inputs: Vec<(usize, ArcViewKind)> = drawn_arcs(&mut app)
            .into_iter()
            .filter(|(kind, ..)| matches!(kind, ArcViewKind::Input(_)))
            .map(|(kind, fan, _)| (fan.nth, kind))
            .collect();
        inputs.sort_by_key(|(nth, _)| *nth);
        assert_eq!(
            inputs,
            [
                (0, ArcViewKind::Input(InputArc::TAKE.with_filter())),
                (1, ArcViewKind::Input(InputArc::TAKE)),
            ],
            "the lady's arc dashed, the other plain"
        );
    }

    /// A closed group's arrow stands for every arc it hides, one arrow
    /// whatever their number: over a keyed take and a plain one on one
    /// place it is drawn plainly, as for arcs of more than one kind.
    #[test]
    fn a_closed_groups_arrow_over_two_kinds_of_take_on_one_place_is_drawn_plainly() {
        use crate::view::ArcViewKind;
        let mut app = app_on(ballroom(true));
        let arcs = drawn_arcs(&mut app);
        assert_eq!(arcs.len(), 1, "one arrow into the closed floor: {arcs:?}");
        assert_eq!(arcs[0].0, ArcViewKind::Merged);
        assert_eq!(arcs[0].1, Fan::LONE);
    }

    /// Each token a firing takes from a shared place travels the arrow of
    /// the arc its launch names: the front radical `Bond`'s first, the
    /// next its second, as the core hands them out.
    #[test]
    fn each_token_taken_from_a_shared_place_travels_its_own_arcs_arrow() {
        use crate::mirror::NetRes;
        use crate::view::{Departing, TokenView, ViewIndex};
        // Bond waits at the gate, so that its tokens are still on their way
        // in when they are read.
        let gate = crate::gate::Gate::default();
        let mut app = app_on(oxygen_gated(&gate));
        let layout = app.world().resource::<LayoutRes>().clone();
        let front: Vec<petritype::TokenId> = {
            let net = &app.world().resource::<NetRes>().0;
            net.tokens(RADICALS)
                .map(|(token, _)| token)
                .take(2)
                .collect()
        };
        let slots: Vec<Vec2> = front
            .iter()
            .map(|token| {
                let entity = app.world().resource::<ViewIndex>().tokens[token];
                let view = app.world().get::<TokenView>(entity).unwrap();
                assert_eq!(view.place, RADICALS);
                app.world()
                    .get::<Transform>(entity)
                    .unwrap()
                    .translation
                    .truncate()
            })
            .collect();
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire(BOND)
            .expect("Bond can fire")
            .expect("named");
        app.update();
        let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
        let routes: Vec<(petritype::TokenId, Vec<Vec2>)> = departing
            .iter(app.world())
            .map(|(departing, tween)| (departing.token, tween.points().collect()))
            .collect();
        assert_eq!(routes.len(), 2);
        for (nth, (token, slot)) in front.iter().zip(&slots).enumerate() {
            let (_, route) = routes
                .iter()
                .find(|(departed, _)| departed == token)
                .expect("the token departs");
            assert_eq!(
                *route,
                route_in(&layout, *slot, RADICALS, BOND, nth).unwrap(),
                "token {nth} along arc {nth}"
            );
        }
        assert_ne!(routes[0].1[1..], routes[1].1[1..], "two ways in");
        gate.open();
    }

    /// A pass between a hob and the dining room, as the kitchen's: `Plate
    /// Up` takes a dish from `Hob` and puts it into `Pass` with two sides,
    /// along `sides`, declared first, a list of new tokens, and `plated`,
    /// passing the dish on. `Taste` takes a check from `Checks` and two
    /// plates from `Pass`, by `first` and `second`, and passes both back
    /// along `second_back` and `first_back`, declared in that order. Both
    /// transition functions wait at `gate`.
    fn pass_gated(gate: &crate::gate::Gate) -> petritype::Net {
        use petritype::{Lent, NetBuilder, PassOn, TakeArc};
        let (plating, tasting) = (gate.clone(), gate.clone());
        let mut b = NetBuilder::new();
        let hob = b.place::<String>("Hob");
        let checks = b.place::<String>("Checks");
        let pass = b.place::<String>("Pass");
        b.seed(hob, ["soup".to_owned()]);
        b.seed(checks, ["table 4".to_owned()]);
        b.seed(pass, ["stew".to_owned(), "pie".to_owned()]);
        b.transition(
            "Plate Up",
            (TakeArc::new(hob).named("dish"),),
            (
                pass.named("sides").count(2),
                pass.named("plated").passing_on("dish"),
            ),
            move |dish: Lent<String>| -> (Vec<String>, PassOn<String>) {
                plating.wait();
                let sides = vec![
                    format!("bread for {}", *dish),
                    format!("salad for {}", *dish),
                ];
                (sides, dish.pass_on())
            },
        );
        b.transition(
            "Taste",
            (
                TakeArc::new(checks).named("check"),
                TakeArc::new(pass).named("first"),
                TakeArc::new(pass).named("second"),
            ),
            (
                pass.named("second_back").passing_on("second"),
                pass.named("first_back").passing_on("first"),
            ),
            move |_: Lent<String>,
                  first: Lent<String>,
                  second: Lent<String>|
                  -> (PassOn<String>, PassOn<String>) {
                tasting.wait();
                (second.pass_on(), first.pass_on())
            },
        );
        b.build().expect("the net builds")
    }

    const HOB: PlaceId = PlaceId::new(0);
    const PASS: PlaceId = PlaceId::new(2);
    const PLATE_UP: TransitionId = TransitionId::new(0);
    const TASTE: TransitionId = TransitionId::new(1);

    /// Each token that moves, with the points it moves through.
    type Paths = Vec<(petritype::TokenId, Vec<Vec2>)>;

    /// Whether `run` lies along `points`, one after the other, as given.
    fn runs_along(points: &[Vec2], run: &[Vec2]) -> bool {
        !run.is_empty() && points.windows(run.len()).any(|window| window == run)
    }

    /// Fires `transition` of the net in `app`, its transition function
    /// waiting at `gate`, and draws its launch: each token it took, with
    /// the points it travels in by. Then lets it through and draws its
    /// landing: each token there, with the points of the move it makes.
    fn fire_and_land(
        app: &mut App,
        gate: &crate::gate::Gate,
        transition: TransitionId,
    ) -> (Paths, Paths) {
        use crate::mirror::NetRes;
        use crate::view::{Departing, TokenView};
        let firing = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .fire(transition)
            .expect("it can fire")
            .expect("named");
        app.update();
        let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
        let went_in = departing
            .iter(app.world())
            .map(|(departing, tween)| (departing.token, tween.points().collect()))
            .collect();
        gate.open();
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .wait(&[firing])
            .expect("of this net");
        app.update();
        let mut moving = app.world_mut().query::<(&TokenView, &Tween)>();
        let came_out = moving
            .iter(app.world())
            .map(|(token, tween)| (token.id, tween.points().collect()))
            .collect();
        (went_in, came_out)
    }

    /// The points `token` moves through, of those drawn.
    fn path_of(paths: &Paths, token: petritype::TokenId) -> &[Vec2] {
        &paths
            .iter()
            .find(|(id, _)| *id == token)
            .unwrap_or_else(|| panic!("{token:?} moves"))
            .1
    }

    /// Two arcs in and two back between one place and one transition,
    /// `Taste`'s on `Pass`, are four arrows, each apart from the others:
    /// the two the layout set aside as back-arcs as well as the two drawn
    /// forward, each drawn as its tokens travel.
    #[test]
    fn two_arcs_in_and_two_back_between_one_place_and_one_transition_are_four_arrows() {
        let mut app = app_on(pass_gated(&crate::gate::Gate::opened()));
        let layout = app.world().resource::<LayoutRes>().clone();
        let (pass, taste) = (LayoutNode::Place(PASS), LayoutNode::Transition(TASTE));
        assert_ne!(
            layout.is_back_arc(pass, taste),
            layout.is_back_arc(taste, pass),
            "one way is a back-arc"
        );
        let arrows: Vec<Vec<Vec2>> = [GhostSide::Input, GhostSide::Output]
            .into_iter()
            .flat_map(|side| (0..2).map(move |nth| (side, nth)))
            .map(|(side, nth)| arc_arrow(&layout, PASS, TASTE, side, nth).unwrap())
            .collect();
        let drawn: Vec<Vec<Vec2>> = drawn_arcs(&mut app)
            .into_iter()
            .map(|(_, _, points)| points)
            .collect();
        for (k, arrow) in arrows.iter().enumerate() {
            assert!(drawn.contains(arrow), "arrow {k} is drawn");
            let middle = arrow[arrow.len() / 2];
            for other in &arrows[k + 1..] {
                let apart = middle.distance(other[other.len() / 2]);
                assert!(apart > layout.node_sep / 10.0, "arrow {k} apart: {apart}");
            }
        }
    }

    /// A token goes in by the arc that took it and comes back by the arc
    /// that passes it on, as the firing's events name them: of `Taste`'s
    /// two plates, the one `first` took goes in by the first arrow from
    /// `Pass` and back by the second into it, `first_back`, declared after
    /// `second_back`; the one `second` took the other way about.
    #[test]
    fn a_plate_tasted_goes_in_and_back_by_the_arcs_that_took_it_and_pass_it_on() {
        use crate::mirror::NetRes;
        let gate = crate::gate::Gate::default();
        let mut app = app_on(pass_gated(&gate));
        let layout = app.world().resource::<LayoutRes>().clone();
        let plates: Vec<petritype::TokenId> = {
            let net = &app.world().resource::<NetRes>().0;
            net.tokens(PASS).map(|(token, _)| token).collect()
        };
        let (went_in, came_out) = fire_and_land(&mut app, &gate, TASTE);
        let arrow = |side, nth| arc_arrow(&layout, PASS, TASTE, side, nth).unwrap();
        // The oldest plate is the first take's, the next the second's.
        for (plate, (into, back)) in plates.iter().zip([(0, 1), (1, 0)]) {
            let path = path_of(&went_in, *plate);
            assert!(
                runs_along(path, &arrow(GhostSide::Input, into)),
                "{plate:?} in"
            );
            assert!(!runs_along(path, &arrow(GhostSide::Input, 1 - into)));
            let path = path_of(&came_out, *plate);
            assert!(
                runs_along(path, &arrow(GhostSide::Output, back)),
                "{plate:?} back"
            );
            assert!(!runs_along(path, &arrow(GhostSide::Output, 1 - back)));
        }
    }

    /// An output arc that carries two tokens, `Plate Up`'s `sides`,
    /// declared before `plated` into the same place, sends both along its
    /// own arrow, and the dish passed on goes along `plated`'s.
    #[test]
    fn both_tokens_of_an_output_arc_that_carries_two_go_along_its_arrow() {
        use crate::mirror::NetRes;
        let gate = crate::gate::Gate::default();
        let mut app = app_on(pass_gated(&gate));
        let layout = app.world().resource::<LayoutRes>().clone();
        let dish = {
            let net = &app.world().resource::<NetRes>().0;
            net.tokens(HOB)
                .map(|(token, _)| token)
                .next()
                .expect("a dish")
        };
        let before: Vec<petritype::TokenId> = {
            let net = &app.world().resource::<NetRes>().0;
            net.tokens(PASS).map(|(token, _)| token).collect()
        };
        let (_, came_out) = fire_and_land(&mut app, &gate, PLATE_UP);
        let arrow = |nth| arc_arrow(&layout, PASS, PLATE_UP, GhostSide::Output, nth).unwrap();
        assert!(runs_along(path_of(&came_out, dish), &arrow(1)), "the dish");
        let sides: Vec<&(petritype::TokenId, Vec<Vec2>)> = came_out
            .iter()
            .filter(|(token, _)| *token != dish && !before.contains(token))
            .collect();
        assert_eq!(sides.len(), 2, "{came_out:?}");
        for (side, path) in sides {
            assert!(runs_along(path, &arrow(0)), "{side:?} along sides");
            assert!(!runs_along(path, &arrow(1)), "{side:?} not along plated");
        }
    }

    /// A fridge, as the kitchen's: `Sort` has three arcs on `Fridge`,
    /// declared as a survey of what is left, at least one, a reset of the
    /// spoiled food, which its key `fresh` says, and a take of one item,
    /// the snack; its transition function waits at `gate`. An old ham, milk
    /// and an old fish to start with.
    fn fridge_gated(gate: &crate::gate::Gate) -> petritype::Net {
        use petritype::{Filter, Lent, NetBuilder, ResetArc, SurveyArc, TakeArc};
        let sorting = gate.clone();
        let mut b = NetBuilder::new();
        let fridge = b.place::<String>("Fridge");
        let log = b.place::<String>("Log");
        b.key(fridge, "fresh", |item: &String| !item.starts_with("old "));
        b.seed(fridge, ["old ham", "milk", "old fish"].map(String::from));
        b.transition(
            "Sort",
            (
                SurveyArc::new(fridge).at_least(1).named("kept"),
                ResetArc::new(fridge)
                    .filter(Filter::equal("fresh", false))
                    .named("spoiled"),
                TakeArc::new(fridge).named("snack"),
            ),
            (log.named("sorted"),),
            move |kept: Vec<&String>, spoiled: Vec<Lent<String>>, snack: Lent<String>| {
                sorting.wait();
                (format!(
                    "ate {}, threw out {}, kept {}",
                    *snack,
                    spoiled.len(),
                    kept.len()
                ),)
            },
        );
        b.build().expect("the net builds")
    }

    /// Of `Sort`'s arcs on `Fridge`, the take of one, declared after an
    /// arc of all, chooses first and takes the old ham; then the reset
    /// takes the old fish. Each goes in along its own arc's arrow, the
    /// ham the third, the take's, and the fish the second, the reset's.
    #[test]
    fn the_take_declared_after_a_reset_on_one_place_sends_its_token_along_its_own_arrow() {
        use crate::mirror::NetRes;
        let (fridge, sort) = (PlaceId::new(0), TransitionId::new(0));
        let gate = crate::gate::Gate::default();
        let mut app = app_on(fridge_gated(&gate));
        let layout = app.world().resource::<LayoutRes>().clone();
        let items: Vec<petritype::TokenId> = {
            let net = &app.world().resource::<NetRes>().0;
            net.tokens(fridge).map(|(token, _)| token).collect()
        };
        let (ham, fish) = (items[0], items[2]);
        let (went_in, _) = fire_and_land(&mut app, &gate, sort);
        assert_eq!(went_in.len(), 2, "the ham and the fish: {went_in:?}");
        let arrow = |nth| arc_arrow(&layout, fridge, sort, GhostSide::Input, nth).unwrap();
        assert!(runs_along(path_of(&went_in, ham), &arrow(2)), "the snack's");
        assert!(!runs_along(path_of(&went_in, ham), &arrow(1)));
        assert!(
            runs_along(path_of(&went_in, fish), &arrow(1)),
            "the reset's"
        );
    }

    /// Over a connection, a topology with two entries that share their
    /// endpoints, as a runner writes two take arcs on one place, is two
    /// arrows; and a `launched` naming two tokens of that place sends the
    /// first along the first arc and the second along the second, as
    /// protocol §5.1 promises.
    #[test]
    fn over_a_connection_two_entries_on_one_place_are_two_arrows_and_each_token_takes_its_own() {
        use crate::mirror::MirrorPlugin;
        use crate::remote::testing::{live_on, no_progress, transition};
        use crate::view::{Departing, ViewIndex};
        use petritype::TokenId;
        use serde_json::json;

        let take = |name: &str| {
            json!({"name": name, "place": "Radicals", "transition": "Bond", "direction": "in",
                   "does": "take"})
        };
        let (remote, handle) = live_on(json!({
            "protocol_version": 4, "runtime": "python", "net": "oxygen", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [{"name": "Radicals", "serializable": false, "type_name": "str"},
                           {"name": "Molecules", "serializable": false, "type_name": "str"}],
                "tie_break": "first_declared",
                "transitions": [transition("Bond")],
                "arcs": [take("a"), take("b"),
                          {"name": "molecules", "place": "Molecules", "transition": "Bond",
                           "direction": "out", "count": 1}],
            },
            "marking": {"places": {
                "Radicals": {"count": 2, "tokens": [{"id": "1", "label": "'O1'"},
                                                    {"id": "2", "label": "'O2'"}]},
            }},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(MirrorPlugin)
            .insert_resource(remote);
        app.update();
        app.update();
        let mut fans: Vec<Fan> = drawn_arcs(&mut app)
            .into_iter()
            .map(|(_, fan, _)| fan)
            .collect();
        fans.sort_by_key(|fan| (fan.count, fan.nth));
        assert_eq!(
            fans,
            [
                Fan::LONE,
                Fan { nth: 0, count: 2 },
                Fan { nth: 1, count: 2 }
            ]
        );

        let layout = app.world().resource::<LayoutRes>().clone();
        let slot = |app: &App, id: u64| {
            let entity = app.world().resource::<ViewIndex>().tokens[&TokenId::new(id)];
            app.world()
                .get::<Transform>(entity)
                .unwrap()
                .translation
                .truncate()
        };
        let slots = [slot(&app, 1), slot(&app, 2)];
        handle.push(
            json!({"method": "launched", "params": {
                "firing": 1, "transition": "Bond",
                "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "a", "place": "Radicals", "id": "1", "does": "take"},
                           {"arc": "b", "place": "Radicals", "id": "2", "does": "take"}],
                "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        app.update();
        let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
        let routes: Vec<(TokenId, Vec<Vec2>)> = departing
            .iter(app.world())
            .map(|(departing, tween)| (departing.token, tween.points().collect()))
            .collect();
        assert_eq!(routes.len(), 2);
        for (nth, id) in [1, 2].into_iter().enumerate() {
            let (_, route) = routes
                .iter()
                .find(|(token, _)| *token == TokenId::new(id))
                .expect("it departs");
            assert_eq!(
                *route,
                route_in(&layout, slots[nth], RADICALS, BOND, nth).unwrap(),
                "token {id} along arc {nth}"
            );
        }
    }

    /// Over a connection, a topology whose entries between one place and
    /// one transition are an older runner's snapshot first, a `does` this
    /// version does not know, and then two takes is three arrows; a
    /// `launched` naming two tokens of that place sends them by the takes'
    /// arrows, the second and the third, not by the unknown one, since a
    /// firing names its tokens in the order of its consuming entries
    /// (protocol §5.1); and a `failed` that puts them back while they are
    /// still on their way in lets them go on in, and brings them back the
    /// same way once they are in.
    #[test]
    fn a_consumed_token_goes_by_its_consuming_entry_wherever_the_others_stand() {
        use crate::mirror::MirrorPlugin;
        use crate::remote::testing::{live_on, no_progress, transition};
        use crate::view::{Departing, ViewIndex};
        use bevy::time::TimeUpdateStrategy;
        use petritype::TokenId;
        use serde_json::json;
        use std::time::Duration;

        let entry = |name: &str, does: &str| {
            json!({"name": name, "place": "Radicals", "transition": "Bond", "direction": "in",
                   "does": does})
        };
        let (remote, handle) = live_on(json!({
            "protocol_version": 4, "runtime": "python", "net": "oxygen", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [{"name": "Radicals", "serializable": false, "type_name": "str"},
                           {"name": "Molecules", "serializable": false, "type_name": "str"}],
                "tie_break": "first_declared",
                "transitions": [transition("Bond")],
                "arcs": [entry("seen", "snapshot"), entry("a", "take"), entry("b", "take"),
                          {"name": "molecules", "place": "Molecules", "transition": "Bond",
                           "direction": "out", "count": 1}],
            },
            "marking": {"places": {
                "Radicals": {"count": 3, "tokens": [{"id": "1", "label": "'O1'"},
                                                    {"id": "2", "label": "'O2'"},
                                                    {"id": "3", "label": "'O3'"}]},
            }},
            "transitions": {}, "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        }));
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                16,
            )))
            .add_plugins(MirrorPlugin)
            .insert_resource(remote);
        app.update();
        app.update();
        let mut inputs: Vec<(usize, crate::ArcViewKind)> = drawn_arcs(&mut app)
            .into_iter()
            .filter(|(kind, ..)| matches!(kind, crate::ArcViewKind::Input(_)))
            .map(|(kind, fan, _)| (fan.nth, kind))
            .collect();
        inputs.sort_by_key(|(nth, _)| *nth);
        assert_eq!(
            inputs,
            [
                (
                    0,
                    crate::ArcViewKind::Input(InputArc::new(
                        crate::view::InputDoes::Unknown,
                        petritype::Count::One,
                    )),
                ),
                (1, crate::ArcViewKind::Input(InputArc::TAKE)),
                (2, crate::ArcViewKind::Input(InputArc::TAKE)),
            ],
            "every entry its own arrow"
        );

        let layout = app.world().resource::<LayoutRes>().clone();
        let slot = |app: &App, id: u64| {
            let entity = app.world().resource::<ViewIndex>().tokens[&TokenId::new(id)];
            app.world()
                .get::<Transform>(entity)
                .unwrap()
                .translation
                .truncate()
        };
        let slots = [slot(&app, 1), slot(&app, 2)];
        handle.push(
            json!({"method": "launched", "params": {
                "firing": 1, "transition": "Bond",
                "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "a", "place": "Radicals", "id": "1", "does": "take"},
                           {"arc": "b", "place": "Radicals", "id": "2", "does": "take"}],
                "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        app.update();
        let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
        let routes: Vec<(TokenId, Vec<Vec2>)> = departing
            .iter(app.world())
            .map(|(departing, tween)| (departing.token, tween.points().collect()))
            .collect();
        assert_eq!(routes.len(), 2);
        for (k, id) in [1, 2].into_iter().enumerate() {
            let (_, route) = routes
                .iter()
                .find(|(token, _)| *token == TokenId::new(id))
                .expect("it departs");
            assert_eq!(
                *route,
                route_in(&layout, slots[k], RADICALS, BOND, k + 1).unwrap(),
                "token {id} along arc {}, the {}th take",
                k + 1,
                k + 1
            );
        }

        handle.push(
            json!({"method": "failed", "params": {
                "firing": 1, "transition": "Bond", "kind": "transition_function", "error": "boom",
                "put_back": [{"arc": "a", "place": "Radicals", "id": "1"},
                             {"arc": "b", "place": "Radicals", "id": "2"}],
                "marking_stamp": 5, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        app.update();
        app.update();
        // In, then back: each disc goes on along its way in to `Bond`, and
        // its token waits there to come back along its own arc to its slot
        // until the disc is in.
        let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
        let going_in: Vec<(TokenId, Vec<Vec2>, Duration)> = departing
            .iter(app.world())
            .map(|(departing, tween)| {
                (departing.token, tween.points().collect(), tween.time_left())
            })
            .collect();
        assert_eq!(going_in.len(), 2, "both still on their way in");
        for (k, id) in [1, 2].into_iter().enumerate() {
            let (_, way_in, left) = going_in
                .iter()
                .find(|(token, ..)| *token == TokenId::new(id))
                .expect("on its way in");
            assert_eq!(
                *way_in,
                route_in(&layout, slots[k], RADICALS, BOND, k + 1).unwrap(),
                "token {id} goes on in along arc {}",
                k + 1
            );
            let entity = app.world().resource::<ViewIndex>().tokens[&TokenId::new(id)];
            let tween = app.world().get::<Tween>(entity).expect("its way back");
            assert!(tween.is_waiting(), "token {id} waits at Bond");
            assert_eq!(
                tween.delay - tween.elapsed,
                *left,
                "token {id} comes back out as its disc gets in"
            );
            let points: Vec<Vec2> = tween.points().collect();
            let back = route_out(&layout, BOND, RADICALS, GhostSide::Input, k + 1).unwrap();
            assert_eq!(
                points[..points.len() - 1],
                back[..],
                "token {id} back along arc {}",
                k + 1
            );
            assert_eq!(points.last(), Some(&slots[k]), "token {id} to its slot");
        }
    }

    mod prop_tests {
        use petritype_layout::Direction;
        use proptest::prelude::*;

        use super::*;

        fn coord() -> impl Strategy<Value = f32> {
            -1000.0f32..1000.0f32
        }

        fn point() -> impl Strategy<Value = Vec2> {
            (coord(), coord()).prop_map(|(x, y)| Vec2::new(x, y))
        }

        fn shape() -> impl Strategy<Value = Shape> {
            prop_oneof![
                (0.0f32..80.0f32).prop_map(Shape::Circle),
                Just(Shape::Box),
                (0.0f32..80.0f32, 0.0f32..80.0f32).prop_map(|(w, h)| Shape::Rect(Vec2::new(w, h))),
            ]
        }

        fn direction() -> impl Strategy<Value = Direction> {
            prop_oneof![Just(Direction::TopDown), Just(Direction::LeftRight)]
        }

        proptest! {
            #![proptest_config(crate::prop::config(256))]

            #[test]
            fn boundary_stays_finite_clears_outline_and_points_toward_target(
                centre in point(),
                toward in point(),
                s in shape(),
                dir in direction(),
            ) {
                let layout = Layout::default().with_direction(dir);
                let edge = boundary(&layout, centre, s, toward);
                prop_assert!(edge.is_finite());
                prop_assert_eq!(boundary(&layout, centre, s, centre), centre);

                if centre.distance(toward) > 1e-3 {
                    let expected_dir = (toward - centre).normalize();
                    let offset = edge - centre;
                    let dist = offset.length();
                    prop_assert!(dist >= OUTLINE_CLEARANCE - 1e-3);
                    prop_assert!(offset.normalize().dot(expected_dir) > 0.999);

                    match s {
                        Shape::Circle(r) => {
                            prop_assert!((dist - (r + OUTLINE_CLEARANCE)).abs() <= 1e-2);
                        }
                        Shape::Box | Shape::Rect(_) => {
                            let half = match s {
                                Shape::Rect(h) => h,
                                _ => layout.transition_size.to_bevy() / 2.0,
                            };
                            let on_box = (offset - expected_dir * OUTLINE_CLEARANCE).abs();
                            prop_assert!(on_box.x <= half.x + 1e-2 && on_box.y <= half.y + 1e-2);
                            let hits_edge =
                                (on_box.x - half.x).abs() <= 1e-2 || (on_box.y - half.y).abs() <= 1e-2;
                            prop_assert!(hits_edge);
                        }
                    }
                }

                // Negative or non-finite shape sizes never panic or produce NaN.
                let neg_circle = boundary(&layout, centre, Shape::Circle(-50.0), toward);
                let nan_circle = boundary(&layout, centre, Shape::Circle(f32::NAN), toward);
                let bad_rect =
                    boundary(&layout, centre, Shape::Rect(Vec2::new(-10.0, f32::NAN)), toward);
                prop_assert!(neg_circle.is_finite());
                prop_assert!(nan_circle.is_finite());
                prop_assert!(bad_rect.is_finite());
            }

            #[test]
            fn arrow_point_count_endpoints_finiteness_and_bow_side(
                from in point(),
                to in point(),
                from_shape in shape(),
                to_shape in shape(),
                back in any::<bool>(),
                count in 1usize..=6,
                nth_raw in 0usize..6,
                dir in direction(),
            ) {
                let layout = Layout::default().with_direction(dir);
                let fan = Fan {
                    nth: nth_raw % count,
                    count,
                };
                let pts = arrow(&layout, (from, from_shape), (to, to_shape), back, fan);
                prop_assert!(pts.iter().all(|p| p.is_finite()));

                let (a, b) = (from.to_array().into(), to.to_array().into());
                let mid = (from + to) / 2.0;
                let control = if back {
                    let bow = layout.bow(a, b) + fan.nth as f32 * 0.25 * layout.node_sep;
                    mid + layout.bow_side().to_bevy() * bow
                } else {
                    layout.fan(a, b, fan.nth, fan.count).to_bevy()
                };
                let straight = !back && control.distance(mid) < 1e-3;
                if straight {
                    prop_assert_eq!(pts.len(), 2);
                    prop_assert_eq!(pts[0], boundary(&layout, from, from_shape, to));
                    prop_assert_eq!(pts[1], boundary(&layout, to, to_shape, from));
                } else {
                    prop_assert_eq!(pts.len(), CURVE_SEGMENTS + 1);
                    let expected_start = boundary(&layout, from, from_shape, control);
                    let expected_end = boundary(&layout, to, to_shape, control);
                    prop_assert!(pts[0].distance(expected_start) <= 1e-3);
                    prop_assert_eq!(pts[CURVE_SEGMENTS], expected_end);
                }

                if back {
                    let bow_side = layout.bow_side().to_bevy();
                    let middle = pts[CURVE_SEGMENTS / 2];
                    let chord_mid = (pts[0] + pts[CURVE_SEGMENTS]) / 2.0;
                    prop_assert!((middle - chord_mid).dot(bow_side) > 0.0);
                }

                let lone_forward = arrow(&layout, (from, from_shape), (to, to_shape), false, Fan::LONE);
                let lone_back = arrow(&layout, (from, from_shape), (to, to_shape), true, Fan::LONE);
                prop_assert_eq!(lone_forward.len(), 2);
                prop_assert_eq!(lone_back.len(), CURVE_SEGMENTS + 1);

                // Degenerate `from == to` always produces finite points with expected count.
                let same = arrow(&layout, (from, from_shape), (from, to_shape), back, fan);
                prop_assert!(same.iter().all(|p| p.is_finite()));
                let expected_same_len = if back { CURVE_SEGMENTS + 1 } else { 2 };
                prop_assert_eq!(same.len(), expected_same_len);

                // Distinct endpoints with fan count >= 2 bow outer curves to opposite sides.
                if count >= 2 && from.distance(to) > 1.0 {
                    let small = Shape::Circle(10.0);
                    let first_fan = Fan { nth: 0, count };
                    let last_fan = Fan {
                        nth: count - 1,
                        count,
                    };
                    let c0 = arrow(&layout, (from, small), (to, small), false, first_fan);
                    let c1 = arrow(&layout, (from, small), (to, small), false, last_fan);
                    prop_assert_eq!(c0.len(), CURVE_SEGMENTS + 1);
                    prop_assert_eq!(c1.len(), CURVE_SEGMENTS + 1);
                    let chord = to - from;
                    let left = Vec2::new(-chord.y, chord.x) / chord.length();
                    let off0 = (c0[CURVE_SEGMENTS / 2] - (c0[0] + c0[CURVE_SEGMENTS]) / 2.0).dot(left);
                    let off1 = (c1[CURVE_SEGMENTS / 2] - (c1[0] + c1[CURVE_SEGMENTS]) / 2.0).dot(left);
                    prop_assert!(off0 < 0.0 && off1 > 0.0);
                }
            }

            #[test]
            fn route_in_and_route_out_compose_align_with_boundaries_and_fit_tween(
                at in point(),
                dir in direction(),
                ghosted in any::<bool>(),
                nth in 0usize..4,
            ) {
                let (a, b, hub, t) = (
                    PlaceId::new(0),
                    PlaceId::new(1),
                    PlaceId::new(2),
                    TransitionId::new(0),
                );
                let mut layout = Layout::default().with_direction(dir);
                if ghosted {
                    layout = layout.with_ghosting(Ghosting::named(["Hub"]));
                }
                let input = |place, name: &str| ArcInfo::Input {
                    name: name.to_owned(),
                    place,
                    transition: t,
                    kind: petritype::ArcKind {
                        does: petritype::Does::Take,
                        count: petritype::Count::One,
                    },
                    filter: None,
                    reaches: Vec::new(),
                    cancels_reserved: false,
                };
                let output = |place, name: &str| ArcInfo::Output {
                    name: name.to_owned(),
                    transition: t,
                    place,
                    count: OutputCount::ONE,
                    passes_on: None,
                };
                layout.compute_named(
                    [
                        (a, "A".to_string()),
                        (b, "B".to_string()),
                        (hub, "Hub".to_string()),
                    ],
                    [(t, "T".to_string())],
                    [input(a, "a"), output(b, "b"), output(a, "a")]
                        .into_iter()
                        .chain(ghosted.then(|| input(hub, "hub"))),
                    &[],
                );

                let t_centre = layout.position_of_transition(t).unwrap().to_bevy();
                let a_pos = layout.position_of_place(a).unwrap().to_bevy();
                let b_pos = layout.position_of_place(b).unwrap().to_bevy();

                let rin = route_in(&layout, at, a, t, nth).unwrap();
                prop_assert!(rin.len() >= 2 && rin.len() <= Tween::MAX_POINTS);
                prop_assert!(rin.iter().all(|p| p.is_finite()));
                prop_assert_eq!(rin.first().copied(), Some(at));
                prop_assert_eq!(rin.last().copied(), Some(t_centre));
                let arr_in = arc_arrow(&layout, a, t, GhostSide::Input, nth).unwrap();
                prop_assert_eq!(&rin[1..rin.len() - 1], &arr_in[..]);
                let start_clearance =
                    (rin[1].distance(a_pos) - (layout.place_radius + OUTLINE_CLEARANCE)).abs();
                prop_assert!(start_clearance < 1e-2);

                // Failed-firing return route is the consumed route reversed without `at`.
                let rout_fail = route_out(&layout, t, a, GhostSide::Input, nth).unwrap();
                prop_assert!(rout_fail.len() <= Tween::MAX_POINTS);
                prop_assert!(rout_fail.iter().all(|p| p.is_finite()));
                let mut rev = rin.clone();
                rev.reverse();
                prop_assert_eq!(&rout_fail[..], &rev[..rev.len() - 1]);

                // Forward output and curved back-arc output both compose with `route_in` inside `Tween::MAX_POINTS`.
                for (place, place_pos) in [(b, b_pos), (a, a_pos)] {
                    let rout = route_out(&layout, t, place, GhostSide::Output, nth).unwrap();
                    prop_assert!(rout.len() >= 2 && rout.len() <= Tween::MAX_POINTS);
                    prop_assert!(rout.iter().all(|p| p.is_finite()));
                    prop_assert_eq!(rout.first().copied(), Some(t_centre));
                    let arr_out = arc_arrow(&layout, place, t, GhostSide::Output, nth).unwrap();
                    prop_assert_eq!(&rout[1..], &arr_out[..]);
                    let end_clearance = (rout.last().unwrap().distance(place_pos)
                        - (layout.place_radius + OUTLINE_CLEARANCE))
                        .abs();
                    prop_assert!(end_clearance < 1e-2);
                    prop_assert!(rin.len() + rout.len() - 1 <= Tween::MAX_POINTS);
                }

                if ghosted {
                    let ghost = layout.ghost_position(hub, t, GhostSide::Input).unwrap().to_bevy();
                    let gin = route_in(&layout, at, hub, t, nth).unwrap();
                    let gout = route_out(&layout, t, hub, GhostSide::Input, nth).unwrap();
                    prop_assert!(gin.len() <= Tween::MAX_POINTS);
                    prop_assert!(gout.len() <= Tween::MAX_POINTS);
                    prop_assert!(gin.iter().all(|p| p.is_finite()));
                    prop_assert!(gout.iter().all(|p| p.is_finite()));
                    prop_assert_eq!(gout.last().copied(), Some(ghost));
                }
            }
        }
    }
}
