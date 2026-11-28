//! How every system reads the net: [`NetReader`], the [`NetView`] it hands
//! out, and [`NetEvents`], the one write the mirror needs.
//!
//! The net a view shows is its *source*: a net in process, inserted as
//! [`NetRes`], or a net in another process reached through the shared
//! protocol, inserted as [`RemoteNet`]. Exactly one of them must be present.
//! Systems ask their questions of a [`NetView`] and never of the source
//! itself, so they do not care which one is present. Anything only a net in
//! process can answer (a typed token, its JSON, the tie-break) goes through
//! [`NetView::local`], and is shown only when that answers; what only a
//! remote net can say goes through [`NetView::remote`].

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use petritype::control::{Action, ControlKind, Node, Pressed, Value};
use petritype::style::{PlaceStyle, Rgb};
use petritype::{
    EdgeInfo, EdgeKind, Event, Filter, KeyValue, Keys, Net, PlaceId, PlaceInfo, PressError,
    SelectionFailed, SelectionFault, Stepping, TokenId, TransitionId, TransitionInfo,
};
use petritype_layout::{LayoutPlace, LayoutTransition, PlaceKind};
use serde_json::json;

use crate::local_views::LocalViews;
use crate::mirror::NetRes;
use crate::remote::{Followed, Outcome, PathStep, RemoteNet, TokenValue};

/// What a system that needs the net but finds no source says.
const NO_SOURCE: &str = "petritype-bevy has no net to show: insert a NetRes or a RemoteNet \
     resource before the app runs";

/// What a system that finds both sources says.
const BOTH_SOURCES: &str = "petritype-bevy has two nets to show: insert a NetRes or a RemoteNet \
     resource, not both";

/// Which net a set of ids belongs to.
///
/// Ids from one net mean nothing in another, so everything keyed by an id
/// (the view, the selection, the firing statistics, the fireable cache) is
/// thrown away when the epoch moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Epoch {
    /// A net in process: its id, and its topology counter.
    Local {
        /// The net's id, which a reset changes because it builds a new net.
        net: petritype::NetId,
        /// The net's `topology_counter`.
        topology: u64,
    },
    /// A net in another process: its protocol generation, and how many
    /// times the whole state has been fetched again within it.
    Remote {
        /// The generation the net process reports, which a reload moves on.
        generation: u64,
        /// How many whole-state refetches there have been in this
        /// generation.
        sync: u64,
    },
}

/// One place, as every source can describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PlaceSummary {
    /// The place.
    pub id: PlaceId,
    /// Its name, unique within the net.
    pub name: String,
    /// The type of the tokens it holds, as the source spells it.
    pub type_name: String,
    /// How many tokens it holds right now.
    pub count: usize,
    /// Whether its tokens have a JSON form.
    pub serializable: bool,
    /// Whether its tokens may hold nets of their own (DESIGN §3.5).
    pub nested: bool,
    /// How deep stepping fires the nets it holds beside the net around
    /// them (inner first, take turns, outer first or passive), for a place
    /// that holds nets: a nested place, or a subnet place of a net in
    /// process. `None` for a place that holds none, and for a remote place
    /// whose rule this viewer cannot read.
    pub stepping: Option<Stepping>,
    /// The keys it derives from its tokens, in declaration order; empty for
    /// a place that declares none (DESIGN §3.6).
    pub key_names: Vec<String>,
    /// What kind of place it is, as the layout is told (DESIGN §3.12): an
    /// ordinary place, a subnet place, which holds a net of its own and no
    /// tokens, or the place this net has for a port of one of its subnet
    /// places, [`PlaceKind::Port`] naming that subnet place. A port's
    /// [`name`](PlaceSummary::name) is the port's own, unique only among
    /// its subnet place's ports.
    pub kind: PlaceKind,
    /// Whether this net's definition marks the place a port, for a net
    /// around it to reach it through a subnet place: the port seen from
    /// inside, which is drawn dotted ([`PlaceLine`](crate::PlaceLine)).
    pub port: bool,
    /// The name of the group the net's definition puts it in, or `None` for
    /// a place in no group (DESIGN §3.13). The place a net has for a port
    /// of one of its subnet places is in none: it is drawn in its subnet
    /// place's box, and goes where the box goes.
    pub group: Option<String>,
}

impl PlaceSummary {
    /// The place as the layout takes it: its id, its name, its kind and
    /// its group.
    pub fn layout_place(&self) -> LayoutPlace {
        let place = LayoutPlace::new(self.id, self.name.clone(), self.kind);
        match &self.group {
            Some(group) => place.in_group(group.clone()),
            None => place,
        }
    }

    /// Whether this is the place a net has for a port of one of its subnet
    /// places: its tokens are the subnet's, under the subnet's ids.
    pub fn is_window(&self) -> bool {
        matches!(self.kind, PlaceKind::Port(_))
    }
}

/// What the subnet of one subnet place did, as the net around it sees it
/// (DESIGN §3.12): whether a transition fired in there, at whatever depth,
/// and the places this net has for its ports that the subnet's event took
/// a token from or put one into. What flashes the box and lights its ports,
/// and lights the thumbnail's cell. A net in process says it with
/// `Event::Subnet`, from which the view reads the same; a remote net with
/// the subnet's `nested` notifications, of which the mirror keeps this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SubnetActivity {
    /// The subnet place.
    pub(crate) place: PlaceId,
    /// Whether a transition fired inside.
    pub(crate) fired: bool,
    /// The ports a token left, by the places this net has for them.
    pub(crate) taken: Vec<PlaceId>,
    /// The ports a token came into.
    pub(crate) put: Vec<PlaceId>,
}

