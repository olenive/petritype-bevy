//! A net already loaded on a petritype-server worker, reached over HTTP and
//! server-sent events (protocol §9, DESIGN §3.4): [`HttpTransport`].
//!
//! Requests become the server's routes under `/api/nets/{net}`, each
//! performed on a thread of its own; notifications arrive on the worker's
//! event stream, `/api/workers/{worker}/events`, read on one more thread.
//! Both write lines in the protocol's shapes into one queue that
//! [`receive`](Transport::receive) drains, so [`RemoteNet`](crate::RemoteNet)
//! reads them as it reads a pipe. Three things a pipe gives and a relay does
//! not are restored here: a request's notifications come before its
//! response (the hold rule, in `receive`), a request sent after `set_filter`
//! is read through the new filter (the filter gate, in `send`), and a
//! stretch of the stream that was lost is said out loud, as a `stream_gap`
//! notification.

use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Write as _};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bevy::log::{debug, warn};
use serde_json::{Map, Value, json};
use ureq::config::Config;
use ureq::http::{Response, StatusCode};
use ureq::{Agent, Body};

use super::transport::{Transport, TransportError};

/// How long a state-changing request's answer waits for the stream to
/// bring the notifications it reflects before it is handed over anyway.
const HOLD_LIMIT: Duration = Duration::from_secs(2);
/// How long a connection to the server may take, TLS included.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long an answer may take: `step` and everything else but the two
/// below.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the answer to `start` or `reset` may take.
const SLOW_READ_TIMEOUT: Duration = Duration::from_secs(60);
/// The cursor a first connection asks with: far ahead of any sequence a
/// worker reaches, so the worker replays nothing and sends one `stream_gap`
/// marker saying where its sequence is (petrivelte's `SKIP_REPLAY_AFTER`).
const SKIP_REPLAY_AFTER: u64 = 1_000_000_000_000;
/// The wait before the first reconnect, and after any connection that
/// carried an event.
const FIRST_RETRY: Duration = Duration::from_secs(1);
/// The longest wait between reconnects.
const LAST_RETRY: Duration = Duration::from_secs(30);
/// How often a waiting stream thread looks to see whether it should stop.
const STOP_POLL: Duration = Duration::from_millis(50);
/// How much of an unexpected body an error message quotes.
const QUOTED_CHARS: usize = 300;
/// The largest answer read; the protocol asks a host to accept lines of 16
/// MiB (protocol §3).
const BODY_LIMIT: u64 = 16 * 1024 * 1024;

/// A net already loaded on a petritype-server worker, reached over HTTP and
/// server-sent events with a personal access token (protocol §9).
///
/// Each request line becomes one of the server's routes under
/// `/api/nets/{net_id}` (`get_state` is `GET /execution/state`, `step` is
/// `POST /execution/step`, `set_filter` is `POST /filter`, and so on), sent
/// with `Authorization: Bearer <token>` on a thread of its own, so a slow
/// `step` does not hold up a `get_token` sent after it. Its answer becomes
/// the response line: `{id, result}` for a 2xx, `{id, error: {code,
/// message}}` otherwise, with the protocol's code from the body's `reason`
/// when it carries one, `http_<status>` when it does not, `unreachable`
/// when the request did not get an answer at all, and `unsupported` for
/// `describe`, `load`, `set_param` and anything else the server has no
/// route for (no request is made for those). Notifications arrive on the
/// event stream of the net's worker, read on one more thread: the net's own
/// events become notification lines, `nested` and `hidden` among them, a
/// `subprocess_output` line goes to [`stderr`](Transport::stderr), and
/// everything else on the stream (other nets, the worker's own events,
/// `memory_stats` and `log`) is dropped.
///
/// **Inner nets.** A request that names an inner net, by `nested_id` or
/// `path` (protocol §12.1), names it on the route as the server takes it:
/// as query parameters of `get_state`, `get_place_tokens`, `get_token`,
/// `get_log` and `distinct`, and as fields of the body of `inject`, `query`
/// and `set_filter`. `step`, `start`, `stop`, `reset`, `enable` and
/// `disable` act on the outer net only, and one that names an inner net is
/// answered `invalid_params` without a request, as a net process answers
/// it. So [`addresses_inner_nets`](Transport::addresses_inner_nets) is true,
/// and every inner view works as over a pipe (DESIGN §3.5).
///
/// **A filter per client.** The server never passes `set_filter` to the net
/// process, whose one connection every viewer shares; it keeps a filter per
/// client and projects that client's reads and stream itself (protocol
/// §13.4). The transport mints a client id at construction, an opaque UUID,
/// and sends it as `?client=` on the event stream, on the reads the server
/// projects (`get_state`, `get_place_tokens`, `get_token`, `query`) and on
/// the filter route that `set_filter` becomes. The server refuses a
/// `{key, param}` clause, which it cannot evaluate, with `invalid_params`,
/// and that is the answer `set_filter` gets. A stream opened with the id
/// first lists the client's filters that stand, one `projection` line per
/// net, which this transport hands over as a notification like any other;
/// [`RemoteNet`](crate::RemoteNet) sets again a projection the server no
/// longer holds, and clears a filter it holds that the connection does not
/// project. So [`sets_filters`](Transport::sets_filters) is true.
///
/// **Order.** A net process writes a request's notifications before its
/// response (protocol §3), and the mirror and the stepper depend on it
/// (DESIGN §5). Over HTTP the answer can overtake the stream, so the answer
/// to `step`, `start`, `stop`, `reset`, `inject`, `enable` or `disable` is
/// held back when its `marking_version` is above two baselines: the version
/// of the net's latest event on the stream, and the version of the latest
/// answer handed over that carried one (a `get_state` answer among them).
/// Versions are per net (protocol §12.3), so an answer about an inner net,
/// an `inject` into one, is weighed against that net's own: the version of
/// its latest `nested` event, and of the latest answer about it. It is
/// handed over, after the notification lines, once the stream reaches its
/// version. An answer that changed nothing is not held, even on a quiet
/// stream, since the last answer already said where the net is; and both
/// baselines are the latest, not the highest, so they follow a net whose
/// versions start over after a reload or a worker restart. An answer is
/// held for two seconds at most, so that a stream that has died cannot
/// wedge the controls. Notifications that come later than that are applied
/// when they come; if they never come, the stream's reopen, or the next
/// notification's version, is a gap that fetches the whole state again.
/// And every request sent after a `set_filter` waits on its thread until
/// the server has answered the filter, so that the state read that follows
/// it is read through it, as on a pipe.
///
/// **Gaps.** The stream is reopened when it ends, after a second, or after
/// a wait that doubles up to thirty seconds while the server reports the
/// worker unavailable, and resumes from the last event seen. Every reopen,
/// a marker from the worker saying its replay is incomplete, and a sequence
/// that started over (a worker restart) is handed over as a `stream_gap`
/// notification, which [`RemoteNet`](crate::RemoteNet) answers with a
/// fresh `get_state`.
///
/// **Refusals.** A token the server refuses, a net that is not on a worker,
/// or an event stream the server refuses with an error status ends the
/// transport: once the lines already queued are handed over,
/// [`receive`](Transport::receive) and [`send`](Transport::send) fail with
/// the reason. A token of scope `read` is enough to watch, and to set a
/// filter, which changes only what this client is shown; the routes that
/// change the net need `operate`, and refuse a `read` token with a 403
/// that comes back as that request's error.
///
/// There is no `describe` or `load` over HTTP: the net is loaded on the
/// server's page, and [`skips_handshake`](Transport::skips_handshake) is
/// true. [`RemoteNet::connect_http`](crate::RemoteNet::connect_http) makes
/// one and connects to it:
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
/// Dropping it tells the stream thread to stop, without waiting for it: the
/// thread notices when its next line arrives (the server sends a keepalive
/// comment at least every thirty seconds) or the stream ends. A request in
/// the air finishes on its own thread and its answer is discarded.
pub struct HttpTransport {
    shared: Arc<Shared>,
    agent: Agent,
    /// The server's base URL, without a trailing slash.
    server: String,
    net_id: String,
    /// `Bearer <token>`.
    authorization: String,
    /// The id this connection minted for itself, under which the server
    /// keeps its filters: sent on the event stream, on the reads the server
    /// projects and on the filter route.
    client: String,
    /// Whether the stream thread has been started.
    started: bool,
    /// State-changing answers not yet handed over, oldest first.
    held: Vec<Answer>,
    /// The `marking_version` of the latest answer about the loaded net
    /// handed over that carried one: the hold rule's second baseline.
    answered_version: u64,
    /// The same for each inner net, by nested id.
    answered_inner: HashMap<String, u64>,
    /// How many reloads of the loaded net the stream had brought when
    /// `answered_inner` was last emptied.
    reloads: u64,
    /// How many `set_filter` requests have been sent: every request waits
    /// for the ones sent before it to be answered (the filter gate).
    filters_sent: u64,
    /// Set once `receive` has failed; every later call repeats it.
    receive_error: Option<TransportError>,
}

