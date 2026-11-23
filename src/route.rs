//! Where an edge's arrow runs, and the route a token takes along it.
//!
//! [`arrow`] is the one place the shape of an edge is worked out: straight
//! between the two nodes' outlines for a forward edge, a quadratic curve
//! bowing out to the side for a back-edge the layout set aside, and from a
//! ghost to its transition for a ghosted place. The renderer draws every
//! edge, the canvas's and the panes', through the points it returns, and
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
//! An edge with an end hidden in a closed group's box is drawn as one of
//! the box's arrows, which may stand for several edges ([`merged_arrow`],
//! DESIGN §3.13), and a token crossing it travels that arrow: one going
//! into the box vanishes at its edge, and one coming out starts there
//! ([`merged_route_in`], [`merged_route_out`]). Which way a token goes, and
//! whether through a ghost, is [`through_box`]'s and [`ghost_beside`]'s to
//! say, for the live tokens and the history's discs alike.

use bevy::prelude::*;
use petritype::{PlaceId, TransitionId};
use petritype_layout::{ArrowEnd, GhostSide, Layout, LayoutNode, MergedArrow};

use crate::convert::ToBevy;
use crate::view::Tween;

/// How many straight segments a curved back-edge is drawn with.
pub(crate) const CURVE_SEGMENTS: usize = 20;

// A route along a back-edge is its arrow and the two ends beyond it.
const _: () = assert!(CURVE_SEGMENTS + 3 <= Tween::MAX_POINTS);

/// The outline of a node, as far as an arrow is concerned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Shape {
    /// A place, a port's circle or a ghost, of this radius.
    Circle(f32),
    /// A transition.
    Box,
    /// A subnet place's box, of these half sizes (DESIGN §3.12). No edge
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
        radius
    } else {
        let half = match shape {
            Shape::Rect(half) => half,
            _ => layout.transition_size.to_bevy() / 2.0,
        };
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
        along_x.min(along_y)
    };
    centre + direction * (reach + 2.0)
}

/// The points the arrow of an edge from the node at `from` to the node at
/// `to` is drawn through, from its start on `from`'s outline to its tip on
/// `to`'s; the last segment is the one the arrowhead is drawn on.
///
/// A forward edge is two points. A back-edge bows out to the side the ranks
/// do not grow toward, as a quadratic curve through a control point off to
/// that side: [`CURVE_SEGMENTS`] samples of it and then its end, so
/// `CURVE_SEGMENTS + 1` points.
pub(crate) fn arrow(
    layout: &Layout,
    from: Vec2,
    from_shape: Shape,
    to: Vec2,
    to_shape: Shape,
    back: bool,
) -> Vec<Vec2> {
    if !back {
        return vec![
            boundary(layout, from, from_shape, to),
            boundary(layout, to, to_shape, from),
        ];
    }
    let bow = layout.bow(from.to_array().into(), to.to_array().into());
    let control = (from + to) / 2.0 + layout.bow_side().to_bevy() * bow;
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

/// The arrow of the edge joining `place` and `transition` on `side`, as the
/// renderer draws it: from the place to the transition for an input edge,
/// the other way for an output one; through the place's ghost beside the
/// transition when it has one there; curved when the layout set the edge
/// aside. `None` when the layout has placed neither the place nor a ghost
/// of it, or not the transition.
pub(crate) fn edge_arrow(
    layout: &Layout,
    place: PlaceId,
    transition: TransitionId,
    side: GhostSide,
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
            end,
            shape,
            centre,
            Shape::Box,
            layout.is_back_edge(place, transition),
        ),
        GhostSide::Output => arrow(
            layout,
            centre,
            Shape::Box,
            end,
            shape,
            layout.is_back_edge(transition, place),
        ),
    })
}

/// The route a token consumed from `place` takes into `transition`: from
/// `at`, where it is (its slot, or the ghost it leaves from), along the
/// input edge's arrow to the transition's centre. Straight from `at` to the
/// centre when the layout has no arrow for the edge, and `None` when it has
/// not placed the transition.
pub(crate) fn route_in(
    layout: &Layout,
    at: Vec2,
    place: PlaceId,
    transition: TransitionId,
) -> Option<Vec<Vec2>> {
    let centre = layout.position_of_transition(transition)?.to_bevy();
    let mut route = vec![at];
    route.extend(edge_arrow(layout, place, transition, GhostSide::Input).unwrap_or_default());
    route.push(centre);
    Some(route)
}

