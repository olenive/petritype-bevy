//! The history of every net of a session, on one sequence (DESIGN §3.14).
//!
//! [`Histories`] keeps an [`EventLog`] for the loaded net, or the net in
//! process, and one for every inner net, a net a token carries or a subnet,
//! at any depth, from that net's first event, keyed by the id that stays
//! with it while its token moves: its nested id, or for a net in process
//! its own net id. A net that never does anything has none and costs
//! nothing. Whether a view shows a net or not makes no difference: every
//! inner net's events reach the viewer whole in every mode, and are
//! recorded as they come.
//!
//! Every entry of every log is stamped on one sequence, so that a position
//! in one net's log names the same moment in every other's: in process,
//! each event the net in process logs is one position, and an inner net's
//! event, lifted into that log wrapped once per level, takes the position
//! of its wrapper; remotely, each notification that moves a net is one
//! position, in the order the notifications came. A correction a view's
//! state makes, a count or a flight the log did not lead to, takes a
//! position of its own.
//!
//! An inner net's log begins on its state when it is first seen, worked
//! back through what it did before it could be read
//! ([`Standing::worked_back`], [`Roster::worked_back`]): in process the net
//! is read at the end of the frame its first event came in, or at the
//! landing when a firing holds its token; remotely the connection reads its
//! state once, and the notifications that came while that read was in the
//! air are the entries worked back through.
//!
//! Each entry carries the [`Look`] of the tokens it put down or changed, a
//! label cut to [`RecordSettings::label_cap`] and a colour, read off the
//! net in process at the end of the frame, or from the line that told it.
//! Each net's history also keeps which inner nets each of its tokens holds
//! ([`NetHistory::carried`]), so that a disc of the history can stand for
//! its net across a drain and refill.
//!
//! Each inner net's shape is kept from its first event too, in process read
//! off the net with its subnets', remotely from the record's one read of its
//! state, and counted in the budget: what the canvas draws the net from when
//! a descent made while the history is on opens it as it stood then,
//! whether it lives where it was, lives elsewhere or is gone (DESIGN §3.14,
//! [`opening`]). Turning the history off takes the canvas off such views
//! ([`leave_kept_views`]).
//!
//! The histories are the session's: a reset, a reload, a new connection
//! and turning the recording off drop them all.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use bevy::prelude::*;
use petritype::{Event, Net, PlaceId, TokenId, TransitionId};
use petritype_activity::{Entry, EventLog, Look, Roster, Standing};

use crate::inner_nets::{InnerNets, InnerNetsMut, Inners};
use crate::local_views::{Change, changes};
use crate::reader::{Epoch, NetView};
use crate::remote::{Mirror, NetChange, RemoteNet, Taped, WireLook};
use crate::thumbnail::{RecordSettings, Run};

/// The key of a net's history: `None` for the loaded net or the net in
/// process, or an inner net's id, its nested id or its own net id.
pub type NetName = Option<String>;

/// One net's history: its log on the session's sequence, the counts and
/// flights after its last entry, and the inner nets its tokens hold.
#[derive(Debug)]
pub struct NetHistory {
    log: EventLog,
    /// The counts and flights after the last entry.
    standing: Standing,
    /// The log's number, which a player of it follows.
    number: u64,
    /// When the log began, by the app's clock: an entry's time is from here.
    began: Duration,
    /// The position of its last entry, or of its start.
    last: u64,
    /// The positions it took in this frame, the first and the last.
    frame: Option<(u64, u64)>,
    /// The inner nets each token holds, by their ids, as far as known.
    carried: HashMap<TokenId, Vec<String>>,
    /// The version of the view its counts were last compared with.
    compared: Option<u64>,
}

impl NetHistory {
    /// A history begun at the position `at`, `now` by the app's clock, on
    /// `standing` and `tokens`, with a ring of `events` entries.
    fn begin(
        standing: Standing,
        tokens: Roster,
        number: u64,
        (at, now): (u64, Duration),
        events: usize,
    ) -> Self {
        let log = EventLog::new(Some(events), Some(crate::clock::now()), standing.clone())
            .with_tokens(tokens);
        Self {
            log,
            standing,
            number,
            began: now,
            last: at,
            frame: None,
            carried: HashMap::new(),
            compared: None,
        }
    }

    /// The log.
    pub fn log(&self) -> &EventLog {
        &self.log
    }

    /// The log's number: a log started afresh has another.
    pub fn number(&self) -> u64 {
        self.number
    }

    /// The counts and flights after the last entry.
    pub fn standing(&self) -> &Standing {
        &self.standing
    }

    /// The positions on the session's sequence this net's log took in this
    /// frame, the first and the last: what a recorder marks its bin with.
    pub fn frame(&self) -> Option<(u64, u64)> {
        self.frame
    }

    /// The position of its last entry, or of its start.
    pub fn last(&self) -> u64 {
        self.last
    }

    /// The ids of the inner nets `token` holds, as far as the history knows
    /// them: from a read of the token, or from an event of the net it holds.
    pub fn carried(&self, token: TokenId) -> &[String] {
        self.carried.get(&token).map_or(&[], Vec::as_slice)
    }

    /// Adds an entry at position `seq`, `now` by the app's clock.
    fn push(&mut self, entry: Entry, seq: u64, now: Duration, looks: Vec<(TokenId, Look)>) {
        self.standing.advance(&entry);
        self.log
            .push_with(entry, seq, now.saturating_sub(self.began), looks);
        self.last = self.last.max(seq);
        self.frame = Some(match self.frame {
            Some((first, last)) => (first.min(seq), last.max(seq)),
            None => (seq, seq),
        });
    }

    /// About how many bytes it holds: its log, labels included, and what it
    /// knows of the nets its tokens hold.
    pub fn bytes(&self) -> usize {
        let carried: usize = self
            .carried
            .values()
            .map(|nets| 32 + nets.iter().map(|id| 24 + id.len()).sum::<usize>())
            .sum();
        std::mem::size_of::<NetHistory>() + self.log.bytes() + carried
    }

    /// Notes that `token` holds the nets `nets`.
    fn carry(&mut self, token: TokenId, nets: Vec<String>) {
        if !nets.is_empty() {
            self.carried.insert(token, nets);
        }
    }
}