/// One net a token holds, as every source can describe it (DESIGN §3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InnerNet {
    /// Its name within the token: `""` for a token that is itself a net.
    pub name: String,
    /// Its stable id, the same while the token moves: the protocol's
    /// nested id for a remote net, the inner `NetId` for a net in process.
    pub nested_id: String,
    /// Its path as the source last gave it, one step per level from the
    /// loaded net down (protocol §12.1), or `None` for a net in process,
    /// which has no paths.
    pub path: Option<Vec<PathStep>>,
    /// The template that built it, if the source knows one. For a net in
    /// process, only with this crate's `serde` feature.
    pub template: Option<String>,
    /// How many tokens it holds, over all its places.
    pub count: usize,
}

/// One control a net declares (DESIGN §3.11): a widget the legend draws,
/// the node it acts on, and what kind of thing a press does, as every
/// source can describe it. The kinds, actions and values are the core's
/// own ([`petritype::control`]): a net in process hands them over as they
/// are, and a remote net's strings are read as them, a control of a kind or
/// an action this viewer does not know dropped with a warning.
///
/// The viewer never executes a control: [`NetEvents::press`] asks the net
/// to, by name, with the value its widget gave.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ControlInfo {
    /// Unique within the net: what a press names.
    pub name: String,
    /// What the legend shows.
    pub label: String,
    /// The widget, and so the value a press carries.
    pub kind: ControlKind,
    /// The place or transition it acts on, if it names one the net has.
    pub node: Option<Node>,
    /// What kind of thing a press does, for the legend's lighting only.
    pub action: Option<Action>,
    /// The widget's value before anyone touches it, for the kinds that have
    /// one: a toggle's state, a slider's number, a select's option.
    pub initial: Option<Value>,
}

impl ControlInfo {
    /// A control of a net in process, as the net declares it.
    fn of(control: &petritype::control::Control) -> Self {
        Self {
            name: control.name().to_string(),
            label: control.label().to_string(),
            kind: control.kind().clone(),
            node: control.node(),
            action: control.action(),
            initial: control.initial().cloned(),
        }
    }

    /// The controls a net in process declares, in declaration order.
    pub(crate) fn of_net(net: &Net) -> Vec<Self> {
        net.controls().iter().map(Self::of).collect()
    }
}

/// What a press came to, by the protocol's answer (§6.6): the control
/// applied something, chose to do nothing, or the press was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PressStatus {
    /// The control applied something; its effects are in the log.
    Pressed,
    /// The control chose to do nothing, and the answer says why.
    Nothing,
    /// The press was refused, with the protocol's error code:
    /// `unknown_control`, `invalid_params` or `internal`, the same for a
    /// net in process.
    Error(String),
}

/// The answer to one press of a control ([`NetEvents::press`]): which
/// control, how it went, and why, for `nothing` and for an error.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PressAnswer {
    /// The control pressed.
    pub control: String,
    /// How it went.
    pub status: PressStatus,
    /// Why nothing was done, or the error's message.
    pub reason: Option<String>,
}

impl PressAnswer {
    /// The answer a net in process gave: [`Net::press`]'s result, with
    /// its errors named by the protocol's codes, so that both sources
    /// answer alike.
    pub(crate) fn of_local(control: &str, result: Result<Pressed, PressError>) -> Self {
        let (status, reason) = match result {
            Ok(Pressed::Applied) => (PressStatus::Pressed, None),
            Ok(Pressed::Nothing(reason)) => (PressStatus::Nothing, Some(reason)),
            Err(error) => {
                let code = match error {
                    PressError::UnknownControl { .. } => "unknown_control",
                    PressError::WrongKind { .. } => "invalid_params",
                    _ => "internal",
                };
                (
                    PressStatus::Error(code.to_string()),
                    Some(error.to_string()),
                )
            }
        };
        Self {
            control: control.to_string(),
            status,
            reason,
        }
    }

    /// An answer the viewer gives itself, for a press it could not send.
    pub(crate) fn refused(control: &str, code: &str, reason: String) -> Self {
        Self {
            control: control.to_string(),
            status: PressStatus::Error(code.to_string()),
            reason: Some(reason),
        }
    }
}

/// A press's value as the protocol carries it (§6.6): absent for a button,
/// a boolean, a number (an integer when it is a whole one, which a runtime
/// that tells them apart reads as either), or a string.
pub(crate) fn value_json(value: &Value) -> Option<serde_json::Value> {
    match value {
        Value::Bool(flag) => Some(serde_json::Value::Bool(*flag)),
        Value::Number(number) => Some(
            if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
                json!(*number as i64)
            } else {
                json!(*number)
            },
        ),
        Value::Text(text) => Some(serde_json::Value::String(text.clone())),
        _ => None,
    }
}

/// One transition, as every source can describe it.
///
/// `detachable` and `params` are `None` where the source does not know them
/// (a Python net); `detail` holds a remote runtime's free key and value
/// rows, and is empty for a net in process.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TransitionSummary {
    /// The transition.
    pub id: TransitionId,
    /// Its name, unique within the net.
    pub name: String,
    /// Whether its switch is on.
    pub enabled: bool,
    /// Whether its body is running.
    pub in_flight: bool,
    /// Whether it may run off the net, if the source says.
    pub detachable: Option<bool>,
    /// Its input places, in declaration order, with how it reads each one.
    pub inputs: Vec<(PlaceId, EdgeKind)>,
    /// Its output places, in declaration order.
    pub outputs: Vec<PlaceId>,
    /// The types of the parameters it reads, if the source says.
    pub params: Option<Vec<String>>,
    /// Free key and value rows the source attaches, shown as they are.
    pub detail: Vec<(String, String)>,
    /// The name of the group the net's definition puts it in, or `None` for
    /// a transition in no group (DESIGN §3.13).
    pub group: Option<String>,
}

impl TransitionSummary {
    /// The transition as the layout takes it: its id, its name and its
    /// group.
    pub fn layout_transition(&self) -> LayoutTransition {
        let transition = LayoutTransition::new(self.id, self.name.clone());
        match &self.group {
            Some(group) => transition.in_group(group.clone()),
            None => transition,
        }
    }
}

