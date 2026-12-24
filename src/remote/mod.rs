//! A net in another process, reached through the shared protocol: the
//! second source behind [`NetView`](crate::NetView).
//!
//! [`RemoteNet`] holds a [`Transport`], the connection's [`Phase`], the
//! requests awaiting answers, and a mirror of what the net process last
//! said about the loaded net. One system, run first in every frame, sends
//! what has to be sent and applies every line that has arrived; the view
//! reads the mirror like any other source. The rules are DESIGN §3 and §4:
//! a state notification applies at the next stamp and anything else is a
//! gap, a gap or a reload fetches the whole state again and rebuilds the
//! view, and a token the mirror does not know pages its place.
//!
//! The controls drive it through the systems in `drive`: Fire and Repeat
//! Fire send `fire`, Step sends `step`, Activate sends `start` and `stop`,
//! Reset sends `reset`, and a selected token is fetched with `get_token`
//! (DESIGN §5, §6).
//!
//! A token that holds nets knows how many tokens they hold, kept from the
//! `nested` notifications. Beside the outer mirror the connection
//! keeps any number of *inner views*, each the mirror of one inner net a
//! token holds, opened with [`RemoteNet::open_inner`], read once with
//! `get_state {nested_id}` and kept from the `nested` notifications of that
//! net (`inner`). [`RemoteNet::descend`] opens one and shows it on the
//! canvas in place of the outer net until [`RemoteNet::ascend`]; the side
//! panel and the inner windows open their own. The outer mirror stays live
//! all the while (DESIGN §3.5).
//!
//! Tokens carry their keys, which the mirror keeps for the tokens it knows;
//! [`RemoteNet::fetch_distinct`] asks the process for a key's values over
//! the whole net, and [`RemoteNet::query`] for the tokens a filter lets
//! through (DESIGN §3.6).
//!
//! The transports are in `transport` (a child process on pipes, and the
//! scripted one), with the `http` feature in `http` (a net on a
//! petritype-server worker, DESIGN §3.4), and with the `browser` feature on
//! `wasm32` in `browser` (the same net, from a page). What `http` and
//! `browser` send and what each answer and event means is decided in
//! `relay`, which performs nothing, so that both carriers share it.

#[cfg(all(feature = "browser", target_arch = "wasm32"))]
mod browser;
mod busy;
pub(crate) mod drive;
mod held;
#[cfg(feature = "http")]
mod http;
mod inner;
mod mirror;
mod record;
mod running;
#[cfg(test)]
mod stamps_tests;
// Every carrier of the server's routes shares it; compiled with each
// feature that brings one.
#[cfg(any(feature = "http", all(feature = "browser", target_arch = "wasm32")))]
mod relay;
mod transport;
mod values;
pub(crate) mod wire;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
#[cfg(not(target_arch = "wasm32"))]
use std::io;
#[cfg(not(target_arch = "wasm32"))]
use std::process::Command;
use std::time::Duration;

use bevy::prelude::*;
use petritype::{FiringId, KeyValue, Keys, PlaceId, Query, TokenId, TransitionId};
use serde_json::{Value, json};

use crate::marked::Marked;
use crate::reader::PressStatus;
use crate::waiting::NetWaits;
use busy::Owed;
use held::Held;
use running::Believed;

#[cfg(all(feature = "browser", target_arch = "wasm32"))]
pub use browser::BrowserTransport;
#[cfg(feature = "http")]
pub use http::HttpTransport;
use inner::PeekEntry;
pub(crate) use inner::{GONE, GONE_BECAUSE, Inner, holds_not};
pub use inner::{InnerStatus, InnerViewId, OuterTouch, Peek};
pub(crate) use mirror::Mirror;
pub use mirror::{Heartbeat, LongestFiring};
use mirror::{InsideLine, Touch};
use record::Recorded;
pub(crate) use record::{NetChange, Taped, WireLook};
pub use transport::{ScriptedHandle, ScriptedTransport, Transport, TransportError, Wake};
// A process to spawn and a socket to open: neither exists in a browser.
#[cfg(not(target_arch = "wasm32"))]
pub use transport::{ChildTransport, TcpTransport};
use values::{AsOf, Change, Heard, ReadValue};
pub(crate) use wire::Holder as WireHolder;
use wire::{HeldFilter, Line, Notification};

use crate::viewer_log::{self, LOG_BYTES, Listening, LogKind, Noted, Within, warned};

/// The protocol version this viewer speaks, and the only one it reads
/// (protocol §10): a runtime that reports another is refused.
const PROTOCOL_VERSION: u64 = 4;
/// How many stderr lines [`RemoteNet::log`] keeps.
const LOG_LINES: usize = 1000;
/// The page `get_place_tokens` asks for when a place has a gap.
const PAGE: usize = 200;
/// What a phase reads while the canvas waits for an inner net's state.
const SYNCING: &Phase = &Phase::Syncing;
/// What the status says while the server says the net is busy.
const BUSY: &str = "the net is busy";
/// The least wait before a read a busy net refused is asked again, counted
/// from the refusal, whatever the refusal was, while the net is still busy
/// (`busy`).
const BUSY_RETRY: Duration = Duration::from_secs(5);
/// The code of an answer the net did not give in time: a relay took the
/// request, and the net, running a transition function, did not answer
/// within the relay's bound. A step, press, start or stop goes on, and its
/// effect arrives as notifications.
pub(crate) const TIMEOUT: &str = "timeout";
/// The code of a request a relay did not send, since enough requests
/// already wait behind the transition function the net runs.
const NET_BUSY: &str = "net_busy";

/// Whether a line may change what the loaded net waits for, as the wire
/// last told it (protocol §5 `waiting`): a change of any net of the tree, a
/// reload, and a gap in the stream; and an `enabled` and a `clock`, but for
/// a `launch` (`launch` true): a net that waits for one goes on waiting
/// whatever the clock reads until something else could launch, which an
/// `enabled` that says so tells, and the instant of the clock beside it
/// ([`waiting_at`](RemoteNet::waiting_at)). A heartbeat, a load's progress
/// and a relay's projection change nothing of it, and an `idle` and an
/// `execution_stopped` tell it afresh.
fn may_change_waiting(notification: &Notification, launch: bool) -> bool {
    match notification {
        Notification::Heartbeat { .. }
        | Notification::LoadProgress { .. }
        | Notification::Projection { .. }
        | Notification::Idle { .. }
        | Notification::ExecutionStopped { .. } => false,
        Notification::Enabled { transitions, .. } => {
            !launch
                || transitions
                    .values()
                    .any(|entry| entry.firable && entry.enabling_degree > 0)
        }
        Notification::Clock { .. } => !launch,
        _ => true,
    }
}

/// What the wire says a net waits for, as the viewer shows it: the words,
/// and the instant of a wait for the clock, or of the clock beside a
/// launch, read from the fields; an instant that does not read is none.
fn net_waits(waiting: &wire::Waiting) -> NetWaits {
    let at = match waiting.kind.as_str() {
        "clock" => waiting.at.as_deref(),
        "launch" => waiting.clock.as_ref().and_then(|clock| clock.at.as_deref()),
        _ => None,
    };
    NetWaits {
        words: waiting.words.clone(),
        told: crate::marked::Told::of_wire(waiting),
        at: at.and_then(crate::clock::parse),
        held: waiting.kind == "clock" && waiting.holder.is_some(),
    }
}

/// What the wire last told that the loaded net waits for.
#[derive(Debug, Clone, PartialEq)]
struct ToldWait {
    waiting: wire::Waiting,
    /// Whether the instant it names, the clock's or that of the clock beside
    /// a launch, had come when it was told, with what is due not brought
    /// about: something a firing holds up, or a run left behind at its
    /// `until`. The clock ends no such wait by going on; only a line that may
    /// change it does.
    came_due: bool,
}

impl ToldWait {
    /// `waiting` as told while the net's clock read `reading`.
    fn of(waiting: wire::Waiting, reading: Option<crate::clock::LaunchTime>) -> Self {
        let at = net_waits(&waiting).at;
        ToldWait {
            came_due: at.zip(reading).is_some_and(|(at, reading)| at <= reading),
            waiting,
        }
    }
}

/// Whether the instant the wire last told is next due still is, so far as
/// the lines heard say: a change of any net of the tree may make it untrue,
/// and only a state, a `clock`, an `idle` and an `execution_stopped` tell it
/// afresh (protocol §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct NextDue {
    /// A line since it was told may have changed it: it is not said.
    in_doubt: bool,
    /// The same of a line since the loaded net's state was last asked for,
    /// with no `clock` told after it: the state may be older than the line.
    moved_since_asked: bool,
}

/// Whether an error says the net is busy, which is no
/// failure of the net or of whatever carries the request: `timeout` or
/// `net_busy`.
fn says_busy(error: &wire::ErrorBody) -> bool {
    matches!(error.code.as_str(), TIMEOUT | NET_BUSY)
}

/// Whether an answer may end the busy time: a success, or a refusal that
/// carries a code of its own. A refusal a relay could name only by its
/// HTTP status ([`by_status`](wire::ErrorBody::by_status)) says nothing of
/// the net, so it neither ends the busy time nor begins one: the
/// control plane's `409` to a step while another step of the net is in
/// progress, given without asking the net, among them.
fn may_end_busy(outcome: &Result<Value, wire::ErrorBody>) -> bool {
    !matches!(outcome, Err(error) if error.by_status)
}

/// Whether a notification ends the busy time: every event of the net does
/// but a `heartbeat`, which counts what is reserved and in flight, whatever
/// it names and wherever it comes from, inside a `nested` too. A relay's `projection`
/// and `stream_gap` are its word on the connection, not the net's.
fn ends_busy(notification: &Notification) -> bool {
    match notification {
        Notification::Projection { .. }
        | Notification::StreamGap { .. }
        | Notification::Heartbeat { .. } => false,
        Notification::Nested { event, .. } => ends_busy(event),
        _ => true,
    }
}

/// The abandoned function a `function_returned` with an `error` says went
/// wrong as it ended: of the loaded net, or inside a `nested`, of the inner
/// net its path names, or its nested id where the path is unreadable.
fn late_error(notification: &Notification) -> Option<crate::abandoned::LateError> {
    use crate::abandoned::{LateError, Within};
    let (within, returned) = match notification {
        Notification::Nested {
            path,
            nested_id,
            event,
            ..
        } => {
            let within = if path.is_empty() {
                format!("the net with nested_id {nested_id}")
            } else {
                path_text(path)
            };
            (Within::Inner(within), &**event)
        }
        other => (Within::Outer, other),
    };
    let Notification::FunctionReturned {
        firing,
        transition,
        error: Some(error),
        ..
    } = returned
    else {
        return None;
    };
    Some(LateError {
        within,
        firing: FiringId::new(*firing),
        name: transition.clone(),
        error: error.clone(),
    })
}

/// Where a connection to a net process is (DESIGN §3.2).
///
/// It moves forward frame by frame, never blocking: `describe` is sent on
/// the first frame, `load` once it is answered, `get_state` once the net is
/// loaded, and the view is built when the state arrives. A transport whose
/// far end already holds a loaded net ([`Transport::skips_handshake`])
/// starts at [`Syncing`](Phase::Syncing) and sends `get_state` on the first
/// frame. A reload or a gap goes back to [`Syncing`](Phase::Syncing) until
/// the fresh state arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// `describe` has been sent and not yet answered.
    Describing,
    /// `load` has been sent and not yet answered.
    Loading,
    /// The whole state has been asked for and not yet received.
    Syncing,
    /// The mirror holds the net process's state and follows its
    /// notifications.
    Live,
    /// The connection is over, for the reason given: the net process went
    /// away, spoke another protocol version, or could not load the net.
    Closed(String),
}

impl Phase {
    /// The phase as the status line and the inspector name it:
    /// `describing`, `loading`, `syncing`, `live`, or `closed: ` and the
    /// reason.
    pub fn label(&self) -> String {
        match self {
            Phase::Describing => "describing".to_string(),
            Phase::Loading => "loading".to_string(),
            Phase::Syncing => "syncing".to_string(),
            Phase::Live => "live".to_string(),
            Phase::Closed(reason) => format!("closed: {reason}"),
        }
    }
}

/// A token's full value, as `get_token` answered it (protocol §6.5).
#[derive(Debug, Clone, PartialEq)]
pub enum TokenValue {
    /// The token of a serializable place, as JSON.
    Json(Value),
    /// The runtime's full rendering of any other token: Python's `repr`,
    /// Rust's `Debug`.
    Text(String),
}

/// What a `query` found (protocol §13.3), as
/// [`RemoteNet::query_answer`] keeps it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct QueryAnswer {
    /// The stamp the answer reflects.
    pub marking_stamp: u64,
    /// How many tokens matched, over the whole net.
    pub count: usize,
    /// The first `token_limit` of them, in place order then token order.
    pub matches: Vec<QueryMatch>,
}

/// One token a `query` found, in the ids of the net shown.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct QueryMatch {
    /// The place it is in.
    pub place: PlaceId,
    /// The token.
    pub token: TokenId,
    /// Its label.
    pub label: String,
    /// Its keys, in the order its place declares them; empty for a place
    /// that declares none.
    pub keys: Keys,
    /// Its JSON value, where its place is serializable.
    pub json: Option<Value>,
}

/// One step of an inner net's path (protocol §12.1): one level of nesting,
/// naming a place of the net the steps before it reach. A path is a list
/// of steps from the loaded net down, and the empty list is the loaded net.
///
/// Every name is kept exactly as the runtime gave it, whatever characters
/// it holds: a path is structured, and the viewer never builds one as text
/// or reads one from text. Its [`Display`](fmt::Display) is breadcrumb text
/// and nothing more: a token's net as its place, `#` and the token's id,
/// and the net's name (`Depot/#17/cabin`), a subnet as its subnet place's
/// name (`Level 3`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PathStep {
    /// A net carried by a token: `{"place", "token", "net"}` on the wire.
    Token {
        /// The place that holds the token.
        place: String,
        /// The token's id, a string as the wire gives it (protocol §2).
        token: String,
        /// The net's name within the token: `""` for a token that is itself
        /// a net.
        net: String,
    },
    /// A subnet: `{"place"}` on the wire, its subnet place.
    Subnet {
        /// The subnet place.
        place: String,
    },
}

impl PathStep {
    /// The step to the net `net` of the token `token` in `place`.
    pub fn token(
        place: impl Into<String>,
        token: impl Into<String>,
        net: impl Into<String>,
    ) -> Self {
        PathStep::Token {
            place: place.into(),
            token: token.into(),
            net: net.into(),
        }
    }

    /// The step to the subnet of the subnet place `place`.
    pub fn subnet(place: impl Into<String>) -> Self {
        PathStep::Subnet {
            place: place.into(),
        }
    }

    /// The place this step goes through: the place holding the token, or
    /// the subnet place.
    pub fn place(&self) -> &str {
        match self {
            PathStep::Token { place, .. } | PathStep::Subnet { place } => place,
        }
    }

    /// The step as protocol §12.1 writes it, for a request that names a
    /// net by its path.
    pub(crate) fn json(&self) -> Value {
        match self {
            PathStep::Token { place, token, net } => {
                json!({"place": place, "token": token, "net": net})
            }
            PathStep::Subnet { place } => json!({ "place": place }),
        }
    }
}

impl fmt::Display for PathStep {
    /// Breadcrumb text: `Depot/#17/cabin` for a token's net, `Level 3` for a
    /// subnet. Display only; nothing reads it back.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathStep::Token { place, token, net } => write!(f, "{place}/#{token}/{net}"),
            PathStep::Subnet { place } => f.write_str(place),
        }
    }
}

impl<'de> serde::Deserialize<'de> for PathStep {
    /// One step as protocol §12.1 writes it: an object with a string
    /// `place` and either both of `token` and `net`, each a string, or
    /// neither. Other keys are ignored (§2).
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let Value::Object(step) = <Value as serde::Deserialize>::deserialize(deserializer)? else {
            return Err(D::Error::custom("a path step is not an object"));
        };
        let text = |key: &str| match step.get(key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(other) => Err(D::Error::custom(format!(
                "a path step's {key:?} is not a string: {other}"
            ))),
        };
        let place = text("place")?.ok_or_else(|| D::Error::custom("a path step has no place"))?;
        match (text("token")?, text("net")?) {
            (Some(token), Some(net)) => Ok(PathStep::Token { place, token, net }),
            (None, None) => Ok(PathStep::Subnet { place }),
            _ => Err(D::Error::custom(
                "a path step has one of `token` and `net` without the other: a token's net is \
                 named by both",
            )),
        }
    }
}

/// A path as display text, for the inspector and the log: its steps joined
/// with ` > ` (`Depot/#17/cabin > Door/#3/luggage`), empty for the loaded
/// net.
pub(crate) fn path_text(path: &[PathStep]) -> String {
    path.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" > ")
}

/// Where an inner net is: what an inner view, and the canvas after
/// [`descend`](RemoteNet::descend), name it by (DESIGN §3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Address {
    /// The inner net's nested id, which every request made of it names it
    /// by: it survives the moves of the token that holds it, where the
    /// path does not (protocol §12.1).
    pub nested_id: String,
    /// Its path as last reported, one step per level from the loaded net
    /// down (protocol §12.1): the bus's cabin is one step,
    /// `{"place": "Depot", "token": "17", "net": "cabin"}` on the wire. It
    /// follows the token as it moves. Empty while the runtime has given
    /// none the viewer can read.
    pub path: Vec<PathStep>,
    /// The net's name within its token: `""` for a token that is a net.
    pub name: String,
}

/// What a control request came to, for the systems that drive the net
/// (`drive`): filled as answers and notifications arrive, drained by
/// those systems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// `fire` or `step` answered at launch: the firings it launched, each
    /// with its end when it had ended as the answer was written, the
    /// firings it reserved for transitions that wait for their launch, and
    /// the stamp after the launches.
    Launched {
        firings: Vec<wire::AnsweredFiring>,
        reserved: Vec<wire::AnsweredFiring>,
        stamp: u64,
    },
    /// `fire` or `step` answered with an error: refused, or, where the
    /// error says so ([`wire::ErrorBody::may_stand`]), with what it launched
    /// perhaps standing; or answered with what could not be read
    /// (`internal`).
    LaunchError(wire::ErrorBody),
    /// `launch` of the oldest reservation of the transition named, asked
    /// by [`RemoteNet::launch`], answered with an error, or with what could
    /// not be read (`internal`), as `LaunchError`.
    ReservedLaunchError {
        transition: String,
        /// The inner view asked in, for a net inside.
        within: Option<InnerViewId>,
        error: wire::ErrorBody,
    },
    /// `fire` or `step` answered that the net is busy (`timeout` or
    /// `net_busy`): no failure, and nothing to wait for. Answered
    /// `timeout`, the request goes on and its notifications come in their
    /// time; answered `net_busy`, it was not sent.
    LaunchBusy(String),
    /// `start` answered with an error, or with `net_busy`: the net is not
    /// running for it, unless the error came after it
    /// ([`wire::ErrorBody::may_stand`]) and the net's lines say it runs.
    StartError(wire::ErrorBody),
    /// `advance` or `set_clock_rate` answered with an error (protocol
    /// §6.3).
    ClockError(wire::ErrorBody),
    /// `reset` answered with an error.
    ResetError(String),
    /// The net process stopped running on its own; `failed` where a failure
    /// stopped it, rather than nothing left to do or its instant reached.
    ExecutionStopped { reason: String, failed: bool },
    /// `press` answered (protocol §6.6): `pressed`, `nothing` with its
    /// reason, or an error, its code the status and its message the reason,
    /// with the line composed from its fields, if any.
    Press {
        control: String,
        status: PressStatus,
        reason: Option<String>,
        line: Option<Marked>,
        /// The reason with every reason in it, where it counts some.
        full: Option<String>,
    },
}

/// Which net a request was about, so that its answer is read into the
/// mirror it belongs to and never another's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Scope {
    /// The loaded net.
    Outer,
    /// The net of an inner view. Ids are never reused, so an answer for a
    /// view that has closed finds nothing to go into.
    Inner(InnerViewId),
}

impl Scope {
    /// The inner view, where it is one's net.
    fn inner(self) -> Option<InnerViewId> {
        match self {
            Scope::Outer => None,
            Scope::Inner(view) => Some(view),
        }
    }
}

/// The connection's projection (DESIGN §3.6): the net it is on, the nested
/// id of that net when it is an inner one, and the query, its filter,
/// places and prefix, as last sent with `set_filter`. The nested id is kept
/// so that the far end can be told to drop the filter by it when the view
/// it was set on goes, after which the view, and so its address, is no
/// longer at hand.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ConnectionFilter {
    pub(crate) scope: Scope,
    pub(crate) nested_id: Option<String>,
    pub(crate) query: Query,
}

/// What a request in the air was for, so that its answer is read with the
/// right shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pending {
    /// `describe`.
    Describe,
    /// `load`.
    Load,
    /// `get_state` of one net.
    GetState(Scope),
    /// `get_place_tokens` for one place of one net.
    GetPlaceTokens(Scope, PlaceId),
    /// `get_token` for one token of one net, in the generation it was
    /// asked in, with the changes of the token heard while it is in the
    /// air, which its answer may be of the token before (`values`).
    GetToken {
        scope: Scope,
        token: TokenId,
        generation: u64,
        heard: Heard,
    },
    /// `distinct` for one key of one net, in the generation it was asked
    /// in.
    Distinct(Scope, String, u64),
    /// `query` of one net, in the generation it was asked in.
    Query(Scope, u64),
    /// `get_state {nested_id, token_limit: 0}`: the counts of an inner net
    /// for the inspector's peek.
    Peek(String),
    /// `get_state {nested_id, token_limit: 0}` asked after the token
    /// holding an inner view's net was taken: does the net live on?
    Probe(InnerViewId),
    /// `get_state {path, token_limit: 0}` of a net above an inner view
    /// that no view above it follows: who holds that net.
    Around(InnerViewId, Vec<PathStep>),
    /// `get_state {nested_id}` of an inner net the connection records for
    /// its history (`record`).
    Record(String),
    /// `get_state {token_limit: 0}` of one net under a projection, after a
    /// notification left its counts in doubt (DESIGN §3.6).
    Recount(Scope),
    /// `set_filter` for one net: with a filter (`true`), or clearing it.
    SetFilter(Scope, bool),
    /// `fire` or `step`, by method.
    Launch(String),
    /// `launch` of the oldest reservation of the transition named, in one
    /// net ([`RemoteNet::launch`]).
    ReservedLaunch(Scope, String),
    /// `start`.
    Start,
    /// `stop`.
    Stop,
    /// `reset`.
    Reset,
    /// `press` of the control named.
    Press(String),
    /// `advance` or `set_clock_rate`, by method.
    Clock(String),
    /// Anything else, by method.
    Other(String),
}

impl Pending {
    /// The net a request is about, when it names one.
    fn scope(&self) -> Option<Scope> {
        match self {
            Pending::GetState(scope)
            | Pending::GetPlaceTokens(scope, _)
            | Pending::GetToken { scope, .. }
            | Pending::Distinct(scope, ..)
            | Pending::Query(scope, _)
            | Pending::Recount(scope)
            | Pending::SetFilter(scope, _)
            | Pending::ReservedLaunch(scope, _) => Some(*scope),
            _ => None,
        }
    }
}

/// One net the connection follows, and what has been asked of it: the
/// loaded net, or the net of an inner view (DESIGN §3.5). Each keeps its
/// own stamp, so a gap in one resyncs that one alone.
#[derive(Debug, Default)]
pub(crate) struct Followed {
    /// What the net process last said of it.
    pub(crate) mirror: Mirror,
    /// The id of the most recent `get_state` of it, while it is unanswered.
    awaiting_state: Option<String>,
    /// What came for it meanwhile that the stamp rule would have applied,
    /// oldest first, kept to be applied once the state is in (`held`).
    held: Vec<Held>,
    /// A whole state owed while the net is busy (`busy`): refused, or
    /// wanted and waiting for the busy time to end. Set, the net is
    /// syncing, and nothing else asks for its state meanwhile.
    owed: Option<Owed>,
    /// The places with a `get_place_tokens` in the air.
    paging: HashSet<PlaceId>,
    /// What came meanwhile of the nets inside it, oldest first, each by
    /// its nested id, for the counts of the tokens and the subnet places
    /// that hold them, kept as `held` is.
    held_inside: VecDeque<(String, InsideLine)>,
    /// The `get_token` answers of this generation, each until a change of
    /// its token that it does not hold is heard or a state of the net is
    /// installed.
    token_values: HashMap<TokenId, ReadValue>,
    /// The tokens with a `get_token` in the air, each asked once at a time;
    /// a change of one heard meanwhile marks its read
    /// ([`Pending::GetToken`]).
    fetching: HashSet<TokenId>,
    /// The tokens whose `get_token` failed in this generation, which are
    /// not asked again until a change of the token is heard or a state of
    /// the net is installed: the selection would otherwise ask every frame.
    unfetchable: HashSet<TokenId>,
    /// The tokens whose `get_token` a busy net refused, and when each may
    /// be asked again while it is still busy.
    values_owed: HashMap<TokenId, Owed>,
    /// The `distinct` answers of this generation, by key.
    distinct: HashMap<String, Vec<KeyValue>>,
    /// The stamp each key's `distinct` was last asked at, so that it is
    /// not asked twice for the same marking.
    distinct_asked: HashMap<String, u64>,
    /// The keys with a `distinct` in the air.
    distinct_fetching: HashSet<String>,
    /// The keys whose `distinct` is owed while the net is busy: refused, or
    /// asked of the connection's own accord and waiting.
    distinct_owed: BTreeMap<String, Owed>,
    /// The answer to the last `query` of this generation.
    query_answer: Option<QueryAnswer>,
    /// Whether the connection projects this net through a filter
    /// (`set_filter`, DESIGN §3.6); copied into every mirror installed.
    projected: bool,
    /// The id of the count read in the air under the projection.
    recounting: Option<String>,
    /// The counts fell into doubt again while that read was in the air.
    recount_again: bool,
    /// A count read that came ahead of the mirror, as an answer over a
    /// relay can: taken when the mirror reaches its stamp.
    parked: Option<wire::State>,
    /// Pages that came ahead of the mirror, as an answer over a relay can,
    /// by place: each installed when the mirror reaches its stamp. Its
    /// place stays in `paging` meanwhile.
    pages_ahead: HashMap<PlaceId, wire::PlaceTokens>,
    /// The id of the latest `set_filter` that gave this net a filter, so
    /// that only its refusal ends the projection.
    filter_request: Option<String>,
}