/// The route a token takes out of `transition` toward `place`, up to the
/// place: from the transition's centre along the arrow between them (the
/// output edge's for a token the transition produced, `side` being
/// [`GhostSide::Output`]; the input edge's backwards for one a failed
/// firing gave back, [`GhostSide::Input`]) to where it meets the place's
/// outline, or on to the centre of the place's ghost when the token comes
/// through one. The slot it then goes to is the caller's to add. `None`
/// when the layout has not placed the transition.
pub(crate) fn route_out(
    layout: &Layout,
    transition: TransitionId,
    place: PlaceId,
    side: GhostSide,
) -> Option<Vec<Vec2>> {
    let centre = layout.position_of_transition(transition)?.to_bevy();
    let mut arrow = edge_arrow(layout, place, transition, side).unwrap_or_default();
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
    let (from, from_shape) = arrow_end(layout, &merged.from, &merged.to, GhostSide::Input)?;
    let (to, to_shape) = arrow_end(layout, &merged.to, &merged.from, GhostSide::Output)?;
    Some(arrow(layout, from, from_shape, to, to_shape, merged.back))
}

/// The route a token consumed from `place` takes into `transition` when
/// the edge between them is drawn as a closed group's arrow (DESIGN
/// §3.13): from `at`, where it is while its place is drawn (its slot, the
/// ghost it leaves from, a port's circle), or from the edge of the box
/// hiding its place, along the arrow to the transition's centre, or to the
/// edge of the box hiding the transition, where it vanishes. `None` when
/// the edge is drawn as itself, or is inside one closed group and not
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
/// edge between them is drawn as a closed group's arrow, as [`route_out`]
/// gives it for an edge drawn as itself: from the transition's centre, or
/// from the edge of the box hiding it, along the arrow (the output edge's
/// for a produced token, `side` being [`GhostSide::Output`]; the input
/// edge's backwards for one a failed firing gave back), to the place's
/// outline, on to the centre of its ghost beside the box when it has one,
/// or to the edge of the box hiding the place, where it vanishes. `None`
/// when the edge is drawn as itself, or is not drawn at all.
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

/// Whether the edge between `place` and `transition` has an end hidden in a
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