/// Where a [`NetView`] reads from.
#[derive(Debug, Clone, Copy)]
enum Source<'a> {
    /// A net in process.
    Local(&'a Net),
    /// A mirror: of a net in another process, one of the mirrors its
    /// connection keeps (the net the canvas shows, or an inner view's,
    /// DESIGN §3.5), with `remote` the connection; or of an inner net of a
    /// net in process, kept from the outer log, with no connection.
    Mirror {
        /// The connection, for a remote net.
        remote: Option<&'a RemoteNet>,
        net: &'a Followed,
        /// Which net its ids belong to: for a remote net, its generation
        /// and the whole states that net has been given; for an inner net
        /// in process, its own id and topology counter.
        epoch: Epoch,
        /// Whether Reset may rebuild the net: the connection is live, or
        /// the net in process holding this inner net is resettable.
        resettable: bool,
    },
}

/// A borrowed, read-only view of whichever source is present.
///
/// Every question a system asks of the net is a method here, answered once
/// per source. Get one from [`NetReader::view`] or [`NetEvents::view`].
#[derive(Debug, Clone, Copy)]
pub struct NetView<'a> {
    source: Source<'a>,
}

impl<'a> NetView<'a> {
    /// A view of a net in process.
    pub(crate) fn of_local(net: &'a Net) -> Self {
        Self {
            source: Source::Local(net),
        }
    }

    /// A view of a net in another process: the net its canvas shows.
    pub(crate) fn of_remote(remote: &'a RemoteNet) -> Self {
        Self::of_inner(remote, remote.canvas(), remote.sync())
    }

    /// A view of a remote connection's loaded net, whatever its canvas
    /// shows.
    pub(crate) fn of_outer(remote: &'a RemoteNet) -> Self {
        Self::of_inner(remote, remote.outer(), remote.sync())
    }

    /// A view of one of a connection's mirrors, given whole `sync` times:
    /// the canvas's, or an inner view's.
    pub(crate) fn of_inner(remote: &'a RemoteNet, net: &'a Followed, sync: u64) -> Self {
        Self {
            source: Source::Mirror {
                remote: Some(remote),
                net,
                epoch: Epoch::Remote {
                    generation: net.mirror.generation,
                    sync,
                },
                resettable: remote.is_live(),
            },
        }
    }

    /// A view of the mirror of an inner net of a net in process, its ids
    /// those of `epoch`, Reset following the outer net's `resettable`
    /// (DESIGN §3.5).
    pub(crate) fn of_mirror(net: &'a Followed, epoch: Epoch, resettable: bool) -> Self {
        Self {
            source: Source::Mirror {
                remote: None,
                net,
                epoch,
                resettable,
            },
        }
    }