impl fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the token.
        f.debug_struct("HttpTransport")
            .field("server", &self.server)
            .field("net_id", &self.net_id)
            .field("client", &self.client)
            .field("started", &self.started)
            .field("held", &self.held.len())
            .finish_non_exhaustive()
    }
}

/// What the transport and its threads share.
#[derive(Debug, Default)]
struct Shared {
    inbox: Mutex<Inbox>,
    /// Set when the transport is dropped; the stream thread checks it.
    stop: AtomicBool,
    /// Holds each request until the `set_filter` requests sent before it
    /// have been answered.
    gate: Gate,
}

/// What the threads have written and the transport has not yet handed over.
#[derive(Debug, Default)]
struct Inbox {
    /// Notifications and answers, in the order they arrived.
    lines: VecDeque<Incoming>,
    /// `subprocess_output` lines, for `stderr`.
    stderr: VecDeque<String>,
    /// The envelope `marking_version` of the net's latest event (the latest,
    /// not the highest, so that it follows versions that start over),
    /// moved under the same lock as the line it came with: the hold rule's
    /// first baseline. A `nested` event's envelope carries the loaded net's
    /// version, which an inner event does not move.
    stream_version: u64,
    /// The same for each inner net, by nested id: the inner version of its
    /// latest `nested` event that carried one.
    inner_versions: HashMap<String, u64>,
    /// How many times the loaded net has reloaded, each of which mints
    /// every inner net afresh (protocol §12.6).
    reloads: u64,
    /// Why the transport has ended, once it has.
    dead: Option<String>,
}

/// One line from a thread.
#[derive(Debug)]
enum Incoming {
    /// A notification, or an answer without a version: handed over as it
    /// comes.
    Line(String),
    /// An answer whose result carries a `marking_version`.
    Answer(Answer),
}

/// Which net a request names, for the hold rule's baselines: each net has
/// versions of its own (protocol §12.3), so an answer about an inner net is
/// weighed against that net's events and answers, never the loaded net's.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Addressed {
    /// The loaded net: the request named no inner net.
    Outer,
    /// An inner net, by its nested id when the request or its answer gives
    /// one. One named by `path` alone, in an answer that does not say its
    /// nested id, cannot be matched to its events, and its answers are
    /// handed over as they come.
    Inner(Option<String>),
}

/// An answer whose result carries a `marking_version`, with that version,
/// so that `receive` need not read the line again.
#[derive(Debug)]
struct Answer {
    line: String,
    /// The `marking_version` its result reflects.
    version: u64,
    /// The net it is about, whose version that is.
    net: Addressed,
    /// Whether it answers a state-changing request, which the hold rule
    /// applies to.
    changes_state: bool,
    /// Whether it waits for the stream, decided when `receive` first sees
    /// it.
    waits: bool,
    /// When it arrived, for the hold limit.
    since: Instant,
}

/// The order a pipe gives `set_filter`: on a pipe every request after it
/// is read through the new filter. Over HTTP each request runs on a thread
/// of its own, so each waits here until every `set_filter` sent before it
/// has been answered (and a `set_filter` until the ones before it have).
#[derive(Debug, Default)]
struct Gate {
    /// How many `set_filter` requests have been answered, in the order they
    /// were sent.
    answered: Mutex<u64>,
    moved: Condvar,
}

impl Gate {
    /// Waits until the first `n` `set_filter` requests have been answered.
    fn wait(&self, n: u64) {
        let mut answered = self.answered.lock().unwrap_or_else(PoisonError::into_inner);
        while *answered < n {
            answered = self
                .moved
                .wait(answered)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The `n`th `set_filter` request has been answered.
    fn pass(&self, n: u64) {
        let mut answered = self.answered.lock().unwrap_or_else(PoisonError::into_inner);
        *answered = (*answered).max(n);
        self.moved.notify_all();
    }
}

/// Passes the gate for one `set_filter` when dropped: once its answer is
/// queued, or if its thread ends any other way.
struct Passing<'a> {
    gate: &'a Gate,
    ticket: u64,
}

impl Drop for Passing<'_> {
    fn drop(&mut self) {
        self.gate.pass(self.ticket);
    }
}

/// The shared state, whatever a panicking holder left it as.
fn lock(inbox: &Mutex<Inbox>) -> MutexGuard<'_, Inbox> {
    inbox.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn push(&self, incoming: Incoming) {
        lock(&self.inbox).lines.push_back(incoming);
    }

    /// One of the net's own events off the stream, with the envelope's
    /// version.
    fn deliver(&self, kind: &str, data: Value, version: Option<u64>) {
        let mut inbox = lock(&self.inbox);
        if let Some(version) = version {
            inbox.stream_version = version;
        }
        match kind {
            "nested" => {
                let nested_id = data.get("nested_id").and_then(Value::as_str);
                let inner = data["event"]["params"]["marking_version"].as_u64();
                if let (Some(nested_id), Some(inner)) = (nested_id, inner) {
                    inbox.inner_versions.insert(nested_id.to_string(), inner);
                }
            }
            // Every inner net is minted afresh, its versions from the start.
            "reloaded" => {
                inbox.inner_versions.clear();
                inbox.reloads += 1;
            }
            _ => {}
        }
        match kind {
            "subprocess_output" => match data.get("text").and_then(Value::as_str) {
                Some(text) => inbox.stderr.push_back(text.to_string()),
                None => debug!("skipped a subprocess_output event with no text"),
            },
            // The host's own bookkeeping, nothing a viewer shows.
            "memory_stats" | "log" => {}
            method => {
                let line = json!({ "method": method, "params": data }).to_string();
                inbox.lines.push_back(Incoming::Line(line));
            }
        }
    }

    /// Says that part of the stream was lost.
    fn gap(&self, reason: &str) {
        debug!("the event stream has a gap: {reason}");
        let line = json!({ "method": "stream_gap", "params": { "reason": reason } }).to_string();
        self.push(Incoming::Line(line));
    }

    /// Ends the transport, keeping the first reason given.
    fn die(&self, reason: String) {
        let mut inbox = lock(&self.inbox);
        if inbox.dead.is_none() {
            warn!("the connection to the server ended: {reason}");
            inbox.dead = Some(reason);
        }
    }

    fn dead(&self) -> Option<String> {
        lock(&self.inbox).dead.clone()
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// The version the stream has brought `net` to: the envelope version of
/// the loaded net's latest event, or the inner version of an inner net's
/// latest `nested` event (none yet is 0); `None` for a net no event can be
/// matched to.
fn stream_version(inbox: &Inbox, net: &Addressed) -> Option<u64> {
    match net {
        Addressed::Outer => Some(inbox.stream_version),
        Addressed::Inner(Some(nested_id)) => {
            Some(inbox.inner_versions.get(nested_id).copied().unwrap_or(0))
        }
        Addressed::Inner(None) => None,
    }
}

/// A fresh client id, in a UUID's form (version 4): random bits from the
/// standard library's per-process random keys, mixed with the clock, the
/// process id and a counter, so that no two transports share one.
fn mint_client() -> String {
    static MINTED: AtomicU64 = AtomicU64::new(0);
    let count = MINTED.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let half = |salt: u64| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(salt);
        hasher.write_u64(count);
        hasher.write_u128(nanos);
        hasher.write_u32(std::process::id());
        hasher.finish()
    };
    // The version's four bits and the variant's two, as RFC 9562 sets them.
    let high = (half(0) & !0xf000) | 0x4000;
    let low = (half(1) & !(0b11 << 62)) | (0b10 << 62);
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        high >> 32,
        (high >> 16) & 0xffff,
        high & 0xffff,
        low >> 48,
        low & 0xffff_ffff_ffff
    )
}