/// The centre of the ghost of `place` that a token crossing the edge on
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
    use petritype::{EdgeInfo, EdgeKind};
    use petritype_layout::Ghosting;

    use super::*;
    use crate::mirror::LayoutRes;

    /// `A -> T -> B`, and `T -> A` too, which the layout sets aside to
    /// break the cycle: a forward input edge, a forward output edge and a
    /// back-edge. With `ghosted`, `T` reads `Hub` too, ghosted.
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
        let input = |place| EdgeInfo::Input {
            place,
            transition: t,
            kind: EdgeKind::Take,
            filter: None,
            reaches: Vec::new(),
        };
        let output = |place, slot| EdgeInfo::Output {
            transition: t,
            place,
            slot,
        };
        layout.compute_named(
            [
                (a, "A".to_string()),
                (b, "B".to_string()),
                (hub, "Hub".to_string()),
            ],
            [(t, "T".to_string())],
            [input(a), output(b, 0), output(a, 1)]
                .into_iter()
                .chain(ghosted.then(|| input(hub))),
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
    fn a_forward_edge_is_straight_between_the_two_outlines() {
        let (layout, a, _, _, t) = laid_out(false);
        let (place, centre) = (
            layout.position_of_place(a).unwrap().to_bevy(),
            layout.position_of_transition(t).unwrap().to_bevy(),
        );
        let points = edge_arrow(&layout, a, t, GhostSide::Input).unwrap();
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
    fn a_back_edge_bows_off_its_chord_by_the_bow() {
        let (layout, a, _, _, t) = laid_out(false);
        assert!(layout.is_back_edge(LayoutNode::Transition(t), LayoutNode::Place(a)));
        let points = edge_arrow(&layout, a, t, GhostSide::Output).unwrap();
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
        let arrow = edge_arrow(&layout, a, t, GhostSide::Input).unwrap();
        let route = route_in(&layout, slot, a, t).unwrap();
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
        let arrow = edge_arrow(&layout, b, t, GhostSide::Output).unwrap();
        let route = route_out(&layout, t, b, GhostSide::Output).unwrap();
        assert_eq!(route[0], centre);
        assert_eq!(route[1..], arrow[..]);
        let place = layout.position_of_place(b).unwrap().to_bevy();
        assert!(
            (route.last().unwrap().distance(place) - (layout.place_radius + 2.0)).abs() < 1e-3,
            "it stops on the outline; the slot is added later"
        );
        // A token a failed firing gives back goes back along its input edge:
        // the consumed route turned round, slot aside.
        let slot = layout.position_of_token(a, 0).unwrap().to_bevy();
        let mut back = route_in(&layout, slot, a, t).unwrap();
        back.reverse();
        assert_eq!(
            route_out(&layout, t, a, GhostSide::Input).unwrap()[..],
            back[..back.len() - 1]
        );
        // And along the back-edge, `T -> A`, the curve.
        let curved = route_out(&layout, t, a, GhostSide::Output).unwrap();
        assert_eq!(curved.len(), CURVE_SEGMENTS + 2);
        assert_eq!(
            curved[1..],
            edge_arrow(&layout, a, t, GhostSide::Output).unwrap()[..]
        );
    }

    #[test]
    fn a_ghosted_edge_runs_from_the_ghost_to_the_transition() {
        let (layout, _, _, hub, t) = laid_out(true);
        let ghost = layout
            .ghost_position(hub, t, GhostSide::Input)
            .unwrap()
            .to_bevy();
        let centre = layout.position_of_transition(t).unwrap().to_bevy();
        let arrow = edge_arrow(&layout, hub, t, GhostSide::Input).unwrap();
        assert_eq!(
            arrow,
            [
                boundary(&layout, ghost, Shape::Circle(layout.ghost_radius), centre),
                boundary(&layout, centre, Shape::Box, ghost),
            ]
        );
        let route = route_in(&layout, ghost, hub, t).unwrap();
        assert_eq!(route, [ghost, arrow[0], arrow[1], centre]);
    }

    /// `A -> Go -> B` and `B -> Back -> A`, with `Go` taking from a
    /// ghosted `Hub` too: `Back -> A` is the back-edge. One token in `B`,
    /// one in `Hub`.
    fn looped() -> petritype::Net {
        use petritype::{NetBuilder, TakeEdge};
        let mut b = NetBuilder::new();
        let a = b.place::<u32>("A");
        let bb = b.place::<u32>("B");
        let hub = b.place::<u32>("Hub");
        b.seed(bb, [1]);
        b.seed(hub, [2]);
        b.transition(
            "Go",
            (TakeEdge(a), TakeEdge(hub)),
            (bb,),
            |n: u32, _: u32| (n,),
        );
        b.transition("Back", (TakeEdge(bb),), (a,), |n: u32| (n,));
        b.build().expect("the net builds")
    }

    /// The mirror on [`looped`], headless, with the default pace and `Hub`
    /// ghosted, built.
    fn looped_app() -> App {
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
            .insert_resource(NetRes(looped()))
            .insert_resource(Executor::Inline);
        app.update();
        app
    }

    #[test]
    fn the_renderer_draws_every_edge_through_the_points_the_tokens_move_along() {
        use crate::render::{ArrowNodes, drawn_arrow};
        use crate::view::{EdgeView, EdgeViewKind, GhostView, PlaceView, TransitionView};
        use bevy::ecs::system::RunSystemOnce;
        let mut app = looped_app();
        let checked = app
            .world_mut()
            .run_system_once(
                |layout: Res<LayoutRes>,
                 edges: Query<&EdgeView>,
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
                    for edge in &edges {
                        let (place, transition, side) = match edge.kind {
                            EdgeViewKind::Input(_) => (
                                place_of(edge.from),
                                transitions.get(edge.to).unwrap().id,
                                GhostSide::Input,
                            ),
                            EdgeViewKind::Output { .. } => (
                                place_of(edge.to),
                                transitions.get(edge.from).unwrap().id,
                                GhostSide::Output,
                            ),
                            EdgeViewKind::Merged => panic!("this net has no groups"),
                        };
                        let drawn = drawn_arrow(&layout, edge, &nodes).expect("drawn");
                        assert_eq!(
                            drawn,
                            edge_arrow(&layout, place, transition, side).unwrap(),
                            "{edge:?}: the same points, to the bit"
                        );
                        back += usize::from(edge.back);
                    }
                    (edges.iter().count(), back)
                },
            )
            .unwrap();
        assert_eq!(checked, (5, 1), "every edge, the back-edge among them");
    }

    #[test]
    fn a_firing_moves_its_tokens_along_the_arrows_the_canvas_draws() {
        use crate::mirror::NetRes;
        use crate::run::Pace;
        use crate::view::{Departing, TokenView, ViewIndex};
        let mut app = looped_app();
        let (a, b, back) = (PlaceId::new(0), PlaceId::new(1), TransitionId::new(1));
        let layout = app.world().resource::<LayoutRes>().clone();
        let firing = app
            .world_mut()
            .resource_mut::<NetRes>()
            .0
            .launch(back)
            .expect("Back can fire");
        app.update();

        // In: from its slot in `B`, along the straight arrow, into `Back`.
        let mut departing = app.world_mut().query::<(&Departing, &Tween)>();
        let (_, tween) = departing.single(app.world()).expect("one token departs");
        let slot = layout.position_of_token(b, 0).unwrap().to_bevy();
        let points: Vec<Vec2> = tween.points().collect();
        assert_eq!(points, route_in(&layout, slot, b, back).unwrap());
        assert_eq!(points.len(), 4, "slot, the arrow's two ends, the centre");
        assert_eq!(tween.duration, Pace::default().step_tween);

        // Out: from `Back`'s centre along the curve of the back-edge to the
        // token's slot in `A`.
        let completed = firing.run();
        app.world_mut()
            .resource_mut::<NetRes>()
            .0
            .distribute(completed)
            .unwrap();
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
        assert_eq!(app.world().get::<TokenView>(entity).unwrap().place, a);
        let tween = app.world().get::<Tween>(entity).expect("on its way");
        let mut expected = route_out(&layout, back, a, GhostSide::Output).unwrap();
        expected.push(layout.position_of_token(a, 0).unwrap().to_bevy());
        assert_eq!(tween.points().collect::<Vec<_>>(), expected);
        assert_eq!(tween.corners().len(), CURVE_SEGMENTS + 1, "the whole curve");
        assert_eq!(tween.duration, Pace::default().step_tween);
    }

    #[test]
    fn an_edge_the_layout_does_not_have_is_crossed_straight() {
        let (layout, _, _, _, t) = laid_out(false);
        let stranger = PlaceId::new(9);
        let centre = layout.position_of_transition(t).unwrap().to_bevy();
        assert_eq!(
            route_in(&layout, Vec2::ONE, stranger, t).unwrap(),
            [Vec2::ONE, centre]
        );
        assert_eq!(
            route_out(&layout, t, stranger, GhostSide::Output).unwrap(),
            [centre]
        );
        assert!(route_in(&layout, Vec2::ONE, stranger, TransitionId::new(9)).is_none());
    }

    #[test]
    fn an_arrow_on_a_port_ends_on_its_circle_and_a_token_goes_in_there() {
        use petritype::{NetBuilder, TakeEdge};
        let mut level = NetBuilder::new();
        let lobby = level.place::<u32>("Lobby");
        level.port(lobby);
        let level = level.build().expect("a level");
        let mut b = NetBuilder::new();
        let door = b.place::<u32>("Door");
        let level_1 = b.subnet_place("Level 1", level);
        let lobby = b.port_of::<u32>(level_1, "Lobby");
        let enter = b
            .transition("Enter", (TakeEdge(door),), (lobby,), |n: u32| (n,))
            .id();
        let net = b.build().expect("a world");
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
            Shape::place(&layout, door.id()),
            Shape::Circle(layout.place_radius)
        );
        let arrow = edge_arrow(&layout, lobby.id(), enter, GhostSide::Output).expect("an arrow");
        let tip = *arrow.last().expect("a tip");
        assert!(
            (tip.distance(circle) - (layout.port_radius + 2.0)).abs() < 1e-3,
            "the tip is on the port's circle, not a place's"
        );
        let route = route_out(&layout, enter, lobby.id(), GhostSide::Output).expect("a route");
        assert_eq!(route.last().copied(), Some(tip));
        // A subnet place's own shape is its box.
        let drawn = layout.subnet_box(level_1.id()).expect("a box");
        assert_eq!(
            Shape::place(&layout, level_1.id()),
            Shape::Rect(drawn.size.to_bevy() / 2.0)
        );
    }

    #[test]
    fn a_closed_groups_arrow_ends_on_its_boxs_outline_and_a_token_crosses_it() {
        use petritype::{NetBuilder, TakeEdge};
        // `Home -Leave-> On Road -Arrive-> Out`, the transitions and `On
        // Road` in `Road`, closed.
        let mut b = NetBuilder::new();
        let road = b.group("Road");
        let home = b.place::<u32>("Home");
        let on_road = b.place::<u32>("On Road");
        let out = b.place::<u32>("Out");
        b.in_group(road, on_road);
        let leave = b
            .transition("Leave", (TakeEdge(home),), (on_road,), |n: u32| (n,))
            .group(road)
            .id();
        let arrive = b
            .transition("Arrive", (TakeEdge(on_road),), (out,), |n: u32| (n,))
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
                at(home),
                Shape::place(&layout, home),
                centre,
                Shape::Rect(half),
                false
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
        // An edge drawn as itself has no merged route.
        let mut open = Layout::default();
        open.compute(&net);
        assert!(merged_route_in(&open, Some(slot), home, leave).is_none());
    }
}
