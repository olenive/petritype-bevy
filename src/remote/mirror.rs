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
//! [`Mirror::apply_told`], at the stamp the notification gives for this
//! net (protocol §12.7).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use bevy::log::debug;

use crate::viewer_log::warned;
use petritype::{
    AtMost, Count, Counts, Does, Event, ExternalState, FailureKind, Filter, FiringId, InputToken,
    KeyKind, KeyValue, Keys, Net, Operand, OutputCount, PlaceId, PlacedToken, Query, Removal, Runs,
    Stepping, TokenId, TransitionId,
};
use serde_json::Value;

use petritype::control::{Action, ControlKind, Node, Value as ControlValue};
use petritype::style::PlaceStyle;
use petritype_layout::PlaceKind;

use super::PathStep;
use super::wire::{self, Enabling, NetRef, Notification, PlaceName, PlaceTokens, State};
use crate::clock::{LaunchTime, NetClock};
use crate::reader::{
    AbandonedFiring, ArcSummary, BetweenTries, BindingSummary, ControlInfo, FilterSummary,
    FiringLimits, FiringWaits, GuardSummary, HeldBackSummary, HoldingSummary, KeySummary,
    LeftBehindSummary, LimitPlace, LimitSummary, PlaceSummary, PrioritySummary, ReachSummary,
    RoomReservedSummary, SubnetActivity, ThreadLimit, TieBreakSummary, TransitionSummary,
};
use crate::view::InputDoes;
use crate::waiting::Outranker;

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
    /// The keys it derives from its tokens, each with its kind and whether
    /// a token may lack it, in declaration order.
    pub(crate) keys: Vec<KeySummary>,
    /// How the viewer draws it, as the net declares it.
    pub(crate) style: Option<PlaceStyle>,
    /// The true number of tokens, which may exceed `tokens.len()`.
    pub(crate) count: usize,
    /// How many of them the connection's filter lets through, while the
    /// net is projected (protocol §13.4): read from the last state, page or
    /// count, and kept since by the tokens that came and went.
    pub(crate) matching: Option<usize>,
    /// The tokens the mirror knows, in the place's order, oldest first.
    /// Their ids say nothing of it: a token passed on keeps its id.
    pub(crate) tokens: VecDeque<TokenId>,
    /// The same, with each token a launch took from the place still in
    /// the slot it stood in until its firing lands or fails: where a
    /// failure puts it back.
    slots: VecDeque<TokenId>,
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
    /// The most tokens it may hold, or `None` for a place with no limit.
    pub(crate) capacity: Option<u32>,
    /// The fewest tokens a token leaving it must leave behind: 0 unless
    /// declared.
    pub(crate) minimum: u32,
    /// For a place with a capacity, its tokens out with firings and the
    /// room they hold in it: as the last state gave them, counted on since
    /// by this net's own firings from their `reserved` or `launched` to
    /// their `landed` or `failed`.
    pub(crate) holding: HoldingSummary,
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
            keys: Vec::new(),
            style: None,
            count: 0,
            matching: None,
            tokens: VecDeque::new(),
            slots: VecDeque::new(),
            kind: PlaceKind::Ordinary,
            port: false,
            subnet: None,
            port_in: None,
            group: None,
            capacity: None,
            minimum: 0,
            holding: HoldingSummary::default(),
        }
    }

    /// Puts `token` at the back, the newest: an arrival, a token passed
    /// on from another place among them, whatever its id. A slot it kept
    /// from a launch is given up.
    fn push_back(&mut self, token: TokenId) {
        self.forget_slot(token);
        self.tokens.push_back(token);
        self.slots.push_back(token);
    }

    /// Takes `token` out for good.
    fn remove(&mut self, token: TokenId) {
        if let Some(at) = self.tokens.iter().position(|t| *t == token) {
            self.tokens.remove(at);
        }
        self.forget_slot(token);
    }

    /// Takes `token` out for a launch: it keeps its slot.
    fn lend(&mut self, token: TokenId) {
        if let Some(at) = self.tokens.iter().position(|t| *t == token) {
            self.tokens.remove(at);
        }
    }

    /// Gives up the slot `token` kept, if it kept one.
    fn forget_slot(&mut self, token: TokenId) {
        if let Some(at) = self.slots.iter().position(|t| *t == token) {
            self.slots.remove(at);
        }
    }

    /// Puts a token a launch took back in the slot it kept, among the
    /// tokens there now; `false`, and nothing done, when it kept none.
    fn put_in_slot(&mut self, token: TokenId) -> bool {
        let Some(slot) = self.slots.iter().position(|t| *t == token) else {
            return false;
        };
        // The listed tokens are the slots less those a launch holds, in
        // the same order: count the listed ones before its slot.
        let mut at = 0;
        for &standing in self.slots.range(..slot) {
            if self.tokens.get(at) == Some(&standing) {
                at += 1;
            }
        }
        self.tokens.insert(at, token);
        true
    }

    /// Puts `token` right after `after`, or at the front for `None`: where
    /// the net on the other side of a port says a failure put it back.
    /// `false`, and nothing done, for an `after` the place does not list.
    fn put_after(&mut self, token: TokenId, after: Option<TokenId>) -> bool {
        if let Some(after) = after
            && (after == token || !self.tokens.contains(&after) || !self.slots.contains(&after))
        {
            return false;
        }
        self.remove(token);
        let (listed, slot) = match after {
            None => (0, 0),
            Some(after) => {
                let Some(listed) = self.tokens.iter().position(|t| *t == after) else {
                    return false;
                };
                let Some(slot) = self.slots.iter().position(|t| *t == after) else {
                    return false;
                };
                (listed + 1, slot + 1)
            }
        };
        self.tokens.insert(listed, token);
        self.slots.insert(slot, token);
        true
    }

    /// Lists a page of the place, read from its front, in its order: the
    /// tokens a launch holds keep slots among them, each right after the
    /// last token before it that the page lists too, or at the front.
    fn list(&mut self, page: VecDeque<TokenId>) {
        let listed: HashSet<TokenId> = self.tokens.iter().copied().collect();
        let paged: HashSet<TokenId> = page.iter().copied().collect();
        let mut slots = page.clone();
        // Each held token, with the last token before it the page lists.
        let mut before: Option<TokenId> = None;
        let mut held: Vec<(Option<TokenId>, TokenId)> = Vec::new();
        for &token in &self.slots {
            if listed.contains(&token) {
                if paged.contains(&token) {
                    before = Some(token);
                }
            } else if !paged.contains(&token) {
                held.push((before, token));
                before = Some(token);
            }
        }
        for (before, token) in held {
            let at = before
                .and_then(|before| slots.iter().position(|t| *t == before))
                .map_or(0, |at| at + 1);
            slots.insert(at, token);
        }
        self.tokens = page;
        self.slots = slots;
    }
}

/// One transition as the mirror knows it.
#[derive(Debug, Clone)]
pub(crate) struct RemoteTransition {
    pub(crate) name: String,
    pub(crate) switched_on: bool,
    /// Whether a firing of it is in flight: one the mirror keeps in
    /// [`Mirror::flights`].
    pub(crate) in_flight: bool,
    /// Its firings launched, landed and failed: as the state gave them,
    /// counted on from each `launched`, `landed` and `failed`.
    pub(crate) counts: Counts,
    /// The priority of its binding, as the state gave it: `None` for one
    /// with no binding.
    pub(crate) priority: Option<f64>,
    /// Its priority as declared, or `None` when the topology does not say.
    pub(crate) declared_priority: Option<PrioritySummary>,
    /// The runtime's `detail`, flattened into rows.
    pub(crate) detail: Vec<(String, String)>,
    /// The group it is in, or `None`.
    pub(crate) group: Option<String>,
    /// Its guard, or `None`.
    pub(crate) guard: Option<GuardSummary>,
    /// Its binding function, or `None`.
    pub(crate) binding_function: Option<BindingSummary>,
    /// The name of its placement function, or `None`.
    pub(crate) placement_function: Option<String>,
    /// How its function runs, or `None` when the topology does not say, or
    /// says what the protocol does not name.
    pub(crate) runs: Option<Runs>,
    /// Whether a firing chosen for it is reserved and waits for its
    /// launch, as the topology says.
    pub(crate) waits_for_launch: bool,
    /// Its real-time limit, or `None` when the topology does not say, or
    /// says what no limit is.
    pub(crate) real_time_limit: Option<Duration>,
    /// The most of its firings that may be reserved, in flight or between
    /// tries at once, or `None` when the topology says what is not at least
    /// 1.
    pub(crate) auto_concurrency: Option<u32>,
    /// How many of its calls share one of a run's threads, or `None` when
    /// the topology says what is not at least 1.
    pub(crate) per_thread: Option<u32>,
    /// How many more of its firings could start now, as the state gave it,
    /// set since by each `enabled` that names it.
    pub(crate) enabling_degree: u32,
    /// Whether it is enabled with degree 0, every token it fits in use: as
    /// the state gave it, set since by each `enabled` that names it.
    pub(crate) waiting_for_free_token: bool,
    /// Whether it is firable: enabled, and held back by no transition of
    /// higher priority. As the state gave it, set since by each `enabled`
    /// that names it.
    pub(crate) firable: bool,
    /// Whether it is firable, its tokens free, and its transition function
    /// does not fit the thread limit: as the state gave it, set
    /// since by each `enabled` that names it.
    pub(crate) waiting_for_thread: bool,
    /// What holds it back by priority, as the library names it: as the
    /// state gave it, set since by each `enabled` that names it.
    pub(crate) outranked_by: Option<Outranker>,
    /// Whether its guard or a filter failed as its enabling was worked
    /// out, which tells it not enabled: as the state gave it, set since by
    /// each `enabled` that names it.
    pub(crate) enabling_failed: bool,
    /// Whether its priority function failed: as the state gave it, set
    /// since by each `enabled` that names it.
    pub(crate) priority_failed: bool,
    /// What it declares it reads that the net does not hold, or `None`
    /// for a transition that declares nothing.
    pub(crate) reads_external_state: Option<ExternalState>,
    /// Its timing, or `None` for a transition that is not timed.
    pub(crate) timing: Option<petritype::Timing>,
    /// Its net-time deadline, or `None` for one that declares none.
    pub(crate) net_time_deadline: Option<petritype::Timing>,
    /// How many times one of its firings' function may be started.
    pub(crate) tries: u32,
    /// Its wait between tries, for one of more than 1 try; `None`
    /// otherwise.
    pub(crate) wait_between_tries: Option<petritype::Timing>,
    /// Whether a failure of one of its firings, a cancel excepted, switches
    /// it off.
    pub(crate) switched_off_when_failed: bool,
    /// Its batch firing, for a transition that fires in batches; `None`
    /// otherwise.
    pub(crate) batch: Option<petritype::Batch>,
    /// For a timed transition enabled, since when it has been, and when it
    /// is due: as the state gave them, set since by each `enabled` that
    /// names it; `None` otherwise, or for a time that does not read.
    pub(crate) enabled_since: Option<LaunchTime>,
    pub(crate) due: Option<LaunchTime>,
    /// Whether its timing failed: as the state gave it, set since by each
    /// `enabled` that names it.
    pub(crate) timing_failed: bool,
    /// The place's limit that alone keeps it from being enabled: as the
    /// state gave it, set since by each `enabled` that names it.
    pub(crate) held_back: Option<HeldBackSummary>,
}

/// A firing as the mirror knows it, from its `reserved` or `launched`, or
/// from a state's `reserved`, `in_flight` or `between_tries`: reserved, in
/// flight, or between tries.
#[derive(Debug, Clone)]
pub(crate) struct Flight {
    /// Its transition.
    pub(crate) transition: TransitionId,
    /// Whether it is reserved and waits for its launch: told by its
    /// `reserved`, or by the state's `reserved`, until its `launched`.
    pub(crate) reserved: bool,
    /// Whether it is between tries: told by its `try_failed`, or by the
    /// state's `between_tries`, until its `try_launched`.
    pub(crate) between_tries: bool,
    /// The number of its try: the one in flight, or between tries the
    /// last made; 1 for its first.
    pub(crate) try_number: u32,
    /// When its next try is due, between tries; `None` otherwise, for one
    /// whose cancel was asked, or for a time the wire wrote that does not
    /// read.
    pub(crate) next_try_at: Option<LaunchTime>,
    /// When it was reserved, for a firing reserved first; `None` for one
    /// launched as it was chosen, or a time the wire wrote that does not
    /// read.
    pub(crate) reserved_at: Option<LaunchTime>,
    /// When it was launched, on the net's clock; `None` for a reservation,
    /// or a time the wire wrote that does not read.
    pub(crate) launched_at: Option<LaunchTime>,
    /// For a firing of a timed transition, the due instant it was chosen
    /// for; `None` for an untimed one.
    pub(crate) due_at: Option<LaunchTime>,
    /// Its net-time deadline, worked out at its launch; `None` for a
    /// reservation, a firing whose transition declares none, or one whose
    /// cancel was asked, which never reaches it.
    pub(crate) deadline_at: Option<LaunchTime>,
    /// Whether its cancel was asked, as the state or the net listed it; no
    /// notification tells the asking. It ends as cancelled.
    pub(crate) cancel_asked: bool,
    /// On a batch firing, how many times it does its transition, as its
    /// first moment told it; `None` for any other.
    pub(crate) times: Option<u32>,
    /// What its launch took, as the mirror knew each token, so that its
    /// failure can put them back with their labels, and its landing that
    /// passes one on can keep its nets; what its transition function wrote
    /// into those nets is counted on them meanwhile.
    took: Vec<(TokenId, RemoteToken)>,
    /// The tokens of `took`, each by its place and the input arc that took
    /// it, as its state entry, its `reserved` or its `launched` told them:
    /// what a view built while it waits or flies sends along those arcs.
    took_by: Vec<PlacedToken>,
    /// What it holds against places' limits, as its state entry, its
    /// `reserved` or its `launched` told it.
    pub(crate) limits: FiringLimits,
    /// The places of this net it took a token from, a place a token: what
    /// it holds out of them until it lands or fails.
    out_of: Vec<PlaceId>,
}

impl Flight {
    /// A firing a state or a net lists at `stage`, reserved or launched
    /// `at`, with what it took and by which arcs, what it holds against
    /// places' limits and the places it took from; no due instant,
    /// deadline or times, and no cancel asked.
    fn listed(
        transition: TransitionId,
        stage: Stage,
        at: Option<LaunchTime>,
        (took, took_by): (Vec<(TokenId, RemoteToken)>, Vec<PlacedToken>),
        limits: FiringLimits,
        out_of: Vec<PlaceId>,
    ) -> Self {
        let (try_number, next_try_at) = match stage {
            Stage::Reserved => (1, None),
            Stage::InFlight(try_number) => (try_number, None),
            Stage::BetweenTries(try_number, next_try_at) => (try_number, next_try_at),
        };
        let reserved = matches!(stage, Stage::Reserved);
        Flight {
            transition,
            reserved,
            between_tries: matches!(stage, Stage::BetweenTries(..)),
            try_number,
            next_try_at,
            reserved_at: at.filter(|_| reserved),
            launched_at: at.filter(|_| !reserved),
            due_at: None,
            deadline_at: None,
            cancel_asked: false,
            times: None,
            took,
            took_by,
            limits,
            out_of,
        }
    }

    /// Whether it waits, its transition function not running: reserved, or
    /// between tries. Its tokens taken are drawn where they stood, held.
    pub(crate) fn waits(&self) -> bool {
        self.reserved || self.between_tries
    }
}

/// Where a firing a state or a net lists stands: reserved; in flight on
/// its try; or between tries, the tries made so far and when the next is
/// due.
#[derive(Debug, Clone, Copy)]
enum Stage {
    Reserved,
    InFlight(u32),
    BetweenTries(u32, Option<LaunchTime>),
}

/// A remote net's last heartbeat (protocol §7.2): the firings reserved, in
/// flight and between tries, and the abandoned functions, in the whole
/// tree, the loaded net and every net inside it, and the firing that has
/// run longest.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Heartbeat {
    /// The firings reserved in the loaded net and every net inside it.
    pub reserved: u64,
    /// The firings in flight in the loaded net and every net inside it.
    pub in_flight: u64,
    /// The firings between tries in the loaded net and every net inside
    /// it.
    pub between_tries: u64,
    /// The abandoned functions that make the tree refuse launches.
    pub abandoned: u64,
    /// The firing in flight launched earliest; `None` when none is.
    pub longest: Option<LongestFiring>,
    /// The loaded net's stamp it was written at.
    pub marking_stamp: u64,
}

/// The firing in flight a heartbeat names: the one launched earliest in the
/// tree.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LongestFiring {
    /// The firing's id, in its net.
    pub firing: FiringId,
    /// Its transition's name.
    pub transition: String,
    /// When it was launched, by the wall clock; `None` for a time the wire
    /// wrote that does not read.
    pub launched_at: Option<LaunchTime>,
    /// Its net's nested id, for a net inside the loaded one.
    pub nested_id: Option<String>,
    /// Its net's path, for a net inside the loaded one.
    pub path: Option<Vec<PathStep>>,
}

impl Heartbeat {
    /// A heartbeat as the wire told it.
    pub(crate) fn of(
        (reserved, in_flight, between_tries): (u64, u64, u64),
        abandoned: u64,
        longest: Option<wire::Longest>,
        marking_stamp: u64,
    ) -> Self {
        Heartbeat {
            reserved,
            in_flight,
            between_tries,
            abandoned,
            longest: longest.map(|longest| LongestFiring {
                firing: FiringId::new(longest.firing),
                transition: longest.transition,
                launched_at: crate::clock::parse(&longest.launched_at),
                nested_id: longest.nested_id,
                path: longest.path,
            }),
            marking_stamp,
        }
    }
}

/// One known token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteToken {
    pub(crate) place: PlaceId,
    pub(crate) label: String,
    /// The fill its runtime gave it, as the wire spells it (`#rrggbb`),
    /// which the view draws it with when it can read it.
    pub(crate) fill: Option<String>,
    /// The nets it holds, as its last full listing (a state, a page, a
    /// `get_token`) gave them, their counts kept since by the `nested`
    /// notifications. `None` for a token that holds none, and for one that
    /// arrived by a notification or was replaced in place, which carry no
    /// `nets` (protocol §12.2), until a read brings them.
    pub(crate) nets: Option<Vec<NetRef>>,
    /// Its keys, as the last entry that listed it gave them, or `None` when
    /// none did (its place declares none).
    pub(crate) keys: Option<Keys>,
}

/// What a line of a net inside means for what lists that net, the token or
/// the subnet place that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InsideLine {
    /// It brought the net to `stamp`, and put `delta` more tokens into its
    /// own places than it took out ([`inside_delta`]).
    Moved { stamp: u64, delta: isize },
    /// The net was replaced wholesale: its count can only be read again.
    Replaced,
}

impl InsideLine {
    /// What `event`, a notification of a net inside, means, or `None` for
    /// one that moves no marking stamp of that net, which changes nothing a
    /// token holds.
    pub(crate) fn of(event: &Notification) -> Option<Self> {
        let Some(delta) = inside_delta(event) else {
            return Some(InsideLine::Replaced);
        };
        let stamp = event.state_stamp()?;
        Some(InsideLine::Moved { stamp, delta })
    }
}

