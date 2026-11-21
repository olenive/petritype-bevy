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

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Mutex, OnceLock, PoisonError};

use bevy::log::warn;
use petritype::{
    Clause, EdgeInfo, EdgeKind, Event, Filter, KeyValue, Keys, Net, PlaceId, Stepping, TokenId,
    TransitionId,
};
use serde_json::Value;

use petritype::control::{Action, ControlKind, Node, Value as ControlValue};
use petritype::style::PlaceStyle;
use petritype_layout::PlaceKind;

use super::PathStep;
use super::wire::{self, NetRef, Notification, PlaceTokens, State};
use crate::reader::{ControlInfo, PlaceSummary, TransitionSummary};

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
    /// name.
    pub(crate) port_in: Option<PlaceId>,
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
    /// view to redraw their badges; drained by the view.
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

/// Reads a wire token id.
fn token_id(id: &str) -> Result<TokenId, Gap> {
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
            ..Mirror::default()
        };
        for (i, place) in state.topology.places.into_iter().enumerate() {
            let id = PlaceId::new(index(i)?);
            if mirror.place_ids.insert(place.name.clone(), id).is_some() {
                return Err(format!("the state names two places {:?}", place.name));
            }
            let style = place
                .style
                .as_ref()
                .and_then(|style| place_style(&place.name, style));
            let rule = place
                .stepping
                .as_deref()
                .and_then(|rule| stepping(&place.name, rule));
            mirror.places.push(RemotePlace {
                type_name: place.type_name,
                serializable: place.serializable,
                nested: place.nested,
                stepping: rule,
                key_names: place.key_names,
                style,
                ..RemotePlace::named(place.name)
            });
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
            for token in marking.tokens {
                let Ok(id) = token_id(&token.id) else {
                    warn!(
                        "skipped token {:?} in {name:?}: its id is not a decimal integer",
                        token.id
                    );
                    continue;
                };
                let keys = mirror.keys_of(place, token.keys);
                mirror.put_back(place, id, token.label, token.color, keys);
                mirror.set_nets(place, id, token.nets);
            }
            // The true count, which the listed tokens may fall short of,
            // and under a projection how many match.
            if let Some(record) = mirror.place_mut(place) {
                record.count = marking.count;
                record.matching = marking.matching;
            }
        }
        // A whole state is drawn from scratch: nothing to redraw.
        mirror.touched.clear();
        Ok(mirror)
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
                priority: Some(net.priority_of(id)),
                detail: Vec::new(),
            });
        }
        mirror.fireable = net.fireable().into_iter().collect();
        mirror.edges = net.edges().collect();
        mirror.controls = ControlInfo::of_net(net);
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
    /// kind is not the core's to carry, and is dropped.
    fn edge(&self, edge: &wire::Edge) -> Option<EdgeInfo> {
        let place = *self.place_ids.get(&edge.place)?;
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

    /// A wire filter as the core's: places by name become ids, a name the
    /// net does not have is dropped (with a warning), and a clause with
    /// neither `values` nor `param` accepts nothing.
    pub(crate) fn filter(&self, filter: &wire::Filter) -> Filter {
        let clauses = filter
            .clauses
            .iter()
            .map(|clause| match (&clause.values, &clause.param) {
                (None, Some(param)) => Clause::IsParam {
                    key: clause.key.clone(),
                    param: param.clone(),
                },
                (values, _) => Clause::In {
                    key: clause.key.clone(),
                    values: values.clone().unwrap_or_default(),
                },
            })
            .collect();
        let places = filter.places.as_ref().map(|names| {
            names
                .iter()
                .filter_map(|name| {
                    let id = self.place_ids.get(name).copied();
                    if id.is_none() {
                        warn!("a filter names {name:?}, which is not a place of the net");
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

    /// A core filter in the protocol's shape (§13.2), places by name, for a
    /// request that carries one (`query`, `set_filter`). A place this net
    /// does not have is left out.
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
                // A clause this version does not know cannot be written.
                _ => None,
            })
            .collect();
        let mut json = serde_json::json!({ "clauses": clauses });
        if let Some(places) = &filter.places {
            let names: Vec<&str> = places
                .iter()
                .filter_map(|place| self.place(*place).map(|p| p.name.as_str()))
                .collect();
            json["places"] = serde_json::json!(names);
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

    /// A place by name.
    pub(crate) fn place_id(&self, name: &str) -> Result<PlaceId, Gap> {
        self.place_ids
            .get(name)
            .copied()
            .ok_or_else(|| Gap::UnknownName(name.to_string()))
    }

    /// A transition by name.
    fn transition_id(&self, name: &str) -> Result<TransitionId, Gap> {
        self.transition_ids
            .get(name)
            .copied()
            .ok_or_else(|| Gap::UnknownName(name.to_string()))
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
    /// alone. What a reader of the protocol's `{place, port}` names a port
    /// by (protocol §12.7), which this version does not read yet.
    #[allow(dead_code)]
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

    /// `[place, id]` entries in the core's ids.
    fn resolve(&self, entries: &[wire::Consumed]) -> Result<Vec<(PlaceId, TokenId)>, Gap> {
        entries
            .iter()
            .map(|entry| Ok((self.place_id(&entry.place)?, token_id(&entry.id)?)))
            .collect()
    }

    /// Produced entries in the core's ids, with their labels, colours and
    /// keys.
    fn resolve_produced(&self, entries: &[wire::Produced]) -> Result<Vec<Arrival>, Gap> {
        entries
            .iter()
            .map(|entry| {
                let place = self.place_id(&entry.place)?;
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
    /// listing of it: an empty list is none. The view redraws its badge.
    pub(crate) fn set_nets(&mut self, place: PlaceId, token: TokenId, nets: Option<Vec<NetRef>>) {
        let Some(mut known) = self.remove_known(place, token) else {
            return;
        };
        self.unindex(&known);
        known.nets = nets.filter(|nets| !nets.is_empty());
        self.index(token, &known);
        self.insert_known(token, known);
        self.landed_nested.retain(|t| *t != token);
        self.touched.push(token);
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
    /// if a token the mirror knows holds it (DESIGN §3.5): `added` one more,
    /// `removed` one fewer, `fired` its produced less its consumed,
    /// `launched` its consumed fewer, `distributed` its produced more, a
    /// `failed` that restored its consumed back; nothing else moves it. An
    /// inner `reloaded` says the net was replaced wholesale, and the count
    /// can only be read again.
    pub(crate) fn apply_nested(&mut self, nested_id: &str, event: &Notification) -> Touch {
        let Some(&(place, token)) = self.holders.get(nested_id) else {
            return Touch::Nobody;
        };
        let delta: isize = match event {
            Notification::Added { .. } => 1,
            Notification::Removed { .. } => -1,
            Notification::Fired {
                consumed, produced, ..
            } => produced.len() as isize - consumed.len() as isize,
            Notification::Launched { consumed, .. } => -(consumed.len() as isize),
            Notification::Distributed { produced, .. } => produced.len() as isize,
            Notification::Failed {
                restored: true,
                consumed,
                ..
            } => consumed.len() as isize,
            Notification::Reloaded { .. } => return Touch::Lost(token),
            _ => 0,
        };
        if delta != 0 {
            let net = self
                .record_of_mut(place, token)
                .and_then(|known| known.nets.as_mut())
                .and_then(|nets| nets.iter_mut().find(|net| net.nested_id == nested_id));
            if let Some(net) = net {
                net.count = net.count.saturating_add_signed(delta);
                self.touched.push(token);
            }
        }
        Touch::Held(token)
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
                    self.restore(&taken, &consumed, flying, &mut unknown);
                } else {
                    self.discard(&taken, &consumed, &flying, &mut unknown);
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
                id,
                label,
                color,
                keys,
                ..
            } => {
                let p = self.place_id(&place)?;
                let token = token_id(&id)?;
                let keys = self.keys_of(p, keys);
                // Under a projection, an arrival no firing in flight
                // explains may be a token coming to match, already counted.
                self.doubt |= self.projected && !self.is_airborne(token);
                self.put_back(p, token, label, color, keys);
                self.note_landed(p, token);
                self.events.push(Event::Added { place: p, token });
            }
            Notification::Removed { place, id, .. } => {
                let p = self.place_id(&place)?;
                let token = token_id(&id)?;
                // And a departure, one that stopped matching, still there.
                self.doubt |= self.projected && !self.is_airborne(token);
                match self.take(p, token) {
                    Some(known) => self.release(&known, true),
                    None => unknown.push((p, id)),
                }
                self.events.push(Event::Removed { place: p, token });
            }
            Notification::Mutated {
                place,
                id,
                label,
                color,
                keys,
                ..
            } => {
                let p = self.place_id(&place)?;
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
            Notification::Hidden { kind, place, .. } => {
                let p = self.place_id(&place)?;
                if let Some(record) = self.place_mut(p) {
                    match kind.as_str() {
                        "added" => record.count += 1,
                        "removed" => record.count = record.count.saturating_sub(1),
                        _ => {}
                    }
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
    /// added entry carries no `nets` (protocol §12.2), so they are read.
    fn note_landed(&mut self, place: PlaceId, token: TokenId) {
        let nested = self.place(place).is_some_and(|record| record.nested);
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
                    let reread = record.nets.is_some();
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
        for record in &mut self.places {
            let marking = state.marking.places.get(&record.name);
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
    /// read, both `Go`'s) are the core's `Drain` and `Survey`, with no
    /// filter even when one is sent; a kind this version does not know is
    /// still a plain edge.
    #[test]
    fn drain_and_survey_edges_are_read_as_the_cores_kinds() {
        let input = |place: u32, transition: u32, kind| EdgeInfo::Input {
            place: PlaceId::new(place),
            transition: TransitionId::new(transition),
            kind,
            filter: None,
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
        // know, and `Go`'s drain with a filter beside its plain read.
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
}