/// Every net's history in the session, on one sequence: see the module's
/// documentation. Kept by [`ThumbnailPlugin`](crate::ThumbnailPlugin) and
/// read by the [`History`](crate::History), which plays the canvas's net's.
#[derive(Resource, Debug, Default)]
pub struct Histories {
    /// The run the histories belong to: another is a reset, a reload or a
    /// new connection.
    run: Option<Run>,
    /// The last position taken on the sequence, 0 before the first:
    /// positions start at 1, so that the moment just before a net's first
    /// entry, where its log's base stands, is never a position of its own.
    next: u64,
    nets: HashMap<NetName, NetHistory>,
    /// How many logs have been started, the last one's number.
    logs: u64,
    /// In process: what each inner net not yet read did, in order, while a
    /// firing held its token.
    waiting: HashMap<u64, Vec<(u64, Entry)>>,
    /// Remotely: the positions of the arrivals that moved each inner net
    /// before its state came.
    early: HashMap<String, Vec<u64>>,
    /// In process: the place each net has for a port of one of its subnet
    /// places, by the net's id, with the subnet's id and its own place for
    /// the port, once read.
    ports: HashMap<u64, HashMap<PlaceId, (u64, PlaceId)>>,
    /// In process: where each inner net was last seen, by its id: the net
    /// above it and how that one holds it.
    seen: HashMap<u64, Seen>,
    /// The inner nets whose histories the budget took, for a remote
    /// connection to forget its record of them, so that each begins afresh
    /// at its next event.
    taken: Vec<String>,
    /// The shape of each inner net, by its id, kept from its first event:
    /// what the canvas draws it from when it is shown from the history
    /// (DESIGN §3.14). In process the subnets of a net are kept with it,
    /// whether they do anything or not.
    shapes: HashMap<String, Shape>,
    /// In process: each inner net's name within its token, or its subnet
    /// place's name, as its wrapper last said.
    names: HashMap<u64, String>,
}

/// What the history keeps of an inner net's shape, to draw it from when it
/// is shown from the history rather than live: its places, transitions,
/// arcs, groups and subnets, and its counts as it was read, with no token
/// and no control ([`Mirror::kept_shape`]).
#[derive(Debug, Clone)]
pub(crate) struct Shape {
    /// The kept shape.
    pub(crate) mirror: Mirror,
    /// Its name within its token, or its subnet place's name.
    pub(crate) name: String,
    /// In process, the epoch of the net it was read from: the same net to
    /// whatever draws it.
    pub(crate) epoch: Option<Epoch>,
}

impl Shape {
    /// A shape kept of the net in process `net`, called `name`.
    fn of_local(net: &Net, name: &str) -> Shape {
        Shape {
            mirror: Mirror::from_local(net, name).kept_shape(),
            name: name.to_string(),
            epoch: Some(Epoch::Local {
                net: net.id(),
                topology: net.topology_counter(),
            }),
        }
    }

    /// About how many bytes it holds.
    fn bytes(&self) -> usize {
        self.mirror.shape_bytes() + self.name.len()
    }
}

/// Where an inner net of a net in process was last seen: the net above it
/// (`None` the net in process) and the place there that holds it, in a
/// token or as its subnet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seen {
    above: Option<u64>,
    place: PlaceId,
    token: Option<TokenId>,
}

impl Histories {
    /// The history of a net, by its key: `None` for the loaded net or the
    /// net in process, or an inner net's id.
    pub fn get(&self, net: Option<&str>) -> Option<&NetHistory> {
        self.nets.get(&net.map(str::to_string))
    }

    /// The log of a net, by its key.
    pub fn log(&self, net: Option<&str>) -> Option<&EventLog> {
        self.get(net).map(NetHistory::log)
    }

    /// Every net with a history, by its key.
    pub fn nets(&self) -> impl Iterator<Item = (Option<&str>, &NetHistory)> {
        self.nets
            .iter()
            .map(|(name, history)| (name.as_deref(), history))
    }

    /// How many nets have a history.
    pub fn len(&self) -> usize {
        self.nets.len()
    }

    /// About how many bytes the histories hold between them, labels and
    /// the inner nets' kept shapes included: what [`RecordSettings::budget`]
    /// bounds.
    pub fn bytes(&self) -> usize {
        self.nets.values().map(NetHistory::bytes).sum::<usize>()
            + self.shapes.values().map(Shape::bytes).sum::<usize>()
    }

    /// The shape kept of the inner net `net`, by its id.
    pub(crate) fn shape(&self, net: &str) -> Option<&Shape> {
        self.shapes.get(net)
    }

    /// Keeps the shape of the net in process `net` of id `id` and of each
    /// of its subnets, at any depth, unless one is kept already.
    fn keep_local_shape(&mut self, net: &Net, id: u64, name: &str) {
        self.shapes
            .entry(id.to_string())
            .or_insert_with(|| Shape::of_local(net, name));
        for (place, info) in net.places() {
            if let Some(subnet) = net.subnet(place).filter(|_| info.subnet) {
                self.keep_local_shape(subnet, subnet.id().get(), info.name);
            }
        }
    }

    /// The inner nets whose kept shapes are still referenced by a net with a
    /// history: each inner net in `self.nets`, and any subnet reachable from
    /// its kept shape's subnet places.
    fn referenced_shapes(&self) -> HashSet<String> {
        let mut keep = HashSet::new();
        let mut stack: Vec<String> = self.nets.keys().flatten().cloned().collect();
        while let Some(id) = stack.pop() {
            if !keep.insert(id.clone()) {
                continue;
            }
            let Some(shape) = self.shapes.get(&id) else {
                continue;
            };
            for place in &shape.mirror.places {
                if let Some(subnet) = &place.subnet
                    && !subnet.nested_id.is_empty()
                    && !keep.contains(&subnet.nested_id)
                {
                    stack.push(subnet.nested_id.clone());
                }
            }
        }
        keep
    }

    /// Drops kept shapes that no net with a history still references,
    /// subtracting their bytes from `total`.
    fn prune_unreferenced_shapes(&mut self, total: &mut usize) {
        if self.shapes.is_empty() {
            return;
        }
        let keep = self.referenced_shapes();
        let mut removed = Vec::new();
        self.shapes.retain(|id, shape| {
            if keep.contains(id) {
                true
            } else {
                *total = total.saturating_sub(shape.bytes());
                removed.push(id.clone());
                false
            }
        });
        for id in removed {
            if let Ok(net) = id.parse::<u64>() {
                self.ports.remove(&net);
            }
        }
    }