    /// The mirror a mirrored view reads.
    fn followed(&self) -> Option<&'a Followed> {
        match self.source {
            Source::Local(_) => None,
            Source::Mirror { net, .. } => Some(net),
        }
    }

    /// Which net the ids this view hands out belong to.
    pub fn epoch(&self) -> Epoch {
        match self.source {
            Source::Local(net) => Epoch::Local {
                net: net.id(),
                topology: net.topology_counter(),
            },
            Source::Mirror { epoch, .. } => epoch,
        }
    }

    /// A number that moves whenever the marking or a switch does: the
    /// net's `state_counter` for a net in process, the protocol's
    /// `marking_version` for a remote one.
    pub fn version(&self) -> u64 {
        match self.source {
            Source::Local(net) => net.state_counter(),
            Source::Mirror { net, .. } => net.mirror.marking_version,
        }
    }

    /// A number that moves whenever the fireable set may have: the version
    /// for a net in process, which recomputes the set from its guards, and
    /// the version together with the `fireable` notifications for a remote
    /// one, which is told the set.
    pub(crate) fn fireable_key(&self) -> (u64, u64) {
        match self.source {
            Source::Local(net) => (net.state_counter(), 0),
            Source::Mirror { net, .. } => (net.mirror.marking_version, net.mirror.fireable_stamp),
        }
    }

    /// How many firings have completed.
    pub fn fired_count(&self) -> u64 {
        match self.source {
            Source::Local(net) => net.fired_count(),
            Source::Mirror { net, .. } => net.mirror.progress.step_count,
        }
    }

    /// How many transitions have a body running.
    pub fn in_flight_count(&self) -> usize {
        match self.source {
            Source::Local(net) => net.in_flight().len(),
            Source::Mirror { net, .. } => net.mirror.in_flight_count(),
        }
    }

    /// Every place, in declaration order.
    pub fn places(&self) -> Vec<PlaceSummary> {
        match self.source {
            Source::Local(net) => net
                .places()
                .map(|(id, info)| place_summary(id, info))
                .collect(),
            Source::Mirror { net, .. } => net.mirror.place_summaries(),
        }
    }

    /// One place, or `None` if the net has no such place.
    pub fn place(&self, id: PlaceId) -> Option<PlaceSummary> {
        match self.source {
            Source::Local(net) => net
                .places()
                .find(|(p, _)| *p == id)
                .map(|(id, info)| place_summary(id, info)),
            Source::Mirror { net, .. } => net.mirror.place_summary(id),
        }
    }

    /// Every transition, in declaration order.
    pub fn transitions(&self) -> Vec<TransitionSummary> {
        match self.source {
            Source::Local(net) => net
                .transitions()
                .map(|(id, info)| transition_summary(id, info))
                .collect(),
            Source::Mirror { net, .. } => net.mirror.transition_summaries(),
        }
    }

    /// One transition, or `None` if the net has no such transition.
    pub fn transition(&self, id: TransitionId) -> Option<TransitionSummary> {
        match self.source {
            Source::Local(net) => net
                .transitions()
                .find(|(t, _)| *t == id)
                .map(|(id, info)| transition_summary(id, info)),
            Source::Mirror { net, .. } => net.mirror.transition_summary(id),
        }
    }

    /// The names of the net's groups, in the order its definition declares
    /// them (DESIGN §3.13): what the drawings frame its places and
    /// transitions under. Empty for a net that declares none. A subnet, or
    /// a net a token holds, has groups of its own, which its own view
    /// reads.
    pub fn groups(&self) -> Vec<String> {
        match self.source {
            Source::Local(net) => net.groups().map(str::to_string).collect(),
            Source::Mirror { net, .. } => net.mirror.groups.clone(),
        }
    }

    /// Every edge: for a net in process, transition by transition in
    /// declaration order, each one's inputs and then its outputs; for a
    /// remote net, in the order the state listed them.
    pub fn edges(&self) -> Vec<EdgeInfo> {
        match self.source {
            Source::Local(net) => net.edges().collect(),
            Source::Mirror { net, .. } => net.mirror.edges.clone(),
        }
    }

    /// How many tokens `place` holds.
    pub fn count(&self, place: PlaceId) -> usize {
        match self.source {
            Source::Local(net) => net.count(place),
            Source::Mirror { net, .. } => net.mirror.place(place).map_or(0, |p| p.count),
        }
    }

    /// How many tokens the group called `group` holds (DESIGN §3.13): every
    /// token in its places, a subnet place's being those its ports hold, as
    /// its closed box counts them. Zero for a name that is no group of the
    /// net.
    pub fn group_count(&self, group: &str) -> usize {
        crate::groups::group_count(self, group)
    }

    /// The tokens in `place`, oldest first. For a remote net, the ones the
    /// mirror knows: a place holding more than the state listed knows only
    /// its oldest, and [`count`](NetView::count) says how many there are.
    pub fn tokens(&self, place: PlaceId) -> Vec<TokenId> {
        match self.source {
            Source::Local(net) => net.tokens(place).map(|(token, _)| token).collect(),
            Source::Mirror { net, .. } => net.mirror.tokens_of(place),
        }
    }

    /// A token rendered for display, or `None` if it is not in `place`.
    pub fn label(&self, place: PlaceId, token: TokenId) -> Option<String> {
        match self.source {
            Source::Local(net) => net.label(place, token),
            Source::Mirror { net, .. } => net.mirror.label(place, token),
        }
    }

    /// The colour a token's runtime gave it: for a remote net its `color`
    /// (protocol §5.3), when it is `#rrggbb`; for a net in process the
    /// colour of the style its place is declared with (`Net::style`,
    /// DESIGN §3.7). `None` for a token without one, one whose colour
    /// cannot be read, and one that is not in `place`, which keeps the
    /// theme's colour.
    pub fn colour(&self, place: PlaceId, token: TokenId) -> Option<Color> {
        match self.source {
            Source::Local(net) => net
                .style(place, token)
                .and_then(|style| style.colour)
                .map(rgb_colour),
            Source::Mirror { net, .. } => net.mirror.colour(place, token).and_then(parse_colour),
        }
    }

    /// How a place is drawn, as the net declares it (protocol §5.1,
    /// `places[].style`): a rule the viewer evaluates, the one so far
    /// filling the place with the colour of the one token it holds. `None`
    /// for a place drawn as any other, or one the net does not have.
    pub fn place_style(&self, place: PlaceId) -> Option<PlaceStyle> {
        match self.source {
            Source::Local(net) => net
                .places()
                .find(|(id, _)| *id == place)
                .and_then(|(_, info)| info.style),
            Source::Mirror { net, .. } => net.mirror.place(place).and_then(|record| record.style),
        }
    }

    /// The controls the net declares, in declaration order (DESIGN
    /// §3.11): what the legend draws. Empty for a net that declares none.
    pub fn controls(&self) -> Vec<ControlInfo> {
        match self.source {
            Source::Local(net) => ControlInfo::of_net(net),
            Source::Mirror { net, .. } => net.mirror.controls.clone(),
        }
    }

    /// How many of `place`'s tokens the connection's filter lets through,
    /// while the net shown is projected through one (`set_filter`, DESIGN
    /// §3.6): read from the last state or count and kept since by the
    /// tokens that came and went. `None` when the net is not projected.
    pub fn projected_matching(&self, place: PlaceId) -> Option<usize> {
        match self.source {
            Source::Local(_) => None,
            Source::Mirror { net, .. } => net.projected_matching(place),
        }
    }

    /// How many of `place`'s tokens the view can know about: all of them
    /// for a net in process, the listed prefix for a remote net (DESIGN
    /// §4.3). Tokens past it have no entities, and nothing is known of their
    /// keys.
    pub(crate) fn known(&self, place: PlaceId) -> usize {
        match self.source {
            Source::Local(net) => net.count(place),
            Source::Mirror { net, .. } => net.mirror.known(place),
        }
    }

    /// A token's keys, or `None` if it is not in `place`, or its place
    /// declares none (DESIGN §3.6). A net in process derives them now
    /// (`Net::keys`); a remote one answers with the keys the last entry that
    /// listed the token carried.
    pub fn keys(&self, place: PlaceId, token: TokenId) -> Option<Keys> {
        match self.source {
            Source::Local(net) => net.keys(place, token),
            Source::Mirror { net, .. } => net.mirror.keys(place, token).cloned(),
        }
    }

    /// The values `key` takes over the net's tokens, in order of first
    /// appearance (place order, then token order): what a filter bar makes
    /// its toggles and tabs of. Empty for a key no place declares.
    ///
    /// A net in process answers from its index (`Net::distinct_values`). A
    /// remote net answers with the last `distinct` its process answered in
    /// this generation ([`RemoteNet::fetch_distinct`]), then any value of
    /// the tokens the mirror knows that it lacks; before an answer, with the
    /// known tokens' values alone, which are all of them unless a place holds
    /// more tokens than the mirror knows.
    pub fn distinct(&self, key: &str) -> Vec<KeyValue> {
        match self.source {
            Source::Local(net) => net.distinct_values(key, None),
            Source::Mirror { net, .. } => {
                let mut values: Vec<KeyValue> =
                    net.distinct_answer(key).unwrap_or_default().to_vec();
                for value in net.mirror.distinct(key) {
                    if !values.contains(&value) {
                        values.push(value);
                    }
                }
                values
            }
        }
    }

    /// Whether a token passes `filter`: it is in a place the filter covers
    /// ([`places`](Filter::places), [`prefix`](Filter::prefix)) and its keys
    /// pass every clause, by [`Filter::matches`]. A token whose place
    /// declares no keys passes only a filter without clauses, and a
    /// [`Clause::IsParam`](petritype::Clause::IsParam) or a
    /// [`Clause::IsInput`](petritype::Clause::IsInput) passes nothing: the
    /// viewer asks with the keys alone, from either source. A token that
    /// is not in `place` is asked as one without keys would be.
    pub fn matches(&self, filter: &Filter, place: PlaceId, token: TokenId) -> bool {
        if filter
            .places
            .as_ref()
            .is_some_and(|places| !places.contains(&place))
        {
            return false;
        }
        if let Some(prefix) = &filter.prefix
            && !self
                .place(place)
                .is_some_and(|info| info.name.starts_with(prefix.as_str()))
        {
            return false;
        }
        filter.matches(&self.keys(place, token).unwrap_or_default())
    }

    /// The nets a token holds, in the token's own order, or `None` for a
    /// token that holds none, or is not in `place` (DESIGN §3.5). A remote
    /// token that arrived by a notification has none until the read its
    /// arrival asks for is answered.
    pub fn inner_nets(&self, place: PlaceId, token: TokenId) -> Option<Vec<InnerNet>> {
        let nets: Vec<InnerNet> = match self.source {
            Source::Local(net) => net
                .nested(place, token)?
                .into_iter()
                .map(|(name, inner)| InnerNet {
                    name: name.to_string(),
                    nested_id: inner.id().to_string(),
                    path: None,
                    template: local_template(inner),
                    count: tokens_in(inner),
                })
                .collect(),
            Source::Mirror { net, remote, .. } => net
                .mirror
                .inner_nets(place, token)?
                .iter()
                .map(|net| InnerNet {
                    name: net.name.clone(),
                    nested_id: net.nested_id.clone(),
                    // A net in process has no paths.
                    path: remote.map(|_| net.path.clone()),
                    template: net.template.clone(),
                    count: net.count,
                })
                .collect(),
        };
        (!nets.is_empty()).then_some(nets)
    }

    /// How many tokens the nets a token holds hold between them: what its
    /// badge shows while it is hovered or selected, and its tooltip and
    /// the inspector say. `None` for a token that holds no nets, or is not
    /// in `place`.
    pub fn inner_count(&self, place: PlaceId, token: TokenId) -> Option<usize> {
        match self.source {
            Source::Local(net) => {
                let nets = net.nested(place, token)?;
                (!nets.is_empty()).then(|| nets.iter().map(|(_, inner)| tokens_in(inner)).sum())
            }
            Source::Mirror { net, .. } => net.mirror.inner_count(place, token),
        }
    }

    /// The subnet a subnet place holds (DESIGN §3.12), as the fields a
    /// token's net has: its name is the subnet place's, its nested id the
    /// subnet's `NetId` for a net in process and the protocol's nested id
    /// for a remote one, and `count` the tokens in its places, its ports
    /// included and the subnets inside it left to their own counts. `None`
    /// for a place that holds no subnet, or one the source cannot describe.
    pub fn subnet(&self, place: PlaceId) -> Option<InnerNet> {
        match self.source {
            Source::Local(net) => {
                let subnet = net.subnet(place)?;
                let name = net
                    .places()
                    .find(|(id, _)| *id == place)
                    .map(|(_, info)| info.name.to_string())
                    .unwrap_or_default();
                Some(InnerNet {
                    name,
                    nested_id: subnet.id().to_string(),
                    path: None,
                    template: local_template(subnet),
                    count: tokens_in(subnet),
                })
            }
            Source::Mirror { net, remote, .. } => {
                let record = net.mirror.place(place)?;
                let subnet = record.subnet.as_ref()?;
                Some(InnerNet {
                    name: record.name.clone(),
                    nested_id: subnet.nested_id.clone(),
                    // A net in process has no paths.
                    path: remote.map(|_| subnet.path.clone()),
                    template: subnet.template.clone(),
                    count: subnet.count,
                })
            }
        }
    }

    /// What the subnets of a remote net's subnet places did in this frame
    /// (DESIGN §3.12), read and never drained, since the canvas, a pane and
    /// the thumbnail may all draw one net. Empty for a net in process,
    /// whose subnets' events come in its log as `Event::Subnet`.
    pub(crate) fn subnet_activity(&self) -> &'a [SubnetActivity] {
        match self.source {
            Source::Local(_) => &[],
            Source::Mirror { net, .. } => &net.mirror.subnet_activity,
        }
    }

    /// The places this net has for the ports of the subnet place
    /// `subnet`, in the subnet's declaration order; empty for any other
    /// place.
    pub fn ports(&self, subnet: PlaceId) -> Vec<PlaceId> {
        self.places()
            .into_iter()
            .filter(|place| place.kind == PlaceKind::Port(subnet))
            .map(|place| place.id)
            .collect()
    }

    /// The place this net has for the port that is the place `inner` of
    /// the subnet of `subnet`: what an event the subnet told, in its own
    /// ids, is about out here. `None` for a place of the subnet that is not
    /// a port, and for a source that cannot say.
    pub(crate) fn window_of(&self, subnet: PlaceId, inner: PlaceId) -> Option<PlaceId> {
        match self.source {
            Source::Local(net) => {
                let name = net
                    .subnet(subnet)?
                    .places()
                    .find(|(id, _)| *id == inner)?
                    .1
                    .name;
                net.places()
                    .find(|(_, info)| info.port_of == Some(subnet) && info.name == name)
                    .map(|(id, _)| id)
            }
            Source::Mirror { net, .. } => net.mirror.window_of(subnet, inner),
        }
    }

    /// Whether the transition's switch is on.
    pub fn is_enabled(&self, transition: TransitionId) -> bool {
        match self.source {
            Source::Local(net) => net.is_enabled(transition),
            Source::Mirror { net, .. } => {
                net.mirror.transition(transition).is_some_and(|t| t.enabled)
            }
        }
    }

    /// Whether the transition's body is running.
    pub fn is_in_flight(&self, transition: TransitionId) -> bool {
        match self.source {
            Source::Local(net) => net.is_in_flight(transition),
            Source::Mirror { net, .. } => net
                .mirror
                .transition(transition)
                .is_some_and(|t| t.in_flight),
        }
    }

    /// The transitions that could fire right now, in declaration order.
    pub fn fireable(&self) -> Vec<TransitionId> {
        match self.source {
            Source::Local(net) => net.fireable(),
            Source::Mirror { net, .. } => net.mirror.fireable(),
        }
    }

    /// The transition's priority right now, or `None` if the source does
    /// not know it or the net has no such transition. A net in process
    /// gives a `NaN` as it is ([`local_priority`]); a runner leaves a `NaN`
    /// and an infinity out of its state (protocol §5.2), so a remote net's
    /// is `None` for both.
    pub fn priority_of(&self, transition: TransitionId) -> Option<f64> {
        match self.source {
            Source::Local(net) => net
                .transitions()
                .any(|(t, _)| t == transition)
                .then(|| local_priority(net, transition))
                .flatten(),
            Source::Mirror { net, .. } => {
                net.mirror.transition(transition).and_then(|t| t.priority)
            }
        }
    }

    /// Whether Reset may rebuild the net: for a net in process, whether it
    /// was declared resettable; for a remote net, whether the connection is
    /// live, because the net process rebuilds from its own factory.
    pub fn is_resettable(&self) -> bool {
        match self.source {
            Source::Local(net) => net.is_resettable(),
            Source::Mirror { resettable, .. } => resettable,
        }
    }

    /// Whether the net is **closed**, as every net is unless it declares
    /// itself open: from outside it (the program, a runner's requests, a
    /// body of a net around it) tokens are put, taken, removed or replaced
    /// only at its ports, and a net that marks none takes nothing from
    /// outside (petritype DESIGN §6.9, protocol §5.1 and §12.7; DESIGN
    /// §3.17 here). A net in process answers with [`Net::is_closed`]; a
    /// remote net, a token's net and a subnet as their own topology says,
    /// closed without `open`.
    pub fn is_closed(&self) -> bool {
        match self.source {
            Source::Local(net) => net.is_closed(),
            Source::Mirror { net, .. } => net.mirror.closed,
        }
    }

    /// Whether the net's definition declares it open, so that anyone
    /// outside it may write to any of its places: [`Net::is_open`] in
    /// process, the topology's `open` over a connection. The opposite of
    /// [`is_closed`](NetView::is_closed).
    pub fn is_open(&self) -> bool {
        match self.source {
            Source::Local(net) => net.is_open(),
            Source::Mirror { net, .. } => net.mirror.open,
        }
    }

    /// The net itself, if it is in process. Anything only such a net can
    /// answer (`token::<T>`, `json`, `tie_break`) goes through here.
    pub fn local(&self) -> Option<&'a Net> {
        match self.source {
            Source::Local(net) => Some(net),
            Source::Mirror { .. } => None,
        }
    }

    /// The remote net, if the source is one. What only a remote net can
    /// say (its runtime, its phase, the last heartbeat) goes through here.
    /// For a view of an inner view's net it is the connection, whose
    /// methods about "the net shown" are about the canvas's.
    pub fn remote(&self) -> Option<&'a RemoteNet> {
        match self.source {
            Source::Local(_) => None,
            Source::Mirror { remote, .. } => remote,
        }
    }

    /// A remote token's full value, once `get_token` has answered for it
    /// in this generation of the net viewed; `None` for a net in process.
    pub fn token_value(&self, token: TokenId) -> Option<&'a TokenValue> {
        self.followed()?.token_value(token)
    }

    /// Whether `get_token` failed for this remote token in this generation.
    pub(crate) fn token_unfetchable(&self, token: TokenId) -> bool {
        self.followed()
            .is_some_and(|net| net.token_unfetchable(token))
    }
}

