//! What the net process last said, kept equal to it by applying its
//! notifications, and translated into the core's ids and events so that the
//! view cannot tell it from a net in process.
//!
//! Places and transitions are numbered in `topology` order, and a token's
//! decimal id is parsed into a [`TokenId`] (DESIGN §2). A place holding more
//! tokens than the state listed knows only its oldest ones; the rest
//! surface when a notification names one, which is a gap the caller pages
//! (DESIGN §4.3).
//!
//! A token that holds nets keeps the `nets` its last full listing gave, and
//! the counts in them move with the `nested` notifications of those nets,
//! found by their nested ids (DESIGN §3.5).
//!
//! Every known token keeps its keys as the last entry that listed it gave
//! them (a state, a page, a produced entry, an `added` or a `mutated`), so
//! the view can filter the tokens the mirror knows (DESIGN §3.6).
//!
//! A subnet place is numbered at its place in the topology, and the places
//! the net has for its ports right after it, in its `ports` order, as the
//! core lists them for a net in process (DESIGN §3.12). A change of a port
//! that the net on the other side of the port told is applied with
//! [`Mirror::apply_told`], at the version the notification gives for this
//! net (protocol §12.7).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Mutex, OnceLock, PoisonError};

use bevy::log::warn;
use petritype::{
    Clause, EdgeInfo, EdgeKind, Event, Filter, InputKey, KeyValue, Keys, Net, PlaceId, Stepping,
    TokenId, TransitionId,
};
use serde_json::Value;

use petritype::control::{Action, ControlKind, Node, Value as ControlValue};
use petritype::style::PlaceStyle;
use petritype_layout::PlaceKind;

use super::PathStep;
use super::wire::{self, NetRef, Notification, PlaceName, PlaceTokens, State};
use crate::reader::{ControlInfo, PlaceSummary, SubnetActivity, TransitionSummary};

/// One place as the mirror knows it.
#[derive(Debug, Clone)]
pub(crate) struct RemotePlace {
    pub(crate) name: String,
    pub(crate) type_name: Option<String>,
    pub(crate) serializable: bool,
    /// Whether its tokens may hold nets of their own.
    pub(crate) nested: bool,
    /// The rule by which deep stepping fires the nets it holds, for a
    /// place that holds nets (protocol §12.3).
    pub(crate) stepping: Option<Stepping>,
    /// The keys it derives from its tokens, in declaration order.
    pub(crate) key_names: Vec<String>,
    /// How the viewer draws it, as the net declares it.
    pub(crate) style: Option<PlaceStyle>,
    /// The true number of tokens, which may exceed `tokens.len()`.
    pub(crate) count: usize,
    /// How many of them the connection's filter lets through, while the
    /// net is projected (protocol §13.4): read from the last state, page or
    /// count, and kept since by the tokens that came and went.
    pub(crate) matching: Option<usize>,
    /// The tokens the mirror knows, oldest first.
    pub(crate) tokens: VecDeque<TokenId>,
    /// What kind of place it is: ordinary, a subnet place, or the place
    /// this net has for a port of one of its subnet places, named by the
    /// pair of that subnet place and the port's own name (DESIGN §3.12).
    pub(crate) kind: PlaceKind,
    /// Whether this net's definition marks it a port: the port seen from
    /// inside its subnet.
    pub(crate) port: bool,
    /// For a subnet place, its subnet as a token's net is listed: its
    /// nested id, path, template and the count of tokens inside.
    pub(crate) subnet: Option<NetRef>,
    /// For a port of a subnet place, the port's place in its subnet's own
    /// ids, when the source gives them: what the subnet's events name it
    /// by. A net in process gives them; the protocol names a port by its
    /// name, and a remote mirror leaves this `None`.
    pub(crate) port_in: Option<PlaceId>,
    /// The group it is in, or `None`; always `None` for the place this net
    /// has for a port of one of its subnet places.
    pub(crate) group: Option<String>,
}

impl RemotePlace {
    /// An ordinary place called `name`, empty, with nothing else known.
    pub(crate) fn named(name: String) -> Self {
        Self {
            name,
            type_name: None,
            serializable: false,
            nested: false,
            stepping: None,
            key_names: Vec::new(),
            style: None,
            count: 0,
            matching: None,
            tokens: VecDeque::new(),
            kind: PlaceKind::Ordinary,
            port: false,
            subnet: None,
            port_in: None,
            group: None,
        }
    }
}

/// One transition as the mirror knows it.
#[derive(Debug, Clone)]
pub(crate) struct RemoteTransition {
    pub(crate) name: String,
    pub(crate) enabled: bool,
    pub(crate) in_flight: bool,
    pub(crate) priority: Option<f64>,
    /// The runtime's `detail`, flattened into rows.
    pub(crate) detail: Vec<(String, String)>,
    /// The group it is in, or `None`.
    pub(crate) group: Option<String>,
}

/// One known token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteToken {
    pub(crate) place: PlaceId,
    pub(crate) label: String,
    /// The colour its runtime gave it, as the wire spells it (`#rrggbb`),
    /// which the view draws it with when it can read it.
    pub(crate) color: Option<String>,
    /// The nets it holds, as its last full listing (a state, a page, a
    /// `get_token`) gave them, their counts kept since by the `nested`
    /// notifications. `None` for a token that holds none, and for one that
    /// arrived by a notification, which carries no `nets` (protocol §12.2),
    /// until a read brings them.
    pub(crate) nets: Option<Vec<NetRef>>,
    /// Its keys, as the last entry that listed it gave them, or `None` when
    /// none did (its place declares none).
    pub(crate) keys: Option<Keys>,
}

/// What a `nested` notification came to for the net shown (DESIGN §3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Touch {
    /// No token the mirror knows holds that net.
    Nobody,
    /// The token holding it: its inner net changed, and its count is kept.
    Held(TokenId),
    /// The token holding it, whose count can no longer be told from the
    /// events (the inner net was replaced wholesale): read it again.
    Lost(TokenId),
}

/// What applying a notification did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Applied {
    /// How many events it queued for the view.
    pub(crate) queued: usize,
}

/// What known of a token a port's change carries for it, when the
/// notification that tells the change does not: a token a failed firing put
/// back, read from the mirror that saw it put back. Its label, colour and
/// keys.
pub(crate) type Known = (String, Option<String>, Option<BTreeMap<String, KeyValue>>);

/// One change of a port place, as a notification of the net on one side of
/// the port tells it, to be applied to the mirror of the net on the other
/// side (protocol §12.7, "One place, two views").
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Change {
    /// A token left the place.
    Took,
    /// A token came into the place, at its back.
    Put {
        label: String,
        color: Option<String>,
        keys: Option<BTreeMap<String, KeyValue>>,
    },
    /// A failed firing put back what it took, at the front, with the id it
    /// had: known, or `None` when nothing told what the token is, which
    /// pages the place.
    PutBack { known: Option<Known> },
    /// A token there changed in place.
    Changed {
        label: Option<String>,
        color: Option<String>,
        keys: Option<BTreeMap<String, KeyValue>>,
    },
    /// A token the connection's filter hides came or went (`kind` as a
    /// `hidden` says it): only the count moves.
    Hidden { kind: String },
}

/// A change of a port place in the ids of the mirror it is applied to:
/// the place, and the token's wire id (none for a hidden token's).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Told {
    pub(crate) place: PlaceId,
    pub(crate) id: Option<String>,
    pub(crate) change: Change,
}

/// Every change a state notification made to the places it names, in the
/// order it tells them, each with the place's name as the notification
/// gives it and the token's wire id: what a port place, whose changes the
/// net on its other side must take too, is read from. A launched firing
/// took its consumed tokens, a landing put its produced ones, a failure
/// that restored put them back, and a failure that did not changed
/// nothing it had not already (protocol §12.7).
pub(crate) fn changes(notification: &Notification) -> Vec<(PlaceName, Option<String>, Change)> {
    let took = |entries: &[wire::Consumed]| {
        entries
            .iter()
            .map(|entry| (entry.place.clone(), Some(entry.id.clone()), Change::Took))
            .collect::<Vec<_>>()
    };
    let put = |entries: &[wire::Produced]| {
        entries
            .iter()
            .map(|entry| {
                (
                    entry.place.clone(),
                    Some(entry.id.clone()),
                    Change::Put {
                        label: entry.label.clone(),
                        color: entry.color.clone(),
                        keys: entry.keys.clone(),
                    },
                )
            })
            .collect::<Vec<_>>()
    };
    match notification {
        Notification::Fired {
            consumed, produced, ..
        } => [took(consumed), put(produced)].concat(),
        Notification::Launched { consumed, .. } => took(consumed),
        Notification::Distributed { produced, .. } => put(produced),
        Notification::Failed {
            restored: true,
            consumed,
            ..
        } => consumed
            .iter()
            .map(|entry| {
                (
                    entry.place.clone(),
                    Some(entry.id.clone()),
                    Change::PutBack { known: None },
                )
            })
            .collect(),
        Notification::Added {
            place,
            port,
            id,
            label,
            color,
            keys,
            ..
        } => vec![(
            PlaceName::of(place, port.as_deref()),
            Some(id.clone()),
            Change::Put {
                label: label.clone(),
                color: color.clone(),
                keys: keys.clone(),
            },
        )],
        Notification::Removed {
            place, port, id, ..
        } => vec![(
            PlaceName::of(place, port.as_deref()),
            Some(id.clone()),
            Change::Took,
        )],
        Notification::Mutated {
            place,
            port,
            id,
            label,
            color,
            keys,
            ..
        } => vec![(
            PlaceName::of(place, port.as_deref()),
            Some(id.clone()),
            Change::Changed {
                label: label.clone(),
                color: color.clone(),
                keys: keys.clone(),
            },
        )],
        Notification::Hidden {
            kind, place, port, ..
        } => vec![(
            PlaceName::of(place, port.as_deref()),
            None,
            Change::Hidden { kind: kind.clone() },
        )],
        _ => Vec::new(),
    }
}

/// How many tokens an event of a net put into the net's own places, less
/// those it took out (DESIGN §3.5): `added` one more, `removed` one fewer,
/// `fired` its produced less its consumed, `launched` its consumed fewer,
/// `distributed` its produced more, a `failed` that restored its consumed
/// back; nothing else moves it. An entry that names a port of one of the
/// net's own subnet places, by its pair, is left out: those tokens are that
/// subnet's, counted in its own entry (protocol §12.7). `None` for an inner
/// `reloaded`, which says the net was replaced wholesale.
fn inside_delta(event: &Notification) -> Option<isize> {
    let own_consumed = |entries: &[wire::Consumed]| {
        entries
            .iter()
            .filter(|entry| entry.place.port.is_none())
            .count() as isize
    };
    let own_produced = |entries: &[wire::Produced]| {
        entries
            .iter()
            .filter(|entry| entry.place.port.is_none())
            .count() as isize
    };
    Some(match event {
        Notification::Added { port: None, .. } => 1,
        Notification::Removed { port: None, .. } => -1,
        Notification::Fired {
            consumed, produced, ..
        } => own_produced(produced) - own_consumed(consumed),
        Notification::Launched { consumed, .. } => -own_consumed(consumed),
        Notification::Distributed { produced, .. } => own_produced(produced),
        Notification::Failed {
            restored: true,
            consumed,
            ..
        } => own_consumed(consumed),
        Notification::Reloaded { .. } => return None,
        _ => 0,
    })
}

/// Why a notification could not be applied in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gap {
    /// It was beyond the next version. Nothing was applied.
    Version { expected: u64, got: u64 },
    /// It named tokens the mirror does not know, in the places given. The
    /// rest of it was applied and the version moved; the places need paging.
    UnknownTokens(Vec<(PlaceId, String)>),
    /// It named a place or transition this generation does not have.
    /// Nothing was applied.
    UnknownName(String),
    /// It carried a token id that is not a decimal integer. Nothing was
    /// applied.
    BadId(String),
}

impl fmt::Display for Gap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Gap::Version { expected, got } => {
                write!(f, "expected marking version {expected}, got {got}")
            }
            Gap::UnknownTokens(tokens) => {
                let ids: Vec<&str> = tokens.iter().map(|(_, id)| id.as_str()).collect();
                write!(f, "unknown token ids {}", ids.join(", "))
            }
            Gap::UnknownName(name) => write!(f, "no place or transition named {name:?}"),
            Gap::BadId(id) => write!(f, "token id {id:?} is not a decimal integer"),
        }
    }
}