impl Followed {
    /// How many of `place`'s tokens the connection's filter lets through,
    /// while this net is projected; the tokens the mirror knows when no
    /// read has said.
    pub(crate) fn projected_matching(&self, place: PlaceId) -> Option<usize> {
        if !self.projected {
            return None;
        }
        let record = self.mirror.place(place)?;
        Some(record.matching.unwrap_or(record.tokens.len()))
    }

    /// Drops what came while a state was on its way: the state asked for
    /// now, or the read owed, reflects it.
    pub(crate) fn drop_held(&mut self) {
        self.held.clear();
        self.held_inside.clear();
    }

    /// Installs a whole state's mirror, which the projection carries over.
    fn install(&mut self, mut mirror: Mirror) {
        mirror.projected = self.projected;
        self.mirror = mirror;
        self.owed = None;
        self.paging.clear();
        self.recounting = None;
        self.recount_again = false;
        self.parked = None;
        self.pages_ahead.clear();
    }

    /// A token's full value, once `get_token` has answered for it.
    pub(crate) fn token_value(&self, token: TokenId) -> Option<&TokenValue> {
        self.token_values.get(&token).map(|read| &read.value)
    }

    /// Whether `get_token` failed for this token in this generation.
    pub(crate) fn token_unfetchable(&self, token: TokenId) -> bool {
        self.unfetchable.contains(&token)
    }

    /// The last `distinct` answer for `key`.
    pub(crate) fn distinct_answer(&self, key: &str) -> Option<&[KeyValue]> {
        self.distinct.get(key).map(Vec::as_slice)
    }

    /// Whether a whole state is on its way, or owed by a busy net.
    pub(crate) fn is_syncing(&self) -> bool {
        self.awaiting_state.is_some() || self.owed.is_some()
    }

    /// Forgets the token values: ids from another generation.
    fn forget_values(&mut self) {
        self.token_values.clear();
        self.fetching.clear();
        self.unfetchable.clear();
        self.values_owed.clear();
    }

    /// Forgets the `distinct` and `query` answers: they were about another
    /// generation.
    fn forget_answers(&mut self) {
        self.distinct.clear();
        self.distinct_asked.clear();
        self.distinct_fetching.clear();
        self.distinct_owed.clear();
        self.query_answer = None;
    }
}

/// A net in another process, as a Bevy resource: the remote source.
///
/// Insert one instead of a [`NetRes`](crate::NetRes), and the mirror builds
/// the view from the net process's state and keeps it with the process's
/// notifications:
///
/// ```no_run
/// # use bevy::prelude::*;
/// # use petritype_bevy::{PetritypePlugin, RemoteNet, ScriptedTransport};
/// # let (transport, _handle) = ScriptedTransport::new();
/// App::new()
///     .add_plugins((DefaultPlugins, PetritypePlugin))
///     .insert_resource(RemoteNet::connect(transport, None, serde_json::json!({})))
///     .run();
/// ```
///
/// Nothing happens at construction. On the first frame `describe` is sent;
/// the view is empty until the state arrives, a few frames later, and is
/// then built like any other. [`phase`](RemoteNet::phase) says how far it
/// has got.
///
/// Once it is live the controls drive it as they drive a net in process:
/// Fire and Repeat Fire send `fire`, Step sends `step`, Activate sends `start` and leaving it
/// `stop`, and Reset sends `reset`. A selected token's full value is
/// fetched with `get_token` ([`token_value`](RemoteNet::token_value)).
/// [`request`](RemoteNet::request) sends any other request by hand.
///
/// Inner nets are followed in *inner views* beside the loaded net
/// ([`open_inner`](RemoteNet::open_inner)), each with a mirror of its own;
/// the canvas shows one in place of the loaded net after
/// [`descend`](RemoteNet::descend). The methods that read "the net shown"
/// read the canvas's: the inner view it shows once that view's state is
/// in, the loaded net otherwise.
///
/// [`spawn`](RemoteNet::spawn) starts the net process itself and connects
/// to it over its pipes; dropping the resource closes the process's stdin,
/// which is how the protocol tells it to exit. With the `http` feature,
/// `connect_http` reaches a net already loaded on a petritype-server worker.
#[derive(Resource)]
pub struct RemoteNet {
    transport: Box<dyn Transport>,
    phase: Phase,
    wanted_net: Option<String>,
    params: Value,
    next_id: u64,
    pending: HashMap<String, Pending>,
    /// The requests in the air that wait for their firings, `wait: true`,
    /// by id: what an error to one may have come after
    /// ([`wire::ErrorBody::may_stand`]).
    waiting_for_ends: HashSet<String>,
    /// The loaded net, followed whatever the canvas shows.
    outer: Followed,
    /// The inner views open, by id (DESIGN §3.5).
    inner: BTreeMap<InnerViewId, Inner>,
    /// Inner views whose net is gone and that a presentation still holds:
    /// why it went, and how many holds are left.
    gone: BTreeMap<InnerViewId, (String, usize)>,
    /// The next inner view's id.
    next_view: u64,
    /// The inner views the canvas descended through, outermost first: it
    /// shows the last in place of the loaded net, after
    /// [`descend`](RemoteNet::descend), and holds every one, so that
    /// [`ascend`](RemoteNet::ascend) goes one level up.
    shown: Vec<InnerViewId>,
    /// Which net the canvas read when its epoch last moved (`None` the
    /// loaded net), and that net's generation.
    canvas_key: Option<Option<InnerViewId>>,
    canvas_generation: u64,
    /// Whole states the canvas has been given within the generation and the
    /// net it shows, for the epoch.
    sync: u64,
    log: VecDeque<String>,
    started: bool,
    runtime: Option<String>,
    runtime_version: Option<String>,
    /// What the control requests came to, for the driving systems.
    outcomes: Vec<Outcome>,
    /// Moves when something shown changes that the stamp does not say.
    revision: u64,
    /// What the status line says about the last descend or ascend.
    notice: Option<String>,
    /// Counts the outer touches of every inner view, for their stamps.
    touch_stamp: u64,
    /// The inspector's peeks into inner nets, by nested id.
    peeks: HashMap<String, PeekEntry>,
    /// The connection's projection: which net, through which filter, as
    /// last sent with `set_filter` (DESIGN §3.6).
    projection: Option<ConnectionFilter>,
    /// Whether the inner nets heard of are recorded for the history
    /// (`record`): off until the thumbnail's histories ask for it, while
    /// the viewer's recording is on.
    recording: bool,
    /// The inner nets recorded, by nested id.
    recorded: HashMap<String, Recorded>,
    /// What the frame's lines meant for the history of each net.
    tape: Vec<Taped>,
    /// The abandoned functions the frame's lines said went wrong as they
    /// ended, at any depth.
    late_errors: Vec<crate::abandoned::LateError>,
    /// The tape's entry for the notification being handled, once it moved
    /// a net.
    arriving: Option<usize>,
    /// The time the frame was given, by the app's real clock: what the wait
    /// before a busy net is asked again for a state is read against.
    now: Duration,
    /// Whether the last answer said the net is busy,
    /// until the next answer of the net or notification of it.
    busy: bool,
    /// Whether the view is read-only ([`ViewMode`](crate::ViewMode)), as
    /// the frame was given it: then nothing that changes the net is sent.
    read_only: bool,
    /// Whether the transport has been handed a wake.
    woken: bool,
    /// Whether the net process runs, by the line of the highest stamp read
    /// (`running`).
    believed: Believed,
    /// What the loaded net waits for, as the wire last told it: by a state
    /// read with nothing heard since it was asked that may change it, by an
    /// `execution_stopped` or by an `idle`; until a line that may change it
    /// ([`may_change_waiting`]).
    waiting: Option<ToldWait>,
    /// Whether a line that may change what the loaded net waits for has
    /// been heard since its state was last asked for, so that the state's
    /// `waiting` may be older than the mirror.
    waiting_moved: bool,
    /// What the viewer's log has yet to take: the connection's changes, the
    /// requests refused and the warnings met.
    notices: Within<Noted>,
    /// What is known of the instant the clock held says is next due.
    next_due: NextDue,
}

impl fmt::Debug for RemoteNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The transport is a trait object with nothing to show.
        f.debug_struct("RemoteNet")
            .field("phase", &self.phase)
            .field("wanted_net", &self.wanted_net)
            .field("pending", &self.pending)
            .field("generation", &self.outer.mirror.generation)
            .field("marking_stamp", &self.outer.mirror.marking_stamp)
            .field("inner", &self.inner.keys().collect::<Vec<_>>())
            .field("shown", &self.shown)
            .field("sync", &self.sync)
            .field("revision", &self.revision)
            .field("notice", &self.notice)
            .field("busy", &self.busy)
            .field("read_only", &self.read_only)
            .finish_non_exhaustive()
    }
}

impl RemoteNet {
    /// A connection over `transport` that will load `net`, or the first net
    /// the process describes if `None`, with `params` as its load
    /// parameters (a JSON object).
    ///
    /// Nothing is sent until the first frame. When the transport skips the
    /// handshake ([`Transport::skips_handshake`], as `HttpTransport` does),
    /// `net` and `params` are ignored: the far end already holds a loaded
    /// net, the connection starts at [`Syncing`](Phase::Syncing), and the
    /// first frame sends `get_state`.
    pub fn connect(transport: impl Transport, net: Option<&str>, params: Value) -> Self {
        let phase = if transport.skips_handshake() {
            Phase::Syncing
        } else {
            Phase::Describing
        };
        Self {
            transport: Box::new(transport),
            phase,
            wanted_net: net.map(str::to_string),
            params,
            next_id: 1,
            pending: HashMap::new(),
            waiting_for_ends: HashSet::new(),
            outer: Followed::default(),
            inner: BTreeMap::new(),
            gone: BTreeMap::new(),
            next_view: 1,
            shown: Vec::new(),
            canvas_key: None,
            canvas_generation: 0,
            sync: 0,
            log: VecDeque::new(),
            notices: Within::default(),
            started: false,
            runtime: None,
            runtime_version: None,
            outcomes: Vec::new(),
            revision: 0,
            notice: None,
            touch_stamp: 0,
            peeks: HashMap::new(),
            projection: None,
            recording: false,
            recorded: HashMap::new(),
            tape: Vec::new(),
            late_errors: Vec::new(),
            arriving: None,
            now: Duration::ZERO,
            busy: false,
            read_only: false,
            woken: false,
            believed: Believed::default(),
            waiting: None,
            waiting_moved: false,
            next_due: NextDue::default(),
        }
    }

