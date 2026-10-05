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
use petritype::{PlaceId, TokenId};
use serde_json::{Value, json};

#[cfg(feature = "http")]
pub use http::HttpTransport;
pub(crate) use mirror::Mirror;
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
    /// `get_place_tokens` for one place.
    GetPlaceTokens(PlaceId),
    /// `get_token` for one token, in the generation it was asked in.
    GetToken(TokenId, u64),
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

    /// The loaded net's name, once its state has arrived.
    pub fn net_name(&self) -> Option<&str> {
        self.mirror.net_name.as_deref()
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
        let pending = Pending::GetToken(token, self.mirror.generation);
        let params = json!({ "id": token.get().to_string() });
        if self.send_quietly("get_token", params, pending).is_some() {
            self.fetching.insert(token);
        }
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
    /// # Errors
    ///
    /// When the transport cannot send, which also closes the connection.
    pub fn request(&mut self, method: &str, params: Value) -> Result<String, TransportError> {
        let pending = match method {
            "get_state" => Pending::GetState,
            "get_place_tokens" => match params["place"].as_str().map(|p| self.mirror.place_id(p)) {
                Some(Ok(place)) => Pending::GetPlaceTokens(place),
                _ => Pending::Other(method.to_string()),
            },
            "get_token" => match params["id"].as_str().map(str::parse::<u64>) {
                Some(Ok(id)) => Pending::GetToken(TokenId::new(id), self.mirror.generation),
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
            Pending::GetToken(token, _) => Some(token),
            _ => None,
        };
        let id = self.send(method, params, pending)?;
        if is_state {
            self.awaiting_state = Some(id.clone());
        }
        if let Some(token) = fetching {
            self.fetching.insert(token);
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

    /// Asks for the whole state; only the answer to the most recent ask
    /// counts.
    fn fetch_state(&mut self) {
        if let Some(id) = self.send_quietly("get_state", json!({}), Pending::GetState) {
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
    fn pump(&mut self) {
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
            (Pending::GetPlaceTokens(place), outcome) => self.on_page(place, outcome),
            (Pending::GetToken(token, generation), outcome) => {
                self.on_token(token, generation, outcome);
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
        let result = match outcome {
            Ok(result) => result,
            Err(error) => return self.close(format!("get_state failed: {error}")),
        };
        let state: wire::State = match wire::decode("get_state", result) {
            Ok(state) => state,
            Err(error) => return self.close(error),
        };
        let mut mirror = match Mirror::from_state(state) {
            Ok(mirror) => mirror,
            Err(error) => return self.close(error),
        };
        mirror.last_heartbeat = self.mirror.last_heartbeat.take();
        let same_generation = mirror.generation == self.mirror.generation;
        self.sync = if same_generation && self.sync > 0 {
            self.sync + 1
        } else {
            1
        };
        if !same_generation {
            // A token id is never reused within a generation, and may be in
            // the next one (protocol §2, §4).
            self.token_values.clear();
            self.fetching.clear();
            self.unfetchable.clear();
        }
        if self.mirror.running != mirror.running {
            self.revision += 1;
        }
        self.mirror = mirror;
        self.paging.clear();
        self.set_phase(Phase::Live);
    }

    /// `get_token` answered: keep the value, if it is for this generation.
    fn on_token(
        &mut self,
        token: TokenId,
        generation: u64,
        outcome: Result<Value, wire::ErrorBody>,
    ) {
        if generation != self.mirror.generation {
            debug!("discarded the value of token {token} from an earlier generation");
            return;
        }
        self.fetching.remove(&token);
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                warn!("get_token for {token} failed: {error}");
                self.unfetchable.insert(token);
                self.revision += 1;
                return;
            }
        };
        let value = match wire::decode::<wire::TokenValue>("get_token", result.clone()) {
            Ok(wire::TokenValue {
                kind,
                value: Some(value),
                ..
            }) if kind == "json" => TokenValue::Json(value),
            Ok(wire::TokenValue {
                kind,
                text: Some(text),
                ..
            }) if kind == "text" => TokenValue::Text(text),
            // A kind this version does not know, or one missing its field:
            // show what came.
            Ok(_) => TokenValue::Text(result.to_string()),
            Err(error) => {
                warn!("{error}");
                self.unfetchable.insert(token);
                self.revision += 1;
                return;
            }
        };
        self.token_values.insert(token, value);
        self.revision += 1;
    }

    /// `get_place_tokens` answered: install the page, unless a whole state
    /// is on its way, which will cover it.
    fn on_page(&mut self, place: PlaceId, outcome: Result<Value, wire::ErrorBody>) {
        self.paging.remove(&place);
        let result = match outcome {
            Ok(result) => result,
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
            }
            Err(error) => warn!("{error}"),
        }
    }

    /// Handles a notification: the ones that move no version whenever
    /// they come, the state ones by the version rule.
    fn on_notification(&mut self, notification: Notification) {
        let running = notification.running();
        let was_running = self.mirror.running;
        match notification {
            Notification::Reloaded {
                generation, reason, ..
            } => {
                debug!("the net process reloaded (generation {generation}, {reason})");
                if self.phase == Phase::Live {
                    self.set_phase(Phase::Syncing);
                }
                self.fetch_state();
            }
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
            state => self.on_state_notification(state),
        }
        if let Some(running) = running {
            self.mirror.set_running(running);
        }
        if self.mirror.running != was_running {
            self.revision += 1;
        }
    }

    /// A state notification: applied at the next version while live and no
    /// whole state is on its way (DESIGN §4.1); unknown tokens page their
    /// places (§4.3); any other gap fetches the whole state (§4.2).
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
            }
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
        let params = json!({ "place": name, "offset": 0, "limit": PAGE });
        if self
            .send_quietly("get_place_tokens", params, Pending::GetPlaceTokens(place))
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
