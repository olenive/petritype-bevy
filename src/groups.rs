//! Closing and opening groups, headless (DESIGN §3.13): which groups each
//! view draws closed, how a view starts, and what a closed group's box
//! counts.
//!
//! A group is a named set of places and transitions of one net, set in its
//! definition, that only drawings read. Each view keeps its own set of the
//! groups it draws closed, a [`ClosedGroups`]: the canvas's is a resource,
//! and each pane, the side panel and every inner window, has one of its own
//! ([`Pane::closed_groups`](crate::Pane::closed_groups)). The set is the
//! viewer's alone: it is not in the definition, not on the wire, and not
//! saved. When it changes, that view is laid out again in place, and the
//! other views are left as they are.
//!
//! A view starts with every group closed, so that a large net first shows
//! as a few named boxes and the nodes in no group, unless
//! [`GroupsAtStart::Open`] asks for every group open. It starts again so
//! whenever it shows another net, or its net is reset or reloaded; a
//! whole-state fetch of the same net (a gap in its notifications, a
//! reopened event stream) keeps what was closed.

use std::collections::BTreeSet;

use bevy::prelude::*;
use petritype::PlaceId;
use petritype_activity::Activity;
use petritype_layout::{Layout, LayoutNode, PlaceKind, Point};

use crate::reader::{Epoch, NetView, PlaceSummary};
use crate::remote::InnerViewId;

/// How every view draws the groups of a net when it starts showing it
/// (DESIGN §3.13): closed by default, each as one box, or open, each in its
/// frame. Insert it before the app runs; the `remote` example's
/// `--open-groups` inserts [`Open`](GroupsAtStart::Open).
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum GroupsAtStart {
    /// Every group closed: a large net first shows as a few named boxes and
    /// the nodes in no group.
    #[default]
    Closed,
    /// Every group open, in its frame.
    Open,
}

/// Which net a view's closed groups are about: its epoch less the count of
/// whole-state fetches of a remote net, and the inner view it shows, if
/// any. A view whose net is another one, or the same one reset or
/// reloaded, starts again.
pub(crate) type ShownNet = (Epoch, Option<InnerViewId>);

/// The net a view with `epoch` shows, through the inner view `view` if it
/// shows one, as [`ClosedGroups`] tells one net from another: a remote
/// net's whole-state fetches within a generation are the same net.
pub(crate) fn shown_net(epoch: Epoch, view: Option<InnerViewId>) -> ShownNet {
    let epoch = match epoch {
        Epoch::Remote { generation, .. } => Epoch::Remote {
            generation,
            sync: 0,
        },
        local => local,
    };
    (epoch, view)
}

/// The groups one view draws closed (DESIGN §3.13): the canvas's, a
/// resource kept by [`MirrorPlugin`](crate::MirrorPlugin), or a pane's
/// ([`Pane::closed_groups`](crate::Pane::closed_groups)).
///
/// The view reads its net's groups each time it is built, and the set
/// keeps only those: closing a name that is no group of the view does
/// nothing. A change to the set lays that view out again in place, its
/// nodes and tokens spawned afresh from the net's present state, as a
/// change of the [`ViewFilter`](crate::ViewFilter) does for the canvas.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct ClosedGroups {
    /// The net the set is about.
    net: Option<ShownNet>,
    /// The view's groups, in the order its net declares them, as the view
    /// last read them.
    groups: Vec<String>,
    /// The groups drawn closed.
    closed: BTreeSet<String>,
}

impl ClosedGroups {
    /// The view's groups, in the order its net declares them, as it last
    /// read them: empty before it is built and for a net with no groups.
    pub fn groups(&self) -> &[String] {
        &self.groups
    }

    /// The groups the view draws closed, in name order.
    pub fn closed(&self) -> &BTreeSet<String> {
        &self.closed
    }

    /// Whether the view draws the group called `group` closed.
    pub fn is_closed(&self, group: &str) -> bool {
        self.closed.contains(group)
    }

    /// Draws the group called `group` closed, as one box.
    pub fn close(&mut self, group: &str) {
        if self.groups.iter().any(|name| name == group) {
            self.closed.insert(group.to_string());
        }
    }

    /// Draws the group called `group` open, in its frame.
    pub fn open(&mut self, group: &str) {
        self.closed.remove(group);
    }