    /// Spawns the net process with [`ChildTransport::spawn`] and connects
    /// to it; see [`connect`](RemoteNet::connect). Not on `wasm32`: a
    /// browser spawns no process.
    ///
    /// ```no_run
    /// use std::process::Command;
    /// use petritype_bevy::RemoteNet;
    ///
    /// let mut command = Command::new("uv");
    /// command.args(["run", "--directory", "../petritype", "python", "-m", "petritype.runner"]);
    /// command.args(["--module", "tests.protocol_nets.parcel_distribution"]);
    /// let remote = RemoteNet::spawn(command, Some("parcel-distribution"), serde_json::json!({}))
    ///     .expect("the runner starts");
    /// # drop(remote);
    /// ```
    ///
    /// # Errors
    ///
    /// When the process cannot be started. Anything that goes wrong once it
    /// has started, a net it does not carry or an early exit, closes the
    /// connection instead: [`phase`](RemoteNet::phase) says why.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn spawn(command: Command, net: Option<&str>, params: Value) -> io::Result<Self> {
        Ok(Self::connect(ChildTransport::spawn(command)?, net, params))
    }

    /// Attaches to a program that hosts its own net and listens at
    /// `address`, with [`TcpTransport::connect`]; see
    /// [`connect`](RemoteNet::connect). There is no handshake: the first
    /// frame sends `get_state`. Not on `wasm32`: a browser opens no socket.
    ///
    /// The program fires its net itself and answers reads only, so insert
    /// [`ViewMode::ReadOnly`](crate::ViewMode::ReadOnly) beside the
    /// connection:
    ///
    /// ```no_run
    /// use bevy::prelude::*;
    /// use petritype_bevy::{PetritypePlugin, RemoteNet, ViewMode};
    ///
    /// let remote = RemoteNet::attach("127.0.0.1:7878").expect("the program is listening");
    /// App::new()
    ///     .add_plugins((DefaultPlugins, PetritypePlugin))
    ///     .insert_resource(ViewMode::ReadOnly)
    ///     .insert_resource(remote)
    ///     .run();
    /// ```
    ///
    /// # Errors
    ///
    /// When nothing listens at the address. Anything that goes wrong once
    /// connected, the program exiting above all, closes the connection
    /// instead: [`phase`](RemoteNet::phase) says why.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn attach(address: impl std::net::ToSocketAddrs) -> io::Result<Self> {
        Ok(Self::connect(
            TcpTransport::connect(address)?,
            None,
            json!({}),
        ))
    }

    /// Connects to the net `net_id`, already loaded on a petritype-server
    /// worker at `server`, with [`HttpTransport::connect`] and the personal
    /// access token `token`; see [`connect`](RemoteNet::connect). There is
    /// no handshake: the first frame sends `get_state`.
    ///
    /// ```no_run
    /// use petritype_bevy::RemoteNet;
    ///
    /// let token = std::env::var("PETRITYPE_TOKEN").expect("a token in the environment");
    /// let remote = RemoteNet::connect_http(
    ///     "https://petritype.example",
    ///     "6f1c2d4e-8a90-4b1c-9d2e-3f4a5b6c7d8e",
    ///     &token,
    /// );
    /// # drop(remote);
    /// ```
    ///
    /// Nothing is sent at construction, so this cannot fail. A token the
    /// server refuses, a net that is not on a worker, or an event stream the
    /// server will not open closes the connection instead:
    /// [`phase`](RemoteNet::phase) says why. A token of scope `read` is
    /// enough to watch, to look inside inner nets and to project the net
    /// (the server keeps the filter for this connection alone); Step,
    /// Activate and Reset need `operate`.
    #[cfg(feature = "http")]
    pub fn connect_http(server: &str, net_id: &str, token: &str) -> Self {
        Self::connect(
            HttpTransport::connect(server, net_id, token),
            None,
            json!({}),
        )
    }

    /// Connects, from a page in a browser, to the net `net_id`, already
    /// loaded on a petritype-server worker whose API is at `api_origin`,
    /// with [`BrowserTransport::connect`] and the session cookie the
    /// browser holds for that origin; see [`connect`](RemoteNet::connect).
    /// There is no handshake: the first frame sends `get_state`.
    ///
    /// ```ignore
    /// let remote = RemoteNet::connect_browser(
    ///     "https://api.petritype.example",
    ///     "6f1c2d4e-8a90-4b1c-9d2e-3f4a5b6c7d8e",
    /// );
    /// ```
    ///
    /// Nothing is sent at construction, so this cannot fail. A session that
    /// has ended, a net that is not on a worker, or an event stream the
    /// server will not open closes the connection instead:
    /// [`phase`](RemoteNet::phase) says why. With the `browser` feature on
    /// `wasm32` only.
    #[cfg(all(feature = "browser", target_arch = "wasm32"))]
    pub fn connect_browser(api_origin: &str, net_id: &str) -> Self {
        Self::connect(
            BrowserTransport::connect(api_origin, net_id),
            None,
            json!({}),
        )
    }

    /// Where the connection is, as far as the net shown is concerned:
    /// [`Syncing`](Phase::Syncing) too while the canvas waits for the whole
    /// state of the inner net it descended into, or of the one it shows
    /// after a gap in it.
    pub fn phase(&self) -> &Phase {
        let waiting = self
            .shown
            .last()
            .and_then(|id| self.inner.get(id))
            .is_some_and(|view| !view.live || view.net.is_syncing());
        if self.phase == Phase::Live && waiting {
            SYNCING
        } else {
            &self.phase
        }
    }

    /// Whether the mirror of the net shown holds the net process's state
    /// and follows it.
    pub fn is_live(&self) -> bool {
        *self.phase() == Phase::Live
    }

    /// `the net is busy` while the last answer said the net is busy
    /// (`timeout` or `net_busy`): from that answer until the next answer of
    /// the net or notification of it arrives, a `heartbeat` aside, which
    /// counts what is reserved and in flight. An
    /// answer of the net is a success or a refusal with a code of its own; a
    /// refusal a relay could name only by its HTTP status leaves the busy
    /// time as it was. It is no failure of the net or of the connection:
    /// the state the connection has is kept, a read the net refused is
    /// asked again no sooner than five seconds after each refusal, or as
    /// soon as the busy time is over, no other read begins of the
    /// connection's own accord meanwhile, and a step, press, start or stop
    /// the net did not answer in time goes on, its notifications coming in
    /// their time.
    pub fn busy(&self) -> Option<&str> {
        (self.busy && !self.is_closed()).then_some(BUSY)
    }

    /// The connection's status as the status line, the inspector and a page
    /// word it: the phase's [`label`](Phase::label), and while the net is
    /// [`busy`](RemoteNet::busy) the words after it, `syncing, the net is
    /// busy`.
    pub fn status(&self) -> String {
        let label = self.phase().label();
        match self.busy() {
            Some(busy) => format!("{label}, {busy}"),
            None => label,
        }
    }

    /// Whether the connection refuses to send what would change the net:
    /// while the view is [`ViewMode::ReadOnly`](crate::ViewMode::ReadOnly),
    /// as the mirror's systems tell it at the start of every frame. Then
    /// [`request`](RemoteNet::request) sends no `step`, `start`, `stop`,
    /// `reset`, `inject`, `switch_on`, `switch_off`, `press` or `set_param`,
    /// whoever asks, and answers each with an error; reads, `query`,
    /// `distinct` and `set_filter` among them, go out as before.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Hands the transport the function that wakes the app's event loop
    /// when a line arrives ([`Transport::set_wake`]), which
    /// [`DrawOnChangePlugin`](crate::DrawOnChangePlugin) does for every
    /// connection it finds.
    pub fn set_wake(&mut self, wake: Wake) {
        self.transport.set_wake(wake);
        self.woken = true;
    }

    /// Whether the transport has been handed a wake
    /// ([`set_wake`](RemoteNet::set_wake)).
    pub fn has_wake(&self) -> bool {
        self.woken
    }

    /// Whether the connection waits on something that may change what is
    /// shown at a time of its own: a request sent and not yet answered, or
    /// a read a busy net refused, to be asked again at its time. An app
    /// that draws only on change keeps drawing while it waits, so that an
    /// answer a transport holds back for its notifications, and a wait that
    /// ends with no line arriving, are drawn in their time.
    pub fn is_waiting(&self) -> bool {
        !self.is_closed() && (!self.pending.is_empty() || self.owes_later())
    }

    /// The runtime behind the net, `"python"` or `"rust"`, once the process
    /// has said.
    pub fn runtime(&self) -> Option<&str> {
        self.outer
            .mirror
            .runtime
            .as_deref()
            .or(self.runtime.as_deref())
    }

    /// The runtime's version, if `describe` gave one.
    pub fn runtime_version(&self) -> Option<&str> {
        self.runtime_version.as_deref()
    }

    /// The name of the net shown, once its state has arrived: the loaded
    /// net's, or while the canvas shows an inner net, that net's name
    /// within its token (`cabin`).
    pub fn net_name(&self) -> Option<&str> {
        self.canvas().mirror.net_name.as_deref()
    }

    /// The loaded net's name, whichever net is shown.
    pub fn outer_net_name(&self) -> Option<&str> {
        self.outer.mirror.net_name.as_deref()
    }

    /// The inner net the canvas shows in place of the outer one, after
    /// [`descend`](RemoteNet::descend), or `None` while the outer net is.
    /// Set as soon as the descend is asked; the canvas switches to it when
    /// its state is in.
    pub fn address(&self) -> Option<&Address> {
        self.shown
            .last()
            .and_then(|id| self.inner.get(id))
            .map(|view| &view.address)
    }

    /// The template that built the inner net the canvas shows, when the
    /// runtime says.
    pub fn template(&self) -> Option<&str> {
        self.canvas_net()
            .and_then(|id| self.inner.get(&id))
            .and_then(|view| view.net.mirror.template.as_deref())
    }

    /// Where the canvas is, for the status line, while it shows an inner
    /// net: the outer net's name, then each step of the inner net's path,
    /// `transit > Depot/#17/cabin > Door/#3/luggage`, a subnet's by its
    /// place's name. Text the viewer builds from the steps, for display
    /// only. ASCII, since the bundled font has nothing else.
    pub fn breadcrumb(&self) -> Option<String> {
        self.shown.last().and_then(|&id| self.inner_breadcrumb(id))
    }

    /// What the last [`descend`](RemoteNet::descend) or
    /// [`ascend`](RemoteNet::ascend) came to, when there is something to
    /// say: why a descend did nothing (`descend waits for the inner net`),
    /// or why the canvas went back up by itself (`inner net gone: reset`);
    /// or why a projection was refused (`projection refused: ...`, DESIGN
    /// §3.6). Kept until the next descend or ascend.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Puts something on the status line, as a descend that did nothing
    /// does: why an inner window could not be opened.
    pub(crate) fn set_notice(&mut self, notice: String) {
        self.notice = Some(notice);
        self.revision += 1;
    }

    /// Why [`descend`](RemoteNet::descend) into `token`, in `place` of the
    /// net shown, would do nothing, or `None` if it would descend: the
    /// first net's, as a descend, the panel and a window would take it.
    pub fn descend_blocker(&self, place: PlaceId, token: TokenId) -> Option<String> {
        self.descend_net_blocker(place, token, 0)
    }

    /// Why a descend into the net numbered `net` (in the token's own
    /// order, from 0) of `token`, in `place` of the net shown, would do
    /// nothing, or `None` if it would descend.
    pub fn descend_net_blocker(
        &self,
        place: PlaceId,
        token: TokenId,
        net: usize,
    ) -> Option<String> {
        if !self.transport.addresses_inner_nets() {
            return Some(inner::CANNOT_NAME_INNER_NETS.to_string());
        }
        // A level the canvas asked for and does not show yet.
        if self.shown.last() != self.canvas_net().as_ref() {
            return Some(inner::WAITING.to_string());
        }
        self.inner_net_blocker(self.canvas_net(), place, token, net)
    }

    /// Shows the first net `token` holds (DESIGN §3.5) on the canvas, in
    /// place of the net shown, and returns whether it will: one level
    /// further down, whatever level the canvas is at.
    ///
    /// It opens an inner view of that net ([`open_inner_net`](RemoteNet::open_inner_net)),
    /// or holds the one already open, and the canvas switches to it once
    /// its state is in: at once if another presentation already holds it,
    /// otherwise when the answer to `get_state {nested_id}` arrives. The
    /// view is then rebuilt from that net and kept from its `nested`
    /// notifications; every read the canvas makes of it names it by its
    /// nested id, which stays the same as the outer token moves. The outer
    /// mirror, and the mirror of every level above, stays live meanwhile.
    /// Driving stays with the outer net: Step, Activate and Reset act on
    /// the whole net, as the protocol has them (§12.3).
    /// [`ascend`](RemoteNet::ascend) goes one level back up.
    ///
    /// It does nothing, and [`notice`](RemoteNet::notice) says why, when
    /// the transport cannot name an inner net
    /// ([`Transport::addresses_inner_nets`]), while the
    /// canvas waits for the state of the level it asked for last, before
    /// the connection is live, and for a token that holds no nets the
    /// mirror knows of; [`descend_blocker`](RemoteNet::descend_blocker)
    /// asks first.
    pub fn descend(&mut self, place: PlaceId, token: TokenId) -> bool {
        self.descend_net(place, token, 0)
    }

    /// [`descend`](RemoteNet::descend) into the net numbered `net` of the
    /// token, in its own order from 0, rather than the first.
    pub fn descend_net(&mut self, place: PlaceId, token: TokenId, net: usize) -> bool {
        if let Some(reason) = self.descend_net_blocker(place, token, net) {
            info!("not descending: {reason}");
            self.notice = Some(reason);
            self.revision += 1;
            return false;
        }
        let opened = self.open_inner_net(self.canvas_net(), place, token, net);
        self.descend_to(opened)
    }

    /// Why [`descend_subnet`](RemoteNet::descend_subnet) into the subnet
    /// of `place`, a place of the net the canvas shows, would do nothing,
    /// or `None` if it would descend (DESIGN §3.12).
    pub fn descend_subnet_blocker(&self, place: PlaceId) -> Option<String> {
        if !self.transport.addresses_inner_nets() {
            return Some(inner::CANNOT_NAME_INNER_NETS.to_string());
        }
        if self.shown.last() != self.canvas_net().as_ref() {
            return Some(inner::WAITING.to_string());
        }
        self.subnet_blocker(self.canvas_net(), place)
    }

    /// Shows the subnet of the subnet place `place` of the net shown on
    /// the canvas, one level further down, as
    /// [`descend_net`](RemoteNet::descend_net) shows a token's net, and
    /// returns whether it will (DESIGN §3.12).
    pub fn descend_subnet(&mut self, place: PlaceId) -> bool {
        if let Some(reason) = self.descend_subnet_blocker(place) {
            info!("not descending: {reason}");
            self.notice = Some(reason);
            self.revision += 1;
            return false;
        }
        let opened = self.open_subnet(self.canvas_net(), place);
        self.descend_to(opened)
    }

    /// The canvas goes one level down, to the view `opened` opened, once
    /// its state is in; or says why not.
    fn descend_to(&mut self, opened: Result<InnerViewId, String>) -> bool {
        match opened {
            Ok(id) => {
                info!(
                    "descending into {}",
                    self.inner
                        .get(&id)
                        .map(|view| path_text(&view.address.path))
                        .unwrap_or_default()
                );
                self.shown.push(id);
                self.notice = None;
                self.revision += 1;
                if self.inner.get(&id).is_some_and(|view| view.live) {
                    self.bump_canvas();
                }
                true
            }
            Err(reason) => {
                self.notice = Some(reason);
                self.revision += 1;
                false
            }
        }
    }

    /// Goes one level back up after [`descend`](RemoteNet::descend), to the
    /// net the canvas showed before it, and returns whether an inner net was
    /// shown. That net's mirror was kept live, so nothing is fetched: the
    /// view is rebuilt from it at once. The inner view left is closed
    /// unless another presentation holds it.
    pub fn ascend(&mut self) -> bool {
        let before = self.canvas_net();
        let Some(id) = self.shown.pop() else {
            return false;
        };
        self.notice = None;
        self.revision += 1;
        self.close_inner(id);
        if self.canvas_net() != before {
            self.bump_canvas();
        }
        true
    }

    /// The generation the mirror of the net shown holds: loads and resets
    /// in the net process, 0 before the first state; 1 for an inner net.
    pub fn generation(&self) -> u64 {
        self.canvas().mirror.generation
    }

    /// The marking stamp the mirror of the net shown has applied up to.
    pub fn marking_stamp(&self) -> u64 {
        self.canvas().mirror.marking_stamp
    }

    /// What the loaded net waits for, as the wire last told it (protocol
    /// §5 `waiting`) and nothing heard since may have changed, at `now`,
    /// the viewer's own time: told by a state, an `execution_stopped` or an
    /// `idle`. As the library has it, a wait for the clock, and one for a
    /// launch with something due beside it, is over once the clock reads the
    /// instant, since what is due can then launch. One whose instant had
    /// come as it was told holds, whatever the clock reads.
    pub(crate) fn waiting_at(&self, now: std::time::SystemTime) -> Option<NetWaits> {
        let told = self.waiting.as_ref()?;
        let waits = net_waits(&told.waiting);
        let come = waits
            .at
            .zip(self.outer.mirror.clock)
            .is_some_and(|(at, clock)| clock.reading(now) >= at);
        (told.came_due || !come).then_some(waits)
    }

    /// The reading of the net's clock now, as the connection carries it.
    fn reading_now(&self) -> Option<crate::clock::LaunchTime> {
        let clock = self.outer.mirror.clock?;
        Some(clock.reading(crate::clock::now()))
    }

    /// The clock the net goes by, its tree's: as the loaded net's last
    /// state told it, and each `clock`, `idle` and `execution_stopped`
    /// since; `None` before a state. It says nothing is next due from a line
    /// that may have made what was told untrue until one tells it again.
    pub(crate) fn clock(&self) -> Option<crate::clock::NetClock> {
        let clock = self.outer.mirror.clock?;
        Some(crate::clock::NetClock {
            next_due: clock.next_due.filter(|_| !self.next_due.in_doubt),
            ..clock
        })
    }

    /// The earliest instant anything is due in the net's tree as the wire
    /// last told it, whatever has been heard since: when the frame loop
    /// wakes, something of a net inside perhaps coming due then.
    pub(crate) fn next_due_told(&self) -> Option<crate::clock::LaunchTime> {
        self.outer.mirror.clock?.next_due
    }

    /// Whether this connection can move the net's clock: its transport
    /// carries `advance` and `set_clock_rate` ([`Transport::moves_clock`]),
    /// as a net process on pipes does, and a relay, which has no route for
    /// them, does not.
    pub fn moves_clock(&self) -> bool {
        self.transport.moves_clock()
    }

    /// The last heartbeat: the firings in flight and the abandoned
    /// functions in the whole tree, and the firing that has run longest.
    pub fn heartbeat(&self) -> Option<&Heartbeat> {
        self.outer.mirror.last_heartbeat.as_ref()
    }

    /// The net process's stderr, oldest first, with the connection's own
    /// notes among it (`stream gap: ...` when a relay lost part of the
    /// stream): the last thousand lines.
    pub fn log(&self) -> impl Iterator<Item = &str> {
        self.log.iter().map(String::as_str)
    }

    /// The abandoned functions that went wrong as they ended, as the last
    /// frame's `function_returned` lines told them with an `error`, the
    /// loaded net's and, through `nested`, any inner net's, whatever the
    /// connection follows: each once, as it arrived.
    pub(crate) fn late_errors(&self) -> &[crate::abandoned::LateError] {
        &self.late_errors
    }

    /// A number that moves whenever something the inspector or the status
    /// line shows changes and the marking stamp does not: the phase, a
    /// heartbeat, whether the process is running, a token's value arriving,
    /// an inner view opening, closing or being touched from outside, a
    /// peek's answer.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// A token's full value, once `get_token` has answered for it in this
    /// generation of the net shown, until a change of the token is heard or
    /// a state of the net is installed.
    pub fn token_value(&self, token: TokenId) -> Option<&TokenValue> {
        self.canvas().token_value(token)
    }

    /// Asks for a token of the net shown's full value with `get_token`,
    /// unless it is known already, already asked for, already refused in
    /// this generation, the connection is not live, or the net is
    /// [`busy`](RemoteNet::busy). The answer is read by
    /// [`token_value`](RemoteNet::token_value).
    pub fn fetch_token(&mut self, token: TokenId) {
        if !self.is_live() {
            return;
        }
        self.fetch_token_in(self.canvas_scope(), token);
    }

    /// The values `key` takes over the whole net shown, as the last
    /// `distinct` answered in this generation, or `None` before one has.
    /// [`NetView::distinct`](crate::NetView::distinct) adds the values of
    /// the tokens the mirror knows that arrived since.
    pub fn distinct_answer(&self, key: &str) -> Option<&[KeyValue]> {
        self.canvas().distinct_answer(key)
    }

    /// Asks for the values `key` takes over the whole net shown with
    /// `distinct` (protocol §13.3), unless one is in the air, it was asked
    /// already at this marking stamp, or the connection is not live. The
    /// answer is read by [`distinct_answer`](RemoteNet::distinct_answer).
    /// It is asked by hand: it goes while the net is busy too, and one a
    /// busy net refused is asked again no sooner than five seconds after,
    /// or once the busy time is over.
    ///
    /// The mirror knows every token's keys only when it knows every token;
    /// a place holding more than its state listed (DESIGN §4.3) is why this
    /// exists. The filter bar asks once per key when it opens.
    pub fn fetch_distinct(&mut self, key: &str) {
        self.ask_distinct(key, true);
    }

    /// [`fetch_distinct`](RemoteNet::fetch_distinct), asked by hand (the
    /// filter bar opening) or of the connection's own accord (the net shown
    /// changing under the open bar). One of its own accord waits while the
    /// net is busy, and goes once the busy time is over.
    pub(crate) fn ask_distinct(&mut self, key: &str, by_hand: bool) {
        if !self.is_live() {
            return;
        }
        let scope = self.canvas_scope();
        let (now, busy) = (self.now, self.busy);
        let net = self.canvas();
        let stamp = net.mirror.marking_stamp;
        if net.distinct_fetching.contains(key) || net.distinct_asked.get(key) == Some(&stamp) {
            return;
        }
        let owed = net.distinct_owed.get(key).copied();
        if !by_hand && !owed.map_or(!busy, |owed| owed.due(now, busy)) {
            if owed.is_none()
                && let Some(net) = self.followed_mut(scope)
            {
                net.distinct_owed.insert(key.to_string(), Owed::Free);
            }
            return;
        }
        self.send_distinct(scope, key);
    }

    /// Sends `distinct` for `key` of one net, whatever was asked before.
    fn send_distinct(&mut self, scope: Scope, key: &str) {
        let Some(net) = self.followed(scope) else {
            return;
        };
        let (stamp, generation) = (net.mirror.marking_stamp, net.mirror.generation);
        let pending = Pending::Distinct(scope, key.to_string(), generation);
        let params = self.addressed(scope, json!({ "key": key }));
        if self.send_quietly("distinct", params, pending).is_some()
            && let Some(net) = self.followed_mut(scope)
        {
            net.distinct_owed.remove(key);
            net.distinct_fetching.insert(key.to_string());
            net.distinct_asked.insert(key.to_string(), stamp);
        }
    }

    /// Whether the mirror knows every token of the net shown: no place
    /// holds more than its state or its last page listed. Until it does,
    /// what the mirror says of keys is about the tokens it knows.
    pub fn knows_every_token(&self) -> bool {
        !self.canvas().mirror.is_partial()
    }

    /// Asks for every token of the net shown that `query` keeps, with
    /// `query` (protocol §13.3): its filter, and beside it its places and
    /// prefix, each when it has one, the first `token_limit` matches
    /// listed; the answer replaces [`query_answer`](RemoteNet::query_answer).
    /// Nothing is sent before the connection is live.
    pub fn query(&mut self, query: &Query, token_limit: usize) {
        if !self.is_live() {
            return;
        }
        let scope = self.canvas_scope();
        let pending = Pending::Query(scope, self.canvas().mirror.generation);
        let mut params = self.canvas().mirror.query_json(query);
        params.insert("token_limit".into(), json!(token_limit));
        let params = self.addressed(scope, Value::Object(params));
        self.send_quietly("query", params, pending);
    }

    /// The answer to the last [`query`](RemoteNet::query) of this
    /// generation of the net shown, in its ids.
    pub fn query_answer(&self) -> Option<&QueryAnswer> {
        self.canvas().query_answer.as_ref()
    }

    /// Projects the net the canvas shows through `query` on the
    /// connection (`set_filter`, protocol §13.4), so that the process
    /// stops sending what the tokens it hides are, or ends the projection
    /// with `None`. The token filter's `projected` switch calls it every
    /// frame ([`TokenFilter`](crate::TokenFilter), DESIGN §3.6).
    ///
    /// A new query sends `set_filter {filter?, places?, prefix?}`, naming
    /// an inner net shown by its nested id, then a whole `get_state`, which
    /// lists only the tokens the filter lets through, each place with its
    /// true `count` and its `matching`; the mirror is replaced and the view
    /// rebuilt, so a hidden token has no entity. Ending it sends
    /// `set_filter` with none of them, then a whole `get_state`, which
    /// brings the hidden tokens back. When the canvas changes net, the old net's projection ends and
    /// the new one's begins. The same filter again sends nothing. Nothing
    /// is projected over a transport that cannot
    /// ([`Transport::sets_filters`]), before the net's first state, or
    /// while the canvas shows a net from the history (DESIGN §3.14).
    ///
    /// While a net is projected the mirror keeps its counts true: a
    /// `hidden` moves its place's count and the stamp, and an `added` or
    /// `removed` no firing in flight explains (a token crossing the
    /// filter), or a firing whose lists are shorter than its arcs (hidden
    /// tokens taken or placed), is followed by a `get_state {token_limit:
    /// 0}` whose counts replace the mirror's.
    ///
    /// A `set_filter` the far end refuses (a relay may refuse a filter that
    /// names a net parameter, which it cannot evaluate) leaves the net unprojected, its
    /// counts the view filter's, and says why on the status line
    /// ([`notice`](RemoteNet::notice)) and in the [`log`](RemoteNet::log);
    /// the same filter is not sent again, a change of it is. A relay's
    /// word that it no longer holds the projection (its stream's
    /// `projection`, DESIGN §3.6) sets it again, and a filter it still
    /// holds at an address not projected is cleared.
    pub fn project(&mut self, query: Option<&Query>) {
        let scope = self.canvas_scope();
        // A net shown from the history is drawn from what the history kept,
        // and nothing is asked of it (DESIGN §3.14).
        let kept = matches!(scope, Scope::Inner(id) if self.is_kept(id));
        let usable = self.transport.sets_filters()
            && matches!(self.phase, Phase::Live | Phase::Syncing)
            && self.outer.mirror.generation > 0
            && !kept;
        let wanted = query.filter(|_| usable).map(|query| ConnectionFilter {
            scope,
            nested_id: self.nested_id_of(scope),
            query: query.clone(),
        });
        if wanted == self.projection {
            return;
        }
        let old = self.projection.take();
        // The net projected before, if it is not the one to project now,
        // drops the filter: if it is still followed it shows every token
        // again, its hidden tokens read back; if its view went without
        // saying so, the far end is told by its nested id. The same net is
        // simply given the new filter.
        if let Some(was) = old
            && wanted.as_ref().is_none_or(|now| now.scope != was.scope)
        {
            if self.followed(was.scope).is_some() {
                let params = self.addressed(was.scope, json!({}));
                self.send_quietly("set_filter", params, Pending::SetFilter(was.scope, false));
                if let Some(net) = self.followed_mut(was.scope) {
                    net.projected = false;
                    net.mirror.projected = false;
                    net.filter_request = None;
                }
                self.resync(was.scope);
            } else {
                self.drop_filter(&was);
            }
        }
        if let Some(ConnectionFilter {
            scope: now, query, ..
        }) = &wanted
            && let Some(json) = self.followed(*now).map(|net| net.mirror.query_json(query))
        {
            let params = self.addressed(*now, Value::Object(json));
            let sent = self.send_quietly("set_filter", params, Pending::SetFilter(*now, true));
            if let Some(net) = self.followed_mut(*now) {
                net.projected = true;
                net.mirror.projected = true;
                net.filter_request = sent;
            }
            self.resync(*now);
        }
        self.projection = wanted;
        self.revision += 1;
    }

    /// The nested id of a net the connection follows: none for the loaded
    /// net, or for an inner view that is gone.
    fn nested_id_of(&self, scope: Scope) -> Option<String> {
        match scope {
            Scope::Outer => None,
            Scope::Inner(id) => self
                .inner
                .get(&id)
                .map(|view| view.address.nested_id.clone()),
        }
    }

    /// Tells the far end to drop the filter of a projection whose inner
    /// view has gone, by the nested id it was set with: `set_filter
    /// {nested_id}` without a filter. Without it a net process keeps the
    /// filter for the life of the connection, and a relay for as long as
    /// the stream is open and an hour more, so a later view of the same
    /// net, unprojected, would be read through it. Nothing is read back:
    /// nothing follows that net.
    pub(crate) fn drop_filter(&mut self, was: &ConnectionFilter) {
        if let Some(nested_id) = &was.nested_id {
            self.send_quietly(
                "set_filter",
                json!({ "nested_id": nested_id }),
                Pending::SetFilter(was.scope, false),
            );
        }
    }

    /// Whether the connection projects the net the canvas shows through a
    /// filter ([`project`](RemoteNet::project)).
    pub fn is_projected(&self) -> bool {
        self.canvas().projected
    }

    /// Whether this connection can project a net at all: its transport
    /// takes `set_filter` ([`Transport::sets_filters`]), as a net process
    /// on pipes does, and petritype-server, which keeps a filter per
    /// client.
    pub fn can_project(&self) -> bool {
        self.transport.sets_filters()
    }

    /// Counts one net again, with `get_state {token_limit: 0}`: a projected
    /// net whose counts fell into doubt, or a net told a firing failed out
    /// of time, whose state says whether its function was abandoned. Not
    /// while a whole state is on its way, which will say; one such read in
    /// the air per net, and another after it if doubt came meanwhile.
    fn recount(&mut self, scope: Scope) {
        let Some(net) = self.followed_mut(scope) else {
            return;
        };
        if net.is_syncing() {
            return;
        }
        if net.recounting.is_some() {
            net.recount_again = true;
            return;
        }
        let params = self.addressed(scope, json!({ "token_limit": 0 }));
        if let Some(id) = self.send_quietly("get_state", params, Pending::Recount(scope))
            && let Some(net) = self.followed_mut(scope)
        {
            net.recounting = Some(id);
            net.recount_again = false;
        }
    }

    /// A count read answered: every place's count and `matching`, and the
    /// net's abandoned functions, are taken from it, when it reflects the
    /// mirror's stamp, as on a pipe it does (every line before the answer
    /// is applied, none after it is). A
    /// read ahead of the mirror, as over a relay, whose answer can overtake
    /// the stream, is kept until the mirror reaches its stamp and taken
    /// then (`apply_state`). A read behind it, or doubt since it was asked,
    /// counts again.
    fn on_recount(&mut self, scope: Scope, id: &str, outcome: Result<Value, wire::ErrorBody>) {
        let Some(net) = self.followed_mut(scope) else {
            return;
        };
        if net.recounting.as_deref() != Some(id) {
            return;
        }
        net.recounting = None;
        let again = std::mem::take(&mut net.recount_again);
        let state = match outcome
            .map_err(|error| error.to_string())
            .and_then(|result| wire::decode::<wire::State>("get_state", result))
        {
            Ok(state) => state,
            Err(error) => {
                warned!("counting a net again failed: {error}");
                return;
            }
        };
        if net.is_syncing() {
            return;
        }
        if state.marking_stamp > net.mirror.marking_stamp {
            // Over a relay the answer can overtake the stream: it waits for
            // the mirror to reach its stamp. Every doubt so far came at a
            // stamp it reflects.
            net.parked = Some(state);
            return;
        }
        let current = state.marking_stamp == net.mirror.marking_stamp;
        if current && net.mirror.reconcile(&state) {
            self.revision += 1;
        }
        if !current || again {
            self.recount(scope);
        }
    }

    /// A `set_filter` that gave a net a filter was refused. If it was the
    /// latest for that net, the net is not projected: its counts are the
    /// view filter's, the whole state read after it comes back unfiltered
    /// (it was sent after the `set_filter`, and over HTTP waits for its
    /// answer), and the status line and the log say why. The projection
    /// stays asked for, so that the same filter is not sent again every
    /// frame; a change of it is sent, and stands or falls on its own.
    fn on_filter_refused(&mut self, scope: Scope, id: &str, error: &wire::ErrorBody) {
        warned!("`set_filter` failed: {error}");
        let Some(net) = self.followed_mut(scope) else {
            return;
        };
        if net.filter_request.as_deref() != Some(id) {
            return;
        }
        net.filter_request = None;
        net.projected = false;
        net.mirror.projected = false;
        let reason = format!("projection refused: {}", error.message);
        self.log_line(reason.clone());
        self.set_notice(reason);
    }

    /// A relay's word, as a stream opened with this connection's client id
    /// begins, on every filter it holds for this client on the net
    /// (`projection`, DESIGN §3.6). A filter at an address this connection
    /// does not project is stale (a restart or a lapse while the stream was
    /// closed left it there, or a clear never arrived) and is cleared at
    /// once ([`clear_held`](RemoteNet::clear_held)), whether or not the
    /// connection projects anything. Then, when the address it projects has
    /// no filter, or another, the relay has lost the projection: it is set
    /// again, and the net's state read again through it, superseding the
    /// read the stream's reopen asked for; an inner net's waits while the
    /// net is busy, as the reopen's does. The clears go first, so that
    /// every read after them, which waits for them, sees the right filters.
    fn on_projection(&mut self, held: &[HeldFilter]) {
        // The projection standing on this connection, if any: its net, its
        // address and its members as sent. One refused is not standing.
        let ours = self.projection.clone().and_then(|projection| {
            let net = self
                .followed(projection.scope)
                .filter(|net| net.projected)?;
            let json = net.mirror.query_json(&projection.query);
            Some((projection.scope, projection.nested_id, json))
        });
        let address = ours.as_ref().map(|(_, nested_id, _)| nested_id.as_deref());
        let mut stale: Vec<Option<&str>> = Vec::new();
        for entry in held {
            let at = entry.nested_id.as_deref();
            if Some(at) != address && !stale.contains(&at) {
                stale.push(at);
            }
        }
        let reread: Vec<Scope> = stale
            .into_iter()
            .flat_map(|at| self.clear_held(at))
            .collect();
        if let Some((scope, nested_id, json)) = ours
            && !held
                .iter()
                .any(|entry| entry.nested_id == nested_id && entry.projection() == json)
        {
            info!("the relay no longer holds the projection: setting it again");
            self.log_line("projection set again: the relay no longer held it".to_string());
            let params = self.addressed(scope, Value::Object(json));
            let sent = self.send_quietly("set_filter", params, Pending::SetFilter(scope, true));
            if let Some(net) = self.followed_mut(scope) {
                net.filter_request = sent;
            }
            self.resync_of_its_own(scope);
        }
        for scope in reread {
            if scope != Scope::Outer || matches!(self.phase, Phase::Live | Phase::Syncing) {
                self.resync_of_its_own(scope);
            }
        }
    }

    /// Tells the relay to drop a filter it holds for this client at an
    /// address this connection does not project: `set_filter {nested_id}`
    /// for an inner net, `set_filter {}` for the loaded net, sent quietly,
    /// as [`drop_filter`](RemoteNet::drop_filter) sends one. Returns the
    /// nets this connection follows at that address, to be read again
    /// whole once every filter is sent: the stream's reopen asked for their
    /// state before the relay's word came, and so perhaps through the
    /// filter. A net not followed is not read.
    fn clear_held(&mut self, nested_id: Option<&str>) -> Vec<Scope> {
        let (params, named, scopes) = match nested_id {
            None => (json!({}), "the loaded net".to_string(), vec![Scope::Outer]),
            Some(id) => (
                json!({ "nested_id": id }),
                format!("inner net {id}"),
                self.inner
                    .iter()
                    .filter(|(_, view)| view.address.nested_id == id)
                    .map(|(&view, _)| Scope::Inner(view))
                    .collect(),
            ),
        };
        info!("the relay holds a filter on {named} this connection does not project: clearing it");
        self.log_line(format!(
            "projection cleared: the relay still held one on {named}"
        ));
        // Filed under a net followed there, or the loaded net: the answer
        // to a clear is only logged.
        let scope = scopes.first().copied().unwrap_or(Scope::Outer);
        self.send_quietly("set_filter", params, Pending::SetFilter(scope, false));
        scopes
    }

    /// Sends one request and returns its id.
    ///
    /// The mirror follows what it causes: notifications are applied as
    /// they come, whoever asked. The answer to `get_state`,
    /// `get_place_tokens` (for a place of the net) and `get_token` is read
    /// as the mirror's own, and the answer to `step`, `start`, `stop`,
    /// `reset` and `press` as the controls' own, exactly as if they had
    /// sent it; any
    /// other answer is logged at debug level, and an error at warning
    /// level; a refusal of a request that would change the net, with the
    /// runner's code and words, is kept in the [`log`](RemoteNet::log) too,
    /// as `refused`, or as `failed` for an error after which the change
    /// stands or may (`key_failed`, `net_function_failed`, `internal`).
    ///
    /// While the canvas shows an inner net ([`descend`](RemoteNet::descend)),
    /// a `get_state`, `get_place_tokens` or `get_token` that names no net is
    /// sent with the shown net's `nested_id`, and one that names another net
    /// is answered as any other request is, never as the mirror's.
    ///
    /// # Errors
    ///
    /// When the transport cannot send, which also closes the connection.
    pub fn request(&mut self, method: &str, params: Value) -> Result<String, TransportError> {
        let scope = self.canvas_scope();
        let is_read = matches!(
            method,
            "get_state" | "get_place_tokens" | "get_token" | "distinct" | "query"
        );
        let reads_shown = is_read && self.names_shown(&params);
        let names_none = params.get("nested_id").is_none() && params.get("path").is_none();
        let params = if reads_shown && names_none {
            self.addressed(scope, params)
        } else {
            params
        };
        let generation = self.canvas().mirror.generation;
        let pending = match method {
            _ if is_read && !reads_shown => Pending::Other(method.to_string()),
            "distinct" => match params["key"].as_str() {
                Some(key) => Pending::Distinct(scope, key.to_string(), generation),
                None => Pending::Other(method.to_string()),
            },
            "query" => Pending::Query(scope, generation),
            "get_state" => Pending::GetState(scope),
            "get_place_tokens" => {
                let name = params["place"]
                    .as_str()
                    .map(|place| wire::PlaceName::of(place, params["port"].as_str()));
                match name.map(|name| self.canvas().mirror.resolve_name(&name)) {
                    Some(Ok(place)) => Pending::GetPlaceTokens(scope, place),
                    _ => Pending::Other(method.to_string()),
                }
            }
            "get_token" => match params["id"].as_str().map(str::parse::<u64>) {
                Some(Ok(id)) => Pending::GetToken {
                    scope,
                    token: TokenId::new(id),
                    generation,
                    heard: Heard::default(),
                },
                _ => Pending::Other(method.to_string()),
            },
            "fire" | "step" => Pending::Launch(method.to_string()),
            "start" => Pending::Start,
            "stop" => Pending::Stop,
            "reset" => Pending::Reset,
            "advance" | "set_clock_rate" => Pending::Clock(method.to_string()),
            "press" => Pending::Press(params["control"].as_str().unwrap_or_default().to_string()),
            other => Pending::Other(other.to_string()),
        };
        let is_state = matches!(pending, Pending::GetState(_));
        let fetching = match pending {
            Pending::GetToken { token, .. } => Some(token),
            _ => None,
        };
        let distinct = match &pending {
            Pending::Distinct(_, key, _) => Some(key.clone()),
            _ => None,
        };
        let id = self.send(method, params, pending)?;
        if is_state && scope == Scope::Outer {
            self.waiting_moved = false;
        }
        if let Some(net) = self.followed_mut(scope) {
            if is_state {
                net.awaiting_state = Some(id.clone());
                net.drop_held();
            }
            if let Some(token) = fetching {
                net.fetching.insert(token);
            }
            if let Some(key) = distinct {
                net.distinct_fetching.insert(key);
            }
        }
        Ok(id)
    }

    /// Sends `launch {transition}` for the oldest reservation of
    /// `transition` (protocol §6.3): in the loaded net, or for `Some` in the
    /// net of that inner view, named by its nested id as `inject` takes it
    /// (§12.3). It is answered as a named `fire`, what it launched coming
    /// as its notifications; a refusal comes back as
    /// [`Outcome::ReservedLaunchError`], and is kept in the
    /// [`log`](RemoteNet::log) as any refused change is.
    ///
    /// # Errors
    ///
    /// When the net named has no such transition, the view is read-only or
    /// shows its net from the history, or the transport cannot send, which
    /// also closes the connection.
    pub(crate) fn launch(
        &mut self,
        within: Option<InnerViewId>,
        transition: TransitionId,
    ) -> Result<String, TransportError> {
        let scope = within.map_or(Scope::Outer, Scope::Inner);
        let name = self
            .followed(scope)
            .and_then(|net| net.mirror.transition(transition))
            .map(|known| known.name.clone())
            .ok_or_else(|| {
                TransportError(format!(
                    "not sent: `launch` names a transition the net does not have ({transition:?})"
                ))
            })?;
        let params = self.addressed(scope, json!({ "transition": name }));
        self.send("launch", params, Pending::ReservedLaunch(scope, name))
    }

    /// Takes the control outcomes `wanted` picks, oldest first, leaving
    /// the rest for the system they belong to.
    pub(crate) fn take_outcomes(&mut self, wanted: impl Fn(&Outcome) -> bool) -> Vec<Outcome> {
        self.outcomes
            .extract_if(.., |outcome| wanted(outcome))
            .collect()
    }

    /// The loaded net, followed whatever the canvas shows.
    pub(crate) fn outer(&self) -> &Followed {
        &self.outer
    }

    /// What the canvas reads: the inner view it shows once that view's
    /// state is in, the loaded net otherwise.
    /// The id the loaded net gives its transition `name`, if it has one: a
    /// firing an answer names of the loaded net's own.
    pub(crate) fn outer_transition(&self, name: &str) -> Option<petritype::TransitionId> {
        self.outer.mirror.transition_id(name).ok()
    }

    pub(crate) fn canvas(&self) -> &Followed {
        self.canvas_net()
            .and_then(|id| self.inner.get(&id))
            .map_or(&self.outer, |view| &view.net)
    }

    /// The inner view the canvas reads, if it reads one: the deepest level
    /// it descended to whose state is in.
    pub(crate) fn canvas_net(&self) -> Option<InnerViewId> {
        self.shown
            .iter()
            .rev()
            .find(|id| self.inner.get(id).is_some_and(|view| view.live))
            .copied()
    }

    /// The scope of the net the canvas reads.
    fn canvas_scope(&self) -> Scope {
        self.canvas_net().map_or(Scope::Outer, Scope::Inner)
    }

    /// One net the connection follows.
    pub(crate) fn followed(&self, scope: Scope) -> Option<&Followed> {
        match scope {
            Scope::Outer => Some(&self.outer),
            Scope::Inner(id) => self.inner.get(&id).map(|view| &view.net),
        }
    }

    fn followed_mut(&mut self, scope: Scope) -> Option<&mut Followed> {
        match scope {
            Scope::Outer => Some(&mut self.outer),
            Scope::Inner(id) => self.inner.get_mut(&id).map(|view| &mut view.net),
        }
    }

    /// Whether a net's mirror holds its state: the connection is live for
    /// the loaded net, the inner view's state is in for an inner one.
    fn holds_state(&self, scope: Scope) -> bool {
        match scope {
            Scope::Outer => self.phase == Phase::Live,
            Scope::Inner(id) => self.inner.get(&id).is_some_and(|view| view.live),
        }
    }

    /// Whole-state fetches the canvas has been given, for the epoch.
    pub(crate) fn sync(&self) -> u64 {
        self.sync
    }

    /// The canvas reads a whole net afresh: another net, or a state of the
    /// one it read. The epoch moves: `sync` counts on within a generation
    /// of one net and across a change of net (an inner net's generation is
    /// 1, as the loaded net's may be), and starts again at 1 in a new
    /// generation of the same net.
    fn bump_canvas(&mut self) {
        let net = self.canvas_net();
        let generation = self.canvas().mirror.generation;
        let same_net = self.canvas_key == Some(net);
        let same_generation = generation == self.canvas_generation;
        self.sync = if (same_generation || !same_net) && self.sync > 0 {
            self.sync + 1
        } else {
            1
        };
        self.canvas_key = Some(net);
        self.canvas_generation = generation;
        self.revision += 1;
    }

    /// The events of the net shown the view has not drained, oldest first.
    pub(crate) fn drain_events(&mut self) -> Vec<petritype::Event> {
        let scope = self.canvas_scope();
        self.followed_mut(scope)
            .map(|net| std::mem::take(&mut net.mirror.events))
            .unwrap_or_default()
    }

    /// The tokens of the net shown whose counts changed with no event of
    /// their own, for the view to read again.
    pub(crate) fn drain_touched(&mut self) -> Vec<TokenId> {
        let scope = self.canvas_scope();
        self.followed_mut(scope)
            .map(|net| std::mem::take(&mut net.mirror.touched))
            .unwrap_or_default()
    }

    /// Forgets the events and count changes of every net the canvas does
    /// not read, at the start of a frame: the presentations that draw an
    /// inner view read its events in the frame they were applied, without
    /// draining them (`inner_events`), and nothing reads the outer net's
    /// while the canvas shows an inner one.
    ///
    /// The subnets' activity of every net is the frame's alone, read by
    /// whatever draws it in the frame it came (DESIGN §3.12).
    fn forget_unread_events(&mut self) {
        let canvas = self.canvas_scope();
        if canvas != Scope::Outer {
            self.outer.mirror.events.clear();
            self.outer.mirror.touched.clear();
        }
        self.outer.mirror.subnet_activity.clear();
        for (&id, view) in &mut self.inner {
            if canvas != Scope::Inner(id) {
                view.net.mirror.events.clear();
                view.net.mirror.touched.clear();
            }
            view.net.mirror.subnet_activity.clear();
        }
    }

    /// Writes one request line and remembers what it was for. A failure
    /// closes the connection.
    fn send(
        &mut self,
        method: &str,
        params: Value,
        pending: Pending,
    ) -> Result<String, TransportError> {
        // A read-only view changes nothing, whoever asks.
        if self.read_only && changes_net(method) {
            return Err(TransportError(format!(
                "not sent: `{method}` would change the net, and the view is read-only"
            )));
        }
        // Nothing is asked of a net shown from the history: it may be gone,
        // and what is drawn of it is what the history kept (DESIGN §3.14).
        if let Some(Scope::Inner(view)) = pending.scope()
            && self.is_kept(view)
        {
            return Err(TransportError(format!(
                "not sent: `{method}` of a net shown from the history"
            )));
        }
        let id = self.next_id.to_string();
        self.next_id += 1;
        if params.get("wait") == Some(&Value::Bool(true)) {
            self.waiting_for_ends.insert(id.clone());
        }
        let line = json!({ "id": id, "method": method, "params": params }).to_string();
        if let Err(error) = self.transport.send(&line) {
            self.close(format!("could not send `{method}`: {error}"));
            return Err(error);
        }
        self.pending.insert(id.clone(), pending);
        Ok(id)
    }

    /// Sends a request whose failure needs nothing more than the close
    /// [`send`](RemoteNet::send) already made.
    fn send_quietly(&mut self, method: &str, params: Value, pending: Pending) -> Option<String> {
        self.send(method, params, pending).ok()
    }

    /// `params` naming one net: with its nested id for an inner view's.
    fn addressed(&self, scope: Scope, mut params: Value) -> Value {
        if let (Scope::Inner(id), Value::Object(map)) = (scope, &mut params)
            && let Some(view) = self.inner.get(&id)
        {
            map.insert(
                "nested_id".into(),
                Value::String(view.address.nested_id.clone()),
            );
        }
        params
    }

    /// Whether the params of a read name the net shown: none names it, as
    /// does the nested id or path of the inner net the canvas shows, and
    /// the empty path, which names the loaded net, while the canvas shows
    /// that. A path is compared step by step; one that does not read as a
    /// list of steps names no net shown.
    fn names_shown(&self, params: &Value) -> bool {
        let nested_id = params.get("nested_id").and_then(Value::as_str);
        let path = match params.get("path") {
            None | Some(Value::Null) => None,
            Some(path) => Some(serde_json::from_value::<Vec<PathStep>>(path.clone()).ok()),
        };
        let address = self
            .canvas_net()
            .and_then(|id| self.inner.get(&id))
            .map(|view| &view.address);
        match (address, nested_id, path) {
            (_, None, None) => true,
            (None, None, Some(Some(path))) => path.is_empty(),
            (Some(address), Some(id), None) => id == address.nested_id,
            (Some(address), None, Some(Some(path))) => path == address.path,
            _ => false,
        }
    }

    /// Asks for the whole state of one net; only the answer to the most
    /// recent ask counts. A state a busy net owes is asked at its time and
    /// not before, whatever else asks for it meanwhile.
    fn fetch_state(&mut self, scope: Scope) {
        if self.followed(scope).is_some_and(|net| net.owed.is_some()) {
            return;
        }
        let params = self.addressed(scope, json!({}));
        if let Some(id) = self.send_quietly("get_state", params, Pending::GetState(scope))
            && let Some(net) = self.followed_mut(scope)
        {
            net.awaiting_state = Some(id);
            // What came before this read, it reflects.
            net.drop_held();
            if scope == Scope::Outer {
                self.waiting_moved = false;
                self.next_due.moved_since_asked = false;
            }
        }
    }

    /// A gap in one net: the loaded net's takes the connection back to
    /// [`Syncing`](Phase::Syncing); an inner net's resyncs that view alone.
    fn resync(&mut self, scope: Scope) {
        if scope == Scope::Outer {
            self.set_phase(Phase::Syncing);
        }
        self.fetch_state(scope);
    }

    /// Asks for a token's full value in one net, unless it is known
    /// already, asked for, refused in this generation, or the net's state
    /// is not in. The selection asks every frame: while the net is busy a
    /// token's first ask goes, a person having selected it, and one a busy
    /// net refused waits five seconds, or for the busy time to be over, so
    /// that a busy net is not asked faster for being busy. The connection
    /// asks it of its own accord only while it handles an event that moves
    /// the net, which has ended the busy time.
    fn fetch_token_in(&mut self, scope: Scope, token: TokenId) {
        if !self.holds_state(scope) {
            return;
        }
        let (now, busy) = (self.now, self.busy);
        let Some(net) = self.followed(scope) else {
            return;
        };
        if net.token_values.contains_key(&token)
            || net.fetching.contains(&token)
            || net.unfetchable.contains(&token)
            || !busy::may_ask_for_a_person(net.values_owed.get(&token).copied(), now, busy)
        {
            return;
        }
        let pending = Pending::GetToken {
            scope,
            token,
            generation: net.mirror.generation,
            heard: Heard::default(),
        };
        let params = self.addressed(scope, json!({ "id": token.get().to_string() }));
        if self.send_quietly("get_token", params, pending).is_some()
            && let Some(net) = self.followed_mut(scope)
        {
            net.values_owed.remove(&token);
            net.fetching.insert(token);
        }
    }

    /// Ends the connection, keeping the first reason given.
    fn close(&mut self, reason: String) {
        if matches!(self.phase, Phase::Closed(_)) {
            return;
        }
        warn!("the connection to the net process closed: {reason}");
        self.set_phase(Phase::Closed(reason));
    }

    /// Moves the connection to `phase`, which the status line shows.
    fn set_phase(&mut self, phase: Phase) {
        if self.phase != phase {
            self.phase = phase;
            self.revision += 1;
            self.note(LogKind::Connection, self.phase.label());
        }
    }

    fn is_closed(&self) -> bool {
        matches!(self.phase, Phase::Closed(_))
    }

    /// Keeps something for the viewer's log, after the warnings heard before
    /// it.
    fn note(&mut self, kind: LogKind, text: String) {
        self.take_heard();
        self.notices.push(Noted::new(kind, text), LOG_BYTES);
    }

    /// The same of a request that would change the net, answered with an
    /// error: a refusal with every reason, or a failure where what was asked
    /// was done, or may have been.
    fn note_refused(&mut self, method: &str, error: &wire::ErrorBody) {
        self.take_heard();
        let why = error.in_full().unwrap_or_else(|| error.message.clone());
        let noted = Noted {
            // One not answered in time goes on, and is no refusal.
            failed: error.may_stand() || error.code == TIMEOUT,
            ..Noted::new(LogKind::Refusal, format!("`{method}`: {why}"))
        };
        self.notices.push(noted, LOG_BYTES);
    }

    /// Keeps the warnings heard while the frame's lines are read.
    fn take_heard(&mut self) {
        for heard in viewer_log::heard_so_far() {
            self.notices.push(heard, LOG_BYTES);
        }
    }

    /// Whether there is anything for the viewer's log.
    pub(crate) fn has_notices(&self) -> bool {
        !self.notices.is_empty()
    }

    /// What there is for the viewer's log since it last took it, oldest
    /// first.
    pub(crate) fn take_notices(&mut self) -> VecDeque<Noted> {
        self.notices.take()
    }

    /// Keeps one line for [`log`](RemoteNet::log), dropping the oldest
    /// beyond the last thousand.
    fn log_line(&mut self, line: String) {
        if self.log.len() == LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    /// One frame: start if this is the first, apply every line that has
    /// arrived, and keep the stderr.
    pub(crate) fn pump(&mut self) {
        // What the lines' reading warns of, for the viewer's log.
        let _listening = Listening::begin();
        self.forget_unread_events();
        self.tape.clear();
        self.late_errors.clear();
        self.arriving = None;
        if !self.started && !self.is_closed() {
            self.started = true;
            if self.transport.skips_handshake() {
                // The far end holds a loaded net already.
                self.set_phase(Phase::Syncing);
                self.fetch_state(Scope::Outer);
            } else {
                self.set_phase(Phase::Describing);
                self.send_quietly("describe", json!({}), Pending::Describe);
            }
        }
        if !self.is_closed() {
            match self.transport.receive() {
                Err(error) => self.close(error.0),
                Ok(lines) => {
                    for line in lines {
                        if self.is_closed() {
                            break;
                        }
                        match wire::parse_line(&line) {
                            Some(Line::Response { id, outcome }) => self.on_response(id, outcome),
                            Some(Line::Notification(notification)) => {
                                self.on_notification(notification);
                            }
                            None => {}
                        }
                    }
                }
            }
        }
        if !self.is_closed() {
            self.ask_owed();
        }
        for line in self.transport.stderr() {
            info!("net process: {line}");
            self.log_line(line);
        }
        self.take_heard();
    }

    /// Reads a response by what its request was for.
    fn on_response(&mut self, id: String, mut outcome: Result<Value, wire::ErrorBody>) {
        let waited = self.waiting_for_ends.remove(&id);
        if let Err(error) = &mut outcome {
            error.waited = waited;
        }
        // A request's notifications come before its answer (protocol §3):
        // an inner change no outer firing claimed by now was made from
        // outside one.
        self.settle_pending_touches();
        let Some(pending) = self.pending.remove(&id) else {
            warned!("the net process answered request {id:?}, which was never sent");
            return;
        };
        // Every answer but `describe`'s says whether the net runs, whatever
        // becomes of the rest of it (`running`).
        if let Some(said) = outcome.as_ref().ok().and_then(wire::Running::of_answer) {
            self.hear_running(said);
        }
        // The status says the net is busy from such an answer until the
        // next answer of the net or notification, a heartbeat aside
        // (`ends_busy`). An answer to `set_filter`
        // says nothing of the net: a relay keeps the filter itself and
        // answers it at once, busy or not, and a pipe is never busy. A
        // refusal a relay named by its status alone (`may_end_busy`) says
        // nothing of the net either; a pipe never writes one.
        let busy = matches!(&outcome, Err(error) if says_busy(error));
        if let Err(error) = &outcome
            && busy
        {
            info!("the net is busy: {error}");
            if !self.busy && !matches!(pending, Pending::SetFilter(..)) {
                self.note(LogKind::Connection, format!("{BUSY}: {error}"));
            }
        }
        if !matches!(pending, Pending::SetFilter(..)) && may_end_busy(&outcome) {
            self.note_busy(busy);
        }
        match (pending, outcome) {
            (Pending::Describe, Ok(result)) => self.on_described(result),
            (Pending::Describe, Err(error)) => self.close(format!("describe failed: {error}")),
            (Pending::Load, Ok(result)) => self.on_loaded(result),
            (Pending::Load, Err(error)) => self.close(format!("load failed: {error}")),
            (Pending::GetState(Scope::Outer), outcome) => self.on_state(&id, outcome),
            (Pending::GetState(Scope::Inner(view)), outcome) => {
                self.on_inner_state(view, &id, outcome);
            }
            (Pending::GetPlaceTokens(scope, place), outcome) => self.on_page(scope, place, outcome),
            (
                Pending::GetToken {
                    scope,
                    token,
                    generation,
                    heard,
                },
                outcome,
            ) => self.on_token(scope, token, generation, &heard, outcome),
            (Pending::Distinct(scope, key, generation), outcome) => {
                self.on_distinct(scope, key, generation, outcome);
            }
            (Pending::Query(scope, generation), outcome) => {
                self.on_query(scope, generation, outcome);
            }
            (Pending::Peek(nested_id), outcome) => self.on_peek(&nested_id, outcome),
            (Pending::Recount(scope), outcome) => self.on_recount(scope, &id, outcome),
            (Pending::SetFilter(_, _), Ok(result)) => debug!("`set_filter` answered: {result}"),
            (Pending::SetFilter(scope, true), Err(error)) => {
                self.on_filter_refused(scope, &id, &error);
            }
            (Pending::SetFilter(_, false), Err(error)) => warned!("`set_filter` failed: {error}"),
            (Pending::Probe(view), outcome) => self.on_probe(view, outcome),
            (Pending::Around(view, path), outcome) => self.on_around(view, &path, outcome),
            (Pending::Record(nested_id), outcome) => {
                self.on_recorded_state(&nested_id, &id, outcome);
            }
            (Pending::Launch(method), Ok(result)) => {
                match wire::decode::<wire::FireResult>(&method, result) {
                    Ok(answer) => {
                        self.outcomes.push(Outcome::Launched {
                            firings: answer.firings,
                            reserved: answer.reserved,
                            stamp: answer.marking_stamp,
                        });
                    }
                    // Nothing can be learnt from it, and a stepper waiting
                    // on it must not wait for ever.
                    Err(message) => self.outcomes.push(Outcome::LaunchError(wire::ErrorBody::of(
                        "internal", message,
                    ))),
                }
            }
            // Not sent again, and not waited for.
            (Pending::Launch(_), Err(error)) if busy => {
                self.outcomes.push(Outcome::LaunchBusy(error.to_string()));
            }
            (Pending::Launch(method), Err(error)) => {
                debug!("`{method}` {}: {error}", error.became());
                self.outcomes.push(Outcome::LaunchError(error));
            }
            // Answered as a named `fire`; what it launched comes as its
            // notifications.
            (Pending::ReservedLaunch(scope, transition), Ok(result)) => {
                if let Err(message) = wire::decode::<wire::FireResult>("launch", result) {
                    self.outcomes.push(Outcome::ReservedLaunchError {
                        transition,
                        within: scope.inner(),
                        error: wire::ErrorBody::of("internal", message),
                    });
                }
            }
            (Pending::ReservedLaunch(scope, transition), Err(error)) => {
                let became = error.became();
                debug!("`launch` of {transition:?} {became}: {error}");
                self.log_line(format!("`launch` {became}: {error}"));
                self.outcomes.push(Outcome::ReservedLaunchError {
                    transition,
                    within: scope.inner(),
                    error,
                });
            }
            // What they did is in `running`, heard above.
            (Pending::Start, Ok(result)) | (Pending::Stop, Ok(result)) => {
                match wire::decode::<wire::Running>("start or stop", result) {
                    Ok(said) => debug!("the net process answered: {said:?}"),
                    Err(error) => warned!("{error}"),
                }
            }
            // It goes on, and the notifications say when the net runs;
            // `net_busy` was not sent, and leaves the mode as for an error.
            (Pending::Start, Err(error)) if error.code == TIMEOUT => {
                info!("`start` was not answered in time, and goes on: {error}");
            }
            (Pending::Start, Err(error)) => {
                self.outcomes.push(Outcome::StartError(error));
            }
            (Pending::Clock(method), Ok(result)) => debug!("`{method}` answered: {result}"),
            (Pending::Clock(method), Err(error)) => {
                debug!("`{method}` {}: {error}", error.became());
                self.outcomes.push(Outcome::ClockError(error));
            }
            (Pending::Stop, Err(error)) if busy => info!("`stop` was answered busy: {error}"),
            (Pending::Stop, Err(error)) => {
                warn!("`stop` failed: {error}");
                self.note_refused("stop", &error);
            }
            (Pending::Reset, Ok(result)) => debug!("`reset` answered: {result}"),
            (Pending::Reset, Err(error)) => {
                self.note_refused("reset", &error);
                self.outcomes.push(Outcome::ResetError(error.to_string()));
            }
            (Pending::Press(control), Ok(result)) => {
                let (status, reason) = match wire::decode::<wire::PressResult>("press", result) {
                    Ok(press) if press.status == "nothing" => (PressStatus::Nothing, press.reason),
                    Ok(press) if press.status == "pressed" => (PressStatus::Pressed, None),
                    Ok(press) => (
                        PressStatus::Error("internal".to_string()),
                        Some(format!(
                            "the answer to `press` has status {:?}",
                            press.status
                        )),
                    ),
                    Err(error) => (PressStatus::Error("internal".to_string()), Some(error)),
                };
                self.outcomes.push(Outcome::Press {
                    control,
                    status,
                    reason,
                    line: None,
                    full: None,
                });
            }
            (Pending::Press(control), Err(error)) => {
                debug!("`press` of {control:?} {}: {error}", error.became());
                self.outcomes.push(Outcome::Press {
                    control,
                    line: crate::marked::error_line(&error),
                    full: error.in_full(),
                    status: PressStatus::Error(error.code),
                    reason: Some(error.message),
                });
            }
            (Pending::Other(method), Ok(result)) => debug!("`{method}` answered: {result}"),
            (Pending::Other(method), Err(error)) if !changes_net(&method) => {
                warned!("`{method}` failed: {error}");
            }
            (Pending::Other(method), Err(error)) => {
                warn!("`{method}` failed: {error}");
                // A change the net refused, an `inject` into a net a firing
                // holds (`held_by_firing`) among them, or one that failed
                // and may stand: the runner's words, where a program reads
                // the connection's notes.
                self.log_line(format!("`{method}` {}: {error}", error.became()));
                self.note_refused(&method, &error);
            }
        }
    }

    /// `describe` answered: check the version, pick the net, load it.
    fn on_described(&mut self, result: Value) {
        let describe: wire::Describe = match wire::decode("describe", result) {
            Ok(describe) => describe,
            Err(error) => return self.close(error),
        };
        if let Some(reason) = wrong_version(describe.protocol_version) {
            return self.close(reason);
        }
        self.runtime = Some(describe.runtime);
        self.runtime_version = describe.runtime_version;
        let names: Vec<&str> = describe.nets.iter().map(|n| n.name.as_str()).collect();
        let net = match &self.wanted_net {
            Some(wanted) if names.contains(&wanted.as_str()) => wanted.clone(),
            Some(wanted) => {
                let reason = format!(
                    "the net process has no net named {wanted:?}; it has {}",
                    if names.is_empty() {
                        "none".to_string()
                    } else {
                        names.join(", ")
                    }
                );
                return self.close(reason);
            }
            None => match names.first() {
                Some(first) => first.to_string(),
                None => return self.close("the net process carries no nets".to_string()),
            },
        };
        let params = json!({ "net": net, "params": self.params });
        if self.send_quietly("load", params, Pending::Load).is_some() {
            self.set_phase(Phase::Loading);
        }
    }

    /// `load` answered: fetch the state, unless the `reloaded` that came
    /// before the answer already asked for it.
    fn on_loaded(&mut self, result: Value) {
        if let Err(error) = wire::decode::<wire::LoadResult>("load", result) {
            warned!("{error}");
        }
        self.set_phase(Phase::Syncing);
        if !self.outer.is_syncing() {
            self.fetch_state(Scope::Outer);
        }
    }

    /// `get_state` of the loaded net answered: if it is the most recent
    /// one, it replaces the outer mirror wholesale, and while the canvas
    /// reads the loaded net its epoch moves, which rebuilds the view; then
    /// what came for the net while it was read is applied (`held`). A
    /// refusal drops that, the read asked again later reflecting it. Every
    /// full value held goes: in a new generation its id may be another
    /// token's, and a state of the same one says nothing of values
    /// ([`values_unknown`](RemoteNet::values_unknown)).
    fn on_state(&mut self, id: &str, outcome: Result<Value, wire::ErrorBody>) {
        if self.outer.awaiting_state.as_deref() != Some(id) {
            debug!("discarded the answer to an earlier get_state");
            return;
        }
        self.outer.awaiting_state = None;
        let held = std::mem::take(&mut self.outer.held);
        let result = match outcome {
            Ok(result) => result,
            // A busy net: the mirror is kept, and the state asked again.
            Err(error) if says_busy(&error) => return self.owe_state(Scope::Outer),
            Err(error) => return self.close(format!("get_state failed: {error}")),
        };
        let state: wire::State = match wire::decode("get_state", result) {
            Ok(state) => state,
            Err(error) => return self.close(error),
        };
        // A transport that skips the handshake learns the version here, and
        // every other one learns it again: the state says it too (§5).
        if let Some(reason) = wrong_version(state.protocol_version) {
            return self.close(reason);
        }
        // Weighed by the state's own reading of the clock.
        let read_at = crate::clock::parse(&state.clock.now);
        let waiting = state
            .waiting
            .clone()
            .map(|waiting| ToldWait::of(waiting, read_at));
        let mut mirror = match Mirror::from_state(state) {
            Ok(mirror) => mirror,
            Err(error) => return self.close(error),
        };
        mirror.last_heartbeat = self.outer.mirror.last_heartbeat.take();
        if mirror.generation != self.outer.mirror.generation {
            // A token id is never reused within a generation, and may be in
            // the next one (protocol §2, §4).
            self.outer.forget_values();
            self.outer.forget_answers();
        } else {
            self.values_unknown(Scope::Outer);
        }
        let stamp = mirror.marking_stamp;
        self.outer.install(mirror);
        // Right as the state was read, unless something heard since it was
        // asked may have changed it.
        self.waiting = waiting.filter(|_| !self.waiting_moved);
        self.set_phase(Phase::Live);
        if self.canvas_net().is_none() {
            self.bump_canvas();
        }
        self.replay_held(Scope::Outer, held, stamp);
        self.next_due.in_doubt = self.next_due.moved_since_asked;
        self.read_again_what_moved(Scope::Outer);
    }

    /// `get_token` answered: keep the value, if it is for this generation
    /// of a net still followed, and the nets the token holds. An answer that
    /// does not hold every change of the token `heard` while its request was
    /// in the air, by the marking stamps it gives, is of the token before
    /// one of them: it is not kept, and the token is asked again. So is a
    /// failure, which gives no stamp, where any change was heard.
    fn on_token(
        &mut self,
        scope: Scope,
        token: TokenId,
        generation: u64,
        heard: &Heard,
        outcome: Result<Value, wire::ErrorBody>,
    ) {
        let refused = self.refused_now();
        let Some(net) = self
            .followed_mut(scope)
            .filter(|net| net.mirror.generation == generation)
        else {
            debug!("discarded the value of token {token} from an earlier generation or net");
            return;
        };
        net.fetching.remove(&token);
        match &outcome {
            // Asked again in five seconds, or once the busy time is over.
            Err(error) if says_busy(error) => {
                net.values_owed.insert(token, refused);
                return;
            }
            Err(error) if error.code == "unknown_net" => {
                if let Scope::Inner(view) = scope {
                    return self.inner_gone(view, inner::GONE.to_string());
                }
            }
            _ => {}
        }
        let read = outcome
            .map_err(|error| format!("get_token for {token} failed: {error}"))
            .and_then(|result| {
                let decoded = wire::decode::<wire::TokenValue>("get_token", result.clone())?;
                let as_of = AsOf::of(decoded.marking_stamp, decoded.nets.as_deref());
                Ok((result, decoded, as_of))
            });
        let before_a_change = match &read {
            Ok((.., as_of)) => !heard.is_in(as_of),
            Err(_) => heard.anything(),
        };
        if before_a_change {
            debug!("token {token} changed after its read was made: asked again");
            return self.fetch_token_in(scope, token);
        }
        let Some(net) = self.followed_mut(scope) else {
            return;
        };
        let (result, decoded, as_of) = match read {
            Ok(read) => read,
            Err(error) => {
                warned!("{error}");
                net.unfetchable.insert(token);
                self.revision += 1;
                return;
            }
        };
        if let Some(place) = net.mirror.place_of(token) {
            // The answer lists the token in full, and holds every change of
            // it heard.
            net.mirror.set_nets(place, token, decoded.nets);
        }
        self.record_carried(scope, token);
        let Some(net) = self.followed_mut(scope) else {
            return;
        };
        let value = match (decoded.kind.as_str(), decoded.value, decoded.text) {
            ("json", Some(value), _) => TokenValue::Json(value),
            ("text", _, Some(text)) => TokenValue::Text(text),
            // A kind this version does not know, or one missing its field:
            // show what came.
            _ => TokenValue::Text(result.to_string()),
        };
        net.token_values.insert(token, ReadValue { value, as_of });
        self.revision += 1;
    }

    /// `distinct` answered: keep the values, if they are about a net still
    /// followed, in this generation.
    fn on_distinct(
        &mut self,
        scope: Scope,
        key: String,
        generation: u64,
        outcome: Result<Value, wire::ErrorBody>,
    ) {
        let refused = self.refused_now();
        let Some(net) = self
            .followed_mut(scope)
            .filter(|net| net.mirror.generation == generation)
        else {
            debug!("discarded the values of {key:?} from an earlier generation or net");
            return;
        };
        net.distinct_fetching.remove(&key);
        let result = match outcome {
            Ok(result) => result,
            // Asked again in five seconds, or once the busy time is over.
            Err(error) if says_busy(&error) => {
                net.distinct_owed.insert(key, refused);
                return;
            }
            Err(error) => {
                // The mirror's own values stand in; asked again at the next
                // stamp, not before.
                warned!("distinct for {key:?} failed: {error}");
                return;
            }
        };
        match wire::decode::<wire::DistinctResult>("distinct", result) {
            Ok(answer) => {
                let key = if answer.key.is_empty() {
                    key
                } else {
                    answer.key
                };
                net.distinct.insert(key, answer.values.unwrap_or_default());
                self.revision += 1;
            }
            Err(error) => warned!("{error}"),
        }
    }

    /// `query` answered: keep the matches, in the ids of the net asked, if
    /// it is still followed, in this generation; a match in a port by the
    /// place the net has for it (protocol §12.7). A match naming a place the
    /// mirror does not have, or an id that is not a decimal integer, is
    /// skipped.
    fn on_query(&mut self, scope: Scope, generation: u64, outcome: Result<Value, wire::ErrorBody>) {
        let Some(net) = self
            .followed_mut(scope)
            .filter(|net| net.mirror.generation == generation)
        else {
            debug!("discarded a query answer from an earlier generation or net");
            return;
        };
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                warned!("query failed: {error}");
                return;
            }
        };
        let answer = match wire::decode::<wire::QueryResult>("query", result) {
            Ok(answer) => answer,
            Err(error) => {
                warned!("{error}");
                return;
            }
        };
        let mirror = &net.mirror;
        let matches = answer
            .matches
            .into_iter()
            .filter_map(|found| {
                let name = wire::PlaceName::of(&found.place, found.port.as_deref());
                let place = mirror.resolve_name(&name).ok()?;
                let token = found.token.id.parse::<u64>().ok().map(TokenId::new)?;
                Some(QueryMatch {
                    place,
                    token,
                    label: found.token.label,
                    keys: mirror.keys_of(place, found.token.keys).unwrap_or_default(),
                    json: found.json,
                })
            })
            .collect();
        net.query_answer = Some(QueryAnswer {
            marking_stamp: answer.marking_stamp,
            count: answer.count,
            matches,
        });
        self.revision += 1;
    }

    /// `get_place_tokens` answered: install the page, unless a whole state
    /// is on its way, which will cover it. A page is installed at the
    /// mirror's stamp alone (DESIGN §4.3): over a relay its answer can
    /// overtake the stream, and waits for the mirror to reach its stamp
    /// (`pages_ahead`), or come after changes the stream has brought since
    /// it was read, which it would undo, and is asked again. On a pipe it
    /// is always at the mirror's stamp.
    fn on_page(&mut self, scope: Scope, place: PlaceId, outcome: Result<Value, wire::ErrorBody>) {
        let Some(net) = self.followed_mut(scope) else {
            debug!("discarded a page of a net no longer followed");
            return;
        };
        net.paging.remove(&place);
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                if let (Scope::Inner(view), "unknown_net") = (scope, error.code.as_str()) {
                    return self.inner_gone(view, inner::GONE.to_string());
                }
                warned!("get_place_tokens failed: {error}");
                return;
            }
        };
        if net.is_syncing() {
            return;
        }
        let page = match wire::decode::<wire::PlaceTokens>("get_place_tokens", result) {
            Ok(page) => page,
            Err(error) => return warned!("{error}"),
        };
        let stamp = net.mirror.marking_stamp;
        match page.marking_stamp.cmp(&stamp) {
            std::cmp::Ordering::Equal => {
                net.mirror.install_page(place, page);
                // What the mirror knows of the place moved, which the
                // stamp does not say.
                self.revision += 1;
            }
            std::cmp::Ordering::Greater => {
                net.paging.insert(place);
                net.pages_ahead.insert(place, page);
            }
            std::cmp::Ordering::Less => {
                debug!(
                    "a page read at version {} came after version {stamp}: asked again",
                    page.marking_stamp
                );
                self.page(scope, place);
            }
        }
    }

    /// Takes the earliest instant anything is due in the tree, as an
    /// `idle` or an `execution_stopped` told it, into the clock held.
    fn tell_next_due(&mut self, next_due: Option<&str>) {
        if let Some(clock) = &mut self.outer.mirror.clock {
            clock.next_due = next_due.and_then(crate::clock::parse);
            self.next_due.in_doubt = false;
            self.revision += 1;
        }
    }

    /// Notes whether a line leaves what is next due as it was told: one
    /// that may change it puts it in doubt, as it does what the net waits
    /// for ([`may_change_waiting`]), and a `clock` tells it again. An
    /// `enabled` of the loaded net that moves none of its due instants leaves
    /// it, as the one a `clock` brings does (protocol §6.3).
    fn hear_next_due(&mut self, notification: &Notification) {
        let moves = match notification {
            Notification::Enabled { transitions, .. } => self.outer.mirror.moves_a_due(transitions),
            _ => may_change_waiting(notification, false),
        };
        if matches!(notification, Notification::Clock { .. }) {
            self.next_due.moved_since_asked = false;
            // The one held until the state is in tells it then.
            if !self.awaits_state(Scope::Outer) {
                self.next_due.in_doubt = false;
            }
        } else if moves {
            self.next_due.moved_since_asked = true;
            // The status line loses it, where it told one.
            if self.clock().is_some_and(|clock| clock.next_due.is_some()) {
                self.revision += 1;
            }
            self.next_due.in_doubt = true;
        }
    }

    /// Handles a notification: the ones that move no stamp whenever
    /// they come, the state ones of the loaded net by the stamp rule, and
    /// a `nested` by the inner net it is about (`inner`).
    ///
    /// The loaded net's notifications are applied to the outer mirror
    /// whatever the canvas shows. A `reloaded` means every inner net is
    /// gone (protocol §12.6): every inner view closes, and the canvas goes
    /// back up if it showed one.
    ///
    /// An event of the net ends the busy time, and with it what the status
    /// said of a busy net: every read owed or waiting goes at the end of
    /// the frame's lines. A `projection` and a `stream_gap` do not: they are
    /// a relay's word on the connection, not the net's. Nor does a
    /// `heartbeat`, whatever it names, over any transport: it counts what
    /// is reserved and in flight, says nothing of an answer owed, and is
    /// kept as the last heartbeat.
    fn on_notification(&mut self, notification: Notification) {
        if ends_busy(&notification) && self.busy {
            self.end_busy();
        }
        if let Some(said) = notification.running() {
            self.hear_running(said);
        }
        self.waiting_moved |= may_change_waiting(&notification, false);
        let launch = self
            .waiting
            .as_ref()
            .is_some_and(|told| told.waiting.kind == "launch");
        if self.waiting.is_some() && may_change_waiting(&notification, launch) {
            self.waiting = None;
            self.revision += 1;
        }
        self.hear_next_due(&notification);
        // A fault, told once as it arrives, whatever becomes of the line by
        // the stamp rule.
        self.late_errors.extend(late_error(&notification));
        // One notification, one arrival on the history's sequence, once it
        // moves a net; what it does to the loaded net is what the outer
        // mirror queues for it.
        self.arriving = None;
        let queued = self.outer.mirror.events.len();
        let looks = if notification.state_stamp().is_some() && self.phase == Phase::Live {
            record::looks_of(&self.outer.mirror, &notification)
        } else {
            Vec::new()
        };
        match notification {
            Notification::Reloaded {
                generation, reason, ..
            } => {
                debug!("the net process reloaded (generation {generation}, {reason})");
                self.inner_nets_gone(format!("{} {reason}", inner::GONE_BECAUSE));
                self.forget_recorded();
                // A load or a reset ends the projection (protocol §13.4):
                // the next frame sets it again on the new net.
                if self.projection.take().is_some() {
                    self.outer.projected = false;
                    self.outer.mirror.projected = false;
                    self.revision += 1;
                }
                if self.phase == Phase::Live {
                    self.set_phase(Phase::Syncing);
                }
                self.fetch_state(Scope::Outer);
            }
            Notification::Enabled {
                transitions,
                threads,
                marking_stamp,
                ..
            } => {
                if self.awaits_state(Scope::Outer) {
                    let held = Held::Enabled {
                        stamp: marking_stamp,
                        transitions,
                        threads,
                    };
                    self.hold(Scope::Outer, held);
                } else {
                    self.outer
                        .mirror
                        .apply_enabled(&transitions, threads.as_ref());
                }
            }
            Notification::Clock {
                now,
                rate,
                next_due,
                marking_stamp,
                ..
            } => {
                let told = wire::Clock {
                    kind: wire::ClockKind::Simulated,
                    now,
                    rate: Some(rate),
                    next_due,
                };
                let clock = mirror::net_clock(&told, crate::clock::now());
                // The state on its way may have been read before it (`held`).
                if self.awaits_state(Scope::Outer) {
                    let held = Held::Clock {
                        stamp: marking_stamp,
                        clock,
                    };
                    self.hold(Scope::Outer, held);
                } else {
                    self.outer.mirror.clock = clock;
                }
                self.revision += 1;
            }
            Notification::Idle {
                idle_since,
                next_due,
                waiting,
                ..
            } => {
                debug!("the net process is idle since {idle_since:?}, next due {next_due:?}");
                let reading = self.reading_now();
                self.waiting = waiting.map(|waiting| ToldWait::of(*waiting, reading));
                self.revision += 1;
                self.tell_next_due(next_due.as_deref());
            }
            Notification::ExecutionStopped {
                reason,
                message,
                data,
                next_due,
                waiting,
                ..
            } => {
                // Beside `until_reached` too, for what was due by then. A net
                // on a clock that moves stops only at what had come due by
                // its `until` (protocol §6.3), though the reading carried
                // here may be a moment behind the net's.
                let reading = self.reading_now();
                let moves = self
                    .outer
                    .mirror
                    .clock
                    .is_some_and(|clock| !clock.stands_still());
                self.waiting = waiting.map(|waiting| {
                    let mut told = ToldWait::of(*waiting, reading);
                    told.came_due |= moves;
                    told
                });
                self.revision += 1;
                self.tell_next_due(next_due.as_deref());
                // Which key failed, of one that stopped on a key, by its
                // fields; then the runner's words.
                let key = data.map(|key| crate::marked::key_line(&key).text());
                let failed = !matches!(
                    reason.as_str(),
                    "no_enabled_transitions" | "until_reached" | wire::WAITING_REASON
                );
                let reason = [Some(reason), key, message]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(": ");
                debug!("the net process stopped running: {reason}");
                self.outcomes
                    .push(Outcome::ExecutionStopped { reason, failed });
            }
            Notification::Heartbeat {
                reserved,
                in_flight,
                between_tries,
                abandoned,
                longest,
                marking_stamp,
                ..
            } => {
                let beat = Heartbeat::of(
                    (reserved, in_flight, between_tries),
                    abandoned,
                    longest,
                    marking_stamp,
                );
                self.outer.mirror.set_heartbeat(beat);
                self.revision += 1;
                // Its counts and a state read at the same moment agree: a
                // picture that disagrees is read again.
                if self.holds_state(Scope::Outer)
                    && !self.outer.is_syncing()
                    && self.outer.mirror.heartbeat_disagrees()
                {
                    debug!(
                        "the heartbeat's counts differ from the mirror's: reading the state again"
                    );
                    self.resync(Scope::Outer);
                }
            }
            Notification::LoadProgress { step, message, .. } => {
                debug!("loading: {step:?} {message:?}");
            }
            Notification::StreamGap { reason } => {
                // A relay lost part of the stream: what was missed is
                // unknown, so the whole state is fetched again (DESIGN §4.2),
                // of every net followed: the loaded net's at once, the
                // others' once the net is no longer busy.
                info!("stream gap: {reason}");
                self.log_line(format!("stream gap: {reason}"));
                self.note(
                    LogKind::Connection,
                    format!("a gap in the stream: {reason}"),
                );
                self.forget_running_stamp();
                match self.phase {
                    Phase::Live => {
                        self.set_phase(Phase::Syncing);
                        self.fetch_state(Scope::Outer);
                    }
                    Phase::Syncing => self.fetch_state(Scope::Outer),
                    // Before a net is loaded there is nothing to refetch.
                    _ => {}
                }
                let live: Vec<InnerViewId> = self
                    .inner
                    .iter()
                    .filter(|(_, view)| view.live && !view.kept)
                    .map(|(&id, _)| id)
                    .collect();
                for id in live {
                    self.resync_of_its_own(Scope::Inner(id));
                }
                self.reread_every_recorded();
            }
            Notification::Nested {
                path,
                nested_id,
                event,
                ..
            } => self.on_nested(path, &nested_id, *event),
            Notification::Projection { filters } => self.on_projection(&filters),
            state => self.on_outer_state_notification(state),
        }
        if self.recording {
            let events = self
                .outer
                .mirror
                .events
                .get(queued..)
                .map(<[_]>::to_vec)
                .unwrap_or_default();
            self.note_change(NetChange {
                net: None,
                events,
                looks,
            });
        }
        self.arriving = None;
    }

    /// A state notification of the loaded net. A firing is remembered from
    /// its `launched` to the landing or failure with its id, so that what
    /// it does inside an inner net in between is put down to it (`inner`).
    /// A token holding an inner view's net that leaves is followed up, and
    /// at a landing an inner view whose token did not come back is asked
    /// after. A change of the ports of its subnet places is applied to the
    /// views of those subnets too
    /// ([`tell_subnets`](RemoteNet::tell_subnets)).
    fn on_outer_state_notification(&mut self, notification: Notification) {
        self.note_holders(None, &notification);
        let lands = inner::landing(&notification);
        let ports = notification
            .subnet_stamps()
            .is_some()
            .then(|| notification.clone());
        if let Some(told) = &ports
            && self.phase == Phase::Live
            && !self.outer.is_syncing()
            && told
                .state_stamp()
                .is_some_and(|stamp| stamp > self.outer.mirror.marking_stamp)
        {
            self.record_outer_told(told);
        }
        self.apply_state(Scope::Outer, notification);
        self.follow_released_holders(Scope::Outer);
        if let Some(told) = ports {
            self.tell_subnets(Scope::Outer, &told, lands.is_some());
        }
        if lands.is_some() {
            self.probe_orphans(None);
        }
    }

    /// A state notification of one net, as it is heard: applied at the next
    /// stamp while its state is in (DESIGN §4.1); unknown tokens page
    /// their places (§4.3); any other gap fetches the whole state of that
    /// net (§4.2). A token it put into a nested place is read with
    /// `get_token`, for its nets. While a whole state of the net is on its
    /// way it is kept, and applied once the state is in (`held`). A token
    /// it changed, replaced in place or passed on
    /// ([`changed_tokens`](mirror::changed_tokens)), has its full value
    /// forgotten as it is heard, whether or not the stamp rule applies it.
    fn apply_state(&mut self, scope: Scope, notification: Notification) {
        if let Some(stamp) = notification.state_stamp() {
            for token in mirror::changed_tokens(&notification) {
                self.value_changed(scope, token, &Change::Own(stamp));
            }
        }
        if self.awaits_state(scope) {
            return self.hold(scope, Held::Event(Box::new(notification)));
        }
        self.apply_with(scope, |mirror| mirror.apply(notification));
    }

    /// A change of one of a net's tokens was heard: a `mutated`, a landing
    /// that passes it on, a failure that puts it back, an `added` that
    /// brings it back into view, a line of a net the token holds, or its
    /// landing in a nested place. The full value held of it is dropped,
    /// unless it was read after the change and so has it in it
    /// ([`ReadValue::holds`]); so is a failure to read it, which gives no
    /// stamp. Then the inspector says the value is being fetched rather than
    /// show the old one, and the selection, which asks every frame, reads it
    /// again, as a net in process is read afresh whenever the inspector is
    /// drawn. A read of it in the air may have been made before the change:
    /// the change is noted with it, for its answer to be weighed against
    /// ([`on_token`](RemoteNet::on_token)).
    fn value_changed(&mut self, scope: Scope, token: TokenId, change: &Change) {
        self.note_with_reads(scope, Some(token), change);
        self.forget_value(scope, token, change);
    }

    /// Drops the full value held of one of a net's tokens, unless it holds
    /// `change`, and a failure to read it.
    fn forget_value(&mut self, scope: Scope, token: TokenId, change: &Change) {
        let Some(net) = self.followed_mut(scope) else {
            return;
        };
        let stale = net
            .token_values
            .get(&token)
            .is_some_and(|read| !read.holds(change));
        if stale {
            net.token_values.remove(&token);
        }
        let failed = net.unfetchable.remove(&token);
        if stale || failed {
            self.revision += 1;
        }
    }

    /// A whole state of one net was installed in the generation it had:
    /// read again after a gap in what was heard (a stretch of the stream
    /// lost, a stamp skipped, a heartbeat that disagreed), for a busy net
    /// that refused it, or for a change of the projection. It lists every
    /// token and says nothing of their full values, and a change of any of
    /// them may be among the lines not heard. So every value held, and
    /// every failure to read one, goes, and the answer to every read in the
    /// air is not kept, the token asked again.
    fn values_unknown(&mut self, scope: Scope) {
        self.note_with_reads(scope, None, &Change::Unordered);
        let Some(net) = self.followed_mut(scope) else {
            return;
        };
        if !net.token_values.is_empty() || !net.unfetchable.is_empty() {
            net.token_values.clear();
            net.unfetchable.clear();
            self.revision += 1;
        }
    }

    /// Notes `change` with the `get_token` reads of one net in the air, of
    /// `token` or, for `None`, of every token.
    fn note_with_reads(&mut self, scope: Scope, token: Option<TokenId>, change: &Change) {
        for pending in self.pending.values_mut() {
            if let Pending::GetToken {
                scope: asked,
                token: read,
                heard,
                ..
            } = pending
                && *asked == scope
                && token.is_none_or(|token| token == *read)
            {
                heard.note(change);
            }
        }
    }

    /// Changes of one net's port places that the net on the other side of
    /// the ports told, at the stamp the notification gives for this net
    /// (protocol §12.7): applied under the same rules as its own
    /// notifications ([`Mirror::apply_told`]), queued for its view with
    /// `tell`. While a whole state of the net is on its way, they are kept,
    /// and applied once the state is in (`held`). A token of the net's own
    /// they change, put or put back has its full value forgotten as they
    /// are heard ([`Mirror::told_changed`]), as
    /// [`apply_state`](RemoteNet::apply_state) does.
    pub(crate) fn apply_told(
        &mut self,
        scope: Scope,
        stamp: u64,
        changes: &[mirror::Told],
        tell: bool,
    ) {
        let changed = self
            .followed(scope)
            .map(|net| net.mirror.told_changed(changes))
            .unwrap_or_default();
        for token in changed {
            self.value_changed(scope, token, &Change::Own(stamp));
        }
        if self.awaits_state(scope) {
            let changes = changes.to_vec();
            let held = Held::Told {
                stamp,
                changes,
                tell,
            };
            return self.hold(scope, held);
        }
        self.apply_with(scope, |mirror| mirror.apply_told(stamp, changes, tell));
    }

    /// Applies something to one net's mirror while its state is in and no
    /// whole state is on its way, and follows up what it came to: unknown
    /// tokens page their places, any other gap fetches the whole state, a
    /// token put into a nested place is read for its nets, and doubt about
    /// the counts under a projection, or about a firing failed out of time,
    /// counts again.
    fn apply_with(
        &mut self,
        scope: Scope,
        apply: impl FnOnce(&mut Mirror) -> Result<mirror::Applied, mirror::Gap>,
    ) {
        let ready = self.holds_state(scope);
        let Some(net) = self.followed_mut(scope) else {
            return;
        };
        if !ready || net.is_syncing() {
            return;
        }
        let outcome = apply(&mut net.mirror);
        let landed = std::mem::take(&mut net.mirror.landed_nested);
        let mut doubt = std::mem::take(&mut net.mirror.doubt);
        // A count read that came ahead of the stream is taken once the
        // mirror is at its stamp, and settles every doubt up to it.
        let mut counted = false;
        if let Some(parked) = net.parked.take() {
            let stamp = net.mirror.marking_stamp;
            if stamp == parked.marking_stamp {
                counted = net.mirror.reconcile(&parked);
                doubt = false;
            } else if stamp < parked.marking_stamp {
                net.parked = Some(parked);
                doubt = false;
            } else {
                // Passed without stopping at it, which the stamp rule
                // does not allow: count again.
                doubt = true;
            }
        }
        // A page that came ahead of the stream is installed once the mirror
        // is at its stamp, which covers what this line did to its place;
        // one the mirror passed is asked again.
        let stamp = net.mirror.marking_stamp;
        let reached: Vec<PlaceId> = net
            .pages_ahead
            .iter()
            .filter(|(_, page)| page.marking_stamp <= stamp)
            .map(|(&place, _)| place)
            .collect();
        let mut installed = HashSet::new();
        let mut passed = Vec::new();
        for place in reached {
            let Some(page) = net.pages_ahead.remove(&place) else {
                continue;
            };
            net.paging.remove(&place);
            if page.marking_stamp == stamp {
                net.mirror.install_page(place, page);
                installed.insert(place);
                counted = true;
            } else {
                passed.push(place);
            }
        }
        if counted {
            self.revision += 1;
        }
        for place in passed {
            self.page(scope, place);
        }
        match outcome {
            Ok(applied) => debug!("applied a notification, {} events", applied.queued),
            Err(mirror::Gap::UnknownTokens(tokens)) => {
                for (place, _) in tokens {
                    if !installed.contains(&place) {
                        self.page(scope, place);
                    }
                }
            }
            Err(gap) => {
                debug!("fetching the whole state again: {gap}");
                let within = scope.inner().and_then(|view| self.inner_breadcrumb(view));
                let told = Noted {
                    within: within.map(String::into_boxed_str),
                    ..Noted::new(LogKind::Connection, format!("a gap in the stream: {gap}"))
                };
                self.take_heard();
                self.notices.push(told, LOG_BYTES);
                self.resync(scope);
                return;
            }
        }
        for token in landed {
            // A read in the air may be of the token before it landed, by the
            // line just applied.
            self.value_changed(scope, token, &Change::Own(stamp));
            self.fetch_token_in(scope, token);
        }
        if doubt {
            self.recount(scope);
        }
    }

    /// A `nested` changed what a token of one net holds, as `line` says: its
    /// value, if fetched, no longer is, unless it was read after the line,
    /// and a token whose count can no longer be told is read again
    /// ([`count_inside`](RemoteNet::count_inside)). While a whole state of
    /// the net is on its way, the line is kept for the count, which the
    /// state may have been read before or after, and the value goes all the
    /// same.
    ///
    /// The line's path names, at this net's level, the token that holds that
    /// net, at any depth inside it, whose value holds the net's state too
    /// (protocol §12.5), whether or not its nets are known yet; where the
    /// path does not say, the token the mirror knows to hold the net is
    /// found by its nested id. A net the token holds itself is ordered
    /// against a value by its marking stamp. One deeper inside is not: a
    /// value held goes, and over a relay so does the answer to a read in the
    /// air, which may be from before the line. On a transport that keeps
    /// order that answer was read after the line, and is kept: a token put
    /// into a nested place learns its nets though they are busy.
    fn touch_holder(
        &mut self,
        scope: Scope,
        path: &[PathStep],
        nested_id: &str,
        line: &InsideLine,
    ) {
        let carrier = self
            .followed(scope)
            .and_then(|net| net.mirror.own_carrier(nested_id));
        let holder = self
            .named_holder(scope, path)
            .map(|(token, direct)| (token, direct || carrier == Some(token)))
            .or_else(|| carrier.map(|token| (token, true)));
        if let Some((token, direct)) = holder {
            match *line {
                InsideLine::Moved { stamp, .. } if direct => {
                    let change = Change::Net(nested_id.to_string(), stamp);
                    self.value_changed(scope, token, &change);
                }
                _ if self.transport.keeps_order() => {
                    self.forget_value(scope, token, &Change::Unordered);
                }
                _ => self.value_changed(scope, token, &Change::Unordered),
            }
        }
        if self.awaits_state(scope) {
            if let Some(net) = self.followed_mut(scope) {
                net.hold_inside(nested_id, *line);
            }
            return;
        }
        self.count_inside(scope, nested_id, line);
    }

    /// Counts a line of the net `nested_id`, which a token or a subnet place
    /// of one net holds, while that net's state is in: one the entry does
    /// not have yet moves its count, and a token whose net was replaced
    /// wholesale is read again.
    pub(crate) fn count_inside(&mut self, scope: Scope, nested_id: &str, line: &InsideLine) {
        let ready = self.holds_state(scope);
        let Some(net) = self
            .followed_mut(scope)
            .filter(|net| ready && !net.is_syncing())
        else {
            return;
        };
        match net.mirror.apply_nested(nested_id, line) {
            Touch::Nobody => {}
            // Its count moved, which the stamp does not say.
            Touch::Held(_) => self.revision += 1,
            Touch::Lost(token) => {
                self.revision += 1;
                self.fetch_token_in(scope, token);
            }
        }
    }

    /// The token of one net's own that the path of a `nested` line names:
    /// its step at that net's level, just past the net's own address. With
    /// it, whether the net the line is about is one that token holds itself,
    /// the path ending there. `None` for a subnet's step there, whose tokens
    /// are the subnet's (protocol §12.7), for the net the line is about
    /// itself, and for a path that does not pass through the net.
    fn named_holder(&self, scope: Scope, path: &[PathStep]) -> Option<(TokenId, bool)> {
        let depth = match scope {
            Scope::Outer => 0,
            Scope::Inner(id) => {
                let address = &self.inner.get(&id)?.address.path;
                if !path.starts_with(address) {
                    return None;
                }
                address.len()
            }
        };
        match path.get(depth)? {
            PathStep::Token { token, .. } => {
                let token = mirror::token_id(token).ok()?;
                Some((token, path.len() == depth + 1))
            }
            PathStep::Subnet { .. } => None,
        }
    }

    /// Asks for the front of a place of one net, unless that is already
    /// asked.
    fn page(&mut self, scope: Scope, place: PlaceId) {
        let Some(net) = self.followed(scope) else {
            return;
        };
        if net.paging.contains(&place) {
            return;
        }
        // A port is named by its pair, on the net around its subnet as on
        // its subnet by its own name (protocol §12.7).
        let Some(name) = net.mirror.wire_name(place) else {
            return;
        };
        let mut params = json!({ "place": name.place, "offset": 0, "limit": PAGE });
        if let Some(port) = name.port {
            params["port"] = Value::String(port);
        }
        let params = self.addressed(scope, params);
        let pending = Pending::GetPlaceTokens(scope, place);
        if self
            .send_quietly("get_place_tokens", params, pending)
            .is_some()
            && let Some(net) = self.followed_mut(scope)
        {
            net.paging.insert(place);
        }
    }
}