    /// Takes histories while they hold more than `budget` bytes: the one
    /// whose last event is oldest first (ties broken by key), whole, never
    /// the one of `keep`, the net the canvas shows. Unreferenced shapes (such
    /// as idle child subnets whose owner was evicted) are pruned too so they
    /// do not linger against the budget. A net whose history went begins a
    /// fresh one at its next event.
    fn hold_to(&mut self, budget: usize, keep: Option<&NetName>) {
        let mut total = self.bytes();
        if total <= budget {
            return;
        }
        self.prune_unreferenced_shapes(&mut total);
        while total > budget {
            let Some(oldest) = self
                .nets
                .iter()
                .filter(|(name, _)| Some(*name) != keep)
                .min_by(|(a, ha), (b, hb)| ha.last.cmp(&hb.last).then_with(|| a.cmp(b)))
                .map(|(name, _)| name.clone())
            else {
                return;
            };
            if let Some(gone) = self.nets.remove(&oldest) {
                total = total.saturating_sub(gone.bytes());
            }
            if let Some(id) = oldest {
                if let Some(shape) = self.shapes.remove(&id) {
                    total = total.saturating_sub(shape.bytes());
                }
                if let Ok(net) = id.parse::<u64>() {
                    self.ports.remove(&net);
                }
                self.taken.push(id);
                self.prune_unreferenced_shapes(&mut total);
            }
        }
    }

    /// Whether no net has a history.
    pub fn is_empty(&self) -> bool {
        self.nets.is_empty()
    }

    /// The next position on the sequence, which the next entry of any net
    /// takes.
    pub fn next_position(&self) -> u64 {
        self.next + 1
    }

    /// How many tokens the net `net` held at `moment`, by its history: its
    /// base advanced by every kept entry at or before the moment. `None`
    /// for a net with no history. A moment older than the oldest entry kept
    /// is read as the base.
    pub fn count_at(&self, net: &str, moment: u64) -> Option<usize> {
        let log = self.log(Some(net))?;
        let mut standing = log.base().clone();
        for logged in log.iter().take_while(|logged| logged.seq <= moment) {
            standing.advance(&logged.entry);
        }
        Some(standing.counts().iter().map(|(_, count)| count).sum())
    }

