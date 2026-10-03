//! Where the view entities go: a layered layout in the manner of Graphviz
//! `dot`, computed from the net's edges.
//!
//! The net is read as a bipartite digraph — places and transitions are the
//! nodes, each input edge runs place → transition and each output edge
//! transition → place — and laid out in four passes:
//!
//! 1. **Break cycles.** A depth-first search from the sources, in declaration
//!    order, marks every edge that reaches a node still on the search stack
//!    as a *back-edge*. Back-edges are drawn, but ignored for ranking, which
//!    is what turns a loop such as `Dispatch Truck -> Staging Area` into one
//!    curved arrow instead of a tangle.
//! 2. **Rank.** A node's rank is the longest forward path from a source to
//!    it, so every forward edge points to a strictly higher rank.
//! 3. **Order.** Within a rank, nodes are sorted by the barycentre of their
//!    neighbours in the ranks already placed, sweeping down and then up a few
//!    times to reduce crossings. Ties keep their previous order, so the
//!    result is deterministic.
//! 4. **Coordinates.** Rank along the main axis, order centred along the
//!    cross axis, and the whole drawing centred on the origin.
//!
//! There are no dummy nodes for edges that span several ranks, so such an
//! edge is drawn straight and may pass close to a node in between. That is
//! the main simplification against `dot`, and it costs nothing on the nets
//! this crate has been shown so far.
//!
//! The mirror only ever asks [`Layout`] for a [`Vec2`]: the algorithm can be
//! replaced without it noticing.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use petritype::{EdgeInfo, Net, PlaceId, TransitionId};

/// How many tokens a place draws: one at the centre, a ring of 6 around it
/// and a ring of 12 around that. Further tokens are counted, not drawn.
pub const TOKEN_CAPACITY: usize = 19;

/// How many down-and-up barycentre sweeps the ordering pass makes.
const SWEEPS: usize = 4;

/// Which way the ranks grow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Direction {
    /// Rank 0 at the top, growing downward — the default, because a pipeline
    /// read top to bottom fits a landscape window as a single column.
    #[default]
    TopDown,
    /// Rank 0 on the left, growing rightward.
    LeftRight,
}

/// One node of the layout graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LayoutNode {
    /// A place.
    Place(PlaceId),
    /// A transition.
    Transition(TransitionId),
}

/// Where the layout put one node.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// The node's rank: 0 for a source, otherwise one more than the highest
    /// rank among its forward predecessors.
    pub rank: usize,
    /// Its position within the rank, from 0.
    pub order: usize,
    /// Its centre, in world coordinates.
    pub position: Vec2,
}

/// The computed layout, and the knobs it was computed with.
///
/// The public fields are configuration: insert a `Layout` with them set
/// before the app runs and the mirror computes positions with them. The
/// positions themselves are filled in by [`compute`](Layout::compute), which
/// the mirror calls whenever it builds the view.
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct Layout {
    /// Which way the ranks grow.
    pub direction: Direction,
    /// The distance between neighbouring ranks, along the main axis.
    pub rank_sep: f32,
    /// The distance between neighbours within a rank, along the cross axis.
    pub node_sep: f32,
    /// The radius of a place.
    pub place_radius: f32,
    /// The radius of a token.
    pub token_radius: f32,
    /// The width and height of a transition.
    pub transition_size: Vec2,
    /// Every node the last [`compute`](Layout::compute) placed.
    nodes: HashMap<LayoutNode, Placement>,
    /// The edges the cycle-breaking pass set aside, as `(from, to)`.
    back_edges: HashSet<(LayoutNode, LayoutNode)>,
    /// How many ranks the last computation produced.
    ranks: usize,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            direction: Direction::TopDown,
            rank_sep: 150.0,
            node_sep: 180.0,
            place_radius: 40.0,
            token_radius: 6.0,
            transition_size: Vec2::new(120.0, 50.0),
            nodes: HashMap::new(),
            back_edges: HashSet::new(),
            ranks: 0,
        }
    }
}