/// The mirrored net.
///
/// A net with subnet places (DESIGN §3.12) has a place of its own for each
/// port of each of them, whose tokens are the subnet's, under the subnet's
/// ids, which may equal the ids of this net's own tokens. So a port is
/// named by its pair, its subnet place and its own name
/// ([`port_id`](Mirror::port_id)), and its tokens are kept apart from this
/// net's own, by their subnet place and their id: every read and write of
/// a token goes through the place it is in, and the two can never be taken
/// for each other.
#[derive(Debug, Clone, Default)]
pub(crate) struct Mirror {
    pub(crate) places: Vec<RemotePlace>,
    /// This net's own places by name; a port is not among them.
    place_ids: HashMap<String, PlaceId>,
    /// The places this net has for ports, by their subnet place and the
    /// port's own name.
    port_ids: HashMap<(PlaceId, String), PlaceId>,
    pub(crate) transitions: Vec<RemoteTransition>,
    transition_ids: HashMap<String, TransitionId>,
    /// The tokens of this net's own places.
    pub(crate) tokens: HashMap<TokenId, RemoteToken>,
    /// The tokens of the ports of its subnet places, by subnet place and
    /// id: ids the subnets mint.
    port_tokens: HashMap<(PlaceId, TokenId), RemoteToken>,
    /// The tokens a launched firing took, by transition, so that a failure
    /// that restores them can put them back with their labels.
    airborne: HashMap<TransitionId, Vec<(TokenId, RemoteToken)>>,
    fireable: HashSet<TransitionId>,
    /// Moves whenever the fireable set does, which the version alone does
    /// not say: a `fireable` notification leaves the version where it is.
    pub(crate) fireable_stamp: u64,
    pub(crate) edges: Vec<EdgeInfo>,
    /// The controls the net declares, in declaration order, read as the
    /// core's kinds (DESIGN §3.11).
    pub(crate) controls: Vec<ControlInfo>,
    /// The net's groups, in declared order (DESIGN §3.13): what its places
    /// and transitions are drawn under. Its subnets and the nets its tokens
    /// hold have their own, in their own mirrors.
    pub(crate) groups: Vec<String>,
    /// Whether the net's definition declares it open: the topology's
    /// `open`, or [`Net::is_open`] for a net in process (DESIGN §3.17).
    pub(crate) open: bool,
    /// Whether the net is closed, so that from outside it tokens land only
    /// at its ports: a topology with no `open`
    /// ([`wire::Topology::is_closed`]), or [`Net::is_closed`] for a net in
    /// process (DESIGN §3.17).
    pub(crate) closed: bool,
    pub(crate) generation: u64,
    pub(crate) marking_version: u64,
    pub(crate) running: bool,
    pub(crate) progress: wire::Progress,
    pub(crate) runtime: Option<String>,
    pub(crate) net_name: Option<String>,
    /// For an inner net: its path and template, as its state said.
    pub(crate) path: Option<Vec<PathStep>>,
    pub(crate) template: Option<String>,
    /// Which known token holds each inner net, by nested id, with the place
    /// it is in.
    holders: HashMap<String, (PlaceId, TokenId)>,
    /// Tokens whose inner counts changed with no event of their own, for the
    /// view to read again; drained by the view.
    pub(crate) touched: Vec<TokenId>,
    /// Tokens whose nets must be read: put into a nested place by a
    /// notification, which carries no `nets`, or put back by a failure
    /// after a body held them; drained by `RemoteNet`, which asks
    /// `get_token`.
    pub(crate) landed_nested: Vec<TokenId>,
    /// The nested ids of the nets held by tokens that left the mirror, with
    /// whether the token was removed from outside (and so took its nets
    /// with it) rather than taken by a firing, which may put it back;
    /// drained by `RemoteNet`, which follows up the inner views open on
    /// them (DESIGN §3.5).
    pub(crate) released: Vec<(String, bool)>,
    /// `(step_started_at, executing_transition)` of the last heartbeat.
    pub(crate) last_heartbeat: Option<(Option<String>, Option<String>)>,
    /// What the view has not drained yet.
    pub(crate) events: Vec<Event>,
    /// Whether the connection projects this net through a filter
    /// (protocol §13.4), so that a notification may leave hidden tokens out
    /// and the counts are kept by the rules of DESIGN §3.6.
    pub(crate) projected: bool,
    /// Under a projection, a notification left the counts in doubt: a
    /// token crossed the filter, or a firing moved hidden tokens. Taken by
    /// `RemoteNet`, which counts again.
    pub(crate) doubt: bool,
    /// What the subnets of this net's subnet places did in this frame, as
    /// this net sees it (DESIGN §3.12): a firing inside one, at whatever
    /// depth, and the ports it took from and put into, for the view to
    /// flash the box and light the ports. `RemoteNet` fills it from the
    /// subnets' `nested` notifications and forgets it at the start of the
    /// next frame; whatever draws this net reads it, never drains it. A net
    /// in process says the same with `Event::Subnet`, so a mirror of one
    /// keeps none.
    pub(crate) subnet_activity: Vec<SubnetActivity>,
}

/// A place's style as the core's (protocol §5.1), or `None`, with a
/// warning, for a fill this version does not know.
fn place_style(place: &str, style: &wire::PlaceStyle) -> Option<PlaceStyle> {
    match style.fill.as_deref() {
        Some("token") => Some(PlaceStyle::fill_token()),
        other => {
            warn!(
                "ignored the style of place {place:?}: its fill {other:?} is not one this viewer knows"
            );
            None
        }
    }
}

/// A place's `stepping` (protocol §12.3) as the core's rule, or `None`,
/// with a warning, for a name this version does not know: the place is
/// shown without a rule, the net loads.
fn stepping(place: &str, rule: &str) -> Option<Stepping> {
    match rule {
        "inner_first" => Some(Stepping::InnerFirst),
        "take_turns" => Some(Stepping::TakeTurns),
        "outer_first" => Some(Stepping::OuterFirst),
        "passive" => Some(Stepping::Passive),
        other => {
            warn!(
                "ignored the stepping rule of place {place:?}: {other:?} is not one this viewer knows"
            );
            None
        }
    }
}

/// A place of a topology, or a port in a subnet place's `ports`, as an
/// ordinary place's record, with nothing in it yet.
fn remote_place(place: wire::Place) -> RemotePlace {
    let style = place
        .style
        .as_ref()
        .and_then(|style| place_style(&place.name, style));
    let rule = place
        .stepping
        .as_deref()
        .and_then(|rule| stepping(&place.name, rule));
    RemotePlace {
        type_name: place.type_name,
        serializable: place.serializable,
        nested: place.nested,
        stepping: rule,
        key_names: place.key_names,
        style,
        port: place.port,
        group: place.group,
        ..RemotePlace::named(place.name)
    }
}

/// Reads a wire token id.
pub(crate) fn token_id(id: &str) -> Result<TokenId, Gap> {
    id.parse::<u64>()
        .map(TokenId::new)
        .map_err(|_| Gap::BadId(id.to_string()))
}

/// An input edge's kind; anything this version does not know is a plain
/// edge (protocol §5.1).
fn edge_kind(kind: Option<&str>) -> EdgeKind {
    match kind {
        Some("take_all") => EdgeKind::TakeAll,
        Some("snapshot") => EdgeKind::Snapshot,
        Some("mutate") => EdgeKind::Mutate,
        Some("take_where") => EdgeKind::TakeWhere,
        Some("mutate_where") => EdgeKind::MutateWhere,
        Some("drain") => EdgeKind::Drain,
        Some("survey") => EdgeKind::Survey,
        Some("read") => EdgeKind::Read,
        Some("read_where") => EdgeKind::ReadWhere,
        Some("read_all") => EdgeKind::ReadAll,
        _ => EdgeKind::Take,
    }
}

/// A `detail` value as key and value rows: one level of an object, scalars
/// printed plainly and anything nested as compact JSON. Anything that is
/// not an object is one row under `detail`.
pub(crate) fn detail_rows(detail: Option<&Value>) -> Vec<(String, String)> {
    match detail {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(key, value)| (key.clone(), plain(value)))
            .collect(),
        Some(other) => vec![("detail".to_string(), plain(other))],
    }
}

/// A JSON value as text: a string without its quotes, anything else as
/// compact JSON.
fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

impl Mirror {
    /// A mirror of a whole state, or why it cannot be one (a reason to
    /// close the connection).
    pub(crate) fn from_state(state: State) -> Result<Mirror, String> {
        let mut mirror = Mirror {
            generation: state.generation,
            marking_version: state.marking_version,
            running: state.running,
            progress: state.progress,
            runtime: Some(state.runtime),
            net_name: Some(state.net),
            path: state.path,
            template: state.template,
            open: state.topology.open,
            closed: state.topology.is_closed(),
            groups: state.topology.groups,
            ..Mirror::default()
        };
        // A subnet place, and right after it the places this net has for
        // its ports, each named by its pair (protocol §12.7).
        for mut place in state.topology.places {
            let id = PlaceId::new(index(mirror.places.len())?);
            if mirror.place_ids.insert(place.name.clone(), id).is_some() {
                return Err(format!("the state names two places {:?}", place.name));
            }
            let ports = std::mem::take(&mut place.ports);
            let subnet = place.subnet;
            let kind = if subnet {
                PlaceKind::Subnet
            } else {
                PlaceKind::Ordinary
            };
            mirror.places.push(RemotePlace {
                kind,
                ..remote_place(place)
            });
            if !subnet {
                continue;
            }
            let owner = mirror.places[id.index() as usize].name.clone();
            for port in ports {
                let window = PlaceId::new(index(mirror.places.len())?);
                if mirror
                    .port_ids
                    .insert((id, port.name.clone()), window)
                    .is_some()
                {
                    return Err(format!(
                        "the state names two ports {:?} of {owner:?}",
                        port.name
                    ));
                }
                mirror.places.push(RemotePlace {
                    kind: PlaceKind::Port(id),
                    // Seen from out here, the port is the subnet's, and
                    // so is any group it is in: it goes where its box goes.
                    port: false,
                    group: None,
                    ..remote_place(port)
                });
            }
        }
        for (i, transition) in state.topology.transitions.into_iter().enumerate() {
            let id = TransitionId::new(index(i)?);
            if mirror
                .transition_ids
                .insert(transition.name.clone(), id)
                .is_some()
            {
                return Err(format!(
                    "the state names two transitions {:?}",
                    transition.name
                ));
            }
            let live = state.transitions.get(&transition.name);
            if live.is_some_and(|t| t.fireable) {
                mirror.fireable.insert(id);
            }
            mirror.transitions.push(RemoteTransition {
                detail: detail_rows(transition.detail.as_ref()),
                group: transition.group,
                name: transition.name,
                enabled: live.is_none_or(|t| t.enabled),
                in_flight: live.is_some_and(|t| t.in_flight),
                priority: live.and_then(|t| t.priority),
            });
        }
        mirror.controls = state
            .topology
            .controls
            .into_iter()
            .filter_map(|control| mirror.control(control))
            .collect();
        for edge in &state.topology.edges {
            match mirror.edge(edge) {
                Some(edge) => mirror.edges.push(edge),
                None => warn!(
                    "skipped an edge between {:?} and {:?} that the net does not have",
                    edge.place, edge.transition
                ),
            }
        }
        for (name, marking) in state.marking.places {
            let Some(&place) = mirror.place_ids.get(&name) else {
                warn!("skipped the marking of {name:?}, which is not a place of the net");
                continue;
            };
            let is_subnet = mirror
                .place(place)
                .is_some_and(|record| record.kind == PlaceKind::Subnet);
            if !is_subnet {
                mirror.install_marking(place, &name, marking);
                continue;
            }
            // A subnet place holds no tokens: its subnet, and its ports'.
            for (port, tokens) in marking.ports {
                match mirror.port_id(place, &port) {
                    Some(window) => mirror.install_marking(window, &port, tokens),
                    None => warn!("skipped the marking of {port:?}, which is no port of {name:?}"),
                }
            }
            if let Some(record) = mirror.place_mut(place) {
                record.subnet = marking.subnet.map(|subnet| NetRef {
                    name: name.clone(),
                    ..subnet
                });
            }
        }
        // A whole state is drawn from scratch: nothing to redraw.
        mirror.touched.clear();
        Ok(mirror)
    }

    /// Lists a place's tokens as a state's marking gives them, and takes
    /// its true count, which the listed tokens may fall short of, and under
    /// a projection how many match.
    fn install_marking(&mut self, place: PlaceId, name: &str, marking: wire::PlaceMarking) {
        for token in marking.tokens {
            let Ok(id) = token_id(&token.id) else {
                warn!(
                    "skipped token {:?} in {name:?}: its id is not a decimal integer",
                    token.id
                );
                continue;
            };
            let keys = self.keys_of(place, token.keys);
            self.put_back(place, id, token.label, token.color, keys);
            self.set_nets(place, id, token.nets);
        }
        if let Some(record) = self.place_mut(place) {
            record.count = marking.count;
            record.matching = marking.matching;
        }
    }

    /// A mirror of a net in process, read whole: what an inner view of a
    /// net in process draws from, kept so that it can still be drawn while
    /// a body holds the token whose net it is (DESIGN §3.5). Its tokens
    /// carry the colours their places' styles give them, its version is
    /// the net's state counter and its firings the net's count; `name` is
    /// the net's name within its token.
    pub(crate) fn from_local(net: &Net, name: &str) -> Mirror {
        let mut mirror = Mirror {
            generation: 1,
            marking_version: net.state_counter(),
            net_name: Some(name.to_string()),
            template: crate::reader::local_template(net),
            open: net.is_open(),
            closed: net.is_closed(),
            ..Mirror::default()
        };
        mirror.progress.step_count = net.fired_count();
        for (id, info) in net.places() {
            let kind = crate::reader::kind_of(&info);
            // A port is named by its pair: two subnet places built from one
            // template have ports of the same names.
            match kind {
                PlaceKind::Port(subnet) => {
                    mirror.port_ids.insert((subnet, info.name.to_string()), id);
                }
                _ => {
                    mirror.place_ids.insert(info.name.to_string(), id);
                }
            }
            // The record goes in first, so that its tokens are kept by the
            // kind of place they are in.
            mirror.places.push(RemotePlace {
                type_name: Some(info.type_name.to_string()),
                serializable: info.serializable,
                nested: info.nested,
                stepping: info.stepping,
                key_names: info.key_names.iter().map(|name| name.to_string()).collect(),
                style: info.style,
                count: info.count,
                kind,
                port: info.port,
                subnet: net.subnet(id).map(|subnet| NetRef {
                    name: info.name.to_string(),
                    nested_id: subnet.id().to_string(),
                    path: Vec::new(),
                    template: crate::reader::local_template(subnet),
                    count: crate::reader::tokens_in(subnet),
                }),
                port_in: crate::reader::port_in(net, id),
                group: info.group.map(str::to_string),
                ..RemotePlace::named(info.name.to_string())
            });
            let tokens: VecDeque<TokenId> = net.tokens(id).map(|(token, _)| token).collect();
            for &token in &tokens {
                let nets = net.nested(id, token).map(|nets| {
                    nets.into_iter()
                        .map(|(name, inner)| NetRef {
                            name: name.to_string(),
                            nested_id: inner.id().to_string(),
                            path: Vec::new(),
                            template: crate::reader::local_template(inner),
                            count: crate::reader::tokens_in(inner),
                        })
                        .collect::<Vec<_>>()
                });
                let known = RemoteToken {
                    place: id,
                    label: net.label(id, token).unwrap_or_default(),
                    color: net
                        .style(id, token)
                        .and_then(|style| style.colour)
                        .map(|colour| colour.to_string()),
                    nets: nets.filter(|nets| !nets.is_empty()),
                    keys: net.keys(id, token),
                };
                mirror.index(token, &known);
                mirror.insert_known(token, known);
            }
            if let Some(record) = mirror.place_mut(id) {
                record.tokens = tokens;
            }
        }
        for (id, info) in net.transitions() {
            mirror.transition_ids.insert(info.name.to_string(), id);
            mirror.transitions.push(RemoteTransition {
                name: info.name.to_string(),
                enabled: info.enabled,
                in_flight: info.in_flight,
                priority: crate::reader::local_priority(net, id),
                detail: Vec::new(),
                group: info.group.map(str::to_string),
            });
        }
        mirror.fireable = net.fireable().into_iter().collect();
        mirror.edges = net.edges().collect();
        mirror.controls = ControlInfo::of_net(net);
        mirror.groups = net.groups().map(str::to_string).collect();
        mirror
    }