    /// Takes the next position.
    fn stamp(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Drops every history, as a reset or turning the recording off does.
    fn clear(&mut self) {
        self.nets.clear();
        self.waiting.clear();
        self.early.clear();
        self.ports.clear();
        self.seen.clear();
        self.taken.clear();
        self.shapes.clear();
        self.names.clear();
    }

    /// Begins the history of `net` on `standing` and `tokens`, at the
    /// position `at`.
    fn begin(
        &mut self,
        net: NetName,
        standing: Standing,
        tokens: Roster,
        (at, now): (u64, Duration),
        settings: &RecordSettings,
    ) -> &mut NetHistory {
        self.logs += 1;
        let history = NetHistory::begin(standing, tokens, self.logs, (at, now), settings.events);
        self.nets.insert(net.clone(), history);
        self.nets.get_mut(&net).expect("just begun")
    }

    /// Corrects a net's history to `standing`, the counts and flights a
    /// view of it holds now: each place's count and each transition's
    /// flight that differs is an entry of its own, at a position of its own.
    fn correct(&mut self, net: &NetName, standing: &Standing, places: &[PlaceId], now: Duration) {
        let Some(history) = self.nets.get(net) else {
            return;
        };
        let mut wrong: Vec<Entry> = Vec::new();
        let mut seen_places: HashSet<PlaceId> = HashSet::new();
        for &place in places {
            if !seen_places.insert(place) {
                continue;
            }
            let count = standing.count(place);
            if history.standing.count(place) != count {
                wrong.push(Entry::Count { place, count });
            }
        }
        let flights: HashSet<TransitionId> = history
            .standing
            .in_flight()
            .iter()
            .chain(standing.in_flight())
            .copied()
            .collect();
        let mut flights: Vec<TransitionId> = flights.into_iter().collect();
        flights.sort();
        for transition in flights {
            let on = standing.is_in_flight(transition);
            if history.standing.is_in_flight(transition) != on {
                wrong.push(Entry::InFlight { transition, on });
            }
        }
        for entry in wrong {
            let seq = self.stamp();
            if let Some(history) = self.nets.get_mut(net) {
                history.push(entry, seq, now, Vec::new());
            }
        }
    }
}

/// The counts and flights of a net in process.
fn standing_of_net(net: &Net) -> Standing {
    Standing::new(
        net.places().map(|(place, info)| (place, info.count)),
        net.in_flight(),
    )
}

/// The counts and flights a view holds, and every place it has.
fn standing_of_view(view: &NetView) -> (Standing, Vec<PlaceId>) {
    let places = view.places();
    let transitions = view.transitions();
    let counts = places.iter().map(|place| (place.id, place.count));
    let in_flight = transitions
        .iter()
        .filter(|transition| transition.in_flight)
        .map(|transition| transition.id);
    (
        Standing::new(counts, in_flight),
        places.iter().map(|place| place.id).collect(),
    )
}

/// How a token of a net in process looks now, its label cut to `cap`.
fn look_in(net: &Net, place: PlaceId, token: TokenId, cap: usize) -> Option<Look> {
    let label = net.label(place, token)?;
    let colour = net.style(place, token).and_then(|style| style.fill);
    Some(Look::new(&label, colour, cap))
}

/// A wire look as the history keeps it, its label cut to `cap`.
fn look_of_wire((token, label, colour): &WireLook, cap: usize) -> (TokenId, Look) {
    let colour = colour.as_deref().and_then(petritype::style::Rgb::hex);
    (*token, Look::new(label, colour, cap))
}

/// The tokens a net in process holds in each place, with their looks, and
/// the nets each token that holds some holds.
fn roster_of_net(net: &Net, cap: usize) -> (Roster, Vec<(TokenId, Vec<String>)>) {
    let mut roster = Roster::default();
    let mut carried = Vec::new();
    for (place, info) in net.places() {
        if info.count == 0 {
            continue;
        }
        let tokens: Vec<(TokenId, Option<Look>)> = net
            .tokens(place)
            .map(|(token, _)| (token, look_in(net, place, token, cap)))
            .collect();
        if info.nested && info.port_of.is_none() {
            for &(token, _) in &tokens {
                carried.push((token, nets_of(net, place, token)));
            }
        }
        roster.set_place(place, tokens);
    }
    (roster, carried)
}

/// The ids of the nets a token of a net in process holds.
fn nets_of(net: &Net, place: PlaceId, token: TokenId) -> Vec<String> {
    net.nested(place, token)
        .unwrap_or_default()
        .into_iter()
        .map(|(_, inner)| inner.id().get().to_string())
        .collect()
}

/// The net with id `id` anywhere inside `net`, at any depth: in a subnet
/// or in a token of a nested place.
fn find_deep(net: &Net, id: u64) -> Option<&Net> {
    if net.id().get() == id {
        return Some(net);
    }
    for (place, info) in net.places() {
        if info.subnet
            && let Some(found) = net.subnet(place).and_then(|subnet| find_deep(subnet, id))
        {
            return Some(found);
        }
        if info.nested && info.port_of.is_none() {
            for (token, _) in net.tokens(place) {
                for (_, inner) in net.nested(place, token).unwrap_or_default() {
                    if let Some(found) = find_deep(inner, id) {
                        return Some(found);
                    }
                }
            }
        }
    }
    None
}

/// The tokens an entry put down or changed, with their places: whose looks
/// it carries.
fn put_by(entry: &Entry) -> Vec<(PlaceId, TokenId)> {
    match entry {
        Entry::Landed { produced, .. } => crate::mirror::placed(produced),
        Entry::Added { place, token } | Entry::Mutated { place, token } => vec![(*place, *token)],
        _ => Vec::new(),
    }
}

impl Histories {
    /// Where the inner net `id` is now, in the net in process `outer`: by
    /// where it was last seen, level by level, or searched for.
    fn resolve<'n>(&self, outer: &'n Net, id: u64) -> Option<&'n Net> {
        self.resolve_seen(outer, id, 0)
            .or_else(|| find_deep(outer, id))
    }

    fn resolve_seen<'n>(&self, outer: &'n Net, id: u64, depth: usize) -> Option<&'n Net> {
        if depth > 64 {
            return None;
        }
        let seen = self.seen.get(&id)?;
        let above = match seen.above {
            None => outer,
            Some(above) => self.resolve_seen(outer, above, depth + 1)?,
        };
        match seen.token {
            Some(token) => above
                .nested(seen.place, token)?
                .into_iter()
                .find(|(_, inner)| inner.id().get() == id)
                .map(|(_, inner)| inner),
            None => above
                .subnet(seen.place)
                .filter(|subnet| subnet.id().get() == id),
        }
    }

    /// The net `level` names in process: the net in process for `None`.
    fn level<'n>(&self, outer: &'n Net, level: Option<u64>) -> Option<&'n Net> {
        match level {
            None => Some(outer),
            Some(id) => self.resolve(outer, id),
        }
    }

    /// The ports of the subnet places of the net at `level`, each by the
    /// place the net has for it, with its subnet and the port's own place
    /// there; read once per net.
    fn ports_of(
        &mut self,
        outer: &Net,
        level: Option<u64>,
    ) -> Option<&HashMap<PlaceId, (u64, PlaceId)>> {
        let id = level.unwrap_or_else(|| outer.id().get());
        if !self.ports.contains_key(&id) {
            let net = self.level(outer, level)?;
            let mut ports = HashMap::new();
            for (place, info) in net.places() {
                let Some(subnet) = info.port_of.and_then(|holder| net.subnet(holder)) else {
                    continue;
                };
                if let Some(inside) = subnet.place_named(info.name) {
                    ports.insert(place, (subnet.id().get(), inside));
                }
            }
            self.ports.insert(id, ports);
        }
        self.ports.get(&id)
    }

    /// One event of the net at `level` (`None` the net in process), at
    /// position `seq`: an inner net's is walked into, its holder noted; the
    /// net's own is an entry of its. A port is a place of two nets, so a
    /// change of one is an entry of both, as its own `Added`, `Removed` or
    /// `Mutated`, the way a view of each takes it: of a port of one of the
    /// net's subnet places, the subnet's too, and of a port of the net's
    /// own, when it is a subnet, the net around's.
    #[allow(clippy::too_many_arguments)]
    fn walk_local(
        &mut self,
        outer: &Net,
        level: Option<u64>,
        event: &Event,
        seq: u64,
        items: &mut Vec<(Option<u64>, u64, Entry)>,
        held: &mut Vec<(Option<u64>, TokenId, String)>,
    ) {
        match event {
            Event::Nested {
                place,
                token,
                net,
                nested_id,
                event: inside,
            } => {
                let id = nested_id.get();
                self.names.entry(id).or_insert_with(|| net.clone());
                self.seen.insert(
                    id,
                    Seen {
                        above: level,
                        place: *place,
                        token: Some(*token),
                    },
                );
                held.push((level, *token, id.to_string()));
                self.walk_local(outer, Some(id), inside, seq, items, held);
            }
            Event::Subnet {
                place,
                nested_id,
                event: inside,
            } => {
                let id = nested_id.get();
                if !self.names.contains_key(&id)
                    && let Some((_, info)) = self
                        .level(outer, level)
                        .and_then(|above| above.places().find(|(p, _)| p == place))
                {
                    self.names.insert(id, info.name.to_string());
                }
                self.seen.insert(
                    id,
                    Seen {
                        above: level,
                        place: *place,
                        token: None,
                    },
                );
                self.walk_local(outer, Some(id), inside, seq, items, held);
            }
            own => {
                if let Some(entry) = Entry::from_event(own) {
                    items.push((level, seq, entry));
                }
                let around = level.and_then(|id| {
                    let seen = self.seen.get(&id).filter(|seen| seen.token.is_none())?;
                    Some((seen.above, id))
                });
                for (place, token, change) in changes(own) {
                    let entry = |place| match change {
                        Change::Added => Entry::Added { place, token },
                        Change::Removed => Entry::Removed { place, token },
                        Change::Mutated => Entry::Mutated { place, token },
                    };
                    if let Some(&(subnet, inside)) = self
                        .ports_of(outer, level)
                        .and_then(|ports| ports.get(&place))
                    {
                        items.push((Some(subnet), seq, entry(inside)));
                    }
                    let Some((above, id)) = around else {
                        continue;
                    };
                    let window = self.ports_of(outer, above).and_then(|ports| {
                        ports
                            .iter()
                            .find(|(_, port)| **port == (id, place))
                            .map(|(window, _)| *window)
                    });
                    if let Some(window) = window {
                        items.push((above, seq, entry(window)));
                    }
                }
            }
        }
    }

    /// A frame of the net in process: every event it logged, in order, each
    /// a position, walked into the history of the net it happened in; then
    /// each net that took entries is read, for the looks of the tokens they
    /// put down and changed and the nets of those put into a nested place,
    /// and its counts compared; an inner net seen for the first time begins
    /// its history on its state worked back through them, or waits while a
    /// firing holds its token.
    fn record_local(
        &mut self,
        outer: &Net,
        tape: &[Event],
        now: Duration,
        settings: &RecordSettings,
    ) {
        let mut items: Vec<(Option<u64>, u64, Entry)> = Vec::new();
        let mut held: Vec<(Option<u64>, TokenId, String)> = Vec::new();
        for event in tape {
            let seq = self.stamp();
            self.walk_local(outer, None, event, seq, &mut items, &mut held);
        }
        let mut by_net: BTreeMap<Option<u64>, Vec<(u64, Entry)>> = BTreeMap::new();
        by_net.entry(None).or_default();
        for (net, seq, entry) in items {
            by_net.entry(net).or_default().push((seq, entry));
        }
        for id in self.waiting.keys() {
            by_net.entry(Some(*id)).or_default();
        }
        let cap = settings.label_cap;
        for (level, entries) in by_net {
            let name: NetName = level.map(|id| id.to_string());
            let net = self.level(outer, level);
            if !self.nets.contains_key(&name) {
                let mut waited = level
                    .and_then(|id| self.waiting.remove(&id))
                    .unwrap_or_default();
                waited.extend(entries);
                let Some(net) = net else {
                    if let Some(id) = level {
                        self.waiting.insert(id, waited);
                    }
                    continue;
                };
                if level.is_some() && waited.is_empty() {
                    continue;
                }
                // Its shape kept, and its subnets', to draw it from when it
                // is shown from the history.
                if let Some(id) = level {
                    let called = self.names.get(&id).cloned().unwrap_or_default();
                    self.keep_local_shape(net, id, &called);
                }
                let at = waited.first().map_or(self.next_position(), |(seq, _)| *seq);
                let done: Vec<Entry> = waited.iter().map(|(_, entry)| entry.clone()).collect();
                let standing = standing_of_net(net).worked_back(&done);
                let (roster, carried) = roster_of_net(net, cap);
                let roster = roster.worked_back(&done);
                let history = self.begin(name.clone(), standing, roster, (at, now), settings);
                for (token, nets) in carried {
                    history.carry(token, nets);
                }
                // The looks of the tokens they put down, read off the net
                // as a later entry's are.
                for (seq, entry) in waited {
                    let looks: Vec<(TokenId, Look)> = put_by(&entry)
                        .into_iter()
                        .filter_map(|(place, token)| {
                            Some((token, look_in(net, place, token, cap)?))
                        })
                        .collect();
                    history.push(entry, seq, now, looks);
                }
                continue;
            }
            let Some(history) = self.nets.get_mut(&name) else {
                continue;
            };
            for (seq, entry) in entries {
                let mut looks = Vec::new();
                if let Some(net) = net {
                    for (place, token) in put_by(&entry) {
                        if let Some(look) = look_in(net, place, token, cap) {
                            looks.push((token, look));
                        }
                        if net.nested(place, token).is_some() {
                            history.carry(token, nets_of(net, place, token));
                        }
                    }
                }
                history.push(entry, seq, now, looks);
            }
        }
        for (level, token, id) in held {
            let name: NetName = level.map(|id| id.to_string());
            if let Some(history) = self.nets.get_mut(&name)
                && !history.carried(token).contains(&id)
            {
                let mut nets = history.carried(token).to_vec();
                nets.push(id);
                history.carry(token, nets);
            }
        }
    }

    /// The entries of a change a line made to one net.
    fn entries_of(change: &NetChange) -> Vec<Entry> {
        change.events.iter().filter_map(Entry::from_event).collect()
    }

    /// A frame of a remote net: each arrival on the tape is a position, and
    /// each net it moved takes its entries there with the looks the line
    /// gave; an inner net whose state came begins its history on it, worked
    /// back through what came before it, and those take the positions they
    /// came at; one read again after a gap is corrected to it.
    fn record_remote(&mut self, remote: &RemoteNet, now: Duration, settings: &RecordSettings) {
        let cap = settings.label_cap;
        if !self.nets.contains_key(&None) && remote.is_live() {
            // The loaded net's history begins on its mirror, worked back
            // through what this frame's lines did to it.
            let done: Vec<Entry> = remote
                .tape()
                .iter()
                .filter_map(|taped| match taped {
                    Taped::Arrival { changes, .. } => Some(changes),
                    _ => None,
                })
                .flatten()
                .filter(|change| change.net.is_none())
                .flat_map(Self::entries_of)
                .collect();
            let view = NetView::of_outer(remote);
            let (standing, _) = standing_of_view(&view);
            let mut roster = Roster::default();
            let mut carried = Vec::new();
            for place in view.places() {
                let tokens: Vec<(TokenId, Option<Look>)> = view
                    .tokens(place.id)
                    .into_iter()
                    .map(|token| {
                        let look = view.label(place.id, token).map(|label| {
                            let colour = remote_fill(&view, place.id, token);
                            Look::new(&label, colour, cap)
                        });
                        (token, look)
                    })
                    .collect();
                for &(token, _) in &tokens {
                    if let Some(nets) = view.inner_nets(place.id, token) {
                        carried.push((
                            token,
                            nets.into_iter()
                                .map(|net| net.nested_id)
                                .filter(|id| !id.is_empty())
                                .collect::<Vec<_>>(),
                        ));
                    }
                }
                roster.set_place(place.id, tokens);
            }
            let at = self.next_position();
            let history = self.begin(
                None,
                standing.worked_back(&done),
                roster.worked_back(&done),
                (at, now),
                settings,
            );
            for (token, nets) in carried {
                history.carry(token, nets);
            }
        }
        self.record_tape(remote.tape(), now, settings);
    }

    /// Applies one frame's [`Taped`] items from a remote connection to the
    /// histories.
    fn record_tape(&mut self, tape: &[Taped], now: Duration, settings: &RecordSettings) {
        let cap = settings.label_cap;
        for taped in tape {
            match taped {
                Taped::Arrival { changes, early } => {
                    let seq = self.stamp();
                    for change in changes {
                        let Some(history) = self.nets.get_mut(&change.net) else {
                            continue;
                        };
                        let looks: Vec<(TokenId, Look)> = change
                            .looks
                            .iter()
                            .map(|look| look_of_wire(look, cap))
                            .collect();
                        for entry in Self::entries_of(change) {
                            // The looks go with the entry that put down or
                            // changed their tokens.
                            let mine: Vec<(TokenId, Look)> = looks
                                .iter()
                                .filter(|(token, _)| put_by(&entry).iter().any(|(_, t)| t == token))
                                .cloned()
                                .collect();
                            history.push(entry, seq, now, mine);
                        }
                    }
                    for id in early {
                        self.early.entry(id.clone()).or_default().push(seq);
                    }
                }
                Taped::Read {
                    nested_id,
                    standing,
                    tokens,
                    carried,
                    early,
                    shape,
                    name,
                } => {
                    self.shapes.insert(
                        nested_id.clone(),
                        Shape {
                            mirror: (**shape).clone(),
                            name: name.clone(),
                            epoch: None,
                        },
                    );
                    let seqs = self.early.remove(nested_id).unwrap_or_default();
                    let done: Vec<Entry> = early
                        .iter()
                        .filter(|(_, reflected)| *reflected)
                        .flat_map(|(change, _)| Self::entries_of(change))
                        .collect();
                    let mut roster = Roster::default();
                    for (place, listed) in tokens {
                        roster.set_place(
                            *place,
                            listed
                                .iter()
                                .map(|look| {
                                    let (token, look) = look_of_wire(look, cap);
                                    (token, Some(look))
                                })
                                .collect::<Vec<_>>(),
                        );
                    }
                    let at = seqs.first().copied().unwrap_or(self.next_position());
                    let name = Some(nested_id.clone());
                    let history = self.begin(
                        name,
                        standing.worked_back(&done),
                        roster.worked_back(&done),
                        (at, now),
                        settings,
                    );
                    for (token, nets) in carried {
                        history.carry(*token, nets.clone());
                    }
                    for ((change, _), seq) in early.iter().zip(seqs) {
                        let looks: Vec<(TokenId, Look)> = change
                            .looks
                            .iter()
                            .map(|look| look_of_wire(look, cap))
                            .collect();
                        for entry in Self::entries_of(change) {
                            let mine: Vec<(TokenId, Look)> = looks
                                .iter()
                                .filter(|(token, _)| put_by(&entry).iter().any(|(_, t)| t == token))
                                .cloned()
                                .collect();
                            history.push(entry, seq, now, mine);
                        }
                    }
                }
                Taped::Reread {
                    nested_id,
                    standing,
                } => {
                    let name = Some(nested_id.clone());
                    let mut places: Vec<PlaceId> = self
                        .nets
                        .get(&name)
                        .map(|history| {
                            history
                                .standing
                                .counts()
                                .iter()
                                .map(|(place, _)| *place)
                                .chain(standing.counts().iter().map(|(place, _)| *place))
                                .collect()
                        })
                        .unwrap_or_default();
                    places.sort();
                    places.dedup();
                    self.correct(&name, standing, &places, now);
                }
                Taped::Carried { net, token, nets } => {
                    if let Some(history) = self.nets.get_mut(net) {
                        let mut all = history.carried(*token).to_vec();
                        for id in nets {
                            if !all.contains(id) {
                                all.push(id.clone());
                            }
                        }
                        history.carry(*token, all);
                    }
                }
            }
        }
    }
}