/// A style's colour as a colour to draw with.
pub(crate) fn rgb_colour(Rgb(red, green, blue): Rgb) -> Color {
    Color::srgb_u8(red, green, blue)
}

/// A CSS hex colour, `#rrggbb` (protocol §5.3), as a colour to draw with;
/// `None` for anything else, which is ignored.
pub(crate) fn parse_colour(text: &str) -> Option<Color> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    Some(Color::srgb_u8(byte(0)?, byte(2)?, byte(4)?))
}

/// A view of whichever source is present: for a net in process, of the
/// inner net the canvas descended into, if it did (DESIGN §3.5).
///
/// # Panics
///
/// If neither or both are.
fn pick<'a>(
    local: Option<&'a NetRes>,
    remote: Option<&'a RemoteNet>,
    views: Option<&'a LocalViews>,
) -> NetView<'a> {
    match (local, remote) {
        (Some(local), None) => views
            .and_then(|views| views.canvas_net_view(&local.0))
            .unwrap_or_else(|| NetView::of_local(&local.0)),
        (None, Some(remote)) => NetView::of_remote(remote),
        (None, None) => panic!("{NO_SOURCE}"),
        (Some(_), Some(_)) => panic!("{BOTH_SOURCES}"),
    }
}

/// Checks at startup that exactly one source is present, so that a missing
/// or doubled resource is reported plainly before anything else runs.
pub(crate) fn check_source(local: Option<Res<NetRes>>, remote: Option<Res<RemoteNet>>) {
    match (local.is_some(), remote.is_some()) {
        (false, false) => panic!("{NO_SOURCE}"),
        (true, true) => panic!("{BOTH_SOURCES}"),
        _ => {}
    }
}