impl Layout {
    /// The default layout, with the ranks growing in `direction` instead.
    ///
    /// The computed half of a `Layout` is private, so struct-update syntax
    /// cannot build one; this, or setting the public fields on a
    /// `Layout::default()`, can.
    pub fn with_direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    /// Lays out every place and transition of `net`, replacing whatever was
    /// computed before and keeping the configuration.
    pub fn compute(&mut self, net: &Net) {
        self.compute_from(
            net.places().map(|(id, _)| id),
            net.transitions().map(|(id, _)| id),
            net.edges(),
        );
    }

    /// Lays out the given places, transitions and edges, replacing whatever
    /// was computed before and keeping the configuration.
    ///
    /// The nodes are taken in the order given, which should be declaration
    /// order: ties in the layout keep it. An edge naming a node not given is
    /// left out. [`compute`](Layout::compute) feeds this from a [`Net`];
    /// the mirror feeds it from whichever source is present.
    pub fn compute_from(
        &mut self,
        places: impl IntoIterator<Item = PlaceId>,
        transitions: impl IntoIterator<Item = TransitionId>,
        edges: impl IntoIterator<Item = EdgeInfo>,
    ) {
        let mut nodes: Vec<LayoutNode> = places.into_iter().map(LayoutNode::Place).collect();
        nodes.extend(transitions.into_iter().map(LayoutNode::Transition));
        let index: HashMap<LayoutNode, usize> =
            nodes.iter().enumerate().map(|(i, &n)| (n, i)).collect();

        let given = edges;
        let mut edges = Vec::new();
        for edge in given {
            let (from, to) = match edge {
                EdgeInfo::Input {
                    place, transition, ..
                } => (LayoutNode::Place(place), LayoutNode::Transition(transition)),
                EdgeInfo::Output {
                    transition, place, ..
                } => (LayoutNode::Transition(transition), LayoutNode::Place(place)),
                // `EdgeInfo` is `#[non_exhaustive]`: an unknown direction
                // does not shape the layout.
                _ => continue,
            };
            if let (Some(&a), Some(&b)) = (index.get(&from), index.get(&to)) {
                edges.push((a, b));
            }
        }

        let layers = layer(nodes.len(), &edges);

        self.nodes.clear();
        self.back_edges.clear();
        self.ranks = layers.layers.len();
        for (e, &(a, b)) in edges.iter().enumerate() {
            if layers.back[e] {
                self.back_edges.insert((nodes[a], nodes[b]));
            }
        }

        let mut positions = Vec::with_capacity(nodes.len());
        for (rank, layer) in layers.layers.iter().enumerate() {
            let last = layer.len().saturating_sub(1) as f32;
            for (order, &node) in layer.iter().enumerate() {
                let main = rank as f32 * self.rank_sep;
                let cross = (order as f32 - last / 2.0) * self.node_sep;
                let position = match self.direction {
                    Direction::TopDown => Vec2::new(cross, -main),
                    Direction::LeftRight => Vec2::new(main, -cross),
                };
                positions.push(position);
                self.nodes.insert(
                    nodes[node],
                    Placement {
                        rank,
                        order,
                        position,
                    },
                );
            }
        }

        // Centre the drawing on the origin, so a camera at rest sees it.
        if let Some(bounds) = bounding(&positions) {
            let centre = bounds.center();
            for placement in self.nodes.values_mut() {
                placement.position -= centre;
            }
        }
    }

    /// Where a node was placed, or `None` if the last computation did not
    /// see it.
    pub fn placement(&self, node: LayoutNode) -> Option<Placement> {
        self.nodes.get(&node).copied()
    }

    /// The centre of a node.
    pub fn position_of(&self, node: LayoutNode) -> Option<Vec2> {
        self.nodes.get(&node).map(|p| p.position)
    }

    /// The centre of a place.
    pub fn position_of_place(&self, place: PlaceId) -> Option<Vec2> {
        self.position_of(LayoutNode::Place(place))
    }