/// The fill of a remote token as the history keeps it, read from the
/// view as the wire spells it.
fn remote_fill(view: &NetView, place: PlaceId, token: TokenId) -> Option<petritype::style::Rgb> {
    view.fill(place, token).map(|colour| {
        let [red, green, blue, _] = colour.to_srgba().to_u8_array();
        petritype::style::Rgb(red, green, blue)
    })
}

/// The key of the net an inner view shows: its nested id, or for a net in
/// process its own net id.
pub(crate) fn view_name(inner: Inners, view: &NetView, id: crate::remote::InnerViewId) -> NetName {
    match inner {
        Inners::Remote(remote) => remote
            .inner_address(id)
            .map(|address| address.nested_id.clone()),
        Inners::Local { .. } => match view.epoch() {
            crate::reader::Epoch::Local { net, .. } => Some(net.get().to_string()),
            crate::reader::Epoch::Remote { .. } => None,
        },
    }
}

/// The token of the net the canvas shows that holds the inner net
/// `nested_id` now, its place, and which of the token's nets it is: where a
/// history disc whose token held that net at another moment opens it,
/// across a drain and refill. `None` when no token of the canvas's net
/// holds it now: it is gone, or elsewhere.
pub(crate) fn live_holder(inner: Inners, nested_id: &str) -> Option<(PlaceId, TokenId, usize)> {
    live_holder_in(&inner.canvas(), nested_id)
}

