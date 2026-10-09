//! A net in another process, reached through the shared protocol: the
//! second source behind [`NetView`](crate::NetView).
//!
//! [`RemoteNet`] holds a [`Transport`], the connection's [`Phase`], the
//! requests awaiting answers, and a mirror of what the net process last
//! said. One system, run first in every frame, sends what has to be sent
//! and applies every line that has arrived; the view reads the mirror like
//! any other source. The rules are DESIGN §3 and §4: a state notification
//! applies at the next version and anything else is a gap, a gap or a
//! reload fetches the whole state again and rebuilds the view, and a token
//! the mirror does not know pages its place.
//!
//! The controls drive it through the systems in `drive`: Step and Repeat
//! Step send `step`, Activate sends `start` and `stop`, Reset sends `reset`,
//! and a selected token is fetched with `get_token` (DESIGN §5, §6).
//!
//! A token that holds nets is badged with how many tokens they hold, kept
//! from the `nested` notifications, and [`RemoteNet::descend`] shows the
//! first of its nets in place of the outer one until
//! [`RemoteNet::ascend`] (DESIGN §3.5).
//!
//! Tokens carry their keys, which the mirror keeps for the tokens it knows;
//! [`RemoteNet::fetch_distinct`] asks the process for a key's values over
//! the whole net, and [`RemoteNet::query`] for the tokens a filter lets
//! through (DESIGN §3.6).
//!
//! The transports are in `transport` (a child process on pipes, and the
//! scripted one) and, with the `http` feature, `http` (a net on a
//! petritype-server worker, DESIGN §3.4).

pub(crate) mod drive;
#[cfg(feature = "http")]
mod http;
mod mirror;
mod transport;
mod wire;

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::process::Command;

use bevy::prelude::*;
use petritype::{Filter, KeyValue, Keys, PlaceId, TokenId};
use serde_json::{Value, json};

#[cfg(feature = "http")]
pub use http::HttpTransport;
pub(crate) use mirror::Mirror;
use mirror::Touch;
pub use transport::{ChildTransport, ScriptedHandle, ScriptedTransport, Transport, TransportError};
use wire::{Line, Notification};

/// The protocol version this viewer speaks.
const PROTOCOL_VERSION: u64 = 1;
/// How many stderr lines [`RemoteNet::log`] keeps.
const LOG_LINES: usize = 1000;
/// The page `get_place_tokens` asks for when a place has a gap.
const PAGE: usize = 200;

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
    /// The version the answer reflects.
    pub marking_version: u64,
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

/// The inner net a [`RemoteNet`] shows in place of the outer one, after
/// [`descend`](RemoteNet::descend) (DESIGN §3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Address {
    /// The inner net's nested id, which every request made while it is
    /// shown names it by: it survives the moves of the token that holds
    /// it, where the path does not (protocol §12.1).
    pub nested_id: String,
    /// Its path as last reported: the outer net's name, the place, `#` and
    /// the holding token's id, and the net's name within the token
    /// (`transit/Depot/#17/cabin`). It follows the token as it moves.
    pub path: String,
    /// The net's name within its token: `""` for a token that is a net.
    pub name: String,
}

/// What a control request came to, for the systems that drive the net
/// (`drive`): filled as answers and notifications arrive, drained by
/// those systems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// `step` answered: whether a transition fired, and whether its body
    /// failed.
    Step { fired: bool, failed: bool },
    /// `step` answered with an error.
    StepError(String),
    /// `start` answered with an error.
    StartError(String),
    /// `reset` answered with an error.
    ResetError(String),
    /// The net process stopped running on its own.
    ExecutionStopped { reason: String },
}

/// What a request in the air was for, so that its answer is read with the
/// right shape.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pending {
    /// `describe`.
    Describe,
    /// `load`.
    Load,
    /// `get_state`.
    GetState,
    /// `get_place_tokens` for one place, in the scope it was asked in.
    GetPlaceTokens(PlaceId, u64),
    /// `get_token` for one token, in the generation and the scope it was
    /// asked in.
    GetToken(TokenId, u64, u64),
    /// `distinct` for one key, in the generation and the scope it was asked
    /// in.
    Distinct(String, u64, u64),
    /// `query`, in the generation and the scope it was asked in.
    Query(u64, u64),
    /// `step`.
    Step,
    /// `start`.
    Start,
    /// `stop`.
    Stop,
    /// `reset`.
    Reset,
    /// Anything else, by method.
    Other(String),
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
/// Step and Repeat Step send `step`, Activate sends `start` and leaving it
/// `stop`, and Reset sends `reset`. A selected token's full value is
/// fetched with `get_token` ([`token_value`](RemoteNet::token_value)).
/// [`request`](RemoteNet::request) sends any other request by hand.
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
    /// The id of the most recent `get_state`, while it is unanswered.
    awaiting_state: Option<String>,
    /// The places with a `get_place_tokens` in the air.
    paging: HashSet<PlaceId>,
    mirror: Mirror,
    /// Whole-state fetches in this generation.
    sync: u64,
    log: VecDeque<String>,
    started: bool,
    runtime: Option<String>,
    runtime_version: Option<String>,
    /// What the control requests came to, for the driving systems.
    outcomes: Vec<Outcome>,
    /// Moves when something shown changes that the version does not say.
    revision: u64,
    /// The `get_token` answers of this generation.
    token_values: HashMap<TokenId, TokenValue>,
    /// The tokens with a `get_token` in the air.
    fetching: HashSet<TokenId>,
    /// The tokens whose `get_token` failed in this generation, which are
    /// not asked again: the selection would otherwise ask every frame.
    unfetchable: HashSet<TokenId>,
    /// The inner net shown in place of the outer one, if any.
    address: Option<Address>,
    /// The outer net's name, kept while an inner net is shown.
    outer_name: Option<String>,
    /// What the status line says about the last descend or ascend.
    notice: Option<String>,
    /// Moves with every descend and ascend: ids and answers from one net
    /// mean nothing in the other.
    scope: u64,
    /// The scope of the state the mirror holds.
    synced_scope: u64,
    /// The `distinct` answers of this generation and scope, by key.
    distinct: HashMap<String, Vec<KeyValue>>,
    /// The version each key's `distinct` was last asked at, so that it is
    /// not asked twice for the same marking.
    distinct_asked: HashMap<String, u64>,
    /// The keys with a `distinct` in the air.
    distinct_fetching: HashSet<String>,
    /// The answer to the last `query` of this generation and scope.
    query_answer: Option<QueryAnswer>,
}