/// Why a runtime that reports `version` (in `describe`, or in the state of
/// the loaded net) is refused, saying which version it speaks and which
/// this viewer needs; `None` for version 4, the one this viewer reads. A
/// reader of version 4 does not read version 3 (protocol §10), and the
/// same holds over every transport.
fn wrong_version(version: Option<u64>) -> Option<String> {
    match version {
        Some(PROTOCOL_VERSION) => None,
        Some(other) => Some(format!(
            "the runtime speaks protocol version {other}, and this viewer needs version \
             {PROTOCOL_VERSION}"
        )),
        None => Some(format!(
            "the runtime does not say which protocol version it speaks, and this viewer needs \
             version {PROTOCOL_VERSION}"
        )),
    }
}

/// Whether a request of `method` changes the net, which a read-only view
/// never sends.
fn changes_net(method: &str) -> bool {
    matches!(
        method,
        "fire"
            | "step"
            | "launch"
            | "start"
            | "stop"
            | "reset"
            | "inject"
            | "switch_on"
            | "switch_off"
            | "press"
            | "set_param"
            | "advance"
            | "set_clock_rate"
    )
}

/// Sends what has to be sent and applies every line that has arrived:
/// the first of the mirror's systems, in `Startup` and every frame. The
/// app's real clock, when it has one, is the time a busy net's waits are
/// read against, and the view's mode says whether the connection may send
/// what changes the net.
pub(crate) fn pump(
    mut remote: ResMut<RemoteNet>,
    time: Option<Res<Time<Real>>>,
    mode: Option<Res<crate::ViewMode>>,
) {
    if let Some(time) = time {
        remote.now = time.elapsed();
    }
    remote.read_only = mode.is_some_and(|mode| mode.is_read_only());
    remote.pump();
}