impl HttpTransport {
    /// A transport to the net `net_id` on the server at `server` (for
    /// example `https://petritype.example`; a trailing slash is ignored),
    /// with the personal access token `token` (`petri_pat_...`). It mints
    /// its client id, under which the server will keep its filters.
    ///
    /// Nothing is sent until the first `send` or `receive`, and nothing
    /// blocks then either: the requests and the event stream run on threads
    /// (see [`RemoteNet`](crate::RemoteNet)'s rule that nothing blocks at
    /// construction).
    pub fn connect(server: &str, net_id: &str, token: &str) -> HttpTransport {
        let config = Config::builder()
            // An error status is an answer to read, not a failed hop.
            .http_status_as_error(false)
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .build();
        HttpTransport {
            shared: Arc::default(),
            agent: Agent::new_with_config(config),
            server: server.trim_end_matches('/').to_string(),
            net_id: net_id.to_string(),
            authorization: format!("Bearer {token}"),
            client: mint_client(),
            started: false,
            held: Vec::new(),
            answered_version: 0,
            answered_inner: HashMap::new(),
            reloads: 0,
            filters_sent: 0,
            receive_error: None,
        }
    }

    /// Starts the stream thread, once.
    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        let stream = Stream {
            shared: Arc::clone(&self.shared),
            agent: self.agent.clone(),
            server: self.server.clone(),
            net_id: self.net_id.clone(),
            authorization: self.authorization.clone(),
            client: self.client.clone(),
            cursor: None,
            skipped: false,
            opened: false,
            gap: None,
            delay: FIRST_RETRY,
        };
        let started = thread::Builder::new()
            .name("petritype http stream".into())
            .spawn(move || stream.run());
        if let Err(error) = started {
            self.shared.die(format!(
                "could not start the event stream's thread: {error}"
            ));
        }
    }

    /// The version of the latest answer about `net` handed over, the hold
    /// rule's second baseline; `None` for a net no event can be matched to.
    fn answered(&self, net: &Addressed) -> Option<u64> {
        match net {
            Addressed::Outer => Some(self.answered_version),
            Addressed::Inner(Some(nested_id)) => {
                Some(self.answered_inner.get(nested_id).copied().unwrap_or(0))
            }
            Addressed::Inner(None) => None,
        }
    }

    /// An answer with a version is handed over: it is the latest about its
    /// net.
    fn hand_over(&mut self, answer: Answer, lines: &mut Vec<String>) {
        match answer.net {
            Addressed::Outer => self.answered_version = answer.version,
            Addressed::Inner(Some(nested_id)) => {
                self.answered_inner.insert(nested_id, answer.version);
            }
            Addressed::Inner(None) => {}
        }
        lines.push(answer.line);
    }
}

impl Transport for HttpTransport {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        self.start();
        if let Some(reason) = self.shared.dead() {
            return Err(TransportError(reason));
        }
        let request: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        let id = request["id"].as_str().unwrap_or_default().to_string();
        let method = request["method"].as_str().unwrap_or_default().to_string();
        let call = match route(&method, &request["params"], &self.client) {
            Ok(call) => call,
            Err((code, message)) => {
                self.shared
                    .push(Incoming::Line(error_line(&id, code, &message)));
                return Ok(());
            }
        };
        let url = format!(
            "{}/api/nets/{}{}",
            self.server,
            segment(&self.net_id),
            call.path
        );
        // The filters sent before it are answered first; a filter is the
        // next one through the gate.
        let after = self.filters_sent;
        let ticket = call.sets_filter.then_some(after + 1);
        let agent = self.agent.clone();
        let authorization = self.authorization.clone();
        let shared = Arc::clone(&self.shared);
        let started = thread::Builder::new()
            .name(format!("petritype http {method}"))
            .spawn({
                let id = id.clone();
                move || {
                    let _passing = ticket.map(|ticket| Passing {
                        gate: &shared.gate,
                        ticket,
                    });
                    shared.gate.wait(after);
                    let (incoming, refused) = perform(&agent, &url, &authorization, &id, &call);
                    if let Some(reason) = refused {
                        shared.die(reason);
                    }
                    shared.push(incoming);
                }
            });
        match started {
            Ok(_) => {
                if let Some(ticket) = ticket {
                    self.filters_sent = ticket;
                }
            }
            Err(error) => {
                let message = format!("could not start a thread for `{method}`: {error}");
                self.shared
                    .push(Incoming::Line(error_line(&id, "unreachable", &message)));
            }
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        if let Some(error) = &self.receive_error {
            return Err(error.clone());
        }
        self.start();
        let shared = Arc::clone(&self.shared);
        let mut inbox = lock(&shared.inbox);
        if inbox.reloads != self.reloads {
            // The inner nets answered before are gone, and their ids may
            // come again for new ones.
            self.reloads = inbox.reloads;
            self.answered_inner.clear();
        }
        let incoming: Vec<Incoming> = inbox.lines.drain(..).collect();
        let dead = inbox.dead.clone();
        let mut lines = Vec::new();
        for item in incoming {
            match item {
                Incoming::Line(line) => lines.push(line),
                Incoming::Answer(mut answer) if answer.changes_state => {
                    // The hold rule: it waits only when its version is
                    // beyond both what the stream and what the answers so
                    // far have said of its net.
                    answer.waits = stream_version(&inbox, &answer.net)
                        .zip(self.answered(&answer.net))
                        .is_some_and(|(stream, answered)| {
                            answer.version > stream && answer.version > answered
                        });
                    self.held.push(answer);
                }
                Incoming::Answer(answer) => self.hand_over(answer, &mut lines),
            }
        }
        // Every state-changing answer goes after the notifications read so
        // far, and one that waits goes once they reach its version, every
        // one of which is then in `lines` or was handed over before, since
        // the version and its line move under one lock.
        let now = Instant::now();
        let (ready, waiting): (Vec<Answer>, Vec<Answer>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|answer| {
                !answer.waits
                    || dead.is_some()
                    || stream_version(&inbox, &answer.net)
                        .is_none_or(|stream| answer.version <= stream)
                    || now.duration_since(answer.since) >= HOLD_LIMIT
            });
        self.held = waiting;
        for answer in ready {
            let stream = stream_version(&inbox, &answer.net).unwrap_or_default();
            if answer.waits && answer.version > stream && dead.is_none() {
                debug!(
                    "handed over an answer at version {} after {HOLD_LIMIT:?}; the stream is at {stream}",
                    answer.version
                );
            }
            self.hand_over(answer, &mut lines);
        }
        drop(inbox);
        match dead {
            Some(reason) if lines.is_empty() => {
                // Every line that came before the end has been handed over.
                let error = TransportError(reason);
                self.receive_error = Some(error.clone());
                Err(error)
            }
            _ => Ok(lines),
        }
    }