impl fmt::Debug for RemoteNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The transport is a trait object with nothing to show.
        f.debug_struct("RemoteNet")
            .field("phase", &self.phase)
            .field("wanted_net", &self.wanted_net)
            .field("pending", &self.pending)
            .field("generation", &self.mirror.generation)
            .field("marking_version", &self.mirror.marking_version)
            .field("sync", &self.sync)
            .field("revision", &self.revision)
            .field("address", &self.address)
            .field("notice", &self.notice)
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
            awaiting_state: None,
            paging: HashSet::new(),
            mirror: Mirror::empty(),
            sync: 0,
            log: VecDeque::new(),
            started: false,
            runtime: None,
            runtime_version: None,
            outcomes: Vec::new(),
            revision: 0,
            token_values: HashMap::new(),
            fetching: HashSet::new(),
            unfetchable: HashSet::new(),
            address: None,
            outer_name: None,
            notice: None,
            scope: 0,
            synced_scope: 0,
            distinct: HashMap::new(),
            distinct_asked: HashMap::new(),
            distinct_fetching: HashSet::new(),
            query_answer: None,
        }
    }

    /// Spawns the net process with [`ChildTransport::spawn`] and connects
    /// to it; see [`connect`](RemoteNet::connect).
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
    pub fn spawn(command: Command, net: Option<&str>, params: Value) -> io::Result<Self> {
        Ok(Self::connect(ChildTransport::spawn(command)?, net, params))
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
    /// enough to watch; Step, Activate and Reset need `operate`.
    #[cfg(feature = "http")]
    pub fn connect_http(server: &str, net_id: &str, token: &str) -> Self {
        Self::connect(
            HttpTransport::connect(server, net_id, token),
            None,
            json!({}),
        )
    }

    /// Where the connection is.
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// Whether the mirror holds the net process's state and follows it.
    pub fn is_live(&self) -> bool {
        self.phase == Phase::Live
    }

    /// The runtime behind the net, `"python"` or `"rust"`, once the process
    /// has said.
    pub fn runtime(&self) -> Option<&str> {
        self.mirror.runtime.as_deref().or(self.runtime.as_deref())
    }

    /// The runtime's version, if `describe` gave one.
    pub fn runtime_version(&self) -> Option<&str> {
        self.runtime_version.as_deref()
    }

    /// The name of the net shown, once its state has arrived: the loaded
    /// net's, or while an inner net is shown, that net's name within its
    /// token (`cabin`).
    pub fn net_name(&self) -> Option<&str> {
        self.mirror.net_name.as_deref()
    }

    /// The loaded net's name, whichever net is shown.
    pub fn outer_net_name(&self) -> Option<&str> {
        match &self.address {
            Some(_) => self.outer_name.as_deref(),
            None => self.mirror.net_name.as_deref(),
        }
    }

    /// The inner net shown in place of the outer one, after
    /// [`descend`](RemoteNet::descend), or `None` while the outer net is.
    pub fn address(&self) -> Option<&Address> {
        self.address.as_ref()
    }

    /// The template that built the inner net shown, when the runtime says.
    pub fn template(&self) -> Option<&str> {
        self.address.as_ref().and(self.mirror.template.as_deref())
    }

    /// Where the view is, for the status line, while an inner net is shown:
    /// the outer net's name, then the inner net's path after it,
    /// `transit > Depot/#17/cabin`. ASCII, since the bundled font has
    /// nothing else.
    pub fn breadcrumb(&self) -> Option<String> {
        let address = self.address.as_ref()?;
        let (first, rest) = address
            .path
            .split_once('/')
            .unwrap_or((address.path.as_str(), ""));
        let outer = self.outer_name.as_deref().unwrap_or(first);
        let rest = if rest.is_empty() {
            address.name.as_str()
        } else {
            rest
        };
        Some(format!("{outer} > {rest}"))
    }

    /// What the last [`descend`](RemoteNet::descend) or
    /// [`ascend`](RemoteNet::ascend) came to, when there is something to
    /// say: why a descend did nothing (`descend needs a direct runner`), or
    /// why the view went back up by itself (`inner net gone: reset`). Kept
    /// until the next descend or ascend.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Why [`descend`](RemoteNet::descend) into `token`, in `place` of the
    /// net shown, would do nothing, or `None` if it would descend.
    pub fn descend_blocker(&self, place: PlaceId, token: TokenId) -> Option<String> {
        if !self.transport.addresses_inner_nets() {
            return Some("descend needs a direct runner".to_string());
        }
        if self.address.is_some() {
            return Some("descend goes one level down for now".to_string());
        }
        if !self.is_live() {
            return Some("descend waits for the connection to be live".to_string());
        }
        match self.mirror.inner_nets(place, token).and_then(<[_]>::first) {
            Some(net) if !net.nested_id.is_empty() => None,
            Some(_) => Some("this token's net has no nested id".to_string()),
            None if self.nets_unknown(place, token) => {
                Some("this token's nets are not known yet".to_string())
            }
            None => Some("this token holds no nets".to_string()),
        }
    }

    /// Whether `token` sits in a nested place of the net shown and its nets
    /// have not been read yet.
    fn nets_unknown(&self, place: PlaceId, token: TokenId) -> bool {
        self.mirror.place(place).is_some_and(|p| p.nested)
            && self.mirror.label(place, token).is_some()
            && self.mirror.inner_nets(place, token).is_none()
            && (self.mirror.landed_nested.contains(&token) || self.fetching.contains(&token))
    }

    /// Shows the first net `token` holds (DESIGN §3.5), in place of the
    /// net shown, and returns whether it did.
    ///
    /// The view is rebuilt from that net's state, asked for now with
    /// `get_state {nested_id}`, and kept from its `nested` notifications;
    /// every read made while it is shown names it by its nested id, which
    /// stays the same as the outer token moves. Driving stays with the
    /// outer net: Step, Activate and Reset act on the whole net, as the
    /// protocol has them (§12.3). [`ascend`](RemoteNet::ascend) goes back.
    ///
    /// It does nothing, and [`notice`](RemoteNet::notice) says why, when
    /// the transport cannot name an inner net (`HttpTransport`), when an
    /// inner net is already shown (one level for now), before the
    /// connection is live, and for a token that holds no nets the mirror
    /// knows of; [`descend_blocker`](RemoteNet::descend_blocker) asks
    /// first.
    pub fn descend(&mut self, place: PlaceId, token: TokenId) -> bool {
        if let Some(reason) = self.descend_blocker(place, token) {
            info!("not descending: {reason}");
            self.notice = Some(reason);
            self.revision += 1;
            return false;
        }
        // The first: a token holding several is one choice a later version
        // may offer.
        let Some(net) = self
            .mirror
            .inner_nets(place, token)
            .and_then(<[_]>::first)
            .cloned()
        else {
            return false;
        };
        info!("descending into {} ({})", net.path, net.nested_id);
        self.outer_name = self.mirror.net_name.clone();
        self.address = Some(Address {
            nested_id: net.nested_id,
            path: net.path,
            name: net.name,
        });
        self.notice = None;
        self.rescope();
        true
    }

    /// Shows the outer net again, after [`descend`](RemoteNet::descend),
    /// and returns whether an inner net was shown. The view is rebuilt from
    /// the outer net's state.
    pub fn ascend(&mut self) -> bool {
        if self.address.is_none() {
            return false;
        }
        self.notice = None;
        self.leave_inner();
        true
    }

    /// Goes back up by itself, saying why: the inner net is gone.
    fn ascend_because(&mut self, reason: String) {
        if self.address.is_none() {
            return;
        }
        info!("back to the outer net: {reason}");
        self.notice = Some(reason);
        self.leave_inner();
    }

    fn leave_inner(&mut self) {
        self.address = None;
        self.rescope();
    }

    /// The net shown has changed: forget what was asked of the other one,
    /// and fetch the whole state of this one.
    fn rescope(&mut self) {
        self.scope += 1;
        self.revision += 1;
        self.token_values.clear();
        self.fetching.clear();
        self.unfetchable.clear();
        self.paging.clear();
        self.forget_answers();
        if self.is_closed() {
            return;
        }
        self.set_phase(Phase::Syncing);
        self.fetch_state();
    }

    /// `params` naming the net shown: with its nested id while an inner net
    /// is shown.
    fn addressed(&self, mut params: Value) -> Value {
        if let (Some(address), Value::Object(map)) = (&self.address, &mut params) {
            map.insert("nested_id".into(), Value::String(address.nested_id.clone()));
        }
        params
    }

    /// Whether the params of a read name the net shown: none names it, as
    /// does the shown inner net's nested id or path.
    fn names_shown(&self, params: &Value) -> bool {
        let nested_id = params.get("nested_id").and_then(Value::as_str);
        let path = params.get("path").and_then(Value::as_str);
        match (&self.address, nested_id, path) {
            (_, None, None) => true,
            (Some(address), Some(id), None) => id == address.nested_id,
            (Some(address), None, Some(path)) => path == address.path,
            _ => false,
        }
    }

    /// The generation the mirror holds: loads and resets in the net
    /// process, 0 before the first state.
    pub fn generation(&self) -> u64 {
        self.mirror.generation
    }

    /// The marking version the mirror has applied up to.
    pub fn marking_version(&self) -> u64 {
        self.mirror.marking_version
    }

    /// Whether the net process last said it is running on its own.
    pub fn running(&self) -> bool {
        self.mirror.running
    }

    /// The last heartbeat: when the running body started and which
    /// transition it belongs to, each `None` when no body runs.
    pub fn heartbeat(&self) -> Option<(Option<&str>, Option<&str>)> {
        self.mirror
            .last_heartbeat
            .as_ref()
            .map(|(started, transition)| (started.as_deref(), transition.as_deref()))
    }

    /// The net process's stderr, oldest first, with the connection's own
    /// notes among it (`stream gap: ...` when a relay lost part of the
    /// stream): the last thousand lines.
    pub fn log(&self) -> impl Iterator<Item = &str> {
        self.log.iter().map(String::as_str)
    }

    /// A number that moves whenever something the inspector or the status
    /// line shows changes and the marking version does not: the phase, a
    /// heartbeat, whether the process is running, a token's value arriving.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// A token's full value, once `get_token` has answered for it in this
    /// generation.
    pub fn token_value(&self, token: TokenId) -> Option<&TokenValue> {
        self.token_values.get(&token)
    }

    /// Asks for a token's full value with `get_token`, unless it is known
    /// already, already asked for, already refused in this generation, or
    /// the connection is not live. The answer is read by
    /// [`token_value`](RemoteNet::token_value).
    pub fn fetch_token(&mut self, token: TokenId) {
        if !self.is_live()
            || self.token_values.contains_key(&token)
            || self.fetching.contains(&token)
            || self.unfetchable.contains(&token)
        {
            return;
        }
        let pending = Pending::GetToken(token, self.mirror.generation, self.scope);
        let params = self.addressed(json!({ "id": token.get().to_string() }));
        if self.send_quietly("get_token", params, pending).is_some() {
            self.fetching.insert(token);
        }
    }

    /// The values `key` takes over the whole net shown, as the last
    /// `distinct` answered in this generation, or `None` before one has.
    /// [`NetView::distinct`](crate::NetView::distinct) adds the values of
    /// the tokens the mirror knows that arrived since.
    pub fn distinct_answer(&self, key: &str) -> Option<&[KeyValue]> {
        self.distinct.get(key).map(Vec::as_slice)
    }

    /// Asks for the values `key` takes over the whole net shown with
    /// `distinct` (protocol §13.3), unless one is in the air, it was asked
    /// already at this marking version, or the connection is not live. The
    /// answer is read by [`distinct_answer`](RemoteNet::distinct_answer).
    ///
    /// The mirror knows every token's keys only when it knows every token;
    /// a place holding more than its state listed (DESIGN §4.3) is why this
    /// exists. The filter bar asks once per key when it opens.
    pub fn fetch_distinct(&mut self, key: &str) {
        let version = self.mirror.marking_version;
        if !self.is_live()
            || self.distinct_fetching.contains(key)
            || self.distinct_asked.get(key) == Some(&version)
        {
            return;
        }
        let pending = Pending::Distinct(key.to_string(), self.mirror.generation, self.scope);
        let params = self.addressed(json!({ "key": key }));
        if self.send_quietly("distinct", params, pending).is_some() {
            self.distinct_fetching.insert(key.to_string());
            self.distinct_asked.insert(key.to_string(), version);
        }
    }

    /// Whether the mirror knows every token of the net shown: no place
    /// holds more than its state or its last page listed. Until it does,
    /// what the mirror says of keys is about the tokens it knows.
    pub fn knows_every_token(&self) -> bool {
        !self.mirror.is_partial()
    }

    /// Asks for every token of the net shown that `filter` lets through
    /// with `query` (protocol §13.3), the first `token_limit` of them
    /// listed; the answer replaces [`query_answer`](RemoteNet::query_answer).
    /// Nothing is sent before the connection is live.
    pub fn query(&mut self, filter: &Filter, token_limit: usize) {
        if !self.is_live() {
            return;
        }
        let pending = Pending::Query(self.mirror.generation, self.scope);
        let params = self.addressed(json!({
            "filter": self.mirror.filter_json(filter),
            "token_limit": token_limit,
        }));
        self.send_quietly("query", params, pending);
    }

    /// The answer to the last [`query`](RemoteNet::query) of this
    /// generation, in the ids of the net shown.
    pub fn query_answer(&self) -> Option<&QueryAnswer> {
        self.query_answer.as_ref()
    }

    /// Forgets the `distinct` and `query` answers: they were about another
    /// net, or another generation of this one.
    fn forget_answers(&mut self) {
        self.distinct.clear();
        self.distinct_asked.clear();
        self.distinct_fetching.clear();
        self.query_answer = None;
    }

    /// Sends one request and returns its id.
    ///
    /// The mirror follows what it causes: notifications are applied as
    /// they come, whoever asked. The answer to `get_state`,
    /// `get_place_tokens` (for a place of the net) and `get_token` is read
    /// as the mirror's own, and the answer to `step`, `start`, `stop` and
    /// `reset` as the controls' own, exactly as if they had sent it; any
    /// other answer is logged at debug level, and an error at warning
    /// level.
    ///
    /// While an inner net is shown ([`descend`](RemoteNet::descend)), a
    /// `get_state`, `get_place_tokens` or `get_token` that names no net is
    /// sent with the shown net's `nested_id`, and one that names another net
    /// is answered as any other request is, never as the mirror's.
    ///
    /// # Errors
    ///
    /// When the transport cannot send, which also closes the connection.
    pub fn request(&mut self, method: &str, params: Value) -> Result<String, TransportError> {
        let reads_shown = matches!(
            method,
            "get_state" | "get_place_tokens" | "get_token" | "distinct" | "query"
        ) && self.names_shown(&params);
        let names_none = params.get("nested_id").is_none() && params.get("path").is_none();
        let params = if reads_shown && names_none {
            self.addressed(params)
        } else {
            params
        };
        let pending = match method {
            _ if !reads_shown
                && matches!(
                    method,
                    "get_state" | "get_place_tokens" | "get_token" | "distinct" | "query"
                ) =>
            {
                Pending::Other(method.to_string())
            }
            "distinct" => match params["key"].as_str() {
                Some(key) => Pending::Distinct(key.to_string(), self.mirror.generation, self.scope),
                None => Pending::Other(method.to_string()),
            },
            "query" => Pending::Query(self.mirror.generation, self.scope),
            "get_state" => Pending::GetState,
            "get_place_tokens" => match params["place"].as_str().map(|p| self.mirror.place_id(p)) {
                Some(Ok(place)) => Pending::GetPlaceTokens(place, self.scope),
                _ => Pending::Other(method.to_string()),
            },
            "get_token" => match params["id"].as_str().map(str::parse::<u64>) {
                Some(Ok(id)) => {
                    Pending::GetToken(TokenId::new(id), self.mirror.generation, self.scope)
                }
                _ => Pending::Other(method.to_string()),
            },
            "step" => Pending::Step,
            "start" => Pending::Start,
            "stop" => Pending::Stop,
            "reset" => Pending::Reset,
            other => Pending::Other(other.to_string()),
        };
        let is_state = pending == Pending::GetState;
        let fetching = match pending {
            Pending::GetToken(token, ..) => Some(token),
            _ => None,
        };
        let distinct = match &pending {
            Pending::Distinct(key, ..) => Some(key.clone()),
            _ => None,
        };
        let id = self.send(method, params, pending)?;
        if is_state {
            self.awaiting_state = Some(id.clone());
        }
        if let Some(token) = fetching {
            self.fetching.insert(token);
        }
        if let Some(key) = distinct {
            self.distinct_fetching.insert(key);
        }
        Ok(id)
    }

    /// Whether `get_token` failed for this token in this generation.
    pub(crate) fn token_unfetchable(&self, token: TokenId) -> bool {
        self.unfetchable.contains(&token)
    }

    /// Takes the control outcomes `wanted` picks, oldest first, leaving
    /// the rest for the system they belong to.
    pub(crate) fn take_outcomes(&mut self, wanted: impl Fn(&Outcome) -> bool) -> Vec<Outcome> {
        self.outcomes
            .extract_if(.., |outcome| wanted(outcome))
            .collect()
    }

    /// The mirror, for [`NetView`](crate::NetView).
    pub(crate) fn mirror(&self) -> &Mirror {
        &self.mirror
    }

    /// Whole-state fetches in this generation, for the epoch.
    pub(crate) fn sync(&self) -> u64 {
        self.sync
    }

    /// The events the view has not drained, oldest first.
    pub(crate) fn drain_events(&mut self) -> Vec<petritype::Event> {
        std::mem::take(&mut self.mirror.events)
    }

    /// The tokens whose badges changed with no event of their own, for the
    /// view to redraw.
    pub(crate) fn drain_touched(&mut self) -> Vec<TokenId> {
        std::mem::take(&mut self.mirror.touched)
    }

    /// Writes one request line and remembers what it was for. A failure
    /// closes the connection.
    fn send(
        &mut self,
        method: &str,
        params: Value,
        pending: Pending,
    ) -> Result<String, TransportError> {
        let id = self.next_id.to_string();
        self.next_id += 1;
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

    /// Asks for the whole state of the net shown; only the answer to the
    /// most recent ask counts.
    fn fetch_state(&mut self) {
        let params = self.addressed(json!({}));
        if let Some(id) = self.send_quietly("get_state", params, Pending::GetState) {
            self.awaiting_state = Some(id);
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
        }
    }

    /// Records whether the net process said it is running.
    fn note_running(&mut self, running: bool) {
        if self.mirror.running != running {
            self.mirror.set_running(running);
            self.revision += 1;
        }
    }

    fn is_closed(&self) -> bool {
        matches!(self.phase, Phase::Closed(_))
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
        if !self.started && !self.is_closed() {
            self.started = true;
            if self.transport.skips_handshake() {
                // The far end holds a loaded net already.
                self.set_phase(Phase::Syncing);
                self.fetch_state();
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
        for line in self.transport.stderr() {
            info!("net process: {line}");
            self.log_line(line);
        }
    }

    /// Reads a response by what its request was for.
    fn on_response(&mut self, id: String, outcome: Result<Value, wire::ErrorBody>) {
        let Some(pending) = self.pending.remove(&id) else {
            warn!("the net process answered request {id:?}, which was never sent");
            return;
        };
        match (pending, outcome) {
            (Pending::Describe, Ok(result)) => self.on_described(result),
            (Pending::Describe, Err(error)) => self.close(format!("describe failed: {error}")),
            (Pending::Load, Ok(result)) => self.on_loaded(result),
            (Pending::Load, Err(error)) => self.close(format!("load failed: {error}")),
            (Pending::GetState, outcome) => self.on_state(&id, outcome),
            (Pending::GetPlaceTokens(place, scope), outcome) => self.on_page(place, scope, outcome),
            (Pending::GetToken(token, generation, scope), outcome) => {
                self.on_token(token, generation, scope, outcome);
            }
            (Pending::Distinct(key, generation, scope), outcome) => {
                self.on_distinct(key, generation, scope, outcome);
            }
            (Pending::Query(generation, scope), outcome) => {
                self.on_query(generation, scope, outcome);
            }
            (Pending::Step, Ok(result)) => match wire::decode::<wire::StepResult>("step", result) {
                Ok(step) => {
                    self.note_running(step.running);
                    self.outcomes.push(Outcome::Step {
                        fired: step.fired,
                        failed: step.failed,
                    });
                }
                // Nothing can be learnt from it, and a stepper waiting on it
                // must not wait for ever.
                Err(error) => self.outcomes.push(Outcome::StepError(error)),
            },
            (Pending::Step, Err(error)) => {
                self.outcomes.push(Outcome::StepError(error.to_string()))
            }
            (Pending::Start, Ok(result)) | (Pending::Stop, Ok(result)) => {
                debug!("the net process answered: {result}");
                if let Some(running) = result.get("running").and_then(Value::as_bool) {
                    self.note_running(running);
                }
            }
            (Pending::Start, Err(error)) => {
                self.outcomes.push(Outcome::StartError(error.to_string()));
            }
            (Pending::Stop, Err(error)) => warn!("`stop` failed: {error}"),
            (Pending::Reset, Ok(result)) => debug!("`reset` answered: {result}"),
            (Pending::Reset, Err(error)) => {
                self.outcomes.push(Outcome::ResetError(error.to_string()));
            }
            (Pending::Other(method), Ok(result)) => debug!("`{method}` answered: {result}"),
            (Pending::Other(method), Err(error)) => warn!("`{method}` failed: {error}"),
        }
    }

    /// `describe` answered: check the version, pick the net, load it.
    fn on_described(&mut self, result: Value) {
        let describe: wire::Describe = match wire::decode("describe", result) {
            Ok(describe) => describe,
            Err(error) => return self.close(error),
        };
        if describe.protocol_version != PROTOCOL_VERSION {
            return self.close(format!(
                "the net process speaks protocol version {}, and this viewer speaks version \
                 {PROTOCOL_VERSION}",
                describe.protocol_version
            ));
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
            warn!("{error}");
        }
        self.set_phase(Phase::Syncing);
        if self.awaiting_state.is_none() {
            self.fetch_state();
        }
    }

    /// `get_state` answered: if it is the most recent one, it replaces the
    /// mirror wholesale and moves the epoch, which rebuilds the view.
    fn on_state(&mut self, id: &str, outcome: Result<Value, wire::ErrorBody>) {
        if self.awaiting_state.as_deref() != Some(id) {
            debug!("discarded the answer to an earlier get_state");
            return;
        }
        self.awaiting_state = None;
        let inside = self.address.is_some();
        let result = match outcome {
            Ok(result) => result,
            // The token holding it was consumed, or the net reloaded
            // (protocol §12.6): back to the outer net.
            Err(error) if inside && error.code == "unknown_net" => {
                return self.ascend_because("inner net gone".to_string());
            }
            Err(error) if inside => {
                return self.ascend_because(format!("could not read the inner net: {error}"));
            }
            Err(error) => return self.close(format!("get_state failed: {error}")),
        };
        let state: wire::State = match wire::decode("get_state", result) {
            Ok(state) => state,
            Err(error) if inside => return self.ascend_because(error),
            Err(error) => return self.close(error),
        };
        let mut mirror = match Mirror::from_state(state) {
            Ok(mirror) => mirror,
            Err(error) if inside => return self.ascend_because(error),
            Err(error) => return self.close(error),
        };
        if let (Some(address), Some(path)) = (self.address.as_mut(), mirror.path.as_ref()) {
            address.path.clone_from(path);
        }
        mirror.last_heartbeat = self.mirror.last_heartbeat.take();
        let same_generation = mirror.generation == self.mirror.generation;
        // A descend or an ascend shows another net, whose generation may
        // be the same number (an inner net's is 1): the epoch moves on.
        let same_net = self.synced_scope == self.scope;
        self.sync = if (same_generation || !same_net) && self.sync > 0 {
            self.sync + 1
        } else {
            1
        };
        self.synced_scope = self.scope;
        if !same_generation {
            // A token id is never reused within a generation, and may be in
            // the next one (protocol §2, §4).
            self.token_values.clear();
            self.fetching.clear();
            self.unfetchable.clear();
            self.forget_answers();
        }
        if self.mirror.running != mirror.running {
            self.revision += 1;
        }
        self.mirror = mirror;
        self.paging.clear();
        self.set_phase(Phase::Live);
    }

    /// `get_token` answered: keep the value, if it is for this generation
    /// and the net shown, and the nets the token holds.
    fn on_token(
        &mut self,
        token: TokenId,
        generation: u64,
        scope: u64,
        outcome: Result<Value, wire::ErrorBody>,
    ) {
        if generation != self.mirror.generation || scope != self.scope {
            debug!("discarded the value of token {token} from an earlier generation or net");
            return;
        }
        self.fetching.remove(&token);
        let result = match outcome {
            Ok(result) => result,
            Err(error) if self.address.is_some() && error.code == "unknown_net" => {
                return self.ascend_because("inner net gone".to_string());
            }
            Err(error) => {
                warn!("get_token for {token} failed: {error}");
                self.unfetchable.insert(token);
                self.revision += 1;
                return;
            }
        };
        let decoded = match wire::decode::<wire::TokenValue>("get_token", result.clone()) {
            Ok(decoded) => decoded,
            Err(error) => {
                warn!("{error}");
                self.unfetchable.insert(token);
                self.revision += 1;
                return;
            }
        };
        if self.mirror.tokens.contains_key(&token) {
            // The answer lists the token in full, and is later than every
            // `nested` read before it.
            self.mirror.set_nets(token, decoded.nets);
        }
        let value = match (decoded.kind.as_str(), decoded.value, decoded.text) {
            ("json", Some(value), _) => TokenValue::Json(value),
            ("text", _, Some(text)) => TokenValue::Text(text),
            // A kind this version does not know, or one missing its field:
            // show what came.
            _ => TokenValue::Text(result.to_string()),
        };
        self.token_values.insert(token, value);
        self.revision += 1;
    }

    /// `distinct` answered: keep the values, if they are about the net shown
    /// in this generation.
    fn on_distinct(
        &mut self,
        key: String,
        generation: u64,
        scope: u64,
        outcome: Result<Value, wire::ErrorBody>,
    ) {
        if generation != self.mirror.generation || scope != self.scope {
            debug!("discarded the values of {key:?} from an earlier generation or net");
            return;
        }
        self.distinct_fetching.remove(&key);
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                // The mirror's own values stand in; asked again at the next
                // version, not before.
                warn!("distinct for {key:?} failed: {error}");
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
                self.distinct.insert(key, answer.values.unwrap_or_default());
                self.revision += 1;
            }
            Err(error) => warn!("{error}"),
        }
    }

    /// `query` answered: keep the matches, in the ids of the net shown, if
    /// they are about it in this generation. A match naming a place the
    /// mirror does not have, or an id that is not a decimal integer, is
    /// skipped.
    fn on_query(&mut self, generation: u64, scope: u64, outcome: Result<Value, wire::ErrorBody>) {
        if generation != self.mirror.generation || scope != self.scope {
            debug!("discarded a query answer from an earlier generation or net");
            return;
        }
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                warn!("query failed: {error}");
                return;
            }
        };
        let answer = match wire::decode::<wire::QueryResult>("query", result) {
            Ok(answer) => answer,
            Err(error) => {
                warn!("{error}");
                return;
            }
        };
        let matches = answer
            .matches
            .into_iter()
            .filter_map(|found| {
                let place = self.mirror.place_id(&found.place).ok()?;
                let token = found.token.id.parse::<u64>().ok().map(TokenId::new)?;
                Some(QueryMatch {
                    place,
                    token,
                    label: found.token.label,
                    keys: self
                        .mirror
                        .keys_of(place, found.token.keys)
                        .unwrap_or_default(),
                    json: found.json,
                })
            })
            .collect();
        self.query_answer = Some(QueryAnswer {
            marking_version: answer.marking_version,
            count: answer.count,
            matches,
        });
        self.revision += 1;
    }

    /// `get_place_tokens` answered: install the page, unless a whole state
    /// is on its way, which will cover it.
    fn on_page(&mut self, place: PlaceId, scope: u64, outcome: Result<Value, wire::ErrorBody>) {
        if scope != self.scope {
            debug!("discarded a page of the net shown before");
            return;
        }
        self.paging.remove(&place);
        let result = match outcome {
            Ok(result) => result,
            Err(error) if self.address.is_some() && error.code == "unknown_net" => {
                return self.ascend_because("inner net gone".to_string());
            }
            Err(error) => {
                warn!("get_place_tokens failed: {error}");
                return;
            }
        };
        if self.awaiting_state.is_some() {
            return;
        }
        match wire::decode::<wire::PlaceTokens>("get_place_tokens", result) {
            Ok(page) => {
                self.mirror.install_page(place, page);
                // What the mirror knows of the place moved, which the
                // version does not say.
                self.revision += 1;
            }
            Err(error) => warn!("{error}"),
        }
    }

    /// Handles a notification: the ones that move no version whenever
    /// they come, the state ones by the version rule.
    ///
    /// While an inner net is shown (DESIGN §3.5), the outer net's state
    /// notifications and `fireable` are not its own and are ignored; a
    /// `nested` of the shown net is applied as if it were top-level; and a
    /// `reloaded` means every inner net is gone (protocol §12.6), so the
    /// view goes back up.
    fn on_notification(&mut self, notification: Notification) {
        let running = notification.running();
        let was_running = self.mirror.running;
        let inside = self.address.is_some();
        match notification {
            Notification::Reloaded { reason, .. } if inside => {
                self.ascend_because(format!("inner net gone: {reason}"));
            }
            Notification::Reloaded {
                generation, reason, ..
            } => {
                debug!("the net process reloaded (generation {generation}, {reason})");
                if self.phase == Phase::Live {
                    self.set_phase(Phase::Syncing);
                }
                self.fetch_state();
            }
            // The outer net's set, which the inner view does not show.
            Notification::Fireable { .. } if inside => {}
            Notification::Fireable { transitions, .. } => self.mirror.set_fireable(&transitions),
            Notification::Idle { idle_since, .. } => {
                debug!("the net process is idle since {idle_since:?}");
            }
            Notification::ExecutionStopped {
                reason, message, ..
            } => {
                let reason = match message {
                    Some(message) => format!("{reason}: {message}"),
                    None => reason,
                };
                debug!("the net process stopped running: {reason}");
                self.outcomes.push(Outcome::ExecutionStopped { reason });
            }
            Notification::Heartbeat {
                step_started_at,
                executing_transition,
                ..
            } => {
                self.mirror
                    .set_heartbeat(step_started_at, executing_transition);
                self.revision += 1;
            }
            Notification::LoadProgress { step, message, .. } => {
                debug!("loading: {step:?} {message:?}");
            }
            Notification::StreamGap { reason } => {
                // A relay lost part of the stream: what was missed is
                // unknown, so the whole state is fetched again (DESIGN §4.2).
                info!("stream gap: {reason}");
                self.log_line(format!("stream gap: {reason}"));
                match self.phase {
                    Phase::Live => {
                        self.set_phase(Phase::Syncing);
                        self.fetch_state();
                    }
                    Phase::Syncing => self.fetch_state(),
                    // Before a net is loaded there is nothing to refetch.
                    _ => {}
                }
            }
            Notification::Nested {
                path,
                nested_id,
                event,
                ..
            } => self.on_nested(path, &nested_id, *event),
            // The outer net's own change: not the net shown.
            _ if inside => {}
            state => self.on_state_notification(state),
        }
        if let Some(running) = running {
            self.mirror.set_running(running);
        }
        if self.mirror.running != was_running {
            self.revision += 1;
        }
    }

    /// A `nested` notification (protocol §12.4). One about the inner net
    /// shown is unwrapped and applied as if it were top-level, its version
    /// the inner net's; one about a net a token of the shown net holds
    /// keeps that token's count; any other is ignored (DESIGN §3.5).
    fn on_nested(&mut self, path: String, nested_id: &str, event: Notification) {
        if let Some(address) = self.address.as_mut()
            && address.nested_id == nested_id
        {
            if !path.is_empty() && address.path != path {
                address.path = path;
                self.revision += 1;
            }
            return self.on_inner_event(event);
        }
        // A whole state on its way will say it.
        if self.phase != Phase::Live || self.awaiting_state.is_some() {
            return;
        }
        match self.mirror.apply_nested(nested_id, &event) {
            Touch::Nobody => {}
            Touch::Held(token) => {
                // Its value, if fetched, no longer is.
                self.token_values.remove(&token);
                self.revision += 1;
            }
            Touch::Lost(token) => {
                self.token_values.remove(&token);
                self.unfetchable.remove(&token);
                self.revision += 1;
                self.fetch_token(token);
            }
        }
    }

    /// An event of the inner net shown, unwrapped: applied as the outer
    /// net's own are when it is shown.
    fn on_inner_event(&mut self, event: Notification) {
        match event {
            // Until the state of this net arrives, the mirror is another's.
            Notification::Fireable { transitions, .. } => {
                if self.synced_scope == self.scope {
                    self.mirror.set_fireable(&transitions);
                }
            }
            // Replaced wholesale: its state is read again.
            Notification::Reloaded { .. } => {
                if self.phase == Phase::Live {
                    self.set_phase(Phase::Syncing);
                }
                self.fetch_state();
            }
            // Nothing a net process sends inside a `nested`.
            Notification::Nested { .. }
            | Notification::Idle { .. }
            | Notification::ExecutionStopped { .. }
            | Notification::Heartbeat { .. }
            | Notification::LoadProgress { .. }
            | Notification::StreamGap { .. } => {}
            state => self.on_state_notification(state),
        }
    }

    /// A state notification: applied at the next version while live and no
    /// whole state is on its way (DESIGN §4.1); unknown tokens page their
    /// places (§4.3); any other gap fetches the whole state (§4.2). A token
    /// it put into a nested place is read with `get_token`, for its nets.
    fn on_state_notification(&mut self, notification: Notification) {
        if self.phase != Phase::Live || self.awaiting_state.is_some() {
            return;
        }
        match self.mirror.apply(notification) {
            Ok(applied) => debug!("applied a notification, {} events", applied.queued),
            Err(mirror::Gap::UnknownTokens(tokens)) => {
                for (place, _) in tokens {
                    self.page(place);
                }
            }
            Err(gap) => {
                debug!("fetching the whole state again: {gap}");
                self.set_phase(Phase::Syncing);
                self.fetch_state();
                return;
            }
        }
        for token in std::mem::take(&mut self.mirror.landed_nested) {
            // A read of an earlier listing may be in the air; this one is
            // later.
            self.token_values.remove(&token);
            self.unfetchable.remove(&token);
            self.fetch_token(token);
        }
    }

    /// Asks for the front of a place, unless that is already asked.
    fn page(&mut self, place: PlaceId) {
        if self.paging.contains(&place) {
            return;
        }
        let Some(name) = self.mirror.place(place).map(|p| p.name.clone()) else {
            return;
        };
        let params = self.addressed(json!({ "place": name, "offset": 0, "limit": PAGE }));
        let pending = Pending::GetPlaceTokens(place, self.scope);
        if self
            .send_quietly("get_place_tokens", params, pending)
            .is_some()
        {
            self.paging.insert(place);
        }
    }
}