/// What the crate's own tests share about a remote net: a scripted net
/// process taken live by hand, without an app, on a small transit net whose
/// bus holds a cabin.
/// The Rust runner's example nets, `bakery` among them, included by path
/// as the stand-in and the integration tests include them, for the tests
/// ([`testing`]). It belongs to petritype-rs, so `cargo fmt` here leaves it
/// alone.
#[cfg(test)]
#[path = "../../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

#[cfg(test)]
pub(crate) mod testing {
    use std::collections::VecDeque;

    use petritype_runner::protocol::Request;
    use petritype_runner::{Input, Outgoing, Owner};
    use serde_json::{Value, json};

    use super::{RemoteNet, ScriptedHandle, ScriptedTransport, Transport, TransportError};

    use super::nets;

    /// Where `bakery`'s clock starts in these tests: 06:00 UTC on
    /// 2026-12-12, as its transcripts load it.
    pub(crate) const SIX: &str = "2026-12-12T06:00:00.000Z";

    /// [`SIX`] as an instant.
    pub(crate) fn six() -> petritype::SystemTime {
        crate::clock::parse(SIX).expect("an instant")
    }

    /// `bakery` built in process, on a simulated clock at `rate` from
    /// [`SIX`]: `Stir` due at 06:10, `Open` at 06:30, `Rise` at 07:00.
    pub(crate) fn bakery_net(rate: f64) -> petritype::Net {
        let mut net = nets::bakery::bakery(serde_json::from_value(json!({})).expect("params"))
            .expect("bakery builds");
        net.set_clock(petritype::Clock::simulated(six()).rate(rate))
            .expect("a clock");
        net
    }