    /// Opens the group called `group` if it is closed, and closes it if it
    /// is open: what `O` and a double-click do to the selected group.
    pub fn toggle(&mut self, group: &str) {
        if self.is_closed(group) {
            self.open(group);
        } else {
            self.close(group);
        }
    }

    /// Draws every group of the view closed: what `[` does.
    pub fn close_all(&mut self) {
        self.closed = self.groups.iter().cloned().collect();
    }

    /// Draws every group of the view open: what `]` does.
    pub fn open_all(&mut self) {
        self.closed.clear();
    }

    /// Follows a view built of `net`, whose groups are `groups`: a new net
    /// starts every group as `start` says, and a group the view had not
    /// read before is new too; a group the net no longer has is forgotten.
    pub(crate) fn follow(&mut self, net: ShownNet, groups: Vec<String>, start: GroupsAtStart) {
        if self.net != Some(net) {
            self.net = Some(net);
            self.groups.clear();
            self.closed.clear();
        }
        if start == GroupsAtStart::Closed {
            for group in &groups {
                if !self.groups.contains(group) {
                    self.closed.insert(group.clone());
                }
            }
        }
        self.closed.retain(|group| groups.contains(group));
        self.groups = groups;
    }
}

/// Where `layout` draws `node`: its own position, or for a node hidden in a
/// closed group the centre of the box that stands for it. What a click on
/// the node's cell of a thumbnail pans to, the thumbnail taking no notice
/// of closed.
pub(crate) fn drawn_at(layout: &Layout, node: LayoutNode) -> Option<Point> {
    layout.position_of(node).or_else(|| {
        let group = layout.hidden_in(node)?;
        Some(layout.group_box(group)?.centre)
    })
}

/// The group a place is drawn under, as the layout gathers it: a port's is
/// its subnet place's, since it goes where its box goes.
fn group_of<'a>(places: &'a [PlaceSummary], place: &'a PlaceSummary) -> Option<&'a str> {
    match place.kind {
        PlaceKind::Port(subnet) => places
            .iter()
            .find(|other| other.id == subnet)
            .and_then(|other| other.group.as_deref()),
        _ => place.group.as_deref(),
    }
}

/// The places whose tokens a closed group's box counts: the group's
/// places, and for a subnet place in it the ports it holds, whose tokens
/// are the subnet's inside the box. A subnet place holds no tokens itself.
fn counted(net: &NetView, group: &str) -> Vec<PlaceId> {
    let places = net.places();
    places
        .iter()
        .filter(|place| place.kind != PlaceKind::Subnet)
        .filter(|place| group_of(&places, place) == Some(group))
        .map(|place| place.id)
        .collect()
}

/// How many tokens a closed box of the group called `group` counts (DESIGN
/// §3.13): every token in the group's places, a subnet place's being those
/// its ports hold. The token filter is not applied: the box counts what the
/// places hold.
pub(crate) fn group_count(net: &NetView, group: &str) -> usize {
    counted(net, group)
        .into_iter()
        .map(|place| net.count(place))
        .sum()
}

/// The same count while the drawing follows the history: what the
/// history's `fold` counts in those places at the moment it shows.
pub(crate) fn history_group_count(net: &NetView, fold: &Activity, group: &str) -> usize {
    counted(net, group)
        .into_iter()
        .map(|place| fold.place(place).map_or(0, |at| at.count))
        .sum()
}