/// A place as a [`PlaceSummary`].
fn place_summary(id: PlaceId, info: PlaceInfo<'_>) -> PlaceSummary {
    PlaceSummary {
        id,
        name: info.name.to_string(),
        type_name: info.type_name.to_string(),
        count: info.count,
        serializable: info.serializable,
        nested: info.nested,
        stepping: info.stepping,
        key_names: info.key_names.iter().map(|name| name.to_string()).collect(),
        kind: kind_of(&info),
        port: info.port,
        group: info.group.map(str::to_string),
    }
}

/// What kind of place a net in process says a place is.
pub(crate) fn kind_of(info: &PlaceInfo<'_>) -> PlaceKind {
    match (info.subnet, info.port_of) {
        (true, _) => PlaceKind::Subnet,
        (false, Some(subnet)) => PlaceKind::Port(subnet),
        (false, None) => PlaceKind::Ordinary,
    }
}

/// The place of its subnet that the port `window` of a net in process is,
/// in the subnet's own ids: the subnet's place of the port's name, names
/// being unique within the subnet.
pub(crate) fn port_in(net: &Net, window: PlaceId) -> Option<PlaceId> {
    let (_, info) = net.places().find(|(id, _)| *id == window)?;
    net.subnet(info.port_of?)?.place_named(info.name)
}

