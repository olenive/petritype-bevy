//! A net already loaded on a petritype-server worker, reached over HTTP and
//! server-sent events (protocol §9, DESIGN §3.4): [`HttpTransport`].
//!
//! Requests become the server's routes under `/api/nets/{net}`, each
//! performed on a thread of its own; notifications arrive on the worker's
//! event stream, `/api/workers/{worker}/events`, read on one more thread.
//! Both write lines in the protocol's shapes into one queue that
//! [`receive`](Transport::receive) drains, so [`RemoteNet`](crate::RemoteNet)
//! reads them as it reads a pipe. Two things a pipe gives and a relay does
//! not are restored here: a request's notifications come before its
//! response (the hold rule, in `receive`), and a stretch of the stream that
//! was lost is said out loud, as a `stream_gap` notification.

use std::collections::VecDeque;
use std::fmt::{self, Write as _};
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use bevy::log::{debug, warn};
use serde_json::{Value, json};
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
/// `POST /execution/step`, and so on), sent with `Authorization: Bearer
/// <token>` on a thread of its own, so a slow `step` does not hold up a
/// `get_token` sent after it. Its answer becomes the response line:
/// `{id, result}` for a 2xx, `{id, error: {code, message}}` otherwise, with
/// the protocol's code from the body's `reason` when it carries one,
/// `http_<status>` when it does not, `unreachable` when the request did not
/// get an answer at all, and `unsupported` for `describe`, `load`,
/// `set_param` and anything else the server has no route for (no request is
/// made for those). Notifications arrive on the event stream of the net's
/// worker, read on one more thread: the net's own events become notification
/// lines, a `subprocess_output` line goes to [`stderr`](Transport::stderr),
/// and everything else on the stream (other nets, the worker's own events,
/// `memory_stats` and `log`) is dropped.
///
/// **Order.** A net process writes a request's notifications before its
/// response (protocol §3), and the mirror and the stepper depend on it
/// (DESIGN §5). Over HTTP the answer can overtake the stream, so the answer
/// to `step`, `start`, `stop`, `reset`, `inject`, `enable` or `disable` is
/// held back when its `marking_version` is above two baselines: the version
/// of the net's latest event on the stream, and the version of the latest
/// answer handed over that carried one (a `get_state` answer among them).
/// It is handed over, after the notification lines, once the stream reaches
/// its version. An answer that changed nothing is not held, even on a quiet
/// stream, since the last answer already said where the net is; and both
/// baselines are the latest, not the highest, so they follow a net whose
/// versions start over after a reload or a worker restart. An answer is
/// held for two seconds at most, so that a stream that has died cannot
/// wedge the controls. Notifications that come later than that are applied
/// when they come; if they never come, the stream's reopen, or the next
/// notification's version, is a gap that fetches the whole state again.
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
/// the reason. A token of scope `read` is enough to watch; the routes that
/// change the net need `operate`, and refuse a `read` token with a 403
/// that comes back as that request's error.
///
/// There is no `describe` or `load` over HTTP: the net is loaded on the
/// server's page, and [`skips_handshake`](Transport::skips_handshake) is
/// true. Nor can a request name an inner net yet, since the server relays
/// no `nested_id`: [`addresses_inner_nets`](Transport::addresses_inner_nets)
/// is false, and a token's badge is shown but no inner view of it is opened
/// (no descent, side panel, window or peek). [`RemoteNet::connect_http`](crate::RemoteNet::connect_http) makes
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
    /// Whether the stream thread has been started.
    started: bool,
    /// State-changing answers not yet handed over, oldest first.
    held: Vec<Answer>,
    /// The `marking_version` of the latest answer handed over that carried
    /// one: the hold rule's second baseline.
    answered_version: u64,
    /// Set once `receive` has failed; every later call repeats it.
    receive_error: Option<TransportError>,
}

impl fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the token.
        f.debug_struct("HttpTransport")
            .field("server", &self.server)
            .field("net_id", &self.net_id)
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
    /// first baseline.
    stream_version: u64,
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