/// How many places and transitions the net's definition puts in the group
/// called `group`, for the inspector: a subnet place is one place, and its
/// ports are its own.
pub(crate) fn group_members(net: &NetView, group: &str) -> (usize, usize) {
    let places = net
        .places()
        .iter()
        .filter(|place| place.group.as_deref() == Some(group))
        .count();
    let transitions = net
        .transitions()
        .iter()
        .filter(|transition| transition.group.as_deref() == Some(group))
        .count();
    (places, transitions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk_and_eat() -> Vec<String> {
        vec!["Walk".to_string(), "Eat".to_string()]
    }

    #[test]
    fn a_node_hidden_in_a_closed_box_is_drawn_at_the_box() {
        use petritype::{Lent, NetBuilder, TakeArc};
        let mut b = NetBuilder::new();
        let walk = b.group("Walk");
        let trail = b.place::<u32>("Trail");
        let summit = b.place::<u32>("Summit");
        b.in_group(walk, summit);
        let hike = b
            .transition(
                "Hike",
                (TakeArc::new(trail).named("n"),),
                (summit.named("summit").passing_on("n"),),
                |n: Lent<u32>| (n.pass_on(),),
            )
            .group(walk)
            .id();
        let net = b.build().expect("the net builds");
        let mut layout = Layout::default().with_closed(["Walk"]);
        layout.compute(&net);
        let centre = layout.group_box("Walk").expect("a box").centre;
        for node in [LayoutNode::Place(summit.id()), LayoutNode::Transition(hike)] {
            assert_eq!(drawn_at(&layout, node), Some(centre));
        }
        let trail = LayoutNode::Place(trail.id());
        assert_eq!(drawn_at(&layout, trail), layout.position_of(trail));
        assert!(drawn_at(&layout, LayoutNode::Place(PlaceId::new(9))).is_none());
    }

    fn net(n: u64) -> ShownNet {
        shown_net(
            Epoch::Remote {
                generation: n,
                sync: 1,
            },
            None,
        )
    }

    #[test]
    fn a_view_starts_closed_or_open_as_asked_and_keeps_its_groups() {
        let mut closed = ClosedGroups::default();
        closed.follow(net(1), walk_and_eat(), GroupsAtStart::Closed);
        assert_eq!(closed.groups(), ["Walk", "Eat"]);
        assert!(closed.is_closed("Walk") && closed.is_closed("Eat"));

        let mut open = ClosedGroups::default();
        open.follow(net(1), walk_and_eat(), GroupsAtStart::Open);
        assert!(open.closed().is_empty());
    }

    #[test]
    fn toggling_closing_and_opening_all_act_on_the_views_groups_only() {
        let mut closed = ClosedGroups::default();
        closed.follow(net(1), walk_and_eat(), GroupsAtStart::Open);
        closed.toggle("Walk");
        assert_eq!(closed.closed().iter().collect::<Vec<_>>(), ["Walk"]);
        closed.toggle("Walk");
        assert!(closed.closed().is_empty());
        closed.close("No such group");
        assert!(closed.closed().is_empty(), "a name that is no group");
        closed.close_all();
        assert_eq!(closed.closed().len(), 2);
        closed.open_all();
        assert!(closed.closed().is_empty());
    }

    #[test]
    fn the_same_net_refetched_keeps_its_state_and_another_starts_again() {
        let mut closed = ClosedGroups::default();
        closed.follow(net(1), walk_and_eat(), GroupsAtStart::Closed);
        closed.open("Walk");
        // A whole-state fetch moves the epoch's `sync`, not the net.
        let refetched = shown_net(
            Epoch::Remote {
                generation: 1,
                sync: 7,
            },
            None,
        );
        closed.follow(refetched, walk_and_eat(), GroupsAtStart::Closed);
        assert_eq!(closed.closed().iter().collect::<Vec<_>>(), ["Eat"]);
        // A reset is a new generation: every group closed again.
        closed.follow(net(2), walk_and_eat(), GroupsAtStart::Closed);
        assert_eq!(closed.closed().len(), 2);
        // A group the view had not read before starts closed; one gone is
        // forgotten.
        closed.open_all();
        closed.follow(
            net(2),
            vec!["Eat".to_string(), "Rest".to_string()],
            GroupsAtStart::Closed,
        );
        assert_eq!(closed.closed().iter().collect::<Vec<_>>(), ["Rest"]);
        assert_eq!(closed.groups(), ["Eat", "Rest"]);
    }

    mod props {
        use super::*;
        use petritype::NetBuilder;
        use proptest::prelude::*;

        const GROUP_POOL: [&str; 4] = ["Alpha", "Beta", "Gamma", "Delta"];
        const NAME_POOL: [&str; 6] = ["Alpha", "Beta", "Gamma", "Delta", "Unknown", ""];

        #[derive(Debug, Clone)]
        enum EpochSpec {
            Local { net_idx: usize, topology: u64 },
            Remote { generation: u64, sync: u64 },
        }

        #[derive(Debug, Clone)]
        enum ClosedOp {
            Follow {
                epoch: EpochSpec,
                view: Option<u64>,
                groups: Vec<String>,
                start: GroupsAtStart,
            },
            Toggle(String),
            Close(String),
            Open(String),
            CloseAll,
            OpenAll,
        }

        fn groups_strategy() -> BoxedStrategy<Vec<String>> {
            prop::collection::vec(0usize..GROUP_POOL.len(), 0..=6)
                .prop_map(|indices| {
                    let mut out = Vec::new();
                    for idx in indices {
                        let name = GROUP_POOL[idx].to_string();
                        if !out.contains(&name) {
                            out.push(name);
                        }
                    }
                    out
                })
                .boxed()
        }

        fn name_strategy() -> BoxedStrategy<String> {
            (0usize..NAME_POOL.len())
                .prop_map(|idx| NAME_POOL[idx].to_string())
                .boxed()
        }

        fn epoch_strategy() -> BoxedStrategy<EpochSpec> {
            prop_oneof![
                (0usize..2, 0u64..2)
                    .prop_map(|(net_idx, topology)| EpochSpec::Local { net_idx, topology }),
                (0u64..3, 0u64..5)
                    .prop_map(|(generation, sync)| EpochSpec::Remote { generation, sync }),
            ]
            .boxed()
        }

        fn start_strategy() -> BoxedStrategy<GroupsAtStart> {
            prop_oneof![Just(GroupsAtStart::Closed), Just(GroupsAtStart::Open)].boxed()
        }

        fn closed_op_strategy() -> BoxedStrategy<ClosedOp> {
            prop_oneof![
                3 => (
                    epoch_strategy(),
                    prop::option::of(1u64..=2),
                    groups_strategy(),
                    start_strategy(),
                )
                    .prop_map(|(epoch, view, groups, start)| ClosedOp::Follow {
                        epoch,
                        view,
                        groups,
                        start,
                    }),
                2 => name_strategy().prop_map(ClosedOp::Toggle),
                2 => name_strategy().prop_map(ClosedOp::Close),
                2 => name_strategy().prop_map(ClosedOp::Open),
                1 => Just(ClosedOp::CloseAll),
                1 => Just(ClosedOp::OpenAll),
            ]
            .boxed()
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn closed_groups_stateful_invariants(
                ops in prop::collection::vec(closed_op_strategy(), 1..=40),
            ) {
                let local_ids = [
                    NetBuilder::new().build().expect("net 0").id(),
                    NetBuilder::new().build().expect("net 1").id(),
                ];
                let mut cg = ClosedGroups::default();
                let mut prev_net: Option<ShownNet> = None;

                for op in ops {
                    match op {
                        ClosedOp::Follow {
                            epoch,
                            view,
                            groups,
                            start,
                        } => {
                            let epoch = match epoch {
                                EpochSpec::Local { net_idx, topology } => Epoch::Local {
                                    net: local_ids[net_idx],
                                    topology,
                                },
                                EpochSpec::Remote { generation, sync } => {
                                    Epoch::Remote { generation, sync }
                                }
                            };
                            let net = shown_net(epoch, view.map(InnerViewId::new));
                            let same_net = prev_net == Some(net);
                            let prev_groups = cg.groups().to_vec();
                            let prev_closed = cg.closed().clone();

                            cg.follow(net, groups.clone(), start);
                            prop_assert_eq!(cg.groups(), groups.as_slice());

                            if same_net {
                                for g in &groups {
                                    if prev_groups.contains(g) {
                                        prop_assert_eq!(cg.is_closed(g), prev_closed.contains(g));
                                    } else {
                                        prop_assert_eq!(
                                            cg.is_closed(g),
                                            start == GroupsAtStart::Closed
                                        );
                                    }
                                }
                            } else {
                                let expected: BTreeSet<String> = if start == GroupsAtStart::Closed {
                                    groups.iter().cloned().collect()
                                } else {
                                    BTreeSet::new()
                                };
                                prop_assert_eq!(cg.closed(), &expected);
                            }
                            prev_net = Some(net);
                        }
                        ClosedOp::Toggle(name) => {
                            let before = cg.clone();
                            let known = before.groups().contains(&name);
                            cg.toggle(&name);
                            if known {
                                prop_assert_eq!(cg.is_closed(&name), !before.is_closed(&name));
                                let mut twice = cg.clone();
                                twice.toggle(&name);
                                prop_assert_eq!(twice, before);
                            } else {
                                prop_assert_eq!(&cg, &before);
                            }
                        }
                        ClosedOp::Close(name) => {
                            let before = cg.clone();
                            let known = before.groups().contains(&name);
                            cg.close(&name);
                            if known {
                                prop_assert!(cg.is_closed(&name));
                            } else {
                                prop_assert_eq!(&cg, &before);
                            }
                            let once = cg.clone();
                            cg.close(&name);
                            prop_assert_eq!(&cg, &once);
                        }
                        ClosedOp::Open(name) => {
                            cg.open(&name);
                            prop_assert!(!cg.is_closed(&name));
                            let once = cg.clone();
                            cg.open(&name);
                            prop_assert_eq!(&cg, &once);
                        }
                        ClosedOp::CloseAll => {
                            cg.close_all();
                            let expected: BTreeSet<String> =
                                cg.groups().iter().cloned().collect();
                            prop_assert_eq!(cg.closed(), &expected);
                        }
                        ClosedOp::OpenAll => {
                            cg.open_all();
                            prop_assert!(cg.closed().is_empty());
                        }
                    }

                    // Invariant: closed is always a subset of groups.
                    for closed_name in cg.closed() {
                        let in_groups = cg.groups().contains(closed_name);
                        prop_assert!(in_groups);
                    }
                }
            }

            #[test]
            fn token_conservation_across_groups_subnets_and_ports(
                num_groups in 0usize..=3,
                ordinary in prop::collection::vec((prop::option::of(0usize..3), 0usize..=4), 0..=5),
                subnets in prop::collection::vec(
                    (
                        prop::option::of(0usize..3),
                        prop::collection::vec(0usize..=4, 1..=3),
                        0usize..=3,
                    ),
                    0..=3,
                ),
            ) {
                let mut b = NetBuilder::new();
                let group_refs: Vec<_> = (0..num_groups)
                    .map(|i| b.group(format!("G{i}")))
                    .collect();

                for (i, (group_opt, token_count)) in ordinary.iter().enumerate() {
                    let place = b.place::<u32>(format!("P{i}"));
                    b.seed(place, 0..(*token_count as u32));
                    if let Some(&g) = group_opt.as_ref().filter(|&&g| g < num_groups) {
                        b.in_group(group_refs[g], place);
                    }
                }

                for (s, (group_opt, port_counts, internal_count)) in subnets.iter().enumerate() {
                    let mut sub = NetBuilder::new();
                    for (p, &count) in port_counts.iter().enumerate() {
                        let port = sub.place::<u32>(format!("Port{p}"));
                        sub.port(port);
                        sub.seed(port, 0..(count as u32));
                    }
                    let hidden = sub.place::<u32>("Hidden");
                    sub.seed(hidden, 0..(*internal_count as u32));
                    let sub_net = sub.build().expect("subnet builds");
                    let sp = b.subnet_place(format!("Sub{s}"), sub_net);
                    if let Some(&g) = group_opt.as_ref().filter(|&&g| g < num_groups) {
                        b.in_group(group_refs[g], sp);
                    }
                }

                let net = b.build().expect("outer net builds");
                let view = NetView::of_local(&net);
                let places = view.places();

                let grouped_sum: usize = view
                    .groups()
                    .iter()
                    .map(|g| group_count(&view, g))
                    .sum();
                let ungrouped: usize = places
                    .iter()
                    .filter(|place| place.kind != PlaceKind::Subnet)
                    .filter(|place| group_of(&places, place).is_none())
                    .map(|place| view.count(place.id))
                    .sum();
                let total_non_subnet: usize = places
                    .iter()
                    .filter(|place| place.kind != PlaceKind::Subnet)
                    .map(|place| view.count(place.id))
                    .sum();

                prop_assert_eq!(grouped_sum + ungrouped, total_non_subnet);
                prop_assert_eq!(group_count(&view, "NoSuchGroup"), 0);

                // Every declared group's member count sums with ungrouped places
                // (ports have group == None and belong to their subnet place).
                let grouped_places: usize = view
                    .groups()
                    .iter()
                    .map(|g| group_members(&view, g).0)
                    .sum();
                let ungrouped_places = places.iter().filter(|p| p.group.is_none()).count();
                prop_assert_eq!(grouped_places + ungrouped_places, places.len());
            }
        }
    }
}