/// How many tokens a net in process holds, over all its places: its ports
/// included, the places it has for the ports of its own subnet places left
/// out, since those tokens are their subnets' and counted there (protocol
/// §12.7).
pub(crate) fn tokens_in(net: &Net) -> usize {
    net.places()
        .filter(|(_, info)| info.port_of.is_none())
        .map(|(_, info)| info.count)
        .sum()
}

/// The priority of a transition of a net in process. A priority closure
/// that returns `NaN` is an error to the core, since no choice can rank it,
/// and a step that meets it fails; the viewer shows that priority as the
/// `NaN` it is, for the inspector to say so.
pub(crate) fn local_priority(net: &Net, transition: TransitionId) -> Option<f64> {
    match net.priority_of(transition) {
        Ok(priority) => Some(priority),
        Err(SelectionFailed {
            why: SelectionFault::NanPriority { .. },
            ..
        }) => Some(f64::NAN),
        Err(failed) => {
            warn!("the priority of a transition could not be read: {failed}");
            None
        }
    }
}

/// The template that built a net in process, which the core keeps only
/// with its `serde` feature.
#[cfg(feature = "serde")]
pub(crate) fn local_template(net: &Net) -> Option<String> {
    net.template().map(str::to_string)
}

/// Without the `serde` feature the core keeps no templates.
#[cfg(not(feature = "serde"))]
pub(crate) fn local_template(_net: &Net) -> Option<String> {
    None
}

/// A transition of a net in process as a [`TransitionSummary`].
fn transition_summary(id: TransitionId, info: TransitionInfo<'_>) -> TransitionSummary {
    TransitionSummary {
        id,
        name: info.name.to_string(),
        enabled: info.enabled,
        in_flight: info.in_flight,
        detachable: Some(info.detachable),
        inputs: info.inputs.to_vec(),
        outputs: info.outputs.to_vec(),
        params: Some(info.params.iter().map(|p| p.to_string()).collect()),
        detail: Vec::new(),
        group: info.group.map(str::to_string),
    }
}

/// The net, read-only, from whichever source is present: what every system
/// that only looks at the net takes.
///
/// It holds the source resources as options and does not write to any of
/// them, so any number of systems holding one can run side by side. The one
/// system that must also write, the mirror draining the event log, takes
/// [`NetEvents`] instead: a system cannot hold a resource both shared and
/// exclusively.
#[derive(SystemParam, Debug)]
pub struct NetReader<'w> {
    local: Option<Res<'w, NetRes>>,
    remote: Option<Res<'w, RemoteNet>>,
    views: Option<Res<'w, LocalViews>>,
}

impl NetReader<'_> {
    /// A view of the source.
    ///
    /// # Panics
    ///
    /// If there is no source, or two: neither or both of [`NetRes`] and
    /// [`RemoteNet`] have been inserted.
    pub fn view(&self) -> NetView<'_> {
        pick(
            self.local.as_deref(),
            self.remote.as_deref(),
            self.views.as_deref(),
        )
    }

    /// A view of the outer net, whatever the canvas shows: the loaded net,
    /// or the net in process, never an inner net the canvas descended
    /// into. What the legend reads, since controls are the outer net's
    /// (DESIGN §3.11).
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn outer(&self) -> NetView<'_> {
        pick_outer(self.local.as_deref(), self.remote.as_deref())
    }

    /// Whether the canvas shows the outer net, so that the outer net's ids
    /// are the canvas's: not descended into an inner net.
    pub(crate) fn shows_outer(&self) -> bool {
        shows_outer(self.remote.as_deref(), self.views.as_deref())
    }
}

/// A view of the outer net of whichever source is present.
///
/// # Panics
///
/// If neither or both are.
fn pick_outer<'a>(local: Option<&'a NetRes>, remote: Option<&'a RemoteNet>) -> NetView<'a> {
    match (local, remote) {
        (Some(local), None) => NetView::of_local(&local.0),
        (None, Some(remote)) => NetView::of_outer(remote),
        (None, None) => panic!("{NO_SOURCE}"),
        (Some(_), Some(_)) => panic!("{BOTH_SOURCES}"),
    }
}

/// Whether the canvas shows the outer net: a remote connection's canvas
/// reads no inner view, a net in process's has descended into none.
fn shows_outer(remote: Option<&RemoteNet>, views: Option<&LocalViews>) -> bool {
    match remote {
        Some(remote) => remote.canvas_net().is_none(),
        None => views.is_none_or(|views| views.canvas_view().is_none()),
    }
}

/// The source's event log, for the mirror to drain, and a view of the
/// source beside it.
///
/// Draining is the one write the mirror makes, so this holds the source
/// resources exclusively; that is why it carries its own
/// [`view`](NetEvents::view) rather than sitting beside a [`NetReader`] in
/// the same system.
#[derive(SystemParam, Debug)]
pub struct NetEvents<'w> {
    local: Option<ResMut<'w, NetRes>>,
    remote: Option<ResMut<'w, RemoteNet>>,
    views: Option<ResMut<'w, LocalViews>>,
}