    /// The Rust runner's state machine carrying `bakery`, which it loads on
    /// a simulated clock standing still at [`SIX`], whatever `load` asks:
    /// a [`RunnerTransport`].
    pub(crate) struct BakeryTransport(SimulatedTransport);

    impl BakeryTransport {
        pub(crate) fn new() -> Self {
            BakeryTransport(SimulatedTransport::carrying(nets::bakery_registry(), SIX))
        }
    }

    impl Transport for BakeryTransport {
        fn send(&mut self, line: &str) -> Result<(), TransportError> {
            self.0.send(line)
        }

        fn receive(&mut self) -> Result<Vec<String>, TransportError> {
            self.0.receive()
        }
    }

    /// The Rust runner's state machine carrying some nets, which it loads
    /// on a simulated clock standing still at an instant, whatever `load`
    /// asks: a [`RunnerTransport`].
    pub(crate) struct SimulatedTransport(RunnerTransport, &'static str);

    impl SimulatedTransport {
        /// Carrying `nets`, each loaded on a clock standing at `start`.
        pub(crate) fn carrying(nets: Vec<petritype_runner::NetEntry>, start: &'static str) -> Self {
            SimulatedTransport(RunnerTransport::carrying(nets), start)
        }
    }

    impl Transport for SimulatedTransport {
        fn send(&mut self, line: &str) -> Result<(), TransportError> {
            let mut value: Value =
                serde_json::from_str(line).map_err(|error| TransportError(error.to_string()))?;
            if value["method"] == "load" {
                value["params"]["clock"] = json!({"kind": "simulated", "start": self.1});
            }
            self.0.send(&value.to_string())
        }

        fn receive(&mut self) -> Result<Vec<String>, TransportError> {
            self.0.receive()
        }
    }

    /// Where `workshop`'s clock starts in these tests: 08:00 UTC on
    /// 2026-12-14, as its transcript of failures loads it.
    pub(crate) const EIGHT: &str = "2026-12-14T08:00:00.000Z";

    /// What tells the workshop's `Ship` when its step has returned, of no
    /// executor's: none of these tests runs `Ship`.
    fn no_steps() -> nets::executor::Steps {
        nets::executor::Steps::default()
    }

    /// `workshop` built in process, on a simulated clock standing still at
    /// [`EIGHT`].
    pub(crate) fn workshop_net() -> petritype::Net {
        let mut net = nets::workshop::workshop(
            &serde_json::from_value(json!({})).expect("params"),
            &no_steps(),
        )
        .expect("workshop builds");
        stand_at_eight(&mut net);
        net
    }

    /// Sets `net` on a simulated clock standing still at [`EIGHT`].
    pub(crate) fn stand_at_eight(net: &mut petritype::Net) {
        net.set_clock(petritype::Clock::simulated(
            crate::clock::parse(EIGHT).expect("an instant"),
        ))
        .expect("a clock");
    }

    /// The state the Rust runner's state machine writes of `workshop`,
    /// loaded on a clock standing still at [`EIGHT`], once it has answered
    /// `requests`: what a reader that joins then reads.
    pub(crate) fn workshop_state_after(requests: &[(&str, Value)]) -> Value {
        state_after(nets::workshop_registry(&no_steps()), "workshop", requests)
    }

    /// The state the Rust runner's state machine carrying `nets` writes of
    /// the net `name`, loaded on a clock standing still at [`EIGHT`], once
    /// it has answered `requests`: what a reader that joins then reads.
    pub(crate) fn state_after(
        nets: Vec<petritype_runner::NetEntry>,
        name: &str,
        requests: &[(&str, Value)],
    ) -> Value {
        let mut transport = SimulatedTransport::carrying(nets, EIGHT);
        let load = ("load", json!({"net": name}));
        let read = ("get_state", json!({}));
        for (id, (method, params)) in std::iter::once(&load)
            .chain(requests)
            .chain(std::iter::once(&read))
            .enumerate()
        {
            let line = json!({"id": id.to_string(), "method": method, "params": params});
            transport
                .send(&line.to_string())
                .expect("the runner takes it");
        }
        let last = (requests.len() + 1).to_string();
        transport
            .receive()
            .expect("the runner writes")
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|answer| answer["id"] == last.as_str())
            .map(|answer| answer["result"].clone())
            .expect("the state")
    }

    /// A remote net live on `workshop`, served by the Rust runner's state
    /// machine on a simulated clock standing still at [`EIGHT`].
    pub(crate) fn live_workshop() -> RemoteNet {
        live_carrying(nets::workshop_registry(&no_steps()), "workshop")
    }

    /// A remote net live on the net `name`, served by the Rust runner's
    /// state machine carrying `nets` on a simulated clock standing still at
    /// [`EIGHT`].
    pub(crate) fn live_carrying(nets: Vec<petritype_runner::NetEntry>, name: &str) -> RemoteNet {
        let transport = SimulatedTransport::carrying(nets, EIGHT);
        let mut remote = RemoteNet::connect(transport, Some(name), json!({}));
        for _ in 0..5 {
            remote.pump();
        }
        assert!(remote.is_live(), "{}", remote.status());
        remote
    }

    /// The Rust runner's conformance net `kiln` and nothing else, for
    /// [`live_carrying`] and [`state_after`].
    pub(crate) fn kiln_registry() -> Vec<petritype_runner::NetEntry> {
        nets::kiln_registry()
    }

    /// The Rust runner's conformance net `depot` and nothing else.
    pub(crate) fn depot_registry() -> Vec<petritype_runner::NetEntry> {
        nets::depot_registry()
    }

    /// `depot` built in process.
    pub(crate) fn depot_net() -> petritype::Net {
        nets::depot::depot(&petritype_runner::Params::new()).expect("depot builds")
    }

    /// `kiln` built in process, on a simulated clock standing still at
    /// [`EIGHT`], with a pot of each id of `pots` put into `Greenware` and a
    /// lump of each id of `lumps` into `Clay`, as an `inject` of
    /// `{"id": id}` puts each over the wire.
    pub(crate) fn kiln_net(pots: &[&str], lumps: &[&str]) -> petritype::Net {
        use nets::kiln::{Lump, Pot};
        let mut net = nets::kiln::kiln(&petritype_runner::Params::new()).expect("kiln builds");
        stand_at_eight(&mut net);
        let greenware = net.place_ref::<Pot>("Greenware").expect("Greenware");
        for id in pots {
            net.put(greenware, Pot { id: id.to_string() });
        }
        let clay = net.place_ref::<Lump>("Clay").expect("Clay");
        for id in lumps {
            net.put(clay, Lump { id: id.to_string() });
        }
        net
    }

    /// The Rust runner's state machine carrying `nets`: a transport whose
    /// requests are answered at once, with every notification they bring,
    /// for nets whose transition functions run within the call that
    /// launches them.
    pub(crate) struct RunnerTransport {
        owner: Owner,
        lines: VecDeque<String>,
    }

    impl RunnerTransport {
        pub(crate) fn carrying(nets: Vec<petritype_runner::NetEntry>) -> Self {
            RunnerTransport {
                owner: Owner::new(
                    nets,
                    petritype_runner::StatusCell::default(),
                    std::time::Duration::from_secs(30),
                ),
                lines: VecDeque::new(),
            }
        }
    }

    impl RunnerTransport {
        /// Hands `input` to the owner, then a tick while it wants one,
        /// keeping the lines it writes.
        fn feed(&mut self, input: Input) {
            let mut input = Some(input);
            while let Some(next) = input.take() {
                for outgoing in self.owner.handle(next) {
                    if let Outgoing::Line(line) = outgoing {
                        self.lines.push_back(line);
                    }
                }
                if self.owner.wants_tick() {
                    input = Some(Input::Tick);
                }
            }
        }
    }

    impl Transport for RunnerTransport {
        fn send(&mut self, line: &str) -> Result<(), TransportError> {
            let request = Request::parse(line).map_err(|error| TransportError(error.message))?;
            self.feed(Input::Request(request));
            Ok(())
        }

        fn receive(&mut self) -> Result<Vec<String>, TransportError> {
            Ok(self.lines.drain(..).collect())
        }
    }

    /// A [`RunnerTransport`] the test keeps a hold of too, to hand the
    /// owner what a runner's loop would: a tick once a real-time limit has
    /// passed, and the return of a transition function, which the
    /// receiver handed back with it hears.
    #[derive(Clone)]
    pub(crate) struct SharedRunner(std::sync::Arc<std::sync::Mutex<RunnerTransport>>);

    impl SharedRunner {
        /// Carrying `nets`, and the receiver every return of a transition
        /// function of the net it loads is told on.
        pub(crate) fn carrying(
            nets: Vec<petritype_runner::NetEntry>,
        ) -> (Self, std::sync::mpsc::Receiver<()>) {
            let mut runner = RunnerTransport::carrying(nets);
            let (tell, heard) = std::sync::mpsc::channel();
            runner.owner.wake_on_return(move || {
                let _ = tell.send(());
            });
            (
                SharedRunner(std::sync::Arc::new(std::sync::Mutex::new(runner))),
                heard,
            )
        }

        /// Hands `input` to the owner, as a runner's loop does.
        pub(crate) fn feed(&self, input: Input) {
            self.0.lock().expect("not poisoned").feed(input);
        }
    }

    impl Transport for SharedRunner {
        fn send(&mut self, line: &str) -> Result<(), TransportError> {
            self.0.lock().expect("not poisoned").send(line)
        }

        fn receive(&mut self) -> Result<Vec<String>, TransportError> {
            self.0.lock().expect("not poisoned").receive()
        }
    }

    /// The command that runs a runner from the environment `just test`
    /// gives the suite, `runtime` `"rust"` or `"python"`: the Rust runner's
    /// binary, which carries every conformance net, or the Python runner's
    /// command line with its module made `module`. `None` where the
    /// environment names none.
    pub(crate) fn runner_command(runtime: &str, module: &str) -> Option<std::process::Command> {
        let argv: Vec<String> = match runtime {
            "rust" => vec![std::env::var("PETRITYPE_RUNNER_BIN").ok()?],
            _ => {
                let line = std::env::var("PETRITYPE_PYTHON_RUNNER").ok()?;
                let mut argv: Vec<String> = line.split_whitespace().map(str::to_string).collect();
                let at = argv.iter().position(|arg| arg == "--module")?;
                *argv.get_mut(at + 1)? = module.to_string();
                argv
            }
        };
        let (program, args) = argv
            .split_first()
            .filter(|(program, _)| !program.is_empty())?;
        let mut command = std::process::Command::new(program);
        command.args(args);
        Some(command)
    }