    /// A control of the topology as the core's kinds (protocol §5.1), or
    /// `None`, with a warning, for a kind or an action this version does
    /// not know: the control is dropped, the net loads. A node the net does
    /// not have is no node; a name both a place and a transition have is
    /// read by the action, a transition for `fire` and `enable`, a place
    /// otherwise.
    fn control(&self, control: wire::Control) -> Option<ControlInfo> {
        let config = control.config.unwrap_or_default();
        let kind = match control.kind.as_str() {
            "button" => ControlKind::Button,
            "toggle" => ControlKind::Toggle,
            "slider" => {
                let start = config.start.unwrap_or(0.0);
                let stop = config.stop.unwrap_or(100.0).max(start);
                let step = config
                    .step
                    .filter(|step| step.is_finite() && *step > 0.0)
                    .unwrap_or_else(|| ((stop - start) / 100.0).max(f64::EPSILON));
                ControlKind::Slider { start, stop, step }
            }
            "select" => ControlKind::Select {
                options: config
                    .options
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|option| option.as_str().map(str::to_string))
                    .collect(),
            },
            "text" => ControlKind::Text {
                placeholder: config.placeholder.clone(),
            },
            other => {
                warn!(
                    "skipped control {:?}: its kind {other:?} is not one this viewer knows",
                    control.name
                );
                return None;
            }
        };
        let action = match control.action.as_deref() {
            None => None,
            Some("inject") => Some(Action::Inject),
            Some("fire") => Some(Action::Fire),
            Some("enable") => Some(Action::Enable),
            Some(other) => {
                warn!(
                    "skipped control {:?}: its action {other:?} is not one this viewer knows",
                    control.name
                );
                return None;
            }
        };
        let node = control.node.as_deref().and_then(|name| {
            let place = self.place_ids.get(name).copied().map(Node::Place);
            let transition = self.transition_ids.get(name).copied().map(Node::Transition);
            let found = match action {
                Some(Action::Fire | Action::Enable) => transition.or(place),
                _ => place.or(transition),
            };
            if found.is_none() {
                warn!(
                    "control {:?} names {name:?}, which is not a place or a transition of the net",
                    control.name
                );
            }
            found
        });
        let initial = match (&kind, config.value) {
            (ControlKind::Toggle, Some(serde_json::Value::Bool(on))) => {
                Some(ControlValue::Bool(on))
            }
            (ControlKind::Slider { .. }, Some(value)) => value.as_f64().map(ControlValue::Number),
            (ControlKind::Select { .. }, Some(serde_json::Value::String(option))) => {
                Some(ControlValue::Text(option))
            }
            _ => None,
        };
        Some(ControlInfo {
            label: control.label.unwrap_or_else(|| control.name.clone()),
            name: control.name,
            kind,
            node,
            action,
            initial,
        })
    }

    /// An edge of the topology as the core's, or `None` if it names a node
    /// the net does not have or a direction this version does not know. A
    /// keyed edge carries its filter (protocol §13.5); a filter on any other
    /// kind is not the core's to carry, and is dropped. An input edge
    /// carries the ports it says it reaches, as the wire names them (§5.1),
    /// none when it names none.
    fn edge(&self, edge: &wire::Edge) -> Option<EdgeInfo> {
        let place = self
            .resolve_name(&PlaceName::of(&edge.place, edge.port.as_deref()))
            .ok()?;
        let transition = *self.transition_ids.get(&edge.transition)?;
        match edge.direction.as_str() {
            "in" => {
                let kind = edge_kind(edge.kind.as_deref());
                let filter = match &edge.filter {
                    Some(filter) if kind.is_keyed() => Some(self.filter(filter)),
                    _ => None,
                };
                Some(EdgeInfo::Input {
                    place,
                    transition,
                    kind,
                    filter,
                    reaches: edge.reaches.clone(),
                })
            }
            "out" => Some(EdgeInfo::Output {
                transition,
                place,
                slot: edge.slot.unwrap_or(0),
            }),
            _ => None,
        }
    }

    /// A wire filter as the core's: places by name, and ports by their
    /// pairs, become ids, a name the net does not have is dropped (with a
    /// warning), a clause with `input` chooses by that input's key
    /// ([`Clause::IsInput`]), and a clause with none of `values`, `param`
    /// and `input` accepts nothing.
    ///
    /// A clause whose `input` names a place the net does not have is
    /// dropped with a warning, as such a name in `places` is: the edge
    /// keeps its other clauses, and none is made up in its place.
    pub(crate) fn filter(&self, filter: &wire::Filter) -> Filter {
        let clauses = filter
            .clauses
            .iter()
            .filter_map(
                |clause| match (&clause.input, &clause.values, &clause.param) {
                    (Some(input), _, _) => self.input_clause(&clause.key, input),
                    (None, None, Some(param)) => Some(Clause::IsParam {
                        key: clause.key.clone(),
                        param: param.clone(),
                    }),
                    (None, values, _) => Some(Clause::In {
                        key: clause.key.clone(),
                        values: values.clone().unwrap_or_default(),
                    }),
                },
            )
            .collect();
        let places = filter.places.as_ref().map(|names| {
            names
                .iter()
                .filter_map(|name| {
                    let id = self.resolve_name(name).ok();
                    if id.is_none() {
                        warn!("a filter names {name}, which is not a place of the net");
                    }
                    id
                })
                .collect()
        });
        Filter {
            clauses,
            places,
            prefix: filter.prefix.clone(),
        }
    }

    /// A clause on `key` that chooses by another input as the core's, its
    /// source by id; `None`, with a warning, for a source the net does not
    /// have.
    fn input_clause(&self, key: &str, input: &wire::InputKey) -> Option<Clause> {
        let name = input.place_name();
        match self.resolve_name(&name) {
            Ok(place) => Some(Clause::IsInput {
                key: key.to_string(),
                input: InputKey {
                    place,
                    key: input.key.clone(),
                    net: None,
                },
            }),
            Err(_) => {
                warn!(
                    "ignored the clause on {key:?} of a filter, whose input {name} is not a \
                     place of the net"
                );
                None
            }
        }
    }

    /// A core filter in the protocol's shape (§13.2), places by name and a
    /// port by its pair (§12.7), for a request that carries one (`query`,
    /// `set_filter`). A place this net does not have is left out, and so is
    /// a clause that chooses by such a place.
    ///
    /// A clause that chooses by another input is written as a keyed edge's
    /// filter has it, `{key, input: {place, port?, key}}` (§13.5). The
    /// viewer's own token filter never holds one; a filter from code that
    /// does reaches the runner whole, and the runner refuses it with
    /// `invalid_params` and says why.
    pub(crate) fn filter_json(&self, filter: &Filter) -> Value {
        let clauses: Vec<Value> = filter
            .clauses
            .iter()
            .filter_map(|clause| match clause {
                Clause::In { key, values } => Some(serde_json::json!({
                    "key": key,
                    "values": values.iter().map(wire::key_value_json).collect::<Vec<_>>(),
                })),
                Clause::IsParam { key, param } => {
                    Some(serde_json::json!({ "key": key, "param": param }))
                }
                Clause::IsInput { key, input } => self.wire_name(input.place).map(|name| {
                    let mut source = serde_json::json!({ "place": name.place, "key": input.key });
                    if let Some(port) = name.port {
                        source["port"] = Value::String(port);
                    }
                    serde_json::json!({ "key": key, "input": source })
                }),
                // A clause this version does not know cannot be written.
                _ => None,
            })
            .collect();
        let mut json = serde_json::json!({ "clauses": clauses });
        if let Some(places) = &filter.places {
            let names: Vec<Value> = places
                .iter()
                .filter_map(|place| self.wire_name(*place).map(|name| name.json()))
                .collect();
            json["places"] = Value::Array(names);
        }
        if let Some(prefix) = &filter.prefix {
            json["prefix"] = Value::String(prefix.clone());
        }
        json
    }

    /// A token's keys from the wire as the core's [`Keys`]: in the order the
    /// place declares them, then any other the entry carried, by name.
    /// `None` when the entry carried none.
    pub(crate) fn keys_of(
        &self,
        place: PlaceId,
        wire: Option<BTreeMap<String, KeyValue>>,
    ) -> Option<Keys> {
        let mut wire = wire?;
        let declared = self.place(place).map_or(&[][..], |p| &p.key_names[..]);
        let mut keys: Vec<(&'static str, KeyValue)> = Vec::with_capacity(wire.len());
        for name in declared {
            if let Some(value) = wire.remove(name) {
                keys.push((intern(name), value));
            }
        }
        keys.extend(wire.into_iter().map(|(name, value)| (intern(&name), value)));
        Some(keys.into_iter().collect())
    }

    /// A place of this net's own by name; a port's name alone finds
    /// nothing.
    pub(crate) fn place_id(&self, name: &str) -> Result<PlaceId, Gap> {
        self.place_ids
            .get(name)
            .copied()
            .ok_or_else(|| Gap::UnknownName(name.to_string()))
    }

    /// A place as an entry names it: one of this net's own by its name, or
    /// a port by its pair (protocol §12.7).
    pub(crate) fn resolve_name(&self, name: &PlaceName) -> Result<PlaceId, Gap> {
        let place = self.place_id(&name.place)?;
        match &name.port {
            None => Ok(place),
            Some(port) => self
                .port_id(place, port)
                .ok_or_else(|| Gap::UnknownName(name.to_string())),
        }
    }

    /// How the wire names a place of this net: by its name, or a port by
    /// its subnet place and its own name.
    pub(crate) fn wire_name(&self, place: PlaceId) -> Option<PlaceName> {
        let record = self.place(place)?;
        Some(match record.kind {
            PlaceKind::Port(subnet) => {
                PlaceName::port(self.place(subnet)?.name.clone(), record.name.clone())
            }
            _ => PlaceName::own(record.name.clone()),
        })
    }

    /// The subnet place whose subnet has the nested id `nested_id`, if this
    /// net has it.
    pub(crate) fn subnet_place_of(&self, nested_id: &str) -> Option<PlaceId> {
        self.places
            .iter()
            .position(|record| {
                record.kind == PlaceKind::Subnet
                    && record
                        .subnet
                        .as_ref()
                        .is_some_and(|subnet| subnet.nested_id == nested_id)
            })
            .and_then(|at| u32::try_from(at).ok())
            .map(PlaceId::new)
    }

    /// A transition by name.
    pub(crate) fn transition_id(&self, name: &str) -> Result<TransitionId, Gap> {
        self.transition_ids
            .get(name)
            .copied()
            .ok_or_else(|| Gap::UnknownName(name.to_string()))
    }

    /// The same net kept as a shape for the history to draw it from
    /// (DESIGN §3.14): its places, transitions, edges, groups and subnets,
    /// each place's count as read, and nothing that is the live net's: no
    /// token, no control, no event, nothing in flight, nothing pending.
    pub(crate) fn kept_shape(&self) -> Mirror {
        let mut kept = self.clone();
        kept.tokens.clear();
        kept.port_tokens.clear();
        kept.airborne.clear();
        kept.holders.clear();
        kept.controls.clear();
        kept.events.clear();
        kept.touched.clear();
        kept.landed_nested.clear();
        kept.released.clear();
        kept.subnet_activity.clear();
        kept.fireable.clear();
        kept.doubt = false;
        kept.running = false;
        kept.last_heartbeat = None;
        for place in &mut kept.places {
            place.tokens.clear();
            place.matching = None;
        }
        for transition in &mut kept.transitions {
            transition.in_flight = false;
        }
        kept
    }

    /// About how many bytes a kept shape holds: what the history's budget
    /// counts for it.
    pub(crate) fn shape_bytes(&self) -> usize {
        let places: usize = self
            .places
            .iter()
            .map(|place| 160 + place.name.len() + place.type_name.as_ref().map_or(0, String::len))
            .sum();
        let transitions: usize = self
            .transitions
            .iter()
            .map(|transition| 96 + transition.name.len())
            .sum();
        std::mem::size_of::<Mirror>() + places + transitions + self.edges.len() * 64
    }

    /// A place's record.
    pub(crate) fn place(&self, place: PlaceId) -> Option<&RemotePlace> {
        self.places.get(place.index() as usize)
    }

    fn place_mut(&mut self, place: PlaceId) -> Option<&mut RemotePlace> {
        self.places.get_mut(place.index() as usize)
    }

    /// The place this net has for the port called `port` of the subnet
    /// place `subnet`: a port is named by the pair, never by its name
    /// alone, as the protocol's `{place, port}` names it (§12.7).
    pub(crate) fn port_id(&self, subnet: PlaceId, port: &str) -> Option<PlaceId> {
        self.port_ids.get(&(subnet, port.to_string())).copied()
    }

    /// The place this net has for the port that is the place `inner` of the
    /// subnet of `subnet`, in the subnet's own ids, when the source gave
    /// them.
    pub(crate) fn window_of(&self, subnet: PlaceId, inner: PlaceId) -> Option<PlaceId> {
        self.places
            .iter()
            .position(|record| {
                record.kind == PlaceKind::Port(subnet) && record.port_in == Some(inner)
            })
            .and_then(|at| u32::try_from(at).ok())
            .map(PlaceId::new)
    }

    /// The subnet place whose ids the tokens of `place` carry: for a port,
    /// its subnet place; `None` for this net's own places.
    fn owner(&self, place: PlaceId) -> Option<PlaceId> {
        match self.place(place)?.kind {
            PlaceKind::Port(subnet) => Some(subnet),
            _ => None,
        }
    }

    /// What the mirror knows of `token`, if it knows it to be in `place`:
    /// one of this net's own tokens, or of a port, by the place it is in.
    fn record_of(&self, place: PlaceId, token: TokenId) -> Option<&RemoteToken> {
        match self.owner(place) {
            Some(subnet) => self.port_tokens.get(&(subnet, token)),
            None => self.tokens.get(&token),
        }
        .filter(|known| known.place == place)
    }

    /// The same, to change.
    fn record_of_mut(&mut self, place: PlaceId, token: TokenId) -> Option<&mut RemoteToken> {
        match self.owner(place) {
            Some(subnet) => self.port_tokens.get_mut(&(subnet, token)),
            None => self.tokens.get_mut(&token),
        }
        .filter(|known| known.place == place)
    }

    /// Keeps what is known of `token`, among the tokens of the net whose
    /// ids it carries; returns what was kept under that id before.
    fn insert_known(&mut self, token: TokenId, known: RemoteToken) -> Option<RemoteToken> {
        match self.owner(known.place) {
            Some(subnet) => self.port_tokens.insert((subnet, token), known),
            None => self.tokens.insert(token, known),
        }
    }

    /// Forgets `token`, if the mirror knows it to be in `place`, returning
    /// what was known of it.
    fn remove_known(&mut self, place: PlaceId, token: TokenId) -> Option<RemoteToken> {
        self.record_of(place, token)?;
        match self.owner(place) {
            Some(subnet) => self.port_tokens.remove(&(subnet, token)),
            None => self.tokens.remove(&token),
        }
    }

    /// A transition's record.
    pub(crate) fn transition(&self, transition: TransitionId) -> Option<&RemoteTransition> {
        self.transitions.get(transition.index() as usize)
    }

    fn transition_mut(&mut self, transition: TransitionId) -> Option<&mut RemoteTransition> {
        self.transitions.get_mut(transition.index() as usize)
    }

    /// `[place, id]` entries in the core's ids, a port's by its pair.
    fn resolve(&self, entries: &[wire::Consumed]) -> Result<Vec<(PlaceId, TokenId)>, Gap> {
        entries
            .iter()
            .map(|entry| Ok((self.resolve_name(&entry.place)?, token_id(&entry.id)?)))
            .collect()
    }

    /// Produced entries in the core's ids, with their labels, colours and
    /// keys.
    fn resolve_produced(&self, entries: &[wire::Produced]) -> Result<Vec<Arrival>, Gap> {
        entries
            .iter()
            .map(|entry| {
                let place = self.resolve_name(&entry.place)?;
                Ok(Arrival {
                    place,
                    token: token_id(&entry.id)?,
                    label: entry.label.clone(),
                    color: entry.color.clone(),
                    keys: self.keys_of(place, entry.keys.clone()),
                })
            })
            .collect()
    }

    /// Whether the mirror knows `token` to be in `place`.
    fn holds(&self, place: PlaceId, token: TokenId) -> bool {
        self.record_of(place, token).is_some()
    }

    /// Appends a token to the back of its place.
    fn put_back(
        &mut self,
        place: PlaceId,
        token: TokenId,
        label: String,
        color: Option<String>,
        keys: Option<Keys>,
    ) {
        if let Some(known) = self.record_of_mut(place, token) {
            known.label = label;
            known.color = color;
            if keys.is_some() {
                known.keys = keys;
            }
            return;
        }
        let Some(record) = self.place_mut(place) else {
            return;
        };
        record.tokens.push_back(token);
        record.count += 1;
        // Under a projection every token the mirror learns of matches.
        if let Some(matching) = record.matching.as_mut() {
            *matching += 1;
        }
        self.insert_known(
            token,
            RemoteToken {
                place,
                label,
                color,
                nets: None,
                keys,
            },
        );
    }

    /// Takes a token out of its place, returning what was known of it, or
    /// `None` if the mirror did not know it. The count drops either way:
    /// the net process says it left.
    fn take(&mut self, place: PlaceId, token: TokenId) -> Option<RemoteToken> {
        let known = self.holds(place, token);
        let record = self.place_mut(place)?;
        record.count = record.count.saturating_sub(1);
        if !known {
            return None;
        }
        if let Some(matching) = record.matching.as_mut() {
            *matching = matching.saturating_sub(1);
        }
        if let Some(at) = record.tokens.iter().position(|t| *t == token) {
            record.tokens.remove(at);
        }
        let known = self.remove_known(place, token)?;
        self.unindex(&known);
        Some(known)
    }

    /// Puts a token back at the front of its place.
    fn put_front(&mut self, token: TokenId, known: RemoteToken) {
        let place = known.place;
        let Some(record) = self.place_mut(place) else {
            return;
        };
        record.tokens.push_front(token);
        record.count += 1;
        if let Some(matching) = record.matching.as_mut() {
            *matching += 1;
        }
        self.index(token, &known);
        self.insert_known(token, known);
    }

    /// Records which token holds each of `known`'s inner nets.
    fn index(&mut self, token: TokenId, known: &RemoteToken) {
        for net in known.nets.iter().flatten() {
            if !net.nested_id.is_empty() {
                self.holders
                    .insert(net.nested_id.clone(), (known.place, token));
            }
        }
    }

    /// Notes that `known`, which left the mirror, held nets: removed from
    /// outside, or taken by a firing.
    fn release(&mut self, known: &RemoteToken, removed: bool) {
        for net in known.nets.iter().flatten() {
            if !net.nested_id.is_empty() {
                self.released.push((net.nested_id.clone(), removed));
            }
        }
    }

    /// Forgets which token held `known`'s inner nets.
    fn unindex(&mut self, known: &RemoteToken) {
        for net in known.nets.iter().flatten() {
            self.holders.remove(&net.nested_id);
        }
    }

    /// Sets the nets a token known to be in `place` holds, from a full
    /// listing of it: an empty list is none. The view reads its count again.
    pub(crate) fn set_nets(&mut self, place: PlaceId, token: TokenId, nets: Option<Vec<NetRef>>) {
        let Some(mut known) = self.remove_known(place, token) else {
            return;
        };
        self.unindex(&known);
        known.nets = nets.filter(|nets| !nets.is_empty());
        self.index(token, &known);
        self.insert_known(token, known);
        // A port's token has no count to read again out here.
        if self.owner(place).is_none() {
            self.landed_nested.retain(|t| *t != token);
            self.touched.push(token);
        }
    }

    /// The place one of this net's own tokens is in, if the mirror knows
    /// the token: what an answer naming a token by its id alone, a
    /// `get_token`, is about. A port's tokens are read through their
    /// subnet (protocol §12.7), so none of them is found here.
    pub(crate) fn place_of(&self, token: TokenId) -> Option<PlaceId> {
        self.tokens.get(&token).map(|known| known.place)
    }

    /// The nets a token holds, if it is in `place` and holds any the mirror
    /// knows of.
    pub(crate) fn inner_nets(&self, place: PlaceId, token: TokenId) -> Option<&[NetRef]> {
        self.record_of(place, token)
            .and_then(|known| known.nets.as_deref())
    }

    /// The tokens in all the nets a token holds, or `None` for a token that
    /// holds none the mirror knows of.
    pub(crate) fn inner_count(&self, place: PlaceId, token: TokenId) -> Option<usize> {
        self.inner_nets(place, token)
            .map(|nets| nets.iter().map(|net| net.count).sum())
    }

    /// The token the mirror knows to hold the inner net `nested_id`.
    pub(crate) fn holder(&self, nested_id: &str) -> Option<TokenId> {
        self.holders.get(nested_id).map(|&(_, token)| token)
    }

    /// Keeps the count of the inner net `nested_id` from one of its events,
    /// if a token the mirror knows holds it (DESIGN §3.5), or if it is the
    /// subnet of one of this net's subnet places (§3.12), by the rule of
    /// [`inside_delta`]: the tokens it put into the net's own places less
    /// those it took out, a port of one of that net's subnet places left to
    /// its subnet. An inner `reloaded` says the net was replaced wholesale,
    /// and a token's count can only be read again.
    pub(crate) fn apply_nested(&mut self, nested_id: &str, event: &Notification) -> Touch {
        let delta = inside_delta(event);
        // A hint, as a token's count is (protocol §12.7).
        if let (Some(delta), Some(subnet)) = (delta, self.subnet_place_of(nested_id))
            && delta != 0
            && let Some(net) = self
                .place_mut(subnet)
                .and_then(|record| record.subnet.as_mut())
        {
            net.count = net.count.saturating_add_signed(delta);
        }
        let Some(&(place, token)) = self.holders.get(nested_id) else {
            return Touch::Nobody;
        };
        // A port's token has no count out here, and its id is its subnet's:
        // it is read through the subnet, never through this net.
        let window = self.owner(place).is_some();
        let Some(delta) = delta else {
            return if window {
                Touch::Nobody
            } else {
                Touch::Lost(token)
            };
        };
        if delta != 0 {
            let net = self
                .record_of_mut(place, token)
                .and_then(|known| known.nets.as_mut())
                .and_then(|nets| nets.iter_mut().find(|net| net.nested_id == nested_id));
            if let Some(net) = net {
                net.count = net.count.saturating_add_signed(delta);
                if !window {
                    self.touched.push(token);
                }
            }
        }
        if window {
            Touch::Nobody
        } else {
            Touch::Held(token)
        }
    }

    /// Records the fireable set a `fireable` notification sent.
    pub(crate) fn set_fireable(&mut self, names: &[String]) {
        self.fireable = names
            .iter()
            .filter_map(|name| self.transition_ids.get(name).copied())
            .collect();
        self.fireable_stamp += 1;
    }

    /// Records whether the net process is running.
    pub(crate) fn set_running(&mut self, running: bool) {
        self.running = running;
    }

    /// Records the last heartbeat.
    pub(crate) fn set_heartbeat(&mut self, started: Option<String>, transition: Option<String>) {
        self.last_heartbeat = Some((started, transition));
    }

    /// Counts a completed firing, as the runner's progress does.
    fn count_firing(&mut self, transition: &str) {
        self.progress.step_count += 1;
        self.progress.last_fired = Some(transition.to_string());
        *self
            .progress
            .fired_counts
            .entry(transition.to_string())
            .or_default() += 1;
    }

    /// Moves the count inside the subnet of each subnet place one of
    /// `places` is a port of by `delta`: tokens this net put into its ports
    /// or took out of them, which its subnets do not tell (protocol §12.7).
    /// A hint, as the subnet's `count` is.
    fn move_inside(&mut self, places: impl IntoIterator<Item = PlaceId>, delta: isize) {
        for place in places {
            let Some(subnet) = self.owner(place) else {
                continue;
            };
            if let Some(net) = self
                .place_mut(subnet)
                .and_then(|record| record.subnet.as_mut())
            {
                net.count = net.count.saturating_add_signed(delta);
            }
        }
    }

    /// A token the connection's filter hides came into `place` or left it
    /// (protocol §13.4): only the count can be kept, and only an arrival or
    /// a departure moves it.
    fn hide(&mut self, place: PlaceId, kind: &str) {
        if let Some(record) = self.place_mut(place) {
            match kind {
                "added" => record.count += 1,
                "removed" => record.count = record.count.saturating_sub(1),
                _ => {}
            }
        }
    }

    /// Applies changes of this net's port places that the net on the other
    /// side of the ports told (protocol §12.7, "One place, two views"), at
    /// `version`, the value its notification gives for this net: an outer
    /// firing that took from or put into a port of this net, a subnet, or a
    /// subnet's own firing at a port of one of this net's subnet places.
    /// Whatever the changes, this net's version moves by one, under the
    /// rule of [`apply`](Mirror::apply): at or below the mirror's it is
    /// stale and applies nothing, beyond the next it is a gap.
    ///
    /// With `tell`, the changes are queued for the view as the core's
    /// `Removed`, `Added` and `Mutated` of the places in this net's ids:
    /// the view of a subnet draws its ports' tokens. Without, nothing is
    /// queued: the net around a subnet draws no token in a port, and what
    /// its view shows of a subnet's firing is the subnet's activity. The
    /// count inside the subnet place is left alone either way, since the
    /// subnet's own events move it ([`apply_nested`](Mirror::apply_nested)).
    pub(crate) fn apply_told(
        &mut self,
        version: u64,
        running: Option<bool>,
        changes: &[Told],
        tell: bool,
    ) -> Result<Applied, Gap> {
        if version <= self.marking_version {
            return Ok(Applied { queued: 0 });
        }
        let expected = self.marking_version + 1;
        if version != expected {
            return Err(Gap::Version {
                expected,
                got: version,
            });
        }
        // Every id first, so that an error leaves the mirror as it was.
        let tokens = changes
            .iter()
            .map(|told| told.id.as_deref().map(token_id).transpose())
            .collect::<Result<Vec<Option<TokenId>>, Gap>>()?;
        let before = self.events.len();
        let mut unknown = Vec::new();
        for (told, token) in changes.iter().zip(tokens) {
            let place = told.place;
            let id = told.id.clone().unwrap_or_default();
            // Under a projection the counts of a port are its subnet's
            // filter's: read again.
            self.doubt |= self.projected;
            let Some(token) = token else {
                if let Change::Hidden { kind } = &told.change {
                    self.hide(place, kind);
                }
                continue;
            };
            let event = match &told.change {
                Change::Took => {
                    match self.take(place, token) {
                        Some(known) => self.release(&known, false),
                        None => unknown.push((place, id)),
                    }
                    Event::Removed { place, token }
                }
                Change::Put { label, color, keys } => {
                    let keys = self.keys_of(place, keys.clone());
                    self.put_back(place, token, label.clone(), color.clone(), keys);
                    self.note_landed(place, token);
                    Event::Added { place, token }
                }
                Change::PutBack { known } => {
                    if self.holds(place, token) {
                        continue;
                    }
                    let Some((label, color, keys)) = known.clone() else {
                        // Nothing says what it is: the place is read.
                        if let Some(record) = self.place_mut(place) {
                            record.count += 1;
                        }
                        unknown.push((place, id));
                        continue;
                    };
                    let keys = self.keys_of(place, keys);
                    self.put_front(
                        token,
                        RemoteToken {
                            place,
                            label,
                            color,
                            nets: None,
                            keys,
                        },
                    );
                    self.note_landed(place, token);
                    Event::Added { place, token }
                }
                Change::Changed { label, color, keys } => {
                    let keys = self.keys_of(place, keys.clone());
                    match self.record_of_mut(place, token) {
                        Some(known) => {
                            if let Some(label) = label {
                                known.label.clone_from(label);
                            }
                            if color.is_some() {
                                known.color.clone_from(color);
                            }
                            if keys.is_some() {
                                known.keys = keys;
                            }
                        }
                        None => unknown.push((place, id)),
                    }
                    Event::Mutated { place, token }
                }
                Change::Hidden { kind } => {
                    self.hide(place, kind);
                    continue;
                }
            };
            if tell {
                self.events.push(event);
            }
        }
        self.marking_version = version;
        if let Some(running) = running {
            self.running = running;
        }
        if unknown.is_empty() {
            Ok(Applied {
                queued: self.events.len() - before,
            })
        } else {
            Err(Gap::UnknownTokens(unknown))
        }
    }

    /// What this mirror knows of `token` in `place`, as a change of a port
    /// carries it to the mirror on the other side: its label, colour and
    /// keys by name.
    pub(crate) fn known_token(&self, place: PlaceId, token: TokenId) -> Option<Known> {
        let known = self.record_of(place, token)?;
        let keys = known.keys.as_ref().map(|keys| {
            keys.iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect()
        });
        Some((known.label.clone(), known.color.clone(), keys))
    }

    /// Applies one state notification at the next version, queueing the
    /// events it means for the view. A non-state notification is ignored
    /// here.
    ///
    /// A version at or below the mirror's is stale and applies nothing,
    /// without being a gap: the mirror already reflects it. On a pipe that
    /// cannot happen; over a relay a `get_state` answer can overtake the
    /// notifications it already reflects (DESIGN §3.4). A version above the
    /// next, or a name or id that cannot be read, applies nothing and is a
    /// gap. Tokens the mirror does not know are applied as far as they can
    /// be (the count still moves, the known tokens still move, the version
    /// still advances) and then reported, so the caller can page their
    /// places.
    pub(crate) fn apply(&mut self, notification: Notification) -> Result<Applied, Gap> {
        let Some(version) = notification.state_version() else {
            return Ok(Applied { queued: 0 });
        };
        if version <= self.marking_version {
            return Ok(Applied { queued: 0 });
        }
        let expected = self.marking_version + 1;
        if version != expected {
            return Err(Gap::Version {
                expected,
                got: version,
            });
        }
        let before = self.events.len();
        let running = notification.running();
        let unknown = self.translate(notification)?;
        self.marking_version = version;
        if let Some(running) = running {
            self.running = running;
        }
        if unknown.is_empty() {
            Ok(Applied {
                queued: self.events.len() - before,
            })
        } else {
            Err(Gap::UnknownTokens(unknown))
        }
    }

    /// The body of [`apply`](Mirror::apply): resolves every name and id
    /// first, so that an error leaves the mirror as it was, then makes the
    /// change. Returns the tokens it did not know.
    fn translate(&mut self, notification: Notification) -> Result<Vec<(PlaceId, String)>, Gap> {
        let mut unknown = Vec::new();
        match notification {
            Notification::Fired {
                transition,
                consumed,
                produced,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let taken = self.resolve(&consumed)?;
                let made = self.resolve_produced(&produced)?;
                self.doubt |=
                    self.projected && self.short_of_edges(t, Some(taken.len()), Some(made.len()));
                self.take_all(&taken, &consumed, &mut unknown);
                let produced = self.put_all(made);
                self.move_inside(taken.iter().map(|(place, _)| *place), -1);
                self.move_inside(produced.iter().map(|(place, _)| *place), 1);
                self.count_firing(&transition);
                self.events.push(Event::Fired {
                    transition: t,
                    consumed: taken,
                    produced,
                });
            }
            Notification::Launched {
                transition,
                consumed,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let taken = self.resolve(&consumed)?;
                self.doubt |= self.projected && self.short_of_edges(t, Some(taken.len()), None);
                let flying = self.take_all(&taken, &consumed, &mut unknown);
                self.move_inside(taken.iter().map(|(place, _)| *place), -1);
                self.airborne.insert(t, flying);
                if let Some(record) = self.transition_mut(t) {
                    record.in_flight = true;
                }
                self.events.push(Event::Launched {
                    transition: t,
                    consumed: taken,
                });
            }
            Notification::Distributed {
                transition,
                produced,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let made = self.resolve_produced(&produced)?;
                self.doubt |= self.projected && self.short_of_edges(t, None, Some(made.len()));
                let produced = self.put_all(made);
                self.move_inside(produced.iter().map(|(place, _)| *place), 1);
                self.airborne.remove(&t);
                if let Some(record) = self.transition_mut(t) {
                    record.in_flight = false;
                }
                self.count_firing(&transition);
                self.events.push(Event::Distributed {
                    transition: t,
                    produced,
                });
            }
            Notification::Failed {
                transition,
                error,
                restored,
                consumed,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let taken = self.resolve(&consumed)?;
                // Hidden tokens put back are counted by no list.
                self.doubt |=
                    self.projected && restored && self.short_of_edges(t, Some(taken.len()), None);
                let flying = self.airborne.remove(&t).unwrap_or_default();
                if restored {
                    // Back in the ports of subnet places, the tokens a
                    // launch took out of them.
                    let back: Vec<PlaceId> = taken
                        .iter()
                        .filter(|&&(place, token)| !self.holds(place, token))
                        .map(|(place, _)| *place)
                        .collect();
                    self.restore(&taken, &consumed, flying, &mut unknown);
                    self.move_inside(back, 1);
                } else {
                    // Gone now, those a launch had not already taken.
                    let gone: Vec<PlaceId> = taken
                        .iter()
                        .filter(|(_, token)| !flying.iter().any(|(t, _)| t == token))
                        .map(|(place, _)| *place)
                        .collect();
                    self.discard(&taken, &consumed, &flying, &mut unknown);
                    self.move_inside(gone, -1);
                }
                if let Some(record) = self.transition_mut(t) {
                    record.in_flight = false;
                }
                self.events.push(Event::Failed {
                    transition: t,
                    consumed: taken,
                    restored,
                    error,
                });
            }
            Notification::Added {
                place,
                port,
                id,
                label,
                color,
                keys,
                ..
            } => {
                let p = self.resolve_name(&PlaceName::of(&place, port.as_deref()))?;
                let token = token_id(&id)?;
                let keys = self.keys_of(p, keys);
                // Under a projection, an arrival no firing in flight
                // explains may be a token coming to match, already counted.
                self.doubt |= self.projected && !self.is_airborne(token);
                self.put_back(p, token, label, color, keys);
                self.note_landed(p, token);
                self.move_inside([p], 1);
                self.events.push(Event::Added { place: p, token });
            }
            Notification::Removed {
                place, port, id, ..
            } => {
                let p = self.resolve_name(&PlaceName::of(&place, port.as_deref()))?;
                let token = token_id(&id)?;
                // And a departure, one that stopped matching, still there.
                self.doubt |= self.projected && !self.is_airborne(token);
                match self.take(p, token) {
                    Some(known) => self.release(&known, true),
                    None => unknown.push((p, id)),
                }
                self.move_inside([p], -1);
                self.events.push(Event::Removed { place: p, token });
            }
            Notification::Mutated {
                place,
                port,
                id,
                label,
                color,
                keys,
                ..
            } => {
                let p = self.resolve_name(&PlaceName::of(&place, port.as_deref()))?;
                let token = token_id(&id)?;
                let keys = self.keys_of(p, keys);
                if !self.holds(p, token) {
                    unknown.push((p, id));
                } else if let Some(known) = self.record_of_mut(p, token) {
                    if let Some(label) = label {
                        known.label = label;
                    }
                    // A colour, when the line carries one; none said is no
                    // change.
                    if color.is_some() {
                        known.color = color;
                    }
                    // The keys as they stand after the change.
                    if keys.is_some() {
                        known.keys = keys;
                    }
                }
                self.events.push(Event::Mutated { place: p, token });
            }
            // A token the connection's filter hides (protocol §13.4): only
            // the count can be kept, and only an arrival or a departure moves
            // it. The view is told nothing, having nothing to draw.
            Notification::Hidden {
                kind, place, port, ..
            } => {
                let p = self.resolve_name(&PlaceName::of(&place, port.as_deref()))?;
                self.hide(p, &kind);
                match kind.as_str() {
                    "added" => self.move_inside([p], 1),
                    "removed" => self.move_inside([p], -1),
                    _ => {}
                }
            }
            Notification::Toggled {
                transition,
                enabled,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                if let Some(record) = self.transition_mut(t) {
                    record.enabled = enabled;
                }
                self.events.push(Event::Toggled {
                    transition: t,
                    enabled,
                });
            }
            // A wire parameter name cannot become the `&'static str` type
            // name `Event::ParamChanged` holds, and the view ignores it.
            // Every other notification moves no version and never gets here.
            _ => {}
        }
        Ok(unknown)
    }

    /// Takes every consumed token out, returning what was known of each
    /// one and noting the ones the mirror did not know.
    fn take_all(
        &mut self,
        taken: &[(PlaceId, TokenId)],
        wire: &[wire::Consumed],
        unknown: &mut Vec<(PlaceId, String)>,
    ) -> Vec<(TokenId, RemoteToken)> {
        let mut known = Vec::new();
        for (&(place, token), entry) in taken.iter().zip(wire) {
            match self.take(place, token) {
                Some(record) => {
                    self.release(&record, false);
                    known.push((token, record));
                }
                None => unknown.push((place, entry.id.clone())),
            }
        }
        known
    }

    /// Appends every produced token, returning them as the core's pairs.
    fn put_all(&mut self, made: Vec<Arrival>) -> Vec<(PlaceId, TokenId)> {
        made.into_iter()
            .map(|arrival| {
                let pair = (arrival.place, arrival.token);
                self.put_back(
                    arrival.place,
                    arrival.token,
                    arrival.label,
                    arrival.color,
                    arrival.keys,
                );
                self.note_landed(arrival.place, arrival.token);
                pair
            })
            .collect()
    }

    /// Notes a token a notification put into a nested place: a produced or
    /// added entry carries no `nets` (protocol §12.2), so they are read. A
    /// port's token is read through its subnet (§12.7), never asked of this
    /// net.
    fn note_landed(&mut self, place: PlaceId, token: TokenId) {
        let nested = self
            .place(place)
            .is_some_and(|record| record.nested && !matches!(record.kind, PlaceKind::Port(_)));
        let unknown = self
            .record_of(place, token)
            .is_some_and(|t| t.nets.is_none());
        if nested && unknown && !self.landed_nested.contains(&token) {
            self.landed_nested.push(token);
        }
    }

    /// A failure that restored its tokens: each one is at the front of its
    /// place, in the order it was taken. A token still there (a firing
    /// reported in one piece never moved it) is left alone; one a launch
    /// took comes back with its label.
    fn restore(
        &mut self,
        taken: &[(PlaceId, TokenId)],
        wire: &[wire::Consumed],
        mut flying: Vec<(TokenId, RemoteToken)>,
        unknown: &mut Vec<(PlaceId, String)>,
    ) {
        // Back to front, so that pushing each to the front leaves them in
        // the order they were taken.
        for (&(place, token), entry) in taken.iter().zip(wire).rev() {
            if self.holds(place, token) {
                continue;
            }
            match flying.iter().position(|(t, _)| *t == token) {
                Some(at) => {
                    let (_, record) = flying.swap_remove(at);
                    // What the failed body did inside it stands, unseen
                    // while it was taken: its nets are read again.
                    // A port's is read through its subnet, not here.
                    let reread = record.nets.is_some() && self.owner(place).is_none();
                    self.put_front(token, record);
                    if reread && !self.landed_nested.contains(&token) {
                        self.landed_nested.push(token);
                    }
                }
                None => unknown.push((place, entry.id.clone())),
            }
        }
    }

    /// A failure that did not restore its tokens: each one is gone. A
    /// launch already took the ones it carried; the rest (a firing reported
    /// in one piece) go now.
    fn discard(
        &mut self,
        taken: &[(PlaceId, TokenId)],
        wire: &[wire::Consumed],
        flying: &[(TokenId, RemoteToken)],
        unknown: &mut Vec<(PlaceId, String)>,
    ) {
        for (&(place, token), entry) in taken.iter().zip(wire) {
            if flying.iter().any(|(t, _)| *t == token) {
                continue;
            }
            match self.take(place, token) {
                Some(known) => self.release(&known, false),
                None => unknown.push((place, entry.id.clone())),
            }
        }
    }

    /// Replaces a place's known tokens with a page read from its front,
    /// queueing `Removed` for each known token the page lacks, `Added` for
    /// each page token not known, and `Mutated` for each whose label moved
    /// (DESIGN §4.3). The count is the page's.
    pub(crate) fn install_page(&mut self, place: PlaceId, page: PlaceTokens) -> Applied {
        let before = self.events.len();
        let Some(record) = self.place(place) else {
            return Applied { queued: 0 };
        };
        let old: Vec<TokenId> = record.tokens.iter().copied().collect();
        let mut fresh = Vec::new();
        for token in page.tokens {
            match token_id(&token.id) {
                Ok(id) => {
                    let keys = self.keys_of(place, token.keys);
                    fresh.push((id, token.label, token.color, token.nets, keys));
                }
                Err(_) => warn!(
                    "skipped token {:?} in a page of {:?}: its id is not a decimal integer",
                    token.id, page.place
                ),
            }
        }
        let keep: HashSet<TokenId> = fresh.iter().map(|(id, ..)| *id).collect();
        for token in old.iter().filter(|t| !keep.contains(t)) {
            if let Some(known) = self.remove_known(place, *token) {
                self.unindex(&known);
            }
            self.events.push(Event::Removed {
                place,
                token: *token,
            });
        }
        let mut order = VecDeque::with_capacity(fresh.len());
        for (token, label, color, nets, keys) in fresh {
            order.push_back(token);
            // Whether a token known there changed, or `None` for one not
            // known there.
            let moved = self.record_of_mut(place, token).map(|known| {
                let moved = known.label != label || known.keys != keys || known.color != color;
                if moved {
                    known.label.clone_from(&label);
                    known.keys.clone_from(&keys);
                    known.color.clone_from(&color);
                }
                moved
            });
            match moved {
                Some(true) => self.events.push(Event::Mutated { place, token }),
                Some(false) => {}
                None => {
                    let replaced = self.insert_known(
                        token,
                        RemoteToken {
                            place,
                            label,
                            color,
                            nets: None,
                            keys,
                        },
                    );
                    if let Some(replaced) = replaced {
                        self.unindex(&replaced);
                    }
                    self.events.push(Event::Added { place, token });
                }
            }
            // A page lists a token in full, its nets included.
            self.set_nets(place, token, nets);
        }
        if let Some(record) = self.place_mut(place) {
            record.tokens = order;
            record.count = page.count;
            record.matching = page.matching;
        }
        Applied {
            queued: self.events.len() - before,
        }
    }

    /// The transitions that could fire now, in declaration order.
    pub(crate) fn fireable(&self) -> Vec<TransitionId> {
        (0..self.transitions.len())
            .filter_map(|i| u32::try_from(i).ok().map(TransitionId::new))
            .filter(|t| self.fireable.contains(t))
            .collect()
    }

    /// How many transitions have a body running.
    pub(crate) fn in_flight_count(&self) -> usize {
        self.transitions.iter().filter(|t| t.in_flight).count()
    }

    /// The known tokens of a place, oldest first.
    pub(crate) fn tokens_of(&self, place: PlaceId) -> Vec<TokenId> {
        self.place(place)
            .map(|record| record.tokens.iter().copied().collect())
            .unwrap_or_default()
    }

    /// A known token's label, if it is in `place`.
    pub(crate) fn label(&self, place: PlaceId, token: TokenId) -> Option<String> {
        self.record_of(place, token)
            .map(|known| known.label.clone())
    }

    /// A known token's colour as the wire spells it, if it is in `place`
    /// and its last listing gave one.
    pub(crate) fn colour(&self, place: PlaceId, token: TokenId) -> Option<&str> {
        self.record_of(place, token)
            .and_then(|known| known.color.as_deref())
    }

    /// Takes every place's count, and under a projection how many match,
    /// from a state read at this mirror's version with no tokens listed
    /// (`get_state {token_limit: 0}`): what keeps the counts true under a
    /// projection when a notification could not (DESIGN §3.6). Returns
    /// whether a count moved.
    pub(crate) fn reconcile_counts(&mut self, state: &State) -> bool {
        let mut moved = false;
        let names: Vec<String> = self
            .places
            .iter()
            .map(|record| record.name.clone())
            .collect();
        for record in &mut self.places {
            // A port's count is in its subnet place's entry, under its name.
            let marking = match record.kind {
                PlaceKind::Port(subnet) => names
                    .get(subnet.index() as usize)
                    .and_then(|owner| state.marking.places.get(owner))
                    .and_then(|entry| entry.ports.get(&record.name)),
                _ => state.marking.places.get(&record.name),
            };
            if let Some(subnet) = record.subnet.as_mut()
                && let Some(inside) = marking.and_then(|entry| entry.subnet.as_ref())
            {
                moved |= subnet.count != inside.count;
                subnet.count = inside.count;
            }
            let count = marking.map_or(0, |marking| marking.count);
            let matching = marking.and_then(|marking| marking.matching);
            if record.count != count || record.matching != matching {
                record.count = count;
                record.matching = matching;
                moved = true;
            }
        }
        moved
    }

    /// Whether a firing of `transition` took or placed tokens its lists do
    /// not name, which under a projection are the hidden ones: fewer
    /// `consumed` than its consuming input edges take (any count, for a
    /// `TakeAll` or a `Drain`, which take every token, zero or more), or
    /// fewer `produced` than its output edges.
    fn short_of_edges(
        &self,
        transition: TransitionId,
        consumed: Option<usize>,
        produced: Option<usize>,
    ) -> bool {
        let mut takes = 0;
        let mut outputs = 0;
        let mut takes_all = false;
        for edge in &self.edges {
            match *edge {
                EdgeInfo::Input {
                    transition: t,
                    kind,
                    ..
                } if t == transition && kind.consumes() => {
                    takes += 1;
                    takes_all |= matches!(kind, EdgeKind::TakeAll | EdgeKind::Drain);
                }
                EdgeInfo::Output { transition: t, .. } if t == transition => outputs += 1,
                _ => {}
            }
        }
        consumed.is_some_and(|consumed| takes_all || consumed < takes)
            || produced.is_some_and(|produced| produced < outputs)
    }

    /// Whether a token is among those a firing in flight took.
    fn is_airborne(&self, token: TokenId) -> bool {
        self.airborne
            .values()
            .any(|flying| flying.iter().any(|(t, _)| *t == token))
    }

    /// A known token's keys, if it is in `place` and an entry gave some.
    pub(crate) fn keys(&self, place: PlaceId, token: TokenId) -> Option<&Keys> {
        self.record_of(place, token)
            .and_then(|known| known.keys.as_ref())
    }

    /// How many of a place's tokens the mirror knows: its listed prefix.
    pub(crate) fn known(&self, place: PlaceId) -> usize {
        self.place(place).map_or(0, |record| record.tokens.len())
    }

    /// Whether some place holds more tokens than the mirror knows, so that
    /// what it says of keys is about a part of the net only.
    pub(crate) fn is_partial(&self) -> bool {
        self.places
            .iter()
            .any(|record| record.count > record.tokens.len())
    }

    /// The values `key` takes over the tokens the mirror knows, in order of
    /// first appearance: place order, then token order, as `distinct`
    /// answers (protocol §13.3).
    pub(crate) fn distinct(&self, key: &str) -> Vec<KeyValue> {
        let mut values: Vec<KeyValue> = Vec::new();
        for (at, record) in self.places.iter().enumerate() {
            let Ok(at) = u32::try_from(at) else {
                break;
            };
            for token in &record.tokens {
                let value = self
                    .record_of(PlaceId::new(at), *token)
                    .and_then(|known| known.keys.as_ref())
                    .and_then(|keys| keys.get(key));
                if let Some(value) = value
                    && !values.contains(value)
                {
                    values.push(value.clone());
                }
            }
        }
        values
    }

    /// Every place as a summary, in topology order.
    pub(crate) fn place_summaries(&self) -> Vec<PlaceSummary> {
        (0..self.places.len())
            .filter_map(|i| u32::try_from(i).ok())
            .filter_map(|i| self.place_summary(PlaceId::new(i)))
            .collect()
    }

    /// One place as a summary.
    pub(crate) fn place_summary(&self, id: PlaceId) -> Option<PlaceSummary> {
        let record = self.place(id)?;
        Some(PlaceSummary {
            id,
            name: record.name.clone(),
            type_name: record.type_name.clone().unwrap_or_default(),
            count: record.count,
            serializable: record.serializable,
            nested: record.nested,
            stepping: record.stepping,
            key_names: record.key_names.clone(),
            kind: record.kind,
            port: record.port,
            group: record.group.clone(),
        })
    }

    /// Every transition as a summary, in topology order.
    pub(crate) fn transition_summaries(&self) -> Vec<TransitionSummary> {
        (0..self.transitions.len())
            .filter_map(|i| u32::try_from(i).ok())
            .filter_map(|i| self.transition_summary(TransitionId::new(i)))
            .collect()
    }

    /// One transition as a summary: its inputs in edge order, its outputs
    /// by slot. A remote net does not say `detachable` or `params` outside
    /// its `detail`, which is shown as rows.
    pub(crate) fn transition_summary(&self, id: TransitionId) -> Option<TransitionSummary> {
        let record = self.transition(id)?;
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for edge in &self.edges {
            match *edge {
                EdgeInfo::Input {
                    place,
                    transition,
                    kind,
                    ..
                } if transition == id => inputs.push((place, kind)),
                EdgeInfo::Output {
                    transition,
                    place,
                    slot,
                } if transition == id => outputs.push((slot, place)),
                _ => {}
            }
        }
        outputs.sort_by_key(|(slot, _)| *slot);
        Some(TransitionSummary {
            id,
            name: record.name.clone(),
            enabled: record.enabled,
            in_flight: record.in_flight,
            detachable: None,
            inputs,
            outputs: outputs.into_iter().map(|(_, place)| place).collect(),
            params: None,
            detail: record.detail.clone(),
            group: record.group.clone(),
        })
    }
}