/// Sends what has to be sent and applies every line that has arrived:
/// the first of the mirror's systems, in `Startup` and every frame.
pub(crate) fn pump(mut remote: ResMut<RemoteNet>) {
    remote.pump();
}

/// What the crate's own tests share about a remote net: a scripted net
/// process taken live by hand, without an app, on a small transit net whose
/// bus holds a cabin.
#[cfg(test)]
pub(crate) mod testing {
    use serde_json::{Value, json};

    use super::{RemoteNet, ScriptedHandle, ScriptedTransport};

    /// The cabin's nested id.
    pub(crate) const CABIN: &str = "7";

    /// Answers the last request sent with `result`.
    pub(crate) fn answer(handle: &ScriptedHandle, result: Value) {
        let (id, _, _) = handle.sent_requests().pop().expect("a request was sent");
        handle.take_sent();
        handle.push(json!({ "id": id, "result": result }).to_string());
    }

    /// The outer net: the bus (token 1) in `Depot` holding `aboard`
    /// passengers, and `Platform@Depot` with one passenger (token 2).
    pub(crate) fn city(aboard: usize) -> Value {
        json!({
            "protocol_version": 1, "runtime": "rust", "net": "transit", "generation": 1,
            "marking_version": 3, "running": false,
            "topology": {
                "places": [
                    {"name": "Depot", "type_name": "Vehicle", "serializable": true, "nested": true},
                    {"name": "Platform@Depot", "type_name": "String", "serializable": true},
                ],
                "transitions": [{"name": "Board Depot"}],
                "edges": [
                    {"place": "Platform@Depot", "transition": "Board Depot", "direction": "in", "kind": "take"},
                    {"place": "Depot", "transition": "Board Depot", "direction": "in", "kind": "mutate"},
                ],
            },
            "transitions": {"Board Depot": {"enabled": true, "fireable": true, "in_flight": false}},
            "marking": {"places": {
                "Depot": {"count": 1, "tokens": [{"id": "1", "label": "Vehicle { name: \"Bus 1\" }",
                    "nets": [{"name": "cabin", "nested_id": CABIN, "path": "transit/Depot/#1/cabin",
                              "template": "Cabin", "count": aboard}]}]},
                "Platform@Depot": {"count": 1, "tokens": [{"id": "2", "label": "\"Dan\""}]},
            }},
        })
    }