    /// The centre of a transition.
    pub fn position_of_transition(&self, transition: TransitionId) -> Option<Vec2> {
        self.position_of(LayoutNode::Transition(transition))
    }

    /// Where the `index`th token of a place goes, or `None` past
    /// [`TOKEN_CAPACITY`] or for an unknown place.
    pub fn position_of_token(&self, place: PlaceId, index: usize) -> Option<Vec2> {
        Some(self.position_of_place(place)? + self.token_offset(index)?)
    }

    /// Where the `index`th token sits relative to its place's centre: the
    /// centre first, then a ring of 6 and a ring of 12, each starting at the
    /// top and going clockwise. `None` past [`TOKEN_CAPACITY`].
    pub fn token_offset(&self, index: usize) -> Option<Vec2> {
        // Neighbours on a ring sit one diameter and a hair apart.
        let ring = 2.0 * self.token_radius + 1.0;
        let (radius, slot, count) = match index {
            0 => return Some(Vec2::ZERO),
            1..=6 => (ring, index - 1, 6),
            7..TOKEN_CAPACITY => (2.0 * ring, index - 7, 12),
            _ => return None,
        };
        let angle =
            std::f32::consts::FRAC_PI_2 - slot as f32 * std::f32::consts::TAU / count as f32;
        Some(Vec2::new(angle.cos(), angle.sin()) * radius)
    }

    /// Whether the edge `from -> to` was set aside to break a cycle, and is
    /// therefore drawn curved.
    pub fn is_back_edge(&self, from: LayoutNode, to: LayoutNode) -> bool {
        self.back_edges.contains(&(from, to))
    }

    /// Every back-edge, as `(from, to)`, in no particular order.
    pub fn back_edges(&self) -> impl Iterator<Item = (LayoutNode, LayoutNode)> + '_ {
        self.back_edges.iter().copied()
    }

    /// How many ranks the last computation produced.
    pub fn rank_count(&self) -> usize {
        self.ranks
    }

    /// Half the width and height of a node's shape.
    pub fn half_extent(&self, node: LayoutNode) -> Vec2 {
        match node {
            LayoutNode::Place(_) => Vec2::splat(self.place_radius),
            LayoutNode::Transition(_) => self.transition_size / 2.0,
        }
    }

    /// The box around every node's shape, or `None` before anything was
    /// laid out. Labels and curved edges are outside it; whoever frames the
    /// drawing adds a margin for them.
    pub fn bounds(&self) -> Option<Rect> {
        let mut out: Option<Rect> = None;
        for (&node, placement) in &self.nodes {
            let half = self.half_extent(node);
            let rect = Rect::from_center_half_size(placement.position, half);
            out = Some(match out {
                Some(r) => r.union(rect),
                None => rect,
            });
        }
        out
    }
}

/// The smallest box around some points.
fn bounding(points: &[Vec2]) -> Option<Rect> {
    let first = *points.first()?;
    Some(
        points
            .iter()
            .fold(Rect::from_corners(first, first), |r, &p| r.union_point(p)),
    )
}

/// What the layering passes produce, over node indices.
struct Layers {
    /// The nodes of each rank, in order.
    layers: Vec<Vec<usize>>,
    /// For each edge, whether it is a back-edge.
    back: Vec<bool>,
}