    /// A runner in a process of its own whose `load` asks for a simulated
    /// clock standing still at `.1`.
    pub(crate) struct StillAt(pub(crate) super::ChildTransport, pub(crate) &'static str);

    impl Transport for StillAt {
        fn send(&mut self, line: &str) -> Result<(), TransportError> {
            let mut value: Value =
                serde_json::from_str(line).map_err(|error| TransportError(error.to_string()))?;
            if value["method"] == "load" {
                value["params"]["clock"] = json!({"kind": "simulated", "start": self.1});
            }
            self.0.send(&value.to_string())
        }

        fn receive(&mut self) -> Result<Vec<String>, TransportError> {
            self.0.receive()
        }

        fn stderr(&mut self) -> Vec<String> {
            self.0.stderr()
        }

        fn set_wake(&mut self, wake: super::Wake) {
            self.0.set_wake(wake);
        }
    }

    /// A remote net live on `bakery` over [`BakeryTransport`].
    pub(crate) fn live_bakery() -> RemoteNet {
        let mut remote = RemoteNet::connect(BakeryTransport::new(), Some("bakery"), json!({}));
        for _ in 0..5 {
            remote.pump();
        }
        assert!(remote.is_live(), "{}", remote.status());
        remote
    }

    /// The Rust runner's conformance net `name`, `trays`, `transit` or
    /// `kitchen`, built in process as its example binary builds it, and the
    /// same net live over the runner's own state machine
    /// ([`RunnerTransport`]).
    pub(crate) fn conformance_net(name: &str) -> (petritype::Net, RemoteNet) {
        let built = match name {
            "trays" => nets::trays::trays(&petritype_runner::Params::new()),
            "kitchen" => nets::kitchen::kitchen(&petritype_runner::Params::new()),
            "transit" => nets::transit(serde_json::from_value(json!({})).expect("params")),
            _ => panic!("no conformance net {name:?} here"),
        }
        .unwrap_or_else(|error| panic!("{name} builds: {error}"));
        let transport = RunnerTransport::carrying(nets::registry(&no_steps()));
        let mut remote = RemoteNet::connect(transport, Some(name), json!({}));
        for _ in 0..5 {
            remote.pump();
        }
        assert!(remote.is_live(), "{}", remote.status());
        (built, remote)
    }

    /// The cabin's nested id.
    pub(crate) const CABIN: &str = "7";

    /// Answers the last request sent with `result`.
    pub(crate) fn answer(handle: &ScriptedHandle, result: Value) {
        let (id, _, _) = handle.sent_requests().pop().expect("a request was sent");
        handle.take_sent();
        handle.push(json!({ "id": id, "result": result }).to_string());
    }

    /// `describe`'s answer of a Rust net process carrying the one net `net`.
    pub(crate) fn describe(net: &str) -> Value {
        json!({"protocol_version": 4, "runtime": "rust", "runtime_version": "0.4.0",
               "nets": [{"name": net}]})
    }

    /// A place as a topology declares it that declares no type, its tokens
    /// with no JSON form.
    pub(crate) fn place(name: &str) -> Value {
        json!({"name": name, "type_name": null, "serializable": false})
    }

    /// A transition as a topology declares it, every field at the runners'
    /// defaults.
    pub(crate) fn transition(name: &str) -> Value {
        json!({"name": name, "runs": "thread", "waits_for_launch": false, "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false,
               "auto_concurrency": 1, "per_thread": 1, "priority": 0.0})
    }

    /// [`transition`] with `fields` set over its defaults.
    pub(crate) fn transition_with(name: &str, fields: Value) -> Value {
        let mut transition = transition(name);
        if let (Some(transition), Value::Object(fields)) = (transition.as_object_mut(), fields) {
            transition.extend(fields);
        }
        transition
    }

    /// The state of a transition that has not fired: switched on, enabled
    /// and firable at `degree` above 0, nothing in flight.
    pub(crate) fn transition_state(degree: u32) -> Value {
        json!({"switched_on": true, "enabled": degree > 0, "reserved": [], "in_flight": [], "between_tries": [],
               "enabling_degree": degree, "waiting_for_free_token": false,
               "firable": degree > 0, "waiting_for_thread": false, "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}})
    }

    /// A net's progress before any firing.
    pub(crate) fn no_progress() -> Value {
        json!({"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
               "last_landed": null, "last_progress_at": null})
    }

    /// The outer net: the bus (token 1) in `Depot` holding `aboard`
    /// passengers, and `Platform@Depot` with one passenger (token 2).
    pub(crate) fn city(aboard: usize) -> Value {
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "transit", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Depot", "type_name": "Vehicle", "serializable": true, "nested": true,
                     "stepping": "inner_first"},
                    {"name": "Platform@Depot", "type_name": "String", "serializable": true},
                ],
                "transitions": [transition("Board Depot")],
                "arcs": [
                    {"name": "passenger", "place": "Platform@Depot", "transition": "Board Depot",
                     "direction": "in", "does": "take"},
                    {"name": "vehicle", "place": "Depot", "transition": "Board Depot",
                     "direction": "in", "does": "take", "reaches": [{"place": "Door"}]},
                    {"name": "vehicle", "place": "Depot", "transition": "Board Depot",
                     "direction": "out", "count": 1},
                ],
                "tie_break": "first_declared",
            },
            "transitions": {"Board Depot": transition_state(1)},
            "marking": {"places": {
                "Depot": {"count": 1, "tokens": [{"id": "1", "label": "Vehicle { name: \"Bus 1\" }",
                    "nets": [{"name": "cabin", "nested_id": CABIN, "path": cabin_path(),
                              "template": "Cabin", "marking_stamp": 5, "count": aboard}]}]},
                "Platform@Depot": {"count": 1, "tokens": [{"id": "2", "label": "\"Dan\""}]},
            }},
            "progress": no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    /// The cabin's path: the bus's net, one level down.
    pub(crate) fn cabin_path() -> Value {
        json!([{"place": "Depot", "token": "1", "net": "cabin"}])
    }

    /// The cabin, with `door` tokens at its door.
    pub(crate) fn cabin(door: usize) -> Value {
        let tokens: Vec<Value> = (1..=door)
            .map(|id| json!({"id": id.to_string(), "label": format!("\"P{id}\"")}))
            .collect();
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "cabin", "generation": 1,
            "marking_stamp": 5, "running": false, "running_stamp": 0,
            "path": cabin_path(), "nested_id": CABIN, "template": "Cabin",
            "topology": {
                "places": [{"name": "Door", "type_name": null, "serializable": false},
                           {"name": "Seats", "type_name": null, "serializable": false}],
                "transitions": [transition("Sit")],
                "arcs": [
                    {"name": "passenger", "place": "Door", "transition": "Sit", "direction": "in",
                     "does": "take"},
                    {"name": "seats", "place": "Seats", "transition": "Sit", "direction": "out", "count": 1},
                ],
                "tie_break": "first_declared",
            },
            "transitions": {},
            "marking": {"places": {"Door": {"count": door, "tokens": tokens}}},
            "progress": no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    /// A small net with keys: `Forest` holding a robin (token 0, a bird) and
    /// a fox (token 1, a mammal), each keyed by `species` and `class`, and
    /// `Migrate` taking the oldest bird from it through a keyed arc into
    /// `Sky`, which declares no keys.
    pub(crate) fn zoo() -> Value {
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "zoo", "generation": 1,
            "marking_stamp": 3, "running": false, "running_stamp": 0,
            "topology": {
                "places": [
                    {"name": "Forest", "type_name": "Species", "serializable": true,
                     "keys": [{"name": "species", "kind": "string"},
                              {"name": "class", "kind": "string"}]},
                    {"name": "Sky", "type_name": "Species", "serializable": false},
                ],
                "transitions": [transition("Migrate")],
                "arcs": [
                    {"name": "species", "place": "Forest", "transition": "Migrate",
                     "direction": "in",
                     "does": "take",
                     "filter": {"function": "equal", "key": "class", "value": "Bird"}},
                    {"name": "sky", "place": "Sky", "transition": "Migrate", "direction": "out", "count": 1},
                ],
                "tie_break": "first_declared",
            },
            "transitions": {"Migrate": transition_state(1)},
            "marking": {"places": {
                "Forest": {"count": 2, "tokens": [
                    {"id": "0", "label": "Robin", "keys": {"species": "Robin", "class": "Bird"}},
                    {"id": "1", "label": "Fox", "keys": {"class": "Mammal", "species": "Fox"}},
                ]},
                "Sky": {"count": 0, "tokens": []},
            }},
            "progress": no_progress(),
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    /// A remote net live on [`zoo`], and the handle playing its process.
    pub(crate) fn live_zoo() -> (RemoteNet, ScriptedHandle) {
        let (transport, handle) = ScriptedTransport::new();
        let mut remote = RemoteNet::connect(transport, None, json!({}));
        remote.pump();
        answer(&handle, describe("zoo"));
        remote.pump();
        answer(
            &handle,
            json!({"status": "loaded", "generation": 1, "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        answer(&handle, zoo());
        remote.pump();
        assert!(remote.is_live(), "{:?}", remote.phase());
        (remote, handle)
    }

    /// A remote net live on [`city`], and the handle playing its process.
    pub(crate) fn live_city(aboard: usize) -> (RemoteNet, ScriptedHandle) {
        live_on(city(aboard))
    }

    /// A remote net live on `state`, a net called `transit`.
    pub(crate) fn live_on(state: Value) -> (RemoteNet, ScriptedHandle) {
        let (transport, handle) = ScriptedTransport::new();
        let mut remote = RemoteNet::connect(transport, None, json!({}));
        remote.pump();
        answer(&handle, describe("transit"));
        remote.pump();
        answer(
            &handle,
            json!({"status": "loaded", "generation": 1, "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        answer(&handle, state);
        remote.pump();
        assert!(remote.is_live(), "{:?}", remote.phase());
        (remote, handle)
    }

    /// A connection live on `state`, through a scripted transport playing a
    /// relay, which keeps no order between an answer and the stream.
    pub(crate) fn relay_on(state: Value) -> (RemoteNet, ScriptedHandle) {
        let (transport, handle) = ScriptedTransport::new();
        let mut remote = RemoteNet::connect(transport.out_of_order(), None, json!({}));
        remote.pump();
        answer(&handle, describe("transit"));
        remote.pump();
        answer(
            &handle,
            json!({"status": "loaded", "generation": 1, "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        answer(&handle, state);
        remote.pump();
        assert!(remote.is_live());
        handle.take_sent();
        (remote, handle)
    }

    /// [`city`] with the bus holding a second net, its luggage hold.
    pub(crate) fn city_with_hold(aboard: usize, stowed: usize) -> Value {
        let mut state = city(aboard);
        state["marking"]["places"]["Depot"]["tokens"][0]["nets"]
            .as_array_mut()
            .expect("the bus's nets")
            .push(json!({"name": "hold", "nested_id": "9",
                       "path": [{"place": "Depot", "token": "1", "net": "hold"}],
                       "template": "Hold", "marking_stamp": 5, "count": stowed}));
        state
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::{Value, json};

    use super::{
        Address, Mirror, PROTOCOL_VERSION, PathStep, changes_net, testing, wire, wrong_version,
    };

    /// Over a relay, a page of a place is installed at the mirror's stamp
    /// alone: one read before changes of the place the stream has since
    /// brought is asked again, and one that overtook the stream waits for
    /// the mirror to reach its stamp. Five passengers on the platform, of
    /// whom the state lists Dan alone.
    #[test]
    fn over_a_relay_a_page_is_installed_at_the_mirrors_stamp_alone() {
        use petritype::{PlaceId, TokenId};
        let platform = PlaceId::new(1);
        let (transport, handle) = super::ScriptedTransport::new();
        let mut remote = super::RemoteNet::connect(transport.out_of_order(), None, json!({}));
        remote.pump();
        testing::answer(&handle, testing::describe("transit"));
        remote.pump();
        testing::answer(
            &handle,
            json!({"status": "loaded", "generation": 1, "marking_stamp": 3, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        let mut state = testing::city(2);
        state["marking"]["places"]["Platform@Depot"]["count"] = json!(5);
        testing::answer(&handle, state);
        remote.pump();
        assert!(remote.is_live());
        handle.take_sent();
        let notify = |method: &str, id: u64, stamp: u64| {
            let mut params = json!({"place": "Platform@Depot", "id": id.to_string(),
                                    "marking_stamp": stamp, "running": false, "running_stamp": 0});
            if method == "added" {
                params["label"] = json!(format!("\"P{id}\""));
            }
            handle.push(json!({"method": method, "params": params}).to_string());
        };
        let page_asked = || {
            let sent = handle.sent_requests();
            handle.take_sent();
            assert_eq!(sent.len(), 1, "{sent:?}");
            assert_eq!(sent[0].1, "get_place_tokens");
            sent[0].0.clone()
        };
        let page = |id: &str, stamp: u64, tokens: &[u64]| {
            let tokens: Vec<Value> = tokens
                .iter()
                .map(|t| json!({"id": t.to_string(), "label": format!("\"P{t}\"")}))
                .collect();
            let count = tokens.len();
            handle.push(
                json!({"id": id, "result": {"place": "Platform@Depot", "marking_stamp": stamp,
                                            "count": count, "offset": 0, "limit": 200,
                                            "tokens": tokens,
                                            "running": false, "running_stamp": 0, "has_more": false}})
                .to_string(),
            );
        };
        let known = |remote: &super::RemoteNet| -> Vec<u64> {
            let place = remote.outer.mirror.place(platform).expect("the platform");
            place
                .tokens
                .iter()
                .map(|token: &TokenId| token.get())
                .collect()
        };

        // Passenger 30, unknown, leaves at 4: the platform's page is asked.
        notify("removed", 30, 4);
        remote.pump();
        let first = page_asked();
        // Passenger 31 arrives at 5, then the page read at 4 comes.
        notify("added", 31, 5);
        page(&first, 4, &[2, 3, 4, 5]);
        remote.pump();
        assert_eq!(known(&remote), [2, 31], "the page would undo the arrival");
        let again = page_asked();

        // The page asked again was read at 6, after passenger 3 left; it
        // comes ahead of that line.
        page(&again, 6, &[2, 4, 5, 31]);
        remote.pump();
        assert_eq!(known(&remote), [2, 31], "the stream is at 5");
        assert!(handle.sent_requests().is_empty());
        notify("removed", 3, 6);
        remote.pump();
        assert_eq!(known(&remote), [2, 4, 5, 31], "installed at 6");
        assert_eq!(
            remote
                .outer
                .mirror
                .place(platform)
                .expect("the platform")
                .count,
            4
        );
        assert!(handle.sent_requests().is_empty(), "nothing asked again");
    }

    /// A token's full value is forgotten when a change of it is heard, not
    /// when the stamp rule applies the change: a `mutated` that comes
    /// while a state is read is kept until the state is in, where it applies
    /// nothing, the state reflecting it, and Dan's value from before it goes
    /// as the line is heard, before the state comes.
    #[test]
    fn a_change_heard_while_a_state_is_read_forgets_the_value_though_the_state_reflects_it() {
        use petritype::TokenId;
        let (mut remote, handle) = testing::live_city(3);
        handle.take_sent();
        let dan = TokenId::new(2);
        remote.fetch_token(dan);
        testing::answer(
            &handle,
            json!({"id": "2", "place": "Platform@Depot", "type_name": "String",
                   "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "json", "value": "Dan"}),
        );
        remote.pump();
        assert!(remote.token_value(dan).is_some());

        handle.push(json!({"method": "stream_gap", "params": {"reason": "overflow"}}).to_string());
        remote.pump();
        let sent = handle.sent_requests();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].1, "get_state");
        handle.push(
            json!({"method": "mutated", "params": {"place": "Platform@Depot", "id": "2",
                                                   "label": "\"Daniel\"",
                                                   "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        assert!(!remote.is_live(), "the state is still being read");
        assert_eq!(remote.token_value(dan), None, "Dan's value from before");
        let mut state = testing::city(3);
        state["marking_stamp"] = json!(4);
        state["marking"]["places"]["Platform@Depot"]["tokens"][0]["label"] = json!("\"Daniel\"");
        testing::answer(&handle, state);
        remote.pump();
        assert!(remote.is_live());
        assert_eq!(remote.marking_stamp(), 4);
        assert_eq!(remote.token_value(dan), None, "Dan's value from before");
    }

    /// A state read again within a generation, after a gap in what was
    /// heard, lists every token and says nothing of their full values, and
    /// a change of any of them may have been among the lines missed: here
    /// Dan was renamed at stamp 4, a line the gap took. Every value held,
    /// and every failure to read one, goes when the state is in, and each
    /// token is asked again.
    #[test]
    fn a_state_read_after_a_gap_forgets_every_value_and_failure_held() {
        use petritype::TokenId;
        let (mut remote, handle) = testing::live_city(3);
        handle.take_sent();
        let (bus, dan) = (TokenId::new(1), TokenId::new(2));
        remote.fetch_token(dan);
        testing::answer(
            &handle,
            json!({"id": "2", "place": "Platform@Depot", "type_name": "String",
                   "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "json", "value": "Dan"}),
        );
        remote.pump();
        remote.fetch_token(bus);
        let (id, _, _) = handle.sent_requests().pop().expect("the bus is read");
        handle.take_sent();
        handle.push(
            json!({"id": id, "error": {"code": "internal", "message": "not now"}}).to_string(),
        );
        remote.pump();
        assert!(remote.token_value(dan).is_some());
        assert!(remote.outer.token_unfetchable(bus));

        // The line at 4 is lost: the one at 5 is a gap.
        handle.push(
            json!({"method": "added", "params": {"place": "Platform@Depot", "id": "3",
                                                 "label": "\"Eve\"",
                                                 "marking_stamp": 5, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        let sent = handle.sent_requests();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].1, "get_state");
        let mut state = testing::city(3);
        state["marking_stamp"] = json!(5);
        state["marking"]["places"]["Platform@Depot"] = json!({"count": 2, "tokens": [
            {"id": "2", "label": "\"Daniel\""}, {"id": "3", "label": "\"Eve\""}]});
        testing::answer(&handle, state);
        remote.pump();
        assert!(remote.is_live());
        assert_eq!(remote.marking_stamp(), 5);
        assert_eq!(
            remote.token_value(dan),
            None,
            "Dan's value from before the gap"
        );
        assert!(
            !remote.outer.token_unfetchable(bus),
            "the bus's failure from before the gap"
        );
        remote.fetch_token(dan);
        remote.fetch_token(bus);
        let asked: Vec<(String, Value)> = handle
            .sent_requests()
            .into_iter()
            .map(|(_, method, params)| (method, params))
            .collect();
        assert_eq!(
            asked,
            [
                ("get_token".to_string(), json!({"id": "2"})),
                ("get_token".to_string(), json!({"id": "1"}))
            ]
        );
    }

    /// The same for an inner view's net: the canvas shows the bus's cabin,
    /// whose passenger P1's value is held, and a gap in the cabin's
    /// stamps reads its state again, of the generation it had.
    #[test]
    fn an_inner_views_state_read_after_a_gap_forgets_every_value_held() {
        use petritype::{PlaceId, TokenId};
        let (mut remote, handle) = testing::live_city(2);
        handle.take_sent();
        assert!(remote.descend(PlaceId::new(0), TokenId::new(1)));
        testing::answer(&handle, testing::cabin(2));
        remote.pump();
        assert!(remote.canvas_net().is_some());
        let p1 = TokenId::new(1);
        remote.fetch_token(p1);
        let sent = handle.sent_requests();
        assert_eq!(
            (sent[0].1.as_str(), &sent[0].2),
            (
                "get_token",
                &json!({"id": "1", "nested_id": testing::CABIN})
            )
        );
        testing::answer(
            &handle,
            json!({"id": "1", "place": "Door", "type_name": "String",
                   "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "json",
                   "value": "P1", "path": testing::cabin_path(), "nested_id": testing::CABIN}),
        );
        remote.pump();
        assert!(remote.token_value(p1).is_some());

        // The cabin's line at 6 is lost: the one at 7 is a gap.
        handle.push(
            json!({"method": "nested", "params": {
                "path": testing::cabin_path(), "nested_id": testing::CABIN,
                "event": {"method": "added", "params": {"place": "Door", "id": "3",
                                                        "label": "\"P3\"",
                                                        "marking_stamp": 7,
                                                        "running": false, "running_stamp": 0}},
                "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        let sent = handle.sent_requests();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            (sent[0].1.as_str(), &sent[0].2),
            ("get_state", &json!({"nested_id": testing::CABIN}))
        );
        let mut state = testing::cabin(3);
        state["marking_stamp"] = json!(7);
        testing::answer(&handle, state);
        remote.pump();
        assert_eq!(remote.marking_stamp(), 7);
        assert_eq!(
            remote.token_value(p1),
            None,
            "P1's value from before the gap"
        );
    }

    /// The id of the one request sent since the last look, a `get_token`
    /// of `id`.
    fn token_read(handle: &super::ScriptedHandle, id: &str) -> String {
        let sent = handle.sent_requests();
        handle.take_sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            (sent[0].1.as_str(), &sent[0].2),
            ("get_token", &json!({ "id": id }))
        );
        sent[0].0.clone()
    }

    /// Over a relay a `get_token` answer travels apart from the stream: one
    /// read at a lower stamp than a change of the token heard while it was
    /// in the air is of the token before it. It is not kept, and the token
    /// is asked again, once; the answer to that is kept.
    #[test]
    fn over_a_relay_a_token_read_in_the_air_when_it_changed_is_asked_again() {
        use petritype::TokenId;
        let (mut remote, handle) = testing::relay_on(testing::city(3));
        let dan = TokenId::new(2);
        let answer = |id: &str, name: &str| {
            handle.push(
                json!({"id": id, "result": {"id": "2", "place": "Platform@Depot",
                                            "type_name": "String",
                                            "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "json",
                                            "value": name}})
                .to_string(),
            );
        };
        remote.fetch_token(dan);
        let first = token_read(&handle, "2");
        // Dan is renamed, and the answer read before that comes after it.
        handle.push(
            json!({"method": "mutated", "params": {"place": "Platform@Depot", "id": "2",
                                                   "label": "\"Daniel\"",
                                                   "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        answer(&first, "Dan");
        remote.pump();
        assert_eq!(remote.token_value(dan), None, "read before the change");
        let again = token_read(&handle, "2");
        remote.fetch_token(dan);
        assert!(handle.sent_requests().is_empty(), "one read at a time");
        answer(&again, "Daniel");
        remote.pump();
        assert_eq!(
            remote.token_value(dan),
            Some(&super::TokenValue::Json(json!("Daniel")))
        );
        assert!(handle.sent_requests().is_empty());
    }

    /// The same for a change of a net a token holds: the bus is read, and a
    /// passenger boards its cabin before the answer comes. The answer's
    /// count of the cabin, read before the passenger came, would put the
    /// badge back; it is not kept, and the bus is read again.
    #[test]
    fn over_a_relay_a_read_in_the_air_when_a_net_its_token_holds_changed_is_asked_again() {
        use petritype::{PlaceId, TokenId};
        let (mut remote, handle) = testing::relay_on(testing::city(3));
        let (depot, bus) = (PlaceId::new(0), TokenId::new(1));
        let answer = |id: &str, aboard: usize| {
            handle.push(
                json!({"id": id, "result": {
                    "id": "1", "place": "Depot", "type_name": "Vehicle",
                    "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "text",
                    "text": format!("Vehicle {{ name: \"Bus 1\", aboard: {aboard} }}"),
                    "nets": [{"name": "cabin", "nested_id": testing::CABIN,
                              "path": testing::cabin_path(), "template": "Cabin",
                              "marking_stamp": 5, "count": aboard}]}})
                .to_string(),
            );
        };
        remote.fetch_token(bus);
        let first = token_read(&handle, "1");
        handle.push(
            json!({"method": "nested", "params": {
                "path": testing::cabin_path(), "nested_id": testing::CABIN,
                "event": {"method": "added", "params": {"place": "Door", "id": "9",
                                                        "label": "\"P9\"",
                                                        "marking_stamp": 6,
                                                        "running": false, "running_stamp": 0}},
                "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        answer(&first, 3);
        remote.pump();
        assert_eq!(
            remote.outer.mirror.inner_count(depot, bus),
            Some(4),
            "the passenger who boarded is counted"
        );
        assert_eq!(remote.token_value(bus), None, "read before the boarding");
        let again = token_read(&handle, "1");
        answer(&again, 4);
        remote.pump();
        assert_eq!(remote.outer.mirror.inner_count(depot, bus), Some(4));
        assert_eq!(
            remote.token_value(bus),
            Some(&super::TokenValue::Text(
                "Vehicle { name: \"Bus 1\", aboard: 4 }".into()
            ))
        );
    }

    /// The same for a state read again after a gap: Dan's read is in the
    /// air when a stretch of the stream is lost, Dan is renamed in it, and
    /// the state read after the gap comes before the answer read before
    /// it. That answer is not kept, and Dan is asked again.
    #[test]
    fn over_a_relay_a_token_read_in_the_air_when_a_state_after_a_gap_is_in_is_asked_again() {
        use petritype::TokenId;
        let (mut remote, handle) = testing::relay_on(testing::city(3));
        let dan = TokenId::new(2);
        let answer = |id: &str, name: &str| {
            handle.push(
                json!({"id": id, "result": {"id": "2", "place": "Platform@Depot",
                                            "type_name": "String",
                                            "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "json",
                                            "value": name}})
                .to_string(),
            );
        };
        remote.fetch_token(dan);
        let first = token_read(&handle, "2");
        handle.push(json!({"method": "stream_gap", "params": {"reason": "overflow"}}).to_string());
        remote.pump();
        let sent = handle.sent_requests();
        handle.take_sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].1, "get_state");
        let mut state = testing::city(3);
        state["marking_stamp"] = json!(4);
        state["marking"]["places"]["Platform@Depot"]["tokens"][0]["label"] = json!("\"Daniel\"");
        handle.push(json!({"id": sent[0].0, "result": state}).to_string());
        answer(&first, "Dan");
        remote.pump();
        assert!(remote.is_live());
        assert_eq!(remote.token_value(dan), None, "read before the gap");
        let again = token_read(&handle, "2");
        answer(&again, "Daniel");
        remote.pump();
        assert_eq!(
            remote.token_value(dan),
            Some(&super::TokenValue::Json(json!("Daniel")))
        );
        assert!(handle.sent_requests().is_empty());
    }

    /// A change of a net a token holds, heard while the state of the
    /// token's own net is being read: the state will say the count, and
    /// nothing of the value. The bus's value from before a passenger boarded
    /// its cabin goes as the line is heard, the bus found by the line's path
    /// or, on a line whose path does not read, as the mirror before the
    /// state knows it.
    #[test]
    fn a_change_of_a_tokens_net_heard_while_its_nets_state_is_read_forgets_its_value() {
        use petritype::TokenId;
        for path in [testing::cabin_path(), json!("Depot/1/cabin")] {
            let (mut remote, handle) = testing::relay_on(testing::city(3));
            let bus = TokenId::new(1);
            remote.fetch_token(bus);
            let read = token_read(&handle, "1");
            handle.push(
                json!({"id": read, "result": {
                    "id": "1", "place": "Depot", "type_name": "Vehicle",
                    "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "text",
                    "text": "Vehicle { name: \"Bus 1\", aboard: 3 }",
                    "nets": [{"name": "cabin", "nested_id": testing::CABIN,
                              "path": testing::cabin_path(), "template": "Cabin", "marking_stamp": 5, "count": 3}]}})
                .to_string(),
            );
            remote.pump();
            assert!(remote.token_value(bus).is_some());

            handle.push(
                json!({"method": "stream_gap", "params": {"reason": "overflow"}}).to_string(),
            );
            remote.pump();
            let sent = handle.sent_requests();
            assert_eq!(sent.len(), 1, "{sent:?}");
            assert_eq!(sent[0].1, "get_state");
            handle.push(
                json!({"method": "nested", "params": {
                    "path": path, "nested_id": testing::CABIN,
                    "event": {"method": "added", "params": {"place": "Door", "id": "9",
                                                            "label": "\"P9\"",
                                                            "marking_stamp": 6,
                                                            "running": false, "running_stamp": 0}},
                    "marking_stamp": 3, "running": false, "running_stamp": 0}})
                .to_string(),
            );
            remote.pump();
            assert!(!remote.is_live(), "the state is still being read");
            assert_eq!(
                remote.token_value(bus),
                None,
                "the bus before the passenger boarded, by the path {path}"
            );
        }
    }

    /// The bus read with three aboard, as its JSON writes its cabin.
    fn bus_value(aboard: usize) -> Value {
        let door: Vec<String> = (1..=aboard).map(|n| format!("P{n}")).collect();
        json!({"id": "1", "place": "Depot", "type_name": "Vehicle",
               "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "json",
               "value": {"name": "Bus 1", "cabin": {"template": "Cabin",
                                                    "marking": {"Door": door, "Seats": []}}},
               "nets": [{"name": "cabin", "nested_id": testing::CABIN,
                         "path": testing::cabin_path(), "template": "Cabin",
                         "marking_stamp": 5, "count": aboard}]})
    }

    /// `Board Depot` takes Dan and the bus, its transition function puts
    /// Dan into the cabin, and its landing passes the bus on under its id:
    /// the cabin's line comes while the bus is in flight, when no token the
    /// mirror lists holds the cabin. The bus's value read before the firing
    /// is not its value after, and goes at the landing; the selection reads
    /// it again.
    #[test]
    fn a_token_a_landing_passes_on_is_read_again() {
        use petritype::{PlaceId, TokenId};
        let (mut remote, handle) = testing::live_city(3);
        handle.take_sent();
        let (depot, bus) = (PlaceId::new(0), TokenId::new(1));
        remote.fetch_token(bus);
        testing::answer(&handle, bus_value(3));
        remote.pump();
        assert!(remote.token_value(bus).is_some());

        let tell = |method: &str, params: Value| {
            handle.push(json!({"method": method, "params": params}).to_string());
        };
        tell(
            "launched",
            json!({"firing": 1, "transition": "Board Depot",
                   "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "passenger", "place": "Platform@Depot", "id": "2",
                               "does": "take"},
                              {"arc": "vehicle", "place": "Depot", "id": "1", "does": "take"}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        tell(
            "nested",
            json!({"path": testing::cabin_path(), "nested_id": testing::CABIN,
                   "event": {"method": "added", "params": {"place": "Door", "id": "4",
                                                           "label": "\"Dan\"", "firing": 1,
                                                           "marking_stamp": 6,
                                                           "running": false, "running_stamp": 0}},
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        tell(
            "landed",
            json!({"firing": 1, "transition": "Board Depot",
                   "produced": [{"arc": "vehicle", "place": "Depot", "id": "1",
                                 "label": "Vehicle { name: \"Bus 1\" }"}],
                   "duration_ms": 0.1, "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(remote.marking_stamp(), 5);
        assert_eq!(
            remote.outer.mirror.inner_count(depot, bus),
            Some(4),
            "the cabin's count carried through the flight"
        );
        assert_eq!(
            remote.token_value(bus),
            None,
            "the bus's value from before its firing"
        );
        remote.fetch_token(bus);
        let sent = handle.sent_requests();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            (sent[0].1.as_str(), &sent[0].2),
            ("get_token", &json!({"id": "1"}))
        );
        testing::answer(&handle, bus_value(4));
        remote.pump();
        assert_eq!(
            remote.token_value(bus),
            Some(&super::TokenValue::Json(bus_value(4)["value"].clone()))
        );
    }

    /// Dan and the bus are read, and `Board Depot` takes them both before
    /// the reads are answered: a token a firing took is in no place, and
    /// each answer is `unknown_token` (protocol §6.5). The firing fails and
    /// puts them back where they stood: a failure to read either, recorded
    /// while it was in flight, does not stand once it is back, and each is
    /// asked again.
    #[test]
    fn a_failure_to_read_a_token_in_flight_does_not_stand_once_it_is_put_back() {
        use petritype::TokenId;
        let (mut remote, handle) = testing::live_city(3);
        handle.take_sent();
        let (bus, dan) = (TokenId::new(1), TokenId::new(2));
        remote.fetch_token(dan);
        remote.fetch_token(bus);
        let reads: Vec<String> = handle
            .sent_requests()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        handle.take_sent();
        assert_eq!(reads.len(), 2);
        let tell = |method: &str, params: Value| {
            handle.push(json!({"method": method, "params": params}).to_string());
        };
        tell(
            "launched",
            json!({"firing": 1, "transition": "Board Depot",
                   "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "passenger", "place": "Platform@Depot", "id": "2",
                               "does": "take"},
                              {"arc": "vehicle", "place": "Depot", "id": "1", "does": "take"}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        for id in &reads {
            handle.push(
                json!({"id": id, "error": {"code": "unknown_token",
                                           "message": "no token with that id"}})
                .to_string(),
            );
        }
        remote.pump();
        assert!(remote.outer.token_unfetchable(dan) && remote.outer.token_unfetchable(bus));

        tell(
            "failed",
            json!({"firing": 1, "transition": "Board Depot", "kind": "transition_function",
                   "error": "the doors stuck",
                   "put_back": [{"arc": "passenger", "place": "Platform@Depot", "id": "2"},
                                {"arc": "vehicle", "place": "Depot", "id": "1"}],
                   "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(remote.marking_stamp(), 5);
        assert!(
            !remote.outer.token_unfetchable(dan),
            "Dan's failure from his flight"
        );
        assert!(
            !remote.outer.token_unfetchable(bus),
            "the bus's failure from its flight"
        );
        remote.fetch_token(dan);
        remote.fetch_token(bus);
        let asked: Vec<(String, Value)> = handle
            .sent_requests()
            .into_iter()
            .map(|(_, method, params)| (method, params))
            .collect();
        assert_eq!(
            asked,
            [
                ("get_token".to_string(), json!({"id": "2"})),
                ("get_token".to_string(), json!({"id": "1"}))
            ]
        );
    }

    /// The same for a token a landing passes on: the bus is read while
    /// `Board Depot` holds it, and once the landing passes it on under its
    /// id, that failure does not stand and the bus is asked again.
    #[test]
    fn a_failure_to_read_a_token_in_flight_does_not_stand_once_a_landing_passes_it_on() {
        use petritype::TokenId;
        let (mut remote, handle) = testing::live_city(3);
        handle.take_sent();
        let bus = TokenId::new(1);
        let tell = |method: &str, params: Value| {
            handle.push(json!({"method": method, "params": params}).to_string());
        };
        tell(
            "launched",
            json!({"firing": 1, "transition": "Board Depot",
                   "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "passenger", "place": "Platform@Depot", "id": "2",
                               "does": "take"},
                              {"arc": "vehicle", "place": "Depot", "id": "1", "does": "take"}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        remote.fetch_token(bus);
        let (id, _, _) = handle.sent_requests().pop().expect("the bus is read");
        handle.take_sent();
        handle.push(
            json!({"id": id, "error": {"code": "unknown_token", "message": "no token 1"}})
                .to_string(),
        );
        remote.pump();
        assert!(remote.outer.token_unfetchable(bus));
        tell(
            "landed",
            json!({"firing": 1, "transition": "Board Depot",
                   "produced": [{"arc": "vehicle", "place": "Depot", "id": "1",
                                 "label": "Vehicle { name: \"Bus 1\" }"}],
                   "duration_ms": 0.1, "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert!(!remote.outer.token_unfetchable(bus));
        remote.fetch_token(bus);
        let sent = handle.sent_requests();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            (sent[0].1.as_str(), &sent[0].2),
            ("get_token", &json!({"id": "1"}))
        );
    }

    /// Over a relay, the `unknown_token` of a read made while Dan was in
    /// flight can come after the failure that put him back: the read was
    /// marked as the failure was heard, so its answer is not kept, and Dan
    /// is asked again at once.
    #[test]
    fn over_a_relay_a_failure_to_read_answered_after_the_token_is_put_back_is_not_kept() {
        use petritype::TokenId;
        let (mut remote, handle) = testing::relay_on(testing::city(3));
        let dan = TokenId::new(2);
        remote.fetch_token(dan);
        let first = token_read(&handle, "2");
        let tell = |method: &str, params: Value| {
            handle.push(json!({"method": method, "params": params}).to_string());
        };
        tell(
            "launched",
            json!({"firing": 1, "transition": "Board Depot",
                   "launched_at": "2026-12-08T10:00:00.000Z",
                   "tokens": [{"arc": "passenger", "place": "Platform@Depot", "id": "2",
                               "does": "take"},
                              {"arc": "vehicle", "place": "Depot", "id": "1", "does": "take"}],
                   "marking_stamp": 4, "running": false, "running_stamp": 0}),
        );
        tell(
            "failed",
            json!({"firing": 1, "transition": "Board Depot", "kind": "transition_function",
                   "error": "the doors stuck",
                   "put_back": [{"arc": "passenger", "place": "Platform@Depot", "id": "2"},
                                {"arc": "vehicle", "place": "Depot", "id": "1"}],
                   "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        handle.push(
            json!({"id": first, "error": {"code": "unknown_token",
                                          "message": "no token with that id"}})
            .to_string(),
        );
        remote.pump();
        assert!(
            !remote.outer.token_unfetchable(dan),
            "the answer from his flight"
        );
        let again = token_read(&handle, "2");
        handle.push(
            json!({"id": again, "result": {"id": "2", "place": "Platform@Depot",
                                           "type_name": "String",
                                           "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "json",
                                           "value": "Dan"}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(
            remote.token_value(dan),
            Some(&super::TokenValue::Json(json!("Dan")))
        );
    }

    /// A caller replaces the bus in place. The replacement brings nets of
    /// its own, under new nested ids, and a `mutated` carries no `nets`
    /// (protocol §12.2): the cabin the mirror knew is not the bus's now. Its
    /// nets are not known until read, Descend says so meanwhile, and the bus
    /// is read again though nothing shows it; the answer gives its new
    /// cabin.
    #[test]
    fn a_token_replaced_in_a_nested_place_has_its_nets_read_again_though_not_shown() {
        use petritype::{PlaceId, TokenId};
        let (mut remote, handle) = testing::live_city(3);
        handle.take_sent();
        let (depot, bus) = (PlaceId::new(0), TokenId::new(1));
        assert_eq!(remote.outer.mirror.inner_count(depot, bus), Some(3));
        handle.push(
            json!({"method": "mutated", "params": {"place": "Depot", "id": "1",
                                                   "label": "Vehicle { name: \"Bus 2\" }",
                                                   "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(remote.marking_stamp(), 4);
        assert_eq!(
            remote.outer.mirror.inner_nets(depot, bus),
            None,
            "the cabin from before the replace"
        );
        assert_eq!(
            remote.inner_blocker(depot, bus).as_deref(),
            Some("this token's nets are not known yet")
        );
        let sent = handle.sent_requests();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            (sent[0].1.as_str(), &sent[0].2),
            ("get_token", &json!({"id": "1"}))
        );
        testing::answer(
            &handle,
            json!({"id": "1", "place": "Depot", "type_name": "Vehicle",
                   "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "text",
                   "text": "Vehicle { name: \"Bus 2\" }",
                   "nets": [{"name": "cabin", "nested_id": "12", "path": testing::cabin_path(),
                             "template": "Cabin", "marking_stamp": 0, "count": 0}]}),
        );
        remote.pump();
        let nets = remote
            .outer
            .mirror
            .inner_nets(depot, bus)
            .expect("the bus's nets");
        assert_eq!(nets.len(), 1);
        assert_eq!(nets[0].nested_id, "12");
        assert_eq!(remote.outer.mirror.inner_count(depot, bus), Some(0));
        assert_eq!(remote.inner_blocker(depot, bus), None);
        assert!(handle.sent_requests().is_empty());
    }

    /// A token's JSON holds the state of its nets, each of their tokens in
    /// its own JSON form, nets and all (protocol §12.5): the bus's holds the
    /// luggage in the bag in its cabin's racks. A line about the luggage net
    /// names the bus at the first step of its path, though the mirror knows
    /// the bus to hold the cabin alone, and the bus's value from before it
    /// goes.
    #[test]
    fn a_change_of_a_net_deeper_inside_a_token_forgets_its_value() {
        use petritype::TokenId;
        let (mut remote, handle) = testing::live_city(3);
        handle.take_sent();
        let bus = TokenId::new(1);
        remote.fetch_token(bus);
        testing::answer(&handle, bus_value(3));
        remote.pump();
        assert!(remote.token_value(bus).is_some());
        let mut path = testing::cabin_path();
        path.as_array_mut()
            .expect("the cabin's path")
            .push(json!({"place": "Racks", "token": "3", "net": "luggage"}));
        handle.push(
            json!({"method": "nested", "params": {
                "path": path, "nested_id": "9",
                "event": {"method": "added", "params": {"place": "Hold", "id": "1",
                                                        "label": "\"a coat\"",
                                                        "marking_stamp": 2,
                                                        "running": false, "running_stamp": 0}},
                "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        assert_eq!(
            remote.token_value(bus),
            None,
            "the bus before its luggage changed"
        );
    }

    /// Over a relay, a bus that arrives in the depot is read for its nets.
    /// A passenger boards its cabin while that read is in the air: the line
    /// reaches no token the mirror knows to hold the cabin, the bus's nets
    /// not being known yet, but its path names the bus, so the answer read
    /// before the boarding, whose count would stay one short, is not kept,
    /// and the bus is read again.
    #[test]
    fn over_a_relay_a_read_for_a_tokens_nets_in_the_air_when_one_changed_is_asked_again() {
        use petritype::{PlaceId, TokenId};
        let (mut remote, handle) = testing::relay_on(testing::city(3));
        let (depot, coach) = (PlaceId::new(0), TokenId::new(5));
        handle.push(
            json!({"method": "added", "params": {"place": "Depot", "id": "5",
                                                 "label": "Vehicle { name: \"Coach\" }",
                                                 "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        remote.pump();
        let first = token_read(&handle, "5");
        // The cabin's one passenger came at its stamp 2.
        let answer = |id: &str, aboard: usize| {
            handle.push(
                json!({"id": id, "result": {
                    "id": "5", "place": "Depot", "type_name": "Vehicle",
                    "marking_stamp": 4, "running": false, "running_stamp": 0, "kind": "text",
                    "text": format!("Vehicle {{ name: \"Coach\", aboard: {aboard} }}"),
                    "nets": [{"name": "cabin", "nested_id": "20",
                              "path": [{"place": "Depot", "token": "5", "net": "cabin"}],
                              "template": "Cabin", "marking_stamp": 1 + aboard, "count": aboard}]}})
                .to_string(),
            );
        };
        handle.push(
            json!({"method": "nested", "params": {
                "path": [{"place": "Depot", "token": "5", "net": "cabin"}], "nested_id": "20",
                "event": {"method": "added", "params": {"place": "Door", "id": "1",
                                                        "label": "\"P1\"",
                                                        "marking_stamp": 2,
                                                        "running": false, "running_stamp": 0}},
                "marking_stamp": 4, "running": false, "running_stamp": 0}})
            .to_string(),
        );
        answer(&first, 0);
        remote.pump();
        assert_eq!(
            remote.outer.mirror.inner_count(depot, coach),
            None,
            "the count read before the boarding"
        );
        let again = token_read(&handle, "5");
        answer(&again, 1);
        remote.pump();
        assert_eq!(remote.outer.mirror.inner_count(depot, coach), Some(1));
    }

    /// Under a projection of the mammals, the fox is replaced in place by a
    /// bird and leaves the view as a `removed`; replaced again while hidden,
    /// which a `hidden` tells without naming it; and replaced by a mammal
    /// once more, which brings it back as an `added` under its id (protocol
    /// §13.4). Its value read before it left is not its value now: an
    /// `added` of a token is a change of it.
    #[test]
    fn a_token_back_in_view_under_a_projection_is_read_again() {
        use petritype::TokenId;
        let (mut remote, handle) = testing::live_zoo();
        handle.take_sent();
        let fox = TokenId::new(1);
        let mut mammals = crate::filter::TokenFilter::default();
        mammals.toggle("class", "Mammal".into());
        remote.project(Some(&mammals.effective()));
        let mut state = testing::zoo();
        state["marking_stamp"] = json!(4);
        state["marking"]["places"]["Forest"] = json!({
            "count": 2, "matching": 1,
            "tokens": [{"id": "1", "label": "Fox", "keys": {"class": "Mammal", "species": "Fox"}}]
        });
        testing::answer(&handle, state);
        remote.pump();
        assert!(remote.is_projected());
        let fox_value = |id: &str, name: &str| {
            json!({"id": id, "result": {"id": "1", "place": "Forest", "type_name": "Species",
                                        "marking_stamp": 3, "running": false, "running_stamp": 0, "kind": "json",
                                        "value": {"species": name, "class": "Mammal"}}})
            .to_string()
        };
        let token_reads = |handle: &super::ScriptedHandle| -> Vec<String> {
            let reads = handle
                .sent_requests()
                .into_iter()
                .filter(|(_, method, params)| {
                    method == "get_token" && params == &json!({"id": "1"})
                })
                .map(|(id, _, _)| id)
                .collect();
            handle.take_sent();
            reads
        };
        remote.fetch_token(fox);
        let read = token_reads(&handle);
        assert_eq!(read.len(), 1);
        handle.push(fox_value(&read[0], "Fox"));
        remote.pump();
        assert!(remote.token_value(fox).is_some());

        let tell = |method: &str, params: Value| {
            handle.push(json!({"method": method, "params": params}).to_string());
        };
        tell(
            "removed",
            json!({"place": "Forest", "id": "1", "marking_stamp": 5, "running": false, "running_stamp": 0}),
        );
        tell(
            "hidden",
            json!({"kind": "mutated", "place": "Forest", "marking_stamp": 6,
                   "running": false, "running_stamp": 0}),
        );
        tell(
            "added",
            json!({"place": "Forest", "id": "1", "label": "Arctic Fox",
                   "keys": {"class": "Mammal", "species": "Arctic Fox"},
                   "marking_stamp": 7, "running": false, "running_stamp": 0}),
        );
        remote.pump();
        assert_eq!(remote.marking_stamp(), 7);
        assert_eq!(remote.token_value(fox), None, "the fox from before it left");
        handle.take_sent();
        remote.fetch_token(fox);
        let read = token_reads(&handle);
        assert_eq!(read.len(), 1, "the fox is read again");
        handle.push(fox_value(&read[0], "Arctic Fox"));
        remote.pump();
        assert_eq!(
            remote.token_value(fox),
            Some(&super::TokenValue::Json(
                json!({"species": "Arctic Fox", "class": "Mammal"})
            ))
        );
    }

    /// The first line of code after the doc comment of this file in which a
    /// line begins with `opening`: the item rustdoc gives it to.
    fn documented(opening: &str) -> &'static str {
        let source = include_str!("mod.rs");
        let at = source
            .find(&format!("/// {opening}"))
            .unwrap_or_else(|| panic!("no doc line begins {opening:?}"));
        source[at..]
            .lines()
            .map(str::trim_start)
            .find(|line| !line.starts_with("///"))
            .expect("an item after it")
    }

    /// Each of the notification handlers' doc comments sits on the function
    /// it is about, where rustdoc shows it.
    #[test]
    fn the_notification_handlers_are_documented_where_they_are_declared() {
        assert!(
            documented("Handles a notification: ").starts_with("fn on_notification("),
            "{}",
            documented("Handles a notification: ")
        );
        assert!(
            documented("Takes the earliest instant anything is due")
                .starts_with("fn tell_next_due("),
            "{}",
            documented("Takes the earliest instant anything is due")
        );
    }

    const MUTATING_METHODS: [&str; 13] = [
        "fire",
        "step",
        "launch",
        "start",
        "stop",
        "reset",
        "inject",
        "switch_on",
        "switch_off",
        "press",
        "set_param",
        "advance",
        "set_clock_rate",
    ];

    fn path_step_strategy() -> impl Strategy<Value = PathStep> {
        prop_oneof![
            (any::<String>(), any::<String>(), any::<String>())
                .prop_map(|(place, token, net)| PathStep::token(place, token, net)),
            any::<String>().prop_map(PathStep::subnet),
        ]
    }

    fn method_name_strategy() -> impl Strategy<Value = String> {
        let mutating = prop::sample::select(
            MUTATING_METHODS
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>(),
        );
        let reads = prop::sample::select(vec![
            "get_state".to_string(),
            "get_token".to_string(),
            "get_place_tokens".to_string(),
            "distinct".to_string(),
            "query".to_string(),
            "set_filter".to_string(),
            "describe".to_string(),
            "load".to_string(),
            "cancel".to_string(),
        ]);
        prop_oneof![
            3 => mutating,
            3 => reads,
            2 => any::<String>(),
        ]
    }

    #[derive(Debug, Clone)]
    enum CanvasOp {
        BumpSame,
        ReloadOuter,
        DescendKept,
        Ascend,
    }

    fn canvas_op_strategy() -> impl Strategy<Value = CanvasOp> {
        prop_oneof![
            3 => Just(CanvasOp::BumpSame),
            2 => Just(CanvasOp::ReloadOuter),
            3 => Just(CanvasOp::DescendKept),
            3 => Just(CanvasOp::Ascend),
        ]
    }

    proptest! {
        #![proptest_config(crate::prop::config(128))]

        #[test]
        fn path_step_json_round_trips_arbitrary_utf8(
            step in path_step_strategy(),
            path in prop::collection::vec(path_step_strategy(), 0..=8),
            extra_val in any::<String>(),
        ) {
            let encoded = step.json();
            let decoded: PathStep = serde_json::from_value(encoded.clone()).expect("deserializes");
            prop_assert_eq!(&decoded, &step);

            match &step {
                PathStep::Token { place, .. } | PathStep::Subnet { place } => {
                    prop_assert_eq!(step.place(), place.as_str());
                }
            }

            // Extra unknown fields are ignored (protocol §2).
            let mut with_extra = encoded;
            with_extra
                .as_object_mut()
                .expect("object")
                .insert("unknown_extra_field".to_string(), Value::String(extra_val));
            let decoded_extra: PathStep =
                serde_json::from_value(with_extra).expect("ignores extra fields");
            prop_assert_eq!(decoded_extra, step);

            // Whole paths round-trip.
            let encoded_path = Value::Array(path.iter().map(PathStep::json).collect());
            let decoded_path: Vec<PathStep> =
                serde_json::from_value(encoded_path).expect("path deserializes");
            prop_assert_eq!(decoded_path, path);
        }

        #[test]
        fn path_step_rejects_malformed_shapes(
            place in any::<String>(),
            only in any::<String>(),
        ) {
            // Missing `place`.
            let empty = json!({});
            prop_assert!(serde_json::from_value::<PathStep>(empty).is_err());
            // Non-object.
            prop_assert!(serde_json::from_value::<PathStep>(Value::String(place.clone())).is_err());
            // `token` without `net`, and `net` without `token`.
            let only_token = json!({"place": place, "token": only});
            prop_assert!(serde_json::from_value::<PathStep>(only_token).is_err());
            let only_net = json!({"place": place, "net": only});
            prop_assert!(serde_json::from_value::<PathStep>(only_net).is_err());
            // Non-string fields.
            let num_place = json!({"place": 123});
            prop_assert!(serde_json::from_value::<PathStep>(num_place).is_err());
            let num_token = json!({"place": place, "token": 1, "net": "x"});
            prop_assert!(serde_json::from_value::<PathStep>(num_token).is_err());
        }

        #[test]
        fn wrong_version_accepts_only_protocol_version(
            version in prop_oneof![
                Just(None),
                Just(Some(0)),
                Just(Some(2)),
                Just(Some(PROTOCOL_VERSION)),
                Just(Some(4)),
                Just(Some(u64::MAX)),
                any::<Option<u64>>(),
            ],
        ) {
            let reason = wrong_version(version);
            prop_assert_eq!(reason.is_none(), version == Some(PROTOCOL_VERSION));
            if let Some(message) = reason {
                prop_assert!(message.contains(&PROTOCOL_VERSION.to_string()));
                if let Some(other) = version {
                    prop_assert!(message.contains(&other.to_string()));
                }
            }
        }

        #[test]
        fn changes_net_and_read_only_enforcement(method in method_name_strategy()) {
            let expected_mutating = MUTATING_METHODS.contains(&method.as_str());
            prop_assert_eq!(changes_net(&method), expected_mutating);

            let (mut remote, handle) = testing::live_city(1);
            handle.take_sent();

            remote.read_only = true;
            let ro_result = remote.request(&method, json!({}));
            let ro_sent = handle.take_sent();
            if expected_mutating {
                prop_assert!(ro_result.is_err());
                prop_assert!(ro_sent.is_empty());
            } else {
                prop_assert!(ro_result.is_ok());
                prop_assert_eq!(ro_sent.len(), 1);
            }

            remote.read_only = false;
            let rw_result = remote.request(&method, json!({}));
            let rw_sent = handle.take_sent();
            prop_assert!(rw_result.is_ok());
            prop_assert_eq!(rw_sent.len(), 1);
        }

        #[test]
        fn bump_canvas_epoch_moves_monotonically(
            ops in prop::collection::vec(canvas_op_strategy(), 1..=35),
        ) {
            let (mut remote, _handle) = testing::live_city(1);
            let kept_shape = Mirror::from_state(
                wire::decode::<wire::State>("get_state", testing::cabin(1)).expect("state"),
            )
            .expect("mirror")
            .kept_shape();

            prop_assert!(remote.sync() >= 1);

            for op in ops {
                let prev_net = remote.canvas_net();
                let prev_gen = remote.generation();
                let prev_sync = remote.sync();
                let prev_rev = remote.revision();

                let bumped = match op {
                    CanvasOp::BumpSame => {
                        remote.bump_canvas();
                        true
                    }
                    CanvasOp::ReloadOuter => {
                        if remote.canvas_net().is_none() {
                            remote.outer.mirror.generation += 1;
                            remote.bump_canvas();
                            true
                        } else {
                            false
                        }
                    }
                    CanvasOp::DescendKept => {
                        let id = remote.open_kept(
                            remote.shown_inner(),
                            Address {
                                nested_id: testing::CABIN.to_string(),
                                path: vec![PathStep::token("Depot", "1", "cabin")],
                                name: "cabin".to_string(),
                            },
                            kept_shape.clone(),
                        );
                        remote.show_opened(id);
                        true
                    }
                    CanvasOp::Ascend => remote.ascend(),
                };

                if !bumped {
                    continue;
                }

                let new_net = remote.canvas_net();
                let new_gen = remote.generation();
                let new_sync = remote.sync();
                prop_assert!(new_sync >= 1);
                prop_assert!(remote.revision() > prev_rev);
                prop_assert_ne!((new_gen, new_sync), (prev_gen, prev_sync));

                if new_net == prev_net {
                    if new_gen == prev_gen {
                        prop_assert_eq!(new_sync, prev_sync + 1);
                    } else {
                        prop_assert_eq!(new_sync, 1);
                        prop_assert!((new_gen, new_sync) > (prev_gen, prev_sync));
                    }
                } else {
                    prop_assert_eq!(new_sync, prev_sync + 1);
                }
            }
        }
    }

    /// A `function_returned` with an `error` tells a fault of the net it
    /// names: the loaded net's, or inside a `nested`, the inner net's, by
    /// its path, or by its nested id where the path is unreadable. Each is
    /// read once, for the frame it came in, whatever the stamp rule makes
    /// of its line, and one with no `error` tells none.
    #[test]
    fn a_function_returned_with_an_error_is_read_as_a_late_error_where_it_was() {
        use crate::abandoned::Within;
        let (mut remote, handle) = testing::live_city(1);
        let returned = |firing: u64, error: Option<&str>, stamp: u64| {
            let mut params = json!({"firing": firing, "transition": "Board Depot",
                                    "marking_stamp": stamp, "running": false, "running_stamp": 0});
            if let Some(error) = error {
                params["error"] = json!(error);
            }
            json!({"method": "function_returned", "params": params})
        };
        let nested = |path: Value, event: Value| {
            json!({"method": "nested", "params": {"path": path, "nested_id": "c7",
                   "event": event, "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string()
        };
        handle.push(returned(3, Some("panicked: a"), 4).to_string());
        handle.push(returned(4, None, 5).to_string());
        handle.push(nested(testing::cabin_path(), returned(5, Some("b"), 2)));
        handle.push(nested(json!([]), returned(6, Some("c"), 3)));
        remote.pump();
        let read: Vec<(Within, u64, String, String)> = remote
            .late_errors()
            .iter()
            .map(|late| {
                let late = late.clone();
                (late.within, late.firing.get(), late.name, late.error)
            })
            .collect();
        let board = "Board Depot".to_string();
        assert_eq!(
            read,
            [
                (Within::Outer, 3, board.clone(), "panicked: a".to_string()),
                (
                    Within::Inner("Depot/#1/cabin".to_string()),
                    5,
                    board.clone(),
                    "b".to_string()
                ),
                (
                    Within::Inner("the net with nested_id c7".to_string()),
                    6,
                    board,
                    "c".to_string()
                ),
            ]
        );
        remote.pump();
        assert!(remote.late_errors().is_empty(), "for the frame it came in");
    }
}