    fn stderr(&mut self) -> Vec<String> {
        lock(&self.shared.inbox).stderr.drain(..).collect()
    }

    fn skips_handshake(&self) -> bool {
        true
    }

    // `addresses_inner_nets` and `sets_filters` keep their defaults, true:
    // the server relays inner nets' addresses and keeps a filter per client
    // (DESIGN §3.5, §3.6).
}

impl Drop for HttpTransport {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

// ----- requests --------------------------------------------------------------

/// One protocol method as an HTTP request.
#[derive(Debug)]
struct Call {
    /// The protocol method, for messages.
    method: String,
    post: bool,
    /// After `/api/nets/{net}`, with its query.
    path: String,
    /// The JSON body of a `POST`, if it has one.
    body: Option<Value>,
    /// How long the answer may take.
    timeout: Duration,
    /// Whether the answer waits for the stream (the hold rule).
    changes_state: bool,
    /// The net it names, whose version its answer carries.
    net: Addressed,
    /// Whether it is `set_filter`, which every request sent after it waits
    /// for (the filter gate).
    sets_filter: bool,
}

/// The methods that act on the outer net only (protocol §6.6, §12.3).
const OUTER_ONLY: [&str; 7] = [
    "step", "start", "stop", "reset", "enable", "disable", "press",
];

/// The route for `method` with `params`, from the connection whose client
/// id is `client`, or the error to answer without a request: `unsupported`
/// for a method the server has no route for, `invalid_params` for a name a
/// path needs and the params lack, a `path` that is not a list or a
/// `nested_id` that is not a string, or an inner net named to a method
/// that acts on the outer net only.
///
/// A query parameter or body field the params lack, or give as `null`, is
/// left out. An inner net's `path` and `nested_id` go where the server
/// takes them, after the method's own parameters: in a body as they are,
/// the path as its list of steps, and in a query the nested id as it is
/// and the path as the JSON text of its list (protocol §12.1), each
/// percent-encoded; `client` goes on the reads the server projects and on
/// the filter route, last.
fn route(method: &str, params: &Value, client: &str) -> Result<Call, (&'static str, String)> {
    // The address as query parameters, and as the body fields it becomes.
    let mut address: Vec<(&'static str, Option<String>)> = Vec::new();
    let mut fields: Vec<(&'static str, Value)> = Vec::new();
    match params.get("path") {
        None | Some(Value::Null) => {}
        Some(path @ Value::Array(_)) => {
            address.push(("path", Some(path.to_string())));
            fields.push(("path", path.clone()));
        }
        Some(_) => {
            return Err((
                "invalid_params",
                "`path` names an inner net and must be a list of steps".to_string(),
            ));
        }
    }
    match params.get("nested_id") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) => {
            address.push(("nested_id", Some(text.clone())));
            fields.push(("nested_id", Value::String(text.clone())));
        }
        Some(_) => {
            return Err((
                "invalid_params",
                "`nested_id` names an inner net and must be a string".to_string(),
            ));
        }
    }
    // The empty path is the loaded net (§12.1).
    let inner_path = params
        .get("path")
        .and_then(Value::as_array)
        .is_some_and(|steps| !steps.is_empty());
    let net = match params.get("nested_id").and_then(Value::as_str) {
        Some(nested_id) => Addressed::Inner(Some(nested_id.to_string())),
        None if inner_path => Addressed::Inner(None),
        None => Addressed::Outer,
    };
    if OUTER_ONLY.contains(&method) && !address.is_empty() {
        return Err((
            "invalid_params",
            format!("`{method}` acts on the outer net only, and takes no `path` or `nested_id`"),
        ));
    }
    let client = ("client", Some(client.to_string()));
    let call = |post: bool, path: String, body: Option<Value>, changes_state: bool| Call {
        method: method.to_string(),
        post,
        path,
        body,
        timeout: READ_TIMEOUT,
        changes_state,
        net: net.clone(),
        sets_filter: false,
    };
    let get = |path: String| call(false, path, None, false);
    let post = |path: &str| call(true, path.to_string(), None, true);
    let name = |key: &str| {
        params.get(key).and_then(Value::as_str).ok_or_else(|| {
            (
                "invalid_params",
                format!("`{method}` needs `{key}`, a string"),
            )
        })
    };
    let number = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_u64)
            .map(|n| n.to_string())
    };
    let text = |key: &str| params.get(key).and_then(Value::as_str).map(str::to_string);
    // The JSON body: these fields of the params, those present.
    let body = |keys: &[&str]| {
        let fields: Map<String, Value> = keys
            .iter()
            .filter_map(|&key| {
                params
                    .get(key)
                    .filter(|value| !value.is_null())
                    .map(|value| (key.to_string(), value.clone()))
            })
            .collect();
        Value::Object(fields)
    };
    let query = |own: Vec<(&'static str, Option<String>)>, projected: bool| {
        let mut query = own;
        query.extend(address.iter().cloned());
        if projected {
            query.push(client.clone());
        }
        query
    };
    Ok(match method {
        "get_state" => get(with_query(
            "/execution/state",
            &query(vec![("token_limit", number("token_limit"))], true),
        )),
        "get_log" => get(with_query(
            "/execution/history",
            &query(
                vec![("after", number("after")), ("limit", number("limit"))],
                false,
            ),
        )),
        "get_token" => get(with_query(
            &format!("/tokens/{}", segment(name("id")?)),
            &query(Vec::new(), true),
        )),
        // A port of a subnet place is named by its pair, the port beside
        // the subnet place (protocol §12.7).
        "get_place_tokens" => get(with_query(
            &format!("/places/{}/tokens", segment(name("place")?)),
            &query(
                vec![
                    ("port", text("port")),
                    ("offset", number("offset")),
                    ("limit", number("limit")),
                ],
                true,
            ),
        )),
        // `places` repeated, one parameter each.
        "distinct" => {
            let mut own = vec![("key", Some(name("key")?.to_string()))];
            let places = params.get("places").and_then(Value::as_array);
            for place in places.into_iter().flatten().filter_map(Value::as_str) {
                own.push(("places", Some(place.to_string())));
            }
            get(with_query("/distinct", &query(own, false)))
        }
        // A read, though a POST: a filter is a JSON object.
        "query" => call(
            true,
            with_query("/query", std::slice::from_ref(&client)),
            Some(body(&["filter", "token_limit", "path", "nested_id"])),
            false,
        ),
        // The server keeps the filter for this client; without `filter`
        // it clears it. It changes only what this client is shown.
        "set_filter" => Call {
            sets_filter: true,
            ..call(
                true,
                with_query("/filter", std::slice::from_ref(&client)),
                Some(body(&["filter", "path", "nested_id"])),
                false,
            )
        },
        "step" | "stop" => post(&format!("/execution/{method}")),
        "start" | "reset" => Call {
            timeout: SLOW_READ_TIMEOUT,
            ..post(&format!("/execution/{method}"))
        },
        "inject" => {
            let mut body = json!({ "place": params.get("place"), "token": params.get("token") });
            if let Some(port) = params.get("port").filter(|port| !port.is_null()) {
                body["port"] = port.clone();
            }
            for (key, value) in &fields {
                body[*key] = value.clone();
            }
            Call {
                body: Some(body),
                ..post("/inject")
            }
        }
        "enable" | "disable" => post(&format!(
            "/transitions/{}/{method}",
            segment(name("transition")?)
        )),
        // A press that fires a transition is answered once the firing has
        // landed, as a step is.
        "press" => {
            name("control")?;
            Call {
                body: Some(body(&["control", "value"])),
                ..post("/press")
            }
        }
        other => {
            return Err((
                "unsupported",
                format!("`{other}` has no route on petritype-server"),
            ));
        }
    })
}