    /// The cabin, with `door` tokens at its door.
    pub(crate) fn cabin(door: usize) -> Value {
        let tokens: Vec<Value> = (1..=door)
            .map(|id| json!({"id": id.to_string(), "label": format!("\"P{id}\"")}))
            .collect();
        json!({
            "protocol_version": 1, "runtime": "rust", "net": "cabin", "generation": 1,
            "marking_version": 5, "running": false,
            "path": "transit/Depot/#1/cabin", "nested_id": CABIN, "template": "Cabin",
            "topology": {
                "places": [{"name": "Door"}, {"name": "Seats"}],
                "transitions": [{"name": "Sit"}],
                "edges": [
                    {"place": "Door", "transition": "Sit", "direction": "in", "kind": "take"},
                    {"place": "Seats", "transition": "Sit", "direction": "out"},
                ],
            },
            "marking": {"places": {"Door": {"count": door, "tokens": tokens}}},
        })
    }

    /// A small net with keys: `Forest` holding a robin (token 0, a bird) and
    /// a fox (token 1, a mammal), each keyed by `species` and `class`, and
    /// `Migrate` taking the oldest bird from it through a keyed edge into
    /// `Sky`, which declares no keys.
    pub(crate) fn zoo() -> Value {
        json!({
            "protocol_version": 1, "runtime": "rust", "net": "zoo", "generation": 1,
            "marking_version": 3, "running": false,
            "topology": {
                "places": [
                    {"name": "Forest", "type_name": "Species", "serializable": true,
                     "key_names": ["species", "class"]},
                    {"name": "Sky", "type_name": "Species"},
                ],
                "transitions": [{"name": "Migrate"}],
                "edges": [
                    {"place": "Forest", "transition": "Migrate", "direction": "in",
                     "kind": "take_where", "filter": {"clauses": [{"key": "class", "values": ["Bird"]}]}},
                    {"place": "Sky", "transition": "Migrate", "direction": "out"},
                ],
            },
            "transitions": {"Migrate": {"enabled": true, "fireable": true, "in_flight": false}},
            "marking": {"places": {
                "Forest": {"count": 2, "tokens": [
                    {"id": "0", "label": "Robin", "keys": {"species": "Robin", "class": "Bird"}},
                    {"id": "1", "label": "Fox", "keys": {"class": "Mammal", "species": "Fox"}},
                ]},
                "Sky": {"count": 0, "tokens": []},
            }},
        })
    }