/// The same within the net `view` shows: its token that holds the inner net
/// `nested_id` now, the token's place, and which of its nets it is.
pub(crate) fn live_holder_in(view: &NetView, nested_id: &str) -> Option<(PlaceId, TokenId, usize)> {
    view.places()
        .into_iter()
        .filter(|place| place.nested)
        .find_map(|place| {
            view.tokens(place.id).into_iter().find_map(|token| {
                let nets = view.inner_nets(place.id, token)?;
                let index = nets.iter().position(|net| net.nested_id == nested_id)?;
                Some((place.id, token, index))
            })
        })
}

/// What the history said of the net that a token or a subnet place of the
/// canvas's net held at the moment shown, for a descent made while the
/// history is on (DESIGN §3.14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Opening {
    /// The history kept its shape: it opens from the history, as it stood
    /// then, whatever has become of it since.
    Kept(String),
    /// Nothing of it was kept, a net that never did anything, and it lives
    /// in the canvas's net: it opens live, as it stands now, which is as it
    /// stood then. The place, the token and which of its nets.
    Live(PlaceId, TokenId, usize),
    /// Nothing of it was kept and it is not here to open live.
    Nothing,
    /// The token held no net then, or the place holds no subnet.
    NoNet,
}

/// Why a net nothing of which was kept does not open from the history.
pub(crate) const NOTHING_KEPT: &str = "nothing of its net was kept, and it is not here to open";