/// What a `nested` notification came to for the net shown (DESIGN §3.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Touch {
    /// No token the mirror knows holds that net, or the token's entry is as
    /// of the line's stamp or a later one, and has it already.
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
/// notification that tells the change does not say where it stands: a
/// token a failed firing put back, or a firing passed back, read from the
/// mirror that saw it. Its label, colour and keys, and where it stands
/// there: right after the token `after`, or at the front for `None`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Known {
    pub(crate) label: String,
    pub(crate) fill: Option<String>,
    pub(crate) keys: Option<BTreeMap<String, KeyValue>>,
    pub(crate) after: Option<TokenId>,
}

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
        fill: Option<String>,
        keys: Option<BTreeMap<String, KeyValue>>,
    },
    /// A token back where it stood, with the id it had: what a failed
    /// firing put back, or what a firing passed on back to the place it
    /// took it from. Known, with the token before it, or `None` when
    /// nothing told what the token is, which pages the place.
    PutBack { known: Option<Known> },
    /// A token there changed in place.
    Changed {
        label: Option<String>,
        fill: Option<String>,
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
/// took the tokens it takes, not those it reads, a landing put its
/// produced ones, and a failure put back what it took (protocol §12.7).
pub(crate) fn changes(notification: &Notification) -> Vec<(PlaceName, Option<String>, Change)> {
    match notification {
        Notification::Reserved { tokens, .. }
        | Notification::Launched {
            tokens: Some(tokens),
            ..
        } => tokens
            .iter()
            .filter(|token| token.taken())
            .map(|token| (token.place.clone(), Some(token.id.clone()), Change::Took))
            .collect(),
        Notification::Landed { produced, .. } => produced
            .iter()
            .map(|entry| {
                (
                    entry.place.clone(),
                    Some(entry.id.clone()),
                    Change::Put {
                        label: entry.label.clone(),
                        fill: entry.fill.clone(),
                        keys: entry.keys.clone(),
                    },
                )
            })
            .collect(),
        Notification::Failed { put_back, .. } => put_back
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
            fill,
            keys,
            ..
        } => vec![(
            PlaceName::of(place, port.as_deref()),
            Some(id.clone()),
            Change::Put {
                label: label.clone(),
                fill: fill.clone(),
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
            fill,
            keys,
            ..
        } => vec![(
            PlaceName::of(place, port.as_deref()),
            Some(id.clone()),
            Change::Changed {
                label: label.clone(),
                fill: fill.clone(),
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

/// The tokens of a net's own that a state notification says changed, or
/// came back into a place or into view, each under the id it had: what
/// their full values, read with `get_token`, may no longer be. A `mutated`
/// says a caller replaced one in place. A `landed` passes one on, the nets
/// it holds perhaps written into by the firing's transition function while
/// it was in flight (protocol §12.4), when no token the mirror lists holds
/// them; the new tokens it puts are named too, no value being held of
/// them. A `failed` puts back the tokens its firing took, under the ids
/// they had: a read of one made while it was in flight was answered
/// `unknown_token` (§6.5), which says nothing of it now it is back. An
/// `added` under an id held before is a
/// token back in view under a projection, changed while it was hidden,
/// where a `hidden` names no token (§13.4). A token at a port of one of the
/// net's subnet places is the subnet's and read through it (§12.7), and is
/// never named.
pub(crate) fn changed_tokens(notification: &Notification) -> Vec<TokenId> {
    let own = |port: Option<&str>, id: &str| port.is_none().then(|| token_id(id).ok()).flatten();
    match notification {
        Notification::Mutated { port, id, .. } | Notification::Added { port, id, .. } => {
            own(port.as_deref(), id).into_iter().collect()
        }
        Notification::Landed { produced, .. } => produced
            .iter()
            .filter_map(|entry| own(entry.place.port.as_deref(), &entry.id))
            .collect(),
        Notification::Failed { put_back, .. } => put_back
            .iter()
            .filter_map(|entry| own(entry.place.port.as_deref(), &entry.id))
            .collect(),
        _ => Vec::new(),
    }
}

/// How many tokens an event of a net put into the net's own places, less
/// those it took out (DESIGN §3.5): `added` one more, `removed` one fewer,
/// `launched` those it took fewer (not those it read), `landed` its
/// produced more, `failed` its put back more; nothing else moves it. An
/// entry that names a port of one of the net's own subnet places, by its
/// pair, is left out: those tokens are that subnet's, counted in its own
/// entry (protocol §12.7). `None` for an inner `reloaded`, which says the
/// net was replaced wholesale.
fn inside_delta(event: &Notification) -> Option<isize> {
    let own = |places: &mut dyn Iterator<Item = &PlaceName>| {
        places.filter(|place| place.port.is_none()).count() as isize
    };
    Some(match event {
        Notification::Added { port: None, .. } => 1,
        Notification::Removed { port: None, .. } => -1,
        Notification::Reserved { tokens, .. }
        | Notification::Launched {
            tokens: Some(tokens),
            ..
        } => -own(&mut tokens
            .iter()
            .filter(|token| token.taken())
            .map(|token| &token.place)),
        Notification::Landed { produced, .. } => {
            own(&mut produced.iter().map(|entry| &entry.place))
        }
        Notification::Failed { put_back, .. } => {
            own(&mut put_back.iter().map(|entry| &entry.place))
        }
        Notification::Reloaded { .. } => return None,
        _ => 0,
    })
}

/// Why a notification could not be applied in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gap {
    /// It was beyond the next stamp. Nothing was applied.
    Stamp { expected: u64, got: u64 },
    /// It named tokens the mirror does not know, in the places given. The
    /// rest of it was applied and the stamp moved; the places need paging.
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
            Gap::Stamp { expected, got } => {
                write!(f, "expected marking stamp {expected}, got {got}")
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
    /// Every firing in flight, by its id: told by its `launched`, or by
    /// the state's `in_flight` for one launched before the state was read.
    pub(crate) flights: HashMap<FiringId, Flight>,
    /// The firings that hold each token a firing reads, or an abandoned
    /// function keeps, by its place and id, oldest first, as the wire names
    /// them: told by a state or a page, and kept since by the
    /// notifications (protocol §7.1), those of the net on the other side
    /// of a port among them. A token free has none.
    holders: HashMap<(PlaceId, TokenId), Vec<wire::Holder>>,
    /// Tokens in flight whose nets' count could no longer be told (an
    /// inner `reloaded`): read again once they land or are put back.
    recount: HashSet<TokenId>,
    enabled: HashSet<TransitionId>,
    /// Moves whenever the enabled set does, which the stamp alone does
    /// not say: an `enabled` notification leaves the stamp where it is.
    pub(crate) enabled_stamp: u64,
    pub(crate) arcs: Vec<ArcSummary>,
    /// The controls the net declares, in declaration order, read as the
    /// core's kinds (DESIGN §3.11).
    pub(crate) controls: Vec<ControlInfo>,
    /// The net's groups, in declared order (DESIGN §3.13): what its places
    /// and transitions are drawn under. Its subnets and the nets its tokens
    /// hold have their own, in their own mirrors.
    pub(crate) groups: Vec<String>,
    /// Whether the net's definition declares it exposed: the topology's
    /// `exposed`, or [`Net::is_exposed`] for a net in process (DESIGN §3.17).
    pub(crate) exposed: bool,
    /// Whether the net is encapsulated, so that from outside it tokens land
    /// only at its ports: a topology with no `exposed`
    /// ([`wire::Topology::is_encapsulated`]), or [`Net::is_encapsulated`] for a
    /// net in process (DESIGN §3.17).
    pub(crate) encapsulated: bool,
    /// How the net breaks a tie among the transitions it could launch when
    /// it has no selector: the topology's `tie_break`, or
    /// [`Net::tie_break`] for a net in process.
    pub(crate) tie_break: TieBreakSummary,
    /// The name of the net's selector, or `None` for a net without one:
    /// the topology's `selector`, or [`Net::selector_name`] for a net in
    /// process.
    pub(crate) selector: Option<String>,
    pub(crate) generation: u64,
    pub(crate) marking_stamp: u64,
    pub(crate) progress: wire::Progress,
    /// The net's own firings whose functions the engine abandoned and which
    /// have not returned: as the last state gave them, less those told returned
    /// since (protocol §5, §6.3).
    pub(crate) abandoned: Vec<AbandonedFiring>,
    /// The thread limit and the threads in use: as the last state gave
    /// them, set since by each `enabled` that carries them; `None` before a
    /// state.
    pub(crate) threads: Option<ThreadLimit>,
    /// The clock the net goes by, its tree's: as the last state gave it,
    /// set since by each `clock` that names it, or read from a net in
    /// process; `None` before a state, or for one whose reading does not
    /// read.
    pub(crate) clock: Option<NetClock>,
    pub(crate) runtime: Option<String>,
    pub(crate) net_name: Option<String>,
    /// For an inner net: its path and template, as its state said.
    pub(crate) path: Option<Vec<PathStep>>,
    pub(crate) template: Option<String>,
    /// For an inner net: its nested id, as its state said; `None` for the
    /// loaded net, as the protocol names it.
    pub(crate) nested_id: Option<String>,
    /// For an inner net a firing holds (protocol §12.3): the firings that
    /// hold it, oldest first, as its last state said, less those told
    /// landed or failed since.
    pub(crate) held_by: Vec<wire::Holder>,
    /// Which known token holds each inner net, by nested id, with the place
    /// it is in.
    carriers: HashMap<String, (PlaceId, TokenId)>,
    /// Tokens whose inner counts changed with no event of their own, for the
    /// view to read again; drained by the view.
    pub(crate) touched: Vec<TokenId>,
    /// Tokens whose nets must be read: put into a nested place by a
    /// notification, which carries no `nets`, replaced there in place, or
    /// put back by a failure after a firing held them; drained by
    /// `RemoteNet`, which asks `get_token`.
    pub(crate) landed_nested: Vec<TokenId>,
    /// The nested ids of the nets held by tokens that left the mirror, with
    /// whether the token was removed from outside (and so took its nets
    /// with it) rather than taken by a firing, which may put it back;
    /// drained by `RemoteNet`, which follows up the inner views open on
    /// them (DESIGN §3.5).
    pub(crate) released: Vec<(String, bool)>,
    /// The last heartbeat.
    pub(crate) last_heartbeat: Option<Heartbeat>,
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
            warned!(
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
            warned!(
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
        keys: place.keys.iter().map(wire::Key::summary).collect(),
        style,
        port: place.port,
        group: place.group,
        capacity: place.capacity,
        minimum: place.minimum.unwrap_or(0),
        ..RemotePlace::named(place.name)
    }
}

/// Reads a wire token id.
pub(crate) fn token_id(id: &str) -> Result<TokenId, Gap> {
    id.parse::<u64>()
        .map(TokenId::new)
        .map_err(|_| Gap::BadId(id.to_string()))
}

/// How many tokens an input arc takes, reads or is held back by, from its
/// `list_of`, `count` and `at_least` (protocol §5.1): a list it declares,
/// an inhibitor arc's count, or one token where it carries neither. One of
/// every token that leaves out its least is given 0, none required.
fn arc_count(arc: &wire::TopologyArc) -> Count {
    match (&arc.list_of, &arc.count) {
        (Some(wire::ListOf::All), _) => Count::All {
            at_least: arc.at_least.unwrap_or(0),
        },
        (Some(wire::ListOf::Number(count)), _) | (None, Some(wire::Count::Number(count))) => {
            Count::Number(*count)
        }
        // A count on an arc that takes or reads, and as many as an arc on
        // an input arc, are refused as the topology is read.
        (None, Some(wire::Count::AsManyAs(_)) | None) => Count::One,
    }
}

/// An output arc's or a reach entry's number as the core's (protocol
/// §5.1): its `count`, or its `at_least` and `at_most`; `None` for one
/// that carries neither, which the topology refuses for an output arc and
/// which is a reach entry that declares no number.
fn output_count(
    count: Option<&wire::Count>,
    at_least: Option<u32>,
    at_most: Option<&wire::AtMost>,
) -> Option<OutputCount> {
    Some(match (count, at_least, at_most) {
        (Some(wire::Count::Number(count)), ..) => OutputCount::Exactly(*count),
        (Some(wire::Count::AsManyAs(arc)), ..) => OutputCount::AsManyAs(arc.clone()),
        (None, Some(at_least), Some(most)) => OutputCount::Range {
            at_least,
            at_most: match most {
                wire::AtMost::Number(most) => AtMost::Number(*most),
                wire::AtMost::Any => AtMost::Any,
                wire::AtMost::AsManyAs(arc) => AtMost::AsManyAs(arc.clone()),
            },
        },
        _ => return None,
    })
}

/// A reach entry as every source describes it.
fn reach_summary(entry: &wire::ReachEntry) -> ReachSummary {
    ReachSummary::new(
        entry.place.clone(),
        output_count(entry.count.as_ref(), entry.at_least, entry.at_most.as_ref()),
        entry.passes_on.clone(),
        removal(entry),
    )
}

/// What a reach entry says the transition function removes, as the core's
/// (protocol §5.1): `removes`, or `removes_at_least` and `removes_at_most`,
/// `"any"` for no most; `None` for an entry that states no removal. The
/// topology refuses a removal in no form of its own before this reads it.
fn removal(entry: &wire::ReachEntry) -> Option<Removal> {
    match (
        entry.removes,
        entry.removes_at_least,
        &entry.removes_at_most,
    ) {
        (Some(count), ..) => Some(Removal::Exactly(count)),
        (None, Some(at_least), Some(wire::AtMost::Number(most))) => Some(Removal::Range {
            at_least,
            at_most: Some(*most),
        }),
        (None, Some(at_least), Some(wire::AtMost::Any)) => Some(Removal::Range {
            at_least,
            at_most: None,
        }),
        _ => None,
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
            marking_stamp: state.marking_stamp,
            progress: state.progress,
            runtime: Some(state.runtime),
            net_name: Some(state.net),
            path: state.path,
            template: state.template,
            nested_id: state.nested_id,
            held_by: state.held_by,
            exposed: state.topology.exposed,
            encapsulated: state.topology.is_encapsulated(),
            tie_break: TieBreakSummary::from_wire(&state.topology.tie_break),
            selector: state.topology.selector,
            groups: state.topology.groups,
            clock: net_clock(&state.clock, crate::clock::now()),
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
            if live.is_some_and(|t| t.enabled) {
                mirror.enabled.insert(id);
            }
            let held_back = mirror.held_back(live.and_then(|t| t.held_back.as_ref()));
            let batch = transition.batch();
            mirror.transitions.push(RemoteTransition {
                detail: detail_rows(transition.detail.as_ref()),
                group: transition.group,
                guard: transition.guard.as_ref().map(guard_summary),
                binding_function: transition.binding_function.map(|binding| binding.0),
                placement_function: transition.placement_function,
                runs: runs(&transition.name, &transition.runs),
                waits_for_launch: transition.waits_for_launch,
                real_time_limit: real_time_limit(&transition.name, transition.real_time_limit),
                auto_concurrency: at_least_one(
                    &transition.name,
                    "auto_concurrency",
                    transition.auto_concurrency,
                ),
                per_thread: at_least_one(&transition.name, "per_thread", transition.per_thread),
                declared_priority: transition.priority,
                name: transition.name,
                switched_on: live.is_none_or(|t| t.switched_on),
                in_flight: live.is_some_and(|t| !t.in_flight.is_empty()),
                enabling_degree: live.map_or(0, |t| t.enabling_degree),
                waiting_for_free_token: live.is_some_and(|t| t.waiting_for_free_token),
                firable: live.is_some_and(|t| t.firable),
                waiting_for_thread: live.is_some_and(|t| t.waiting_for_thread),
                counts: live.map(|t| t.counts).unwrap_or_default(),
                priority: live.and_then(|t| t.priority),
                outranked_by: live.and_then(|t| t.outranked_by.as_ref()).map(outranker),
                enabling_failed: live.is_some_and(|t| t.enabling_failed),
                priority_failed: live.is_some_and(|t| t.priority_failed),
                reads_external_state: transition.reads_external_state.map(external_state),
                timing: transition.timing.map(|timing| timing.0),
                net_time_deadline: transition.net_time_deadline.map(|deadline| deadline.0),
                tries: transition.tries,
                wait_between_tries: transition.wait_between_tries.map(|wait| wait.0),
                switched_off_when_failed: transition.switched_off_when_failed,
                batch,
                enabled_since: live.and_then(|t| instant(t.enabled_since.as_deref())),
                due: live.and_then(|t| instant(t.due.as_deref())),
                timing_failed: live.is_some_and(|t| t.timing_failed),
                held_back,
            });
        }
        mirror.abandoned = mirror.abandoned_of(&state.abandoned);
        mirror.threads = Some(thread_limit_of(&state.threads));
        mirror.controls = state
            .topology
            .controls
            .into_iter()
            .filter_map(|control| mirror.control(control))
            .collect();
        for arc in &state.topology.arcs {
            match mirror.arc(arc) {
                Some(arc) => mirror.arcs.push(arc),
                None => warned!(
                    "skipped an arc between {:?} and {:?} that the net does not have",
                    arc.place,
                    arc.transition
                ),
            }
        }
        for (name, marking) in state.marking.places {
            let Some(&place) = mirror.place_ids.get(&name) else {
                warned!("skipped the marking of {name:?}, which is not a place of the net");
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
                    None => {
                        warned!("skipped the marking of {port:?}, which is no port of {name:?}")
                    }
                }
            }
            if let Some(record) = mirror.place_mut(place) {
                record.subnet = marking.subnet.map(|subnet| NetRef {
                    name: name.clone(),
                    ..subnet
                });
            }
        }
        mirror.install_flights(&state.transitions)?;
        // A whole state is drawn from scratch: nothing to redraw.
        mirror.touched.clear();
        Ok(mirror)
    }

    /// Takes every firing in flight a state lists: its id, its launch, the
    /// tokens it took, which are in no place, with what their entries say
    /// of them, and those it reads, held. Where a token it took stood is
    /// not said: it keeps a slot at the front of its place, after those of
    /// the firings launched before, as a token taken first in line does,
    /// so that a failure puts it back without the place being read. A
    /// firing the state lists `reserved` or `between_tries` is kept the
    /// same way, reserved or between tries, its tokens drawn in those
    /// slots.
    fn install_flights<'a>(
        &mut self,
        transitions: &'a BTreeMap<String, wire::TransitionState>,
    ) -> Result<(), String> {
        /// A firing the state lists: its id, its transition, where it
        /// stands, the time it was reserved or launched, its due instant,
        /// its deadline, its times and whether its cancel was asked, its
        /// tokens, and the room it reserved
        /// and what it left behind.
        type Listed<'b> = (
            FiringId,
            TransitionId,
            Stage,
            &'b str,
            (Option<&'b str>, Option<&'b str>, Option<u32>, bool),
            &'b [wire::InFlightToken],
            (&'b [wire::RoomReserved], &'b [wire::LeftBehind]),
        );
        let launched = |t, stage, firing: &'a wire::InFlightFiring| -> Listed<'a> {
            (
                FiringId::new(firing.firing),
                t,
                stage,
                firing.launched_at.as_str(),
                (
                    firing.due_at.as_deref(),
                    // One whose cancel was asked never reaches its deadline.
                    firing
                        .deadline_at
                        .as_deref()
                        .filter(|_| !firing.cancel_asked),
                    firing.times,
                    firing.cancel_asked,
                ),
                &firing.tokens[..],
                (&firing.room_reserved[..], &firing.left_behind[..]),
            )
        };
        let mut told: Vec<Listed> = Vec::new();
        for (name, live) in transitions {
            let Some(&t) = self.transition_ids.get(name) else {
                continue;
            };
            told.extend(live.reserved.iter().map(|firing| {
                let at = firing.reserved_at.as_str();
                (
                    FiringId::new(firing.firing),
                    t,
                    Stage::Reserved,
                    at,
                    (
                        firing.due_at.as_deref(),
                        None,
                        firing.times,
                        firing.cancel_asked,
                    ),
                    &firing.tokens[..],
                    (&firing.room_reserved[..], &firing.left_behind[..]),
                )
            }));
            told.extend(live.in_flight.iter().map(|firing| {
                launched(t, Stage::InFlight(firing.try_number.unwrap_or(1)), firing)
            }));
            told.extend(live.between_tries.iter().map(|between| {
                // One whose cancel was asked launches no next try.
                let next_try_at =
                    instant(Some(&between.next_try_at)).filter(|_| !between.firing.cancel_asked);
                let stage = Stage::BetweenTries(between.try_number, next_try_at);
                launched(t, stage, &between.firing)
            }));
        }
        told.sort_by_key(|(firing, ..)| firing.get());
        let mut slots: BTreeMap<PlaceId, Vec<TokenId>> = BTreeMap::new();
        for (firing, t, stage, at, instants, entries, (room, left)) in told {
            let (due_at, deadline_at, times, cancel_asked) = instants;
            let listed: Vec<wire::FiringToken> = entries
                .iter()
                .map(wire::InFlightToken::firing_token)
                .collect();
            let unread = |gap: Gap| {
                format!(
                    "the state's firing {} of {:?} could not be read: {gap}",
                    firing.get(),
                    self.transitions[t.index() as usize].name
                )
            };
            let tokens = self.resolve_tokens(t, &listed).map_err(unread)?;
            let limits = self.firing_limits(room, left).map_err(unread)?;
            let (mut took, mut took_by) = (Vec::new(), Vec::new());
            let mut out_of = Vec::new();
            for ((token, _), entry) in tokens.into_iter().zip(entries) {
                let entry = &entry.token;
                match token.does {
                    Does::Take => {
                        let known = RemoteToken {
                            place: token.place,
                            label: entry.label.clone(),
                            fill: entry.fill.clone(),
                            nets: entry.nets.clone().filter(|nets| !nets.is_empty()),
                            keys: self.keys_of(token.place, entry.keys.clone()),
                        };
                        slots.entry(token.place).or_default().push(token.id);
                        took.push((token.id, known));
                        took_by.push(by_arc(&token));
                        out_of.push(token.place);
                    }
                    _ => {
                        if !entry.held_by.is_empty() {
                            self.set_holders(token.place, token.id, entry.held_by.clone());
                        }
                    }
                }
            }
            // The state's holdings count it already.
            let took = (took, took_by);
            let flight = Flight::listed(t, stage, crate::clock::parse(at), took, limits, out_of);
            self.flights.insert(
                firing,
                Flight {
                    due_at: instant(due_at),
                    deadline_at: instant(deadline_at),
                    cancel_asked,
                    times,
                    ..flight
                },
            );
        }
        for (place, taken) in slots {
            if let Some(record) = self.place_mut(place) {
                let mut front: VecDeque<TokenId> = taken.into();
                front.append(&mut record.slots);
                record.slots = front;
            }
        }
        Ok(())
    }

    /// Lists a place's tokens as a state's marking gives them, and takes
    /// its true count, which the listed tokens may fall short of, and under
    /// a projection how many match.
    fn install_marking(&mut self, place: PlaceId, name: &str, marking: wire::PlaceMarking) {
        for token in marking.tokens {
            let Ok(id) = token_id(&token.id) else {
                warned!(
                    "skipped token {:?} in {name:?}: its id is not a decimal integer",
                    token.id
                );
                continue;
            };
            let keys = self.keys_of(place, token.keys);
            self.put_back(place, id, token.label, token.fill, keys);
            self.set_nets(place, id, token.nets);
            self.set_holders(place, id, token.held_by);
        }
        if let Some(record) = self.place_mut(place) {
            record.count = marking.count;
            record.matching = marking.matching;
            record.holding =
                HoldingSummary::new(marking.out.unwrap_or(0), marking.coming.unwrap_or(0));
        }
    }

    /// A mirror of a net in process, read whole: what an inner view of a
    /// net in process draws from, kept so that it can still be drawn while
    /// a firing holds the token whose net it is (DESIGN §3.5). Its tokens
    /// carry the fills their places' styles give them, its stamp is
    /// the net's state counter and its counts the net's and each
    /// transition's; `name` is the net's name within its token.
    pub(crate) fn from_local(net: &Net, name: &str) -> Mirror {
        let mut mirror = Mirror {
            generation: 1,
            marking_stamp: net.state_counter(),
            net_name: Some(name.to_string()),
            template: crate::reader::local_template(net),
            exposed: net.is_exposed(),
            encapsulated: net.is_encapsulated(),
            tie_break: TieBreakSummary::of(net.tie_break()),
            selector: net.selector_name().map(str::to_string),
            nested_id: Some(net.id().to_string()),
            clock: Some(NetClock::of_net(net, crate::clock::now())),
            ..Mirror::default()
        };
        mirror.progress.counts = net.counts();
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
                keys: crate::reader::key_summaries(info.keys),
                style: info.style,
                count: info.count,
                kind,
                port: info.port,
                subnet: net.subnet(id).map(|subnet| NetRef {
                    name: info.name.to_string(),
                    nested_id: subnet.id().to_string(),
                    path: Vec::new(),
                    template: crate::reader::local_template(subnet),
                    marking_stamp: subnet.state_counter(),
                    count: crate::reader::tokens_in(subnet),
                }),
                port_in: crate::reader::port_in(net, id),
                group: info.group.map(str::to_string),
                capacity: info.capacity,
                minimum: info.minimum,
                holding: crate::reader::local_holding(net, id, info.capacity).unwrap_or_default(),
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
                            marking_stamp: inner.state_counter(),
                            count: crate::reader::tokens_in(inner),
                        })
                        .collect::<Vec<_>>()
                });
                let known = RemoteToken {
                    place: id,
                    label: net.label(id, token).unwrap_or_default(),
                    fill: net
                        .style(id, token)
                        .and_then(|style| style.fill)
                        .map(|colour| colour.to_string()),
                    nets: nets.filter(|nets| !nets.is_empty()),
                    keys: net.keys(id, token),
                };
                mirror.index(token, &known);
                mirror.insert_known(token, known);
                let holders = crate::reader::local_holders(net, net.token_held_by(id, token));
                mirror.set_holders(id, token, holders);
            }
            if let Some(record) = mirror.place_mut(id) {
                record.slots.clone_from(&tokens);
                record.tokens = tokens;
            }
        }
        let reserved = net.firings_reserved().into_iter().map(|firing| {
            (
                firing.firing,
                firing.transition,
                Stage::Reserved,
                firing.reserved_at,
                (firing.due_at, None, firing.times, firing.cancel_asked),
                firing.tokens,
                FiringLimits::of_local(&firing.room_reserved, &firing.left_behind),
            )
        });
        let launched = net.firings_in_flight().into_iter().map(|firing| {
            (
                firing.firing,
                firing.transition,
                Stage::InFlight(firing.try_number),
                firing.launched_at,
                (
                    firing.due_at,
                    firing.deadline_at.filter(|_| !firing.cancel_asked),
                    firing.times,
                    firing.cancel_asked,
                ),
                firing.tokens,
                FiringLimits::of_local(&firing.room_reserved, &firing.left_behind),
            )
        });
        let between = net.firings_between_tries().into_iter().map(|firing| {
            (
                firing.firing,
                firing.transition,
                Stage::BetweenTries(
                    firing.try_number,
                    (!firing.cancel_asked).then_some(firing.next_try_at),
                ),
                firing.launched_at,
                (
                    firing.due_at,
                    firing.deadline_at.filter(|_| !firing.cancel_asked),
                    firing.times,
                    firing.cancel_asked,
                ),
                firing.tokens,
                FiringLimits::of_local(&firing.room_reserved, &firing.left_behind),
            )
        });
        for (id, transition, stage, at, instants, tokens, limits) in
            reserved.chain(launched).chain(between)
        {
            let (due_at, deadline_at, times, cancel_asked) = instants;
            let out_of = tokens
                .iter()
                .filter(|token| token.does == Does::Take)
                .map(|token| token.place)
                .collect();
            let (mut took, mut took_by) = (Vec::new(), Vec::new());
            for token in &tokens {
                if token.does == Does::Take {
                    let Some(taken) = net.taken_token(token.place, token.id) else {
                        continue;
                    };
                    let known = RemoteToken {
                        place: token.place,
                        label: taken.label(),
                        fill: taken
                            .style()
                            .and_then(|style| style.fill)
                            .map(|colour| colour.to_string()),
                        nets: None,
                        keys: taken.keys(),
                    };
                    took.push((token.id, known));
                    took_by.push(by_arc(token));
                }
            }
            // A token a firing reserved or between tries took is drawn where
            // it stood, which the library does not say: among its place's
            // tokens by id.
            if !matches!(stage, Stage::InFlight(_)) {
                for (token, known) in &took {
                    if let Some(record) = mirror.place_mut(known.place) {
                        let at = record.slots.iter().position(|t| t > token);
                        record
                            .slots
                            .insert(at.unwrap_or(record.slots.len()), *token);
                    }
                }
            }
            let took = (took, took_by);
            let flight = Flight::listed(transition, stage, Some(at), took, limits, out_of);
            mirror.flights.insert(
                id,
                Flight {
                    due_at,
                    deadline_at,
                    cancel_asked,
                    times,
                    ..flight
                },
            );
        }
        let statuses = net.transition_statuses();
        for ((id, info), status) in net.transitions().zip(statuses) {
            if status.enabled {
                mirror.enabled.insert(id);
            }
            mirror.transition_ids.insert(info.name.to_string(), id);
            mirror.transitions.push(RemoteTransition {
                name: info.name.to_string(),
                switched_on: info.switched_on,
                in_flight: info.in_flight,
                counts: info.counts,
                priority: crate::reader::local_priority(net, id, &status),
                declared_priority: Some(PrioritySummary::of(info.priority)),
                detail: Vec::new(),
                group: info.group.map(str::to_string),
                guard: info.guard.map(GuardSummary::of),
                binding_function: info.binding_function.map(BindingSummary::of),
                placement_function: info.placement_function.map(str::to_string),
                runs: Some(info.runs),
                waits_for_launch: info.waits_for_launch,
                real_time_limit: Some(info.real_time_limit),
                auto_concurrency: Some(info.auto_concurrency),
                per_thread: Some(info.per_thread),
                enabling_degree: status.enabling_degree,
                waiting_for_free_token: status.waiting_for_free_token,
                firable: status.firable,
                waiting_for_thread: net.is_waiting_for_thread(id),
                outranked_by: crate::reader::local_outranker(net, &status),
                enabling_failed: status.enabling_failed,
                priority_failed: status.priority_failed,
                reads_external_state: info.reads_external_state.cloned(),
                timing: info.timing.cloned(),
                net_time_deadline: info.net_time_deadline.cloned(),
                tries: info.tries,
                wait_between_tries: info.wait_between_tries.cloned(),
                switched_off_when_failed: info.switched_off_when_failed,
                batch: info.batch,
                enabled_since: status.enabled_since,
                due: status.due,
                timing_failed: status.timing_failed,
                held_back: crate::reader::local_held_back(&status),
            });
        }
        mirror.abandoned = net
            .abandoned()
            .iter()
            .map(AbandonedFiring::of_local)
            .collect();
        mirror.threads = Some(ThreadLimit::of_net(net));
        mirror.arcs = ArcSummary::of_net(net);
        mirror.controls = ControlInfo::of_net(net);
        mirror.groups = net.groups().map(str::to_string).collect();
        mirror
    }

    /// A control of the topology as the core's kinds (protocol §5.1), or
    /// `None`, with a warning, for a kind or an action this version does
    /// not know: the control is dropped, the net loads. A node the net does
    /// not have is no node; a name both a place and a transition have is
    /// read by the action, a transition for `fire`, `switch`, `launch` and
    /// `cancel`, a place otherwise.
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
                    .unwrap_or_else(|| {
                        let span = stop - start;
                        let derived = if span.is_finite() {
                            span / 100.0
                        } else {
                            stop / 100.0 - start / 100.0
                        };
                        if derived.is_finite() {
                            derived.max(f64::EPSILON)
                        } else {
                            1.0
                        }
                    });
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
                warned!(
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
            Some("launch") => Some(Action::Launch),
            Some("cancel") => Some(Action::Cancel),
            Some("switch") => Some(Action::Switch),
            Some(other) => {
                warned!(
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
                Some(Action::Fire | Action::Launch | Action::Cancel | Action::Switch) => {
                    transition.or(place)
                }
                _ => place.or(transition),
            };
            if found.is_none() {
                warned!(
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

    /// An arc of the topology as the viewer reads it, by its name, or
    /// `None` if it names a node the net does not have or a direction this
    /// version does not know. An input arc keeps what it does (protocol
    /// §5.1), a `does` this version does not know as
    /// [`InputDoes::Unknown`], with a warning, so that it is drawn as
    /// unknown and never as an arc that takes; its count, its least, its
    /// filter, places by id (§13.5), the places it says it reaches, as the
    /// wire names them, none when it names none, whether it cancels
    /// what is reserved, and whether a binding function chooses its tokens.
    fn arc(&self, arc: &wire::TopologyArc) -> Option<ArcSummary> {
        let place = self
            .resolve_name(&PlaceName::of(&arc.place, arc.port.as_deref()))
            .ok()?;
        let transition = *self.transition_ids.get(&arc.transition)?;
        match arc.direction.as_str() {
            "in" => {
                let word = arc.does.as_deref().unwrap_or("");
                let does = InputDoes::named(word);
                if does == InputDoes::Unknown {
                    warned!(
                        "the arc {:?} of {:?} does {word:?}, which this version does not \
                         know: it is drawn as unknown",
                        arc.name,
                        arc.transition
                    );
                }
                Some(ArcSummary::Input {
                    name: arc.name.clone(),
                    place,
                    transition,
                    does,
                    count: arc_count(arc),
                    filter: arc.filter.as_ref().map(Self::filter_summary),
                    reaches: arc.reaches.iter().map(reach_summary).collect(),
                    cancels_reserved: arc.cancels_reserved == Some(true),
                    chosen: arc.chosen_by.is_some() && does == InputDoes::Take,
                })
            }
            "out" => Some(ArcSummary::Output {
                name: arc.name.clone(),
                transition,
                place,
                count: output_count(arc.count.as_ref(), arc.at_least, arc.at_most.as_ref())
                    .unwrap_or(OutputCount::ONE),
                passes_on: arc.passes_on.clone(),
            }),
            _ => None,
        }
    }

    /// A wire filter as every source describes one: the standard filters as
    /// they are, a designer's filter and a filter over all by their names.
    fn filter_summary(filter: &wire::Filter) -> FilterSummary {
        match filter {
            wire::Filter::Compare {
                comparison,
                key,
                operand,
            } => FilterSummary::Compare {
                key: key.clone(),
                comparison: *comparison,
                operand: operand.clone(),
            },
            wire::Filter::OneOf { key, values } => FilterSummary::OneOf {
                key: key.clone(),
                values: values.clone(),
            },
            wire::Filter::AllOf { filters } => FilterSummary::AllOf {
                filters: filters.iter().map(Self::filter_summary).collect(),
            },
            wire::Filter::Absent { key } => FilterSummary::Absent { key: key.clone() },
            wire::Filter::Present { key } => FilterSummary::Present { key: key.clone() },
            wire::Filter::Function { name, over_all } => {
                if *over_all {
                    FilterSummary::OverAll { name: name.clone() }
                } else {
                    FilterSummary::Function { name: name.clone() }
                }
            }
        }
    }

    /// A query's members in the protocol's shape (§13.3, §13.4), for a
    /// request that carries one (`query`, `set_filter`): its `filter`, and
    /// beside it its `places`, by name and a port by its pair (§12.7), and
    /// its `prefix`, each only when the query has it. A place this net does
    /// not have is left out.
    ///
    /// Any filter is written as it is, a designer's by its name. The
    /// viewer's own token filter never holds one; a query from code that
    /// does reaches the far end whole, and the runner refuses it with
    /// `invalid_params` and says why.
    pub(crate) fn query_json(&self, query: &Query) -> serde_json::Map<String, Value> {
        let mut json = serde_json::Map::new();
        if let Some(filter) = query.filter.as_ref().and_then(Self::filter_json) {
            json.insert("filter".into(), filter);
        }
        if let Some(places) = &query.places {
            let names: Vec<Value> = places
                .iter()
                .filter_map(|place| self.wire_name(*place).map(|name| name.json()))
                .collect();
            json.insert("places".into(), Value::Array(names));
        }
        if let Some(prefix) = &query.prefix {
            json.insert("prefix".into(), Value::String(prefix.clone()));
        }
        json
    }

    /// A core filter in the protocol's shape (§13.2), with `"function"`;
    /// `None` for a kind of filter this version cannot write, and an
    /// `all_of` left with nothing.
    fn filter_json(filter: &Filter) -> Option<Value> {
        let mut json = serde_json::Map::new();
        json.insert("function".into(), Value::String(filter.name().to_string()));
        match filter {
            Filter::Compare { key, operand, .. } => {
                json.insert("key".into(), Value::String(key.clone()));
                match operand {
                    Operand::Value(value) => {
                        json.insert("value".into(), wire::key_value_json(value));
                    }
                    Operand::Parameter(name) => {
                        json.insert("parameter".into(), Value::String(name.clone()));
                    }
                }
            }
            Filter::OneOf { key, values } => {
                json.insert("key".into(), Value::String(key.clone()));
                let values = values.iter().map(wire::key_value_json).collect();
                json.insert("values".into(), Value::Array(values));
            }
            Filter::AllOf { filters } => {
                let filters: Vec<Value> = filters.iter().filter_map(Self::filter_json).collect();
                if filters.is_empty() {
                    return None;
                }
                json.insert("filters".into(), Value::Array(filters));
            }
            Filter::Absent { key } | Filter::Present { key } => {
                json.insert("key".into(), Value::String(key.clone()));
            }
            Filter::Function(_) => {}
            Filter::OverAll(_) => {
                json.insert("over".into(), Value::String("all".into()));
            }
            // A filter this version does not know cannot be written.
            _ => return None,
        }
        Some(Value::Object(json))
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
        let declared = self.place(place).map_or(&[][..], |p| &p.keys[..]);
        let mut keys: Vec<(&'static str, KeyValue)> = Vec::with_capacity(wire.len());
        for key in declared {
            if let Some(value) = wire.remove(&key.name) {
                keys.push((intern(&key.name), value));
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
    /// (DESIGN §3.14): its places, transitions, arcs, groups and subnets,
    /// each place's count as read, and nothing that is the live net's: no
    /// token, no control, no event, nothing in flight, nothing pending.
    pub(crate) fn kept_shape(&self) -> Mirror {
        let mut kept = self.clone();
        kept.tokens.clear();
        kept.port_tokens.clear();
        kept.flights.clear();
        kept.recount.clear();
        kept.carriers.clear();
        kept.holders.clear();
        kept.held_by.clear();
        kept.controls.clear();
        kept.events.clear();
        kept.touched.clear();
        kept.landed_nested.clear();
        kept.released.clear();
        kept.subnet_activity.clear();
        kept.enabled.clear();
        kept.abandoned.clear();
        kept.doubt = false;
        kept.last_heartbeat = None;
        for place in &mut kept.places {
            place.tokens.clear();
            place.slots.clear();
            place.matching = None;
        }
        for transition in &mut kept.transitions {
            transition.in_flight = false;
            transition.enabling_degree = 0;
            transition.waiting_for_free_token = false;
            transition.firable = false;
            transition.waiting_for_thread = false;
            transition.outranked_by = None;
            transition.enabling_failed = false;
            transition.priority_failed = false;
            transition.held_back = None;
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
        std::mem::size_of::<Mirror>() + places + transitions + self.arcs.len() * 64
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

    /// The position of `transition`'s arc named `name` among its input
    /// arcs, or with `output` among its output arcs, in the topology's
    /// order: the core's index of the arc.
    pub(crate) fn arc_index(
        &self,
        transition: TransitionId,
        name: &str,
        output: bool,
    ) -> Result<usize, Gap> {
        self.arcs
            .iter()
            .filter(|arc| match arc {
                ArcSummary::Input { transition: t, .. } => !output && *t == transition,
                ArcSummary::Output { transition: t, .. } => output && *t == transition,
            })
            .position(|arc| match arc {
                ArcSummary::Input { name: n, .. } | ArcSummary::Output { name: n, .. } => n == name,
            })
            .ok_or_else(|| Gap::UnknownName(format!("arc {name:?}")))
    }

    /// A `launched`'s tokens in the core's ids, each with its wire id.
    pub(crate) fn resolve_tokens(
        &self,
        transition: TransitionId,
        tokens: &[wire::FiringToken],
    ) -> Result<Vec<(InputToken, String)>, Gap> {
        tokens
            .iter()
            .map(|token| {
                let input = InputToken {
                    arc: self.arc_index(transition, &token.arc, false)?,
                    place: self.resolve_name(&token.place)?,
                    id: token_id(&token.id)?,
                    does: token.does,
                };
                Ok((input, token.id.clone()))
            })
            .collect()
    }

    /// A `failed`'s `put_back` in the core's ids, each token with its wire
    /// id.
    pub(crate) fn resolve_put_back(
        &self,
        transition: TransitionId,
        tokens: &[wire::PutBack],
    ) -> Result<Vec<(PlacedToken, String)>, Gap> {
        tokens
            .iter()
            .map(|token| {
                let placed = PlacedToken {
                    arc: self.arc_index(transition, &token.arc, false)?,
                    place: self.resolve_name(&token.place)?,
                    id: token_id(&token.id)?,
                };
                Ok((placed, token.id.clone()))
            })
            .collect()
    }

    /// Produced entries in the core's ids, with their arcs, labels,
    /// colours and keys.
    fn resolve_produced(
        &self,
        transition: TransitionId,
        entries: &[wire::Produced],
    ) -> Result<Vec<Arrival>, Gap> {
        entries
            .iter()
            .map(|entry| {
                let place = self.resolve_name(&entry.place)?;
                Ok(Arrival {
                    arc: self.arc_index(transition, &entry.arc, true)?,
                    place,
                    token: token_id(&entry.id)?,
                    label: entry.label.clone(),
                    fill: entry.fill.clone(),
                    keys: self.keys_of(place, entry.keys.clone()),
                })
            })
            .collect()
    }

    /// The firing `firing` of `transition` is over, landed or failed: what
    /// it was, as the mirror knew it, and the transition in flight only
    /// while another of its firings is.
    fn land(&mut self, firing: FiringId, transition: TransitionId) -> Option<Flight> {
        let flight = self.flights.remove(&firing);
        if let Some(flight) = &flight {
            self.count_holding(&flight.out_of, &flight.limits.room_reserved, false);
        }
        self.note_flying(transition);
        flight
    }

    /// Marks `transition` in flight while a firing of it the mirror keeps
    /// is, neither reserved nor between tries.
    fn note_flying(&mut self, transition: TransitionId) {
        let flying = self
            .flights
            .values()
            .any(|each| each.transition == transition && !each.waits());
        if let Some(record) = self.transition_mut(transition) {
            record.in_flight = flying;
        }
    }

    /// The holder that names a firing of this net in flight, as the wire
    /// names it: with this net's nested id, for a net inside.
    fn own_holder(&self, firing: FiringId, transition: TransitionId) -> wire::Holder {
        wire::Holder {
            firing: firing.get(),
            transition: self
                .transition(transition)
                .map(|record| record.name.clone())
                .unwrap_or_default(),
            nested_id: self.nested_id.clone(),
            reserved: false,
            between_tries: false,
            cancel_asked: false,
        }
    }

    /// Marks the token `token` of `place` held by `holder`, after any
    /// holder it has: the newest launch. A firing that holds it already
    /// holds it as `holder` says, reserved or not.
    pub(crate) fn hold(&mut self, place: PlaceId, token: TokenId, holder: wire::Holder) {
        let holders = self.holders.entry((place, token)).or_default();
        match holders
            .iter_mut()
            .find(|held| (held.firing, &held.nested_id) == (holder.firing, &holder.nested_id))
        {
            Some(held) => *held = holder,
            None => holders.push(holder),
        }
    }

    /// The firing `firing` of the net `nested_id` (`None` the loaded net)
    /// was launched from its reservation: wherever it holds a token or this
    /// net, it holds it as a firing in flight. Returns whether it held any.
    pub(crate) fn launch_holder(&mut self, firing: u64, nested_id: Option<&str>) -> bool {
        let mut changed = false;
        for holder in self.holders.values_mut().flatten().chain(&mut self.held_by) {
            if holder.firing == firing
                && holder.nested_id.as_deref() == nested_id
                && holder.reserved
            {
                holder.reserved = false;
                changed = true;
            }
        }
        changed
    }

    /// The firing `firing` of the net `nested_id` (`None` the loaded net)
    /// went between tries, or with `between_tries` false launched its next
    /// try: wherever it holds a token or this net, it holds it so. Returns
    /// whether it held any.
    pub(crate) fn stage_holder(
        &mut self,
        firing: u64,
        nested_id: Option<&str>,
        between_tries: bool,
    ) -> bool {
        let mut changed = false;
        for holder in self.holders.values_mut().flatten().chain(&mut self.held_by) {
            if holder.firing == firing
                && holder.nested_id.as_deref() == nested_id
                && !holder.reserved
                && holder.between_tries != between_tries
            {
                holder.between_tries = between_tries;
                changed = true;
            }
        }
        changed
    }

    /// Takes every mark of the firing `firing` of the net `nested_id`
    /// (`None` the loaded net) off the tokens and the net it held: it
    /// landed, failed or returned. Returns whether it held any.
    pub(crate) fn release_holder(&mut self, firing: u64, nested_id: Option<&str>) -> bool {
        let named = |holder: &wire::Holder| {
            holder.firing == firing && holder.nested_id.as_deref() == nested_id
        };
        let before = self.holders.values().map(Vec::len).sum::<usize>() + self.held_by.len();
        self.holders.retain(|_, holders| {
            holders.retain(|holder| !named(holder));
            !holders.is_empty()
        });
        self.held_by.retain(|holder| !named(holder));
        before != self.holders.values().map(Vec::len).sum::<usize>() + self.held_by.len()
    }

    /// The firings that hold the token `token` of `place`, oldest first,
    /// as the wire names them; none for a token free.
    pub(crate) fn holders_of(&self, place: PlaceId, token: TokenId) -> &[wire::Holder] {
        self.holders.get(&(place, token)).map_or(&[], Vec::as_slice)
    }

    /// How many of the tokens it knows in `place` a firing holds.
    pub(crate) fn held_count(&self, place: PlaceId) -> usize {
        self.place(place).map_or(0, |record| {
            record
                .tokens
                .iter()
                .filter(|token| self.holders.contains_key(&(place, **token)))
                .count()
        })
    }

    /// The net whose nested id is `nested_id` (`None` the loaded net), a
    /// holder's, in words: `None` for this net itself, the subnet of one of
    /// its subnet places by that place's name, the net around this one at
    /// a port, and any other by its nested id.
    pub(crate) fn holder_net_words(&self, nested_id: Option<&str>) -> Option<String> {
        if nested_id == self.nested_id.as_deref() {
            return None;
        }
        let subnet = nested_id
            .and_then(|id| self.subnet_place_of(id))
            .and_then(|place| self.place(place))
            .map(|record| record.name.clone());
        Some(match (subnet, nested_id) {
            (Some(place), _) => format!("the subnet {place}"),
            (None, None) => "the outer net".to_string(),
            (None, Some(id)) => format!("net {id}"),
        })
    }

    /// Sets the holders of a token as a listing of it gave them.
    pub(crate) fn set_holders(
        &mut self,
        place: PlaceId,
        token: TokenId,
        holders: Vec<wire::Holder>,
    ) {
        if holders.is_empty() {
            self.holders.remove(&(place, token));
        } else {
            self.holders.insert((place, token), holders);
        }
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
        fill: Option<String>,
        keys: Option<Keys>,
    ) {
        self.put_in(place, token, label, fill, keys, false);
    }

    /// Puts a token into its place: at the back, the newest, or, for one a
    /// firing passed on back to the place it took it from (`stood`), in the
    /// slot it kept there, since it never left.
    fn put_in(
        &mut self,
        place: PlaceId,
        token: TokenId,
        label: String,
        fill: Option<String>,
        keys: Option<Keys>,
        stood: bool,
    ) {
        if let Some(known) = self.record_of_mut(place, token) {
            known.label = label;
            known.fill = fill;
            if keys.is_some() {
                known.keys = keys;
            }
            return;
        }
        let Some(record) = self.place_mut(place) else {
            return;
        };
        if !(stood && record.put_in_slot(token)) {
            record.push_back(token);
        }
        record.count = record.count.saturating_add(1);
        // Under a projection every token the mirror learns of matches.
        if let Some(matching) = record.matching.as_mut() {
            *matching = matching.saturating_add(1);
        }
        self.insert_known(
            token,
            RemoteToken {
                place,
                label,
                fill,
                nets: None,
                keys,
            },
        );
    }

    /// Takes a token out of its place, returning what was known of it, or
    /// `None` if the mirror did not know it. The count drops either way:
    /// the net process says it left. A token taken by a launch (`lent`)
    /// keeps its slot in the place's order until its firing lands or fails.
    fn take(&mut self, place: PlaceId, token: TokenId, lent: bool) -> Option<RemoteToken> {
        // Out of its place, no reader holds it.
        self.holders.remove(&(place, token));
        let known = self.holds(place, token);
        let record = self.place_mut(place)?;
        record.count = record.count.saturating_sub(1);
        if !known {
            return None;
        }
        if let Some(matching) = record.matching.as_mut() {
            *matching = matching.saturating_sub(1);
        }
        if lent {
            record.lend(token);
        } else {
            record.remove(token);
        }
        let known = self.remove_known(place, token)?;
        self.unindex(&known);
        Some(known)
    }

    /// Puts a token a failed firing gave back where it stood in its place:
    /// in the slot it kept since its launch took it, or, for one the net
    /// on the other side of a port took, right after the token the other
    /// side's mirror has before it (`after`). `false`, and nothing done,
    /// when the place has no such slot or does not list that token.
    fn put_where_it_stood(
        &mut self,
        token: TokenId,
        known: RemoteToken,
        after: Option<Option<TokenId>>,
    ) -> bool {
        let place = known.place;
        let Some(record) = self.place_mut(place) else {
            return false;
        };
        let back = match after {
            None => record.put_in_slot(token),
            Some(after) => record.put_after(token, after),
        };
        if !back {
            return false;
        }
        record.count = record.count.saturating_add(1);
        if let Some(matching) = record.matching.as_mut() {
            *matching = matching.saturating_add(1);
        }
        self.index(token, &known);
        self.insert_known(token, known);
        true
    }

    /// Records which token holds each of `known`'s inner nets.
    fn index(&mut self, token: TokenId, known: &RemoteToken) {
        for net in known.nets.iter().flatten() {
            if !net.nested_id.is_empty() {
                self.carriers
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
            self.carriers.remove(&net.nested_id);
        }
    }

    /// Sets the nets a token known to be in `place` holds, from a full
    /// listing of it: an empty list is none. A net listed as of a lower
    /// stamp than the mirror has it at keeps the count the mirror has. The
    /// view reads its count again.
    pub(crate) fn set_nets(&mut self, place: PlaceId, token: TokenId, nets: Option<Vec<NetRef>>) {
        let Some(mut known) = self.remove_known(place, token) else {
            return;
        };
        self.unindex(&known);
        // A listing read before lines heard since is behind them.
        let mut nets = nets.filter(|nets| !nets.is_empty());
        for net in nets.iter_mut().flatten() {
            for had in known.nets.iter().flatten() {
                net.no_older_than(had);
            }
        }
        known.nets = nets;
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
        self.carriers.get(nested_id).map(|&(_, token)| token)
    }

    /// The token of this net's own that the mirror knows to hold the inner
    /// net `nested_id`: none for a token at a port of one of its subnet
    /// places, whose id is its subnet's (protocol §12.7).
    pub(crate) fn own_carrier(&self, nested_id: &str) -> Option<TokenId> {
        let &(place, token) = self.carriers.get(nested_id)?;
        self.owner(place).is_none().then_some(token)
    }

    /// What this mirror lists of the inner net `nested_id`, as of its
    /// marking stamp there: on a token of one of its places, on its subnet
    /// place, or on a token a firing took.
    pub(crate) fn listed(&self, nested_id: &str) -> Option<&NetRef> {
        if let Some(&(place, token)) = self.carriers.get(nested_id) {
            return self
                .inner_nets(place, token)?
                .iter()
                .find(|net| net.nested_id == nested_id);
        }
        if let Some(subnet) = self.subnet_place_of(nested_id) {
            return self.place(subnet)?.subnet.as_ref();
        }
        self.flights
            .values()
            .flat_map(|flight| &flight.took)
            .flat_map(|(_, known)| known.nets.iter().flatten())
            .find(|net| net.nested_id == nested_id)
    }

    /// Keeps the count of the inner net `nested_id` from one of its lines,
    /// if a token the mirror knows holds it (DESIGN §3.5), or if it is the
    /// subnet of one of this net's subnet places (§3.12): the tokens it put
    /// into the net's own places less those it took out, a port of one of
    /// that net's subnet places left to its subnet. A line at or below the
    /// stamp the net is listed at is in the count already, and a net
    /// replaced wholesale has a count that can only be read again.
    pub(crate) fn apply_nested(&mut self, nested_id: &str, line: &InsideLine) -> Touch {
        // A hint, as a token's count is (protocol §12.7).
        if let InsideLine::Moved { stamp, delta } = *line
            && let Some(subnet) = self.subnet_place_of(nested_id)
            && let Some(net) = self
                .place_mut(subnet)
                .and_then(|record| record.subnet.as_mut())
        {
            net.count_line(stamp, delta);
        }
        let Some(&(place, token)) = self.carriers.get(nested_id) else {
            self.count_in_flight(nested_id, line);
            return Touch::Nobody;
        };
        // A port's token has no count out here, and its id is its subnet's:
        // it is read through the subnet, never through this net.
        let window = self.owner(place).is_some();
        let InsideLine::Moved { stamp, delta } = *line else {
            return if window {
                Touch::Nobody
            } else {
                Touch::Lost(token)
            };
        };
        let counted = self
            .record_of_mut(place, token)
            .and_then(|known| known.nets.as_mut())
            .and_then(|nets| nets.iter_mut().find(|net| net.nested_id == nested_id))
            .is_some_and(|net| net.count_line(stamp, delta));
        if window || !counted {
            return Touch::Nobody;
        }
        if delta != 0 {
            self.touched.push(token);
        }
        Touch::Held(token)
    }

    /// A state's `abandoned` in this net's ids, a firing of a transition
    /// the net does not have skipped with a warning.
    fn abandoned_of(&self, told: &[wire::AbandonedFiring]) -> Vec<AbandonedFiring> {
        told.iter()
            .filter_map(|each| match self.transition_ids.get(&each.transition) {
                Some(&transition) => Some(AbandonedFiring {
                    generation: each.generation,
                    kind: Some(failure_kind(&each.kind)),
                    launched_at: crate::clock::parse(&each.launched_at),
                    ..AbandonedFiring::new(FiringId::new(each.firing), transition)
                }),
                None => {
                    warned!(
                        "skipped an abandoned firing of {:?}, which is not a transition of the net",
                        each.transition
                    );
                    None
                }
            })
            .collect()
    }

    /// Whether what an `enabled` tells gives a transition another due
    /// instant than it has here, none among them.
    pub(crate) fn moves_a_due(&self, changes: &BTreeMap<String, Enabling>) -> bool {
        changes.iter().any(|(name, told)| {
            let held = self
                .transition_ids
                .get(name)
                .and_then(|&id| self.transition(id))
                .and_then(|record| record.due);
            held != told.due.as_deref().and_then(crate::clock::parse)
        })
    }

    /// Applies what an `enabled` notification told: each transition it
    /// names takes the degree, the waiting, the firable, what outranks it
    /// and whether its enabling or its priority failed as it says, and is
    /// enabled while
    /// either of the first two is said; one it does not name keeps what it
    /// had. A name the net does not have is passed over. The thread
    /// limit and the threads in use, when they came with them, replace
    /// those kept.
    pub(crate) fn apply_enabled(
        &mut self,
        changes: &BTreeMap<String, Enabling>,
        threads: Option<&wire::ThreadLimit>,
    ) {
        if let Some(threads) = threads {
            self.threads = Some(thread_limit_of(threads));
        }
        for (name, told) in changes {
            let Some(&id) = self.transition_ids.get(name) else {
                debug!("`enabled` names {name:?}, which the net does not have");
                continue;
            };
            if told.enabled() {
                self.enabled.insert(id);
            } else {
                self.enabled.remove(&id);
            }
            if let Some(record) = self.transition_mut(id) {
                record.enabling_degree = told.enabling_degree;
                record.waiting_for_free_token = told.waiting_for_free_token;
                record.firable = told.firable;
                record.waiting_for_thread = told.waiting_for_thread;
                record.outranked_by = told.outranked_by.as_ref().map(outranker);
                record.enabling_failed = told.enabling_failed;
                record.priority_failed = told.priority_failed;
                record.enabled_since = instant(told.enabled_since.as_deref());
                record.due = instant(told.due.as_deref());
                record.timing_failed = told.timing_failed;
            }
            let held_back = self.held_back(told.held_back.as_ref());
            if let Some(record) = self.transition_mut(id) {
                record.held_back = held_back;
            }
        }
        self.enabled_stamp += 1;
    }

    /// Records the last heartbeat.
    pub(crate) fn set_heartbeat(&mut self, heartbeat: Heartbeat) {
        self.last_heartbeat = Some(heartbeat);
    }

    /// Whether the last heartbeat's counts disagree with this mirror's, so
    /// that the state is read again: written at this mirror's stamp, of
    /// a loaded net that has no net inside it to count, whose firings in
    /// flight or abandoned functions number otherwise than the heartbeat
    /// says. A net with nets inside is not checked: its state lists its
    /// own firings and functions, and the heartbeat counts the whole tree.
    pub(crate) fn heartbeat_disagrees(&self) -> bool {
        let Some(beat) = &self.last_heartbeat else {
            return false;
        };
        let alone = self
            .places
            .iter()
            .all(|place| !place.nested && place.kind != PlaceKind::Subnet);
        alone
            && beat.marking_stamp == self.marking_stamp
            && (beat.reserved != self.reserved_count() as u64
                || beat.in_flight != self.in_flight_count() as u64
                || beat.between_tries != self.between_tries_count() as u64
                || beat.abandoned != self.abandoned.len() as u64)
    }

    /// Counts one moment of a firing of `transition` in its counts and the
    /// net's, as the runner's progress does: `count` picks the count it
    /// adds one to.
    fn count(&mut self, transition: TransitionId, count: fn(&mut Counts) -> &mut u64) {
        *count(&mut self.progress.counts) += 1;
        if let Some(record) = self.transition_mut(transition) {
            *count(&mut record.counts) += 1;
        }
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

    /// Takes the new marking stamp of each subnet whose ports a line of this
    /// net changed, by subnet place, as the line gives them (protocol
    /// §12.7): what its entry is as of, the count moved by the line itself.
    fn move_subnets(&mut self, stamps: BTreeMap<String, u64>) {
        for (name, stamp) in stamps {
            let subnet = self
                .place_id(&name)
                .ok()
                .and_then(|place| self.place_mut(place))
                .and_then(|record| record.subnet.as_mut());
            if let Some(net) = subnet {
                net.marking_stamp = net.marking_stamp.max(stamp);
            }
        }
    }

    /// A token the connection's filter hides came into `place` or left it
    /// (protocol §13.4): only the count can be kept, and only an arrival or
    /// a departure moves it.
    fn hide(&mut self, place: PlaceId, kind: &str) {
        if let Some(record) = self.place_mut(place) {
            match kind {
                "added" => record.count = record.count.saturating_add(1),
                "removed" => record.count = record.count.saturating_sub(1),
                _ => {}
            }
        }
    }

    /// The tokens of this net's own that told changes of its port places
    /// name as changed, or put or put back into a port by the net on the
    /// other side, as [`changed_tokens`] reads a notification: a subnet's
    /// own, never those of the ports of this net's subnet places.
    pub(crate) fn told_changed(&self, changes: &[Told]) -> Vec<TokenId> {
        changes
            .iter()
            .filter(|told| {
                matches!(
                    told.change,
                    Change::Changed { .. } | Change::Put { .. } | Change::PutBack { .. }
                )
            })
            .filter(|told| self.owner(told.place).is_none())
            .filter_map(|told| token_id(told.id.as_deref()?).ok())
            .collect()
    }

    /// Applies changes of this net's port places that the net on the other
    /// side of the ports told (protocol §12.7, "One place, two views"), at
    /// `stamp`, the value its notification gives for this net: an outer
    /// firing that took from or put into a port of this net, a subnet, or a
    /// subnet's own firing at a port of one of this net's subnet places.
    /// Whatever the changes, this net's stamp moves by one, under the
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
        stamp: u64,
        changes: &[Told],
        tell: bool,
    ) -> Result<Applied, Gap> {
        if stamp <= self.marking_stamp {
            return Ok(Applied { queued: 0 });
        }
        let expected = self.marking_stamp + 1;
        if stamp != expected {
            return Err(Gap::Stamp {
                expected,
                got: stamp,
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
                    match self.take(place, token, false) {
                        Some(known) => self.release(&known, false),
                        None => unknown.push((place, id)),
                    }
                    Event::Removed {
                        place,
                        token,
                        firing: None,
                    }
                }
                Change::Put { label, fill, keys } => {
                    let keys = self.keys_of(place, keys.clone());
                    self.put_back(place, token, label.clone(), fill.clone(), keys);
                    self.note_landed(place, token);
                    Event::Added {
                        place,
                        token,
                        firing: None,
                    }
                }
                Change::PutBack { known } => {
                    if self.holds(place, token) {
                        continue;
                    }
                    let back = known.clone().is_some_and(|known| {
                        let keys = self.keys_of(place, known.keys);
                        let record = RemoteToken {
                            place,
                            label: known.label,
                            fill: known.fill,
                            nets: None,
                            keys,
                        };
                        self.put_where_it_stood(token, record, Some(known.after))
                    });
                    if !back {
                        // Nothing says what it is, or where it stands
                        // among the tokens known here: the place is read.
                        if let Some(record) = self.place_mut(place) {
                            record.count = record.count.saturating_add(1);
                        }
                        unknown.push((place, id));
                        continue;
                    }
                    self.note_landed(place, token);
                    Event::Added {
                        place,
                        token,
                        firing: None,
                    }
                }
                Change::Changed { label, fill, keys } => {
                    let keys = self.keys_of(place, keys.clone());
                    match self.record_of_mut(place, token) {
                        Some(known) => {
                            if let Some(label) = label {
                                known.label.clone_from(label);
                            }
                            if fill.is_some() {
                                known.fill.clone_from(fill);
                            }
                            if keys.is_some() {
                                known.keys = keys;
                            }
                            self.note_replaced(place, token);
                        }
                        None => unknown.push((place, id)),
                    }
                    Event::Mutated {
                        place,
                        token,
                        firing: None,
                    }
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
        self.marking_stamp = stamp;
        if unknown.is_empty() {
            Ok(Applied {
                queued: self.events.len() - before,
            })
        } else {
            Err(Gap::UnknownTokens(unknown))
        }
    }

    /// [`known_token`](Mirror::known_token) for a token that came into
    /// `place` and does not stand at its back: one a firing passed on back
    /// to the place it took it from, where it stood. `None` for one at the
    /// back, the newest, or one this mirror does not list.
    pub(crate) fn stood_token(&self, place: PlaceId, token: TokenId) -> Option<Known> {
        let last = self.place(place)?.tokens.back();
        (last != Some(&token))
            .then(|| self.known_token(place, token))
            .flatten()
    }

    /// What this mirror knows of `token` in `place`, as a change of a port
    /// carries it to the mirror on the other side: its label, colour and
    /// keys by name, and the token before it in the place's order.
    pub(crate) fn known_token(&self, place: PlaceId, token: TokenId) -> Option<Known> {
        let known = self.record_of(place, token)?;
        let keys = known.keys.as_ref().map(|keys| {
            keys.iter()
                .map(|(name, value)| (name.to_string(), value.clone()))
                .collect()
        });
        let tokens = &self.place(place)?.tokens;
        let at = tokens.iter().position(|t| *t == token)?;
        Some(Known {
            label: known.label.clone(),
            fill: known.fill.clone(),
            keys,
            after: at
                .checked_sub(1)
                .and_then(|before| tokens.get(before).copied()),
        })
    }

    /// Applies one state notification at the next stamp, queueing the
    /// events it means for the view. A non-state notification is ignored
    /// here.
    ///
    /// A stamp at or below the mirror's is stale and applies nothing,
    /// without being a gap: the mirror already reflects it. On a pipe that
    /// cannot happen; over a relay a `get_state` answer can overtake the
    /// notifications it already reflects (DESIGN §3.4). A stamp above the
    /// next, or a name or id that cannot be read, applies nothing and is a
    /// gap. Tokens the mirror does not know are applied as far as they can
    /// be (the count still moves, the known tokens still move, the stamp
    /// still advances) and then reported, so the caller can page their
    /// places.
    pub(crate) fn apply(&mut self, notification: Notification) -> Result<Applied, Gap> {
        let Some(stamp) = notification.state_stamp() else {
            return Ok(Applied { queued: 0 });
        };
        if stamp <= self.marking_stamp {
            return Ok(Applied { queued: 0 });
        }
        let expected = self.marking_stamp + 1;
        if stamp != expected {
            return Err(Gap::Stamp {
                expected,
                got: stamp,
            });
        }
        let before = self.events.len();
        let across = notification.subnet_stamps().cloned();
        let unknown = self.translate(notification)?;
        self.marking_stamp = stamp;
        self.move_subnets(across.unwrap_or_default());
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
            Notification::Reserved {
                firing,
                transition,
                reserved_at,
                due_at,
                tokens,
                room_reserved,
                left_behind,
                times,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let tokens = self.resolve_tokens(t, &tokens)?;
                let limits = self.firing_limits(&room_reserved, &left_behind)?;
                let firing = FiringId::new(firing);
                let reserved_at = crate::clock::parse(&reserved_at);
                let due_at = instant(due_at.as_deref());
                self.take_for(firing, t, &tokens, Some(reserved_at), &mut unknown);
                if let Some(flight) = self.flights.get_mut(&firing) {
                    flight.due_at = due_at;
                    flight.times = times;
                }
                self.hold_limits(firing, limits);
                self.count(t, |counts| &mut counts.reserved);
                self.events.push(Event::Reserved {
                    firing,
                    transition: t,
                    reserved_at: reserved_at.unwrap_or(LaunchTime::UNIX_EPOCH),
                    due_at,
                    tokens: tokens.into_iter().map(|(token, _)| token).collect(),
                    // The core's entries are its own to make: the flight
                    // keeps what the wire told.
                    room_reserved: Vec::new(),
                    left_behind: Vec::new(),
                    times,
                });
            }
            Notification::Launched {
                firing,
                transition,
                launched_at,
                due_at,
                deadline_at,
                tokens,
                launch_value,
                room_reserved,
                left_behind,
                times,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let firing = FiringId::new(firing);
                let launched_at = crate::clock::parse(&launched_at);
                let due_at = instant(due_at.as_deref());
                let deadline_at = instant(deadline_at.as_deref());
                let tokens = match tokens {
                    // Launched as it was chosen: reserved and launched at
                    // one moment.
                    Some(tokens) => {
                        let tokens = self.resolve_tokens(t, &tokens)?;
                        let limits = self.firing_limits(&room_reserved, &left_behind)?;
                        self.take_for(firing, t, &tokens, None, &mut unknown);
                        self.hold_limits(firing, limits);
                        self.count(t, |counts| &mut counts.reserved);
                        Some(tokens.into_iter().map(|(token, _)| token).collect())
                    }
                    // Its reservation took its tokens and holds them on,
                    // in flight now.
                    None => {
                        let nested_id = self.nested_id.clone();
                        self.launch_holder(firing.get(), nested_id.as_deref());
                        None
                    }
                };
                if let Some(flight) = self.flights.get_mut(&firing) {
                    flight.reserved = false;
                    flight.launched_at = launched_at;
                    flight.due_at = due_at.or(flight.due_at);
                    flight.deadline_at = deadline_at;
                    // A firing reserved first was told its times then.
                    flight.times = times.or(flight.times);
                }
                if let Some(record) = self.transition_mut(t) {
                    record.in_flight = true;
                }
                self.count(t, |counts| &mut counts.launched);
                self.events.push(Event::Launched {
                    firing,
                    transition: t,
                    launched_at: launched_at.unwrap_or(LaunchTime::UNIX_EPOCH),
                    due_at,
                    deadline_at,
                    tokens,
                    launch_value: launch_value
                        .as_ref()
                        .map_or(ControlValue::None, wire::launch_value),
                    room_reserved: Vec::new(),
                    left_behind: Vec::new(),
                    times,
                });
            }
            Notification::Landed {
                firing,
                transition,
                produced,
                note,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let made = self.resolve_produced(t, &produced)?;
                self.doubt |= self.projected && self.short_of_arcs(t, None, Some(made.len()));
                let firing = FiringId::new(firing);
                let took = self
                    .land(firing, t)
                    .map(|flight| flight.took)
                    .unwrap_or_default();
                let holder = self.own_holder(firing, t);
                self.release_holder(holder.firing, holder.nested_id.as_deref());
                let flown: Vec<(PlaceId, TokenId)> = took
                    .iter()
                    .map(|(token, record)| (record.place, *token))
                    .collect();
                let arcs: Vec<usize> = made.iter().map(|arrival| arrival.arc).collect();
                let produced = self.put_all(made, &flown, took);
                self.move_inside(produced.iter().map(|(place, _)| *place), 1);
                self.count(t, |counts| &mut counts.landed);
                self.progress.last_landed = Some(transition);
                self.events.push(Event::Landed {
                    firing,
                    transition: t,
                    produced: placed(&arcs, &produced),
                    note,
                });
            }
            Notification::Failed {
                firing,
                transition,
                kind,
                error,
                put_back,
                abandoned,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let put_back = self.resolve_put_back(t, &put_back)?;
                let taken: Vec<(PlaceId, TokenId)> = put_back
                    .iter()
                    .map(|(token, _)| (token.place, token.id))
                    .collect();
                let ids: Vec<String> = put_back.iter().map(|(_, id)| id.clone()).collect();
                // Hidden tokens put back are counted by no list.
                self.doubt |= self.projected && self.short_of_arcs(t, Some(taken.len()), None);
                let firing = FiringId::new(firing);
                let flight = self.land(firing, t);
                let launched_at = flight.as_ref().and_then(|flight| flight.launched_at);
                let took = flight.map(|flight| flight.took).unwrap_or_default();
                // Back in the ports of subnet places, the tokens a launch
                // took out of them.
                let back: Vec<PlaceId> = taken
                    .iter()
                    .filter(|&&(place, token)| !self.holds(place, token))
                    .map(|(place, _)| *place)
                    .collect();
                self.restore(&taken, &ids, took, &mut unknown);
                self.move_inside(back, 1);
                self.count(t, |counts| &mut counts.failed);
                let kind = failure_kind(&kind);
                let holder = self.own_holder(firing, t);
                if abandoned {
                    // Its function has not returned: it keeps what it read, and
                    // holds what it put back, until its return is told.
                    for &(place, token) in &taken {
                        self.hold(place, token, holder.clone());
                    }
                    // A function the net is given fails a firing whose
                    // function runs on only where a try ran out of time and
                    // the wait between tries then failed: its function was
                    // let go of as timed out, as a state lists it.
                    let why = match kind {
                        FailureKind::NetFunction => FailureKind::TimedOut,
                        kind => kind,
                    };
                    self.abandoned.push(AbandonedFiring {
                        kind: Some(why),
                        launched_at,
                        ..AbandonedFiring::new(firing, t)
                    });
                } else {
                    self.release_holder(holder.firing, holder.nested_id.as_deref());
                }
                self.events.push(Event::Failed {
                    firing,
                    transition: t,
                    kind,
                    error,
                    put_back: put_back.into_iter().map(|(token, _)| token).collect(),
                    abandoned,
                });
            }
            // A try failed and another follows: the firing keeps its tokens
            // and its room, out of flight, and waits between tries, its
            // tokens drawn where they stood, held, as a reservation's are.
            // Its function, out of time and not returned, is abandoned until
            // it returns.
            Notification::TryFailed {
                firing,
                transition,
                try_number,
                kind,
                error,
                next_try_at,
                abandoned,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let firing = FiringId::new(firing);
                let next_try_at = crate::clock::parse(&next_try_at);
                let kind = failure_kind(&kind);
                let mut launched_at = None;
                if let Some(flight) = self.flights.get_mut(&firing) {
                    flight.between_tries = true;
                    flight.try_number = try_number;
                    flight.next_try_at = next_try_at;
                    launched_at = flight.launched_at;
                }
                self.note_flying(t);
                let nested_id = self.nested_id.clone();
                self.stage_holder(firing.get(), nested_id.as_deref(), true);
                if abandoned {
                    self.abandoned.push(AbandonedFiring {
                        kind: Some(kind),
                        launched_at,
                        ..AbandonedFiring::new(firing, t)
                    });
                }
                self.events.push(Event::TryFailed {
                    firing,
                    transition: t,
                    try_number,
                    kind,
                    error,
                    next_try_at: next_try_at.unwrap_or(LaunchTime::UNIX_EPOCH),
                    abandoned,
                });
            }
            // Its next try launched: the firing is in flight again, with the
            // tokens it kept, which its launch sends in.
            Notification::TryLaunched {
                firing,
                transition,
                try_number,
                launched_at,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                let firing = FiringId::new(firing);
                if let Some(flight) = self.flights.get_mut(&firing) {
                    flight.between_tries = false;
                    flight.try_number = try_number;
                    flight.next_try_at = None;
                }
                self.note_flying(t);
                let nested_id = self.nested_id.clone();
                self.stage_holder(firing.get(), nested_id.as_deref(), false);
                self.events.push(Event::TryLaunched {
                    firing,
                    transition: t,
                    try_number,
                    launched_at: crate::clock::parse(&launched_at)
                        .unwrap_or(LaunchTime::UNIX_EPOCH),
                });
            }
            // Its abandoned function returned: the net lists it no more, and
            // it holds nothing, but what its firing holds while it is
            // between tries or on a later try. One of an earlier generation
            // held tokens of a net replaced since, none of them this one's.
            // The library's `FunctionReturned` names the net by an id only a
            // net in process has, and nothing here draws it, so none is
            // queued.
            Notification::FunctionReturned {
                firing, generation, ..
            } => {
                self.abandoned
                    .retain(|each| (each.firing.get(), each.generation) != (firing, generation));
                if generation.is_none() && !self.flights.contains_key(&FiringId::new(firing)) {
                    let nested_id = self.nested_id.clone();
                    self.release_holder(firing, nested_id.as_deref());
                }
            }
            Notification::Added {
                place,
                port,
                id,
                label,
                fill,
                keys,
                firing,
                ..
            } => {
                let p = self.resolve_name(&PlaceName::of(&place, port.as_deref()))?;
                let token = token_id(&id)?;
                let keys = self.keys_of(p, keys);
                // Under a projection, an arrival no firing in flight
                // explains may be a token coming to match, already counted.
                self.doubt |= self.projected && !self.is_airborne(token);
                self.put_back(p, token, label, fill, keys);
                self.note_landed(p, token);
                self.move_inside([p], 1);
                self.events.push(Event::Added {
                    place: p,
                    token,
                    firing: firing.map(FiringId::new),
                });
            }
            Notification::Removed {
                place,
                port,
                id,
                firing,
                ..
            } => {
                let p = self.resolve_name(&PlaceName::of(&place, port.as_deref()))?;
                let token = token_id(&id)?;
                // And a departure, one that stopped matching, still there.
                self.doubt |= self.projected && !self.is_airborne(token);
                match self.take(p, token, false) {
                    Some(known) => self.release(&known, true),
                    None => unknown.push((p, id)),
                }
                self.move_inside([p], -1);
                self.events.push(Event::Removed {
                    place: p,
                    token,
                    firing: firing.map(FiringId::new),
                });
            }
            Notification::Mutated {
                place,
                port,
                id,
                label,
                fill,
                keys,
                firing,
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
                    if fill.is_some() {
                        known.fill = fill;
                    }
                    // The keys as they stand after the change.
                    if keys.is_some() {
                        known.keys = keys;
                    }
                    self.note_replaced(p, token);
                }
                self.events.push(Event::Mutated {
                    place: p,
                    token,
                    firing: firing.map(FiringId::new),
                });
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
            Notification::Switched {
                transition,
                switched_on,
                ..
            } => {
                let t = self.transition_id(&transition)?;
                if let Some(record) = self.transition_mut(t) {
                    record.switched_on = switched_on;
                }
                self.events.push(Event::Switched {
                    transition: t,
                    switched_on,
                });
            }
            // Who holds this net, one a token carries directly, and the
            // room its holder reserved here, as the net's state gives them
            // (protocol §12.3). Nothing in the net moved, so no event.
            Notification::Held {
                held_by, places, ..
            } => {
                let room = places
                    .iter()
                    .map(|held| Ok((self.place_id(&held.place)?, held.coming)))
                    .collect::<Result<Vec<(PlaceId, u32)>, Gap>>()?;
                self.held_by = held_by;
                for (place, coming) in room {
                    if let Some(record) = self.place_mut(place) {
                        record.holding.coming = coming;
                    }
                }
            }
            // A wire parameter name cannot become the `&'static str` type
            // name `Event::ParamChanged` holds, and the view ignores it.
            // Every other notification moves no stamp and never gets here.
            _ => {}
        }
        Ok(unknown)
    }

    /// Takes every token a launch took out, returning what was known of
    /// each one and noting the ones the mirror did not know, by their wire
    /// ids (`ids`).
    fn take_all(
        &mut self,
        taken: &[(PlaceId, TokenId)],
        ids: &[String],
        lent: bool,
        unknown: &mut Vec<(PlaceId, String)>,
    ) -> Vec<(TokenId, RemoteToken)> {
        let mut known = Vec::new();
        for (&(place, token), id) in taken.iter().zip(ids) {
            match self.take(place, token, lent) {
                Some(record) => {
                    self.release(&record, false);
                    known.push((token, record));
                }
                None => unknown.push((place, id.clone())),
            }
        }
        known
    }

    /// Takes and holds the tokens of the firing `firing` of `t`, as its
    /// reservation or its launch does: the tokens it takes leave their
    /// places, each keeping its slot, and those it reads are held until it
    /// lands or fails. `reserved_at` is `Some` for a reservation, with its
    /// time as it read; a launch's time is set by its caller.
    fn take_for(
        &mut self,
        firing: FiringId,
        t: TransitionId,
        tokens: &[(InputToken, String)],
        reserved_at: Option<Option<LaunchTime>>,
        unknown: &mut Vec<(PlaceId, String)>,
    ) {
        let (taken, ids) = taken_by(tokens);
        self.doubt |= self.projected && self.short_of_arcs(t, Some(taken.len()), None);
        let took = self.take_all(&taken, &ids, true, unknown);
        // By the arcs that took them, the tokens the mirror knew.
        let took_by = tokens
            .iter()
            .map(|(token, _)| token)
            .filter(|token| token.does == Does::Take)
            .filter(|token| {
                took.iter()
                    .any(|(id, known)| *id == token.id && known.place == token.place)
            })
            .map(by_arc)
            .collect();
        self.move_inside(taken.iter().map(|(place, _)| *place), -1);
        let holder = wire::Holder {
            reserved: reserved_at.is_some(),
            ..self.own_holder(firing, t)
        };
        for (token, _) in tokens {
            if token.does == Does::Read {
                self.hold(token.place, token.id, holder.clone());
            }
        }
        let stage = match reserved_at {
            Some(_) => Stage::Reserved,
            None => Stage::InFlight(1),
        };
        let out_of = taken.iter().map(|(place, _)| *place).collect();
        let took = (took, took_by);
        let flight = Flight::listed(t, stage, None, took, FiringLimits::default(), out_of);
        self.flights.insert(
            firing,
            Flight {
                reserved_at: reserved_at.flatten(),
                ..flight
            },
        );
    }

    /// Gives the firing `firing`, just reserved or launched, what it holds
    /// against places' limits, and counts it into this net's places'
    /// holdings with the tokens it took out of them.
    fn hold_limits(&mut self, firing: FiringId, limits: FiringLimits) {
        let Some(flight) = self.flights.get_mut(&firing) else {
            return;
        };
        flight.limits = limits;
        let (out_of, room) = (flight.out_of.clone(), flight.limits.room_reserved.clone());
        self.count_holding(&out_of, &room, true);
    }

    /// Counts what a firing holds into the holdings of this net's places
    /// with a capacity, or with `adding` false out of them: a token out for
    /// each place in `out_of`, and the room `room` names in this net. Room
    /// in a net a token carries is that net's to count.
    fn count_holding(&mut self, out_of: &[PlaceId], room: &[RoomReservedSummary], adding: bool) {
        let by = |held: u32, n: u32| {
            if adding {
                held.saturating_add(n)
            } else {
                held.saturating_sub(n)
            }
        };
        for &place in out_of {
            if let Some(record) = self.place_mut(place)
                && record.capacity.is_some()
            {
                record.holding.out = by(record.holding.out, 1);
            }
        }
        for entry in room {
            if let LimitPlace::Own(place) = entry.place
                && let Some(record) = self.place_mut(place)
            {
                record.holding.coming = by(record.holding.coming, entry.room);
            }
        }
    }

    /// A place a limit is told of, as the wire names it: one of this net's,
    /// by name and port, or one of a net a token carries, by its nested id
    /// and its name there.
    fn limit_place(
        &self,
        place: &str,
        port: Option<&str>,
        nested_id: Option<&str>,
    ) -> Result<LimitPlace, Gap> {
        Ok(match nested_id {
            Some(nested_id) => LimitPlace::Carried {
                nested_id: nested_id.to_string(),
                name: place.to_string(),
            },
            None => LimitPlace::Own(self.resolve_name(&PlaceName::of(place, port))?),
        })
    }

    /// What a firing's state entry, `reserved` or `launched` told it holds
    /// against places' limits, in this net's ids, or the gap where it names
    /// a place this net does not have.
    fn firing_limits(
        &self,
        room_reserved: &[wire::RoomReserved],
        left_behind: &[wire::LeftBehind],
    ) -> Result<FiringLimits, Gap> {
        Ok(FiringLimits {
            room_reserved: room_reserved
                .iter()
                .map(|entry| {
                    let place = self.limit_place(
                        &entry.place,
                        entry.port.as_deref(),
                        entry.nested_id.as_deref(),
                    )?;
                    Ok(RoomReservedSummary::new(place, entry.room))
                })
                .collect::<Result<_, Gap>>()?,
            left_behind: left_behind
                .iter()
                .map(|entry| {
                    let place = self.limit_place(
                        &entry.place,
                        entry.port.as_deref(),
                        entry.nested_id.as_deref(),
                    )?;
                    Ok(LeftBehindSummary::new(
                        entry.arc.clone(),
                        entry.left,
                        place,
                        LimitSummary::from_wire(&entry.limit),
                    ))
                })
                .collect::<Result<_, Gap>>()?,
        })
    }

    /// What a transition's state or `enabled` entry told holds it back, in
    /// this net's ids; `None` for none, and, passed over, for a place this
    /// net does not have.
    fn held_back(&self, told: Option<&wire::HeldBack>) -> Option<HeldBackSummary> {
        let told = told?;
        match self.limit_place(&told.place, told.port.as_deref(), told.nested_id.as_deref()) {
            Ok(place) => Some(HeldBackSummary::new(
                LimitSummary::from_wire(&told.limit),
                told.arc.clone(),
                place,
            )),
            Err(gap) => {
                debug!("a `held_back` names a place the net does not have: {gap}");
                None
            }
        }
    }

    /// Puts every produced token in, returning them as the core's pairs: one
    /// passed on back to the place its firing took it from (`taken`, each
    /// keeping its slot there) where it stood, and any other at the back,
    /// the newest. A token passed on under the id it had when the firing
    /// took it (`took`, what was known of each) is that very token, its
    /// nets with it, since the libraries refuse a pass-on whose nets
    /// differ: it keeps them, with what the firing's transition function
    /// wrote into them counted, and is not read again. Then what the firing
    /// took and did not put back gives its slot up.
    fn put_all(
        &mut self,
        made: Vec<Arrival>,
        taken: &[(PlaceId, TokenId)],
        mut took: Vec<(TokenId, RemoteToken)>,
    ) -> Vec<(PlaceId, TokenId)> {
        let produced: Vec<(PlaceId, TokenId)> = made
            .into_iter()
            .map(|arrival| {
                let pair = (arrival.place, arrival.token);
                self.put_in(
                    arrival.place,
                    arrival.token,
                    arrival.label,
                    arrival.fill,
                    arrival.keys,
                    taken.contains(&pair),
                );
                // Ids are per net: a port's are its subnet's, so only a
                // token of this net's own places is the one taken.
                let passed_on = took
                    .iter()
                    .position(|(token, record)| {
                        *token == arrival.token
                            && self.owner(record.place).is_none()
                            && self.owner(arrival.place).is_none()
                    })
                    .map(|at| took.swap_remove(at).1);
                match passed_on.and_then(|record| record.nets) {
                    Some(nets) => self.carry_nets(arrival.place, arrival.token, nets),
                    None => self.note_landed(arrival.place, arrival.token),
                }
                pair
            })
            .collect();
        for &(place, token) in taken {
            if !produced.contains(&(place, token))
                && let Some(record) = self.place_mut(place)
            {
                record.forget_slot(token);
            }
        }
        produced
    }

    /// Gives a token passed on under its id into `place` the nets it held
    /// when its firing took it, each path's last step now naming `place`.
    /// One whose count could not be told in flight is read again, its nets
    /// shown meanwhile.
    fn carry_nets(&mut self, place: PlaceId, token: TokenId, mut nets: Vec<NetRef>) {
        if let Some(name) = self.place(place).map(|record| record.name.clone()) {
            for net in &mut nets {
                if let Some(PathStep::Token { place: at, .. }) = net.path.last_mut() {
                    at.clone_from(&name);
                }
            }
        }
        self.set_nets(place, token, Some(nets));
        if self.recount.remove(&token) && !self.landed_nested.contains(&token) {
            self.landed_nested.push(token);
        }
    }

    /// Counts a `nested` of a net held by a token a launch took, on the
    /// token in flight, which a landing that passes it on keeps. One whose
    /// net was replaced wholesale is read again once it lands or is put
    /// back.
    fn count_in_flight(&mut self, nested_id: &str, line: &InsideLine) {
        for (token, known) in self
            .flights
            .values_mut()
            .flat_map(|flight| &mut flight.took)
        {
            let Some(net) = known
                .nets
                .iter_mut()
                .flatten()
                .find(|net| net.nested_id == nested_id)
            else {
                continue;
            };
            match *line {
                InsideLine::Moved { stamp, delta } => {
                    net.count_line(stamp, delta);
                }
                InsideLine::Replaced => {
                    self.recount.insert(*token);
                }
            }
            return;
        }
    }

    /// The path of the inner net `nested_id` as the mirror knows it, from
    /// the token that holds it, if any does and its listing gave one.
    pub(crate) fn held_path(&self, nested_id: &str) -> Option<&[PathStep]> {
        let &(place, token) = self.carriers.get(nested_id)?;
        self.record_of(place, token)?
            .nets
            .iter()
            .flatten()
            .find(|net| net.nested_id == nested_id)
            .map(|net| &net.path[..])
            .filter(|path| !path.is_empty())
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

    /// Notes a token a caller replaced in place in a nested place: the
    /// replacement brings nets of its own, under nested ids of their own,
    /// and a `mutated` carries no `nets` (protocol §12.2), so the nets known
    /// of the token are not its nets now. They are forgotten, the token's
    /// nets not known until it is read, as of one that arrived by a
    /// notification, and it is read whether or not anything shows it. A
    /// port's token is read through its subnet (§12.7), never asked of this
    /// net.
    fn note_replaced(&mut self, place: PlaceId, token: TokenId) {
        let nested = self
            .place(place)
            .is_some_and(|record| record.nested && !matches!(record.kind, PlaceKind::Port(_)));
        if !nested {
            return;
        }
        let Some(mut known) = self.remove_known(place, token) else {
            return;
        };
        self.unindex(&known);
        known.nets = None;
        self.insert_known(token, known);
        // Its badge goes until the read says its count.
        self.touched.push(token);
        if !self.landed_nested.contains(&token) {
            self.landed_nested.push(token);
        }
    }

    /// A failure's tokens: each one is back where it stood in its place,
    /// in the slot it kept since its launch took it. A token the mirror
    /// still holds there is left alone; one a launch took comes back as it
    /// was, its label and its nets. One the mirror cannot put back, which
    /// no launch it saw took, is counted and the place read, by its wire id
    /// (`ids`).
    fn restore(
        &mut self,
        taken: &[(PlaceId, TokenId)],
        ids: &[String],
        mut flying: Vec<(TokenId, RemoteToken)>,
        unknown: &mut Vec<(PlaceId, String)>,
    ) {
        for (&(place, token), id) in taken.iter().zip(ids) {
            if self.holds(place, token) {
                continue;
            }
            // Nothing is read again: what a transition function writes into
            // a token's nets lands with its firing, and a failure leaves
            // them as they were.
            let back = match flying.iter().position(|(t, _)| *t == token) {
                Some(at) => {
                    let (_, record) = flying.swap_remove(at);
                    let back = self.put_where_it_stood(token, record, None);
                    if self.recount.remove(&token) && back {
                        self.landed_nested.push(token);
                    }
                    back
                }
                None => false,
            };
            if !back {
                if let Some(record) = self.place_mut(place) {
                    record.count = record.count.saturating_add(1);
                }
                unknown.push((place, id.clone()));
            }
        }
        // A token the launch took that the failure does not name keeps no
        // slot.
        for (token, record) in flying {
            if let Some(place) = self.place_mut(record.place) {
                place.forget_slot(token);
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
                    fresh.push((id, token.label, token.fill, token.nets, keys, token.held_by));
                }
                Err(_) => warned!(
                    "skipped token {:?} in a page of {:?}: its id is not a decimal integer",
                    token.id,
                    page.place
                ),
            }
        }
        let keep: HashSet<TokenId> = fresh.iter().map(|(id, ..)| *id).collect();
        for token in old.iter().filter(|t| !keep.contains(t)) {
            if let Some(known) = self.remove_known(place, *token) {
                self.unindex(&known);
            }
            self.holders.remove(&(place, *token));
            self.events.push(Event::Removed {
                place,
                token: *token,
                firing: None,
            });
        }
        let mut order = VecDeque::with_capacity(fresh.len());
        for (token, label, fill, nets, keys, held_by) in fresh {
            order.push_back(token);
            // Whether a token known there changed, or `None` for one not
            // known there.
            let moved = self.record_of_mut(place, token).map(|known| {
                let moved = known.label != label || known.keys != keys || known.fill != fill;
                if moved {
                    known.label.clone_from(&label);
                    known.keys.clone_from(&keys);
                    known.fill.clone_from(&fill);
                }
                moved
            });
            match moved {
                Some(true) => self.events.push(Event::Mutated {
                    place,
                    token,
                    firing: None,
                }),
                Some(false) => {}
                None => {
                    let replaced = self.insert_known(
                        token,
                        RemoteToken {
                            place,
                            label,
                            fill,
                            nets: None,
                            keys,
                        },
                    );
                    if let Some(replaced) = replaced {
                        self.unindex(&replaced);
                    }
                    self.events.push(Event::Added {
                        place,
                        token,
                        firing: None,
                    });
                }
            }
            // A page lists a token in full, its nets and holders included.
            self.set_nets(place, token, nets);
            self.set_holders(place, token, held_by);
        }
        if let Some(record) = self.place_mut(place) {
            record.list(order);
            record.count = page.count;
            record.matching = page.matching;
        }
        Applied {
            queued: self.events.len() - before,
        }
    }

    /// The enabled transitions, in declaration order.
    pub(crate) fn enabled(&self) -> Vec<TransitionId> {
        (0..self.transitions.len())
            .filter_map(|i| u32::try_from(i).ok().map(TransitionId::new))
            .filter(|t| self.enabled.contains(t))
            .collect()
    }

    /// The firable transitions, in declaration order, as the state and the
    /// `enabled` notifications since told them.
    #[cfg(test)]
    pub(crate) fn firable(&self) -> Vec<TransitionId> {
        self.transitions
            .iter()
            .enumerate()
            .filter(|(_, record)| record.firable)
            .filter_map(|(i, _)| u32::try_from(i).ok().map(TransitionId::new))
            .collect()
    }

    /// How many firings are in flight: launched, neither reserved nor
    /// between tries.
    pub(crate) fn in_flight_count(&self) -> usize {
        self.flights
            .values()
            .filter(|flight| !flight.waits())
            .count()
    }

    /// How many firings are reserved and wait for their launch.
    pub(crate) fn reserved_count(&self) -> usize {
        self.flights
            .values()
            .filter(|flight| flight.reserved)
            .count()
    }

    /// How many firings are between tries.
    pub(crate) fn between_tries_count(&self) -> usize {
        self.flights
            .values()
            .filter(|flight| flight.between_tries)
            .count()
    }

    /// How each firing of `transition` that waits stands.
    pub(crate) fn firings_waiting(&self, transition: TransitionId) -> Vec<FiringWaits> {
        self.flights
            .values()
            .filter(|flight| flight.transition == transition && flight.waits())
            .map(|flight| FiringWaits {
                cancel_asked: flight.cancel_asked,
                between_tries: flight.between_tries,
            })
            .collect()
    }

    /// Every firing between tries by its id, in the order of the ids, with
    /// its transition, the tries made so far and when the next is due: as
    /// the state's `between_tries` and the `try_failed` notifications since
    /// told them, less those launched again or ended since.
    pub(crate) fn firings_between_tries(&self) -> Vec<BetweenTries> {
        let mut firings: Vec<BetweenTries> = self
            .flights
            .iter()
            .filter(|(_, flight)| flight.between_tries)
            .map(|(firing, flight)| BetweenTries {
                firing: *firing,
                transition: flight.transition,
                try_number: flight.try_number,
                next_try_at: flight.next_try_at,
            })
            .collect();
        firings.sort_by_key(|each| each.firing.get());
        firings
    }

    /// Every firing reserved by its id, in the order of the ids, the order
    /// they were reserved, with its transition and when it was reserved:
    /// as the state's `reserved` and the `reserved` notifications since
    /// told them, less those launched or ended since.
    pub(crate) fn firings_reserved(&self) -> Vec<(FiringId, TransitionId, Option<LaunchTime>)> {
        let mut firings: Vec<(FiringId, TransitionId, Option<LaunchTime>)> = self
            .flights
            .iter()
            .filter(|(_, flight)| flight.reserved)
            .map(|(firing, flight)| (*firing, flight.transition, flight.reserved_at))
            .collect();
        firings.sort_by_key(|(firing, _, _)| firing.get());
        firings
    }

    /// The tokens of `place` a firing reserved or between tries took,
    /// which are drawn in their place until the launch: by their ids.
    fn reserved_in(&self, place: PlaceId) -> HashSet<TokenId> {
        self.flights
            .values()
            .filter(|flight| flight.waits())
            .flat_map(|flight| &flight.took)
            .filter(|(_, known)| known.place == place)
            .map(|(token, _)| *token)
            .collect()
    }

    /// The tokens drawn in `place`, oldest first: its known tokens, and
    /// those a firing reserved or between tries took, each in the slot it
    /// keeps there.
    pub(crate) fn drawn_tokens(&self, place: PlaceId) -> Vec<TokenId> {
        let reserved = self.reserved_in(place);
        let Some(record) = self.place(place) else {
            return Vec::new();
        };
        if reserved.is_empty() {
            return record.tokens.iter().copied().collect();
        }
        let listed: HashSet<TokenId> = record.tokens.iter().copied().collect();
        let mut drawn: Vec<TokenId> = record
            .slots
            .iter()
            .copied()
            .filter(|token| listed.contains(token) || reserved.contains(token))
            .collect();
        // A listed token without a slot, should one be, still drawn.
        let slotted: HashSet<TokenId> = drawn.iter().copied().collect();
        drawn.extend(
            record
                .tokens
                .iter()
                .filter(|token| !slotted.contains(token)),
        );
        drawn
    }

    /// What each firing reserved or between tries took, each token with
    /// the input arc that took it, by its id, oldest first: the tokens
    /// drawn in their places until its launch.
    pub(crate) fn waiting_takes(&self) -> Vec<(FiringId, Vec<PlacedToken>)> {
        let mut takes: Vec<(FiringId, Vec<PlacedToken>)> = self
            .flights
            .iter()
            .filter(|(_, flight)| flight.waits())
            .map(|(firing, flight)| (*firing, flight.took_by.clone()))
            .collect();
        takes.sort_by_key(|(firing, _)| firing.get());
        takes
    }

    /// What each firing in flight took, as
    /// [`waiting_takes`](Mirror::waiting_takes) gives it: the tokens
    /// a try that fails sends back to be drawn where they stood.
    pub(crate) fn in_flight_takes(&self) -> Vec<(FiringId, Vec<PlacedToken>)> {
        let mut takes: Vec<(FiringId, Vec<PlacedToken>)> = self
            .flights
            .iter()
            .filter(|(_, flight)| !flight.waits())
            .map(|(firing, flight)| (*firing, flight.took_by.clone()))
            .collect();
        takes.sort_by_key(|(firing, _)| firing.get());
        takes
    }

    /// The firing reserved or between tries that took the token `token`
    /// of `place`, with its transition and whether it is between tries;
    /// `None` for a token no such firing took.
    pub(crate) fn reservation_of(
        &self,
        place: PlaceId,
        token: TokenId,
    ) -> Option<(FiringId, TransitionId, bool)> {
        self.flights
            .iter()
            .filter(|(_, flight)| flight.waits())
            .find(|(_, flight)| {
                flight
                    .took
                    .iter()
                    .any(|(id, known)| *id == token && known.place == place)
            })
            .map(|(firing, flight)| (*firing, flight.transition, flight.between_tries))
    }

    /// What is known of a token a firing reserved or between tries took
    /// from `place`.
    fn reserved_record(&self, place: PlaceId, token: TokenId) -> Option<&RemoteToken> {
        self.flights
            .values()
            .filter(|flight| flight.waits())
            .flat_map(|flight| &flight.took)
            .find(|(id, known)| *id == token && known.place == place)
            .map(|(_, known)| known)
    }

    /// Every firing in flight by its id, in the order of the ids, the order
    /// of their launches, with its transition and when it was launched:
    /// as the state's `in_flight` and the `launched` notifications since
    /// told them.
    pub(crate) fn firings_in_flight(&self) -> Vec<(FiringId, TransitionId, Option<LaunchTime>)> {
        let mut firings: Vec<(FiringId, TransitionId, Option<LaunchTime>)> = self
            .flights
            .iter()
            .filter(|(_, flight)| !flight.waits())
            .map(|(firing, flight)| (*firing, flight.transition, flight.launched_at))
            .collect();
        firings.sort_by_key(|(firing, _, _)| firing.get());
        firings
    }

    /// The known tokens of a place, oldest first.
    pub(crate) fn tokens_of(&self, place: PlaceId) -> Vec<TokenId> {
        self.place(place)
            .map(|record| record.tokens.iter().copied().collect())
            .unwrap_or_default()
    }

    /// A known token's label, if it is in `place`, or drawn there while
    /// a firing reserved holds it.
    pub(crate) fn label(&self, place: PlaceId, token: TokenId) -> Option<String> {
        self.record_of(place, token)
            .or_else(|| self.reserved_record(place, token))
            .map(|known| known.label.clone())
    }

    /// A known token's fill as the wire spells it, if it is in `place`,
    /// or drawn there while a firing reserved holds it, and its last
    /// listing gave one.
    pub(crate) fn fill(&self, place: PlaceId, token: TokenId) -> Option<&str> {
        self.record_of(place, token)
            .or_else(|| self.reserved_record(place, token))
            .and_then(|known| known.fill.as_deref())
    }

    /// Takes every place's count, and under a projection how many match,
    /// and the net's abandoned functions, from a state read at this
    /// mirror's stamp with no tokens listed (`get_state {token_limit:
    /// 0}`): what keeps the counts true under a projection when a
    /// notification could not (DESIGN §3.6). Returns whether anything
    /// moved.
    pub(crate) fn reconcile(&mut self, state: &State) -> bool {
        let abandoned = self.abandoned_of(&state.abandoned);
        let threads = Some(thread_limit_of(&state.threads));
        let mut moved = abandoned != self.abandoned || threads != self.threads;
        self.threads = threads;
        self.abandoned = abandoned;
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
                let had = subnet.count;
                if inside.marking_stamp >= subnet.marking_stamp {
                    subnet.marking_stamp = inside.marking_stamp;
                    subnet.count = inside.count;
                }
                moved |= subnet.count != had;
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
    /// `consumed` than its input arcs that take take, each its count (any
    /// number, for a reset arc, which takes every token, zero or more), or
    /// fewer `produced` than its output arcs.
    fn short_of_arcs(
        &self,
        transition: TransitionId,
        consumed: Option<usize>,
        produced: Option<usize>,
    ) -> bool {
        let mut takes: usize = 0;
        let mut outputs: usize = 0;
        let mut takes_all = false;
        for arc in &self.arcs {
            match *arc {
                ArcSummary::Input {
                    transition: t,
                    does: InputDoes::Take,
                    count,
                    ..
                } if t == transition => match count.weight() {
                    Some(count) => takes = takes.saturating_add(count as usize),
                    None => takes_all = true,
                },
                ArcSummary::Output { transition: t, .. } if t == transition => outputs += 1,
                _ => {}
            }
        }
        consumed.is_some_and(|consumed| takes_all || consumed < takes)
            || produced.is_some_and(|produced| produced < outputs)
    }

    /// Whether a token is among those a firing in flight took.
    fn is_airborne(&self, token: TokenId) -> bool {
        self.flights
            .values()
            .any(|flight| flight.took.iter().any(|(t, _)| *t == token))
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

    /// Whether some place declares `key` a number with a fraction
    /// ([`KeyKind::Float`], `"real"` on the wire).
    pub(crate) fn is_fraction_key(&self, key: &str) -> bool {
        self.places.iter().any(|record| {
            record
                .keys
                .iter()
                .any(|declared| declared.name == key && declared.kind == KeyKind::Float)
        })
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
            keys: record.keys.clone(),
            kind: record.kind,
            port: record.port,
            group: record.group.clone(),
            capacity: record.capacity,
            minimum: record.minimum,
            holding: record.capacity.map(|_| record.holding),
        })
    }

    /// Every transition as a summary, in topology order.
    pub(crate) fn transition_summaries(&self) -> Vec<TransitionSummary> {
        (0..self.transitions.len())
            .filter_map(|i| u32::try_from(i).ok())
            .filter_map(|i| self.transition_summary(TransitionId::new(i)))
            .collect()
    }

    /// One transition as a summary: its inputs and its outputs in the
    /// order the topology lists its arcs, which is declaration order. A
    /// remote net says `params` only in its `detail`, which is shown as
    /// rows.
    pub(crate) fn transition_summary(&self, id: TransitionId) -> Option<TransitionSummary> {
        let record = self.transition(id)?;
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        for arc in &self.arcs {
            if arc.transition() != id {
                continue;
            }
            match (arc.input(), arc) {
                (Some(input), _) => inputs.push((arc.place(), input)),
                (None, ArcSummary::Output { place, .. }) => outputs.push(*place),
                (None, ArcSummary::Input { .. }) => {}
            }
        }
        Some(TransitionSummary {
            id,
            name: record.name.clone(),
            switched_on: record.switched_on,
            in_flight: record.in_flight,
            inputs,
            outputs,
            params: None,
            detail: record.detail.clone(),
            group: record.group.clone(),
            guard: record.guard.clone(),
            binding_function: record.binding_function.clone(),
            placement_function: record.placement_function.clone(),
            runs: record.runs,
            waits_for_launch: record.waits_for_launch,
            real_time_limit: record.real_time_limit,
            auto_concurrency: record.auto_concurrency,
            per_thread: record.per_thread,
            priority: record.declared_priority.clone(),
            enabling_degree: record.enabling_degree,
            waiting_for_free_token: record.waiting_for_free_token,
            reads_external_state: record.reads_external_state.clone(),
            timing: record.timing.clone(),
            net_time_deadline: record.net_time_deadline.clone(),
            tries: record.tries,
            wait_between_tries: record.wait_between_tries.clone(),
            switched_off_when_failed: record.switched_off_when_failed,
            batch: record.batch,
            held_back: record.held_back.clone(),
        })
    }
}

/// An instant as the wire writes it, read: `None` for none, and for one
/// that does not read, with a warning.
fn instant(told: Option<&str>) -> Option<LaunchTime> {
    let told = told?;
    let read = crate::clock::parse(told);
    if read.is_none() {
        warned!("ignored an instant that does not read: {told:?}");
    }
    read
}

/// A state's clock in the viewer's terms, told at `now`, the viewer's own
/// time: `None`, with a warning, for one whose reading does not read, or a
/// simulated one with no rate it can have.
pub(crate) fn net_clock(told: &wire::Clock, now: std::time::SystemTime) -> Option<NetClock> {
    let rate = match told.kind {
        wire::ClockKind::Real => None,
        wire::ClockKind::Simulated => {
            match told.rate.filter(|rate| rate.is_finite() && *rate >= 0.0) {
                Some(rate) => Some(rate),
                None => {
                    warned!(
                        "ignored a simulated clock with no rate it can have: {:?}",
                        told.rate
                    );
                    return None;
                }
            }
        }
    };
    Some(NetClock {
        rate,
        told: instant(Some(&told.now))?,
        at: now,
        next_due: instant(told.next_due.as_deref()),
    })
}

/// The thread limit a state or an `enabled` told, in the viewer's terms: a
/// `per_thread` too large for the viewer is kept at the largest it holds.
fn thread_limit_of(told: &wire::ThreadLimit) -> ThreadLimit {
    ThreadLimit::new(
        told.limit,
        told.in_use
            .iter()
            .map(|&(per_thread, calls)| (u32::try_from(per_thread).unwrap_or(u32::MAX), calls))
            .collect(),
    )
    .with_refused(told.refused)
}

/// A transition's `auto_concurrency` or `per_thread`, `field`, as a whole
/// number, or `None`, with a warning, for one that is not at least 1 or
/// does not fit.
fn at_least_one(transition: &str, field: &str, number: u64) -> Option<u32> {
    let read = u32::try_from(number).ok().filter(|&number| number >= 1);
    if read.is_none() {
        warned!(
            "transition {transition:?} has a {field} of {number}, read as not said: \
             it is from 1 to {}",
            u32::MAX
        );
    }
    read
}

/// How a transition's function runs, from its `runs` (§5.1), or `None`,
/// with a warning, for a word the protocol does not name.
fn runs(transition: &str, runs: &str) -> Option<Runs> {
    let read = match runs {
        "thread" => Some(Runs::Thread),
        "inline" => Some(Runs::Inline),
        "async" => Some(Runs::Async),
        _ => None,
    };
    if read.is_none() {
        warned!(
            "transition {transition:?} runs {runs:?}, read as not said: it is \"thread\", \
             \"inline\" or \"async\""
        );
    }
    read
}

/// A transition's `real_time_limit` in seconds as a duration, or `None`,
/// with a warning, for one that is no limit: not above zero, or not finite.
fn real_time_limit(transition: &str, seconds: f64) -> Option<Duration> {
    let limit = (seconds > 0.0)
        .then(|| Duration::try_from_secs_f64(seconds).ok())
        .flatten();
    if limit.is_none() {
        warned!("transition {transition:?} has a real_time_limit of {seconds}, which is no limit");
    }
    limit
}

/// A wire guard as every source describes one: `same_key` and `all_of` as
/// they are, a designer's guard by its name.
fn guard_summary(guard: &wire::Guard) -> GuardSummary {
    match guard {
        wire::Guard::SameKey { arcs } => GuardSummary::SameKey { arcs: arcs.clone() },
        wire::Guard::AllOf { guards } => GuardSummary::AllOf {
            guards: guards.iter().map(guard_summary).collect(),
        },
        wire::Guard::Function { name } => GuardSummary::Function { name: name.clone() },
    }
}

/// A token a firing took, by its place and the input arc that took it.
fn by_arc(token: &InputToken) -> PlacedToken {
    PlacedToken {
        arc: token.arc,
        place: token.place,
        id: token.id,
    }
}

/// The tokens of a `launched` the firing took, not those it read, and
/// their wire ids.
fn taken_by(tokens: &[(InputToken, String)]) -> (Vec<(PlaceId, TokenId)>, Vec<String>) {
    tokens
        .iter()
        .filter(|(token, _)| token.does == Does::Take)
        .map(|(token, id)| ((token.place, token.id), id.clone()))
        .unzip()
}

/// Tokens placed, each with the arc at the same position of `arcs`.
fn placed(arcs: &[usize], tokens: &[(PlaceId, TokenId)]) -> Vec<PlacedToken> {
    arcs.iter()
        .zip(tokens)
        .map(|(&arc, &(place, id))| PlacedToken { arc, place, id })
        .collect()
}

/// A transition's `reads_external_state` as the library declares it: an
/// interval that is no duration is not said.
fn external_state(told: wire::ExternalState) -> ExternalState {
    let mut external = ExternalState::new();
    if let Some(what) = told.what {
        external = external.what(what);
    }
    if let Some(every) = told
        .recheck_every
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
    {
        external = external.recheck_every(every);
    }
    external
}

/// What outranks a transition, as the wire names it, in the viewer's terms.
fn outranker(told: &wire::OutrankedBy) -> Outranker {
    Outranker {
        name: told.transition.clone(),
        priority: told.priority,
        firing: told.firing.map(FiringId::new),
    }
}

/// A failure's `kind` as the core's: `"transition_function"` is the
/// transition function's failing, `"placement_function"` the placement
/// function's, `"net_function"` that of a function the net is given (a
/// deadline at the launch, a wait between tries), `"token_copy"` a copy of
/// a token that failed as a Python net's later try launched,
/// `"parameter_copy"` a copy of a Rust net's parameter that failed as a
/// later try launched, `"result"` a result that could not be placed,
/// `"timed_out"` a firing past its real-time limit, `"deadline_passed"` one
/// that had not landed when the net's clock read its net-time deadline,
/// `"cancelled"` a firing cancelled or dropped. Any other word, an older
/// runner's `"body"` and those this version does not know, reads as the
/// transition function's failing.
pub(crate) fn failure_kind(kind: &str) -> FailureKind {
    match kind {
        "transition_function" => FailureKind::TransitionFunction,
        "placement_function" => FailureKind::PlacementFunction,
        "net_function" => FailureKind::NetFunction,
        "token_copy" => FailureKind::TokenCopy,
        "parameter_copy" => FailureKind::ParameterCopy,
        "result" => FailureKind::Unplaced,
        "timed_out" => FailureKind::TimedOut,
        "deadline_passed" => FailureKind::DeadlinePassed,
        "cancelled" => FailureKind::Cancelled,
        _ => FailureKind::TransitionFunction,
    }
}

/// A produced token, resolved.
#[derive(Debug)]
struct Arrival {
    /// The output arc it went by, by its index.
    arc: usize,
    place: PlaceId,
    token: TokenId,
    label: String,
    fill: Option<String>,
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
    use crate::remote::testing::{no_progress, place, transition, transition_with};
    use crate::view::InputArc;
    use petritype::ArcKey;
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

    /// An earlier Rust runner's `detail` carried `detachable`: its topology
    /// still builds a mirror, and the key is a row like any other.
    #[test]
    fn an_earlier_rust_runners_detachable_detail_still_reads() {
        let mirror = mirror_of(
            "n",
            0,
            json!({
                "places": [place("A")],
                "tie_break": "first_declared",
                "transitions": [transition_with("T", json!({"detail": {"params": ["u32"], "detachable": true}}))],
                "arcs": [{"name": "a", "place": "A", "transition": "T", "direction": "in",
                          "does": "take"}],
            }),
            json!({}),
        );
        let summary = mirror
            .transition_summary(TransitionId::new(0))
            .expect("T is read");
        assert_eq!(summary.name, "T");
        assert_eq!(summary.params, None);
        let mut detail = summary.detail;
        detail.sort();
        assert_eq!(
            detail,
            [
                ("detachable".to_string(), "true".to_string()),
                ("params".to_string(), r#"["u32"]"#.to_string()),
            ]
        );
    }

    /// Two places and a transition between them, `1` and `2` in `A`, at
    /// `stamp`.
    fn mirror_at(stamp: u64) -> Mirror {
        let state: State = wire::decode(
            "get_state",
            json!({
                "protocol_version": 4, "runtime": "python", "net": "n", "generation": 1,
                "marking_stamp": stamp, "running": false, "running_stamp": 0,
                "topology": {
                    "places": [place("A"), place("B")],
                    "tie_break": "first_declared",
                    "transitions": [transition("T")],
                    "arcs": [{"name": "a", "place": "A", "transition": "T", "direction": "in",
                              "does": "take"},
                              {"name": "b", "place": "B", "transition": "T", "direction": "out", "count": 1}],
                },
                "transitions": {},
                "marking": {"places": {"A": {"count": 2, "tokens": [
                    {"id": "1", "label": "one"}, {"id": "2", "label": "two"}]}}},
                "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
            }),
        )
        .expect("the state reads");
        Mirror::from_state(state).expect("the mirror builds")
    }

    /// The state of `net` with `topology` and `marking`, at `stamp`.
    fn state_of(net: &str, stamp: u64, topology: Value, marking: Value) -> Value {
        json!({
            "protocol_version": 4, "runtime": "rust", "net": net, "generation": 1,
            "marking_stamp": stamp, "running": false, "running_stamp": 0,
            "topology": topology, "transitions": {}, "marking": {"places": marking},
            "progress": no_progress(), "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    /// A mirror of `net` with `topology` and `marking`, at `stamp`.
    fn mirror_of(net: &str, stamp: u64, topology: Value, marking: Value) -> Mirror {
        let state: State = wire::decode("get_state", state_of(net, stamp, topology, marking))
            .expect("the state reads");
        Mirror::from_state(state).expect("the mirror builds")
    }

    /// An input arc of the wire as the mirror reads it, `name` from the
    /// `place`th place to the `transition`th transition, doing `does` with
    /// `count` tokens, with `filter` and reaching no places.
    fn input(
        name: &str,
        (place, transition): (u32, u32),
        does: InputDoes,
        count: Count,
        filter: Option<Filter>,
    ) -> ArcSummary {
        ArcSummary::Input {
            name: name.to_string(),
            place: PlaceId::new(place),
            transition: TransitionId::new(transition),
            does,
            count,
            filter: filter.as_ref().map(FilterSummary::of),
            reaches: Vec::new(),
            cancels_reserved: false,
            chosen: false,
        }
    }

    /// The wire's input arcs are read as they declare (protocol §5.1;
    /// transcripts `07_shop.json`, the shop's survey,
    /// `08_traffic_light.json`, the traffic light's reset arc beside a
    /// read, and `22_inhibitor_arcs_and_weights.json`, the kitchen's
    /// weights, leasts and inhibitor arcs): what each does, its count or
    /// its least, and its filter, on every arc that has one, a reset,
    /// survey or inhibitor arc's too. An arc that does what this version
    /// does not know, an older runner's `"snapshot"` among them, keeps that
    /// as unknown, never a take, with its count and its filter.
    #[test]
    fn the_wires_input_arcs_are_read_as_they_declare() {
        use InputDoes::{Inhibit, Read, Take, Unknown};
        let all = |at_least| Count::All { at_least };
        // The shop's survey, and the same arc as an older runner sent it.
        for (does, read) in [("read", Read), ("snapshot", Unknown)] {
            let shop = mirror_of(
                "shop",
                0,
                json!({
                    "places": [place("Orders"), place("Promotions")],
                    "tie_break": "first_declared",
                    "transitions": [transition("Price Order")],
                    "arcs": [
                        {"name": "order", "place": "Orders", "transition": "Price Order",
                         "direction": "in", "does": "take"},
                        {"name": "promotions", "place": "Promotions",
                         "transition": "Price Order", "direction": "in", "does": does,
                         "list_of": "all", "at_least": 0},
                    ],
                }),
                json!({}),
            );
            assert_eq!(
                shop.arcs,
                [
                    input("order", (0, 0), Take, Count::One, None),
                    input("promotions", (1, 0), read, all(0), None)
                ],
                "{does}"
            );
        }
        // `Go`'s reset arc with a filter beside its read, and `Change`'s
        // take of `Light` sent as doing what this version does not know.
        let lorries = Filter::equal("kind", "lorry");
        let light = mirror_of(
            "traffic-light",
            0,
            json!({
                "places": [place("Light"), place("Waiting")],
                "tie_break": "first_declared",
                "transitions": [transition("Go"), transition("Change")],
                "arcs": [
                    {"name": "cars", "place": "Waiting", "transition": "Go", "direction": "in",
                     "does": "take", "list_of": "all", "at_least": 0,
                     "filter": {"function": "equal", "key": "kind", "value": "lorry"}},
                    {"name": "light", "place": "Light", "transition": "Go", "direction": "in",
                     "does": "read"},
                    {"name": "light", "place": "Light", "transition": "Change", "direction": "in",
                     "does": "consume", "list_of": "all", "at_least": 1,
                     "filter": {"function": "equal", "key": "kind", "value": "red"}},
                ],
            }),
            json!({}),
        );
        assert_eq!(
            light.arcs,
            [
                input("cars", (1, 0), Take, all(0), Some(lorries)),
                input("light", (0, 0), Read, Count::One, None),
                input(
                    "light",
                    (0, 1),
                    Unknown,
                    all(1),
                    Some(Filter::equal("kind", "red"))
                ),
            ]
        );
        // The kitchen's (protocol §11): a weight, a read of two, leasts of
        // 2 and 1 with and without a filter, and two inhibitor arcs, the
        // second of count 2 with a filter.
        let kitchen = mirror_of(
            "kitchen",
            0,
            json!({
                "places": [place("Eggs"), place("Recipes"), place("Crates"),
                           place("Staff"), place("Closed"),
                           {"name": "Orders", "type_name": null, "serializable": false, "keys": [{"name": "priority", "kind": "string"}]}],
                "tie_break": "first_declared",
                "transitions": [transition("Cook"), transition("Serve Routine")],
                "arcs": [
                    {"name": "eggs", "place": "Eggs", "transition": "Cook", "direction": "in",
                     "does": "take", "list_of": 3},
                    {"name": "recipes", "place": "Recipes", "transition": "Cook",
                     "direction": "in", "does": "read", "list_of": 2},
                    {"name": "crates", "place": "Crates", "transition": "Cook",
                     "direction": "in", "does": "take", "list_of": "all", "at_least": 2},
                    {"name": "staff", "place": "Staff", "transition": "Cook",
                     "direction": "in", "does": "read", "list_of": "all", "at_least": 1,
                     "filter": {"function": "equal", "key": "priority", "value": "urgent"}},
                    {"name": "closed", "place": "Closed", "transition": "Cook",
                     "direction": "in", "does": "inhibit", "count": 1},
                    {"name": "order", "place": "Orders", "transition": "Serve Routine",
                     "direction": "in", "does": "take",
                     "filter": {"function": "equal", "key": "priority", "value": "routine"}},
                    {"name": "urgent", "place": "Orders", "transition": "Serve Routine",
                     "direction": "in", "does": "inhibit", "count": 2,
                     "filter": {"function": "equal", "key": "priority", "value": "urgent"}},
                ],
            }),
            json!({}),
        );
        let priority = |value: &str| Some(Filter::equal("priority", value));
        assert_eq!(
            kitchen.arcs,
            [
                input("eggs", (0, 0), Take, Count::Number(3), None),
                input("recipes", (1, 0), Read, Count::Number(2), None),
                input("crates", (2, 0), Take, all(2), None),
                input("staff", (3, 0), Read, all(1), priority("urgent")),
                input("closed", (4, 0), Inhibit, Count::Number(1), None),
                input("order", (5, 1), Take, Count::One, priority("routine")),
                input(
                    "urgent",
                    (5, 1),
                    Inhibit,
                    Count::Number(2),
                    priority("urgent")
                ),
            ]
        );
        // And the transition's summary lists them so, what each declares.
        let cook = kitchen
            .transition_summary(TransitionId::new(0))
            .expect("Cook");
        let declared: Vec<InputArc> = cook.inputs.iter().map(|(_, arc)| *arc).collect();
        assert_eq!(
            declared,
            [
                InputArc::new(Take, Count::Number(3)),
                InputArc::new(Read, Count::Number(2)),
                InputArc::new(Take, all(2)),
                InputArc::new(Read, all(1)).with_filter(),
                InputArc::new(Inhibit, Count::Number(1)),
            ]
        );
    }

    /// Protocol §5.1 writes `does` on every input arc, `count` on every
    /// inhibitor arc, and `at_least` with every list of all: an arc that
    /// leaves one out refuses the state, naming it, as both runners refuse
    /// it. An arc that takes or reads with no `list_of` takes or reads one
    /// token. Given, an arc that does what this version does not know is
    /// unknown, never a take, its count and filter kept.
    #[test]
    fn an_input_arc_that_leaves_out_what_it_does_or_how_many_is_refused() {
        let arcs = json!([
            {"name": "plain", "place": "A", "transition": "T", "direction": "in",
             "does": "mutate", "count": 1,
             "filter": {"function": "equal", "key": "k", "value": 1}},
            {"name": "one", "place": "B", "transition": "T", "direction": "in",
             "does": "read"},
            {"name": "every", "place": "A", "transition": "T", "direction": "in",
             "does": "take", "list_of": "all", "at_least": 0},
            {"name": "held", "place": "B", "transition": "T", "direction": "in",
             "does": "inhibit", "count": 2},
        ]);
        let topology = |arcs: Value| {
            json!({"places": [place("A"), place("B")], "transitions": [transition("T")],
                   "arcs": arcs, "tie_break": "first_declared"})
        };
        for (arc, field) in [(0, "does"), (2, "at_least"), (3, "count")] {
            let mut bare = arcs.clone();
            bare[arc].as_object_mut().unwrap().remove(field);
            let refused =
                wire::decode::<State>("get_state", state_of("n", 0, topology(bare), json!({})))
                    .expect_err("refused");
            assert!(refused.contains(&format!("`{field}`")), "{refused}");
        }
        let mirror = mirror_of("n", 0, topology(arcs), json!({}));
        assert_eq!(
            mirror.arcs,
            [
                input(
                    "plain",
                    (0, 0),
                    InputDoes::Unknown,
                    Count::Number(1),
                    Some(Filter::equal("k", 1i64))
                ),
                input("one", (1, 0), InputDoes::Read, Count::One, None),
                input(
                    "every",
                    (0, 0),
                    InputDoes::Take,
                    Count::All { at_least: 0 },
                    None
                ),
                input("held", (1, 0), InputDoes::Inhibit, Count::Number(2), None),
            ]
        );
    }

    /// A designer's filter and a filter over all, which the wire knows by
    /// their names alone (protocol §13.2, the conformance net `depot`), are
    /// kept by their names, beside the standard filters and the key that
    /// may be absent they are asked of; the arcs that carry them are drawn
    /// as filtered, and one with no filter is a plain take.
    #[test]
    fn a_designers_filter_and_a_filter_over_all_are_kept_by_their_names() {
        let mirror = mirror_of(
            "depot",
            0,
            json!({
                "places": [
                    {"name": "Dock", "type_name": null, "serializable": false, "keys": [{"name": "weight", "kind": "real"},
                                              {"name": "zone", "kind": "whole"},
                                              {"name": "courier", "kind": "string",
                                               "optional": true}]},
                    place("Heavy"), place("Crane"), place("Held"), place("Claimed"),
                ],
                "tie_break": "first_declared",
                "transitions": [transition("weigh_light"), transition("lift"), transition("claim"),
                                transition("roam")],
                "arcs": [
                    {"name": "parcel", "place": "Dock", "transition": "weigh_light",
                     "direction": "in", "does": "take",
                     "filter": {"function": "all_of", "filters": [
                         {"function": "at_most", "key": "weight", "parameter": "limit"},
                         {"function": "present", "key": "courier"}]}},
                    {"name": "parcels", "place": "Heavy", "transition": "lift", "direction": "in",
                     "does": "take", "list_of": "all", "at_least": 1,
                     "filter": {"function": "two_heaviest", "over": "all"}},
                    {"name": "parcel", "place": "Held", "transition": "claim", "direction": "in",
                     "does": "take", "filter": {"function": "even_zone"}},
                    {"name": "parcel", "place": "Dock", "transition": "roam", "direction": "in",
                     "does": "take"},
                ],
            }),
            json!({}),
        );
        let arc = |place: u32, transition: u32, count, filter| ArcSummary::Input {
            name: if count == Count::One {
                "parcel".into()
            } else {
                "parcels".into()
            },
            place: PlaceId::new(place),
            transition: TransitionId::new(transition),
            does: InputDoes::Take,
            count,
            filter,
            reaches: Vec::new(),
            cancels_reserved: false,
            chosen: false,
        };
        let one = Count::One;
        assert_eq!(
            mirror.arcs,
            [
                arc(
                    0,
                    0,
                    one,
                    Some(FilterSummary::of(&Filter::all_of([
                        Filter::at_most("weight", petritype::Parameter::named("limit")),
                        Filter::present("courier"),
                    ])))
                ),
                arc(
                    1,
                    1,
                    Count::All { at_least: 1 },
                    Some(FilterSummary::OverAll {
                        name: "two_heaviest".into()
                    })
                ),
                arc(
                    3,
                    2,
                    one,
                    Some(FilterSummary::Function {
                        name: "even_zone".into()
                    })
                ),
                arc(0, 3, one, None),
            ]
        );
        let drawn: Vec<Option<InputArc>> = mirror.arcs.iter().map(ArcSummary::input).collect();
        let all = InputArc::new(InputDoes::Take, Count::All { at_least: 1 });
        assert_eq!(
            drawn,
            [
                Some(InputArc::TAKE.with_filter()),
                Some(all.with_filter()),
                Some(InputArc::TAKE.with_filter()),
                Some(InputArc::TAKE)
            ]
        );
        // The place's keys, each with its kind and whether it may be
        // absent.
        let dock = mirror.place_summary(PlaceId::new(0)).expect("the dock");
        assert_eq!(
            dock.keys,
            [
                KeySummary::new("weight", KeyKind::Float, false),
                KeySummary::new("zone", KeyKind::Int, false),
                KeySummary::new("courier", KeyKind::Str, true),
            ]
        );
        assert!(mirror.is_fraction_key("weight") && !mirror.is_fraction_key("zone"));
    }

    /// The wire's read arcs (protocol §5.1, the conformance net
    /// `roll-call`), of one token, of one with a filter, and of every
    /// token, are read as they declare. The one with a filter keeps it,
    /// `all_of` and all, and so does the read of every token. An arc that
    /// does what this version does not know is kept as unknown, and the
    /// arcs around it read.
    #[test]
    fn read_arcs_are_read_as_they_declare() {
        let mirror = mirror_of(
            "roll-call",
            0,
            json!({
                "places": [{"name": "Barracks", "type_name": null, "serializable": false, "nested": true, "stepping": "inner_first",
                            "keys": [{"name": "leader", "kind": "string"}]},
                           place("Calls"), place("Checks"),
                           {"name": "Inspections", "type_name": null, "serializable": false,
                            "keys": [{"name": "leader", "kind": "string"}]}, place("Roll")],
                "tie_break": "first_declared",
                "transitions": [transition("Call the Roll"), transition("Check the Front"),
                                transition("Inspect"), transition("Muster")],
                "arcs": [
                    {"name": "caller", "place": "Calls", "transition": "Call the Roll",
                     "direction": "in", "does": "take"},
                    {"name": "squads", "place": "Barracks", "transition": "Call the Roll",
                     "direction": "in", "does": "read", "list_of": "all", "at_least": 0,
                     "filter": {"function": "equal", "key": "leader", "value": "Ada"}},
                    {"name": "entry", "place": "Roll", "transition": "Call the Roll",
                     "direction": "out", "count": 1},
                    {"name": "checker", "place": "Checks", "transition": "Check the Front",
                     "direction": "in", "does": "take"},
                    {"name": "squad", "place": "Barracks", "transition": "Check the Front",
                     "direction": "in", "does": "read"},
                    {"name": "inspection", "place": "Inspections", "transition": "Inspect",
                     "direction": "in", "does": "take"},
                    {"name": "squad", "place": "Barracks", "transition": "Inspect",
                     "direction": "in", "does": "read",
                     "filter": {"function": "all_of", "filters": [
                         {"function": "present", "key": "leader"},
                         {"function": "one_of", "key": "leader", "values": ["Ada", "Cy"]}]}},
                    {"name": "squads", "place": "Barracks", "transition": "Muster",
                     "direction": "in", "does": "read_some", "count": 1},
                    {"name": "entry", "place": "Roll", "transition": "Muster", "direction": "out", "count": 1},
                ],
            }),
            json!({}),
        );
        let (barracks, roll) = (PlaceId::new(0), PlaceId::new(4));
        let leaders = Filter::all_of([
            Filter::present("leader"),
            Filter::one_of("leader", ["Ada", "Cy"]),
        ]);
        let (take, read) = (InputDoes::Take, InputDoes::Read);
        let one = Count::One;
        assert_eq!(
            mirror.arcs,
            [
                input("caller", (1, 0), take, one, None),
                input(
                    "squads",
                    (0, 0),
                    read,
                    Count::All { at_least: 0 },
                    Some(Filter::equal("leader", "Ada"))
                ),
                ArcSummary::Output {
                    name: "entry".into(),
                    transition: TransitionId::new(0),
                    place: roll,
                    count: OutputCount::ONE,
                    passes_on: None,
                },
                input("checker", (2, 1), take, one, None),
                input("squad", (0, 1), read, one, None),
                input("inspection", (3, 2), take, one, None),
                input("squad", (0, 2), read, one, Some(leaders.clone())),
                input("squads", (0, 3), InputDoes::Unknown, Count::Number(1), None),
                ArcSummary::Output {
                    name: "entry".into(),
                    transition: TransitionId::new(3),
                    place: roll,
                    count: OutputCount::ONE,
                    passes_on: None,
                },
            ]
        );
        // Written back as the wire has it, for a request that carries it,
        // its places beside the filter.
        let query = Query::new().with_filter(leaders).in_places([barracks]);
        assert_eq!(
            Value::Object(mirror.query_json(&query)),
            json!({"filter": {"function": "all_of", "filters": [
                       {"function": "present", "key": "leader"},
                       {"function": "one_of", "key": "leader", "values": ["Ada", "Cy"]}]},
                   "places": ["Barracks"]})
        );
    }

    /// An output arc is read by its name, its transition and its place, and
    /// a transition's outputs are in the order the topology lists them.
    /// An older runner also sent `slot`, the index of the result an output
    /// arc took: a topology carrying it still reads, and the slot orders
    /// nothing.
    #[test]
    fn output_arcs_are_read_by_name_in_listed_order_and_an_old_slot_is_ignored() {
        let mirror = mirror_of(
            "parcels",
            0,
            json!({
                "places": [place("Staging Area"), place("Dispatched")],
                "tie_break": "first_declared",
                "transitions": [transition("Dispatch Truck")],
                "arcs": [
                    {"name": "parcels", "place": "Staging Area", "transition": "Dispatch Truck",
                     "direction": "in", "does": "take", "list_of": "all", "at_least": 2},
                    {"name": "dispatched", "place": "Dispatched", "transition": "Dispatch Truck",
                     "direction": "out", "count": 1, "slot": 1},
                    {"name": "left", "place": "Staging Area", "transition": "Dispatch Truck",
                     "direction": "out", "count": 1, "slot": 0},
                ],
            }),
            json!({}),
        );
        let (staging, dispatched, truck) = (PlaceId::new(0), PlaceId::new(1), TransitionId::new(0));
        let outputs: Vec<_> = mirror
            .arcs
            .iter()
            .filter(|arc| arc.input().is_none())
            .cloned()
            .collect();
        assert_eq!(
            outputs,
            [
                ArcSummary::Output {
                    name: "dispatched".into(),
                    transition: truck,
                    place: dispatched,
                    count: OutputCount::ONE,
                    passes_on: None,
                },
                ArcSummary::Output {
                    name: "left".into(),
                    transition: truck,
                    place: staging,
                    count: OutputCount::ONE,
                    passes_on: None,
                },
            ]
        );
        assert_eq!(
            mirror.transition_summary(truck).map(|t| t.outputs),
            Some(vec![dispatched, staging])
        );
    }

    /// The places an input arc says its transition function changes in its
    /// tokens' nets (protocol §5.1, the conformance net `trays`) are
    /// carried on the arc beside what it does and its filter, each with
    /// what the function puts there, the arc it passes on and what it
    /// removes there, as the core resolves them. An arc
    /// that names none carries none. `"mutate"` is a word this version does
    /// not know: the arc is kept as unknown, its entries with it, and its
    /// place gets no cells for them, which only an arc that takes gives.
    /// An output arc carries its
    /// count, or its range, and the arc it passes on. An arc that cancels
    /// what is reserved in its tokens' nets says so, and every other arc
    /// cancels nothing.
    #[test]
    fn an_input_arc_carries_the_places_it_reaches_and_an_output_arc_its_count() {
        let mirror = mirror_of(
            "trays",
            0,
            json!({
                "places": [place("Orders"), {"name": "Field", "type_name": null, "serializable": false, "nested": true, "stepping": "inner_first"},
                           place("Reports")],
                "tie_break": "first_declared",
                "transitions": [transition("Hand Over"), transition("Collect"), transition("Check")],
                "arcs": [
                    {"name": "order", "place": "Orders", "transition": "Hand Over",
                     "direction": "in", "does": "take"},
                    {"name": "unit", "place": "Field", "transition": "Hand Over", "direction": "in",
                     "does": "take",
                     "reaches": [{"place": "Orders In", "count": {"as_many_as": "order"},
                                  "passes_on": "order"}]},
                    {"name": "unit", "place": "Field", "transition": "Hand Over",
                     "direction": "out", "count": {"as_many_as": "unit"}, "passes_on": "unit"},
                    {"name": "unit", "place": "Field", "transition": "Collect", "direction": "in",
                     "does": "take",
                     "reaches": [{"place": "Shots Out", "removes_at_least": 1,
                                  "removes_at_most": "any"},
                                 {"place": "Orders In"},
                                 {"place": "Log", "at_least": 0, "at_most": 2,
                                  "removes": 2}],
                     "filter": {"function": "equal", "key": "size", "value": 0},
                     "cancels_reserved": true},
                    {"name": "shots", "place": "Reports", "transition": "Collect",
                     "direction": "out", "at_least": 1, "at_most": "any",
                     "reaches": [{"place": "Shots Out"}]},
                    {"name": "field", "place": "Field", "transition": "Check", "direction": "in",
                     "does": "read"},
                    {"name": "unit", "place": "Field", "transition": "Check", "direction": "in",
                     "does": "mutate", "count": 1,
                     "reaches": [{"place": "Orders In", "count": 2, "removes_at_least": 0,
                                  "removes_at_most": 3}]},
                    {"name": "report", "place": "Reports", "transition": "Check",
                     "direction": "out", "at_least": 0, "at_most": {"as_many_as": "unit"}},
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
        let one = Count::One;
        let range = |at_least: u32, at_most: AtMost| OutputCount::Range { at_least, at_most };
        assert_eq!(
            mirror.arcs,
            [
                ArcSummary::Input {
                    name: "order".into(),
                    place: orders,
                    transition: hand_over,
                    does: InputDoes::Take,
                    count: one,
                    filter: None,
                    reaches: Vec::new(),
                    cancels_reserved: false,
                    chosen: false,
                },
                ArcSummary::Input {
                    name: "unit".into(),
                    place: field,
                    transition: hand_over,
                    does: InputDoes::Take,
                    count: one,
                    filter: None,
                    reaches: vec![ReachSummary::new(
                        "Orders In",
                        Some(OutputCount::AsManyAs("order".into())),
                        Some("order".into()),
                        None,
                    )],
                    cancels_reserved: false,
                    chosen: false,
                },
                ArcSummary::Output {
                    name: "unit".into(),
                    transition: hand_over,
                    place: field,
                    count: OutputCount::AsManyAs("unit".into()),
                    passes_on: Some("unit".into()),
                },
                ArcSummary::Input {
                    name: "unit".into(),
                    place: field,
                    transition: collect,
                    does: InputDoes::Take,
                    count: one,
                    filter: Some(FilterSummary::of(&Filter::equal("size", 0i64))),
                    reaches: vec![
                        ReachSummary::new(
                            "Shots Out",
                            None,
                            None,
                            Some(Removal::Range {
                                at_least: 1,
                                at_most: None,
                            }),
                        ),
                        ReachSummary::new("Orders In", None, None, None),
                        ReachSummary::new(
                            "Log",
                            Some(range(0, AtMost::Number(2))),
                            None,
                            Some(Removal::Exactly(2)),
                        ),
                    ],
                    cancels_reserved: true,
                    chosen: false,
                },
                // An output arc has no reaches: what one sends is dropped.
                ArcSummary::Output {
                    name: "shots".into(),
                    transition: collect,
                    place: reports,
                    count: range(1, AtMost::Any),
                    passes_on: None,
                },
                ArcSummary::Input {
                    name: "field".into(),
                    place: field,
                    transition: check,
                    does: InputDoes::Read,
                    count: one,
                    filter: None,
                    reaches: Vec::new(),
                    cancels_reserved: false,
                    chosen: false,
                },
                ArcSummary::Input {
                    name: "unit".into(),
                    place: field,
                    transition: check,
                    does: InputDoes::Unknown,
                    count: Count::Number(1),
                    filter: None,
                    reaches: vec![ReachSummary::new(
                        "Orders In",
                        Some(OutputCount::Exactly(2)),
                        None,
                        Some(Removal::Range {
                            at_least: 0,
                            at_most: Some(3),
                        }),
                    )],
                    cancels_reserved: false,
                    chosen: false,
                },
                ArcSummary::Output {
                    name: "report".into(),
                    transition: check,
                    place: reports,
                    count: range(0, AtMost::AsManyAs("unit".into())),
                    passes_on: None,
                },
            ]
        );
        // Each input arc's entries as read, and as the layout is given them
        // to lay out its place's cells: the two takes' alone, a reach being
        // allowed on no other arc (DESIGN §3.16), though the inspector
        // still names the unknown arc's.
        let entries = |arc: &ArcSummary| match arc {
            ArcSummary::Input { reaches, .. } => Some(reaches.len()),
            ArcSummary::Output { .. } => None,
        };
        let laid_out = |arc: &ArcSummary| match arc.layout_arc() {
            petritype::ArcInfo::Input { reaches, .. } => Some(reaches.len()),
            _ => None,
        };
        let read: Vec<usize> = mirror.arcs.iter().filter_map(entries).collect();
        assert_eq!(read, [0, 1, 3, 0, 1]);
        let given: Vec<usize> = mirror.arcs.iter().filter_map(laid_out).collect();
        assert_eq!(given, [0, 1, 3, 0, 0]);
    }

    /// A transition's guard is read as the wire writes it (protocol §5.1,
    /// §13.5, the conformance net `couriers`): `same_key` with its arcs in
    /// the order written, `all_of`, and a designer's guard by its name; a
    /// transition with none, or with a `guard` of `null`, has none.
    #[test]
    fn a_transitions_guard_is_read_as_the_wire_writes_it() {
        let mirror = mirror_of(
            "couriers",
            0,
            json!({
                "places": [{"name": "Couriers", "type_name": null, "serializable": false, "keys": [{"name": "name", "kind": "string"}]},
                           {"name": "Orders", "type_name": null, "serializable": false, "keys": [{"name": "courier", "kind": "string"}]},
                           {"name": "Calls", "type_name": null, "serializable": false, "keys": [{"name": "courier", "kind": "string"}]}],
                "tie_break": "first_declared",
                "transitions": [
                    transition_with("Load", json!({"guard": {"function": "same_key", "arcs": [
                        {"arc": "order", "key": "courier"}, {"arc": "courier", "key": "name"}]}})),
                    transition_with("Dispatch", json!({"guard": {"function": "all_of", "guards": [
                        {"function": "same_key", "arcs": [
                            {"arc": "call", "key": "courier"},
                            {"arc": "courier", "key": "name"}]},
                        {"function": "all_of", "guards": [{"function": "has_parcels"}]}]}})),
                    transition_with("Rest", json!({"guard": null})),
                    transition("Wait"),
                ],
                "arcs": [],
            }),
            json!({}),
        );
        let side = |arc: &str, key: &str| ArcKey {
            arc: arc.into(),
            key: key.into(),
        };
        let named_by = |arc: &str| GuardSummary::SameKey {
            arcs: [side(arc, "courier"), side("courier", "name")],
        };
        let guards: Vec<Option<GuardSummary>> = mirror
            .transition_summaries()
            .into_iter()
            .map(|transition| transition.guard)
            .collect();
        assert_eq!(
            guards,
            [
                Some(named_by("order")),
                Some(GuardSummary::AllOf {
                    guards: vec![
                        named_by("call"),
                        GuardSummary::AllOf {
                            guards: vec![GuardSummary::Function {
                                name: "has_parcels".into(),
                            }],
                        },
                    ],
                }),
                None,
                None,
            ]
        );
    }

    /// A transition's placement function is read by its name, as the wire
    /// writes it (protocol §5.1, the kitchen's `Line Up`); a transition
    /// with none, or with a `placement_function` of `null`, has none.
    #[test]
    fn a_transitions_placement_function_is_read_by_its_name() {
        let mirror = mirror_of(
            "kitchen",
            0,
            json!({
                "places": [],
                "tie_break": "first_declared",
                "transitions": [
                    transition("Cook"),
                    transition_with("Line Up", json!({"placement_function": {"function": "soup_salad_soup"}})),
                    transition_with("Rest", json!({"placement_function": null})),
                ],
                "arcs": [],
            }),
            json!({}),
        );
        let placements: Vec<(String, Option<String>)> = mirror
            .transition_summaries()
            .into_iter()
            .map(|transition| (transition.name, transition.placement_function))
            .collect();
        assert_eq!(
            placements,
            [
                ("Cook".to_string(), None),
                ("Line Up".to_string(), Some("soup_salad_soup".to_string())),
                ("Rest".to_string(), None),
            ]
        );
    }

    /// A query in the protocol's shape (§13.3): every standard filter with
    /// `"function"`, a fixed value or a parameter by name, a designer's
    /// filter by its name, and the places and the prefix beside the filter,
    /// each only when the query has it; a query with none of them is empty.
    #[test]
    fn a_query_is_written_with_its_places_and_prefix_beside_its_filter() {
        let mirror = traffic_light_at(0, json!({}));
        assert_eq!(mirror.query_json(&Query::new()), serde_json::Map::new());
        let query = Query::new()
            .with_filter(Filter::all_of([
                Filter::greater_than("weight", 20.0),
                Filter::at_most("weight", petritype::Parameter::named("limit")),
                Filter::not_equal("zone", 7),
                Filter::one_of("zone", [7, 9]),
                Filter::absent("courier"),
                Filter::present("class"),
                Filter::equal("flying", true),
                Filter::function("even_zone", |_: &u32| true),
            ]))
            .in_places([PlaceId::new(1), PlaceId::new(9)])
            .with_prefix("Wa");
        assert_eq!(
            Value::Object(mirror.query_json(&query)),
            json!({
                "filter": {"function": "all_of", "filters": [
                    {"function": "greater_than", "key": "weight", "value": 20.0},
                    {"function": "at_most", "key": "weight", "parameter": "limit"},
                    {"function": "not_equal", "key": "zone", "value": 7},
                    {"function": "one_of", "key": "zone", "values": [7, 9]},
                    {"function": "absent", "key": "courier"},
                    {"function": "present", "key": "class"},
                    {"function": "equal", "key": "flying", "value": true},
                    {"function": "even_zone"}]},
                "places": ["Waiting"],
                "prefix": "Wa",
            }),
            "the place the net does not have is left out"
        );
        assert_eq!(
            Value::Object(mirror.query_json(&Query::new().with_prefix("Li"))),
            json!({"prefix": "Li"})
        );
    }

    /// The traffic light (protocol §11) at `stamp`, every place, arc and
    /// guard, with `marking`: the light one place, `Light`, whose token is
    /// its colour, `Go` draining `Waiting` and reading `Light` while its
    /// guard says yes, `Change` taking the light and writing it back.
    fn traffic_light_at(stamp: u64, marking: Value) -> Mirror {
        mirror_of(
            "traffic-light",
            stamp,
            json!({
                "places": [place("Light"), place("Waiting"), place("Passed")],
                "tie_break": "first_declared",
                "transitions": [transition_with("Go", json!({"guard": {"function": "green_and_waiting"}})),
                                transition("Change")],
                "arcs": [
                    {"name": "cars", "place": "Waiting", "transition": "Go", "direction": "in",
                     "does": "take", "list_of": "all", "at_least": 0},
                    {"name": "light", "place": "Light", "transition": "Go", "direction": "in",
                     "does": "read"},
                    {"name": "passed", "place": "Passed", "transition": "Go", "direction": "out", "count": 1},
                    {"name": "light", "place": "Light", "transition": "Change", "direction": "in",
                     "does": "take"},
                    {"name": "light", "place": "Light", "transition": "Change", "direction": "out", "count": 1},
                ],
            }),
            marking,
        )
    }

    /// The projection's counts (DESIGN §3.6, §3.10), on the traffic light:
    /// under a projection a firing through a reset arc leaves the counts
    /// in doubt however many tokens its launch lists, since it may have
    /// taken hidden cars the list leaves out, and the light it lists as
    /// read stays in place; a firing whose list names its one take does
    /// not; and without a projection nothing is in doubt.
    #[test]
    fn a_drain_leaves_the_projected_counts_in_doubt_and_a_listed_take_does_not() {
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
                "params": {"firing": 1, "transition": "Go",
                           "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "cars", "place": "Waiting", "id": "2", "does": "take"},
                                      {"arc": "light", "place": "Light", "id": "1", "does": "read"}],
                           "marking_stamp": 5, "running": false, "running_stamp": 0},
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
            "params": {"firing": 1, "transition": "Change",
                       "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "light", "place": "Light", "id": "1", "does": "take"}],
                       "marking_stamp": 5, "running": false, "running_stamp": 0},
        }))
        .expect("the notification reads");
        assert_eq!(changing.apply(change), Ok(Applied { queued: 1 }));
        assert!(!changing.doubt, "the light, its one take, listed");
    }

    fn launched(stamp: u64, token: &str) -> Notification {
        serde_json::from_value(json!({
            "method": "launched",
            "params": {"firing": stamp, "transition": "T",
                       "launched_at": "2026-12-08T10:00:00.000Z",
                       "tokens": [{"arc": "a", "place": "A", "id": token, "does": "take"}],
                       "marking_stamp": stamp, "running": true, "running_stamp": 1},
        }))
        .expect("the notification reads")
    }

    /// A mirror of `A -T-> B` whose place `A` holds `count` tokens, of
    /// which the state lists `listed`, in that order.
    fn place_a(listed: &[&str], count: usize) -> Mirror {
        let tokens: Vec<Value> = listed
            .iter()
            .map(|id| json!({"id": id, "label": format!("token {id}")}))
            .collect();
        mirror_of(
            "n",
            0,
            json!({
                "places": [place("A"), place("B")],
                "tie_break": "first_declared",
                "transitions": [transition("T")],
                "arcs": [{"name": "a", "place": "A", "transition": "T", "direction": "in",
                          "does": "take"},
                         {"name": "b", "place": "B", "transition": "T", "direction": "out", "count": 1}],
            }),
            json!({"A": {"count": count, "tokens": tokens}}),
        )
    }

    /// A state notification of `method` at `stamp` with `params`.
    fn told(method: &str, stamp: u64, mut params: Value) -> Notification {
        params["marking_stamp"] = json!(stamp);
        params["running"] = json!(false);
        params["running_stamp"] = json!(0);
        serde_json::from_value(json!({"method": method, "params": params}))
            .expect("the notification reads")
    }

    fn ids(mirror: &Mirror, place: u32) -> Vec<u64> {
        mirror
            .tokens_of(PlaceId::new(place))
            .into_iter()
            .map(TokenId::get)
            .collect()
    }

    /// `T`'s launch as firing `firing` taking `taken` from `A`.
    fn take(firing: u64, taken: &str) -> Value {
        json!({"firing": firing, "transition": "T", "launched_at": "2026-12-08T10:00:00.000Z",
               "tokens": [{"arc": "a", "place": "A", "id": taken, "does": "take"}]})
    }

    /// `T`'s failure as firing `firing`, putting `taken` back into `A`.
    fn put_back(firing: u64, taken: &str) -> Value {
        json!({"firing": firing, "transition": "T", "kind": "transition_function", "error": "boom",
               "put_back": [{"arc": "a", "place": "A", "id": taken}]})
    }

    /// `T`'s landing as firing `firing`, each of `made` a place and an id.
    fn land(firing: u64, made: &[(&str, &str)]) -> Value {
        let produced: Vec<Value> = made
            .iter()
            .map(|(place, id)| {
                json!({"arc": "b", "place": place, "id": id,
                                      "label": format!("token {id}")})
            })
            .collect();
        json!({"firing": firing, "transition": "T", "produced": produced, "duration_ms": 1.0})
    }

    /// A depot whose `Lift` takes every parcel from `Pile` (capacity 4,
    /// minimum 1) into `Crane` (capacity 2), passing them on, and whose
    /// `Park` takes a car from `Inbox` into the port `Bay` (capacity 3,
    /// minimum 1) of the subnet place `Garage`, which is full: `Park` is
    /// held back by its room. `Pile` holds 1, 2 and 3, `Crane` 4.
    fn depot() -> Mirror {
        let mut state = state_of(
            "depot",
            4,
            json!({
                "places": [{"name": "Pile", "type_name": "Parcel", "serializable": true,
                            "capacity": 4, "minimum": 1},
                           {"name": "Crane", "type_name": "Parcel", "serializable": true,
                            "capacity": 2},
                           place("Inbox"),
                           {"name": "Garage", "type_name": "Garage", "subnet": true,
                            "stepping": "inner_first",
                            "ports": [{"name": "Bay", "type_name": "Car", "serializable": true,
                                       "port": true, "capacity": 3, "minimum": 1}]}],
                "tie_break": "first_declared",
                "transitions": [transition("Lift"), transition("Park")],
                "arcs": [{"name": "parcels", "place": "Pile", "transition": "Lift",
                          "direction": "in", "does": "take", "list_of": "all", "at_least": 0},
                         {"name": "lifted", "place": "Crane", "transition": "Lift",
                          "direction": "out", "at_least": 0,
                          "at_most": {"as_many_as": "parcels"}, "passes_on": "parcels"},
                         {"name": "car", "place": "Inbox", "transition": "Park",
                          "direction": "in", "does": "take"},
                         {"name": "parked", "place": "Garage", "port": "Bay",
                          "transition": "Park", "direction": "out", "count": 1}],
            }),
            json!({
                "Pile": {"count": 3, "out": 0, "coming": 0,
                         "tokens": [{"id": "1", "label": "p1"}, {"id": "2", "label": "p2"},
                                    {"id": "3", "label": "p3"}]},
                "Crane": {"count": 1, "out": 0, "coming": 0,
                          "tokens": [{"id": "4", "label": "p4"}]},
                "Inbox": {"count": 1, "tokens": [{"id": "5", "label": "car"}]},
                "Garage": {"subnet": {"nested_id": "9", "path": [], "marking_stamp": 0, "count": 3},
                           "ports": {"Bay": {"count": 3, "out": 0, "coming": 0,
                                             "tokens": [{"id": "1", "label": "a"},
                                                        {"id": "2", "label": "b"},
                                                        {"id": "3", "label": "c"}]}}},
            }),
        );
        state["transitions"] = json!({
            "Lift": {"switched_on": true, "enabled": true, "reserved": [], "in_flight": [], "between_tries": [],
                     "enabling_degree": 1, "waiting_for_free_token": false, "firable": true,
                     "waiting_for_thread": false,
                     "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}},
            "Park": {"switched_on": true, "enabled": false, "reserved": [], "in_flight": [], "between_tries": [],
                     "enabling_degree": 0, "waiting_for_free_token": false, "firable": false,
                     "waiting_for_thread": false,
                     "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                     "held_back": {"limit": "room", "arc": "parked", "place": "Garage",
                                   "port": "Bay"}},
        });
        Mirror::from_state(wire::decode("get_state", state).expect("the state reads"))
            .expect("the mirror builds")
    }

    const PILE: PlaceId = PlaceId::new(0);
    const CRANE: PlaceId = PlaceId::new(1);
    const BAY: PlaceId = PlaceId::new(4);

    /// What the mirror holds of each place's limits: its capacity, its
    /// minimum and its holding.
    fn limits_of(mirror: &Mirror, place: PlaceId) -> (Option<u32>, u32, Option<HoldingSummary>) {
        let summary = mirror.place_summary(place).expect("a place");
        (summary.capacity, summary.minimum, summary.holding)
    }

    /// A state's places carry their capacity and minimum (protocol §5.1),
    /// a port's under its subnet place too, and a place with a capacity
    /// what it holds against it, `out` and `coming` (§5.3); a place with
    /// none has no holding. A transition's state says why a limit holds it
    /// back (§5.2), its place in the mirror's ids, a port by the place this
    /// net has for it.
    #[test]
    fn a_state_gives_the_places_limits_and_holdings_and_why_a_transition_is_held_back() {
        let mirror = depot();
        assert_eq!(
            limits_of(&mirror, PILE),
            (Some(4), 1, Some(HoldingSummary::new(0, 0)))
        );
        assert_eq!(
            limits_of(&mirror, CRANE),
            (Some(2), 0, Some(HoldingSummary::new(0, 0)))
        );
        assert_eq!(limits_of(&mirror, PlaceId::new(2)), (None, 0, None));
        assert_eq!(
            mirror.place_summary(BAY).map(|bay| (bay.name, bay.kind)),
            Some(("Bay".to_string(), PlaceKind::Port(PlaceId::new(3))))
        );
        assert_eq!(
            limits_of(&mirror, BAY),
            (Some(3), 1, Some(HoldingSummary::new(0, 0)))
        );
        let held_back = |mirror: &Mirror, t: u32| {
            mirror
                .transition_summary(TransitionId::new(t))
                .expect("a transition")
                .held_back
        };
        assert_eq!(held_back(&mirror, 0), None);
        assert_eq!(
            held_back(&mirror, 1),
            Some(HeldBackSummary::new(
                LimitSummary::Room,
                "parked",
                LimitPlace::Own(BAY)
            ))
        );

        // A state that tells a holding and firings that hold room.
        let mut state = state_of(
            "n",
            4,
            json!({"places": [{"name": "Crane", "type_name": "Parcel", "serializable": true,
                               "capacity": 2}],
                   "tie_break": "first_declared", "transitions": [transition("Lift")],
                   "arcs": [{"name": "lifted", "place": "Crane", "transition": "Lift",
                             "direction": "out", "count": 1}]}),
            json!({"Crane": {"count": 0, "out": 0, "coming": 2, "tokens": []}}),
        );
        state["transitions"] = json!({"Lift": {
            "switched_on": true, "enabled": false, "enabling_degree": 0,
            "waiting_for_free_token": false, "firable": false, "waiting_for_thread": false,
            "counts": {"reserved": 2, "launched": 1, "landed": 0, "failed": 0},
            "reserved": [{"firing": 2, "reserved_at": "2026-12-08T10:00:00.000Z", "tokens": [],
                          "room_reserved": [{"place": "Crane", "room": 1}]}],
            "between_tries": [],
            "in_flight": [{"firing": 1, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [],
                           "room_reserved": [{"place": "Crane", "room": 1},
                                             {"place": "Orders In", "nested_id": "17",
                                              "room": 1}],
                           "left_behind": [{"arc": "parcels", "left": 2, "place": "Crane",
                                            "limit": "room"}]}],
        }});
        let mirror = Mirror::from_state(wire::decode("get_state", state).expect("it reads"))
            .expect("the mirror builds");
        assert_eq!(
            limits_of(&mirror, PlaceId::new(0)),
            (Some(2), 0, Some(HoldingSummary::new(0, 2))),
            "the state's holding, which counts its firings"
        );
        let crane = || LimitPlace::Own(PlaceId::new(0));
        assert_eq!(
            mirror.flights[&FiringId::new(1)].limits,
            FiringLimits {
                room_reserved: vec![
                    RoomReservedSummary::new(crane(), 1),
                    RoomReservedSummary::new(
                        LimitPlace::Carried {
                            nested_id: "17".into(),
                            name: "Orders In".into()
                        },
                        1
                    ),
                ],
                left_behind: vec![LeftBehindSummary::new(
                    "parcels",
                    2,
                    crane(),
                    LimitSummary::Room
                )],
            }
        );
        assert_eq!(
            mirror.flights[&FiringId::new(2)].limits.room_reserved,
            [RoomReservedSummary::new(crane(), 1)]
        );
    }

    /// A firing's `launched` gives it the room it reserved and what it left
    /// behind (protocol §7.1), and its places' holdings take them: a token
    /// out of a place with a capacity, room coming in this net's own place,
    /// none for a carried net's. Its landing, or its failure, gives them
    /// back. An `enabled` sets why a transition is held back, or clears it.
    /// A firing that names a place the net does not have is a gap, and
    /// changes nothing.
    #[test]
    fn a_firings_room_and_left_behind_follow_it_and_enabled_says_why_one_is_held_back() {
        let mut mirror = depot();
        let lift = |firing: u64, token: &str| {
            json!({"firing": firing, "transition": "Lift",
                   "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "parcels", "place": "Pile", "id": token, "does": "take"}],
                   "room_reserved": [{"place": "Crane", "room": 1},
                                     {"place": "Orders In", "nested_id": "17", "room": 1}],
                   "left_behind": [{"arc": "parcels", "left": 2, "place": "Crane",
                                    "limit": "room"}]})
        };
        let holdings = |mirror: &Mirror| {
            [PILE, CRANE, BAY].map(|place| limits_of(mirror, place).2.expect("a capacity"))
        };
        let none = HoldingSummary::new(0, 0);

        // Naming a place the net does not have: nothing changes.
        let mut odd = lift(1, "1");
        odd["room_reserved"] = json!([{"place": "Shelf", "room": 1}]);
        assert!(matches!(
            mirror.apply(told("launched", 5, odd)),
            Err(Gap::UnknownName(_))
        ));
        assert_eq!(holdings(&mirror), [none; 3]);
        assert!(mirror.flights.is_empty());

        mirror
            .apply(told("launched", 5, lift(1, "1")))
            .expect("it applies");
        assert_eq!(
            holdings(&mirror),
            [HoldingSummary::new(1, 0), HoldingSummary::new(0, 1), none]
        );
        assert_eq!(
            mirror.flights[&FiringId::new(1)].limits,
            FiringLimits {
                room_reserved: vec![
                    RoomReservedSummary::new(LimitPlace::Own(CRANE), 1),
                    RoomReservedSummary::new(
                        LimitPlace::Carried {
                            nested_id: "17".into(),
                            name: "Orders In".into()
                        },
                        1
                    ),
                ],
                left_behind: vec![LeftBehindSummary::new(
                    "parcels",
                    2,
                    LimitPlace::Own(CRANE),
                    LimitSummary::Room
                )],
            }
        );

        mirror.apply_enabled(
            &serde_json::from_value(json!({
                "Lift": {"enabling_degree": 0, "waiting_for_free_token": false,
                         "firable": false, "waiting_for_thread": false,
                         "held_back": {"limit": "minimum", "arc": "parcels", "place": "Pile"}},
                "Park": {"enabling_degree": 1, "waiting_for_free_token": false,
                         "firable": true, "waiting_for_thread": false},
            }))
            .expect("the entries read"),
            None,
        );
        let held_back = |mirror: &Mirror, t: u32| {
            mirror
                .transition_summary(TransitionId::new(t))
                .expect("a transition")
                .held_back
        };
        assert_eq!(
            held_back(&mirror, 0),
            Some(HeldBackSummary::new(
                LimitSummary::Minimum,
                "parcels",
                LimitPlace::Own(PILE)
            ))
        );
        assert_eq!(held_back(&mirror, 1), None, "cleared");

        mirror
            .apply(told(
                "landed",
                6,
                json!({"firing": 1, "transition": "Lift", "duration_ms": 1.0,
                       "produced": [{"arc": "lifted", "place": "Crane", "id": "1",
                                     "label": "p1"}]}),
            ))
            .expect("it applies");
        assert_eq!(holdings(&mirror), [none; 3], "given back as it lands");

        mirror
            .apply(told("launched", 7, lift(2, "2")))
            .expect("it applies");
        mirror
            .apply(told(
                "failed",
                8,
                json!({"firing": 2, "transition": "Lift", "kind": "transition_function", "error": "boom",
                       "put_back": [{"arc": "parcels", "place": "Pile", "id": "2"}]}),
            ))
            .expect("it applies");
        assert_eq!(holdings(&mirror), [none; 3], "given back as it fails");

        // Reserved, then launched: the launch tells nothing of its own.
        let mut reserved = lift(3, "3");
        reserved["reserved_at"] = reserved["launched_at"].take();
        mirror
            .apply(told("reserved", 9, reserved))
            .expect("it applies");
        mirror
            .apply(told(
                "launched",
                10,
                json!({"firing": 3, "transition": "Lift",
                       "launched_at": "2026-12-08T10:00:00.000Z"}),
            ))
            .expect("it applies");
        assert_eq!(
            holdings(&mirror),
            [HoldingSummary::new(1, 0), HoldingSummary::new(0, 1), none]
        );
        assert_eq!(
            mirror.flights[&FiringId::new(3)].limits.left_behind.len(),
            1
        );
    }

    /// A token a launch took keeps its slot among the others of its place,
    /// whatever their ids, and a failure puts it back there. A token passed
    /// on back to its place stands where it stood, since it never left;
    /// one passed on to another place is the newest there under its id, and
    /// its old slot is given up.
    #[test]
    fn a_launch_keeps_a_tokens_slot_until_its_firing_lands_or_fails() {
        let mut mirror = place_a(&["5", "2", "7"], 3);
        mirror
            .apply(told("launched", 1, take(1, "2")))
            .expect("applies");
        assert_eq!(ids(&mirror, 0), [5, 7]);
        let came = json!({"place": "A", "id": "1", "label": "token 1"});
        mirror.apply(told("added", 2, came)).expect("applies");
        mirror
            .apply(told("failed", 3, put_back(1, "2")))
            .expect("applies");
        assert_eq!(ids(&mirror, 0), [5, 2, 7, 1], "back in its slot");

        // Passed on back to its place, beside a new token: where it stood,
        // and the new one the newest.
        mirror
            .apply(told("launched", 4, take(2, "2")))
            .expect("applies");
        let back = land(2, &[("A", "3"), ("A", "2")]);
        mirror.apply(told("landed", 5, back)).expect("applies");
        assert_eq!(ids(&mirror, 0), [5, 2, 7, 1, 3]);
        mirror
            .apply(told("launched", 6, take(3, "5")))
            .expect("applies");
        mirror
            .apply(told("landed", 7, land(3, &[("A", "5")])))
            .expect("applies");
        assert_eq!(ids(&mirror, 0), [5, 2, 7, 1, 3], "the front slot too");

        // Passed on to another place: the newest there, its slot here gone.
        mirror
            .apply(told("launched", 8, take(4, "2")))
            .expect("applies");
        mirror
            .apply(told("landed", 9, land(4, &[("B", "2")])))
            .expect("applies");
        assert_eq!(ids(&mirror, 0), [5, 7, 1, 3]);
        assert_eq!(ids(&mirror, 1), [2]);
        assert_eq!(mirror.place(PlaceId::new(0)).map(|a| a.count), Some(4));
        assert_eq!(
            mirror.place(PlaceId::new(0)).map(|a| a.slots.len()),
            Some(4),
            "no slot left over"
        );
    }

    /// Two firings of one transition in flight at once: each landing or
    /// failure is paired with its own launch by the firing's id, so a
    /// failure puts back what its own launch took, with its label, and the
    /// transition stays in flight while the other firing is.
    #[test]
    fn each_landing_or_failure_is_paired_with_its_launch_by_the_firings_id() {
        let mut mirror = place_a(&["5", "2", "7"], 3);
        let t = TransitionId::new(0);
        let in_flight = |mirror: &Mirror| mirror.transition(t).map(|t| t.in_flight);
        mirror
            .apply(told("launched", 1, take(1, "5")))
            .expect("applies");
        mirror
            .apply(told("launched", 2, take(2, "2")))
            .expect("applies");
        assert_eq!(ids(&mirror, 0), [7]);
        assert_eq!(
            mirror.apply(told("failed", 3, put_back(1, "5"))),
            Ok(Applied { queued: 1 }),
            "the first firing's own token, known"
        );
        assert_eq!(ids(&mirror, 0), [5, 7], "back in its slot");
        assert_eq!(
            mirror
                .record_of(PlaceId::new(0), TokenId::new(5))
                .map(|token| token.label.as_str()),
            Some("token 5"),
            "with its label"
        );
        assert_eq!(in_flight(&mirror), Some(true), "the second is in flight");
        mirror
            .apply(told("landed", 4, land(2, &[("B", "2")])))
            .expect("applies");
        assert_eq!(ids(&mirror, 1), [2]);
        assert_eq!(in_flight(&mirror), Some(false));
        let ended: Vec<(FiringId, TransitionId)> = mirror
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Failed {
                    firing, transition, ..
                }
                | Event::Landed {
                    firing, transition, ..
                } => Some((*firing, *transition)),
                _ => None,
            })
            .collect();
        assert_eq!(ended, [(FiringId::new(1), t), (FiringId::new(2), t)]);
    }

    /// The mirror starts from the counts the state gives and counts on from
    /// each moment, as the runner's progress does (protocol §5.2, §5.4): a
    /// launch, a landing and a failure each add one to their own count, on
    /// the firing's transition and on the net. Only a landing names the last
    /// landed transition: a failure, a cancelled one too, leaves the name
    /// the state gave, and reaches the view as cancelled.
    #[test]
    fn each_moment_moves_its_count_and_only_a_landing_the_last_landed() {
        let state: State = wire::decode(
            "get_state",
            json!({
                "protocol_version": 4, "runtime": "rust", "net": "n", "generation": 1,
                "marking_stamp": 0, "running": false, "running_stamp": 0,
                "topology": {
                    "places": [place("A"), place("B")],
                    "tie_break": "first_declared",
                    "transitions": [transition("T"), transition("U")],
                    "arcs": [{"name": "a", "place": "A", "transition": "T", "direction": "in",
                              "does": "take"},
                             {"name": "b", "place": "B", "transition": "T", "direction": "out", "count": 1},
                             {"name": "b", "place": "B", "transition": "U", "direction": "in",
                              "does": "take"}],
                },
                "transitions": {
                    "T": {"switched_on": true, "enabled": true, "reserved": [], "in_flight": [], "between_tries": [],
                          "enabling_degree": 1, "waiting_for_free_token": false,
                          "firable": true, "waiting_for_thread": false,
                          "counts": {"reserved": 3, "launched": 3, "landed": 2, "failed": 1}},
                    "U": {"switched_on": true, "enabled": false, "reserved": [], "in_flight": [], "between_tries": [],
                          "enabling_degree": 0, "waiting_for_free_token": false,
                          "firable": false, "waiting_for_thread": false,
                          "counts": {"reserved": 2, "launched": 2, "landed": 2, "failed": 0}},
                },
                "marking": {"places": {"A": {"count": 2, "tokens": [
                    {"id": "1", "label": "one"}, {"id": "2", "label": "two"}]}}},
                "progress": {"counts": {"reserved": 5, "launched": 5, "landed": 4, "failed": 1},
                             "last_landed": "U", "last_progress_at": "2026-12-06T10:00:00Z"},
                "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
            }),
        )
        .expect("the state reads");
        let mut mirror = Mirror::from_state(state).expect("the mirror builds");
        let counts = |launched, landed, failed| Counts {
            reserved: launched,
            launched,
            landed,
            failed,
        };
        let (t, u) = (TransitionId::new(0), TransitionId::new(1));
        let of = |mirror: &Mirror, transition| mirror.transition(transition).map(|t| t.counts);
        assert_eq!(mirror.progress.counts, counts(5, 4, 1));
        assert_eq!(of(&mirror, t), Some(counts(3, 2, 1)));
        assert_eq!(of(&mirror, u), Some(counts(2, 2, 0)));

        mirror
            .apply(told("launched", 1, take(7, "1")))
            .expect("applies");
        assert_eq!(mirror.progress.counts, counts(6, 4, 1));
        assert_eq!(of(&mirror, t), Some(counts(4, 2, 1)));
        let mut cancelled = put_back(7, "1");
        cancelled["kind"] = json!("cancelled");
        mirror.apply(told("failed", 2, cancelled)).expect("applies");
        assert_eq!(mirror.progress.counts, counts(6, 4, 2));
        assert_eq!(of(&mirror, t), Some(counts(4, 2, 2)));
        assert_eq!(
            mirror.progress.last_landed.as_deref(),
            Some("U"),
            "a failure moves no landing"
        );
        assert_eq!(ids(&mirror, 0), [1, 2], "its token back");
        assert!(matches!(
            mirror.events.last(),
            Some(Event::Failed {
                kind: FailureKind::Cancelled,
                ..
            })
        ));

        mirror
            .apply(told("launched", 3, take(8, "2")))
            .expect("applies");
        mirror
            .apply(told("landed", 4, land(8, &[("B", "3")])))
            .expect("applies");
        assert_eq!(mirror.progress.counts, counts(7, 5, 2));
        assert_eq!(of(&mirror, t), Some(counts(5, 3, 2)));
        assert_eq!(of(&mirror, u), Some(counts(2, 2, 0)), "U's own, unmoved");
        assert_eq!(mirror.progress.last_landed.as_deref(), Some("T"));
    }

    /// How a transition's function runs and its real-time limit are kept,
    /// a word the protocol does not name and a limit that is no limit as
    /// not said, and a transition that leaves either out is refused,
    /// naming it; the state's abandoned functions are kept by
    /// their transitions, with why and when, one of a transition the net
    /// does not have skipped. A failure out of time is told as the core's;
    /// one that says its function was abandoned adds it, with why and its
    /// launch, and no state is read again; `function_returned` drops it
    /// and moves the stamp.
    #[test]
    fn how_a_function_runs_its_limit_and_the_abandoned_functions_are_kept() {
        let whole = json!({
            "protocol_version": 4, "runtime": "rust", "net": "n", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("A"), place("B")],
                "tie_break": "first_declared",
                "transitions": [
                    transition_with("T", json!({"runs": "thread", "waits_for_launch": false, "real_time_limit": 0.05, "tries": 1, "switched_off_when_failed": false})),
                    transition_with("U", json!({"runs": "inline", "waits_for_launch": false, "real_time_limit": -1.0, "tries": 1, "switched_off_when_failed": false})),
                    transition("V"),
                    transition_with("W", json!({"runs": "async"})),
                    transition_with("X", json!({"runs": "fibre"})),
                ],
                "arcs": [{"name": "a", "place": "A", "transition": "T", "direction": "in",
                          "does": "take"},
                         {"name": "b", "place": "B", "transition": "T", "direction": "out", "count": 1}],
            },
            "transitions": {},
            "marking": {"places": {"A": {"count": 1, "tokens": [
                {"id": "1", "label": "one"}]}}},
            "progress": no_progress(),
            "abandoned": [{"firing": 2, "transition": "U", "kind": "cancelled",
                           "launched_at": "2026-12-08T10:00:00.000Z"},
                          {"firing": 9, "transition": "Gone", "kind": "timed_out",
                           "launched_at": "2026-12-08T10:00:00.000Z"}],
            "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        });
        let state: State = wire::decode("get_state", whole.clone()).expect("the state reads");
        let mut mirror = Mirror::from_state(state).expect("the mirror builds");
        let (t, u) = (TransitionId::new(0), TransitionId::new(1));
        let read = |id| {
            let summary = mirror.transition_summary(id).expect("a transition");
            (summary.runs, summary.real_time_limit)
        };
        let five_minutes = Some(Duration::from_secs(300));
        assert_eq!(
            read(t),
            (Some(Runs::Thread), Some(Duration::from_millis(50)))
        );
        assert_eq!(
            read(u),
            (Some(Runs::Inline), None),
            "a limit below zero is none"
        );
        assert_eq!(
            read(TransitionId::new(3)),
            (Some(Runs::Async), five_minutes)
        );
        assert_eq!(
            read(TransitionId::new(4)),
            (None, five_minutes),
            "a word the protocol does not name is not said"
        );
        for field in ["runs", "real_time_limit"] {
            let mut bare = whole.clone();
            bare["topology"]["transitions"][2]
                .as_object_mut()
                .unwrap()
                .remove(field);
            let refused = wire::decode::<State>("get_state", bare).expect_err("not said: refused");
            assert!(refused.contains(&format!("`{field}`")), "{refused}");
        }
        let ten = crate::clock::parse("2026-12-08T10:00:00.000Z");
        let abandoned = |firing: u64, transition, kind| AbandonedFiring {
            kind: Some(kind),
            launched_at: ten,
            ..AbandonedFiring::new(FiringId::new(firing), transition)
        };
        assert_eq!(mirror.abandoned, [abandoned(2, u, FailureKind::Cancelled)]);

        // Out of time, its function returned late: told, and nothing
        // abandoned.
        mirror
            .apply(told("launched", 1, take(3, "1")))
            .expect("applies");
        let mut late = put_back(3, "1");
        late["kind"] = json!("timed_out");
        mirror.apply(told("failed", 2, late)).expect("applies");
        assert!(matches!(
            mirror.events.last(),
            Some(Event::Failed {
                kind: FailureKind::TimedOut,
                abandoned: false,
                ..
            })
        ));
        assert_eq!(ids(&mirror, 0), [1], "its token back");
        assert_eq!(mirror.abandoned.len(), 1, "nothing abandoned");

        // Out of time, its function not returned: listed at once, with
        // why and its launch, and its token held.
        let mut launch = take(4, "1");
        launch["launched_at"] = json!("2026-12-08T10:00:00.000Z");
        mirror.apply(told("launched", 3, launch)).expect("applies");
        let mut late = put_back(4, "1");
        late["kind"] = json!("timed_out");
        late["abandoned"] = json!(true);
        mirror.apply(told("failed", 4, late)).expect("applies");
        assert!(matches!(
            mirror.events.last(),
            Some(Event::Failed {
                kind: FailureKind::TimedOut,
                abandoned: true,
                ..
            })
        ));
        assert_eq!(
            mirror.abandoned,
            [
                abandoned(2, u, FailureKind::Cancelled),
                abandoned(4, t, FailureKind::TimedOut)
            ],
            "listed without a read of the state"
        );
        let firing_four = wire::Holder {
            firing: 4,
            transition: "T".into(),
            nested_id: None,
            reserved: false,
            between_tries: false,
            cancel_asked: false,
        };
        assert_eq!(
            mirror.holders_of(PlaceId::new(0), TokenId::new(1)),
            [firing_four],
            "the token put back is held until its function returns"
        );

        // A state at the same stamp lists the same: nothing moves.
        let again: State = wire::decode(
            "get_state",
            json!({
                "protocol_version": 4, "runtime": "rust", "net": "n", "generation": 1,
                "marking_stamp": 4, "running": false, "running_stamp": 0,
                "topology": {"places": [], "transitions": [], "arcs": [],
                             "tie_break": "first_declared"},
                "transitions": {},
                "marking": {"places": {"A": {"count": 1, "tokens": []}}},
                "progress": no_progress(),
                "abandoned": [{"firing": 2, "transition": "U", "kind": "cancelled",
                               "launched_at": "2026-12-08T10:00:00.000Z"},
                              {"firing": 4, "transition": "T", "kind": "timed_out",
                               "launched_at": "2026-12-08T10:00:00.000Z"}],
                "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
            }),
        )
        .expect("the state reads");
        assert!(!mirror.reconcile(&again), "nothing moved");

        let applied = mirror
            .apply(told(
                "function_returned",
                5,
                json!({"firing": 4, "transition": "T"}),
            ))
            .expect("applies");
        assert_eq!(applied.queued, 0, "nothing to draw");
        assert_eq!(mirror.marking_stamp, 5);
        assert_eq!(mirror.abandoned, [abandoned(2, u, FailureKind::Cancelled)]);
        assert!(
            mirror
                .holders_of(PlaceId::new(0), TokenId::new(1))
                .is_empty(),
            "free once it returned"
        );
        assert!(matches!(
            mirror.apply(told(
                "function_returned",
                7,
                json!({"firing": 2, "transition": "U"})
            )),
            Err(Gap::Stamp {
                expected: 6,
                got: 7
            })
        ));
        // One of a transition the net does not have is dropped by its
        // firing, with no gap.
        mirror
            .abandoned
            .push(abandoned(9, u, FailureKind::TimedOut));
        mirror
            .apply(told(
                "function_returned",
                6,
                json!({"firing": 9, "transition": "Gone"}),
            ))
            .expect("no gap");
        assert_eq!(mirror.abandoned, [abandoned(2, u, FailureKind::Cancelled)]);
    }

    /// A try out of time with a try left, whose wait between tries then
    /// answers no instant, fails its firing as a function the net is given;
    /// its function, running on, is listed as timed out, which is why it
    /// was let go. The entry a live `failed` adds is the one a state then
    /// lists, so a read of the state moves nothing.
    #[test]
    fn a_function_abandoned_before_its_wait_failed_is_kept_as_a_state_lists_it() {
        let state = |stamp: u64, abandoned: Value| -> State {
            wire::decode(
                "get_state",
                json!({
                    "protocol_version": 4, "runtime": "rust", "net": "n", "generation": 1,
                    "marking_stamp": stamp, "running": false, "running_stamp": 0,
                    "topology": {
                        "places": [place("A"), place("B")],
                        "tie_break": "first_declared",
                        "transitions": [transition_with("T", json!({"real_time_limit": 0.05,
                            "tries": 2, "wait_between_tries": {"function": "never"}}))],
                        "arcs": [{"name": "a", "place": "A", "transition": "T", "direction": "in",
                                  "does": "take"},
                                 {"name": "b", "place": "B", "transition": "T", "direction": "out",
                                  "count": 1}],
                    },
                    "transitions": {},
                    "marking": {"places": {"A": {"count": 1, "tokens": [
                        {"id": "1", "label": "one"}]}}},
                    "progress": no_progress(),
                    "abandoned": abandoned,
                    "threads": {"limit": 4, "in_use": []},
                    "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
                }),
            )
            .expect("the state reads")
        };
        let mut mirror = Mirror::from_state(state(0, json!([]))).expect("the mirror builds");
        mirror
            .apply(told("launched", 1, take(3, "1")))
            .expect("applies");
        let mut failed = put_back(3, "1");
        failed["kind"] = json!("net_function");
        failed["error"] = json!("the wait between tries gave no instant");
        failed["abandoned"] = json!(true);
        mirror.apply(told("failed", 2, failed)).expect("applies");
        assert!(
            matches!(
                mirror.events.last(),
                Some(Event::Failed {
                    kind: FailureKind::NetFunction,
                    abandoned: true,
                    ..
                })
            ),
            "the firing fails as the function the net is given"
        );
        assert_eq!(
            mirror
                .abandoned
                .iter()
                .map(|each| (each.firing.get(), each.kind))
                .collect::<Vec<_>>(),
            [(3, Some(FailureKind::TimedOut))],
            "its function let go of as timed out"
        );

        let listed = state(
            2,
            json!([{"firing": 3, "transition": "T", "kind": "timed_out",
                    "launched_at": "2026-12-08T10:00:00.000Z"}]),
        );
        let read = Mirror::from_state(listed.clone()).expect("the mirror builds");
        assert_eq!(mirror.abandoned, read.abandoned, "the state's entry");
        assert!(!mirror.reconcile(&listed), "nothing moved");
    }

    /// A try that fails while tries remain keeps its firing, between tries:
    /// out of flight, its token taken drawn where it stood and the token it
    /// reads held by it as between tries. A try out of time whose function
    /// has not returned is listed abandoned until its return, which frees nothing the
    /// firing still holds; its next try's launch holds them as in flight
    /// again, and its landing lets them go. Each is told as the core's
    /// event, and moves the stamp.
    #[test]
    fn a_firing_between_tries_keeps_what_it_holds_through_its_abandoned_try() {
        let whole = json!({
            "protocol_version": 4, "runtime": "rust", "net": "n", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {
                "places": [place("A"), place("B"), place("C")],
                "tie_break": "first_declared",
                "transitions": [transition_with("T", json!({"tries": 2,
                    "wait_between_tries": {"function": "after", "length": 0.0}}))],
                "arcs": [{"name": "a", "place": "A", "transition": "T", "direction": "in",
                          "does": "take"},
                         {"name": "b", "place": "B", "transition": "T", "direction": "in",
                          "does": "read"},
                         {"name": "c", "place": "C", "transition": "T", "direction": "out",
                          "count": 1}],
            },
            "transitions": {},
            "marking": {"places": {"A": {"count": 1, "tokens": [{"id": "1", "label": "one"}]},
                                   "B": {"count": 1, "tokens": [{"id": "2", "label": "two"}]}}},
            "progress": no_progress(),
            "abandoned": [],
            "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        });
        let state: State = wire::decode("get_state", whole).expect("the state reads");
        let mut mirror = Mirror::from_state(state).expect("the mirror builds");
        let (t, a, b) = (TransitionId::new(0), PlaceId::new(0), PlaceId::new(1));
        let holder = |between_tries| wire::Holder {
            firing: 3,
            transition: "T".into(),
            nested_id: None,
            reserved: false,
            between_tries,
            cancel_asked: false,
        };
        mirror
            .apply(told(
                "launched",
                1,
                json!({"firing": 3, "transition": "T", "launched_at": "2026-12-08T10:00:00.000Z",
                       "tokens": [{"arc": "a", "place": "A", "id": "1", "does": "take"},
                                  {"arc": "b", "place": "B", "id": "2", "does": "read"}]}),
            ))
            .expect("applies");
        mirror
            .apply(told(
                "try_failed",
                2,
                json!({"firing": 3, "transition": "T", "try_number": 1, "kind": "timed_out",
                       "error": "too slow", "next_try_at": "2026-12-08T10:00:00.000Z",
                       "abandoned": true}),
            ))
            .expect("applies");
        assert!(matches!(
            mirror.events.last(),
            Some(Event::TryFailed {
                kind: FailureKind::TimedOut,
                try_number: 1,
                abandoned: true,
                ..
            })
        ));
        assert_eq!(
            (
                mirror.in_flight_count(),
                mirror.between_tries_count(),
                mirror.transition(t).map(|record| record.in_flight)
            ),
            (0, 1, Some(false))
        );
        assert_eq!(
            mirror.drawn_tokens(a),
            [TokenId::new(1)],
            "drawn where it stood"
        );
        assert_eq!(
            mirror.reservation_of(a, TokenId::new(1)),
            Some((FiringId::new(3), t, true))
        );
        assert_eq!(mirror.holders_of(b, TokenId::new(2)), [holder(true)]);
        assert_eq!(
            mirror
                .abandoned
                .iter()
                .map(|each| (each.firing.get(), each.kind))
                .collect::<Vec<_>>(),
            [(3, Some(FailureKind::TimedOut))]
        );

        mirror
            .apply(told(
                "function_returned",
                3,
                json!({"firing": 3, "transition": "T"}),
            ))
            .expect("applies");
        assert!(mirror.abandoned.is_empty());
        assert_eq!(
            mirror.holders_of(b, TokenId::new(2)),
            [holder(true)],
            "still held by the firing between tries"
        );

        mirror
            .apply(told(
                "try_launched",
                4,
                json!({"firing": 3, "transition": "T", "try_number": 2,
                       "launched_at": "2026-12-08T10:00:01.000Z"}),
            ))
            .expect("applies");
        assert!(matches!(
            mirror.events.last(),
            Some(Event::TryLaunched { try_number: 2, .. })
        ));
        assert_eq!(
            (mirror.in_flight_count(), mirror.between_tries_count()),
            (1, 0)
        );
        assert!(mirror.drawn_tokens(a).is_empty(), "in again");
        assert_eq!(mirror.holders_of(b, TokenId::new(2)), [holder(false)]);
        assert_eq!(mirror.flights[&FiringId::new(3)].try_number, 2);

        mirror
            .apply(told(
                "landed",
                5,
                json!({"firing": 3, "transition": "T", "duration_ms": 1.0,
                       "produced": [{"arc": "c", "place": "C", "id": "1", "label": "one"}]}),
            ))
            .expect("applies");
        assert!(mirror.holders_of(b, TokenId::new(2)).is_empty());
        assert_eq!(mirror.marking_stamp, 5);
        assert_eq!(
            mirror.transition(t).map(|record| record.counts.launched),
            Some(1)
        );
    }

    /// Each transition's auto-concurrency and priority are kept from the
    /// topology, an auto-concurrency that is not at least 1 and a priority
    /// of `null` as not said, and a transition that leaves either out is
    /// refused, naming it; its enabling degree, waiting and firable are
    /// kept from the state; each
    /// `enabled` then sets those of the transitions it names, enabled while
    /// either of the first two is said, firable while it says so, and
    /// leaves the others as they were.
    #[test]
    fn an_enabled_is_applied_as_changes_onto_the_state() {
        let whole = json!({
            "protocol_version": 4, "runtime": "python", "net": "n", "generation": 1,
            "marking_stamp": 0, "running": false, "running_stamp": 0,
            "topology": {"places": [], "arcs": [], "transitions": [
                transition_with("T", json!({"auto_concurrency": 2, "priority": 1.0})),
                transition_with("U", json!({"auto_concurrency": 1, "priority": "urgency"})),
                transition_with("V", json!({"auto_concurrency": 0, "priority": null})),
                transition_with("W", json!({"auto_concurrency": 0, "priority": 0.0})),
            ], "tie_break": "first_declared"},
            "transitions": {
                "T": {"switched_on": true, "enabled": true,
                      "reserved": [], "between_tries": [], "in_flight": [{"firing": 1, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": []}],
                      "enabling_degree": 1, "waiting_for_free_token": false,
                      "firable": true, "waiting_for_thread": false, "priority": 1.0,
                      "counts": {"reserved": 1, "launched": 1, "landed": 0, "failed": 0}},
                "U": {"switched_on": true, "enabled": true, "reserved": [], "in_flight": [], "between_tries": [],
                      "enabling_degree": 0, "waiting_for_free_token": true,
                      "firable": false, "waiting_for_thread": false, "priority": 0.5,
                      "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}},
                "V": {"switched_on": true, "enabled": false, "reserved": [], "in_flight": [], "between_tries": [],
                      "enabling_degree": 0, "waiting_for_free_token": false,
                      "firable": false, "waiting_for_thread": false, "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}},
            },
            "marking": {"places": {}},
            "progress": {"counts": {"reserved": 1, "launched": 1, "landed": 0, "failed": 0},
                         "last_landed": null, "last_progress_at": null},
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        });
        for field in ["auto_concurrency", "priority"] {
            let mut bare = whole.clone();
            bare["topology"]["transitions"][2]
                .as_object_mut()
                .unwrap()
                .remove(field);
            let refused = wire::decode::<State>("get_state", bare).expect_err("not said: refused");
            assert!(refused.contains(&format!("`{field}`")), "{refused}");
        }
        let state: State = wire::decode("get_state", whole).expect("the state reads");
        let mut mirror = Mirror::from_state(state).expect("the mirror builds");
        let [t, u, v, w] = [0, 1, 2, 3].map(TransitionId::new);
        let read = |mirror: &Mirror, id| {
            let summary = mirror.transition_summary(id).expect("a transition");
            (
                summary.auto_concurrency,
                summary.enabling_degree,
                summary.waiting_for_free_token,
            )
        };
        assert_eq!(read(&mirror, t), (Some(2), 1, false));
        assert_eq!(read(&mirror, u), (Some(1), 0, true));
        assert_eq!(read(&mirror, v), (None, 0, false), "not said");
        assert_eq!(read(&mirror, w), (None, 0, false), "0 lets nothing fire");
        assert_eq!(mirror.enabled(), [t, u]);
        assert_eq!(mirror.firable(), [t], "U enabled and held back");
        let declared = |id| {
            mirror
                .transition_summary(id)
                .expect("a transition")
                .priority
        };
        assert_eq!(declared(t), Some(PrioritySummary::Number(1.0)));
        assert_eq!(
            declared(u),
            Some(PrioritySummary::Function {
                name: "urgency".into()
            })
        );
        assert_eq!(declared(v), None, "not said");
        assert_eq!(declared(w), Some(PrioritySummary::Number(0.0)));

        let told = |changes: &[(&str, u32, bool, bool)]| -> BTreeMap<String, Enabling> {
            changes
                .iter()
                .map(
                    |&(name, enabling_degree, waiting_for_free_token, firable)| {
                        (
                            name.to_string(),
                            Enabling {
                                enabling_degree,
                                waiting_for_free_token,
                                firable,
                                ..Enabling::default()
                            },
                        )
                    },
                )
                .collect()
        };
        let stamp = mirror.enabled_stamp;
        mirror.apply_enabled(&told(&[("T", 2, false, true)]), None);
        assert_eq!(read(&mirror, t), (Some(2), 2, false));
        assert_eq!(read(&mirror, u), (Some(1), 0, true), "U as it was");
        assert_eq!(mirror.enabled(), [t, u]);
        assert_eq!(mirror.firable(), [t]);
        assert!(mirror.enabled_stamp > stamp, "the enabled set moved");

        let stamp = mirror.enabled_stamp;
        mirror.apply_enabled(&told(&[("T", 2, false, false), ("U", 0, true, true)]), None);
        assert_eq!(mirror.enabled(), [t, u], "firable alone changed");
        assert_eq!(mirror.firable(), [u], "T held back now, U firable");
        assert!(mirror.enabled_stamp > stamp, "the firable set moved");

        mirror.apply_enabled(
            &told(&[
                ("U", 0, false, false),
                ("V", 1, false, true),
                ("Gone", 1, false, true),
            ]),
            None,
        );
        assert_eq!(read(&mirror, u), (Some(1), 0, false));
        assert_eq!(read(&mirror, v), (None, 1, false));
        assert_eq!(read(&mirror, t), (Some(2), 2, false), "T as it was");
        assert_eq!(mirror.enabled(), [t, v]);
        assert_eq!(mirror.firable(), [v]);
        assert!(
            mirror.kept_shape().firable().is_empty(),
            "a kept shape has nothing firable"
        );
    }

    /// A mirror of a net in process keeps how each transition's function
    /// runs and its limit, and the functions the net abandoned: `Dry`'s,
    /// out of time by the clock, waits at a gate the test opens once it has
    /// read the mirror.
    #[test]
    fn a_net_in_process_is_read_with_its_limits_and_abandoned_functions() {
        use petritype::{Lent, NetBuilder, TakeArc};
        let gate = crate::gate::Gate::default();
        let held = gate.clone();
        let mut b = NetBuilder::new();
        let rack = b.place::<u32>("Rack");
        let shelf = b.place::<u32>("Shelf");
        b.seed(rack, [1]);
        let dry = b
            .transition(
                "Dry",
                (TakeArc::new(rack).named("pot"),),
                (shelf.named("pot").passing_on("pot"),),
                move |pot: Lent<u32>| {
                    held.wait();
                    (pot.pass_on(),)
                },
            )
            .real_time_limit(Duration::from_millis(10))
            .id();
        let glaze = b
            .transition(
                "Glaze",
                (TakeArc::new(shelf).named("pot"),),
                (),
                |_: Lent<u32>| {},
            )
            .inline()
            .id();
        let ship = b
            .transition_async(
                "Ship",
                (TakeArc::new(shelf).named("pot"),),
                (),
                |_: petritype::Loan<u32>| async {},
            )
            .id();
        let mut net = b.build().expect("the net builds");
        let fired = net
            .fire_with(dry, petritype::Launch::WAIT)
            .expect("Dry launches")
            .expect("named");
        assert!(
            fired
                .outcome()
                .and_then(petritype::Outcome::failure)
                .is_some(),
            "out of time"
        );
        let mirror = Mirror::from_local(&net, "workshop");
        let read = |id| {
            let summary = mirror.transition_summary(id).expect("a transition");
            (summary.runs, summary.real_time_limit)
        };
        assert_eq!(
            read(dry),
            (Some(Runs::Thread), Some(Duration::from_millis(10)))
        );
        assert_eq!(
            read(glaze),
            (Some(Runs::Inline), Some(petritype::DEFAULT_REAL_TIME_LIMIT))
        );
        assert_eq!(
            read(ship),
            (Some(Runs::Async), Some(petritype::DEFAULT_REAL_TIME_LIMIT))
        );
        assert_eq!(
            mirror.abandoned,
            [AbandonedFiring {
                kind: Some(FailureKind::TimedOut),
                launched_at: net.abandoned()[0].launched_at.into(),
                ..AbandonedFiring::new(FiringId::new(1), dry)
            }],
            "why, and when its firing was launched"
        );
        gate.open();
    }

    /// `T` taking from `A` and reading from `B` into `C`, and `U` taking
    /// from `A`, as a state of `n` gives them, with `transitions`' states
    /// and the marking `marking`.
    fn reader_state(transitions: Value, marking: Value) -> State {
        let mut state = state_of(
            "n",
            4,
            json!({
                "places": [place("A"), place("B"), place("C")],
                "tie_break": "first_declared",
                "transitions": [transition("T"), transition("U")],
                "arcs": [{"name": "a", "place": "A", "transition": "T", "direction": "in",
                          "does": "take"},
                         {"name": "r", "place": "B", "transition": "T", "direction": "in",
                          "does": "read"},
                         {"name": "c", "place": "C", "transition": "T", "direction": "out", "count": 1},
                         {"name": "u", "place": "A", "transition": "U", "direction": "in",
                          "does": "take"}],
            }),
            marking,
        );
        state["transitions"] = transitions;
        wire::decode("get_state", state).expect("the state reads")
    }

    /// A transition's state with `in_flight`, counted launched as many.
    fn flying(in_flight: Value) -> Value {
        let launched = in_flight.as_array().map_or(0, Vec::len);
        json!({"switched_on": true, "enabled": false, "reserved": [], "between_tries": [], "in_flight": in_flight,
               "enabling_degree": 0, "waiting_for_free_token": false, "firable": false,
               "waiting_for_thread": false,
               "counts": {"reserved": launched, "launched": launched, "landed": 0, "failed": 0}})
    }

    /// A transition's state with the firing `firing` reserved, taking
    /// nothing.
    fn reserving(firing: u64) -> Value {
        json!({"switched_on": true, "enabled": false,
               "reserved": [{"firing": firing, "reserved_at": "2026-12-08T10:00:00.000Z",
                             "tokens": []}],
               "in_flight": [], "between_tries": [], "enabling_degree": 0, "waiting_for_free_token": false,
               "firable": false, "waiting_for_thread": false,
               "counts": {"reserved": 1, "launched": 0, "landed": 0, "failed": 0}})
    }

    /// A firing the state lists reserved is reserved in the mirror, not in
    /// flight, and its transition not in flight; a heartbeat whose count
    /// of reservations, of firings in flight or of those between tries
    /// differs from the mirror's disagrees, so that the state is read
    /// again.
    #[test]
    fn a_reservation_from_the_state_is_kept_apart_and_a_heartbeat_that_miscounts_it_disagrees() {
        let mut mirror = Mirror::from_state(reader_state(json!({"T": reserving(7)}), json!({})))
            .expect("the mirror builds");
        assert_eq!((mirror.reserved_count(), mirror.in_flight_count()), (1, 0));
        let reserved: Vec<(u64, u32)> = mirror
            .firings_reserved()
            .iter()
            .map(|(firing, t, _)| (firing.get(), t.index()))
            .collect();
        assert_eq!(reserved, [(7, 0)]);
        assert!(mirror.firings_in_flight().is_empty());
        assert!(
            !mirror
                .transition(TransitionId::new(0))
                .expect("T")
                .in_flight
        );
        let beat = |reserved, in_flight, between_tries| {
            Heartbeat::of((reserved, in_flight, between_tries), 0, None, 4)
        };
        mirror.set_heartbeat(beat(1, 0, 0));
        assert!(!mirror.heartbeat_disagrees(), "the same counts");
        mirror.set_heartbeat(beat(0, 0, 0));
        assert!(
            mirror.heartbeat_disagrees(),
            "a reservation it does not count"
        );
        mirror.set_heartbeat(beat(0, 1, 0));
        assert!(mirror.heartbeat_disagrees(), "counted in flight instead");
        mirror.set_heartbeat(beat(0, 0, 1));
        assert!(
            mirror.heartbeat_disagrees(),
            "counted between tries instead"
        );
    }

    /// A reader that joins mid-flight has from the state every firing in
    /// flight: its id, its transition, when it launched, the tokens it took
    /// with what they look like, and those it reads, held. A failure then
    /// puts back tokens it never saw launched, with no gap and no read,
    /// each before the tokens it stood ahead of; a cancelled one counts as
    /// the library counts it, a failure.
    #[test]
    fn a_reader_that_joins_mid_flight_has_every_firing_from_the_state() {
        let seven = json!({"firing": 7, "transition": "T"});
        let mirror_state = reader_state(
            json!({
                "T": flying(json!([{"firing": 7, "launched_at": "2026-12-08T10:00:00.000Z",
                    "tokens": [
                        {"arc": "a", "place": "A", "does": "take", "id": "1", "label": "one"},
                        {"arc": "r", "place": "B", "does": "read", "id": "3", "label": "three",
                         "held_by": [seven]}]}])),
                "U": flying(json!([{"firing": 8, "launched_at": "2026-12-08T10:00:01.000Z",
                    "tokens": [{"arc": "u", "place": "A", "does": "take", "id": "4",
                                "label": "four"}]}])),
            }),
            json!({"A": {"count": 1, "tokens": [{"id": "2", "label": "two"}]},
                   "B": {"count": 1, "tokens": [{"id": "3", "label": "three",
                                                 "held_by": [seven]}]}}),
        );
        let mut mirror = Mirror::from_state(mirror_state).expect("the mirror builds");
        let (t, u) = (TransitionId::new(0), TransitionId::new(1));
        let (a, b) = (PlaceId::new(0), PlaceId::new(1));
        assert_eq!(
            mirror.firings_in_flight(),
            [
                (
                    FiringId::new(7),
                    t,
                    crate::clock::parse("2026-12-08T10:00:00.000Z")
                ),
                (
                    FiringId::new(8),
                    u,
                    crate::clock::parse("2026-12-08T10:00:01.000Z")
                ),
            ]
        );
        assert_eq!(mirror.in_flight_count(), 2, "firings, not transitions");
        let holder = wire::Holder {
            firing: 7,
            transition: "T".into(),
            nested_id: None,
            reserved: false,
            between_tries: false,
            cancel_asked: false,
        };
        assert_eq!(mirror.holders_of(b, TokenId::new(3)), [holder]);

        let mut failed = put_back(7, "1");
        failed["kind"] = json!("transition_function");
        assert_eq!(
            mirror.apply(told("failed", 5, failed)),
            Ok(Applied { queued: 1 }),
            "no gap"
        );
        assert_eq!(ids(&mirror, 0), [1, 2], "back ahead of the token behind it");
        assert_eq!(mirror.label(a, TokenId::new(1)).as_deref(), Some("one"));
        assert!(mirror.holders_of(b, TokenId::new(3)).is_empty(), "free");
        let cancelled = json!({"firing": 8, "transition": "U", "kind": "cancelled",
                               "error": "cancelled", "put_back": [
                                   {"arc": "u", "place": "A", "id": "4"}]});
        assert_eq!(
            mirror.apply(told("failed", 6, cancelled)),
            Ok(Applied { queued: 1 })
        );
        assert_eq!(ids(&mirror, 0), [1, 4, 2]);
        assert_eq!(mirror.label(a, TokenId::new(4)).as_deref(), Some("four"));
        assert!(mirror.firings_in_flight().is_empty());

        // The library counts a cancelled firing as failed, and so does the
        // mirror: launched once, failed once.
        let gate = crate::gate::Gate::default();
        let held = gate.clone();
        let mut b = petritype::NetBuilder::new();
        let jobs = b.place::<u32>("Jobs");
        b.seed(jobs, [1]);
        b.transition(
            "U",
            (petritype::TakeArc::new(jobs).named("u"),),
            (),
            move |_: petritype::Lent<u32>| held.wait(),
        );
        let mut net = b.build().expect("the net builds");
        net.fire(TransitionId::new(0))
            .expect("U launches")
            .expect("named");
        net.cancel_in_flight();
        gate.open();
        let cancelled_counts = net.transition_counts(TransitionId::new(0));
        assert_eq!(
            mirror.transition(u).map(|record| record.counts),
            Some(cancelled_counts)
        );
        assert_eq!(cancelled_counts.failed, 1);
    }

    /// A token a firing reads is held from its launch to its landing, and
    /// one an abandoned function keeps, read or put back, until its return
    /// is told, as the notifications say, with no read of the state.
    #[test]
    fn a_token_a_firing_reads_is_held_until_it_lands_or_its_function_returns() {
        let mut mirror = Mirror::from_state(reader_state(
            json!({}),
            json!({"A": {"count": 2, "tokens": [{"id": "1", "label": "one"},
                                                {"id": "2", "label": "two"}]},
                   "B": {"count": 1, "tokens": [{"id": "3", "label": "three"}]}}),
        ))
        .expect("the mirror builds");
        let (a, b) = (PlaceId::new(0), PlaceId::new(1));
        let holder = |firing| {
            vec![wire::Holder {
                firing,
                transition: "T".into(),
                nested_id: None,
                reserved: false,
                between_tries: false,
                cancel_asked: false,
            }]
        };
        let launch = |firing: u64, taken: &str| {
            json!({"firing": firing, "transition": "T", "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "a", "place": "A", "id": taken, "does": "take"},
                              {"arc": "r", "place": "B", "id": "3", "does": "read"}]})
        };
        mirror
            .apply(told("launched", 5, launch(1, "1")))
            .expect("applies");
        assert_eq!(mirror.holders_of(b, TokenId::new(3)), holder(1));
        let landed = json!({"firing": 1, "transition": "T", "produced": [], "duration_ms": 1.0});
        mirror.apply(told("landed", 6, landed)).expect("applies");
        assert!(mirror.holders_of(b, TokenId::new(3)).is_empty(), "landed");

        mirror
            .apply(told("launched", 7, launch(2, "2")))
            .expect("applies");
        let mut abandoned = put_back(2, "2");
        abandoned["kind"] = json!("timed_out");
        abandoned["abandoned"] = json!(true);
        mirror.apply(told("failed", 8, abandoned)).expect("applies");
        assert_eq!(
            mirror.holders_of(b, TokenId::new(3)),
            holder(2),
            "read, kept"
        );
        assert_eq!(
            mirror.holders_of(a, TokenId::new(2)),
            holder(2),
            "put back, kept"
        );
        mirror
            .apply(told(
                "function_returned",
                9,
                json!({"firing": 2, "transition": "T"}),
            ))
            .expect("applies");
        assert!(mirror.holders_of(b, TokenId::new(3)).is_empty());
        assert!(mirror.holders_of(a, TokenId::new(2)).is_empty());
    }

    /// A heartbeat disagrees with a mirror whose firings in flight or
    /// abandoned functions number otherwise, at the mirror's stamp, for a
    /// net with no net inside it; one at another stamp, and one of a net
    /// with a nested place, whose heartbeat counts the nets inside too, do
    /// not.
    #[test]
    fn a_heartbeat_disagrees_only_where_its_counts_can_be_checked() {
        let mut mirror = Mirror::from_state(reader_state(
            json!({"T": flying(json!([{"firing": 7, "launched_at": "2026-12-08T10:00:00.000Z",
                                       "tokens": []}]))}),
            json!({}),
        ))
        .expect("the mirror builds");
        let beat = |in_flight, abandoned, marking_stamp| {
            Heartbeat::of((0, in_flight, 0), abandoned, None, marking_stamp)
        };
        mirror.set_heartbeat(beat(1, 0, 4));
        assert!(!mirror.heartbeat_disagrees(), "the same counts");
        for (in_flight, abandoned) in [(0, 0), (2, 0), (1, 1)] {
            mirror.set_heartbeat(beat(in_flight, abandoned, 4));
            assert!(mirror.heartbeat_disagrees(), "{in_flight} and {abandoned}");
        }
        mirror.set_heartbeat(beat(0, 0, 5));
        assert!(!mirror.heartbeat_disagrees(), "at another stamp");
        mirror.set_heartbeat(beat(0, 0, 4));
        mirror.places[0].nested = true;
        assert!(!mirror.heartbeat_disagrees(), "a net that may hold nets");
    }

    /// A failure's kind is the core's: each word the protocol has to its
    /// kind, a Python net's copy of a token and a Rust net's copy of a net
    /// parameter among them, and an older runner's `"body"` and a word this
    /// version does not know to the transition function's failing.
    #[test]
    fn a_failures_kind_reads_as_the_cores() {
        assert_eq!(
            failure_kind("transition_function"),
            FailureKind::TransitionFunction
        );
        assert_eq!(
            failure_kind("placement_function"),
            FailureKind::PlacementFunction
        );
        assert_eq!(failure_kind("net_function"), FailureKind::NetFunction);
        assert_eq!(failure_kind("token_copy"), FailureKind::TokenCopy);
        assert_eq!(failure_kind("parameter_copy"), FailureKind::ParameterCopy);
        assert_eq!(failure_kind("result"), FailureKind::Unplaced);
        assert_eq!(failure_kind("timed_out"), FailureKind::TimedOut);
        assert_eq!(failure_kind("deadline_passed"), FailureKind::DeadlinePassed);
        assert_eq!(failure_kind("cancelled"), FailureKind::Cancelled);
        assert_eq!(failure_kind("body"), FailureKind::TransitionFunction);
        assert_eq!(failure_kind("melted"), FailureKind::TransitionFunction);
        assert_eq!(failure_kind(""), FailureKind::TransitionFunction);
    }

    /// A page lists a place in its order and leaves out a token a launch
    /// holds: the token keeps a slot right after the last token before it
    /// that the page lists, and a failure puts it back there.
    #[test]
    fn a_page_keeps_the_slot_of_a_token_a_launch_holds() {
        // `A` holds four, and the state lists three: 9 stands between 2 and
        // 7, unknown.
        let mut mirror = place_a(&["5", "2", "7"], 4);
        mirror
            .apply(told("launched", 1, take(1, "2")))
            .expect("applies");
        let page: PlaceTokens = serde_json::from_value(json!({
            "place": "A", "marking_stamp": 1, "count": 3, "offset": 0, "limit": 200,
            "tokens": [{"id": "5", "label": "token 5"}, {"id": "9", "label": "token 9"},
                       {"id": "7", "label": "token 7"}],
            "running": false, "running_stamp": 0, "has_more": false,
        }))
        .expect("the page reads");
        mirror.install_page(PlaceId::new(0), page);
        assert_eq!(ids(&mirror, 0), [5, 9, 7]);
        mirror
            .apply(told("failed", 2, put_back(1, "2")))
            .expect("applies");
        assert_eq!(ids(&mirror, 0), [5, 2, 9, 7], "after 5, the last before it");
    }

    #[test]
    fn a_stale_stamp_applies_nothing_and_is_not_a_gap() {
        let mut mirror = mirror_at(5);
        for stale in [5, 3, 0] {
            assert_eq!(
                mirror.apply(launched(stale, "1")),
                Ok(Applied { queued: 0 }),
                "stamp {stale}"
            );
        }
        assert_eq!(mirror.marking_stamp, 5);
        assert_eq!(mirror.tokens_of(PlaceId::new(0)).len(), 2);
        assert!(mirror.events.is_empty());

        assert_eq!(
            mirror.apply(launched(7, "1")),
            Err(Gap::Stamp {
                expected: 6,
                got: 7
            }),
            "only a stamp beyond the next is a gap"
        );
        assert_eq!(mirror.apply(launched(6, "1")), Ok(Applied { queued: 1 }));
        assert_eq!(mirror.marking_stamp, 6);
        assert_eq!(mirror.tokens_of(PlaceId::new(0)), [TokenId::new(2)]);
    }

    /// `dungeon`, a world written here and served by no runner, as a remote
    /// state gives it at `stamp`: shaped as the conformance net `levels`
    /// (protocol §11), but with no `Leave`, three tokens inside each level
    /// besides its ports', and labels that are bare names. Ada is at the
    /// door and Bram in level 2's lobby: two tokens of one id, minted by
    /// two nets.
    fn remote_dungeon(stamp: u64) -> Mirror {
        let hero = |name: &str| json!({"name": name, "type_name": "Hero", "serializable": true});
        let level = |name: &str| {
            json!({"name": name, "type_name": "Level", "subnet": true, "stepping": "inner_first",
                   "ports": [hero("Lobby"), hero("Exit Hall")]})
        };
        let entry = |id: &str, name: &str, lobby: Value| {
            json!({"subnet": {"nested_id": id, "path": [{"place": name}], "template": "Level",
                              "marking_stamp": 0, "count": 3},
                   "ports": {"Lobby": lobby, "Exit Hall": {"count": 0, "tokens": []}}})
        };
        mirror_of(
            "dungeon",
            stamp,
            json!({
                "places": [hero("Door"), level("Level 1"), level("Level 2"), hero("Outside")],
                "tie_break": "first_declared",
                "transitions": [transition("Enter"), transition("Climb")],
                "arcs": [
                    {"name": "hero", "place": "Door", "transition": "Enter", "direction": "in",
                     "does": "take"},
                    {"name": "hero", "place": "Level 1", "port": "Lobby", "transition": "Enter",
                     "direction": "out", "count": 1},
                    {"name": "hero", "place": "Level 1", "port": "Exit Hall", "transition": "Climb",
                     "direction": "in", "does": "take"},
                    {"name": "hero", "place": "Level 2", "port": "Lobby", "transition": "Climb",
                     "direction": "out", "count": 1},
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
        let mirror = remote_dungeon(4);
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
            mirror.arcs[1],
            ArcSummary::Output {
                name: "hero".into(),
                transition: TransitionId::new(0),
                place: lobby_1,
                count: OutputCount::ONE,
                passes_on: None,
            }
        );
        let query = Query::new().in_places([door, lobby_2]);
        assert_eq!(
            mirror.query_json(&query)["places"],
            json!(["Door", {"place": "Level 2", "port": "Lobby"}])
        );
        let summary = mirror.place_summary(level_1).expect("a summary");
        assert_eq!(
            (summary.count, summary.stepping, summary.type_name.as_str()),
            (0, Some(Stepping::InnerFirst), "Level")
        );
    }

    #[test]
    fn a_change_told_across_a_port_moves_the_stamp_once_by_the_rule() {
        let mut mirror = remote_dungeon(4);
        let lobby_1 = PlaceId::new(2);
        let put = |id: &str| Told {
            place: lobby_1,
            id: Some(id.to_string()),
            change: Change::Put {
                label: "Cato".into(),
                fill: None,
                keys: None,
            },
        };
        assert_eq!(
            mirror.apply_told(4, &[put("7")], true),
            Ok(Applied { queued: 0 }),
            "stale"
        );
        assert_eq!(
            mirror.apply_told(6, &[put("7")], true),
            Err(Gap::Stamp {
                expected: 5,
                got: 6
            })
        );
        assert_eq!(mirror.tokens_of(lobby_1), []);
        // Two changes, one stamp.
        let took = Told {
            place: lobby_1,
            id: Some("7".into()),
            change: Change::Took,
        };
        assert_eq!(
            mirror.apply_told(5, &[put("7"), took, put("8")], true),
            Ok(Applied { queued: 3 })
        );
        assert_eq!(mirror.marking_stamp, 5);
        assert_eq!(mirror.tokens_of(lobby_1), [TokenId::new(8)]);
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
        mirror.apply_told(6, &[put("9")], false).expect("applied");
        assert_eq!(mirror.events.len(), before);
        // A token nothing says the label of is paged.
        let back = Told {
            place: PlaceId::new(3),
            id: Some("4".into()),
            change: Change::PutBack { known: None },
        };
        assert_eq!(
            mirror.apply_told(7, &[back], true),
            Err(Gap::UnknownTokens(vec![(PlaceId::new(3), "4".into())]))
        );
        assert_eq!(mirror.marking_stamp, 7);
    }

    /// A subnet's own view of a port whose tokens hold nets: a caller's
    /// replace of a bus there, told by the net around the subnet, leaves the
    /// replacement's nets not known until the bus is read, as a `mutated`
    /// of the subnet's own does (protocol §12.2, §12.7), and the cabin the
    /// mirror knew is no longer found as the bus's.
    #[test]
    fn a_token_replaced_at_a_nested_port_told_from_the_other_side_is_read_for_its_nets() {
        let mut mirror = mirror_of(
            "garage",
            4,
            json!({
                "places": [{"name": "Bays", "type_name": "Bus", "serializable": true,
                            "nested": true, "stepping": "inner_first", "port": true}],
                "tie_break": "first_declared", "transitions": [], "arcs": [],
            }),
            json!({"Bays": {"count": 1, "tokens": [{"id": "1", "label": "Bus 1", "nets": [
                {"name": "cabin", "nested_id": "7",
                 "path": [{"place": "Garage"}, {"place": "Bays", "token": "1", "net": "cabin"}],
                 "template": "Cabin", "marking_stamp": 5, "count": 3}]}]}}),
        );
        let (bays, bus) = (PlaceId::new(0), TokenId::new(1));
        assert_eq!(mirror.inner_count(bays, bus), Some(3));
        assert_eq!(mirror.holder("7"), Some(bus));
        let replaced = Told {
            place: bays,
            id: Some("1".into()),
            change: Change::Changed {
                label: Some("Bus 2".into()),
                fill: None,
                keys: None,
            },
        };
        mirror.apply_told(5, &[replaced], true).expect("applied");
        assert_eq!(mirror.label(bays, bus).as_deref(), Some("Bus 2"));
        assert_eq!(mirror.inner_nets(bays, bus), None, "the cabin from before");
        assert_eq!(mirror.holder("7"), None);
        assert_eq!(mirror.landed_nested, [bus], "read for its nets");
        assert!(mirror.touched.contains(&bus), "its badge read again");
    }

    #[test]
    fn the_net_around_a_subnet_counts_what_it_puts_into_its_ports_and_its_events_their_own() {
        let mut mirror = remote_dungeon(4);
        let inside = |mirror: &Mirror, at: u32| {
            mirror
                .place(PlaceId::new(at))
                .and_then(|p| p.subnet.as_ref())
                .map(|s| s.count)
        };
        let read = |value: Value| -> Notification { serde_json::from_value(value).expect("reads") };
        // The world's `Enter` into level 1's lobby: one more inside.
        let launch = read(json!({
            "method": "launched",
            "params": {"firing": 1, "transition": "Enter",
                       "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Door", "id": "1", "does": "take"}],
                       "marking_stamp": 5, "running": false, "running_stamp": 0},
        }));
        let landing = read(json!({
            "method": "landed",
            "params": {"firing": 1, "transition": "Enter",
                       "produced": [{"arc": "hero", "place": "Level 1", "port": "Lobby",
                                     "id": "5", "label": "Ada"}],
                       "subnet_marking_stamps": {"Level 1": 1},
                       "duration_ms": 1.0, "marking_stamp": 6, "running": false, "running_stamp": 0},
        }));
        mirror.apply(launch).expect("applied");
        mirror.apply(landing).expect("applied");
        assert_eq!(inside(&mirror, 1), Some(4));
        assert_eq!(mirror.tokens_of(PlaceId::new(2)), [TokenId::new(5)]);
        // Level 2's own firing: what it takes from its own places counts,
        // and what it puts into a port of a subnet of its own does not.
        let launch = read(json!({
            "method": "launched",
            "params": {"firing": 1, "transition": "Down",
                       "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Lobby", "id": "1", "does": "take"}],
                       "marking_stamp": 9, "running": false, "running_stamp": 0},
        }));
        let landing = read(json!({
            "method": "landed",
            "params": {"firing": 1, "transition": "Down",
                       "produced": [{"arc": "hero", "place": "Cellar", "port": "Steps",
                                     "id": "2", "label": "Bram"}],
                       "duration_ms": 1.0, "marking_stamp": 10, "running": false, "running_stamp": 0},
        }));
        let line = |event: &Notification| InsideLine::of(event).expect("it moves its net");
        assert_eq!(mirror.apply_nested("2", &line(&launch)), Touch::Nobody);
        assert_eq!(mirror.apply_nested("2", &line(&landing)), Touch::Nobody);
        assert_eq!(inside(&mirror, 4), Some(2));
        // Lines the entry has already, as an answer may be ahead of the
        // stream, count nothing.
        mirror.apply_nested("2", &line(&launch));
        assert_eq!(inside(&mirror, 4), Some(2));
        // The world's landing brought level 1 to its stamp 1: a line of the
        // level at that stamp is before it, and the next is not.
        let arrives = |stamp: u64| InsideLine::Moved { stamp, delta: 1 };
        mirror.apply_nested("1", &arrives(1));
        assert_eq!(inside(&mirror, 1), Some(4));
        mirror.apply_nested("1", &arrives(2));
        assert_eq!(inside(&mirror, 1), Some(5));
        assert_eq!(mirror.listed("1").map(|net| net.marking_stamp), Some(2));
    }

    /// A world of two levels built from one definition, each with a
    /// `Lobby` port, and a token in the world's `Door` and one in each
    /// lobby: three tokens of the same id, minted by three nets.
    fn world() -> Net {
        use petritype::{Lent, NetBuilder, TakeArc};
        let level = |hero: &str| {
            let mut b = NetBuilder::new();
            let lobby = b.place::<String>("Lobby");
            let arena = b.place::<String>("Arena");
            b.port(lobby);
            b.seed(lobby, [hero.to_string()]);
            b.transition(
                "Fight",
                (TakeArc::new(lobby).named("hero"),),
                (arena.named("arena").passing_on("hero"),),
                |hero: Lent<String>| (hero.pass_on(),),
            );
            b.build().expect("a level")
        };
        let mut b = NetBuilder::new();
        let door = b.place::<String>("Door");
        b.seed(door, ["Ada".to_string()]);
        let one = b.subnet_place("Level 1", level("Bram"));
        let two = b.subnet_place("Level 2", level("Cato"));
        let lobby_1 = b.port_of::<String>(one, "Lobby");
        let lobby_2 = b.port_of::<String>(two, "Lobby");
        b.transition(
            "Enter",
            (TakeArc::new(door).named("hero"),),
            (lobby_1.named("lobby_1").passing_on("hero"),),
            |hero: Lent<String>| (hero.pass_on(),),
        );
        b.transition(
            "Climb",
            (TakeArc::new(lobby_1).named("hero"),),
            (lobby_2.named("lobby_2").passing_on("hero"),),
            |hero: Lent<String>| (hero.pass_on(),),
        );
        b.build().expect("a world")
    }

    /// A mirror of a net in process carries the net's counts and each
    /// transition's, as the net has them.
    #[test]
    fn a_net_in_process_is_read_with_its_counts() {
        let mut net = world();
        let (enter, climb) = (TransitionId::new(0), TransitionId::new(1));
        net.fire_with(enter, petritype::Launch::WAIT)
            .expect("Enter fires");
        assert_eq!(net.counts().landed, 1, "the world fired once");
        let mirror = Mirror::from_local(&net, "world");
        assert_eq!(mirror.progress.counts, net.counts());
        let of = |transition| mirror.transition(transition).map(|t| t.counts);
        assert_eq!(of(enter), Some(net.transition_counts(enter)));
        assert_eq!(of(enter).map(|counts| counts.landed), Some(1));
        assert_eq!(of(climb), Some(Counts::default()));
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

    /// Whether a net is encapsulated (DESIGN §3.17, protocol §5.1): every net
    /// is, unless it declares itself exposed. A mirror of a net in process
    /// takes the core's answers, `Net::is_encapsulated` and `Net::is_exposed`:
    /// a level of `levels`, which marks its lobby and exit hall ports, is
    /// encapsulated, and so is the world around it, which marks none of its
    /// own. A mirror of a state takes
    /// the topology's: no `exposed` is encapsulated, `exposed: true` exposed,
    /// and the net around a subnet place, whose ports are the subnet's,
    /// encapsulated. A kept shape keeps both.
    #[test]
    fn a_mirror_says_whether_its_net_is_encapsulated_or_declared_exposed() {
        let net = crate::levels_net::build_levels().expect("the levels build");
        let around = Mirror::from_local(&net, "world");
        assert_eq!((around.encapsulated, around.exposed), (true, false));
        let level = net.subnet(PlaceId::new(1)).expect("a subnet");
        assert!(level.is_encapsulated(), "the core's answer");
        let inside = Mirror::from_local(level, "Level 1");
        assert_eq!((inside.encapsulated, inside.exposed), (true, false));
        let exposed_post = {
            let mut b = petritype::NetBuilder::new();
            let inbox = b.place::<String>("Inbox");
            b.place::<String>("Ledger");
            b.port(inbox);
            b.exposed();
            b.build().expect("a post")
        };
        let mirror = Mirror::from_local(&exposed_post, "");
        assert_eq!((mirror.encapsulated, mirror.exposed), (false, true));

        let post = |exposed: Option<bool>| {
            let mut inbox = place("Inbox");
            inbox["port"] = json!(true);
            let mut topology = json!({
                "places": [inbox, place("Ledger")],
                "transitions": [], "arcs": [], "tie_break": "first_declared",
            });
            if let Some(exposed) = exposed {
                topology["exposed"] = json!(exposed);
            }
            mirror_of("", 0, topology, json!({}))
        };
        let encapsulated = post(None);
        assert_eq!(
            (encapsulated.encapsulated, encapsulated.exposed),
            (true, false)
        );
        let said_false = post(Some(false));
        assert_eq!((said_false.encapsulated, said_false.exposed), (true, false));
        let exposed = post(Some(true));
        assert_eq!((exposed.encapsulated, exposed.exposed), (false, true));
        let kept = encapsulated.kept_shape();
        assert_eq!((kept.encapsulated, kept.exposed), (true, false), "kept");
        let port = |name: &str| {
            let mut port = place(name);
            port["port"] = json!(true);
            port
        };
        let level = |name: &str| {
            json!({"name": name, "type_name": null, "subnet": true, "stepping": "inner_first",
                   "ports": [port("Lobby"), port("Exit Hall")]})
        };
        let levels = mirror_of(
            "levels",
            0,
            json!({
                "places": [place("Door"), level("Level 1"), level("Level 2"), place("Outside")],
                "transitions": [], "arcs": [], "tie_break": "first_declared",
            }),
            json!({}),
        );
        assert_eq!((levels.encapsulated, levels.exposed), (true, false));
    }

    /// A `held` line, a state notification of the net it is told of,
    /// sets who holds the net and the `coming` of each place it names,
    /// moving the stamp by one and queuing no event; a place the net
    /// does not have applies nothing; one that names no place leaves the
    /// room as it is (protocol §7.1, §12.3).
    #[test]
    fn a_held_line_sets_who_holds_the_net_and_the_room_coming() {
        let mut mirror = depot();
        let crane = PlaceId::new(1);
        let coming = |mirror: &Mirror| mirror.place(crane).expect("Crane").holding.coming;
        let holder = wire::Holder {
            firing: 7,
            transition: "Sort".into(),
            nested_id: None,
            reserved: true,
            between_tries: false,
            cancel_asked: false,
        };
        let applied = mirror
            .apply(told(
                "held",
                5,
                json!({"held_by": [{"firing": 7, "transition": "Sort", "reserved": true}],
                       "places": [{"place": "Crane", "coming": 1}]}),
            ))
            .expect("applies");
        assert_eq!(applied.queued, 0, "no event");
        assert_eq!(
            (mirror.marking_stamp, &mirror.held_by, coming(&mirror)),
            (5, &vec![holder.clone()], 1)
        );
        assert_eq!(
            mirror.apply(told(
                "held",
                6,
                json!({"held_by": [], "places": [{"place": "Nowhere", "coming": 0}]}),
            )),
            Err(Gap::UnknownName("Nowhere".into()))
        );
        assert_eq!(
            (mirror.marking_stamp, &mirror.held_by, coming(&mirror)),
            (5, &vec![holder], 1),
            "nothing applied"
        );
        mirror
            .apply(told("held", 6, json!({"held_by": []})))
            .expect("applies");
        assert_eq!(
            (
                mirror.marking_stamp,
                mirror.held_by.is_empty(),
                coming(&mirror)
            ),
            (6, true, 1),
            "let go, its room told by no place"
        );
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        // ---- 1. RemotePlace stateful slot-machine model ---------------------

        #[derive(Debug, Clone)]
        enum PlaceOp {
            PushBack(u64),
            Remove(u64),
            Lend(u64),
            ForgetSlot(u64),
            PutInSlot(u64),
            PutAfter(u64, Option<u64>),
            List(Vec<u64>),
        }

        fn place_op_strategy() -> impl Strategy<Value = PlaceOp> {
            let id = 0u64..8;
            prop_oneof![
                id.clone().prop_map(PlaceOp::PushBack),
                id.clone().prop_map(PlaceOp::Remove),
                id.clone().prop_map(PlaceOp::Lend),
                id.clone().prop_map(PlaceOp::ForgetSlot),
                id.clone().prop_map(PlaceOp::PutInSlot),
                (id.clone(), prop::option::of(id.clone()))
                    .prop_map(|(tok, after)| PlaceOp::PutAfter(tok, after)),
                prop::collection::vec(id, 0..6).prop_map(PlaceOp::List),
            ]
        }

        fn assert_place_invariants(place: &RemotePlace) -> Result<(), TestCaseError> {
            let mut seen_tokens = HashSet::new();
            for &tok in &place.tokens {
                prop_assert!(
                    seen_tokens.insert(tok),
                    "duplicate token {tok:?} in tokens: {:?}",
                    place.tokens
                );
            }
            let mut seen_slots = HashSet::new();
            for &tok in &place.slots {
                prop_assert!(
                    seen_slots.insert(tok),
                    "duplicate token {tok:?} in slots: {:?}",
                    place.slots
                );
            }
            let mut slot_iter = place.slots.iter();
            for &tok in &place.tokens {
                let found = slot_iter.any(|&s| s == tok);
                prop_assert!(
                    found,
                    "tokens {:?} is not an order-preserving subsequence of slots {:?}",
                    place.tokens,
                    place.slots
                );
            }
            Ok(())
        }

        proptest! {
            #![proptest_config(crate::prop::config(64))]

            #[test]
            fn remote_place_slot_machine_invariants(
                ops in prop::collection::vec(place_op_strategy(), 0..64)
            ) {
                let mut place = RemotePlace::named("P".to_string());
                assert_place_invariants(&place)?;
                for op in ops {
                    match op {
                        PlaceOp::PushBack(id) => {
                            let tok = TokenId::new(id);
                            if !place.tokens.contains(&tok) {
                                place.push_back(tok);
                                prop_assert_eq!(place.tokens.back(), Some(&tok));
                                prop_assert_eq!(place.slots.back(), Some(&tok));
                            }
                        }
                        PlaceOp::Remove(id) => {
                            let tok = TokenId::new(id);
                            place.remove(tok);
                            prop_assert!(!place.tokens.contains(&tok));
                            prop_assert!(!place.slots.contains(&tok));
                        }
                        PlaceOp::Lend(id) => {
                            let tok = TokenId::new(id);
                            let had_slot = place.slots.contains(&tok);
                            place.lend(tok);
                            prop_assert!(!place.tokens.contains(&tok));
                            prop_assert_eq!(place.slots.contains(&tok), had_slot);
                        }
                        PlaceOp::ForgetSlot(id) => {
                            let tok = TokenId::new(id);
                            if !place.tokens.contains(&tok) {
                                place.forget_slot(tok);
                                prop_assert!(!place.slots.contains(&tok));
                            }
                        }
                        PlaceOp::PutInSlot(id) => {
                            let tok = TokenId::new(id);
                            if !place.tokens.contains(&tok) {
                                let slots_before = place.slots.clone();
                                let had_slot = slots_before.contains(&tok);
                                let ok = place.put_in_slot(tok);
                                prop_assert_eq!(ok, had_slot);
                                prop_assert_eq!(
                                    &place.slots,
                                    &slots_before,
                                    "put_in_slot preserves slot order"
                                );
                                if ok {
                                    prop_assert!(place.tokens.contains(&tok));
                                }
                            }
                        }
                        PlaceOp::PutAfter(id, after) => {
                            let tok = TokenId::new(id);
                            let after_id = after.map(TokenId::new);
                            let tokens_before = place.tokens.clone();
                            let slots_before = place.slots.clone();
                            let ok = place.put_after(tok, after_id);
                            match after_id {
                                None => {
                                    prop_assert!(ok, "put_after(tok, None) always succeeds");
                                    prop_assert_eq!(place.tokens.front(), Some(&tok));
                                    prop_assert_eq!(place.slots.front(), Some(&tok));
                                }
                                Some(after_tok) => {
                                    let expected_ok =
                                        after_tok != tok && tokens_before.contains(&after_tok);
                                    prop_assert_eq!(ok, expected_ok);
                                    if ok {
                                        let t_pos =
                                            place.tokens.iter().position(|&t| t == after_tok);
                                        let s_pos =
                                            place.slots.iter().position(|&t| t == after_tok);
                                        prop_assert_eq!(
                                            t_pos.and_then(|i| place.tokens.get(i + 1)),
                                            Some(&tok)
                                        );
                                        prop_assert_eq!(
                                            s_pos.and_then(|i| place.slots.get(i + 1)),
                                            Some(&tok)
                                        );
                                    } else {
                                        prop_assert_eq!(&place.tokens, &tokens_before);
                                        prop_assert_eq!(&place.slots, &slots_before);
                                    }
                                }
                            }
                        }
                        PlaceOp::List(raw_page) => {
                            let mut seen = HashSet::new();
                            let page: VecDeque<TokenId> = raw_page
                                .into_iter()
                                .filter(|id| seen.insert(*id))
                                .map(TokenId::new)
                                .collect();
                            place.list(page.clone());
                            prop_assert_eq!(&place.tokens, &page);
                        }
                    }
                    assert_place_invariants(&place)?;
                }
            }
        }

        // ---- 2. Mirror stateful notification & structural invariant model ---

        #[derive(Debug, PartialEq)]
        struct PlaceSnapshot {
            count: usize,
            matching: Option<usize>,
            tokens: Vec<TokenId>,
            slots: Vec<TokenId>,
            holding: HoldingSummary,
        }

        #[derive(Debug, PartialEq)]
        struct FlightSnapshot {
            transition: TransitionId,
            reserved: bool,
            between_tries: bool,
            try_number: u32,
            took_len: usize,
            out_of: Vec<PlaceId>,
        }

        #[derive(Debug, PartialEq)]
        struct MirrorSnapshot {
            marking_stamp: u64,
            enabled_stamp: u64,
            events_len: usize,
            places: Vec<PlaceSnapshot>,
            transitions: Vec<(bool, bool, Counts)>,
            tokens: BTreeMap<u64, RemoteToken>,
            port_tokens: BTreeMap<(u32, u64), RemoteToken>,
            flights: BTreeMap<u64, FlightSnapshot>,
            holders: BTreeMap<(u32, u64), Vec<wire::Holder>>,
            carriers: BTreeMap<String, (PlaceId, TokenId)>,
            abandoned_len: usize,
        }

        fn snapshot(mirror: &Mirror) -> MirrorSnapshot {
            MirrorSnapshot {
                marking_stamp: mirror.marking_stamp,
                enabled_stamp: mirror.enabled_stamp,
                events_len: mirror.events.len(),
                places: mirror
                    .places
                    .iter()
                    .map(|p| PlaceSnapshot {
                        count: p.count,
                        matching: p.matching,
                        tokens: p.tokens.iter().copied().collect(),
                        slots: p.slots.iter().copied().collect(),
                        holding: p.holding,
                    })
                    .collect(),
                transitions: mirror
                    .transitions
                    .iter()
                    .map(|t| (t.switched_on, t.in_flight, t.counts))
                    .collect(),
                tokens: mirror
                    .tokens
                    .iter()
                    .map(|(k, v)| (k.get(), v.clone()))
                    .collect(),
                port_tokens: mirror
                    .port_tokens
                    .iter()
                    .map(|((p, t), v)| ((p.index(), t.get()), v.clone()))
                    .collect(),
                flights: mirror
                    .flights
                    .iter()
                    .map(|(id, f)| {
                        (
                            id.get(),
                            FlightSnapshot {
                                transition: f.transition,
                                reserved: f.reserved,
                                between_tries: f.between_tries,
                                try_number: f.try_number,
                                took_len: f.took.len(),
                                out_of: f.out_of.clone(),
                            },
                        )
                    })
                    .collect(),
                holders: mirror
                    .holders
                    .iter()
                    .map(|((p, t), v)| ((p.index(), t.get()), v.clone()))
                    .collect(),
                carriers: mirror
                    .carriers
                    .iter()
                    .map(|(k, v)| (k.clone(), *v))
                    .collect(),
                abandoned_len: mirror.abandoned.len(),
            }
        }

        fn assert_mirror_invariants(mirror: &Mirror) -> Result<(), TestCaseError> {
            let mut expected_own_count = 0usize;
            let mut expected_port_count = 0usize;

            for (idx, place) in mirror.places.iter().enumerate() {
                let pid = PlaceId::new(u32::try_from(idx).expect("small topology"));
                assert_place_invariants(place)?;

                let listed: HashSet<TokenId> = place.tokens.iter().copied().collect();
                let lent: HashSet<TokenId> = place
                    .slots
                    .iter()
                    .copied()
                    .filter(|tok| !listed.contains(tok))
                    .collect();
                let flight_took: HashSet<TokenId> = mirror
                    .flights
                    .values()
                    .flat_map(|flight| &flight.took)
                    .filter(|(_, rec)| rec.place == pid)
                    .map(|(tok, _)| *tok)
                    .collect();
                prop_assert_eq!(
                    lent,
                    flight_took,
                    "lent slots in {:?} must match tokens taken by active flights",
                    place.name
                );

                match place.kind {
                    PlaceKind::Port(subnet) => {
                        expected_port_count += place.tokens.len();
                        for &tok in &place.tokens {
                            let rec = mirror.port_tokens.get(&(subnet, tok));
                            prop_assert!(
                                rec.is_some_and(|r| r.place == pid),
                                "port token ({subnet:?}, {tok:?}) missing or wrong place"
                            );
                        }
                    }
                    _ => {
                        expected_own_count += place.tokens.len();
                        for &tok in &place.tokens {
                            let rec = mirror.tokens.get(&tok);
                            prop_assert!(
                                rec.is_some_and(|r| r.place == pid),
                                "own token {tok:?} missing or wrong place"
                            );
                        }
                    }
                }

                let expected_out: u32 = if place.capacity.is_some() {
                    u32::try_from(
                        mirror
                            .flights
                            .values()
                            .flat_map(|f| &f.out_of)
                            .filter(|&&p| p == pid)
                            .count(),
                    )
                    .expect("small count")
                } else {
                    0
                };
                let expected_coming: u32 = mirror
                    .flights
                    .values()
                    .flat_map(|f| &f.limits.room_reserved)
                    .filter(|r| r.place == LimitPlace::Own(pid))
                    .map(|r| r.room)
                    .sum();
                prop_assert_eq!(
                    place.holding.out,
                    expected_out,
                    "holding.out mismatch on {:?}",
                    place.name
                );
                prop_assert_eq!(
                    place.holding.coming,
                    expected_coming,
                    "holding.coming mismatch on {:?}",
                    place.name
                );
            }

            prop_assert_eq!(mirror.tokens.len(), expected_own_count);
            prop_assert_eq!(mirror.port_tokens.len(), expected_port_count);

            for (&tok, rec) in &mirror.tokens {
                let place = mirror.place(rec.place);
                prop_assert!(
                    place.is_some_and(|p| {
                        p.tokens.contains(&tok) && !matches!(p.kind, PlaceKind::Port(_))
                    }),
                    "tokens entry {tok:?} not listed in its own place {:?}",
                    rec.place
                );
            }
            for (&(subnet, tok), rec) in &mirror.port_tokens {
                let place = mirror.place(rec.place);
                prop_assert!(
                    place.is_some_and(|p| {
                        p.tokens.contains(&tok) && p.kind == PlaceKind::Port(subnet)
                    }),
                    "port_tokens entry ({subnet:?}, {tok:?}) not listed in its port {:?}",
                    rec.place
                );
            }

            let mut expected_carriers: HashMap<String, (PlaceId, TokenId)> = HashMap::new();
            for (&tok, rec) in &mirror.tokens {
                for net in rec.nets.iter().flatten() {
                    if !net.nested_id.is_empty() {
                        expected_carriers.insert(net.nested_id.clone(), (rec.place, tok));
                    }
                }
            }
            for (&(_, tok), rec) in &mirror.port_tokens {
                for net in rec.nets.iter().flatten() {
                    if !net.nested_id.is_empty() {
                        expected_carriers.insert(net.nested_id.clone(), (rec.place, tok));
                    }
                }
            }
            prop_assert_eq!(&mirror.carriers, &expected_carriers);

            for (idx, tr) in mirror.transitions.iter().enumerate() {
                let tid = TransitionId::new(u32::try_from(idx).expect("small topology"));
                let active = mirror
                    .flights
                    .values()
                    .any(|f| f.transition == tid && !f.waits());
                prop_assert_eq!(tr.in_flight, active, "in_flight mismatch on {:?}", tr.name);
            }
            for flight in mirror.flights.values() {
                prop_assert!(
                    !(flight.reserved && flight.between_tries),
                    "flight cannot be both reserved and between_tries"
                );
            }
            prop_assert_eq!(
                mirror.in_flight_count() + mirror.reserved_count() + mirror.between_tries_count(),
                mirror.flights.len()
            );

            for (&(place, tok), vec) in &mirror.holders {
                prop_assert!(!vec.is_empty(), "empty holder vec for ({place:?}, {tok:?})");
                let mut seen: HashSet<(u64, Option<&str>)> = HashSet::new();
                for h in vec {
                    prop_assert!(
                        seen.insert((h.firing, h.nested_id.as_deref())),
                        "duplicate holder {h:?} on ({place:?}, {tok:?})"
                    );
                }
            }

            Ok(())
        }

        fn model_mirror() -> Mirror {
            let state_json = state_of(
                "model",
                0,
                json!({
                    "places": [
                        {
                            "name": "A",
                            "type_name": "Item",
                            "serializable": true,
                            "capacity": 4,
                            "minimum": 1,
                            "keys": [{"name": "k0", "kind": "whole"}]
                        },
                        {
                            "name": "B",
                            "type_name": "Box",
                            "serializable": false,
                            "nested": true,
                            "stepping": "inner_first",
                            "capacity": 3,
                            "keys": [{"name": "k1", "kind": "string"}]
                        },
                        {
                            "name": "S",
                            "type_name": "Sub",
                            "subnet": true,
                            "stepping": "inner_first",
                            "ports": [{
                                "name": "P",
                                "type_name": "Item",
                                "serializable": true,
                                "port": true,
                                "capacity": 3
                            }]
                        }
                    ],
                    "tie_break": "first_declared",
                    "transitions": [
                        transition_with("T", json!({
                            "waits_for_launch": false,
                            "tries": 2,
                            "wait_between_tries": {"function": "after", "length": 0.0}
                        })),
                        transition_with("U", json!({
                            "waits_for_launch": true,
                            "tries": 1
                        }))
                    ],
                    "arcs": [
                        {
                            "name": "a",
                            "place": "A",
                            "transition": "T",
                            "direction": "in",
                            "does": "take"
                        },
                        {
                            "name": "r",
                            "place": "B",
                            "transition": "T",
                            "direction": "in",
                            "does": "read"
                        },
                        {
                            "name": "b",
                            "place": "B",
                            "transition": "T",
                            "direction": "out",
                            "count": 1
                        },
                        {
                            "name": "p",
                            "place": "S",
                            "port": "P",
                            "transition": "T",
                            "direction": "out",
                            "count": 1
                        },
                        {
                            "name": "a",
                            "place": "A",
                            "transition": "U",
                            "direction": "in",
                            "does": "take"
                        },
                        {
                            "name": "p",
                            "place": "S",
                            "port": "P",
                            "transition": "U",
                            "direction": "in",
                            "does": "take"
                        },
                        {
                            "name": "a_out",
                            "place": "A",
                            "transition": "U",
                            "direction": "out",
                            "count": 1
                        }
                    ]
                }),
                json!({
                    "A": {
                        "count": 2,
                        "out": 0,
                        "coming": 0,
                        "tokens": [
                            {"id": "1", "label": "t1", "keys": {"k0": 1}},
                            {"id": "2", "label": "t2", "keys": {"k0": 2}}
                        ]
                    },
                    "B": {
                        "count": 1,
                        "out": 0,
                        "coming": 0,
                        "tokens": [{
                            "id": "3",
                            "label": "t3",
                            "keys": {"k1": "init"},
                            "nets": [{"name": "inner", "nested_id": "n1", "path": [], "marking_stamp": 0, "count": 2}]
                        }]
                    },
                    "S": {
                        "subnet": {
                            "nested_id": "sub1",
                            "path": [{"place": "S"}],
                            "template": "Sub",
                            "marking_stamp": 0,
                            "count": 1
                        },
                        "ports": {
                            "P": {
                                "count": 1,
                                "out": 0,
                                "coming": 0,
                                "tokens": [{"id": "1001", "label": "p1"}]
                            }
                        }
                    }
                }),
            );
            let state: State = wire::decode("get_state", state_json).expect("state reads");
            Mirror::from_state(state).expect("mirror builds")
        }

        #[derive(Debug, Clone)]
        enum MirrorOp {
            Added {
                place_idx: usize,
                key_val: i64,
            },
            Removed {
                place_idx: usize,
                pick: usize,
                unknown: bool,
            },
            Mutated {
                place_idx: usize,
                pick: usize,
                unknown: bool,
            },
            Reserved {
                use_u: bool,
                room: u32,
            },
            LaunchedNew {
                use_u: bool,
                room: u32,
            },
            LaunchedReserved {
                pick: usize,
            },
            TryFailed {
                pick: usize,
                abandoned: bool,
            },
            TryLaunched {
                pick: usize,
            },
            Landed {
                pick: usize,
                pass_on: bool,
            },
            Failed {
                pick: usize,
                abandoned: bool,
            },
            FunctionReturned {
                pick: usize,
            },
            Enabled {
                deg_t: u32,
                wait_t: bool,
                firable_t: bool,
                deg_u: u32,
                firable_u: bool,
            },
            Switched {
                use_u: bool,
                on: bool,
            },
            Heartbeat {
                reserved: u64,
                in_flight: u64,
                between_tries: u64,
                abandoned: u64,
            },
            InstallPage {
                place_idx: usize,
                drop_first: bool,
                add_fresh: bool,
                with_net: bool,
            },
            StaleStamp {
                back: u64,
            },
            StampGap {
                skip: u64,
            },
            UnknownPlace,
            UnknownTransition,
            UnknownRoomPlace,
            BadTokenId,
        }

        fn mirror_op_strategy() -> impl Strategy<Value = MirrorOp> {
            prop_oneof![
                (0usize..3, -10i64..10)
                    .prop_map(|(place_idx, key_val)| MirrorOp::Added { place_idx, key_val }),
                (0usize..3, 0usize..4, any::<bool>()).prop_map(|(place_idx, pick, unknown)| {
                    MirrorOp::Removed {
                        place_idx,
                        pick,
                        unknown,
                    }
                }),
                (0usize..3, 0usize..4, any::<bool>()).prop_map(|(place_idx, pick, unknown)| {
                    MirrorOp::Mutated {
                        place_idx,
                        pick,
                        unknown,
                    }
                }),
                (any::<bool>(), 0u32..3)
                    .prop_map(|(use_u, room)| MirrorOp::Reserved { use_u, room }),
                (any::<bool>(), 0u32..3)
                    .prop_map(|(use_u, room)| MirrorOp::LaunchedNew { use_u, room }),
                (0usize..4).prop_map(|pick| MirrorOp::LaunchedReserved { pick }),
                (0usize..4, any::<bool>())
                    .prop_map(|(pick, abandoned)| MirrorOp::TryFailed { pick, abandoned }),
                (0usize..4).prop_map(|pick| MirrorOp::TryLaunched { pick }),
                (0usize..4, any::<bool>())
                    .prop_map(|(pick, pass_on)| MirrorOp::Landed { pick, pass_on }),
                (0usize..4, any::<bool>())
                    .prop_map(|(pick, abandoned)| MirrorOp::Failed { pick, abandoned }),
                (0usize..4).prop_map(|pick| MirrorOp::FunctionReturned { pick }),
                (
                    0u32..3,
                    any::<bool>(),
                    any::<bool>(),
                    0u32..3,
                    any::<bool>()
                )
                    .prop_map(|(deg_t, wait_t, firable_t, deg_u, firable_u)| {
                        MirrorOp::Enabled {
                            deg_t,
                            wait_t,
                            firable_t,
                            deg_u,
                            firable_u,
                        }
                    }),
                (any::<bool>(), any::<bool>())
                    .prop_map(|(use_u, on)| MirrorOp::Switched { use_u, on }),
                (0u64..4, 0u64..4, 0u64..4, 0u64..4).prop_map(
                    |(reserved, in_flight, between_tries, abandoned)| MirrorOp::Heartbeat {
                        reserved,
                        in_flight,
                        between_tries,
                        abandoned,
                    }
                ),
                (0usize..3, any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
                    |(place_idx, drop_first, add_fresh, with_net)| MirrorOp::InstallPage {
                        place_idx,
                        drop_first,
                        add_fresh,
                        with_net,
                    }
                ),
                (0u64..4).prop_map(|back| MirrorOp::StaleStamp { back }),
                (0u64..8).prop_map(|skip| MirrorOp::StampGap { skip }),
                Just(MirrorOp::UnknownPlace),
                Just(MirrorOp::UnknownTransition),
                Just(MirrorOp::UnknownRoomPlace),
                Just(MirrorOp::BadTokenId),
            ]
        }

        const PLACE_A: PlaceId = PlaceId::new(0);
        const PLACE_B: PlaceId = PlaceId::new(1);
        const PLACE_P: PlaceId = PlaceId::new(3);
        const TOKEN_PLACES: [PlaceId; 3] = [PLACE_A, PLACE_B, PLACE_P];

        fn place_wire_fields(pid: PlaceId) -> (&'static str, Option<&'static str>) {
            if pid == PLACE_A {
                ("A", None)
            } else if pid == PLACE_B {
                ("B", None)
            } else {
                ("S", Some("P"))
            }
        }

        fn build_firing_inputs(
            mirror: &Mirror,
            use_u: bool,
            room: u32,
        ) -> (&'static str, Vec<Value>, Vec<Value>) {
            let mut tokens = Vec::new();
            let mut room_reserved = Vec::new();
            if !use_u {
                if let Some(&tok) = mirror.place(PLACE_A).and_then(|p| p.tokens.front()) {
                    tokens.push(json!({
                        "arc": "a",
                        "place": "A",
                        "id": tok.get().to_string(),
                        "does": "take"
                    }));
                }
                if let Some(&tok) = mirror.place(PLACE_B).and_then(|p| p.tokens.front()) {
                    tokens.push(json!({
                        "arc": "r",
                        "place": "B",
                        "id": tok.get().to_string(),
                        "does": "read"
                    }));
                }
                if room > 0 {
                    room_reserved.push(json!({"place": "B", "room": room}));
                }
                ("T", tokens, room_reserved)
            } else {
                if let Some(&tok) = mirror.place(PLACE_A).and_then(|p| p.tokens.front()) {
                    tokens.push(json!({
                        "arc": "a",
                        "place": "A",
                        "id": tok.get().to_string(),
                        "does": "take"
                    }));
                }
                if let Some(&tok) = mirror.place(PLACE_P).and_then(|p| p.tokens.front()) {
                    tokens.push(json!({
                        "arc": "p",
                        "place": "S",
                        "port": "P",
                        "id": tok.get().to_string(),
                        "does": "take"
                    }));
                }
                if room > 0 {
                    room_reserved.push(json!({"place": "A", "room": room}));
                }
                ("U", tokens, room_reserved)
            }
        }

        proptest! {
            #![proptest_config(crate::prop::config(64))]

            #[test]
            fn mirror_stateful_notifications_preserve_invariants(
                ops in prop::collection::vec(mirror_op_strategy(), 0..48)
            ) {
                let mut mirror = model_mirror();
                let mut next_own_token = 10u64;
                let mut next_port_token = 1010u64;
                let mut next_firing = 1u64;
                let mut next_nested = 10u64;

                assert_mirror_invariants(&mirror)?;

                for op in ops {
                    match op {
                        MirrorOp::Added { place_idx, key_val } => {
                            let pid = TOKEN_PLACES[place_idx % 3];
                            let (place_name, port) = place_wire_fields(pid);
                            let id = if pid == PLACE_P {
                                let id = next_port_token;
                                next_port_token += 1;
                                id
                            } else {
                                let id = next_own_token;
                                next_own_token += 1;
                                id
                            };
                            let mut params = json!({
                                "place": place_name,
                                "id": id.to_string(),
                                "label": format!("tok-{id}"),
                            });
                            if let Some(port) = port {
                                params["port"] = json!(port);
                            }
                            if pid == PLACE_A {
                                params["keys"] = json!({"k0": key_val});
                            } else if pid == PLACE_B {
                                params["keys"] = json!({"k1": "val"});
                            }
                            let v = mirror.marking_stamp + 1;
                            let res = mirror.apply(told("added", v, params));
                            prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            prop_assert_eq!(mirror.marking_stamp, v);
                        }
                        MirrorOp::Removed {
                            place_idx,
                            pick,
                            unknown,
                        } => {
                            let pid = TOKEN_PLACES[place_idx % 3];
                            let (place_name, port) = place_wire_fields(pid);
                            let existing = mirror.tokens_of(pid);
                            let (id_str, expect_unknown) = if unknown || existing.is_empty() {
                                ("999999".to_string(), true)
                            } else {
                                (existing[pick % existing.len()].get().to_string(), false)
                            };
                            let mut params = json!({"place": place_name, "id": id_str});
                            if let Some(port) = port {
                                params["port"] = json!(port);
                            }
                            let v = mirror.marking_stamp + 1;
                            let res = mirror.apply(told("removed", v, params));
                            if expect_unknown {
                                prop_assert!(matches!(res, Err(Gap::UnknownTokens(_))));
                            } else {
                                prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            }
                            prop_assert_eq!(mirror.marking_stamp, v);
                        }
                        MirrorOp::Mutated {
                            place_idx,
                            pick,
                            unknown,
                        } => {
                            let pid = TOKEN_PLACES[place_idx % 3];
                            let (place_name, port) = place_wire_fields(pid);
                            let existing = mirror.tokens_of(pid);
                            let (id_str, expect_unknown) = if unknown || existing.is_empty() {
                                ("999999".to_string(), true)
                            } else {
                                (existing[pick % existing.len()].get().to_string(), false)
                            };
                            let mut params = json!({
                                "place": place_name,
                                "id": id_str,
                                "label": "mutated",
                            });
                            if let Some(port) = port {
                                params["port"] = json!(port);
                            }
                            if pid == PLACE_A {
                                params["keys"] = json!({"k0": 42});
                            } else if pid == PLACE_B {
                                params["keys"] = json!({"k1": "updated"});
                            }
                            let v = mirror.marking_stamp + 1;
                            let res = mirror.apply(told("mutated", v, params));
                            if expect_unknown {
                                prop_assert!(matches!(res, Err(Gap::UnknownTokens(_))));
                            } else {
                                prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            }
                            prop_assert_eq!(mirror.marking_stamp, v);
                        }
                        MirrorOp::Reserved { use_u, room } => {
                            let (t_name, tokens, room_reserved) =
                                build_firing_inputs(&mirror, use_u, room);
                            let firing = next_firing;
                            next_firing += 1;
                            let v = mirror.marking_stamp + 1;
                            let res = mirror.apply(told(
                                "reserved",
                                v,
                                json!({
                                    "firing": firing,
                                    "transition": t_name,
                                    "reserved_at": "2026-12-08T10:00:00.000Z",
                                    "tokens": tokens,
                                    "room_reserved": room_reserved,
                                }),
                            ));
                            prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            prop_assert_eq!(mirror.marking_stamp, v);
                        }
                        MirrorOp::LaunchedNew { use_u, room } => {
                            let (t_name, tokens, room_reserved) =
                                build_firing_inputs(&mirror, use_u, room);
                            let firing = next_firing;
                            next_firing += 1;
                            let v = mirror.marking_stamp + 1;
                            let res = mirror.apply(told(
                                "launched",
                                v,
                                json!({
                                    "firing": firing,
                                    "transition": t_name,
                                    "launched_at": "2026-12-08T10:00:00.000Z",
                                    "tokens": tokens,
                                    "room_reserved": room_reserved,
                                }),
                            ));
                            prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            prop_assert_eq!(mirror.marking_stamp, v);
                        }
                        MirrorOp::LaunchedReserved { pick } => {
                            let mut reserved: Vec<(u64, String)> = mirror
                                .flights
                                .iter()
                                .filter(|(_, f)| f.reserved)
                                .map(|(id, f)| {
                                    (
                                        id.get(),
                                        mirror.transitions[f.transition.index() as usize]
                                            .name
                                            .clone(),
                                    )
                                })
                                .collect();
                            reserved.sort_by_key(|(id, _)| *id);
                            if !reserved.is_empty() {
                                let (firing, t_name) = &reserved[pick % reserved.len()];
                                let v = mirror.marking_stamp + 1;
                                let res = mirror.apply(told(
                                    "launched",
                                    v,
                                    json!({
                                        "firing": firing,
                                        "transition": t_name,
                                        "launched_at": "2026-12-08T10:00:01.000Z",
                                    }),
                                ));
                                prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            }
                        }
                        MirrorOp::TryFailed { pick, abandoned } => {
                            let mut flying: Vec<(u64, String, u32)> = mirror
                                .flights
                                .iter()
                                .filter(|(_, f)| !f.waits())
                                .map(|(id, f)| {
                                    (
                                        id.get(),
                                        mirror.transitions[f.transition.index() as usize]
                                            .name
                                            .clone(),
                                        f.try_number,
                                    )
                                })
                                .collect();
                            flying.sort_by_key(|(id, ..)| *id);
                            if !flying.is_empty() {
                                let (firing, t_name, try_number) = &flying[pick % flying.len()];
                                let v = mirror.marking_stamp + 1;
                                let res = mirror.apply(told(
                                    "try_failed",
                                    v,
                                    json!({
                                        "firing": firing,
                                        "transition": t_name,
                                        "try_number": try_number,
                                        "kind": if abandoned { "timed_out" } else { "transition_function" },
                                        "error": "retry",
                                        "next_try_at": "2026-12-08T10:00:02.000Z",
                                        "abandoned": abandoned,
                                    }),
                                ));
                                prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            }
                        }
                        MirrorOp::TryLaunched { pick } => {
                            let mut between: Vec<(u64, String, u32)> = mirror
                                .flights
                                .iter()
                                .filter(|(_, f)| f.between_tries)
                                .map(|(id, f)| {
                                    (
                                        id.get(),
                                        mirror.transitions[f.transition.index() as usize]
                                            .name
                                            .clone(),
                                        f.try_number,
                                    )
                                })
                                .collect();
                            between.sort_by_key(|(id, ..)| *id);
                            if !between.is_empty() {
                                let (firing, t_name, try_number) = &between[pick % between.len()];
                                let v = mirror.marking_stamp + 1;
                                let res = mirror.apply(told(
                                    "try_launched",
                                    v,
                                    json!({
                                        "firing": firing,
                                        "transition": t_name,
                                        "try_number": try_number.saturating_add(1),
                                        "launched_at": "2026-12-08T10:00:03.000Z",
                                    }),
                                ));
                                prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            }
                        }
                        MirrorOp::Landed { pick, pass_on } => {
                            let mut flying: Vec<(FiringId, TransitionId)> = mirror
                                .flights
                                .iter()
                                .filter(|(_, f)| !f.waits())
                                .map(|(id, f)| (*id, f.transition))
                                .collect();
                            flying.sort_by_key(|(id, _)| id.get());
                            if !flying.is_empty() {
                                let (fid, tid) = flying[pick % flying.len()];
                                let t_name =
                                    mirror.transitions[tid.index() as usize].name.clone();
                                let took_a = mirror.flights[&fid]
                                    .took
                                    .iter()
                                    .find(|(_, rec)| rec.place == PLACE_A)
                                    .map(|(tok, _)| tok.get());
                                let produced = if tid.index() == 0 {
                                    let b_id = if pass_on {
                                        took_a.unwrap_or_else(|| {
                                            let id = next_own_token;
                                            next_own_token += 1;
                                            id
                                        })
                                    } else {
                                        let id = next_own_token;
                                        next_own_token += 1;
                                        id
                                    };
                                    let p_id = next_port_token;
                                    next_port_token += 1;
                                    json!([
                                        {
                                            "arc": "b",
                                            "place": "B",
                                            "id": b_id.to_string(),
                                            "label": format!("b-{b_id}")
                                        },
                                        {
                                            "arc": "p",
                                            "place": "S",
                                            "port": "P",
                                            "id": p_id.to_string(),
                                            "label": format!("p-{p_id}")
                                        }
                                    ])
                                } else {
                                    let a_id = if pass_on {
                                        took_a.unwrap_or_else(|| {
                                            let id = next_own_token;
                                            next_own_token += 1;
                                            id
                                        })
                                    } else {
                                        let id = next_own_token;
                                        next_own_token += 1;
                                        id
                                    };
                                    json!([{
                                        "arc": "a_out",
                                        "place": "A",
                                        "id": a_id.to_string(),
                                        "label": format!("a-{a_id}")
                                    }])
                                };
                                let v = mirror.marking_stamp + 1;
                                let res = mirror.apply(told(
                                    "landed",
                                    v,
                                    json!({
                                        "firing": fid.get(),
                                        "transition": t_name,
                                        "produced": produced,
                                        "duration_ms": 1.0,
                                    }),
                                ));
                                prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            }
                        }
                        MirrorOp::Failed { pick, abandoned } => {
                            let mut all_flights: Vec<(FiringId, TransitionId)> = mirror
                                .flights
                                .iter()
                                .map(|(id, f)| (*id, f.transition))
                                .collect();
                            all_flights.sort_by_key(|(id, _)| id.get());
                            if !all_flights.is_empty() {
                                let (fid, tid) = all_flights[pick % all_flights.len()];
                                let t_name =
                                    mirror.transitions[tid.index() as usize].name.clone();
                                let put_back: Vec<Value> = mirror.flights[&fid]
                                    .took
                                    .iter()
                                    .map(|(tok, rec)| {
                                        if rec.place == PLACE_P {
                                            json!({
                                                "arc": "p",
                                                "place": "S",
                                                "port": "P",
                                                "id": tok.get().to_string(),
                                            })
                                        } else {
                                            json!({
                                                "arc": "a",
                                                "place": "A",
                                                "id": tok.get().to_string(),
                                            })
                                        }
                                    })
                                    .collect();
                                let v = mirror.marking_stamp + 1;
                                let res = mirror.apply(told(
                                    "failed",
                                    v,
                                    json!({
                                        "firing": fid.get(),
                                        "transition": t_name,
                                        "kind": if abandoned { "timed_out" } else { "transition_function" },
                                        "error": "boom",
                                        "put_back": put_back,
                                        "abandoned": abandoned,
                                    }),
                                ));
                                prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            }
                        }
                        MirrorOp::FunctionReturned { pick } => {
                            if !mirror.abandoned.is_empty() {
                                let ab = &mirror.abandoned[pick % mirror.abandoned.len()];
                                let firing = ab.firing.get();
                                let t_name = mirror.transitions[ab.transition.index() as usize]
                                    .name
                                    .clone();
                                let v = mirror.marking_stamp + 1;
                                let res = mirror.apply(told(
                                    "function_returned",
                                    v,
                                    json!({
                                        "firing": firing,
                                        "transition": t_name,
                                    }),
                                ));
                                prop_assert_eq!(res, Ok(Applied { queued: 0 }));
                            }
                        }
                        MirrorOp::Enabled {
                            deg_t,
                            wait_t,
                            firable_t,
                            deg_u,
                            firable_u,
                        } => {
                            let stamp_before = mirror.enabled_stamp;
                            let mut changes = BTreeMap::new();
                            changes.insert(
                                "T".to_string(),
                                Enabling {
                                    enabling_degree: deg_t,
                                    waiting_for_free_token: wait_t,
                                    firable: firable_t,
                                    ..Enabling::default()
                                },
                            );
                            changes.insert(
                                "U".to_string(),
                                Enabling {
                                    enabling_degree: deg_u,
                                    waiting_for_free_token: false,
                                    firable: firable_u,
                                    ..Enabling::default()
                                },
                            );
                            changes.insert("Unknown".to_string(), Enabling::default());
                            mirror.apply_enabled(&changes, None);
                            prop_assert_eq!(mirror.enabled_stamp, stamp_before + 1);
                            prop_assert_eq!(
                                mirror.enabled().contains(&TransitionId::new(0)),
                                deg_t > 0 || wait_t
                            );
                            prop_assert_eq!(
                                mirror.enabled().contains(&TransitionId::new(1)),
                                deg_u > 0
                            );
                        }
                        MirrorOp::Switched { use_u, on } => {
                            let tid = TransitionId::new(u32::from(use_u));
                            let idx = tid.index() as usize;
                            let t_name = mirror.transitions[idx].name.clone();
                            let v = mirror.marking_stamp + 1;
                            let res = mirror.apply(told(
                                "switched",
                                v,
                                json!({
                                    "transition": t_name,
                                    "switched_on": on,
                                }),
                            ));
                            prop_assert_eq!(res, Ok(Applied { queued: 1 }));
                            prop_assert_eq!(mirror.transitions[idx].switched_on, on);
                        }
                        MirrorOp::Heartbeat {
                            reserved,
                            in_flight,
                            between_tries,
                            abandoned,
                        } => {
                            let beat = Heartbeat::of(
                                (reserved, in_flight, between_tries),
                                abandoned,
                                None,
                                mirror.marking_stamp,
                            );
                            mirror.set_heartbeat(beat);
                            prop_assert!(mirror.last_heartbeat.is_some());
                        }
                        MirrorOp::InstallPage {
                            place_idx,
                            drop_first,
                            add_fresh,
                            with_net,
                        } => {
                            let pid = TOKEN_PLACES[place_idx % 3];
                            let (place_name, port) = place_wire_fields(pid);
                            let mut current = mirror.tokens_of(pid);
                            if drop_first && !current.is_empty() {
                                current.remove(0);
                            }
                            let mut page_tokens: Vec<wire::Token> = current
                                .iter()
                                .map(|&tok| {
                                    let keys = mirror.keys(pid, tok).map(|ks| {
                                        ks.iter()
                                            .map(|(k, v)| (k.to_string(), v.clone()))
                                            .collect()
                                    });
                                    wire::Token {
                                        id: tok.get().to_string(),
                                        label: mirror.label(pid, tok).unwrap_or_default(),
                                        fill: mirror.fill(pid, tok).map(str::to_string),
                                        type_name: None,
                                        nets: mirror.inner_nets(pid, tok).map(<[NetRef]>::to_vec),
                                        keys,
                                        held_by: mirror.holders_of(pid, tok).to_vec(),
                                    }
                                })
                                .collect();
                            if add_fresh {
                                let fresh_id = if pid == PLACE_P {
                                    let id = next_port_token;
                                    next_port_token += 1;
                                    id
                                } else {
                                    let id = next_own_token;
                                    next_own_token += 1;
                                    id
                                };
                                let nets = if with_net {
                                    let nid = next_nested;
                                    next_nested += 1;
                                    Some(vec![NetRef {
                                        name: "inner".to_string(),
                                        nested_id: format!("n{nid}"),
                                        count: 1,
                                        ..NetRef::default()
                                    }])
                                } else {
                                    None
                                };
                                let keys = if pid == PLACE_A {
                                    Some(BTreeMap::from([("k0".to_string(), KeyValue::Int(7))]))
                                } else if pid == PLACE_B {
                                    Some(BTreeMap::from([(
                                        "k1".to_string(),
                                        KeyValue::Str("paged".to_string()),
                                    )]))
                                } else {
                                    None
                                };
                                page_tokens.push(wire::Token {
                                    id: fresh_id.to_string(),
                                    label: format!("page-{fresh_id}"),
                                    fill: None,
                                    type_name: None,
                                    nets,
                                    keys,
                                    held_by: Vec::new(),
                                });
                            }
                            let page = PlaceTokens {
                                place: place_name.to_string(),
                                port: port.map(str::to_string),
                                marking_stamp: mirror.marking_stamp,
                                count: page_tokens.len() + 1,
                                offset: 0,
                                limit: 200,
                                tokens: page_tokens,
                                matching: None,
                                has_more: true,
                                path: None,
                                nested_id: None,
                            };
                            mirror.install_page(pid, page);
                        }
                        MirrorOp::StaleStamp { back } => {
                            let stale = mirror.marking_stamp.saturating_sub(back);
                            let before = snapshot(&mirror);
                            let res = mirror.apply(told(
                                "added",
                                stale,
                                json!({"place": "A", "id": "888888", "label": "stale"}),
                            ));
                            prop_assert_eq!(res, Ok(Applied { queued: 0 }));
                            prop_assert_eq!(snapshot(&mirror), before);
                        }
                        MirrorOp::StampGap { skip } => {
                            let expected = mirror.marking_stamp + 1;
                            let got = expected + 1 + skip;
                            let before = snapshot(&mirror);
                            let res = mirror.apply(told(
                                "added",
                                got,
                                json!({"place": "A", "id": "888889", "label": "gap"}),
                            ));
                            prop_assert_eq!(res, Err(Gap::Stamp { expected, got }));
                            prop_assert_eq!(snapshot(&mirror), before);
                        }
                        MirrorOp::UnknownPlace => {
                            let v = mirror.marking_stamp + 1;
                            let before = snapshot(&mirror);
                            let res = mirror.apply(told(
                                "added",
                                v,
                                json!({"place": "Nowhere", "id": "888890", "label": "bad"}),
                            ));
                            prop_assert!(matches!(res, Err(Gap::UnknownName(_))));
                            prop_assert_eq!(snapshot(&mirror), before);
                        }
                        MirrorOp::UnknownTransition => {
                            let v = mirror.marking_stamp + 1;
                            let before = snapshot(&mirror);
                            let res = mirror.apply(told(
                                "switched",
                                v,
                                json!({"transition": "NoSuchTrans", "switched_on": false}),
                            ));
                            prop_assert!(matches!(res, Err(Gap::UnknownName(_))));
                            prop_assert_eq!(snapshot(&mirror), before);
                        }
                        MirrorOp::UnknownRoomPlace => {
                            let v = mirror.marking_stamp + 1;
                            let before = snapshot(&mirror);
                            let res = mirror.apply(told(
                                "launched",
                                v,
                                json!({
                                    "firing": 999999,
                                    "transition": "T",
                                    "launched_at": "2026-12-08T10:00:00.000Z",
                                    "tokens": [],
                                    "room_reserved": [{"place": "Nowhere", "room": 1}],
                                }),
                            ));
                            prop_assert!(matches!(res, Err(Gap::UnknownName(_))));
                            prop_assert_eq!(snapshot(&mirror), before);
                        }
                        MirrorOp::BadTokenId => {
                            let v = mirror.marking_stamp + 1;
                            let before = snapshot(&mirror);
                            let res = mirror.apply(told(
                                "added",
                                v,
                                json!({"place": "A", "id": "not-a-number", "label": "bad"}),
                            ));
                            prop_assert!(matches!(res, Err(Gap::BadId(_))));
                            prop_assert_eq!(snapshot(&mirror), before);
                        }
                    }
                    assert_mirror_invariants(&mirror)?;
                }
            }
        }

        // ---- 3. Mirror::filter_json <-> wire::Filter::read round-trip -------

        fn key_name_strategy() -> impl Strategy<Value = String> {
            prop::sample::select(vec!["k0", "k1", "k2"]).prop_map(str::to_string)
        }

        fn param_name_strategy() -> impl Strategy<Value = String> {
            prop::sample::select(vec!["p0", "p1", "p2"]).prop_map(str::to_string)
        }

        fn custom_fn_name_strategy() -> impl Strategy<Value = String> {
            prop::sample::select(vec!["custom_a", "custom_b", "even_zone"]).prop_map(str::to_string)
        }

        fn finite_f64_strategy() -> impl Strategy<Value = f64> {
            prop_oneof![
                Just(0.0),
                Just(-0.0),
                Just(f64::MIN_POSITIVE),
                Just(-f64::MIN_POSITIVE),
                Just(f64::MAX),
                Just(f64::MIN),
                any::<f64>().prop_filter("finite", |x| x.is_finite()),
            ]
        }

        fn any_f64_strategy() -> impl Strategy<Value = f64> {
            prop_oneof![
                Just(f64::NAN),
                Just(f64::INFINITY),
                Just(f64::NEG_INFINITY),
                Just(0.0),
                Just(-0.0),
                Just(f64::MAX),
                Just(f64::MIN),
                Just(f64::MIN_POSITIVE),
                Just(f64::EPSILON),
                prop::num::f64::ANY,
            ]
        }

        fn key_value_strategy() -> impl Strategy<Value = KeyValue> {
            prop_oneof![
                prop::sample::select(vec!["", "alpha", "beta", "gamma"])
                    .prop_map(|s| KeyValue::Str(s.to_string())),
                any::<i64>().prop_map(KeyValue::Int),
                any::<bool>().prop_map(KeyValue::Bool),
                finite_f64_strategy().prop_map(KeyValue::Float),
            ]
        }

        fn comparison_strategy() -> impl Strategy<Value = petritype::Comparison> {
            prop::sample::select(petritype::Comparison::ALL.to_vec())
        }

        fn operand_strategy() -> impl Strategy<Value = Operand> {
            prop_oneof![
                key_value_strategy().prop_map(Operand::Value),
                param_name_strategy().prop_map(Operand::Parameter),
            ]
        }

        fn filter_strategy() -> impl Strategy<Value = Filter> {
            let leaf = prop_oneof![
                (
                    key_name_strategy(),
                    comparison_strategy(),
                    operand_strategy()
                )
                    .prop_map(|(key, comparison, operand)| Filter::Compare {
                        key,
                        comparison,
                        operand,
                    }),
                (
                    key_name_strategy(),
                    prop::collection::vec(key_value_strategy(), 1..=4),
                )
                    .prop_map(|(key, values)| Filter::OneOf { key, values }),
                key_name_strategy().prop_map(Filter::absent),
                key_name_strategy().prop_map(Filter::present),
                custom_fn_name_strategy().prop_map(|name| Filter::function(name, |_: &u32| true)),
            ];
            leaf.prop_recursive(3, 16, 4, |inner| {
                prop::collection::vec(inner, 1..=4).prop_map(Filter::all_of)
            })
        }

        fn key_value_within_ulps(a: &KeyValue, b: &KeyValue) -> bool {
            match (a, b) {
                (KeyValue::Float(x), KeyValue::Float(y)) => {
                    (x == &0.0 && y == &0.0)
                        || (x.is_sign_positive() == y.is_sign_positive()
                            && x.to_bits().abs_diff(y.to_bits()) <= 8)
                }
                _ => a == b,
            }
        }

        fn wire_filter_within_ulps(a: &wire::Filter, b: &wire::Filter) -> bool {
            match (a, b) {
                (
                    wire::Filter::Compare {
                        comparison: c1,
                        key: k1,
                        operand: petritype::Operand::Value(v1),
                    },
                    wire::Filter::Compare {
                        comparison: c2,
                        key: k2,
                        operand: petritype::Operand::Value(v2),
                    },
                ) => c1 == c2 && k1 == k2 && key_value_within_ulps(v1, v2),
                (
                    wire::Filter::OneOf {
                        key: k1,
                        values: vs1,
                    },
                    wire::Filter::OneOf {
                        key: k2,
                        values: vs2,
                    },
                ) => {
                    k1 == k2
                        && vs1.len() == vs2.len()
                        && vs1
                            .iter()
                            .zip(vs2.iter())
                            .all(|(x, y)| key_value_within_ulps(x, y))
                }
                (wire::Filter::AllOf { filters: f1 }, wire::Filter::AllOf { filters: f2 }) => {
                    f1.len() == f2.len()
                        && f1
                            .iter()
                            .zip(f2.iter())
                            .all(|(x, y)| wire_filter_within_ulps(x, y))
                }
                _ => a == b,
            }
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn filter_json_round_trips_through_wire_filter_read(filter in filter_strategy()) {
                let json = Mirror::filter_json(&filter).expect("non-empty filter writes JSON");
                let read = wire::Filter::read(&json)
                    .unwrap_or_else(|why| panic!("wire::Filter::read failed for {json}: {why}"));
                prop_assert_eq!(Mirror::filter_summary(&read), FilterSummary::of(&filter));

                // Round-trip through serialized JSON text as well (`serde_json` without
                // `float_roundtrip` may drift by a few ULPs on extreme exponents).
                let text = serde_json::to_string(&json).expect("serializes");
                let reparsed: Value = serde_json::from_str(&text).expect("parses");
                let read_text = wire::Filter::read(&reparsed).expect("reads reparsed JSON");
                prop_assert!(
                    wire_filter_within_ulps(&read_text, &read),
                    "text round-trip diverged beyond 8 ULPs: {read_text:?} vs {read:?}"
                );
            }
        }

        // ---- 4. Pure helper properties --------------------------------------

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn control_slider_step_is_always_finite_and_positive_for_finite_range(
                a in finite_f64_strategy(),
                b in finite_f64_strategy(),
                step in prop::option::of(any_f64_strategy()),
            ) {
                let (start, stop) = if a <= b { (a, b) } else { (b, a) };
                let ctrl = wire::Control {
                    name: "s".to_string(),
                    label: None,
                    kind: "slider".to_string(),
                    node: None,
                    action: None,
                    config: Some(wire::ControlConfig {
                        start: Some(start),
                        stop: Some(stop),
                        step,
                        ..wire::ControlConfig::default()
                    }),
                };
                let info = Mirror::default()
                    .control(ctrl)
                    .expect("slider control builds");
                let ControlKind::Slider {
                    start: s0,
                    stop: s1,
                    step: st,
                } = info.kind
                else {
                    return Err(TestCaseError::fail(format!(
                        "expected slider, got {:?}",
                        info.kind
                    )));
                };
                prop_assert_eq!(s0, start);
                prop_assert_eq!(s1, stop);
                prop_assert!(
                    st.is_finite() && st > 0.0,
                    "slider step must be finite & positive, got {st} for [{start}, {stop}]"
                );
                if let Some(given) = step
                    && given.is_finite()
                    && given > 0.0
                {
                    prop_assert_eq!(st, given);
                }
            }

            #[test]
            fn control_slider_never_panics_on_arbitrary_f64s(
                start in prop::option::of(any_f64_strategy()),
                stop in prop::option::of(any_f64_strategy()),
                step in prop::option::of(any_f64_strategy()),
            ) {
                let ctrl = wire::Control {
                    name: "s".to_string(),
                    label: None,
                    kind: "slider".to_string(),
                    node: None,
                    action: None,
                    config: Some(wire::ControlConfig {
                        start,
                        stop,
                        step,
                        ..wire::ControlConfig::default()
                    }),
                };
                let info = Mirror::default()
                    .control(ctrl)
                    .expect("slider control builds");
                let ControlKind::Slider { step: st, .. } = info.kind else {
                    return Err(TestCaseError::fail(format!(
                        "expected slider, got {:?}",
                        info.kind
                    )));
                };
                prop_assert!(
                    st.is_finite() && st > 0.0,
                    "slider step must be finite and positive, got {st}"
                );
            }

            #[test]
            fn net_clock_never_panics_and_validates_simulated_rate(
                simulated in any::<bool>(),
                rate in prop::option::of(any_f64_strategy()),
                valid_now in any::<bool>(),
                valid_due in prop::option::of(any::<bool>()),
            ) {
                let clock = wire::Clock {
                    kind: if simulated {
                        wire::ClockKind::Simulated
                    } else {
                        wire::ClockKind::Real
                    },
                    now: if valid_now {
                        "2026-12-08T10:00:00.000Z".to_string()
                    } else {
                        "not-a-timestamp".to_string()
                    },
                    rate,
                    next_due: valid_due.map(|ok| {
                        if ok {
                            "2026-12-08T10:05:00.000Z".to_string()
                        } else {
                            "bad-due".to_string()
                        }
                    }),
                };
                let parsed = net_clock(&clock, std::time::SystemTime::UNIX_EPOCH);
                if !valid_now {
                    prop_assert!(parsed.is_none());
                } else if !simulated {
                    let c = parsed.expect("real clock with valid now parses");
                    prop_assert_eq!(c.rate, None);
                    prop_assert_eq!(c.next_due.is_some(), valid_due == Some(true));
                } else {
                    let valid_rate = rate.filter(|r| r.is_finite() && *r >= 0.0);
                    match valid_rate {
                        Some(expected_rate) => {
                            let c = parsed.expect("simulated clock with valid rate parses");
                            prop_assert_eq!(c.rate, Some(expected_rate));
                            prop_assert_eq!(c.next_due.is_some(), valid_due == Some(true));
                        }
                        None => prop_assert!(parsed.is_none()),
                    }
                }
            }

            #[test]
            fn real_time_limit_never_panics_on_arbitrary_f64s(seconds in any_f64_strategy()) {
                let limit = real_time_limit("T", seconds);
                if !seconds.is_finite() || seconds <= 0.0 {
                    prop_assert!(limit.is_none(), "non-positive or non-finite {seconds} -> None");
                }
                if let Some(duration) = limit {
                    prop_assert!(seconds.is_finite() && seconds > 0.0);
                    prop_assert_eq!(Duration::try_from_secs_f64(seconds), Ok(duration));
                }
            }
        }
    }
}