impl NetEvents<'_> {
    /// Every event the source has logged since the last drain, oldest
    /// first: the net's own log for a net in process, the events the
    /// mirror translated from notifications for a remote one. For a net in
    /// process whose canvas shows an inner net, that net's events, from the
    /// `Nested` ones of the log (DESIGN §3.5); every event of the log is
    /// routed to the inner views open, whatever the canvas shows.
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn drain(&mut self) -> Vec<Event> {
        match (self.local.as_mut(), self.remote.as_mut()) {
            (Some(local), None) => {
                let events: Vec<Event> = local.0.drain_events().collect();
                match self.views.as_mut() {
                    Some(views) => views.route(&local.0, &events).unwrap_or(events),
                    None => events,
                }
            }
            (None, Some(remote)) => remote.drain_events(),
            (None, None) => panic!("{NO_SOURCE}"),
            (Some(_), Some(_)) => panic!("{BOTH_SOURCES}"),
        }
    }

    /// A view of the source.
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn view(&self) -> NetView<'_> {
        pick(
            self.local.as_deref(),
            self.remote.as_deref(),
            self.views.as_deref(),
        )
    }

    /// A view of the outer net, whatever the canvas shows, as
    /// [`NetReader::outer`] gives it.
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn outer(&self) -> NetView<'_> {
        pick_outer(self.local.as_deref(), self.remote.as_deref())
    }

    /// Presses the outer net's control named `control` with `value`, the
    /// value its widget gave (DESIGN §3.11): the net runs it, and its
    /// effects come back as events, as a step's do.
    ///
    /// For a net in process this is [`Net::press`], answered at once: the
    /// answer is `Some`, and the events are in the log for the next drain.
    /// For a remote net it sends `press {control, value?}` (no `value` for
    /// [`Value::None`], a button's) and returns `None`: the answer comes
    /// with a later pump, and [`press_answers`](NetEvents::press_answers)
    /// hands it over. A press the connection cannot send is answered at
    /// once, as an error.
    ///
    /// # Panics
    ///
    /// If there is no source, or two.
    pub fn press(&mut self, control: &str, value: Value) -> Option<PressAnswer> {
        match (self.local.as_mut(), self.remote.as_mut()) {
            (Some(local), None) => Some(PressAnswer::of_local(
                control,
                local.0.press(control, value),
            )),
            (None, Some(remote)) => {
                let mut params = json!({ "control": control });
                if let Some(value) = value_json(&value) {
                    params["value"] = value;
                }
                match remote.request("press", params) {
                    Ok(_) => None,
                    Err(error) => Some(PressAnswer::refused(control, "internal", error.0)),
                }
            }
            (None, None) => panic!("{NO_SOURCE}"),
            (Some(_), Some(_)) => panic!("{BOTH_SOURCES}"),
        }
    }

    /// The answers to remote presses that have come since the last call,
    /// oldest first; always empty for a net in process, whose presses are
    /// answered at once.
    pub fn press_answers(&mut self) -> Vec<PressAnswer> {
        let Some(remote) = self.remote.as_mut() else {
            return Vec::new();
        };
        remote
            .take_outcomes(|outcome| matches!(outcome, Outcome::Press { .. }))
            .into_iter()
            .filter_map(|outcome| match outcome {
                Outcome::Press {
                    control,
                    status,
                    reason,
                } => Some(PressAnswer {
                    control,
                    status,
                    reason,
                }),
                _ => None,
            })
            .collect()
    }

    /// The tokens whose counts changed with no event of their own since the
    /// last call: a remote token whose inner net moved, or whose nets a read
    /// brought. A net in process says so with `Event::Nested`, so none.
    pub(crate) fn drain_touched(&mut self) -> Vec<TokenId> {
        match self.remote.as_mut() {
            Some(remote) => remote.drain_touched(),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_is_read_as_rrggbb_and_anything_else_is_ignored() {
        assert_eq!(
            parse_colour("#d94f4f"),
            Some(Color::srgb_u8(0xd9, 0x4f, 0x4f))
        );
        assert_eq!(parse_colour("#00FF7f"), Some(Color::srgb_u8(0, 0xff, 0x7f)));
        for unreadable in [
            "d94f4f", "#d94f4", "#d94f4f0", "#+f0000", "#gg0000", "red", "", "#",
        ] {
            assert_eq!(parse_colour(unreadable), None, "{unreadable:?}");
        }
    }

    /// A net in process says whether it is closed and whether it declares
    /// itself open through the core's own answers (DESIGN §3.17), and so
    /// does the mirror of a net in process an inner view draws from: a post
    /// is closed unless it is declared open, whether it marks its inbox a
    /// port or not.
    #[test]
    fn a_net_in_process_says_whether_it_is_closed_or_declared_open() {
        use petritype::NetBuilder;

        let post = |port: bool, open: bool| {
            let mut b = NetBuilder::new();
            let inbox = b.place::<String>("Inbox");
            b.place::<String>("Ledger");
            if port {
                b.port(inbox);
            }
            if open {
                b.open();
            }
            b.build().expect("a post")
        };
        for (port, open, closed) in [
            (true, false, true),
            (true, true, false),
            (false, false, true),
            (false, true, false),
        ] {
            let net = post(port, open);
            let view = NetView::of_local(&net);
            assert_eq!(
                (view.is_closed(), view.is_open()),
                (closed, open),
                "port {port}, open {open}"
            );
            let mut followed = Followed::default();
            followed.mirror = crate::remote::Mirror::from_local(&net, "");
            let mirrored = NetView::of_mirror(&followed, view.epoch(), false);
            assert_eq!(
                (mirrored.is_closed(), mirrored.is_open()),
                (closed, open),
                "mirrored: port {port}, open {open}"
            );
        }
    }
}