/// An answer whose result carries a `marking_version`, with that version,
/// so that `receive` need not read the line again.
#[derive(Debug)]
struct Answer {
    line: String,
    /// The `marking_version` its result reflects.
    version: u64,
    /// Whether it answers a state-changing request, which the hold rule
    /// applies to.
    changes_state: bool,
    /// Whether it waits for the stream, decided when `receive` first sees
    /// it.
    waits: bool,
    /// When it arrived, for the hold limit.
    since: Instant,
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

impl HttpTransport {
    /// A transport to the net `net_id` on the server at `server` (for
    /// example `https://petritype.example`; a trailing slash is ignored),
    /// with the personal access token `token` (`petri_pat_...`).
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
            started: false,
            held: Vec::new(),
            answered_version: 0,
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
        let call = match route(&method, &request["params"]) {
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
        let agent = self.agent.clone();
        let authorization = self.authorization.clone();
        let shared = Arc::clone(&self.shared);
        let started = thread::Builder::new()
            .name(format!("petritype http {method}"))
            .spawn({
                let id = id.clone();
                move || {
                    let (incoming, refused) = perform(&agent, &url, &authorization, &id, &call);
                    if let Some(reason) = refused {
                        shared.die(reason);
                    }
                    shared.push(incoming);
                }
            });
        if let Err(error) = started {
            let message = format!("could not start a thread for `{method}`: {error}");
            self.shared
                .push(Incoming::Line(error_line(&id, "unreachable", &message)));
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        if let Some(error) = &self.receive_error {
            return Err(error.clone());
        }
        self.start();
        let (incoming, stream, dead) = {
            let mut inbox = lock(&self.shared.inbox);
            let incoming: Vec<Incoming> = inbox.lines.drain(..).collect();
            (incoming, inbox.stream_version, inbox.dead.clone())
        };
        let mut lines = Vec::new();
        for item in incoming {
            match item {
                Incoming::Line(line) => lines.push(line),
                Incoming::Answer(mut answer) if answer.changes_state => {
                    // The hold rule: it waits only when its version is
                    // beyond both what the stream and what the answers so
                    // far have said.
                    answer.waits =
                        answer.version > stream && answer.version > self.answered_version;
                    self.held.push(answer);
                }
                Incoming::Answer(answer) => {
                    self.answered_version = answer.version;
                    lines.push(answer.line);
                }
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
                    || answer.version <= stream
                    || now.duration_since(answer.since) >= HOLD_LIMIT
            });
        self.held = waiting;
        for answer in ready {
            if answer.waits && answer.version > stream && dead.is_none() {
                debug!(
                    "handed over an answer at version {} after {HOLD_LIMIT:?}; the stream is at {stream}",
                    answer.version
                );
            }
            self.answered_version = answer.version;
            lines.push(answer.line);
        }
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

    /// The server relays no `nested_id` yet, so an inner net cannot be
    /// read through it: [`RemoteNet::descend`](crate::RemoteNet::descend),
    /// [`RemoteNet::open_inner`](crate::RemoteNet::open_inner) and
    /// [`RemoteNet::peek`](crate::RemoteNet::peek) say so and do nothing.
    fn addresses_inner_nets(&self) -> bool {
        false
    }

    /// The server has no `set_filter` route, so a projection is refused:
    /// the token filter stays the viewer's own.
    fn sets_filters(&self) -> bool {
        false
    }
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
}

/// The route for `method` with `params`, or the error to answer without a
/// request: `unsupported` for a method the server has no route for,
/// `invalid_params` for a name a path needs and the params lack.
fn route(method: &str, params: &Value) -> Result<Call, (&'static str, String)> {
    let get = |path: String| Call {
        method: method.to_string(),
        post: false,
        path,
        body: None,
        timeout: READ_TIMEOUT,
        changes_state: false,
    };
    let post = |path: &str| Call {
        method: method.to_string(),
        post: true,
        path: path.to_string(),
        body: None,
        timeout: READ_TIMEOUT,
        changes_state: true,
    };
    let name = |key: &str| {
        params.get(key).and_then(Value::as_str).ok_or_else(|| {
            (
                "invalid_params",
                format!("`{method}` needs `{key}`, a string"),
            )
        })
    };
    let number = |key: &str| params.get(key).and_then(Value::as_u64);
    Ok(match method {
        "get_state" => get(with_query(
            "/execution/state",
            &[("token_limit", number("token_limit"))],
        )),
        "get_log" => get(with_query(
            "/execution/history",
            &[("after", number("after")), ("limit", number("limit"))],
        )),
        "get_token" => get(format!("/tokens/{}", segment(name("id")?))),
        // The worker has this route; the control plane does not relay it
        // yet, and answers a plain 404 until it does.
        "get_place_tokens" => get(with_query(
            &format!("/places/{}/tokens", segment(name("place")?)),
            &[("offset", number("offset")), ("limit", number("limit"))],
        )),
        "step" | "stop" => post(&format!("/execution/{method}")),
        "start" | "reset" => Call {
            timeout: SLOW_READ_TIMEOUT,
            ..post(&format!("/execution/{method}"))
        },
        "inject" => Call {
            body: Some(json!({ "place": params.get("place"), "token": params.get("token") })),
            ..post("/inject")
        },
        "enable" | "disable" => post(&format!(
            "/transitions/{}/{method}",
            segment(name("transition")?)
        )),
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
        let line = json!({ "id": id, "result": result }).to_string();
        let incoming = match version {
            Some(version) => Incoming::Answer(Answer {
                line,
                version,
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

/// `path` with the query parameters that are present.
fn with_query(path: &str, query: &[(&str, Option<u64>)]) -> String {
    let mut out = path.to_string();
    let mut separator = '?';
    for (key, value) in query {
        if let Some(value) = value {
            let _ = write!(out, "{separator}{key}={value}");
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
        let url = format!(
            "{}/api/workers/{}/events?after={after}",
            self.server,
            segment(worker)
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
        // The worker is answering: the next reconnect, if any, waits the
        // shortest time.
        self.delay = FIRST_RETRY;
        let kind = envelope
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let payload = envelope.remove("data").unwrap_or(Value::Null);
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
        let seq = envelope.get("seq").and_then(Value::as_u64).unwrap_or(0);
        let last = self.cursor.unwrap_or(0);
        if seq > 0 && seq <= last {
            // The sequence started over: the worker restarted between two
            // of our events.
            self.cursor = Some(seq);
            self.shared.gap("restarted");
        } else {
            self.cursor = Some(last.max(seq));
        }
        let ours = envelope.get("scope").and_then(Value::as_str) == Some("net")
            && envelope.get("net_id").and_then(Value::as_str) == Some(self.net_id.as_str());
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
    use super::*;

    #[test]
    fn a_path_segment_is_percent_encoded_as_the_server_quotes_it() {
        assert_eq!(segment("Dispatch Truck"), "Dispatch%20Truck");
        assert_eq!(segment("7/8"), "7%2F8");
        assert_eq!(segment("a-b.c_d~e9"), "a-b.c_d~e9");
        assert_eq!(segment("é"), "%C3%A9");
    }

    #[test]
    fn each_method_has_its_route_or_an_error() {
        let call = route("get_state", &json!({})).expect("a route");
        assert_eq!((call.post, call.path.as_str()), (false, "/execution/state"));
        let call = route("get_state", &json!({"token_limit": 5})).expect("a route");
        assert_eq!(call.path, "/execution/state?token_limit=5");
        let call = route("get_log", &json!({"limit": 10})).expect("a route");
        assert_eq!(call.path, "/execution/history?limit=10");
        let call = route(
            "get_place_tokens",
            &json!({"place": "Staging Area", "offset": 0, "limit": 200}),
        )
        .expect("a route");
        assert_eq!(
            call.path,
            "/places/Staging%20Area/tokens?offset=0&limit=200"
        );
        let call = route("reset", &json!({})).expect("a route");
        assert_eq!(
            (
                call.post,
                call.path.as_str(),
                call.timeout,
                call.changes_state
            ),
            (true, "/execution/reset", SLOW_READ_TIMEOUT, true)
        );
        let call = route("inject", &json!({"place": "A", "token": {"id": 1}})).expect("a route");
        assert_eq!(call.body, Some(json!({"place": "A", "token": {"id": 1}})));
        let call = route("disable", &json!({"transition": "Sort"})).expect("a route");
        assert_eq!(call.path, "/transitions/Sort/disable");

        for method in ["describe", "load", "set_param", "shutdown"] {
            let (code, _) = route(method, &json!({})).expect_err("no route");
            assert_eq!(code, "unsupported", "{method}");
        }
        let (code, message) = route("get_token", &json!({})).expect_err("no id");
        assert_eq!(code, "invalid_params");
        assert!(message.contains("`id`"), "{message}");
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