    /// A remote net live on [`zoo`], and the handle playing its process.
    pub(crate) fn live_zoo() -> (RemoteNet, ScriptedHandle) {
        let (transport, handle) = ScriptedTransport::new();
        let mut remote = RemoteNet::connect(transport, None, json!({}));
        remote.pump();
        answer(
            &handle,
            json!({"protocol_version": 1, "runtime": "rust", "nets": [{"name": "zoo"}]}),
        );
        remote.pump();
        answer(
            &handle,
            json!({"status": "loaded", "generation": 1, "marking_version": 3}),
        );
        remote.pump();
        answer(&handle, zoo());
        remote.pump();
        assert!(remote.is_live(), "{:?}", remote.phase());
        (remote, handle)
    }

    /// A remote net live on [`city`], and the handle playing its process.
    pub(crate) fn live_city(aboard: usize) -> (RemoteNet, ScriptedHandle) {
        let (transport, handle) = ScriptedTransport::new();
        let mut remote = RemoteNet::connect(transport, None, json!({}));
        remote.pump();
        answer(
            &handle,
            json!({"protocol_version": 1, "runtime": "rust", "nets": [{"name": "transit"}]}),
        );
        remote.pump();
        answer(
            &handle,
            json!({"status": "loaded", "generation": 1, "marking_version": 3}),
        );
        remote.pump();
        answer(&handle, city(aboard));
        remote.pump();
        assert!(remote.is_live(), "{:?}", remote.phase());
        (remote, handle)
    }
}