/// A produced token, resolved.
#[derive(Debug)]
struct Arrival {
    place: PlaceId,
    token: TokenId,
    label: String,
    color: Option<String>,
    keys: Option<Keys>,
}

/// A key name read from the wire, as the `&'static str` the core's [`Keys`]
/// holds. Each distinct name is leaked once and kept for the life of the
/// process: a net declares a handful of key names, and the same names come
/// back on every token and every connection, so the set stays as small as
/// the nets watched (DESIGN §3.6).
fn intern(name: &str) -> &'static str {
    static NAMES: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut names = NAMES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(&known) = names.get(name) {
        return known;
    }
    let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.insert(leaked);
    leaked
}

/// A topology position as an id's index.
fn index(i: usize) -> Result<u32, String> {
    u32::try_from(i).map_err(|_| "the net has more nodes than ids can number".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_detail_object_flattens_one_level() {
        let rows = detail_rows(Some(&json!({
            "signature": "(p: Parcel) -> Parcel",
            "detachable": true,
            "params": ["u32"],
            "docstring": null,
        })));
        assert!(rows.contains(&("signature".into(), "(p: Parcel) -> Parcel".into())));
        assert!(rows.contains(&("detachable".into(), "true".into())));
        assert!(rows.contains(&("params".into(), r#"["u32"]"#.into())));
        assert!(rows.contains(&("docstring".into(), "null".into())));
        assert!(detail_rows(None).is_empty());
    }

    /// Two places and a transition between them, `1` and `2` in `A`, at
    /// `version`.
    fn mirror_at(version: u64) -> Mirror {
        let state: State = wire::decode(
            "get_state",
            json!({
                "protocol_version": 2, "runtime": "python", "net": "n", "generation": 1,
                "marking_version": version, "running": false,
                "topology": {
                    "places": [{"name": "A"}, {"name": "B"}],
                    "transitions": [{"name": "T"}],
                    "edges": [{"place": "A", "transition": "T", "direction": "in"},
                              {"place": "B", "transition": "T", "direction": "out"}],
                },
                "marking": {"places": {"A": {"count": 2, "tokens": [
                    {"id": "1", "label": "one"}, {"id": "2", "label": "two"}]}}},
            }),
        )
        .expect("the state reads");
        Mirror::from_state(state).expect("the mirror builds")
    }

    /// A mirror of `net` with `topology` and `marking`, at `version`.
    fn mirror_of(net: &str, version: u64, topology: Value, marking: Value) -> Mirror {
        let state: State = wire::decode(
            "get_state",
            json!({
                "protocol_version": 2, "runtime": "rust", "net": net, "generation": 1,
                "marking_version": version, "running": false,
                "topology": topology, "marking": {"places": marking},
            }),
        )
        .expect("the state reads");
        Mirror::from_state(state).expect("the mirror builds")
    }

    /// The wire's `drain` and `survey` (protocol §5.1; transcripts
    /// `07_empty_place_edges.json`, the shop's survey, and
    /// `08_traffic_light.json`, the traffic light's drain beside a plain
    /// snapshot, both `Go`'s) are the core's `Drain` and `Survey`, with no
    /// filter even when one is sent; a kind this version does not know is
    /// still a plain edge.
    #[test]
    fn drain_and_survey_edges_are_read_as_the_cores_kinds() {
        let input = |place: u32, transition: u32, kind| EdgeInfo::Input {
            place: PlaceId::new(place),
            transition: TransitionId::new(transition),
            kind,
            filter: None,
            reaches: Vec::new(),
        };
        let shop = mirror_of(
            "shop",
            0,
            json!({
                "places": [{"name": "Orders"}, {"name": "Promotions"}],
                "transitions": [{"name": "Price Order"}],
                "edges": [
                    {"place": "Orders", "transition": "Price Order", "direction": "in",
                     "kind": "take"},
                    {"place": "Promotions", "transition": "Price Order", "direction": "in",
                     "kind": "survey"},
                ],
            }),
            json!({}),
        );
        assert_eq!(
            shop.edges,
            [input(0, 0, EdgeKind::Take), input(1, 0, EdgeKind::Survey)]
        );
        // `Change`'s take of `Light` sent as a kind this version does not
        // know, and `Go`'s drain with a filter beside its plain snapshot.
        let light = mirror_of(
            "traffic-light",
            0,
            json!({
                "places": [{"name": "Light"}, {"name": "Waiting"}],
                "transitions": [{"name": "Go"}, {"name": "Change"}],
                "edges": [
                    {"place": "Waiting", "transition": "Go", "direction": "in",
                     "kind": "drain",
                     "filter": {"clauses": [{"key": "kind", "values": ["lorry"]}]}},
                    {"place": "Light", "transition": "Go", "direction": "in",
                     "kind": "snapshot"},
                    {"place": "Light", "transition": "Change", "direction": "in",
                     "kind": "drain_where"},
                ],
            }),
            json!({}),
        );
        assert_eq!(
            light.edges,
            [
                input(1, 0, EdgeKind::Drain),
                input(0, 0, EdgeKind::Snapshot),
                input(0, 1, EdgeKind::Take),
            ]
        );
    }

    /// The wire's `read`, `read_where` and `read_all` (protocol §5.1, the
    /// conformance net `roll-call`) are the core's `Read`, `ReadWhere` and
    /// `ReadAll`. The read-where keeps its filter as any keyed edge does,
    /// a clause that chooses by another input among its clauses; a filter
    /// sent on the other two is dropped. A kind this version does not know
    /// is still a plain edge, and the edges around it read.
    #[test]
    fn read_edges_are_read_as_the_cores_kinds() {
        let mirror = mirror_of(
            "roll-call",
            0,
            json!({
                "places": [{"name": "Barracks", "nested": true, "key_names": ["leader"]},
                           {"name": "Calls"}, {"name": "Checks"},
                           {"name": "Inspections", "key_names": ["leader"]}, {"name": "Roll"}],
                "transitions": [{"name": "Call the Roll"}, {"name": "Check the Front"},
                                {"name": "Inspect"}, {"name": "Muster"}],
                "edges": [
                    {"place": "Calls", "transition": "Call the Roll", "direction": "in",
                     "kind": "take"},
                    {"place": "Barracks", "transition": "Call the Roll", "direction": "in",
                     "kind": "read_all",
                     "filter": {"clauses": [{"key": "leader", "values": ["Ada"]}]}},
                    {"place": "Roll", "transition": "Call the Roll", "direction": "out"},
                    {"place": "Checks", "transition": "Check the Front", "direction": "in",
                     "kind": "take"},
                    {"place": "Barracks", "transition": "Check the Front", "direction": "in",
                     "kind": "read"},
                    {"place": "Inspections", "transition": "Inspect", "direction": "in",
                     "kind": "take"},
                    {"place": "Barracks", "transition": "Inspect", "direction": "in",
                     "kind": "read_where",
                     "filter": {"clauses": [
                         {"key": "leader", "input": {"place": "Inspections", "key": "leader"}},
                         {"key": "leader", "values": ["Ada", "Cy"]}],
                                "places": ["Barracks"]}},
                    {"place": "Barracks", "transition": "Muster", "direction": "in",
                     "kind": "read_some"},
                    {"place": "Roll", "transition": "Muster", "direction": "out"},
                ],
            }),
            json!({}),
        );
        let (barracks, inspections, roll) = (PlaceId::new(0), PlaceId::new(3), PlaceId::new(4));
        let input = |place: u32, transition: u32, kind, filter| EdgeInfo::Input {
            place: PlaceId::new(place),
            transition: TransitionId::new(transition),
            kind,
            filter,
            reaches: Vec::new(),
        };
        let leaders = Filter {
            clauses: vec![
                Clause::IsInput {
                    key: "leader".into(),
                    input: InputKey {
                        place: inspections,
                        key: "leader".into(),
                        net: None,
                    },
                },
                Clause::In {
                    key: "leader".into(),
                    values: vec!["Ada".into(), "Cy".into()],
                },
            ],
            places: Some(vec![barracks]),
            ..Filter::new()
        };
        assert_eq!(
            mirror.edges,
            [
                input(1, 0, EdgeKind::Take, None),
                input(0, 0, EdgeKind::ReadAll, None),
                EdgeInfo::Output {
                    transition: TransitionId::new(0),
                    place: roll,
                    slot: 0,
                },
                input(2, 1, EdgeKind::Take, None),
                input(0, 1, EdgeKind::Read, None),
                input(3, 2, EdgeKind::Take, None),
                input(0, 2, EdgeKind::ReadWhere, Some(leaders.clone())),
                input(0, 3, EdgeKind::Take, None),
                EdgeInfo::Output {
                    transition: TransitionId::new(3),
                    place: roll,
                    slot: 0,
                },
            ]
        );
        // Written back as the wire has it, for a request that carries it.
        assert_eq!(
            mirror.filter_json(&leaders),
            json!({"clauses": [
                       {"key": "leader", "input": {"place": "Inspections", "key": "leader"}},
                       {"key": "leader", "values": ["Ada", "Cy"]}],
                   "places": ["Barracks"]})
        );
    }

    /// The ports an input edge says it reaches in its tokens' nets
    /// (protocol §5.1, since 2026-11-23, the conformance net `trays`) are
    /// carried on the core's edge as the wire names them, beside its kind
    /// and filter. An edge that names none, and one whose `reaches` is not
    /// a list of names, carry none, and the topology reads either way.
    #[test]
    fn an_input_edge_carries_the_ports_it_reaches() {
        let mirror = mirror_of(
            "trays",
            0,
            json!({
                "places": [{"name": "Orders"}, {"name": "Field", "nested": true},
                           {"name": "Reports"}],
                "transitions": [{"name": "Hand Over"}, {"name": "Collect"}, {"name": "Check"}],
                "edges": [
                    {"place": "Orders", "transition": "Hand Over", "direction": "in",
                     "kind": "take"},
                    {"place": "Field", "transition": "Hand Over", "direction": "in",
                     "kind": "mutate", "reaches": ["Orders In"]},
                    {"place": "Field", "transition": "Collect", "direction": "in",
                     "kind": "mutate_where", "reaches": ["Shots Out", "Orders In"],
                     "filter": {"clauses": [{"key": "size", "values": [0]}]}},
                    {"place": "Reports", "transition": "Collect", "direction": "out",
                     "reaches": ["Shots Out"]},
                    {"place": "Field", "transition": "Check", "direction": "in",
                     "kind": "read", "reaches": "Shots Out"},
                ],
            }),
            json!({}),
        );
        let (orders, field, reports) = (PlaceId::new(0), PlaceId::new(1), PlaceId::new(2));
        let (hand_over, collect, check) = (
            TransitionId::new(0),
            TransitionId::new(1),
            TransitionId::new(2),
        );
        let names = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        assert_eq!(
            mirror.edges,
            [
                EdgeInfo::Input {
                    place: orders,
                    transition: hand_over,
                    kind: EdgeKind::Take,
                    filter: None,
                    reaches: Vec::new(),
                },
                EdgeInfo::Input {
                    place: field,
                    transition: hand_over,
                    kind: EdgeKind::Mutate,
                    filter: None,
                    reaches: names(&["Orders In"]),
                },
                EdgeInfo::Input {
                    place: field,
                    transition: collect,
                    kind: EdgeKind::MutateWhere,
                    filter: Some(Filter::new().key_in("size", [0i64])),
                    reaches: names(&["Shots Out", "Orders In"]),
                },
                // An output edge has no reaches: what one sends is dropped.
                EdgeInfo::Output {
                    transition: collect,
                    place: reports,
                    slot: 0,
                },
                // A lone name is not a list of names: none.
                EdgeInfo::Input {
                    place: field,
                    transition: check,
                    kind: EdgeKind::Read,
                    filter: None,
                    reaches: Vec::new(),
                },
            ]
        );
    }

    /// A keyed edge that chooses by another input of the firing (protocol
    /// §13.5): its source, a place by its name or a port by its pair, is
    /// read as the core's id and written back by name; a source the net
    /// does not have drops its own clause and keeps the rest.
    #[test]
    fn a_clause_that_chooses_by_another_input_is_read_by_its_source() {
        let mirror = mirror_of(
            "couriers",
            0,
            json!({
                "places": [{"name": "Couriers", "key_names": ["name"]},
                           {"name": "Orders", "key_names": ["courier"]},
                           {"name": "Yard", "subnet": true,
                            "ports": [{"name": "Bay", "key_names": ["name"]}]}],
                "transitions": [{"name": "Load"}, {"name": "Send"}],
                "edges": [
                    {"place": "Orders", "transition": "Load", "direction": "in", "kind": "take"},
                    {"place": "Couriers", "transition": "Load", "direction": "in",
                     "kind": "mutate_where",
                     "filter": {"clauses": [
                         {"key": "name", "input": {"place": "Orders", "key": "courier"}}]}},
                    {"place": "Yard", "port": "Bay", "transition": "Send", "direction": "in",
                     "kind": "snapshot"},
                    {"place": "Orders", "transition": "Send", "direction": "in",
                     "kind": "take_where",
                     "filter": {"clauses": [
                         {"key": "courier",
                          "input": {"place": "Yard", "port": "Bay", "key": "name"}},
                         {"key": "courier", "input": {"place": "Nowhere", "key": "name"}},
                         {"key": "courier",
                          "input": {"place": "Yard", "port": "Dock", "key": "name"}},
                         {"key": "kind", "values": ["urgent"]}]}},
                ],
            }),
            json!({}),
        );
        let (couriers, orders, bay) = (PlaceId::new(0), PlaceId::new(1), PlaceId::new(3));
        let by_input = |key: &str, place, input_key: &str| Clause::IsInput {
            key: key.into(),
            input: InputKey {
                place,
                key: input_key.into(),
                net: None,
            },
        };
        let filter_of = |place| {
            mirror
                .edges
                .iter()
                .find_map(|edge| match edge {
                    EdgeInfo::Input {
                        place: p,
                        filter: Some(filter),
                        ..
                    } if *p == place => Some(filter.clone()),
                    _ => None,
                })
                .expect("a keyed edge")
        };
        let load = filter_of(couriers);
        assert_eq!(load.clauses, [by_input("name", orders, "courier")]);
        assert_eq!((load.places.as_ref(), load.prefix.as_ref()), (None, None));
        let send = filter_of(orders);
        assert_eq!(
            send.clauses,
            [
                by_input("courier", bay, "name"),
                Clause::In {
                    key: "kind".into(),
                    values: vec!["urgent".into()],
                },
            ],
            "the two sources the net does not have are dropped, with their clauses alone"
        );
        // Written back as the wire has it.
        assert_eq!(
            mirror.filter_json(&load)["clauses"],
            json!([{"key": "name", "input": {"place": "Orders", "key": "courier"}}])
        );
        assert_eq!(
            mirror.filter_json(&send)["clauses"],
            json!([{"key": "courier", "input": {"place": "Yard", "port": "Bay", "key": "name"}},
                   {"key": "kind", "values": ["urgent"]}])
        );
    }

    /// The traffic light (protocol §11) at `version`, every place, every
    /// edge, with `marking`: the light one place, `Light`, whose token is
    /// its colour, `Go` draining `Waiting` and reading `Light`, `Change`
    /// taking the light and writing it back.
    fn traffic_light_at(version: u64, marking: Value) -> Mirror {
        mirror_of(
            "traffic-light",
            version,
            json!({
                "places": [{"name": "Light"}, {"name": "Waiting"}, {"name": "Passed"}],
                "transitions": [{"name": "Go"}, {"name": "Change"}],
                "edges": [
                    {"place": "Waiting", "transition": "Go", "direction": "in",
                     "kind": "drain"},
                    {"place": "Light", "transition": "Go", "direction": "in",
                     "kind": "snapshot"},
                    {"place": "Passed", "transition": "Go", "direction": "out"},
                    {"place": "Light", "transition": "Change", "direction": "in", "kind": "take"},
                    {"place": "Light", "transition": "Change", "direction": "out"},
                ],
            }),
            marking,
        )
    }

    /// The projection's counts (DESIGN §3.6, §3.10), on the traffic light:
    /// under a projection a firing through a drain leaves the counts in
    /// doubt however many tokens its `consumed` lists, as a `take_all`'s
    /// does, since the drain may have taken hidden cars the list leaves
    /// out, and the snapshot beside it leaves the light in place; a firing
    /// whose list names its one take does not; and without a projection
    /// nothing is in doubt.
    #[test]
    fn a_drain_leaves_the_projected_counts_in_doubt_and_a_snapshot_does_not() {
        let at_green = || {
            traffic_light_at(
                4,
                json!({
                    "Light": {"count": 1, "tokens": [{"id": "1", "label": "green"}]},
                    "Waiting": {"count": 2, "matching": 1,
                                "tokens": [{"id": "2", "label": "Car 1"}]},
                }),
            )
        };
        let go = || -> Notification {
            serde_json::from_value(json!({
                "method": "launched",
                "params": {"transition": "Go", "consumed": [["Waiting", "2"]],
                           "marking_version": 5, "running": false},
            }))
            .expect("the notification reads")
        };

        let mut projected = at_green();
        projected.projected = true;
        assert_eq!(projected.apply(go()), Ok(Applied { queued: 1 }));
        assert!(projected.doubt, "the drain may have taken a hidden car");
        assert_eq!(
            projected.tokens_of(PlaceId::new(0)),
            [TokenId::new(1)],
            "the light left in Light, only read"
        );

        let mut plain = at_green();
        assert_eq!(plain.apply(go()), Ok(Applied { queued: 1 }));
        assert!(!plain.doubt, "nothing is hidden without a projection");

        let mut changing = at_green();
        changing.projected = true;
        let change: Notification = serde_json::from_value(json!({
            "method": "launched",
            "params": {"transition": "Change", "consumed": [["Light", "1"]],
                       "marking_version": 5, "running": false},
        }))
        .expect("the notification reads");
        assert_eq!(changing.apply(change), Ok(Applied { queued: 1 }));
        assert!(!changing.doubt, "the light, its one take, listed");
    }

    fn launched(version: u64, token: &str) -> Notification {
        serde_json::from_value(json!({
            "method": "launched",
            "params": {"transition": "T", "consumed": [["A", token]],
                       "marking_version": version, "running": true},
        }))
        .expect("the notification reads")
    }

    #[test]
    fn a_stale_version_applies_nothing_and_is_not_a_gap() {
        let mut mirror = mirror_at(5);
        for stale in [5, 3, 0] {
            assert_eq!(
                mirror.apply(launched(stale, "1")),
                Ok(Applied { queued: 0 }),
                "version {stale}"
            );
        }
        assert_eq!(mirror.marking_version, 5);
        assert_eq!(mirror.tokens_of(PlaceId::new(0)).len(), 2);
        assert!(mirror.events.is_empty());
        assert!(!mirror.running, "a stale notification says nothing");

        assert_eq!(
            mirror.apply(launched(7, "1")),
            Err(Gap::Version {
                expected: 6,
                got: 7
            }),
            "only a version beyond the next is a gap"
        );
        assert_eq!(mirror.apply(launched(6, "1")), Ok(Applied { queued: 1 }));
        assert_eq!(mirror.marking_version, 6);
        assert_eq!(mirror.tokens_of(PlaceId::new(0)), [TokenId::new(2)]);
    }

    /// The world of the conformance net `levels` (protocol §11) as a
    /// remote state gives it at `version`, Ada at the door and Bram in
    /// level 2's lobby: two tokens of one id, minted by two nets.
    fn remote_levels(version: u64) -> Mirror {
        let hero = |name: &str| json!({"name": name, "type_name": "Hero", "serializable": true});
        let level = |name: &str| {
            json!({"name": name, "type_name": "Level", "subnet": true, "stepping": "inner_first",
                   "ports": [hero("Lobby"), hero("Exit Hall")]})
        };
        let entry = |id: &str, name: &str, lobby: Value| {
            json!({"subnet": {"nested_id": id, "path": [{"place": name}], "template": "Level",
                              "count": 3},
                   "ports": {"Lobby": lobby, "Exit Hall": {"count": 0, "tokens": []}}})
        };
        mirror_of(
            "levels",
            version,
            json!({
                "places": [hero("Door"), level("Level 1"), level("Level 2"), hero("Outside")],
                "transitions": [{"name": "Enter"}, {"name": "Climb"}],
                "edges": [
                    {"place": "Door", "transition": "Enter", "direction": "in", "kind": "take"},
                    {"place": "Level 1", "port": "Lobby", "transition": "Enter",
                     "direction": "out"},
                    {"place": "Level 1", "port": "Exit Hall", "transition": "Climb",
                     "direction": "in", "kind": "take"},
                    {"place": "Level 2", "port": "Lobby", "transition": "Climb",
                     "direction": "out"},
                ],
            }),
            json!({
                "Door": {"count": 1, "tokens": [{"id": "1", "label": "Ada"}]},
                "Level 1": entry("1", "Level 1", json!({"count": 0, "tokens": []})),
                "Level 2": entry("2", "Level 2",
                                 json!({"count": 1, "tokens": [{"id": "1", "label": "Bram"}]})),
                "Outside": {"count": 0, "tokens": []},
            }),
        )
    }

    #[test]
    fn a_remote_net_numbers_each_port_after_its_box_and_names_it_by_its_pair() {
        let mirror = remote_levels(4);
        let (door, level_1, lobby_1, exit_1, level_2, lobby_2) = (
            PlaceId::new(0),
            PlaceId::new(1),
            PlaceId::new(2),
            PlaceId::new(3),
            PlaceId::new(4),
            PlaceId::new(5),
        );
        let kinds: Vec<PlaceKind> = mirror.places.iter().map(|place| place.kind).collect();
        assert_eq!(
            kinds,
            [
                PlaceKind::Ordinary,
                PlaceKind::Subnet,
                PlaceKind::Port(level_1),
                PlaceKind::Port(level_1),
                PlaceKind::Subnet,
                PlaceKind::Port(level_2),
                PlaceKind::Port(level_2),
                PlaceKind::Ordinary,
            ],
            "as the core lists a net in process's"
        );
        assert_eq!(mirror.port_id(level_2, "Lobby"), Some(lobby_2));
        assert!(mirror.place_id("Lobby").is_err(), "a port's name alone");
        assert_eq!(
            mirror.resolve_name(&PlaceName::port("Level 1", "Exit Hall")),
            Ok(exit_1)
        );
        assert!(
            mirror
                .resolve_name(&PlaceName::port("Door", "Lobby"))
                .is_err()
        );
        assert_eq!(
            mirror.wire_name(lobby_1),
            Some(PlaceName::port("Level 1", "Lobby"))
        );
        // One id, two tokens, each read through the place it is in.
        let id = TokenId::new(1);
        assert_eq!(mirror.label(door, id).as_deref(), Some("Ada"));
        assert_eq!(mirror.label(lobby_2, id).as_deref(), Some("Bram"));
        assert_eq!(
            mirror.place_of(id),
            Some(door),
            "an id alone is the net's own"
        );
        let subnet = mirror
            .place(level_2)
            .and_then(|p| p.subnet.as_ref())
            .expect("a subnet");
        assert_eq!(
            (
                subnet.name.as_str(),
                subnet.nested_id.as_str(),
                subnet.count
            ),
            ("Level 2", "2", 3)
        );
        assert_eq!(mirror.subnet_place_of("2"), Some(level_2));
        assert_eq!(
            mirror.edges[1],
            EdgeInfo::Output {
                transition: TransitionId::new(0),
                place: lobby_1,
                slot: 0
            }
        );
        let filter = Filter {
            places: Some(vec![door, lobby_2]),
            ..Filter::default()
        };
        assert_eq!(
            mirror.filter_json(&filter)["places"],
            json!(["Door", {"place": "Level 2", "port": "Lobby"}])
        );
        let summary = mirror.place_summary(level_1).expect("a summary");
        assert_eq!(
            (summary.count, summary.stepping, summary.type_name.as_str()),
            (0, Some(Stepping::InnerFirst), "Level")
        );
    }

    #[test]
    fn a_change_told_across_a_port_moves_the_version_once_by_the_rule() {
        let mut mirror = remote_levels(4);
        let lobby_1 = PlaceId::new(2);
        let put = |id: &str| Told {
            place: lobby_1,
            id: Some(id.to_string()),
            change: Change::Put {
                label: "Cato".into(),
                color: None,
                keys: None,
            },
        };
        assert_eq!(
            mirror.apply_told(4, None, &[put("7")], true),
            Ok(Applied { queued: 0 }),
            "stale"
        );
        assert_eq!(
            mirror.apply_told(6, None, &[put("7")], true),
            Err(Gap::Version {
                expected: 5,
                got: 6
            })
        );
        assert_eq!(mirror.tokens_of(lobby_1), []);
        // Two changes, one version.
        let took = Told {
            place: lobby_1,
            id: Some("7".into()),
            change: Change::Took,
        };
        assert_eq!(
            mirror.apply_told(5, Some(true), &[put("7"), took, put("8")], true),
            Ok(Applied { queued: 3 })
        );
        assert_eq!(mirror.marking_version, 5);
        assert_eq!(mirror.tokens_of(lobby_1), [TokenId::new(8)]);
        assert!(mirror.running);
        assert_eq!(
            mirror
                .place(PlaceId::new(1))
                .and_then(|p| p.subnet.as_ref())
                .map(|s| s.count),
            Some(3),
            "the count inside is the subnet's own events' to move"
        );
        // Without `tell`, nothing for the view.
        let before = mirror.events.len();
        mirror
            .apply_told(6, None, &[put("9")], false)
            .expect("applied");
        assert_eq!(mirror.events.len(), before);
        // A token nothing says the label of is paged.
        let back = Told {
            place: PlaceId::new(3),
            id: Some("4".into()),
            change: Change::PutBack { known: None },
        };
        assert_eq!(
            mirror.apply_told(7, None, &[back], true),
            Err(Gap::UnknownTokens(vec![(PlaceId::new(3), "4".into())]))
        );
        assert_eq!(mirror.marking_version, 7);
    }

    #[test]
    fn the_net_around_a_subnet_counts_what_it_puts_into_its_ports_and_its_events_their_own() {
        let mut mirror = remote_levels(4);
        let inside = |mirror: &Mirror, at: u32| {
            mirror
                .place(PlaceId::new(at))
                .and_then(|p| p.subnet.as_ref())
                .map(|s| s.count)
        };
        // The world's `Enter` into level 1's lobby: one more inside.
        let enter: Notification = serde_json::from_value(json!({
            "method": "fired",
            "params": {"transition": "Enter", "consumed": [["Door", "1"]],
                       "produced": [[{"place": "Level 1", "port": "Lobby"}, "5", "Ada"]],
                       "subnet_marking_versions": {"Level 1": 1},
                       "marking_version": 5, "running": false},
        }))
        .expect("reads");
        mirror.apply(enter).expect("applied");
        assert_eq!(inside(&mirror, 1), Some(4));
        assert_eq!(mirror.tokens_of(PlaceId::new(2)), [TokenId::new(5)]);
        // Level 2's own event: what it puts into its own places counts,
        // what it puts into a port of a subnet of its own does not.
        let walk: Notification = serde_json::from_value(json!({
            "method": "fired",
            "params": {"transition": "Down", "consumed": [["Lobby", "1"]],
                       "produced": [[{"place": "Cellar", "port": "Steps"}, "2", "Bram"]],
                       "marking_version": 9, "running": false},
        }))
        .expect("reads");
        assert_eq!(mirror.apply_nested("2", &walk), Touch::Nobody);
        assert_eq!(inside(&mirror, 4), Some(2));
    }

    /// A world of two levels built from one definition, each with a
    /// `Lobby` port, and a token in the world's `Door` and one in each
    /// lobby: three tokens of the same id, minted by three nets.
    fn world() -> Net {
        use petritype::{NetBuilder, TakeEdge};
        let level = |hero: &str| {
            let mut b = NetBuilder::new();
            let lobby = b.place::<String>("Lobby");
            let arena = b.place::<String>("Arena");
            b.port(lobby);
            b.seed(lobby, [hero.to_string()]);
            b.transition("Fight", (TakeEdge(lobby),), (arena,), |h: String| (h,));
            b.build().expect("a level")
        };
        let mut b = NetBuilder::new();
        let door = b.place::<String>("Door");
        b.seed(door, ["Ada".to_string()]);
        let one = b.subnet_place("Level 1", level("Bram"));
        let two = b.subnet_place("Level 2", level("Cato"));
        let lobby_1 = b.port_of::<String>(one, "Lobby");
        let lobby_2 = b.port_of::<String>(two, "Lobby");
        b.transition("Enter", (TakeEdge(door),), (lobby_1,), |h: String| (h,));
        b.transition("Climb", (TakeEdge(lobby_1),), (lobby_2,), |h: String| (h,));
        b.build().expect("a world")
    }

    #[test]
    fn a_net_with_subnet_places_is_read_with_its_ports_by_their_pairs_and_their_tokens_apart() {
        let net = world();
        let mirror = Mirror::from_local(&net, "world");
        let (door, level_1, lobby_1, level_2, lobby_2) = (
            PlaceId::new(0),
            PlaceId::new(1),
            PlaceId::new(2),
            PlaceId::new(3),
            PlaceId::new(4),
        );
        let kinds: Vec<PlaceKind> = mirror.places.iter().map(|place| place.kind).collect();
        assert_eq!(
            kinds,
            [
                PlaceKind::Ordinary,
                PlaceKind::Subnet,
                PlaceKind::Port(level_1),
                PlaceKind::Subnet,
                PlaceKind::Port(level_2),
            ]
        );
        // Two ports of one name, each found by its pair, neither by its
        // name alone.
        assert_eq!(mirror.port_id(level_1, "Lobby"), Some(lobby_1));
        assert_eq!(mirror.port_id(level_2, "Lobby"), Some(lobby_2));
        assert!(mirror.place_id("Lobby").is_err());
        assert_eq!(mirror.place_id("Door"), Ok(door));
        // One id, three tokens, each read through the place it is in.
        let id = TokenId::new(0);
        for (place, hero) in [(door, "Ada"), (lobby_1, "Bram"), (lobby_2, "Cato")] {
            assert_eq!(mirror.tokens_of(place), [id]);
            assert_eq!(mirror.label(place, id), Some(format!("{hero:?}")));
        }
        assert_eq!(
            mirror.place_of(id),
            Some(door),
            "a token named by its id alone"
        );
        // A subnet place's record, and each port's place in its subnet.
        let subnet = mirror.place(level_1).and_then(|p| p.subnet.as_ref());
        assert_eq!(
            subnet.map(|s| (s.name.as_str(), s.count)),
            Some(("Level 1", 1))
        );
        assert_eq!(
            subnet.map(|s| s.nested_id.clone()),
            net.subnet(level_1).map(|s| s.id().to_string())
        );
        let inner_lobby = PlaceId::new(0);
        assert_eq!(mirror.window_of(level_1, inner_lobby), Some(lobby_1));
        assert_eq!(mirror.window_of(level_2, inner_lobby), Some(lobby_2));
        assert_eq!(
            mirror.window_of(level_1, PlaceId::new(1)),
            None,
            "the arena"
        );
        let summary = mirror.place_summary(lobby_2).expect("a summary");
        assert_eq!(
            (summary.name.as_str(), summary.kind),
            ("Lobby", PlaceKind::Port(level_2))
        );
        // Seen from inside, the lobby is a port.
        let inside = Mirror::from_local(net.subnet(level_1).expect("a subnet"), "Level 1");
        let lobby = inside.place_summary(inner_lobby).expect("the lobby");
        assert!(lobby.port && lobby.kind == PlaceKind::Ordinary);
    }

    /// Whether a net is closed (DESIGN §3.17, protocol §5.1): every net is,
    /// unless it declares itself open. A mirror of a net in process takes
    /// the core's answers, `Net::is_closed` and `Net::is_open`: a level,
    /// which marks its lobby a port, is closed, and so is the world around
    /// it, which marks none of its own. A mirror of a state takes the
    /// topology's: no `open` is closed, `open: true` open, and the net
    /// around a subnet place, whose ports are the subnet's, closed. A kept
    /// shape keeps both.
    #[test]
    fn a_mirror_says_whether_its_net_is_closed_or_declared_open() {
        let net = world();
        let around = Mirror::from_local(&net, "world");
        assert_eq!((around.closed, around.open), (true, false));
        let level = net.subnet(PlaceId::new(1)).expect("a subnet");
        assert!(level.is_closed(), "the core's answer");
        let inside = Mirror::from_local(level, "Level 1");
        assert_eq!((inside.closed, inside.open), (true, false));
        let open_post = {
            let mut b = petritype::NetBuilder::new();
            let inbox = b.place::<String>("Inbox");
            b.place::<String>("Ledger");
            b.port(inbox);
            b.open();
            b.build().expect("a post")
        };
        let mirror = Mirror::from_local(&open_post, "");
        assert_eq!((mirror.closed, mirror.open), (false, true));

        let post = |open: Option<bool>| {
            let mut topology = json!({
                "places": [{"name": "Inbox", "port": true}, {"name": "Ledger"}],
            });
            if let Some(open) = open {
                topology["open"] = json!(open);
            }
            mirror_of("", 0, topology, json!({}))
        };
        let closed = post(None);
        assert_eq!((closed.closed, closed.open), (true, false));
        let said_false = post(Some(false));
        assert_eq!((said_false.closed, said_false.open), (true, false));
        let open = post(Some(true));
        assert_eq!((open.closed, open.open), (false, true));
        let kept = closed.kept_shape();
        assert_eq!((kept.closed, kept.open), (true, false), "kept");
        let levels = mirror_of(
            "levels",
            0,
            json!({
                "places": [{"name": "Door"},
                           {"name": "Level 1", "subnet": true, "stepping": "inner_first",
                            "ports": [{"name": "Lobby", "port": true}]}],
            }),
            json!({}),
        );
        assert_eq!((levels.closed, levels.open), (true, false));
    }
}