/// Cycle breaking, ranking and ordering over a plain digraph of `n` nodes,
/// where a node's index is its declaration order.
fn layer(n: usize, edges: &[(usize, usize)]) -> Layers {
    let mut out_edges: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut has_input = vec![false; n];
    for (e, &(a, b)) in edges.iter().enumerate() {
        out_edges[a].push(e);
        has_input[b] = true;
    }

    // 1. Depth-first search from the sources, then from anything a source
    //    does not reach (a cycle with no way in), in declaration order.
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        New,
        OnStack,
        Done,
    }
    let mut mark = vec![Mark::New; n];
    let mut back = vec![false; edges.len()];
    let mut preorder = Vec::with_capacity(n);
    let roots = (0..n)
        .filter(|&v| !has_input[v])
        .chain(0..n)
        .collect::<Vec<_>>();
    for root in roots {
        if mark[root] != Mark::New {
            continue;
        }
        mark[root] = Mark::OnStack;
        preorder.push(root);
        let mut stack = vec![(root, 0_usize)];
        while let Some((node, next)) = stack.last_mut() {
            let node = *node;
            if let Some(&e) = out_edges[node].get(*next) {
                *next += 1;
                let target = edges[e].1;
                match mark[target] {
                    Mark::New => {
                        mark[target] = Mark::OnStack;
                        preorder.push(target);
                        stack.push((target, 0));
                    }
                    Mark::OnStack => back[e] = true,
                    Mark::Done => {}
                }
            } else {
                mark[node] = Mark::Done;
                stack.pop();
            }
        }
    }

    // 2. Longest path over the forward edges, which form a DAG now.
    let mut indegree = vec![0_usize; n];
    for (e, &(_, b)) in edges.iter().enumerate() {
        if !back[e] {
            indegree[b] += 1;
        }
    }
    let mut rank = vec![0_usize; n];
    let mut queue: std::collections::VecDeque<usize> =
        (0..n).filter(|&v| indegree[v] == 0).collect();
    while let Some(node) = queue.pop_front() {
        for &e in &out_edges[node] {
            if back[e] {
                continue;
            }
            let target = edges[e].1;
            rank[target] = rank[target].max(rank[node] + 1);
            indegree[target] -= 1;
            if indegree[target] == 0 {
                queue.push_back(target);
            }
        }
    }

    // 3. Start from the search's discovery order, then sweep.
    let ranks = rank.iter().max().map_or(0, |&r| r + 1);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); ranks];
    for &node in &preorder {
        layers[rank[node]].push(node);
    }
    let mut neighbours: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (e, &(a, b)) in edges.iter().enumerate() {
        if !back[e] {
            neighbours[a].push(b);
            neighbours[b].push(a);
        }
    }
    let mut cross = vec![0.0_f32; n];
    for layer in &layers {
        let last = layer.len().saturating_sub(1) as f32;
        for (i, &node) in layer.iter().enumerate() {
            cross[node] = i as f32 - last / 2.0;
        }
    }
    for _ in 0..SWEEPS {
        // Down: each rank by its neighbours above. Up: by those below.
        for (r, layer) in layers.iter_mut().enumerate().skip(1) {
            reorder(layer, &neighbours, &rank, &mut cross, |nr| nr < r);
        }
        for (r, layer) in layers.iter_mut().enumerate().rev().skip(1) {
            reorder(layer, &neighbours, &rank, &mut cross, |nr| nr > r);
        }
    }

    Layers { layers, back }
}

/// Sorts one rank by the barycentre of each node's neighbours in the ranks
/// `side` admits, and updates the cross positions to match. A node with no
/// such neighbour keeps its current position as its key, and ties keep their
/// current order: the sort is stable.
fn reorder(
    layer: &mut [usize],
    neighbours: &[Vec<usize>],
    rank: &[usize],
    cross: &mut [f32],
    side: impl Fn(usize) -> bool,
) {
    let key = |node: usize| {
        let (sum, count) = neighbours[node]
            .iter()
            .filter(|&&m| side(rank[m]))
            .fold((0.0_f32, 0_u32), |(s, c), &m| (s + cross[m], c + 1));
        if count == 0 {
            cross[node]
        } else {
            sum / count as f32
        }
    };
    let mut keyed: Vec<(f32, usize)> = layer.iter().map(|&node| (key(node), node)).collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
    let last = layer.len().saturating_sub(1) as f32;
    for (i, (_, node)) in keyed.into_iter().enumerate() {
        layer[i] = node;
        cross[node] = i as f32 - last / 2.0;
    }
}