/// The inner net that `token`, or for `None` the subnet place `place`, of
/// the canvas's net held at the moment shown, by the history of the
/// canvas's net, `held_by`: the token's first net, by the history or, for a
/// token that still holds its nets, by the live net.
pub(crate) fn held_net(
    inner: Inners,
    held_by: Option<&NetHistory>,
    place: PlaceId,
    token: Option<TokenId>,
) -> Option<String> {
    held_net_in(&inner.canvas(), held_by, place, token)
}

/// The same within the net `view` shows, `held_by` its history.
pub(crate) fn held_net_in(
    view: &NetView,
    held_by: Option<&NetHistory>,
    place: PlaceId,
    token: Option<TokenId>,
) -> Option<String> {
    match token {
        Some(token) => held_by
            .and_then(|history| history.carried(token).first().cloned())
            .or_else(|| {
                view.inner_nets(place, token)?
                    .first()
                    .map(|net| net.nested_id.clone())
                    .filter(|id| !id.is_empty())
            }),
        None => view
            .subnet(place)
            .map(|net| net.nested_id)
            .filter(|id| !id.is_empty()),
    }
}

/// What a descent from the history into the net that `token`, or for `None`
/// the subnet place `place`, of the canvas's net held at the moment shown
/// comes to: from the history when its shape was kept, whatever has become
/// of it since; else live, when it lives in the canvas's net, as it does
/// unchanged by anything since.
pub(crate) fn opening(
    inner: Inners,
    histories: &Histories,
    held_by: Option<&NetHistory>,
    place: PlaceId,
    token: Option<TokenId>,
) -> Opening {
    opening_in(
        &inner.canvas(),
        inner.canvas_is_kept(),
        histories,
        held_by,
        place,
        token,
    )
}

/// The same within the net `view` shows, whether that view is one shown
/// from the history (`kept`), `held_by` its history: what a pane drilling
/// down from its own net opens (DESIGN §3.5, §3.14).
pub(crate) fn opening_in(
    view: &NetView,
    kept: bool,
    histories: &Histories,
    held_by: Option<&NetHistory>,
    place: PlaceId,
    token: Option<TokenId>,
) -> Opening {
    let Some(net) = held_net_in(view, held_by, place, token) else {
        return Opening::NoNet;
    };
    if histories.shape(&net).is_some() {
        return Opening::Kept(net);
    }
    if kept {
        return Opening::Nothing;
    }
    match token {
        Some(_) => match live_holder_in(view, &net) {
            Some((place, token, at)) => Opening::Live(place, token, at),
            None => Opening::Nothing,
        },
        None => Opening::Live(place, TokenId::new(0), usize::MAX),
    }
}

/// Opens what [`opening`] says, on the canvas, one level down: whether it
/// opened, or why not on the status line.
pub(crate) fn descend_from_history(
    inner: &mut crate::inner_nets::InnersMut,
    histories: &Histories,
    held_by: Option<&NetHistory>,
    place: PlaceId,
    token: Option<TokenId>,
) -> bool {
    match opening(inner.as_ref(), histories, held_by, place, token) {
        Opening::Kept(net) => {
            let Some(shape) = histories.shape(&net) else {
                return false;
            };
            inner.descend_kept(place, token, &net, shape)
        }
        Opening::Live(place, _, usize::MAX) => inner.descend_subnet(place),
        Opening::Live(place, token, at) => inner.descend(place, token, at),
        Opening::Nothing => {
            inner.set_notice(NOTHING_KEPT.to_string());
            false
        }
        Opening::NoNet => false,
    }
}

/// Opens and holds a view for a pane (the side panel or an inner window) of
/// the net that `token`, or for `None` the subnet place `place`, of the net
/// of `within` (the loaded net or the net in process for `None`) held at
/// the moment shown, as [`opening_in`] says (DESIGN §3.14), `held_by` that
/// net's history: as the history kept it, whatever has become of it since;
/// live, for a net the history kept nothing of that `within`'s net holds;
/// or why not.
pub(crate) fn open_from_history(
    inner: &mut crate::inner_nets::InnersMut,
    within: Option<crate::remote::InnerViewId>,
    histories: &Histories,
    held_by: Option<&NetHistory>,
    place: PlaceId,
    token: Option<TokenId>,
) -> Result<crate::remote::InnerViewId, String> {
    let opened = {
        let read = inner.as_ref();
        let view = read
            .view_net(within)
            .ok_or_else(|| crate::remote::GONE.to_string())?;
        let kept = within.is_some_and(|id| read.is_kept(id));
        opening_in(&view, kept, histories, held_by, place, token)
    };
    match opened {
        Opening::Kept(net) => {
            let shape = histories.shape(&net).ok_or(NOTHING_KEPT)?;
            inner
                .open_kept(within, place, token, &net, shape)
                .ok_or_else(|| NOTHING_KEPT.to_string())
        }
        Opening::Live(place, _, usize::MAX) => {
            inner.open_within(within, place, crate::inner_nets::Holder::Subnet)
        }
        Opening::Live(place, token, at) => inner.open_within(
            within,
            place,
            crate::inner_nets::Holder::Token { token, net: at },
        ),
        Opening::Nothing => Err(NOTHING_KEPT.to_string()),
        Opening::NoNet => Err(match token {
            Some(_) => HELD_NO_NET.to_string(),
            None => crate::local_views::NO_SUBNET.to_string(),
        }),
    }
}

/// Why a pane does not open on a token of the history that held no net at
/// the moment shown.
pub(crate) const HELD_NO_NET: &str = "this token held no nets then";

/// Where an inner net is now, as far as the viewer knows: what a disc of
/// the history that stood for it says in its tooltip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Whereabouts {
    /// A token of the net the canvas shows holds it now.
    Here,
    /// It lives, in another net.
    Elsewhere,
    /// It no longer lives: its token was consumed.
    Gone,
    /// It is not in the net the canvas shows, and the connection follows
    /// nothing that holds it.
    OutOfSight,
}

/// Where the inner net `nested_id` is now: in process, found anywhere in
/// the net in process or not; remotely, held by a token of the canvas's
/// net, by one some mirror the connection follows knows, or neither.
pub(crate) fn whereabouts(inner: Inners, nested_id: &str) -> Whereabouts {
    let here = !inner.canvas_is_kept() && live_holder(inner, nested_id).is_some();
    if here {
        return Whereabouts::Here;
    }
    match inner {
        Inners::Local { net, .. } => match nested_id.parse::<u64>() {
            Ok(id) if find_deep(net, id).is_some() => Whereabouts::Elsewhere,
            _ => Whereabouts::Gone,
        },
        Inners::Remote(remote) => {
            if remote.knows_holder(nested_id) {
                Whereabouts::Elsewhere
            } else {
                Whereabouts::OutOfSight
            }
        }
    }
}