/// Performs one request and reads its answer as a response line, with the
/// reason the transport ends if the server refused the token.
fn perform(
    agent: &Agent,
    url: &str,
    authorization: &str,
    id: &str,
    call: &Call,
) -> (Incoming, Option<String>) {
    let sent = if call.post {
        let request = agent
            .post(url)
            .config()
            .timeout_recv_response(Some(call.timeout))
            .timeout_recv_body(Some(call.timeout))
            .build()
            .header("Authorization", authorization);
        match &call.body {
            Some(body) => request
                .header("Content-Type", "application/json")
                .send(body.to_string()),
            None => request.send_empty(),
        }
    } else {
        agent
            .get(url)
            .config()
            .timeout_recv_response(Some(call.timeout))
            .timeout_recv_body(Some(call.timeout))
            .build()
            .header("Authorization", authorization)
            .call()
    };
    let unreachable = |error: &dyn fmt::Display| {
        let message = format!("`{}` got no answer from the server: {error}", call.method);
        (
            Incoming::Line(error_line(id, "unreachable", &message)),
            None,
        )
    };
    let mut response = match sent {
        Ok(response) => response,
        Err(error) => return unreachable(&error),
    };
    let status = response.status();
    let text = match read_text(&mut response) {
        Ok(text) => text,
        Err(error) => return unreachable(&error),
    };
    if status.is_success() {
        let result: Value = match serde_json::from_str(&text) {
            Ok(result) => result,
            Err(error) => {
                let message = format!("the answer to `{}` is not JSON: {error}", call.method);
                return (Incoming::Line(error_line(id, "internal", &message)), None);
            }
        };
        let version = result.get("marking_version").and_then(Value::as_u64);
        // An inner net named by path is known by the nested id its answer
        // carries.
        let net = match &call.net {
            Addressed::Inner(None) => Addressed::Inner(
                result
                    .get("nested_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            ),
            net => net.clone(),
        };
        let line = json!({ "id": id, "result": result }).to_string();
        let incoming = match version {
            Some(version) => Incoming::Answer(Answer {
                line,
                version,
                net,
                changes_state: call.changes_state,
                waits: false,
                since: Instant::now(),
            }),
            None => Incoming::Line(line),
        };
        return (incoming, None);
    }
    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let line = match (body["reason"].as_str(), body["detail"].as_str()) {
        // A protocol error, or one of the control plane's own refusals,
        // which use the same shape.
        (Some(reason), Some(detail)) => error_line(id, reason, detail),
        (Some(reason), None) => error_line(id, reason, &status_line(status, &text)),
        _ => error_line(
            id,
            &format!("http_{}", status.as_u16()),
            &status_line(status, &text),
        ),
    };
    let refused = (status == StatusCode::UNAUTHORIZED).then(|| token_refused(status, &text));
    (Incoming::Line(line), refused)
}

/// `{"id", "error": {"code", "message"}}`.
fn error_line(id: &str, code: &str, message: &str) -> String {
    json!({ "id": id, "error": { "code": code, "message": message } }).to_string()
}

/// An answer's body as text.
fn read_text(response: &mut Response<Body>) -> Result<String, ureq::Error> {
    response
        .body_mut()
        .with_config()
        .limit(BODY_LIMIT)
        .lossy_utf8(true)
        .read_to_string()
}

/// `404 Not Found: ` and the start of the body, for a message.
fn status_line(status: StatusCode, body: &str) -> String {
    let line = format!(
        "{} {}",
        status.as_u16(),
        status.canonical_reason().unwrap_or("error")
    );
    let body = body.trim();
    if body.is_empty() {
        return line;
    }
    let quoted: String = body.chars().take(QUOTED_CHARS).collect();
    let more = if quoted.len() < body.len() { "..." } else { "" };
    format!("{line}: {quoted}{more}")
}

/// The reason a refused token ends the transport.
fn token_refused(status: StatusCode, body: &str) -> String {
    format!(
        "the server refused the token: {}",
        status_line(status, body)
    )
}

/// `path` with the query parameters that are present, each value
/// percent-encoded; a key given more than once is repeated, as the server
/// reads `places`.
fn with_query(path: &str, query: &[(&str, Option<String>)]) -> String {
    let mut out = path.to_string();
    let mut separator = '?';
    for (key, value) in query {
        if let Some(value) = value {
            let _ = write!(out, "{separator}{key}={}", segment(value));
            separator = '&';
        }
    }
    out
}

/// One path segment, percent-encoded: everything but the unreserved
/// characters, as Python's `quote(text, safe='')` does on the server.
fn segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

// ----- the event stream --------------------------------------------------------

/// The stream thread and what it keeps between connections. The cursor
/// rules are petrivelte's (`openCursor`, `advanceCursor`).
struct Stream {
    shared: Arc<Shared>,
    agent: Agent,
    server: String,
    net_id: String,
    authorization: String,
    /// The connection's client id, which the stream is opened with.
    client: String,
    /// The last sequence number heard, `None` until something has been.
    cursor: Option<u64>,
    /// Whether the current connection asked to skip the replay, which
    /// makes its `stream_gap` marker expected rather than news of a loss.
    skipped: bool,
    /// Whether a connection has been opened: every later one is a gap.
    opened: bool,
    /// Why the next opening is a gap, when that is more than a reconnect.
    gap: Option<String>,
    /// The wait before the next connection.
    delay: Duration,
}

/// Whether to go on reading a connection.
#[derive(Debug, PartialEq, Eq)]
enum Flow {
    Go,
    Close,
}

/// One server-sent event as it is read.
#[derive(Debug, Default)]
struct Event {
    name: Option<String>,
    data: Option<String>,
}

impl Stream {
    /// Finds the net's worker, then reads its stream, reconnecting until the
    /// transport is dropped or the server refuses.
    fn run(mut self) {
        let worker = match self.worker() {
            Ok(worker) => worker,
            Err(reason) => return self.shared.die(reason),
        };
        while !self.shared.stopped() {
            if let Err(reason) = self.connect(&worker) {
                return self.shared.die(reason);
            }
            if !self.nap(self.delay) {
                return;
            }
            self.delay = (self.delay * 2).min(LAST_RETRY);
        }
    }

    /// The `worker_id` of the net's row, or why there is none.
    fn worker(&self) -> Result<String, String> {
        let url = format!("{}/api/nets/{}", self.server, segment(&self.net_id));
        let mut response = self
            .agent
            .get(&url)
            .config()
            .timeout_recv_response(Some(READ_TIMEOUT))
            .timeout_recv_body(Some(READ_TIMEOUT))
            .build()
            .header("Authorization", &self.authorization)
            .call()
            .map_err(|error| format!("could not reach {}: {error}", self.server))?;
        let status = response.status();
        let text = read_text(&mut response)
            .map_err(|error| format!("could not read net {}: {error}", self.net_id))?;
        if status == StatusCode::UNAUTHORIZED {
            return Err(token_refused(status, &text));
        }
        if !status.is_success() {
            return Err(format!(
                "could not read net {}: {}",
                self.net_id,
                status_line(status, &text)
            ));
        }
        let row: Value = serde_json::from_str(&text)
            .map_err(|error| format!("could not read net {}: {error}", self.net_id))?;
        match row.get("worker_id").and_then(Value::as_str) {
            Some(worker) if !worker.is_empty() => Ok(worker.to_string()),
            _ => Err(format!("net {} is not on a worker", self.net_id)),
        }
    }

    /// Opens the stream and reads it until it ends. `Err` is a refusal,
    /// which ends the transport; anything else is reconnected.
    fn connect(&mut self, worker: &str) -> Result<(), String> {
        self.skipped = self.cursor.is_none();
        let after = self.cursor.unwrap_or(SKIP_REPLAY_AFTER);
        // The client id makes the stream this client's: it opens saying
        // which of its filters stand, and comes through them.
        let url = format!(
            "{}/api/workers/{}/events?after={after}&client={}",
            self.server,
            segment(worker),
            segment(&self.client)
        );
        // No read timeout: the stream is quiet between events, apart from
        // the server's keepalive comments.
        let opened = self
            .agent
            .get(&url)
            .header("Authorization", &self.authorization)
            .header("Accept", "text/event-stream")
            .call();
        let mut response = match opened {
            Ok(response) => response,
            Err(error) => {
                debug!("the event stream could not be opened: {error}");
                return Ok(());
            }
        };
        let status = response.status();
        if !status.is_success() {
            let text = read_text(&mut response).unwrap_or_default();
            return Err(if status == StatusCode::UNAUTHORIZED {
                token_refused(status, &text)
            } else {
                format!(
                    "the event stream was refused: {}",
                    status_line(status, &text)
                )
            });
        }
        if self.opened {
            // What was missed while it was closed is unknown.
            let reason = self.gap.take().unwrap_or_else(|| "reconnected".into());
            self.shared.gap(&reason);
        }
        self.opened = true;
        self.gap = None;
        self.read(response.into_body().into_reader());
        Ok(())
    }

    /// Reads events off one connection until it ends, a read fails, the
    /// server says the worker is unavailable, or the transport is dropped.
    fn read(&mut self, body: impl Read) {
        let mut reader = BufReader::new(body);
        let mut buffer = Vec::new();
        let mut event = Event::default();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            if self.shared.stopped() {
                return;
            }
            while buffer.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                buffer.pop();
            }
            let line = String::from_utf8_lossy(&buffer);
            if line.is_empty() {
                // A blank line dispatches the event read so far.
                let Event { name, data } = std::mem::take(&mut event);
                if let Some(data) = data
                    && self.dispatch(name.as_deref(), &data) == Flow::Close
                {
                    return;
                }
                continue;
            }
            if line.starts_with(':') {
                // A keepalive comment.
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
                None => (&*line, ""),
            };
            match field {
                "event" => event.name = Some(value.to_string()),
                "data" => match &mut event.data {
                    Some(data) => {
                        data.push('\n');
                        data.push_str(value);
                    }
                    None => event.data = Some(value.to_string()),
                },
                // `id` is the envelope's `seq` again, which is read there.
                _ => {}
            }
        }
    }

    /// Handles one event: moves the cursor, says when something was lost,
    /// and passes the net's own events on.
    fn dispatch(&mut self, name: Option<&str>, data: &str) -> Flow {
        match name {
            None | Some("message") => {}
            Some("worker_unavailable") => {
                // The control plane cannot reach the worker and closes the
                // stream; the reopen, once the worker answers, is the gap.
                let payload: Value = serde_json::from_str(data).unwrap_or(Value::Null);
                let reason = payload["reason"].as_str().unwrap_or("unreachable");
                debug!("the server reports the worker unavailable: {reason}");
                self.gap = Some(format!("worker unavailable: {reason}"));
                return Flow::Close;
            }
            Some(other) => {
                debug!("skipped a `{other}` event on the stream");
                return Flow::Go;
            }
        }
        let Ok(Value::Object(mut envelope)) = serde_json::from_str::<Value>(data) else {
            debug!("skipped an event on the stream that is not a JSON object: {data}");
            return Flow::Go;
        };
        let kind = envelope
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let payload = envelope.remove("data").unwrap_or(Value::Null);
        let seq = envelope.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let ours = envelope.get("scope").and_then(Value::as_str) == Some("net")
            && envelope.get("net_id").and_then(Value::as_str) == Some(self.net_id.as_str());
        if seq == 0 && kind != "stream_gap" {
            // The control plane's own word to this connection, a
            // `projection` saying which filters stand: no worker sequence,
            // so no cursor moves, and nothing said of whether the worker
            // answers.
            if ours {
                self.shared.deliver(&kind, payload, None);
            }
            return Flow::Go;
        }
        // The worker is answering: the next reconnect, if any, waits the
        // shortest time.
        self.delay = FIRST_RETRY;
        if kind == "stream_gap" {
            let reason = payload["reason"].as_str().unwrap_or("unknown").to_string();
            let current = payload["current_seq"].as_u64();
            if self.skipped {
                // The expected answer to a connection that asked for no
                // replay: it only says where the sequence is.
                self.cursor = current.or(self.cursor);
            } else {
                let restarted = reason == "restarted";
                self.cursor = current.or(if restarted { Some(0) } else { self.cursor });
                self.shared.gap(&reason);
            }
            return Flow::Go;
        }
        let last = self.cursor.unwrap_or(0);
        if seq > 0 && seq <= last {
            // The sequence started over: the worker restarted between two
            // of our events.
            self.cursor = Some(seq);
            self.shared.gap("restarted");
        } else {
            self.cursor = Some(last.max(seq));
        }
        if ours {
            let version = envelope.get("marking_version").and_then(Value::as_u64);
            self.shared.deliver(&kind, payload, version);
        }
        Flow::Go
    }

    /// Sleeps for `delay`, or less if the transport is dropped meanwhile.
    /// Returns whether to go on.
    fn nap(&self, delay: Duration) -> bool {
        let until = Instant::now() + delay;
        while Instant::now() < until {
            if self.shared.stopped() {
                return false;
            }
            thread::sleep(STOP_POLL.min(until.saturating_duration_since(Instant::now())));
        }
        !self.shared.stopped()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn a_path_segment_is_percent_encoded_as_the_server_quotes_it() {
        assert_eq!(segment("Dispatch Truck"), "Dispatch%20Truck");
        assert_eq!(segment("7/8"), "7%2F8");
        assert_eq!(segment("a-b.c_d~e9"), "a-b.c_d~e9");
        assert_eq!(segment("é"), "%C3%A9");
    }

    const CLIENT: &str = "c0ffee00-0000-4000-8000-000000000001";

    fn route_of(method: &str, params: &Value) -> Call {
        route(method, params, CLIENT).expect("a route")
    }

    #[test]
    fn each_method_has_its_route_or_an_error() {
        let call = route_of("get_state", &json!({}));
        assert_eq!(
            (call.post, call.path.as_str(), &call.net),
            (
                false,
                "/execution/state?client=c0ffee00-0000-4000-8000-000000000001",
                &Addressed::Outer
            )
        );
        let call = route_of("get_state", &json!({"token_limit": 5}));
        assert_eq!(
            call.path,
            format!("/execution/state?token_limit=5&client={CLIENT}")
        );
        let call = route_of("get_log", &json!({"limit": 10}));
        assert_eq!(
            call.path, "/execution/history?limit=10",
            "the log is not projected"
        );
        let call = route_of(
            "get_place_tokens",
            &json!({"place": "Staging Area", "offset": 0, "limit": 200}),
        );
        assert_eq!(
            call.path,
            format!("/places/Staging%20Area/tokens?offset=0&limit=200&client={CLIENT}")
        );
        let call = route_of("reset", &json!({}));
        assert_eq!(
            (
                call.post,
                call.path.as_str(),
                call.timeout,
                call.changes_state
            ),
            (true, "/execution/reset", SLOW_READ_TIMEOUT, true)
        );
        let call = route_of("inject", &json!({"place": "A", "token": {"id": 1}}));
        assert_eq!(call.body, Some(json!({"place": "A", "token": {"id": 1}})));
        let call = route_of("disable", &json!({"transition": "Sort"}));
        assert_eq!(call.path, "/transitions/Sort/disable");
        // A press carries its value when it has one; `null` is none.
        let call = route_of("press", &json!({"control": "car", "value": "Taxi"}));
        assert_eq!(
            (
                call.post,
                call.path.as_str(),
                call.timeout,
                call.changes_state,
                &call.net
            ),
            (true, "/press", READ_TIMEOUT, true, &Addressed::Outer)
        );
        assert_eq!(call.body, Some(json!({"control": "car", "value": "Taxi"})));
        let call = route_of("press", &json!({"control": "car", "value": ""}));
        assert_eq!(call.body, Some(json!({"control": "car", "value": ""})));
        let call = route_of("press", &json!({"control": "lights", "value": false}));
        assert_eq!(
            call.body,
            Some(json!({"control": "lights", "value": false}))
        );
        let call = route_of("press", &json!({"control": "change"}));
        assert_eq!(call.body, Some(json!({"control": "change"})));
        let call = route_of("press", &json!({"control": "change", "value": null}));
        assert_eq!(call.body, Some(json!({"control": "change"})));

        for method in ["describe", "load", "set_param", "shutdown"] {
            let (code, _) = route(method, &json!({}), CLIENT).expect_err("no route");
            assert_eq!(code, "unsupported", "{method}");
        }
        let (code, message) = route("get_token", &json!({}), CLIENT).expect_err("no id");
        assert_eq!(code, "invalid_params");
        assert!(message.contains("`id`"), "{message}");
        let (code, message) = route("distinct", &json!({}), CLIENT).expect_err("no key");
        assert_eq!(code, "invalid_params");
        assert!(message.contains("`key`"), "{message}");
        let (code, message) = route("press", &json!({"value": 3}), CLIENT).expect_err("no control");
        assert_eq!(code, "invalid_params");
        assert!(message.contains("`control`"), "{message}");
    }

    #[test]
    fn an_inner_net_is_named_where_the_server_takes_it() {
        // A path is a list of steps, whose names may hold any character.
        let path = json!([{"place": "Depot/North", "token": "17", "net": "#cabin"}]);
        // On the reads, as query parameters: the nested id as it is, the
        // path as the JSON text of its list, each percent-encoded.
        let call = route_of("get_state", &json!({"nested_id": "c-17", "token_limit": 0}));
        assert_eq!(
            call.path,
            format!("/execution/state?token_limit=0&nested_id=c-17&client={CLIENT}")
        );
        assert_eq!(call.net, Addressed::Inner(Some("c-17".into())));
        let call = route_of("get_state", &json!({"path": path}));
        assert_eq!(
            call.path,
            format!(
                "/execution/state?path={}&client={CLIENT}",
                segment(&path.to_string())
            )
        );
        assert!(
            call.path.contains("%2F") && call.path.contains("%23") && !call.path.contains('#'),
            "{}",
            call.path
        );
        assert_eq!(call.net, Addressed::Inner(None), "known by path alone");
        // The empty path is the loaded net, passed on as given.
        let call = route_of("get_state", &json!({"path": []}));
        assert_eq!(
            call.path,
            format!("/execution/state?path=%5B%5D&client={CLIENT}")
        );
        assert_eq!(call.net, Addressed::Outer);
        let call = route_of(
            "get_place_tokens",
            &json!({"place": "Door", "offset": 0, "limit": 200, "nested_id": "c-17"}),
        );
        assert_eq!(
            call.path,
            format!("/places/Door/tokens?offset=0&limit=200&nested_id=c-17&client={CLIENT}")
        );
        let call = route_of("get_token", &json!({"id": "3", "nested_id": "c-17"}));
        assert_eq!(
            call.path,
            format!("/tokens/3?nested_id=c-17&client={CLIENT}")
        );
        let call = route_of("get_log", &json!({"after": 3, "nested_id": "c-17"}));
        assert_eq!(call.path, "/execution/history?after=3&nested_id=c-17");
        // Both are passed on, for the net process to refuse.
        let call = route_of("get_state", &json!({"path": path, "nested_id": "c-17"}));
        assert!(
            call.path.contains("path=") && call.path.contains("nested_id=c-17"),
            "{}",
            call.path
        );
        // `null` is absent.
        let call = route_of("get_state", &json!({"path": null, "nested_id": null}));
        assert_eq!(call.path, format!("/execution/state?client={CLIENT}"));
        assert_eq!(call.net, Addressed::Outer);

        // In the body of an inject, which then waits on the inner net's
        // events; a path there is its list.
        let call = route_of(
            "inject",
            &json!({"place": "Door", "token": "Zed", "nested_id": "c-17", "path": null}),
        );
        assert_eq!(
            call.body,
            Some(json!({"place": "Door", "token": "Zed", "nested_id": "c-17"}))
        );
        let by_path = route_of(
            "inject",
            &json!({"place": "Door", "token": "Zed", "path": path}),
        );
        assert_eq!(
            by_path.body,
            Some(json!({"place": "Door", "token": "Zed", "path": path}))
        );
        assert_eq!(
            (call.path.as_str(), call.changes_state, call.net),
            ("/inject", true, Addressed::Inner(Some("c-17".into())))
        );

        // Never on a method that acts on the outer net only, whatever names
        // the net, the empty path included.
        for method in OUTER_ONLY {
            for address in [json!({"nested_id": "c-17"}), json!({"path": []})] {
                let mut params = json!({"transition": "Sit"});
                params
                    .as_object_mut()
                    .expect("an object")
                    .extend(address.as_object().expect("an object").clone());
                let (code, message) = route(method, &params, CLIENT).expect_err("outer only");
                assert_eq!(code, "invalid_params", "{method}");
                assert!(message.contains("outer net only"), "{message}");
            }
        }
        let (code, _) =
            route("get_state", &json!({"nested_id": 17}), CLIENT).expect_err("not a string");
        assert_eq!(code, "invalid_params");
        // A path spelt as text, as version 1 did, is not a path.
        let (code, message) = route(
            "get_state",
            &json!({"path": "transit/Depot/#17/cabin"}),
            CLIENT,
        )
        .expect_err("not a list");
        assert_eq!(code, "invalid_params");
        assert!(message.contains("list of steps"), "{message}");
    }

    #[test]
    fn query_distinct_and_set_filter_have_routes_of_their_own() {
        let filter = json!({"clauses": [{"key": "class", "values": ["Bird"]}]});
        let call = route_of(
            "query",
            &json!({"filter": filter, "token_limit": 10, "nested_id": "c-17"}),
        );
        assert_eq!(
            (
                call.post,
                call.path.clone(),
                call.changes_state,
                call.sets_filter
            ),
            (true, format!("/query?client={CLIENT}"), false, false)
        );
        assert_eq!(
            call.body,
            Some(json!({"filter": filter, "token_limit": 10, "nested_id": "c-17"}))
        );
        let call = route_of("query", &json!({"filter": null}));
        assert_eq!(call.body, Some(json!({})), "a null filter is absent");

        let path = json!([{"place": "A", "token": "1", "net": "b"}]);
        let call = route_of(
            "distinct",
            &json!({"key": "class", "places": ["Forest", "Wet Land"], "path": path}),
        );
        assert_eq!(
            (call.post, call.path.clone()),
            (
                false,
                format!(
                    "/distinct?key=class&places=Forest&places=Wet%20Land&path={}",
                    segment(&path.to_string())
                )
            ),
            "places repeated, not projected"
        );

        let call = route_of(
            "set_filter",
            &json!({"filter": filter, "nested_id": "c-17"}),
        );
        assert_eq!(
            (
                call.post,
                call.path.clone(),
                call.changes_state,
                call.sets_filter
            ),
            (true, format!("/filter?client={CLIENT}"), false, true)
        );
        assert_eq!(
            call.body,
            Some(json!({"filter": filter, "nested_id": "c-17"}))
        );
        assert_eq!(call.net, Addressed::Inner(Some("c-17".into())));
        let call = route_of("set_filter", &json!({}));
        assert_eq!(call.body, Some(json!({})), "without a filter, a clear");
        assert_eq!(call.net, Addressed::Outer);
    }

    #[test]
    fn each_transport_mints_a_client_id_of_its_own() {
        let ids: HashSet<String> = (0..64).map(|_| mint_client()).collect();
        assert_eq!(ids.len(), 64);
        for id in &ids {
            let parts: Vec<&str> = id.split('-').collect();
            let lengths: Vec<usize> = parts.iter().map(|part| part.len()).collect();
            assert_eq!(lengths, [8, 4, 4, 4, 12], "{id}");
            assert!(
                id.chars().all(|c| c == '-' || c.is_ascii_hexdigit()),
                "{id}"
            );
            assert!(parts[2].starts_with('4'), "version 4: {id}");
            assert!(
                matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'),
                "{id}"
            );
        }
        let one = HttpTransport::connect("http://127.0.0.1:9", "n", "t");
        let other = HttpTransport::connect("http://127.0.0.1:9", "n", "t");
        assert_ne!(one.client, other.client);
        assert!(format!("{one:?}").contains(&one.client));
        assert!(!format!("{one:?}").contains("Bearer"), "never the token");
    }

    #[test]
    fn the_gate_holds_a_request_until_the_filters_before_it_are_answered() {
        let gate = Arc::new(Gate::default());
        let order = Arc::new(Mutex::new(Vec::new()));
        // A read sent after two filters, and the second filter, start
        // first; the first filter last.
        let spawn = |after: u64, ticket: Option<u64>, name: &'static str| {
            let gate = Arc::clone(&gate);
            let order = Arc::clone(&order);
            thread::spawn(move || {
                let _passing = ticket.map(|ticket| Passing {
                    gate: &gate,
                    ticket,
                });
                gate.wait(after);
                order.lock().expect("not poisoned").push(name);
            })
        };
        let read = spawn(2, None, "read");
        let second = spawn(1, Some(2), "second filter");
        thread::sleep(Duration::from_millis(50));
        assert!(order.lock().expect("not poisoned").is_empty());
        let first = spawn(0, Some(1), "first filter");
        for handle in [first, second, read] {
            handle.join().expect("the thread ends");
        }
        assert_eq!(
            *order.lock().expect("not poisoned"),
            ["first filter", "second filter", "read"]
        );
    }

    #[test]
    fn an_inner_answer_is_held_against_its_own_net_and_moves_no_outer_baseline() {
        let mut transport = HttpTransport::connect("http://127.0.0.1:9", "n", "t");
        // No stream thread: the inbox is fed by hand.
        transport.started = true;
        let answer = |id: &str, version: u64, net: Addressed, changes_state: bool| {
            Incoming::Answer(Answer {
                line: json!({"id": id, "result": {"marking_version": version}}).to_string(),
                version,
                net,
                changes_state,
                waits: false,
                since: Instant::now(),
            })
        };
        let cabin = || Addressed::Inner(Some("c-17".into()));
        {
            let mut inbox = lock(&transport.shared.inbox);
            inbox.stream_version = 30;
            inbox.inner_versions.insert("c-17".into(), 4);
            // A read of the cabin at its own version 4, and an inject into
            // it that its `nested` event has not reached yet.
            inbox.lines.push_back(answer("1", 4, cabin(), false));
            inbox.lines.push_back(answer("2", 5, cabin(), true));
            // An inject into a net known by path alone is not held.
            inbox
                .lines
                .push_back(answer("3", 9, Addressed::Inner(None), true));
        }
        let ids = |lines: Vec<String>| -> Vec<String> {
            lines
                .iter()
                .map(|line| serde_json::from_str::<Value>(line).expect("JSON")["id"].to_string())
                .collect()
        };
        assert_eq!(ids(transport.receive().expect("lines")), ["\"1\"", "\"3\""]);
        assert_eq!(transport.answered_version, 0, "no inner answer moves it");
        assert_eq!(transport.answered_inner.get("c-17"), Some(&4));
        assert_eq!(transport.held.len(), 1);
        // The outer stream moving says nothing of the cabin.
        lock(&transport.shared.inbox).stream_version = 31;
        assert!(transport.receive().expect("lines").is_empty());
        // Its `nested` event does.
        transport.shared.deliver(
            "nested",
            json!({"path": [{"place": "Depot", "token": "1", "net": "cabin"}], "nested_id": "c-17",
                   "event": {"method": "added", "params": {"place": "Door", "id": "9",
                                                           "label": "Zed", "marking_version": 5}},
                   "marking_version": 31, "running": false}),
            Some(31),
        );
        let lines = transport.receive().expect("lines");
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].contains("\"nested\""),
            "the event first: {lines:?}"
        );
        assert_eq!(ids(vec![lines[1].clone()]), ["\"2\""]);
        assert_eq!(transport.answered_inner.get("c-17"), Some(&5));

        // A reload of the loaded net mints the inner nets afresh.
        transport.shared.deliver(
            "reloaded",
            json!({"generation": 2, "reason": "reset"}),
            Some(0),
        );
        transport.receive().expect("lines");
        assert!(transport.answered_inner.is_empty());
        assert!(lock(&transport.shared.inbox).inner_versions.is_empty());
    }

    #[test]
    fn a_status_line_quotes_at_most_three_hundred_characters() {
        assert_eq!(status_line(StatusCode::NOT_FOUND, ""), "404 Not Found");
        let long = "x".repeat(400);
        let line = status_line(StatusCode::BAD_GATEWAY, &long);
        assert!(line.starts_with("502 Bad Gateway: xxx"), "{line}");
        assert!(line.ends_with("x..."), "{line}");
        assert_eq!(line.len(), "502 Bad Gateway: ".len() + 300 + 3);
    }
}