/// What the status line says when the history goes off while the canvas
/// shows, from the history, a net that no longer lives, and no net it went
/// through from the history lives either: the canvas went up to the nearest
/// net that does (DESIGN §3.14).
pub(crate) const UP_TO_LIVE: &str = "inner net gone: up to the nearest net that lives";

/// Takes the canvas off the levels it shows from the history once the
/// history is off, or the recording is ([`InnersMut::leave_kept`]): the
/// deepest of those levels whose net lives is shown live, where it is now,
/// and when none does the canvas goes up to the nearest net that lives and
/// the status line says so ([`UP_TO_LIVE`]). The side panel and each inner
/// window holding a net shown from the history show it live where it lives
/// now, or say it is gone (`SidePanel::relive`, `InnerWindows::relive`).
/// It asks first, read-only, so that a frame with nothing to leave marks
/// nothing changed.
///
/// [`InnersMut::leave_kept`]: crate::inner_nets::InnersMut::leave_kept
#[allow(clippy::type_complexity)]
pub(crate) fn leave_kept_views(
    history: Res<crate::thumbnail::History>,
    settings: Res<RecordSettings>,
    mut inner: InnerNetsMut,
    (mut panel, mut windows, selection): (
        Option<ResMut<crate::inner_views::SidePanel>>,
        Option<ResMut<crate::inner_views::InnerWindows>>,
        Option<ResMut<crate::selection::Selection>>,
    ),
    mut panes: Query<&mut crate::Pane>,
) {
    if history.is_on() && settings.on {
        return;
    }
    let Some(read) = inner.get_ref() else {
        return;
    };
    let canvas = read.shown_levels().into_iter().any(|id| read.is_kept(id));
    let in_panel = panel.as_deref().is_some_and(|panel| panel.holds_kept(read));
    let in_windows = windows
        .as_deref()
        .is_some_and(|windows| windows.hold_kept(read));
    if !(canvas || in_panel || in_windows) {
        return;
    }
    let Some(mut inner) = inner.get() else {
        return;
    };
    if canvas {
        inner.leave_kept();
        // What was selected belonged to a net the canvas no longer shows.
        if let Some(mut selection) = selection {
            selection.set_if_neq(crate::selection::Selection::None);
        }
    }
    if in_panel && let Some(panel) = panel.as_deref_mut() {
        panel.relive(&mut inner);
    }
    if in_windows && let Some(windows) = windows.as_deref_mut() {
        windows.relive(&mut inner, &mut panes);
    }
}

/// Records the frame for every net's history: the source's tape, read once
/// a frame after the mirror's systems; then each net a view shows, the
/// canvas's, a pane's, and the loaded net or the net in process, has its
/// counts and flights compared with the view's whenever the view's version
/// moved, and corrected where they differ. A new run drops every history,
/// and so does the recording turned off.
pub(crate) fn record(
    inner: InnerNets,
    time: Res<Time>,
    settings: Res<RecordSettings>,
    activities: Res<crate::thumbnail::Activities>,
    mut histories: ResMut<Histories>,
) {
    let histories = &mut *histories;
    for history in histories.nets.values_mut() {
        history.frame = None;
    }
    let Some(inner) = inner.get() else {
        histories.clear();
        histories.run = None;
        return;
    };
    let run = Run::of(inner);
    if histories.run != Some(run) {
        histories.clear();
        histories.run = Some(run);
    }
    if !settings.on {
        histories.clear();
        return;
    }
    let now = time.elapsed();
    // A new count of events starts every log afresh, on the counts and the
    // tokens that stand.
    let events = Some(settings.events.max(1));
    for history in histories.nets.values_mut() {
        if history.log.entry_limit() == events {
            continue;
        }
        let mut tokens = history.log.base_tokens().clone();
        for logged in history.log.iter() {
            tokens.advance(logged);
        }
        histories.logs += 1;
        history.log = EventLog::new(events, Some(crate::clock::now()), history.standing.clone())
            .with_tokens(tokens);
        history.number = histories.logs;
        history.began = now;
    }
    match inner {
        Inners::Local { views, net } => histories.record_local(net, views.tape(), now, &settings),
        Inners::Remote(remote) => histories.record_remote(remote, now, &settings),
    }
    // Every net a view shows, compared with it.
    let mut shown: Vec<(NetName, NetView)> = vec![(
        None,
        match inner {
            Inners::Local { views, net } => views.outer_view(net),
            Inners::Remote(remote) => NetView::of_outer(remote),
        },
    )];
    for id in inner.views() {
        // A view drawn from the history holds the shape it kept, which no
        // log is corrected to.
        if inner.is_kept(id) {
            continue;
        }
        if let Some(view) = inner.net_view(id) {
            let name = view_name(inner, &view, id);
            if name.is_some() {
                shown.push((name, view));
            }
        }
    }
    if inner.remote().is_some_and(|remote| !remote.is_live()) {
        shown.remove(0);
    }
    for (name, view) in shown {
        let version = view.version();
        let Some(history) = histories.nets.get_mut(&name) else {
            continue;
        };
        if history.compared == Some(version) {
            continue;
        }
        history.compared = Some(version);
        let (standing, places) = standing_of_view(&view);
        histories.correct(&name, &standing, &places, now);
    }
    // One budget for every history, the canvas's net's kept whatever.
    let canvas = activities.canvas_name();
    histories.hold_to(settings.budget, canvas.as_ref());
}

/// Tells a remote connection whether to record the inner nets it hears
/// of, as the recording says, and to forget its record of each inner net
/// whose history the budget took, so that its next event begins a fresh
/// one.
pub(crate) fn steer_recording(
    settings: Res<RecordSettings>,
    mut histories: ResMut<Histories>,
    remote: Option<ResMut<RemoteNet>>,
) {
    let taken = std::mem::take(&mut histories.taken);
    let Some(mut remote) = remote else {
        return;
    };
    if remote.is_recording() != settings.on {
        remote.set_recording(settings.on);
    }
    for id in taken {
        remote.forget_recorded_net(&id);
    }
}

#[cfg(test)]
mod tests;
