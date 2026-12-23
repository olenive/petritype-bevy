//! The rules of talking to a net on a petritype-server worker (protocol §9,
//! DESIGN §3.4), whatever carries the bytes.
//!
//! A carrier performs: it makes the requests, opens and reads the event
//! stream, waits, and keeps the time. [`HttpTransport`](super::HttpTransport)
//! is one, on `ureq` and threads; `BrowserTransport`, in a browser on its
//! `fetch` and timers, is the other. This module decides: it calls no clock,
//! starts no thread and waits on nothing. The time it needs comes in as a
//! value, the [`Duration`] since a moment the carrier chose, of which only
//! differences are read.
//!
//! - **Requests.** [`Relay::request`] turns a request line into a
//!   [`Request`], the server's route under `/api/nets/{net}` with its method,
//!   body and timeout, or into the error line answered without a request.
//!   [`Request::answer`] turns the status and body text of its answer into a
//!   response line, or, when the answer refused the sign-in, into the
//!   reason the transport ends, with no line; [`Request::unreachable`] is
//!   the line of a request that got no answer at all. A refusal names the
//!   [`SignIn`] the carrier has, a token or a session.
//! - **The filter gate.** On a pipe every request after `set_filter` is read
//!   through the new filter. Over HTTP requests run side by side, so each
//!   takes a [`Turn`] from the [`Gate`] when it is sent and may go only once
//!   every `set_filter` sent before it has been answered. The gate is counts
//!   only: a carrier asks it whether a turn may go, and asks again each time
//!   a filter passes. A carrier that cannot make a request wait on a thread
//!   keeps the waiting ones in a [`Queue`].
//! - **The hold rule.** A net process writes a request's notifications
//!   before its response, and the mirror and the stepper depend on it.
//!   [`Hold::receive`] drains the [`Inbox`] the carrier fills and holds back
//!   a state-changing answer until the stream has brought its version, for
//!   two seconds at most, read from the time it is given.
//! - **The stream.** [`Relay::worker`] reads the net's row for its worker,
//!   [`Relay::events_url`] names the worker's stream, [`EventLines`] reads
//!   its server-sent events a line at a time ([`EventChunks`] from chunks
//!   split anywhere), and [`Stream`] keeps the cursor between connections:
//!   it says which events are the net's, which stretch of the stream was
//!   lost (a `stream_gap` notification), and how long to wait before the
//!   next connection.
//! - **No state read ahead of the stream.** A connection that skips the
//!   replay hears every event after the worker's marker and none before
//!   it, so a state read before the marker could miss what came between.
//!   [`Inbox::ahead`] keeps every `get_state` sent before the stream's
//!   first marker until it comes ([`Inbox::released`] hands them back to
//!   send then); and a gap that a later such connection opens with, a page
//!   shown again among them, is said when its marker comes, not when the
//!   server takes the connection, so that the state it asks for is read
//!   after the marker too. A reconnect that resumes from a cursor is
//!   replayed what it missed and says its gap at once. If the stream cannot
//!   reach the worker first (the row or the stream refused, a connection
//!   that ends or fails before the marker), [`Stream::unreached`] lets the
//!   kept reads go, so that none waits for ever, and makes the next marker
//!   a gap.

use std::collections::{HashMap, VecDeque};
use std::fmt::{self, Write as _};
use std::time::Duration;

use bevy::log::{debug, warn};
use serde_json::{Map, Value, json};

use super::transport::{TransportError, Wake};

/// How long a state-changing request's answer waits for the stream to
/// bring the notifications it reflects before it is handed over anyway.
const HOLD_LIMIT: Duration = Duration::from_secs(2);
/// How long an answer may take: `step` and everything else but the two
/// below. The control plane answers `timeout` (504) once a read, a step, a
/// press or a stop has waited 15 seconds for the net, so this waits longer,
/// to read that answer rather than give up first.
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the answer to `start` or `reset` may take: ten seconds past the
/// control plane's sixty, for the same reason.
const SLOW_READ_TIMEOUT: Duration = Duration::from_secs(70);
/// The cursor a first connection asks with: far ahead of any sequence a
/// worker reaches, so the worker replays nothing and sends one `stream_gap`
/// marker saying where its sequence is (petrivelte's `SKIP_REPLAY_AFTER`).
const SKIP_REPLAY_AFTER: u64 = 1_000_000_000_000;
/// The wait before the first reconnect, and after any connection that
/// carried an event.
const FIRST_RETRY: Duration = Duration::from_secs(1);
/// The longest wait between reconnects.
const LAST_RETRY: Duration = Duration::from_secs(30);
/// How much of an unexpected body an error message quotes.
const QUOTED_CHARS: usize = 300;
/// The largest answer read; the protocol asks a host to accept lines of 16
/// MiB (protocol §3). The desktop carrier enforces it; a browser reads what
/// comes.
#[cfg(feature = "http")]
pub(crate) const BODY_LIMIT: u64 = 16 * 1024 * 1024;
/// The status of a refused sign-in.
const UNAUTHORIZED: u16 = 401;
/// The most events of the stream the inbox holds unread. Past it, or past
/// [`UNREAD_BYTES`], it drops them and says there is a gap, so that the
/// state is fetched afresh. An open page reads its inbox every frame it
/// draws, some hundreds of events at the busiest a worker streams; this
/// many is about a minute of a busy net and some seconds of the busiest,
/// which a page that is shown and still not drawn, behind another window,
/// say, would otherwise keep in memory without end, and read in one frame
/// when it is drawn again. Twenty thousand events take a frame of about a
/// tenth of a second to read, where a hidden page's burst took seconds.
pub(crate) const UNREAD_EVENTS: usize = 20_000;
/// The most bytes of events the inbox holds unread: the protocol's own
/// bound on one line, 16 MiB, so that a few events of great size are
/// bounded as many small ones are.
pub(crate) const UNREAD_BYTES: usize = 16 * 1024 * 1024;
/// The most `subprocess_output` lines the inbox holds unread, the oldest
/// dropped first: as many as [`RemoteNet::log`](crate::RemoteNet::log)
/// keeps.
const UNREAD_STDERR: usize = 1000;
/// Why the stream's next connection is a gap after the carrier closed it on
/// purpose, as a page does while it is hidden.
#[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
const PAUSED: &str = "the page was hidden";
/// Why a connection is a gap when the one before it ended.
const RECONNECTED: &str = "reconnected";
/// Why the stream's next marker is a gap after the state reads went
/// without it ([`Stream::unreached`]).
const UNREACHED: &str = "the state was read before the stream opened";

/// One net on one server, as this connection names it: the server's base
/// URL, the net's id and the client id the connection minted, under which
/// the server keeps its filters.
#[derive(Debug, Clone)]
pub(crate) struct Relay {
    /// The server's base URL, without a trailing slash.
    server: String,
    net_id: String,
    /// Sent on the event stream, on the reads the server projects and on
    /// the filter route.
    client: String,
    /// How the carrier signs in, which a refusal names.
    sign_in: SignIn,
}

/// How a carrier signs in to the server, which the reason a 401 ends the
/// transport with names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignIn {
    /// A personal access token, sent as `Authorization: Bearer`: the
    /// desktop's.
    Token,
    /// A session cookie the browser holds and sends: a page's.
    #[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
    Session,
}

impl Relay {
    /// The net `net_id` on the server at `server` (a trailing slash is
    /// ignored), for the connection whose client id is `client`.
    /// It signs in with a token unless told otherwise
    /// ([`signed_in_by`](Relay::signed_in_by)).
    pub(crate) fn new(server: &str, net_id: &str, client: String) -> Relay {
        Relay {
            server: server.trim_end_matches('/').to_string(),
            net_id: net_id.to_string(),
            client,
            sign_in: SignIn::Token,
        }
    }

    /// The same relay for a carrier that signs in by `sign_in`.
    #[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
    pub(crate) fn signed_in_by(self, sign_in: SignIn) -> Relay {
        Relay { sign_in, ..self }
    }

    pub(crate) fn server(&self) -> &str {
        &self.server
    }

    pub(crate) fn net_id(&self) -> &str {
        &self.net_id
    }

    pub(crate) fn client(&self) -> &str {
        &self.client
    }

    /// The request a request line becomes, or the error line to answer it
    /// with, no request made (see [`route`]).
    pub(crate) fn request(&self, line: &str) -> Result<Request, String> {
        let request: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        let id = request["id"].as_str().unwrap_or_default().to_string();
        let method = request["method"].as_str().unwrap_or_default();
        let call = route(method, &request["params"], &self.client)
            .map_err(|(code, message)| error_line(&id, code, &message))?;
        let url = format!(
            "{}/api/nets/{}{}",
            self.server,
            segment(&self.net_id),
            call.path
        );
        Ok(Request {
            id,
            url,
            call,
            sign_in: self.sign_in,
        })
    }

    /// The net's row, `GET /api/nets/{net}`, which names its worker.
    pub(crate) fn net_row_url(&self) -> String {
        format!("{}/api/nets/{}", self.server, segment(&self.net_id))
    }

    /// The `worker_id` of the net's row from the answer to
    /// [`net_row_url`](Relay::net_row_url), or why there is none, which ends
    /// the transport.
    pub(crate) fn worker(&self, status: u16, body: &str) -> Result<String, String> {
        if status == UNAUTHORIZED {
            return Err(refusal(self.sign_in, status, body));
        }
        if !is_success(status) {
            return Err(format!(
                "could not read net {}: {}",
                self.net_id,
                status_line(status, body)
            ));
        }
        let row: Value = serde_json::from_str(body)
            .map_err(|error| format!("could not read net {}: {error}", self.net_id))?;
        match row.get("worker_id").and_then(Value::as_str) {
            Some(worker) if !worker.is_empty() => Ok(worker.to_string()),
            _ => Err(format!("net {} is not on a worker", self.net_id)),
        }
    }

    /// The worker's event stream from the cursor `after` (see
    /// [`Stream::opening`]). The client id makes the stream this client's:
    /// it opens saying which of its filters stand, and comes through them.
    pub(crate) fn events_url(&self, worker: &str, after: u64) -> String {
        format!(
            "{}/api/workers/{}/events?after={after}&client={}",
            self.server,
            segment(worker),
            segment(&self.client)
        )
    }

    /// The reason a stream the server refused with `status` ends the
    /// transport.
    pub(crate) fn stream_refused(&self, status: u16, body: &str) -> String {
        if status == UNAUTHORIZED {
            refusal(self.sign_in, status, body)
        } else {
            format!(
                "the event stream was refused: {}",
                status_line(status, body)
            )
        }
    }

    /// The stream of this net, before its first connection.
    pub(crate) fn stream(&self) -> Stream {
        Stream {
            net_id: self.net_id.clone(),
            cursor: None,
            skipped: false,
            opened: false,
            gap: None,
            owed: None,
            delay: FIRST_RETRY,
        }
    }
}

// ----- what the carrier hands over --------------------------------------------

/// The `stream_gap` notification for `reason`: part of the stream was lost,
/// and the state is to be fetched afresh.
fn gap_line(reason: &str) -> String {
    json!({ "method": "stream_gap", "params": { "reason": reason } }).to_string()
}

/// What the carrier has written and `receive` has not yet handed over, with
/// what the stream has said of the net's versions. A carrier keeps it where
/// its requests and its stream can both reach it.
#[derive(Debug, Default)]
pub(crate) struct Inbox {
    /// Notifications and answers, in the order they arrived.
    lines: VecDeque<Incoming>,
    /// `subprocess_output` lines, for `stderr`.
    stderr: VecDeque<String>,
    /// The envelope `marking_stamp` of the net's latest event (the latest,
    /// not the highest, so that it follows versions that start over),
    /// moved in the same call as the line it came with: the hold rule's
    /// first baseline. A `nested` event's envelope carries the loaded net's
    /// version, which an inner event does not move.
    stream_stamp: u64,
    /// The same for each inner net, by nested id: the inner version of its
    /// latest `nested` event that carried one.
    inner_stamps: HashMap<String, u64>,
    /// How many times the loaded net has reloaded, each of which mints
    /// every inner net afresh (protocol §12.6).
    reloads: u64,
    /// Why the transport has ended, once it has.
    dead: Option<String>,
    /// How many of the stream's events `lines` holds, and their bytes, for
    /// the bound on what is held unread ([`UNREAD_EVENTS`]).
    unread_events: usize,
    unread_bytes: usize,
    /// What a line arriving calls, once between two reads
    /// ([`Transport::set_wake`](super::Transport::set_wake)).
    wake: Option<Wake>,
    /// Whether the wake has been called for the lines not yet read.
    rung: bool,
    /// Whether the stream has reached the worker: a connection has brought
    /// the worker's marker or an event of its own, or the stream gave up
    /// waiting for one ([`Stream::unreached`]), or the transport has ended.
    /// Until then a state read waits ([`Inbox::ahead`]).
    reached: bool,
    /// The state reads kept until the stream reaches the worker, oldest
    /// first; once it has, those the carrier has not yet taken to send.
    ahead: Vec<Request>,
}

/// One line for `receive`, from a request or the stream.
#[derive(Debug)]
pub(crate) enum Incoming {
    /// An answer without a version, or a line a carrier writes itself:
    /// handed over as it comes.
    Line(String),
    /// A notification from the stream, a gap among them: handed over as it
    /// comes, and dropped with the others unread past the bound
    /// ([`UNREAD_EVENTS`]).
    Event(String),
    /// An answer whose result carries a `marking_stamp`.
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

/// An answer whose result carries a `marking_stamp`, with that version,
/// so that `receive` need not read the line again.
#[derive(Debug)]
pub(crate) struct Answer {
    line: String,
    /// The `marking_stamp` its result reflects.
    version: u64,
    /// The net it is about, whose version that is.
    net: Addressed,
    /// Whether it answers a state-changing request, which the hold rule
    /// applies to.
    changes_state: bool,
    /// Whether it waits for the stream, decided when `receive` first sees
    /// it.
    waits: bool,
    /// When it arrived, as the carrier's time, for the hold limit.
    since: Duration,
}

impl Inbox {
    /// A line for `receive`, after those already there.
    pub(crate) fn push(&mut self, incoming: Incoming) {
        if let Incoming::Event(line) = &incoming {
            self.unread_events += 1;
            self.unread_bytes += line.len();
        }
        self.lines.push_back(incoming);
        if self.unread_events > UNREAD_EVENTS || self.unread_bytes > UNREAD_BYTES {
            self.overflow();
        }
        self.ring();
    }

    /// Keeps `wake`, which the next line to arrive calls.
    pub(crate) fn set_wake(&mut self, wake: Wake) {
        self.wake = Some(wake);
    }

    /// Calls the wake for the first line since the last read.
    fn ring(&mut self) {
        if !self.rung {
            self.rung = true;
            if let Some(wake) = &self.wake {
                wake.wake();
            }
        }
    }

    /// Past the bound on what it holds unread: drops every event of the
    /// stream it holds and says, where the first of them stood, that there
    /// is a gap, so that the state is fetched afresh. Answers to requests
    /// are kept, each waiting for its request's notifications as before.
    fn overflow(&mut self) {
        let dropped = self.unread_events;
        let first = self
            .lines
            .iter()
            .position(|incoming| matches!(incoming, Incoming::Event(_)))
            .unwrap_or(self.lines.len());
        self.lines
            .retain(|incoming| !matches!(incoming, Incoming::Event(_)));
        self.unread_events = 0;
        self.unread_bytes = 0;
        warn!("dropped {dropped} events of the stream unread, past the bound on what is held");
        let line = gap_line(&format!(
            "the viewer fell behind the stream and dropped {dropped} events unread"
        ));
        self.unread_events = 1;
        self.unread_bytes = line.len();
        self.lines.insert(first, Incoming::Event(line));
    }

    /// Every line held, for `receive`: the next to arrive calls the wake
    /// again, and the bound counts afresh.
    fn take_lines(&mut self) -> Vec<Incoming> {
        self.rung = false;
        self.unread_events = 0;
        self.unread_bytes = 0;
        self.lines.drain(..).collect()
    }

    /// One of the net's own events off the stream, with the envelope's
    /// version.
    fn deliver(&mut self, kind: &str, data: Value, version: Option<u64>) {
        if let Some(version) = version {
            self.stream_stamp = version;
        }
        match kind {
            "nested" => {
                let nested_id = data.get("nested_id").and_then(Value::as_str);
                let inner = data["event"]["params"]["marking_stamp"].as_u64();
                if let (Some(nested_id), Some(inner)) = (nested_id, inner) {
                    self.inner_stamps.insert(nested_id.to_string(), inner);
                }
            }
            // Every inner net is minted afresh, its versions from the start.
            "reloaded" => {
                self.inner_stamps.clear();
                self.reloads += 1;
            }
            _ => {}
        }
        match kind {
            "subprocess_output" => match data.get("text").and_then(Value::as_str) {
                Some(text) => {
                    if self.stderr.len() == UNREAD_STDERR {
                        self.stderr.pop_front();
                    }
                    self.stderr.push_back(text.to_string());
                    self.ring();
                }
                None => debug!("skipped a subprocess_output event with no text"),
            },
            // The host's own bookkeeping, nothing a viewer shows.
            "memory_stats" | "log" => {}
            method => {
                let line = json!({ "method": method, "params": data }).to_string();
                self.push(Incoming::Event(line));
            }
        }
    }

    /// Says that part of the stream was lost.
    fn gap(&mut self, reason: &str) {
        debug!("the event stream has a gap: {reason}");
        self.push(Incoming::Event(gap_line(reason)));
    }

    /// Ends the transport, keeping the first reason given. A state read
    /// still kept for the stream is not sent: the end is its answer.
    pub(crate) fn die(&mut self, reason: String) {
        if self.dead.is_none() {
            warn!("the connection to the server ended: {reason}");
            self.dead = Some(reason);
            self.reached = true;
            self.ahead.clear();
            self.ring();
        }
    }

    /// `request`, its turn at the filter gate come: handed back to go now,
    /// or, if it reads a state (`get_state`, of any net) and the stream has
    /// not yet reached the worker, kept until it has, so that no event falls
    /// between the state and the stream. Nothing is kept once the stream has
    /// reached the worker, or given up, or the transport has ended. Only
    /// reads are kept, never a `set_filter`, whose ticket every later
    /// request waits for.
    pub(crate) fn ahead(&mut self, request: Request) -> Option<Request> {
        if request.call.waits_for_stream && !self.reached {
            debug!(
                "`{}` waits for the event stream's marker",
                request.call.method
            );
            self.ahead.push(request);
            None
        } else {
            Some(request)
        }
    }

    /// The stream has reached the worker: every state read kept may go.
    fn reach(&mut self) {
        self.reached = true;
    }

    /// The state reads kept until the stream reached the worker, for the
    /// carrier to send now, once it has: empty before then, and once taken.
    pub(crate) fn released(&mut self) -> Vec<Request> {
        if self.reached {
            std::mem::take(&mut self.ahead)
        } else {
            Vec::new()
        }
    }

    /// Why the transport has ended, once it has.
    pub(crate) fn dead(&self) -> Option<String> {
        self.dead.clone()
    }

    /// The `subprocess_output` lines since the last call.
    pub(crate) fn stderr(&mut self) -> Vec<String> {
        self.stderr.drain(..).collect()
    }

    /// The version the stream has brought `net` to: the envelope version of
    /// the loaded net's latest event, or the inner version of an inner net's
    /// latest `nested` event (none yet is 0); `None` for a net no event can
    /// be matched to.
    fn stream_stamp(&self, net: &Addressed) -> Option<u64> {
        match net {
            Addressed::Outer => Some(self.stream_stamp),
            Addressed::Inner(Some(nested_id)) => {
                Some(self.inner_stamps.get(nested_id).copied().unwrap_or(0))
            }
            Addressed::Inner(None) => None,
        }
    }
}

// ----- the hold rule --------------------------------------------------------------

/// What `receive` keeps between calls: the answers it holds back, the hold
/// rule's second baselines, and the error it repeats once it has failed.
#[derive(Debug, Default)]
pub(crate) struct Hold {
    /// State-changing answers not yet handed over, oldest first.
    held: Vec<Answer>,
    /// The `marking_stamp` of the latest answer about the loaded net
    /// handed over that carried one: the hold rule's second baseline.
    answered_stamp: u64,
    /// The same for each inner net, by nested id.
    answered_inner: HashMap<String, u64>,
    /// How many reloads of the loaded net the stream had brought when
    /// `answered_inner` was last emptied.
    reloads: u64,
    /// Set once `receive` has failed; every later call repeats it.
    error: Option<TransportError>,
}

impl Hold {
    /// How many answers are held back.
    pub(crate) fn held(&self) -> usize {
        self.held.len()
    }

    /// Every line `inbox` holds that may be handed over at `now`, the
    /// carrier's time: notifications and reads as they came, and each
    /// state-changing answer after the notifications read so far, once the
    /// stream has reached its version or it has waited two seconds. Once the
    /// transport has ended and every line before the end has been handed
    /// over, the reason, now and on every later call.
    pub(crate) fn receive(
        &mut self,
        inbox: &mut Inbox,
        now: Duration,
    ) -> Result<Vec<String>, TransportError> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        if inbox.reloads != self.reloads {
            // The inner nets answered before are gone, and their ids may
            // come again for new ones.
            self.reloads = inbox.reloads;
            self.answered_inner.clear();
        }
        let incoming = inbox.take_lines();
        let dead = inbox.dead.clone();
        let mut lines = Vec::new();
        for item in incoming {
            match item {
                Incoming::Line(line) | Incoming::Event(line) => lines.push(line),
                Incoming::Answer(mut answer) if answer.changes_state => {
                    // The hold rule: it waits only when its version is
                    // beyond both what the stream and what the answers so
                    // far have said of its net.
                    answer.waits = inbox
                        .stream_stamp(&answer.net)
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
        // the version and its line move together, in one call on the inbox.
        let (ready, waiting): (Vec<Answer>, Vec<Answer>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|answer| {
                !answer.waits
                    || dead.is_some()
                    || inbox
                        .stream_stamp(&answer.net)
                        .is_none_or(|stream| answer.version <= stream)
                    || now.saturating_sub(answer.since) >= HOLD_LIMIT
            });
        self.held = waiting;
        for answer in ready {
            let stream = inbox.stream_stamp(&answer.net).unwrap_or_default();
            if answer.waits && answer.version > stream && dead.is_none() {
                debug!(
                    "handed over an answer at version {} after {HOLD_LIMIT:?}; the stream is at {stream}",
                    answer.version
                );
            }
            self.hand_over(answer, &mut lines);
        }
        match dead {
            Some(reason) if lines.is_empty() => {
                // Every line that came before the end has been handed over.
                let error = TransportError(reason);
                self.error = Some(error.clone());
                Err(error)
            }
            _ => Ok(lines),
        }
    }

    /// The version of the latest answer about `net` handed over, the hold
    /// rule's second baseline; `None` for a net no event can be matched to.
    fn answered(&self, net: &Addressed) -> Option<u64> {
        match net {
            Addressed::Outer => Some(self.answered_stamp),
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
            Addressed::Outer => self.answered_stamp = answer.version,
            Addressed::Inner(Some(nested_id)) => {
                self.answered_inner.insert(nested_id, answer.version);
            }
            Addressed::Inner(None) => {}
        }
        lines.push(answer.line);
    }
}

// ----- the filter gate -------------------------------------------------------------

/// The order a pipe gives `set_filter`: on a pipe every request after it
/// is read through the new filter. Over HTTP requests run side by side, so
/// each waits until every `set_filter` sent before it has been answered
/// (and a `set_filter` until the ones before it have). The gate only
/// counts; how a request waits is the carrier's.
#[derive(Debug, Default)]
pub(crate) struct Gate {
    /// How many `set_filter` requests have been sent.
    sent: u64,
    /// How many `set_filter` requests have been answered, in the order they
    /// were sent.
    answered: u64,
}

/// A request's place at the gate.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Turn {
    /// How many `set_filter` requests must be answered before it goes.
    after: u64,
    /// For a `set_filter`, its place among them, which it passes once it
    /// has been answered.
    ticket: Option<u64>,
}

impl Turn {
    /// For a `set_filter`, the ticket to [`pass`](Gate::pass) the gate with
    /// once it has been answered, or has ended any other way.
    pub(crate) fn ticket(self) -> Option<u64> {
        self.ticket
    }
}

impl Gate {
    /// The turn of a request about to be sent: after the filters sent
    /// before it, and, if it sets a filter, the next one through itself. It
    /// counts once [`sent`](Gate::sent).
    pub(crate) fn turn(&self, sets_filter: bool) -> Turn {
        Turn {
            after: self.sent,
            ticket: sets_filter.then_some(self.sent + 1),
        }
    }

    /// The request of `turn` is on its way: a filter among them is waited
    /// for by every request after it.
    pub(crate) fn sent(&mut self, turn: Turn) {
        if let Some(ticket) = turn.ticket {
            self.sent = ticket;
        }
    }

    /// Whether the request of `turn` may go: every filter sent before it
    /// has been answered.
    pub(crate) fn may_go(&self, turn: Turn) -> bool {
        self.answered >= turn.after
    }

    /// The filter with `ticket` has been answered, or has ended any other
    /// way: the turns waiting for it may go.
    pub(crate) fn pass(&mut self, ticket: u64) {
        self.answered = self.answered.max(ticket);
    }
}

/// The filter gate for a carrier that cannot make a request wait on a
/// thread of its own: each request takes its turn when it is sent, and one
/// that may not go yet waits here, in the order sent, until the filters
/// before it have passed.
#[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
#[derive(Debug)]
pub(crate) struct Queue<T> {
    gate: Gate,
    /// The requests that may not go yet, oldest first, with their turns.
    waiting: VecDeque<(Turn, T)>,
}

#[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
impl<T> Default for Queue<T> {
    fn default() -> Self {
        Queue {
            gate: Gate::default(),
            waiting: VecDeque::new(),
        }
    }
}

#[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
impl<T> Queue<T> {
    /// `request` is sent now, setting a filter or not: it is handed back
    /// with its turn to go at once if every filter sent before it has
    /// passed, and waits otherwise. A filter among them must
    /// [`pass`](Queue::pass) once it has been answered or has ended any
    /// other way, or every later request waits for ever.
    pub(crate) fn send(&mut self, sets_filter: bool, request: T) -> Option<(Turn, T)> {
        let turn = self.gate.turn(sets_filter);
        self.gate.sent(turn);
        if self.gate.may_go(turn) {
            Some((turn, request))
        } else {
            self.waiting.push_back((turn, request));
            None
        }
    }

    /// The filter with `ticket` has been answered, or has ended any other
    /// way: the requests that may go now, in the order they were sent, with
    /// their turns.
    pub(crate) fn pass(&mut self, ticket: u64) -> Vec<(Turn, T)> {
        self.gate.pass(ticket);
        let mut going = Vec::new();
        let mut still = VecDeque::new();
        for (turn, request) in self.waiting.drain(..) {
            if self.gate.may_go(turn) {
                going.push((turn, request));
            } else {
                still.push_back((turn, request));
            }
        }
        self.waiting = still;
        going
    }
}

// ----- requests --------------------------------------------------------------------

/// A request line as the request to make.
#[derive(Debug)]
pub(crate) struct Request {
    /// The request line's id, which its response line carries.
    pub(crate) id: String,
    /// The route, with its query.
    pub(crate) url: String,
    pub(crate) call: Call,
    /// How the carrier signs in, which a refusal names.
    sign_in: SignIn,
}

/// One protocol method as an HTTP request.
#[derive(Debug)]
pub(crate) struct Call {
    /// The protocol method, for messages.
    pub(crate) method: String,
    pub(crate) post: bool,
    /// After `/api/nets/{net}`, with its query.
    path: String,
    /// The JSON body of a `POST`, if it has one.
    pub(crate) body: Option<Value>,
    /// How long the answer may take.
    pub(crate) timeout: Duration,
    /// Whether the answer waits for the stream (the hold rule).
    changes_state: bool,
    /// The net it names, whose version its answer carries.
    net: Addressed,
    /// Whether it is `set_filter`, which every request sent after it waits
    /// for (the filter gate).
    pub(crate) sets_filter: bool,
    /// Whether it reads a state, which waits for the stream to reach the
    /// worker before it goes ([`Inbox::ahead`]): `get_state`.
    waits_for_stream: bool,
}

impl Request {
    /// Reads the answer, its status and its body as text, received at `now`,
    /// the carrier's time, as a response line; or, for a refused sign-in
    /// (a 401), the reason the transport ends, in the sign-in's own words
    /// and with no response line, so that the connection ends in those
    /// words whichever request the server refused first.
    ///
    /// A refusal is read by its body's `reason`, the protocol's code, and
    /// not by its status: `encapsulated_net` comes with 409, a code the control
    /// plane does not know with 500, and a busy net's `timeout` and
    /// `net_busy` with 504 and 503, each an error line with that code and
    /// the body's `detail` as its message. A refusal whose body carries no
    /// `reason` is `http_<status>`, marked `by_status`: the control plane's
    /// `409` to a step while another step of the net is in progress, which
    /// it gives without asking the net, among them.
    pub(crate) fn answer(
        &self,
        status: u16,
        body: &str,
        now: Duration,
    ) -> Result<Incoming, String> {
        let (id, call) = (self.id.as_str(), &self.call);
        if status == UNAUTHORIZED {
            return Err(refusal(self.sign_in, status, body));
        }
        if is_success(status) {
            let result: Value = match serde_json::from_str(body) {
                Ok(result) => result,
                Err(error) => {
                    let message = format!("the answer to `{}` is not JSON: {error}", call.method);
                    return Ok(Incoming::Line(error_line(id, "internal", &message)));
                }
            };
            let version = result.get("marking_stamp").and_then(Value::as_u64);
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
                    since: now,
                }),
                None => Incoming::Line(line),
            };
            return Ok(incoming);
        }
        let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let line = match (parsed["reason"].as_str(), parsed["detail"].as_str()) {
            // A protocol error, with its `data` where it has one (protocol
            // §9), or one of the control plane's own refusals, which use the
            // same shape.
            (Some(reason), detail) => {
                let status_said = status_line(status, body);
                let message = detail.unwrap_or(&status_said);
                let mut error = json!({ "code": reason, "message": message });
                if let Some(data) = parsed.get("data").filter(|data| !data.is_null()) {
                    error["data"] = data.clone();
                }
                json!({ "id": id, "error": error }).to_string()
            }
            (None, _) => status_error_line(id, status, &status_line(status, body)),
        };
        Ok(Incoming::Line(line))
    }

    /// The response line of a request that got no answer, for `error`.
    pub(crate) fn unreachable(&self, error: &dyn fmt::Display) -> Incoming {
        let message = format!(
            "`{}` got no answer from the server: {error}",
            self.call.method
        );
        Incoming::Line(error_line(&self.id, "unreachable", &message))
    }
}

/// The methods that act on the outer net only (protocol §6.6, §12.3).
const OUTER_ONLY: [&str; 8] = [
    "fire",
    "step",
    "start",
    "stop",
    "reset",
    "switch_on",
    "switch_off",
    "press",
];

/// The route for `method` with `params`, from the connection whose client
/// id is `client`, or the error to answer without a request: `unsupported`
/// for a method the server has no route for, `invalid_params` for a name a
/// path needs and the params lack, a `path` that is not a list or a
/// `nested_id` that is not a string, or an inner net named to a method
/// that acts on the outer net only.
///
/// These are the routes of the server's version 2 build. No name travels as
/// a segment of a route: a place is a query value of `GET /place-tokens`,
/// a transition a field of the body of `POST /enable` and `POST /disable`
/// (the server's names for `switch_on` and `switch_off`),
/// and `distinct` is always `POST /distinct` with a body. Only ids do: the
/// net's, and a token's in `GET /tokens/{id}`.
///
/// A query parameter or body field the params lack, or give as `null`, is
/// left out. In a query a text, a number or a boolean is plain, a port
/// included; in a body every value is its JSON value. An inner net's `path`
/// and `nested_id` go where the server takes them, after the method's own
/// parameters: in a body as they are, the path as its list of steps, and
/// in a query the nested id as it is and the path as the JSON text of its
/// list (protocol §9.1), each percent-encoded; `client` goes on the reads
/// the server projects and on the filter route, last.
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
        waits_for_stream: false,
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
        "get_state" => Call {
            waits_for_stream: true,
            ..get(with_query(
                "/execution/state",
                &query(vec![("token_limit", number("token_limit"))], true),
            ))
        },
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
        // The place is a query value, not a segment of the route; a port
        // of a subnet place is named by its pair, the port beside the
        // subnet place (protocol §12.7).
        "get_place_tokens" => get(with_query(
            "/place-tokens",
            &query(
                vec![
                    ("place", Some(name("place")?.to_string())),
                    ("port", text("port")),
                    ("offset", number("offset")),
                    ("limit", number("limit")),
                ],
                true,
            ),
        )),
        // A read, though a POST: a place in `places` may be a `{place,
        // port}` pair, which a query cannot carry. The server's `GET
        // /distinct` takes plain names only, so the POST is used always.
        "distinct" => {
            name("key")?;
            call(
                true,
                "/distinct".to_string(),
                Some(body(&["key", "places", "path", "nested_id"])),
                false,
            )
        }
        // A read, though a POST: a filter is a JSON object, and the places
        // and the prefix sit beside it.
        "query" => call(
            true,
            with_query("/query", std::slice::from_ref(&client)),
            Some(body(&[
                "filter",
                "places",
                "prefix",
                "token_limit",
                "path",
                "nested_id",
            ])),
            false,
        ),
        // The server keeps the projection for this client; with none of
        // `filter`, `places` and `prefix` it clears it. It changes only
        // what this client is shown.
        "set_filter" => Call {
            sets_filter: true,
            ..call(
                true,
                with_query("/filter", std::slice::from_ref(&client)),
                Some(body(&["filter", "places", "prefix", "path", "nested_id"])),
                false,
            )
        },
        // A launch is answered at launch: `fire` with the transition it
        // names, if any, and either with `wait` when asked.
        "fire" | "step" => {
            let fields = body(&["transition", "wait"]);
            let empty = fields.as_object().is_none_or(Map::is_empty);
            Call {
                body: (!empty).then_some(fields),
                ..post(&format!("/execution/{method}"))
            }
        }
        "stop" => post("/execution/stop"),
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
        // The transition in the body, not in the route.
        "switch_on" | "switch_off" => Call {
            body: Some(json!({ "transition": name("transition")? })),
            ..post(if method == "switch_on" {
                "/enable"
            } else {
                "/disable"
            })
        },
        // A press that fires a transition is answered at its launch, as a
        // `fire` is.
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

/// `{"id", "error": {"code", "message"}}`.
pub(crate) fn error_line(id: &str, code: &str, message: &str) -> String {
    json!({ "id": id, "error": { "code": code, "message": message } }).to_string()
}

/// The response line of a refusal whose body carried no `reason`, named by
/// its `status` alone: `http_<status>`, marked `by_status` so that the
/// connection knows it for the word of the server or of something in front
/// of it, and not of the net, and leaves the busy time as it was (DESIGN
/// §3.4).
fn status_error_line(id: &str, status: u16, message: &str) -> String {
    json!({ "id": id, "error": { "code": format!("http_{status}"), "message": message,
                                  "by_status": true } })
    .to_string()
}

/// Whether a status is a success, 2xx.
fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// `404 Not Found: ` and the start of the body, for a message.
fn status_line(status: u16, body: &str) -> String {
    let line = format!("{status} {}", reason_phrase(status).unwrap_or("error"));
    let body = body.trim();
    if body.is_empty() {
        return line;
    }
    let quoted: String = body.chars().take(QUOTED_CHARS).collect();
    let more = if quoted.len() < body.len() { "..." } else { "" };
    format!("{line}: {quoted}{more}")
}

/// The reason a refused sign-in, a 401, ends the transport: a token the
/// server refused, or a session that has ended.
fn refusal(sign_in: SignIn, status: u16, body: &str) -> String {
    match sign_in {
        SignIn::Token => format!(
            "the server refused the token: {}",
            status_line(status, body)
        ),
        #[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
        SignIn::Session => format!("the session has ended: {}", status_line(status, body)),
    }
}

/// A status's reason phrase, `None` for one without: the `http` crate's
/// list, which `ureq` reads statuses with, so that a message words a status
/// alike whichever carrier read it.
pub(crate) fn reason_phrase(status: u16) -> Option<&'static str> {
    Some(match status {
        100 => "Continue",
        101 => "Switching Protocols",
        102 => "Processing",
        103 => "Early Hints",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        208 => "Already Reported",
        226 => "IM Used",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Payload Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Entity",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        507 => "Insufficient Storage",
        508 => "Loop Detected",
        510 => "Not Extended",
        511 => "Network Authentication Required",
        _ => return None,
    })
}

/// `path` with the query parameters that are present, in order, each value
/// percent-encoded.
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

// ----- the event stream --------------------------------------------------------------

/// What the event stream keeps between connections. The cursor rules are
/// petrivelte's (`openCursor`, `advanceCursor`).
#[derive(Debug)]
pub(crate) struct Stream {
    /// The net whose events are passed on.
    net_id: String,
    /// The last sequence number heard, `None` until something has been.
    cursor: Option<u64>,
    /// Whether the current connection asked to skip the replay, which
    /// makes its `stream_gap` marker expected rather than news of a loss.
    skipped: bool,
    /// Whether a connection has been opened: every later one is a gap.
    opened: bool,
    /// Why the next opening is a gap, when that is more than a reconnect.
    /// Set, it makes the next opening a gap even if none came before.
    gap: Option<String>,
    /// The gap a connection that skips the replay opened with, said when
    /// the worker's marker comes, so that the state it asks for is read
    /// after every event the connection misses.
    owed: Option<String>,
    /// The wait before the next connection.
    delay: Duration,
}

/// Whether to go on reading a connection.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Flow {
    Go,
    Close,
}

/// One server-sent event, once a blank line has ended it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Event {
    /// Its `event` field; `None` is a `message`.
    name: Option<String>,
    /// Its `data` lines, joined by newlines.
    data: String,
}

/// The server-sent events of one connection, read a line at a time.
#[derive(Debug, Default)]
pub(crate) struct EventLines {
    /// The `event` field of the event read so far.
    name: Option<String>,
    /// Its `data`, `None` until a `data` line has come.
    data: Option<String>,
}

impl EventLines {
    /// Reads one line, with or without its line ending, its bytes as they
    /// came: the event it ends, if it is blank and the event has data.
    pub(crate) fn line(&mut self, raw: &[u8]) -> Option<Event> {
        let mut end = raw.len();
        while end > 0 && matches!(raw[end - 1], b'\n' | b'\r') {
            end -= 1;
        }
        let line = String::from_utf8_lossy(&raw[..end]);
        if line.is_empty() {
            // A blank line dispatches the event read so far.
            let name = self.name.take();
            return self.data.take().map(|data| Event { name, data });
        }
        if line.starts_with(':') {
            // A keepalive comment.
            return None;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (&*line, ""),
        };
        match field {
            "event" => self.name = Some(value.to_string()),
            "data" => match &mut self.data {
                Some(data) => {
                    data.push('\n');
                    data.push_str(value);
                }
                None => self.data = Some(value.to_string()),
            },
            // `id` is the envelope's `seq` again, which is read there.
            _ => {}
        }
        None
    }
}

/// The server-sent events of one connection, read from chunks of bytes as
/// they arrive, split anywhere: each whole line goes to [`EventLines`], and
/// the unfinished tail waits for the next chunk.
#[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
#[derive(Debug, Default)]
pub(crate) struct EventChunks {
    lines: EventLines,
    /// The bytes after the last line ending.
    tail: Vec<u8>,
}

#[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
impl EventChunks {
    /// Reads one chunk: the events it ends, oldest first.
    pub(crate) fn chunk(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.tail.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut start = 0;
        while let Some(end) = self.tail[start..].iter().position(|&byte| byte == b'\n') {
            let line = start..start + end + 1;
            start = line.end;
            events.extend(self.lines.line(&self.tail[line]));
        }
        self.tail.drain(..start);
        events
    }
}

impl Stream {
    /// A connection is about to be opened: the cursor it asks with, as
    /// `after=`. The first asks to skip the replay; a later one resumes
    /// from the last event heard.
    pub(crate) fn opening(&mut self) -> u64 {
        self.skipped = self.cursor.is_none();
        self.cursor.unwrap_or(SKIP_REPLAY_AFTER)
    }

    /// The server took the connection (a 2xx): every connection after the
    /// first one taken is a gap, since what was missed while it was closed
    /// is unknown, and so is one after [`paused`](Stream::paused) or
    /// [`unreached`](Stream::unreached). One that resumes from a cursor says
    /// so now: the worker replays what followed the cursor, so a state read
    /// now misses nothing. One that skips the replay says so when the
    /// worker's marker comes: the events before the marker never come, and
    /// a state read before it could miss them.
    pub(crate) fn opened(&mut self, inbox: &mut Inbox) {
        let reason = self
            .gap
            .take()
            .or_else(|| self.owed.take())
            .or_else(|| self.opened.then(|| RECONNECTED.to_string()));
        self.opened = true;
        match reason {
            Some(reason) if self.skipped => self.owed = Some(reason),
            Some(reason) => inbox.gap(&reason),
            None => {}
        }
    }

    /// The worker has said something to this connection, a marker or an
    /// event: the stream has reached it, a gap the opening owes is said,
    /// and the state reads kept for the stream may go.
    fn attached(&mut self, inbox: &mut Inbox) {
        if let Some(reason) = self.owed.take() {
            inbox.gap(&reason);
        }
        inbox.reach();
    }

    /// The stream did not reach the worker: the net's row was refused or
    /// could not be read, or a connection was refused, could not be made,
    /// or ended before the worker said anything to it. Unless the stream has
    /// reached the worker already, the state reads kept for it are handed
    /// back to be sent now without it, so that none waits for ever (a
    /// carrier that ends the transport sends them first, so that a read the
    /// server refuses too names the refusal in its own words); nothing is
    /// kept from now on; and the next connection is a gap, said at its
    /// marker, since a state read may now be ahead of the stream.
    pub(crate) fn unreached(&mut self, inbox: &mut Inbox) -> Vec<Request> {
        if inbox.reached {
            return Vec::new();
        }
        debug!("the event stream has not reached the worker: the state is read without it");
        inbox.reached = true;
        self.gap.get_or_insert_with(|| UNREACHED.to_string());
        std::mem::take(&mut inbox.ahead)
    }

    /// The carrier has closed the stream on purpose, or kept it shut, as a
    /// page does while it is hidden, and will open it again later from now.
    /// The cursor is forgotten, so that the next connection skips the
    /// replay as a first one does, rather than bring the events of the
    /// whole time at once; and it is a gap, said at its marker, whether or
    /// not a connection was taken before, since what came meanwhile was
    /// never read and a state read before it may be old.
    #[cfg(any(test, all(feature = "browser", target_arch = "wasm32")))]
    pub(crate) fn paused(&mut self) {
        self.cursor = None;
        self.gap = Some(PAUSED.to_string());
    }

    /// The wait before the next connection, after one has ended: a second,
    /// doubling up to thirty while no event comes between connections.
    pub(crate) fn next_wait(&mut self) -> Duration {
        let wait = self.delay;
        self.delay = (self.delay * 2).min(LAST_RETRY);
        wait
    }

    /// Handles one event: moves the cursor, says in `inbox` when something
    /// was lost, and passes the net's own events on to it.
    pub(crate) fn dispatch(&mut self, event: &Event, inbox: &mut Inbox) -> Flow {
        let data = event.data.as_str();
        match event.name.as_deref() {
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
                inbox.deliver(&kind, payload, None);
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
                // replay: it only says where the sequence is, and that every
                // event from now on comes.
                self.cursor = current.or(self.cursor);
            } else {
                let restarted = reason == "restarted";
                self.cursor = current.or(if restarted { Some(0) } else { self.cursor });
                inbox.gap(&reason);
            }
            self.attached(inbox);
            return Flow::Go;
        }
        // An event before any marker reaches the stream as one does.
        self.attached(inbox);
        let last = self.cursor.unwrap_or(0);
        if seq > 0 && seq <= last {
            // The sequence started over: the worker restarted between two
            // of our events.
            self.cursor = Some(seq);
            inbox.gap("restarted");
        } else {
            self.cursor = Some(last.max(seq));
        }
        if ours {
            let version = envelope.get("marking_stamp").and_then(Value::as_u64);
            inbox.deliver(&kind, payload, version);
        }
        Flow::Go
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
            format!("/place-tokens?place=Staging%20Area&offset=0&limit=200&client={CLIENT}")
        );
        // A port is plain text in the query, beside its subnet place.
        let call = route_of(
            "get_place_tokens",
            &json!({"place": "Level 1", "port": "Exit/Hall", "offset": 0, "limit": 10}),
        );
        assert_eq!(
            call.path,
            format!(
                "/place-tokens?place=Level%201&port=Exit%2FHall&offset=0&limit=10&client={CLIENT}"
            )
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
        // The transition in the body, whatever its name holds.
        let call = route_of("switch_off", &json!({"transition": "Dispatch/Truck #2"}));
        assert_eq!(
            (call.post, call.path.as_str(), call.changes_state),
            (true, "/disable", true)
        );
        assert_eq!(call.body, Some(json!({"transition": "Dispatch/Truck #2"})));
        let call = route_of("switch_on", &json!({"transition": "Sort"}));
        assert_eq!(
            (call.path.as_str(), call.body),
            ("/enable", Some(json!({"transition": "Sort"})))
        );
        let (code, message) = route("switch_on", &json!({}), CLIENT).expect_err("no transition");
        assert_eq!(code, "invalid_params");
        assert!(message.contains("`transition`"), "{message}");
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
            format!("/place-tokens?place=Door&offset=0&limit=200&nested_id=c-17&client={CLIENT}")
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
        let filter = json!({"function": "equal", "key": "class", "value": "Bird"});
        let call = route_of(
            "query",
            &json!({"filter": filter, "places": ["Forest"], "prefix": "Fo", "token_limit": 10,
                    "nested_id": "c-17"}),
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
            Some(
                json!({"filter": filter, "places": ["Forest"], "prefix": "Fo", "token_limit": 10,
                        "nested_id": "c-17"})
            ),
            "the places and the prefix beside the filter"
        );
        let call = route_of("query", &json!({"filter": null}));
        assert_eq!(call.body, Some(json!({})), "a null filter is absent");

        // Always the POST, with the places as they are, a port among them
        // as its pair; not projected.
        let path = json!([{"place": "A", "token": "1", "net": "b"}]);
        let places = json!(["Forest", {"place": "Level 1", "port": "Lobby"}]);
        let call = route_of(
            "distinct",
            &json!({"key": "class", "places": places, "path": path, "nested_id": null}),
        );
        assert_eq!(
            (
                call.post,
                call.path.as_str(),
                call.changes_state,
                call.sets_filter
            ),
            (true, "/distinct", false, false)
        );
        assert_eq!(
            call.body,
            Some(json!({"key": "class", "places": places, "path": path}))
        );
        assert_eq!(call.net, Addressed::Inner(None));
        let call = route_of("distinct", &json!({"key": "class", "nested_id": "c-17"}));
        assert_eq!(
            call.body,
            Some(json!({"key": "class", "nested_id": "c-17"}))
        );

        let call = route_of(
            "set_filter",
            &json!({"filter": filter, "places": ["Forest"], "prefix": "Fo", "nested_id": "c-17"}),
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
            Some(
                json!({"filter": filter, "places": ["Forest"], "prefix": "Fo",
                        "nested_id": "c-17"})
            )
        );
        assert_eq!(call.net, Addressed::Inner(Some("c-17".into())));
        let call = route_of("set_filter", &json!({}));
        assert_eq!(call.body, Some(json!({})), "without a filter, a clear");
        assert_eq!(call.net, Addressed::Outer);
    }

    fn ids(lines: &[String]) -> Vec<String> {
        lines
            .iter()
            .map(|line| serde_json::from_str::<Value>(line).expect("JSON")["id"].to_string())
            .collect()
    }

    fn answer(
        id: &str,
        version: u64,
        net: Addressed,
        changes_state: bool,
        since: Duration,
    ) -> Incoming {
        Incoming::Answer(Answer {
            line: json!({"id": id, "result": {"marking_stamp": version}}).to_string(),
            version,
            net,
            changes_state,
            waits: false,
            since,
        })
    }

    /// An event of the loaded net at `version`, as the stream delivers it.
    fn event(inbox: &mut Inbox, version: u64, padding: usize) {
        inbox.deliver(
            "fired",
            json!({"transition": "Sort", "marking_stamp": version, "pad": "x".repeat(padding)}),
            Some(version),
        );
    }

    #[test]
    fn past_the_bound_the_unread_events_are_dropped_for_one_gap_and_the_answers_kept() {
        let mut inbox = Inbox::default();
        let mut hold = Hold::default();
        let now = Duration::ZERO;
        event(&mut inbox, 1, 0);
        inbox.push(answer("1", 1, Addressed::Outer, false, now));
        for version in 2..=UNREAD_EVENTS as u64 + 1 {
            event(&mut inbox, version, 0);
        }
        inbox.push(answer("2", 9, Addressed::Inner(None), false, now));
        // One more past the bound drops all of them, in one go.
        let lines = hold.receive(&mut inbox, now).expect("lines");
        let methods: Vec<String> = lines
            .iter()
            .map(|line| serde_json::from_str::<Value>(line).expect("JSON"))
            .map(|line| {
                line["method"]
                    .as_str()
                    .map_or_else(|| format!("answer {}", line["id"]), str::to_string)
            })
            .collect();
        assert_eq!(
            methods,
            ["stream_gap", "answer \"1\"", "answer \"2\""],
            "one gap where the first event stood, and both answers"
        );
        assert!(
            lines[0].contains(&format!("dropped {} events unread", UNREAD_EVENTS + 1)),
            "{}",
            lines[0]
        );
        // The stream's version still moved with every event, for the hold
        // rule.
        assert_eq!(inbox.stream_stamp, UNREAD_EVENTS as u64 + 1);
        // A read starts the count again: as many again are kept.
        for version in 0..UNREAD_EVENTS as u64 {
            event(&mut inbox, version, 0);
        }
        assert_eq!(
            hold.receive(&mut inbox, now).expect("lines").len(),
            UNREAD_EVENTS
        );
    }

    #[test]
    fn past_the_bound_in_bytes_a_few_large_events_are_dropped_too() {
        let mut inbox = Inbox::default();
        let mut hold = Hold::default();
        // Four events of five megabytes: the fourth passes sixteen MiB.
        for version in 1..=4 {
            event(&mut inbox, version, 5_000_000);
        }
        let lines = hold.receive(&mut inbox, Duration::ZERO).expect("lines");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("stream_gap"), "{}", lines[0]);
    }

    #[test]
    fn a_line_arriving_wakes_once_until_the_lines_are_read_and_an_end_wakes() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let woken = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&woken);
        let mut inbox = Inbox::default();
        let mut hold = Hold::default();
        inbox.set_wake(Wake::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));
        event(&mut inbox, 1, 0);
        inbox.push(answer("1", 1, Addressed::Outer, false, Duration::ZERO));
        event(&mut inbox, 2, 0);
        assert_eq!(woken.load(Ordering::SeqCst), 1);
        hold.receive(&mut inbox, Duration::ZERO).expect("lines");
        event(&mut inbox, 3, 0);
        assert_eq!(woken.load(Ordering::SeqCst), 2);
        hold.receive(&mut inbox, Duration::ZERO).expect("lines");
        inbox.die("the session has ended".into());
        assert_eq!(woken.load(Ordering::SeqCst), 3, "the end is news too");
    }

    #[test]
    fn an_inner_answer_is_held_against_its_own_net_and_moves_no_outer_baseline() {
        // No carrier: the inbox is fed by hand.
        let mut inbox = Inbox::default();
        let mut hold = Hold::default();
        let now = Duration::ZERO;
        let cabin = || Addressed::Inner(Some("c-17".into()));
        inbox.stream_stamp = 30;
        inbox.inner_stamps.insert("c-17".into(), 4);
        // A read of the cabin at its own version 4, and an inject into
        // it that its `nested` event has not reached yet.
        inbox.push(answer("1", 4, cabin(), false, now));
        inbox.push(answer("2", 5, cabin(), true, now));
        // An inject into a net known by path alone is not held.
        inbox.push(answer("3", 9, Addressed::Inner(None), true, now));
        let lines = hold.receive(&mut inbox, now).expect("lines");
        assert_eq!(ids(&lines), ["\"1\"", "\"3\""]);
        assert_eq!(hold.answered_stamp, 0, "no inner answer moves it");
        assert_eq!(hold.answered_inner.get("c-17"), Some(&4));
        assert_eq!(hold.held(), 1);
        // The outer stream moving says nothing of the cabin.
        inbox.stream_stamp = 31;
        assert!(hold.receive(&mut inbox, now).expect("lines").is_empty());
        // Its `nested` event does.
        inbox.deliver(
            "nested",
            json!({"path": [{"place": "Depot", "token": "1", "net": "cabin"}], "nested_id": "c-17",
                   "event": {"method": "added", "params": {"place": "Door", "id": "9",
                                                           "label": "Zed", "marking_stamp": 5}},
                   "marking_stamp": 31, "running": false, "running_stamp": 0}),
            Some(31),
        );
        let lines = hold.receive(&mut inbox, now).expect("lines");
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].contains("\"nested\""),
            "the event first: {lines:?}"
        );
        assert_eq!(ids(&lines[1..]), ["\"2\""]);
        assert_eq!(hold.answered_inner.get("c-17"), Some(&5));

        // A reload of the loaded net mints the inner nets afresh.
        inbox.deliver(
            "reloaded",
            json!({"generation": 2, "reason": "reset"}),
            Some(0),
        );
        hold.receive(&mut inbox, now).expect("lines");
        assert!(hold.answered_inner.is_empty());
        assert!(inbox.inner_stamps.is_empty());
    }

    #[test]
    fn a_held_answer_goes_after_two_seconds_of_the_time_it_is_given() {
        let mut inbox = Inbox::default();
        let mut hold = Hold::default();
        let arrived = Duration::from_secs(100);
        inbox.push(answer("1", 7, Addressed::Outer, true, arrived));
        let at = |seconds: f64| Duration::from_secs_f64(100.0 + seconds);
        assert!(hold.receive(&mut inbox, at(0.0)).expect("lines").is_empty());
        assert!(hold.receive(&mut inbox, at(1.9)).expect("lines").is_empty());
        assert_eq!(
            ids(&hold.receive(&mut inbox, at(2.0)).expect("lines")),
            ["\"1\""]
        );
        // A time from before the answer came, as a carrier whose clock
        // was read before the answer was queued gives, holds it still.
        inbox.push(answer("2", 8, Addressed::Outer, true, arrived));
        assert!(
            hold.receive(&mut inbox, at(-1.0))
                .expect("lines")
                .is_empty()
        );
        // The end hands it over at once, and is said once nothing is left.
        inbox.die("gone".into());
        assert_eq!(
            ids(&hold.receive(&mut inbox, at(-1.0)).expect("lines")),
            ["\"2\""]
        );
        let error = hold.receive(&mut inbox, at(0.0)).expect_err("ended");
        assert_eq!(error.0, "gone");
        assert!(hold.receive(&mut inbox, at(0.0)).is_err(), "and again");
    }

    #[test]
    fn the_gate_counts_which_turns_may_go() {
        let mut gate = Gate::default();
        let read = gate.turn(false);
        gate.sent(read);
        assert!(gate.may_go(read), "no filter before it");
        let first = gate.turn(true);
        let unsent = gate.turn(true);
        assert_eq!(
            (first.ticket(), unsent.ticket()),
            (Some(1), Some(1)),
            "counted once sent"
        );
        gate.sent(first);
        let second = gate.turn(true);
        gate.sent(second);
        let after = gate.turn(false);
        gate.sent(after);
        assert_eq!(second.ticket(), Some(2));
        assert!(gate.may_go(first) && !gate.may_go(second) && !gate.may_go(after));
        gate.pass(1);
        assert!(gate.may_go(second) && !gate.may_go(after));
        gate.pass(2);
        assert!(gate.may_go(after));
    }

    /// The lines of one connection, read as a carrier reads them.
    fn read(stream: &mut Stream, inbox: &mut Inbox, body: &str) -> Flow {
        let mut events = EventLines::default();
        for line in body.split_inclusive('\n') {
            if let Some(event) = events.line(line.as_bytes())
                && stream.dispatch(&event, inbox) == Flow::Close
            {
                return Flow::Close;
            }
        }
        Flow::Go
    }

    fn methods(inbox: &mut Inbox) -> Vec<String> {
        let lines = Hold::default()
            .receive(inbox, Duration::ZERO)
            .expect("lines");
        lines
            .iter()
            .map(|line| {
                let line: Value = serde_json::from_str(line).expect("JSON");
                match line["params"]["reason"].as_str() {
                    Some(reason) => {
                        format!("{} {reason}", line["method"].as_str().expect("a method"))
                    }
                    None => line["method"].as_str().expect("a method").to_string(),
                }
            })
            .collect()
    }

    #[test]
    fn the_stream_skips_the_replay_first_then_resumes_and_says_each_gap() {
        let relay = Relay::new("http://server/", "n-1", CLIENT.into());
        assert_eq!(
            relay.events_url("w 1", 5),
            format!("http://server/api/workers/w%201/events?after=5&client={CLIENT}")
        );
        let mut stream = relay.stream();
        let mut inbox = Inbox::default();
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        stream.opened(&mut inbox);
        let first = concat!(
            ": keepalive\n",
            "data: {\"seq\": 0, \"kind\": \"stream_gap\", \"data\": {\"reason\": \"skipped\", \"current_seq\": 40}}\n",
            "\n",
            "id: 41\r\n",
            "data: {\"seq\": 41, \"scope\": \"net\", \"net_id\": \"n-1\", \"kind\": \"fired\",\r\n",
            "data:  \"data\": {}, \"marking_stamp\": 3}\r\n",
            "\r\n",
            "data: {\"seq\": 42, \"scope\": \"net\", \"net_id\": \"n-2\", \"kind\": \"fired\", \"data\": {}}\n",
            "\n",
            "event: worker_unavailable\n",
            "data: {\"reason\": \"ConnectError\"}\n",
            "\n",
            "data: {\"seq\": 43, \"scope\": \"net\", \"net_id\": \"n-1\", \"kind\": \"fired\", \"data\": {}}\n",
            "\n",
        );
        assert_eq!(read(&mut stream, &mut inbox, first), Flow::Close);
        // The marker is expected, another net's event is dropped, and the
        // closing stops the reading.
        assert_eq!(methods(&mut inbox), ["fired"]);
        assert_eq!(inbox.stream_stamp, 3);
        assert_eq!(stream.next_wait(), FIRST_RETRY);
        assert_eq!(stream.next_wait(), FIRST_RETRY * 2);

        // The reopen resumes from the cursor and is a gap that names why.
        assert_eq!(stream.opening(), 42);
        stream.opened(&mut inbox);
        let second = concat!(
            "data: {\"seq\": 44, \"scope\": \"net\", \"net_id\": \"n-1\", \"kind\": \"fired\", \"data\": {}}\n",
            "\n",
            "data: {\"seq\": 2, \"scope\": \"net\", \"net_id\": \"n-1\", \"kind\": \"fired\", \"data\": {}}\n",
            "\n",
        );
        assert_eq!(read(&mut stream, &mut inbox, second), Flow::Go);
        assert_eq!(
            methods(&mut inbox),
            [
                "stream_gap worker unavailable: ConnectError",
                "fired",
                "stream_gap restarted",
                "fired"
            ]
        );
        assert_eq!(stream.next_wait(), FIRST_RETRY, "an event came");
        assert_eq!(stream.opening(), 2);
        stream.opened(&mut inbox);
        assert_eq!(methods(&mut inbox), ["stream_gap reconnected"]);
    }

    #[test]
    fn a_status_line_quotes_at_most_three_hundred_characters() {
        assert_eq!(status_line(404, ""), "404 Not Found");
        let long = "x".repeat(400);
        let line = status_line(502, &long);
        assert!(line.starts_with("502 Bad Gateway: xxx"), "{line}");
        assert!(line.ends_with("x..."), "{line}");
        assert_eq!(line.len(), "502 Bad Gateway: ".len() + 300 + 3);
    }

    #[test]
    fn a_refused_sign_in_names_the_token_or_the_session() {
        let token = Relay::new("http://server", "n-1", CLIENT.into());
        let session = token.clone().signed_in_by(SignIn::Session);
        let body = r#"{"detail": "Not authenticated"}"#;
        // The desktop's words are as they were.
        let refusal = token.worker(401, body).expect_err("refused");
        assert_eq!(
            refusal,
            format!("the server refused the token: 401 Unauthorized: {body}")
        );
        assert_eq!(token.stream_refused(401, body), refusal);
        // A page's session has ended, on the net's row, on the stream and
        // on any request.
        let refusal = session.worker(401, body).expect_err("refused");
        assert_eq!(
            refusal,
            format!("the session has ended: 401 Unauthorized: {body}")
        );
        assert_eq!(session.stream_refused(401, body), refusal);
        // A request refused is no response line, only the end, in the same
        // words, so that whichever refusal comes first ends the connection
        // the same way.
        let request = session
            .request(r#"{"id": "7", "method": "get_state"}"#)
            .expect("a request");
        let ended = request
            .answer(401, body, Duration::ZERO)
            .expect_err("the end");
        assert_eq!(ended, refusal);
        let ended = token
            .request(r#"{"id": "8", "method": "step"}"#)
            .expect("a request")
            .answer(401, body, Duration::ZERO)
            .expect_err("the end");
        assert_eq!(ended, token.worker(401, body).expect_err("refused"));
        // The stream's other refusals give their own status, whatever the
        // sign-in.
        for relay in [&token, &session] {
            assert_eq!(
                relay.stream_refused(429, "too many streams"),
                "the event stream was refused: 429 Too Many Requests: too many streams"
            );
            assert_eq!(
                relay.stream_refused(404, ""),
                "the event stream was refused: 404 Not Found"
            );
        }
        // A 403 on a route is only that request's error.
        let answered = session
            .request(r#"{"id": "9", "method": "step"}"#)
            .expect("a request")
            .answer(403, "", Duration::ZERO);
        assert!(
            matches!(&answered, Ok(Incoming::Line(line)) if line.contains("\"http_403\"")),
            "{answered:?}"
        );
    }

    /// The error a request line of `method` is answered with, for `status`
    /// and `body`.
    fn error_of(method: &str, status: u16, body: &Value) -> Value {
        let relay = Relay::new("http://server", "n-1", CLIENT.into());
        let line = json!({"id": "1", "method": method, "params": {"place": "Ledger", "token": 1}});
        let answered = relay.request(&line.to_string()).expect("a request").answer(
            status,
            &body.to_string(),
            Duration::ZERO,
        );
        match answered {
            Ok(Incoming::Line(line)) => {
                serde_json::from_str::<Value>(&line).expect("JSON")["error"].clone()
            }
            other => panic!("not an error line: {other:?}"),
        }
    }

    #[test]
    fn a_refusal_is_read_by_its_reason_whatever_its_status() {
        // An encapsulated net's refusal comes with 409 and keeps its code.
        let detail = "Ledger is not a port of the net posts/#2: write at a port";
        assert_eq!(
            error_of(
                "inject",
                409,
                &json!({"detail": detail, "reason": "encapsulated_net"})
            ),
            json!({"code": "encapsulated_net", "message": detail})
        );
        // A code the control plane does not know comes with 500, kept.
        assert_eq!(
            error_of(
                "get_state",
                500,
                &json!({"detail": "a new kind of trouble", "reason": "brand_new"})
            ),
            json!({"code": "brand_new", "message": "a new kind of trouble"})
        );
        // A busy net: the worker took it and the net did not answer in
        // time, or it was not sent at all.
        let waited = "The net did not answer within 15 s; the step goes on on the worker.";
        assert_eq!(
            error_of("step", 504, &json!({"detail": waited, "reason": "timeout"})),
            json!({"code": "timeout", "message": waited})
        );
        let queued = "Sixteen requests already wait behind the running transition function; ask \
                      again later.";
        assert_eq!(
            error_of(
                "get_state",
                503,
                &json!({"detail": queued, "reason": "net_busy"})
            ),
            json!({"code": "net_busy", "message": queued})
        );
        assert_eq!(
            error_of(
                "get_state",
                502,
                &json!({"detail": "could not reach the worker", "reason": "worker_unreachable"})
            )["code"],
            "worker_unreachable"
        );
        // A status with no reason, from something in front of the server,
        // is only its status.
        assert_eq!(
            error_of("get_state", 504, &json!({"detail": "Gateway Timeout"}))["code"],
            "http_504"
        );
    }

    /// An error's `data` comes through the relay as the net wrote it
    /// (protocol §9), and an answer without one has none.
    #[test]
    fn an_errors_data_is_kept() {
        let data = json!({"key": "crates", "place": "Bays", "token": "3"});
        let mut body = json!({"detail": "no crates to count", "reason": "key_failed",
                              "data": data});
        assert_eq!(
            error_of("step", 409, &body),
            json!({"code": "key_failed", "message": "no crates to count", "data": data})
        );
        body["data"] = Value::Null;
        assert_eq!(
            error_of("step", 409, &body),
            json!({"code": "key_failed", "message": "no crates to count"})
        );
    }

    #[test]
    fn a_refusal_whose_body_carries_no_reason_is_marked_as_named_by_its_status_alone() {
        // The control plane's refusal of a step while another step of the
        // net is in progress: its words alone, no reason.
        let body = json!({"detail": "A step is already in progress for this net"});
        let error = error_of("step", 409, &body);
        assert_eq!(
            error,
            json!({"code": "http_409", "message": format!("409 Conflict: {body}"), "by_status": true})
        );
        // The connection reads the mark.
        let line = json!({"id": "1", "error": error}).to_string();
        match super::super::wire::parse_line(&line) {
            Some(super::super::wire::Line::Response {
                outcome: Err(error),
                ..
            }) => assert!(error.by_status, "{error}"),
            other => panic!("not a refusal: {other:?}"),
        }
        // A refusal with a reason, the net's or the control plane's, is
        // not marked, and nor is a request that got no answer.
        for (status, reason) in [
            (404, "unknown_control"),
            (409, "encapsulated_net"),
            (502, "worker_unreachable"),
            (504, "timeout"),
        ] {
            let error = error_of(
                "step",
                status,
                &json!({"detail": "words", "reason": reason}),
            );
            assert_eq!(error.get("by_status"), None, "{error}");
        }
        let relay = Relay::new("http://server", "n-1", CLIENT.into());
        let unanswered = relay
            .request(r#"{"id": "2", "method": "step"}"#)
            .expect("a request")
            .unreachable(&"connection refused");
        match unanswered {
            Incoming::Line(line) => assert!(!line.contains("by_status"), "{line}"),
            other => panic!("not a line: {other:?}"),
        }
    }

    #[test]
    fn the_queue_lets_each_request_go_once_the_filters_before_it_have_passed() {
        let mut queue = Queue::default();
        let (turn, read) = queue
            .send(false, "first read")
            .expect("no filter before it");
        assert_eq!((turn.ticket(), read), (None, "first read"));
        let (first, filter) = queue
            .send(true, "first filter")
            .expect("no filter before it");
        assert_eq!((first.ticket(), filter), (Some(1), "first filter"));
        assert!(
            queue.send(true, "second filter").is_none(),
            "waits for the first"
        );
        assert!(queue.send(false, "second read").is_none(), "waits for both");
        assert!(queue.send(true, "third filter").is_none());
        assert!(queue.send(false, "third read").is_none());
        // The first filter passes, answered or failed: the second goes, and
        // nothing after it.
        let going = queue.pass(1);
        let names: Vec<_> = going
            .iter()
            .map(|(turn, name)| (turn.ticket(), *name))
            .collect();
        assert_eq!(names, [(Some(2), "second filter")]);
        // The second passes: the read sent after it and the third filter go,
        // in the order sent; the last read waits for the third.
        let going = queue.pass(2);
        let names: Vec<_> = going
            .iter()
            .map(|(turn, name)| (turn.ticket(), *name))
            .collect();
        assert_eq!(names, [(None, "second read"), (Some(3), "third filter")]);
        // Passing a ticket again, or an older one, lets nothing more go.
        assert!(queue.pass(2).is_empty());
        assert!(queue.pass(1).is_empty());
        let going = queue.pass(3);
        assert_eq!(going.len(), 1);
        assert_eq!(going[0].1, "third read");
        assert!(queue.waiting.is_empty());
        // Every filter answered: a request goes at once.
        assert!(queue.send(false, "fourth read").is_some());
    }

    #[test]
    fn chunks_split_anywhere_read_as_whole_lines_do() {
        let body = concat!(
            ": keepalive\n",
            "id: 41\r\n",
            "data: {\"seq\": 41, \"scope\": \"net\", \"net_id\": \"n-1\", \"kind\": \"fired\",\r\n",
            "data:  \"data\": {\"label\": \"é\"}}\r\n",
            "\r\n",
            "event: worker_unavailable\n",
            "data: {\"reason\": \"ConnectError\"}\n",
            "\n",
            "data: unfinished",
        );
        let mut whole = EventLines::default();
        let expected: Vec<Event> = body
            .split_inclusive('\n')
            .filter_map(|line| whole.line(line.as_bytes()))
            .collect();
        assert_eq!(expected.len(), 2);
        let bytes = body.as_bytes();
        // Two chunks, split at every byte, the two of the `é` between them
        // too.
        for split in 0..=bytes.len() {
            let mut chunks = EventChunks::default();
            let mut events = chunks.chunk(&bytes[..split]);
            events.extend(chunks.chunk(&bytes[split..]));
            assert_eq!(events, expected, "split at {split}");
            assert_eq!(chunks.tail, b"data: unfinished", "the tail waits");
        }
        // A byte at a time.
        let mut chunks = EventChunks::default();
        let events: Vec<Event> = bytes
            .iter()
            .flat_map(|byte| chunks.chunk(std::slice::from_ref(byte)))
            .collect();
        assert_eq!(events, expected);
        // The tail ends an event once its line ending comes.
        let events = chunks.chunk(b"\n\n");
        assert_eq!(
            events,
            [Event {
                name: None,
                data: "unfinished".into()
            }]
        );
        assert!(chunks.tail.is_empty());
    }

    /// The worker's marker to a connection that skipped the replay, its
    /// sequence at `current`.
    fn marker(current: u64) -> String {
        format!(
            "data: {{\"seq\": 0, \"kind\": \"stream_gap\", \"data\": {{\"reason\": \"restarted\", \"current_seq\": {current}}}}}\n\n"
        )
    }

    /// An event of the net `n-1` numbered `seq`.
    fn fired(seq: u64) -> String {
        format!(
            "data: {{\"seq\": {seq}, \"scope\": \"net\", \"net_id\": \"n-1\", \"kind\": \"fired\", \"data\": {{}}}}\n\n"
        )
    }

    #[test]
    fn a_paused_stream_opens_from_now_and_says_a_gap_at_its_marker() {
        let relay = Relay::new("http://server", "n-1", CLIENT.into());
        let mut stream = relay.stream();
        let mut inbox = Inbox::default();
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        stream.opened(&mut inbox);
        let events = format!("{}{}", marker(40), fired(41));
        assert_eq!(read(&mut stream, &mut inbox, &events), Flow::Go);
        assert_eq!(methods(&mut inbox), ["fired"]);
        // Hidden: the cursor is forgotten, so the next connection skips the
        // replay as the first did, and it is a gap of its own name.
        stream.paused();
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        // A connection that is not taken says nothing; the gap waits.
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        stream.opened(&mut inbox);
        // Taken, it says nothing yet: what comes before the worker's marker
        // never comes, and a state read now could miss it.
        assert!(methods(&mut inbox).is_empty());
        // The marker says where the sequence is now, and the gap is said
        // with it, so that the state is read after it.
        assert_eq!(read(&mut stream, &mut inbox, &marker(90)), Flow::Go);
        assert_eq!(methods(&mut inbox), ["stream_gap the page was hidden"]);
        // After it, a reconnect resumes from the cursor and says its gap at
        // once: the worker replays what followed the cursor, so a state
        // read at once misses nothing.
        assert_eq!(stream.opening(), 90);
        stream.opened(&mut inbox);
        assert_eq!(methods(&mut inbox), ["stream_gap reconnected"]);

        // Hidden again, and a connection taken that ends before its marker:
        // the gap waits, under its own name, for the next one's marker.
        stream.paused();
        stream.opening();
        stream.opened(&mut inbox);
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        stream.opened(&mut inbox);
        assert!(methods(&mut inbox).is_empty());
        // The worker's first word an event and not a marker: the gap goes
        // before it.
        assert_eq!(read(&mut stream, &mut inbox, &fired(95)), Flow::Go);
        assert_eq!(
            methods(&mut inbox),
            ["stream_gap the page was hidden", "fired"]
        );

        // A page hidden before any connection was taken: the first one,
        // once shown, is a gap too, at its marker.
        let mut stream = relay.stream();
        stream.paused();
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        stream.opened(&mut inbox);
        assert!(methods(&mut inbox).is_empty());
        read(&mut stream, &mut inbox, &marker(90));
        assert_eq!(methods(&mut inbox), ["stream_gap the page was hidden"]);
        // A first connection without a pause is not.
        let mut stream = relay.stream();
        stream.opening();
        stream.opened(&mut inbox);
        read(&mut stream, &mut inbox, &marker(90));
        assert!(methods(&mut inbox).is_empty());
    }

    /// A request line of `method` with `params`, as a carrier's `send`
    /// reads it.
    fn request(relay: &Relay, id: &str, method: &str, params: &Value) -> Request {
        let line = json!({"id": id, "method": method, "params": params}).to_string();
        relay.request(&line).expect("a request")
    }

    /// The ids of `requests`, in order.
    fn ids_of(requests: &[Request]) -> Vec<&str> {
        requests.iter().map(|request| request.id.as_str()).collect()
    }

    #[test]
    fn a_state_read_waits_for_the_streams_first_marker_and_nothing_after_it_waits() {
        let relay = Relay::new("http://server", "n-1", CLIENT.into());
        let mut stream = relay.stream();
        let mut inbox = Inbox::default();
        let state = |id: &str, params: Value| request(&relay, id, "get_state", &params);
        // Before the stream reaches the worker every state read is kept,
        // whichever net it names; any other request goes.
        assert!(inbox.ahead(state("1", json!({}))).is_none());
        assert!(
            inbox
                .ahead(state("2", json!({"nested_id": "c-17"})))
                .is_none()
        );
        for (method, params) in [
            ("get_token", json!({"id": "9"})),
            ("set_filter", json!({})),
            ("step", json!({})),
        ] {
            let other = request(&relay, "3", method, &params);
            assert!(inbox.ahead(other).is_some(), "{method}");
        }
        assert!(inbox.released().is_empty());
        // The stream opens, skipping the replay. The server's own word to
        // the connection, its announcement of the filters, is not the
        // worker's: the reads still wait.
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        stream.opened(&mut inbox);
        let announcement = "data: {\"seq\": 0, \"scope\": \"net\", \"net_id\": \"n-1\", \
                            \"kind\": \"projection\", \"data\": {\"filters\": []}}\n\n";
        read(&mut stream, &mut inbox, announcement);
        assert!(inbox.released().is_empty());
        // The worker's marker: the reads kept go, oldest first, once; the
        // marker is no gap.
        read(&mut stream, &mut inbox, &marker(40));
        assert_eq!(ids_of(&inbox.released()), ["1", "2"]);
        assert!(inbox.released().is_empty(), "taken once");
        assert_eq!(methods(&mut inbox), ["projection"]);
        // From now on a state read goes at once: a person's, after a gap,
        // or while the stream is between connections.
        assert!(
            inbox
                .ahead(state("4", json!({"nested_id": "c-17"})))
                .is_some()
        );
        assert_eq!(stream.opening(), 40);
        assert!(inbox.ahead(state("5", json!({}))).is_some());
        assert!(stream.unreached(&mut inbox).is_empty(), "nothing to let go");
        stream.opened(&mut inbox);
        assert_eq!(methods(&mut inbox), ["stream_gap reconnected"]);
    }

    #[test]
    fn a_kept_state_read_goes_when_the_stream_cannot_reach_the_worker_and_the_next_marker_is_a_gap()
    {
        let relay = Relay::new("http://server", "n-1", CLIENT.into());
        let state = |id: &str| request(&relay, id, "get_state", &json!({}));
        // The net's row or the stream refused: the kept read is handed back,
        // for the carrier to make before it ends the transport, and nothing
        // is kept from then on.
        let mut stream = relay.stream();
        let mut inbox = Inbox::default();
        assert!(inbox.ahead(state("1")).is_none());
        assert_eq!(ids_of(&stream.unreached(&mut inbox)), ["1"]);
        assert!(inbox.released().is_empty());
        assert!(inbox.ahead(state("2")).is_some());
        assert!(stream.unreached(&mut inbox).is_empty(), "once");

        // A connection that could not be made: the read goes without the
        // stream, so the next connection's marker is a gap.
        let mut stream = relay.stream();
        let mut inbox = Inbox::default();
        assert!(inbox.ahead(state("1")).is_none());
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        assert_eq!(ids_of(&stream.unreached(&mut inbox)), ["1"]);
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        stream.opened(&mut inbox);
        assert!(methods(&mut inbox).is_empty());
        read(&mut stream, &mut inbox, &marker(40));
        assert_eq!(
            methods(&mut inbox),
            ["stream_gap the state was read before the stream opened"]
        );

        // A connection taken that ends before its marker: the same.
        let mut stream = relay.stream();
        let mut inbox = Inbox::default();
        assert!(inbox.ahead(state("1")).is_none());
        stream.opening();
        stream.opened(&mut inbox);
        assert_eq!(ids_of(&stream.unreached(&mut inbox)), ["1"]);
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        stream.opened(&mut inbox);
        read(&mut stream, &mut inbox, &marker(40));
        assert_eq!(
            methods(&mut inbox),
            ["stream_gap the state was read before the stream opened"]
        );
        // One the server closes because it cannot reach the worker: the
        // gap names that.
        let mut stream = relay.stream();
        let mut inbox = Inbox::default();
        assert!(inbox.ahead(state("1")).is_none());
        stream.opening();
        stream.opened(&mut inbox);
        let unavailable = "event: worker_unavailable\ndata: {\"reason\": \"ConnectError\"}\n\n";
        assert_eq!(read(&mut stream, &mut inbox, unavailable), Flow::Close);
        assert_eq!(ids_of(&stream.unreached(&mut inbox)), ["1"]);
        assert_eq!(stream.opening(), SKIP_REPLAY_AFTER);
        stream.opened(&mut inbox);
        read(&mut stream, &mut inbox, &marker(40));
        assert_eq!(
            methods(&mut inbox),
            ["stream_gap worker unavailable: ConnectError"]
        );
    }

    #[test]
    fn the_end_of_the_transport_lets_a_kept_state_read_go_unsent() {
        let relay = Relay::new("http://server", "n-1", CLIENT.into()).signed_in_by(SignIn::Session);
        let mut stream = relay.stream();
        let mut inbox = Inbox::default();
        let mut hold = Hold::default();
        assert!(
            inbox
                .ahead(request(&relay, "1", "get_state", &json!({})))
                .is_none()
        );
        inbox.die("the session has ended: 401 Unauthorized".into());
        // Not sent: the end is its answer, and nothing waits for a marker
        // that will not come.
        assert!(inbox.released().is_empty());
        assert!(stream.unreached(&mut inbox).is_empty());
        assert!(
            inbox
                .ahead(request(&relay, "2", "get_state", &json!({})))
                .is_some()
        );
        let error = hold.receive(&mut inbox, Duration::ZERO).expect_err("ended");
        assert_eq!(error.0, "the session has ended: 401 Unauthorized");
    }

    mod prop_tests {
        use proptest::prelude::*;

        use super::super::*;
        use super::{CLIENT, answer, ids_of, methods, request};

        fn hex_val(byte: u8) -> Option<u8> {
            match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'A'..=b'F' => Some(byte - b'A' + 10),
                _ => None,
            }
        }

        fn arb_status_body() -> impl Strategy<Value = String> {
            let piece = prop_oneof![
                Just(" ".to_string()),
                Just("\n".to_string()),
                Just("\r\n".to_string()),
                Just("\t".to_string()),
                Just("...".to_string()),
                Just("é".to_string()),
                Just("🦀".to_string()),
                Just("日本語".to_string()),
                any::<char>().prop_map(|c| c.to_string()),
            ];
            prop_oneof![
                any::<String>(),
                proptest::collection::vec(piece, 0..=360).prop_map(|parts| parts.concat()),
            ]
        }

        fn arb_sse_text() -> impl Strategy<Value = String> {
            let piece = prop_oneof![
                Just("a".to_string()),
                Just(" ".to_string()),
                Just(":".to_string()),
                Just("é".to_string()),
                Just("🦀".to_string()),
                Just("{\"k\":\"v\"}".to_string()),
                any::<char>()
                    .prop_filter("single line", |c| *c != '\n' && *c != '\r')
                    .prop_map(|c| c.to_string()),
            ];
            proptest::collection::vec(piece, 0..=16).prop_map(|parts| parts.concat())
        }

        fn arb_sse_bytes() -> impl Strategy<Value = Vec<u8>> {
            let ending = prop_oneof![Just("\n".to_string()), Just("\r\n".to_string())];
            let line = prop_oneof![
                (arb_sse_text(), ending.clone())
                    .prop_map(|(t, e)| format!("event: {t}{e}").into_bytes()),
                (arb_sse_text(), ending.clone())
                    .prop_map(|(t, e)| format!("event:{t}{e}").into_bytes()),
                (arb_sse_text(), ending.clone())
                    .prop_map(|(t, e)| format!("data: {t}{e}").into_bytes()),
                (arb_sse_text(), ending.clone())
                    .prop_map(|(t, e)| format!("data:{t}{e}").into_bytes()),
                (arb_sse_text(), ending.clone())
                    .prop_map(|(t, e)| format!(": {t}{e}").into_bytes()),
                (arb_sse_text(), ending.clone())
                    .prop_map(|(t, e)| format!("id: {t}{e}").into_bytes()),
                ending.clone().prop_map(String::into_bytes),
                ending.prop_map(|e| {
                    let mut b = b"data: \xff\xfe".to_vec();
                    b.extend_from_slice(e.as_bytes());
                    b
                }),
            ];
            let tail = prop_oneof![
                Just(Vec::new()),
                arb_sse_text().prop_map(|t| format!("data: {t}").into_bytes()),
            ];
            (proptest::collection::vec(line, 0..=24), tail).prop_map(|(lines, tail)| {
                let mut out = Vec::new();
                for line in lines {
                    out.extend_from_slice(&line);
                }
                out.extend_from_slice(&tail);
                out
            })
        }

        #[derive(Debug, Clone)]
        enum GateOp {
            Send { sets_filter: bool },
            CompleteFilter,
            PassStale(u64),
            UnsentTurn { sets_filter: bool },
        }

        fn arb_gate_op() -> impl Strategy<Value = GateOp> {
            prop_oneof![
                4 => any::<bool>().prop_map(|sets_filter| GateOp::Send { sets_filter }),
                3 => Just(GateOp::CompleteFilter),
                1 => (0u64..16).prop_map(GateOp::PassStale),
                1 => any::<bool>().prop_map(|sets_filter| GateOp::UnsentTurn { sets_filter }),
            ]
        }

        #[derive(Debug, Clone)]
        enum TargetNet {
            Outer,
            Inner(u8),
            InnerPathOnly,
        }

        impl TargetNet {
            fn addressed(&self) -> Addressed {
                match self {
                    TargetNet::Outer => Addressed::Outer,
                    TargetNet::Inner(idx) => Addressed::Inner(Some(format!("c-{idx}"))),
                    TargetNet::InnerPathOnly => Addressed::Inner(None),
                }
            }
        }

        fn arb_target_net() -> impl Strategy<Value = TargetNet> {
            prop_oneof![
                2 => Just(TargetNet::Outer),
                2 => (0u8..3).prop_map(TargetNet::Inner),
                1 => Just(TargetNet::InnerPathOnly),
            ]
        }

        #[derive(Debug, Clone)]
        enum InboxOp {
            OuterEvent {
                version: u64,
            },
            InnerEvent {
                idx: u8,
                inner_stamp: u64,
            },
            Reload {
                outer_stamp: u64,
            },
            StderrBurst {
                count: u16,
            },
            DrainStderr,
            PlainLine,
            Answer {
                net: TargetNet,
                version: u64,
                changes_state: bool,
            },
            Receive {
                now_ms: u64,
            },
            OverflowByBytes,
            Die {
                reason_idx: u8,
            },
        }

        fn arb_inbox_op() -> impl Strategy<Value = InboxOp> {
            prop_oneof![
                4 => (0u64..12).prop_map(|version| InboxOp::OuterEvent { version }),
                4 => (0u8..3, 0u64..12)
                    .prop_map(|(idx, inner_stamp)| InboxOp::InnerEvent { idx, inner_stamp }),
                1 => (0u64..5).prop_map(|outer_stamp| InboxOp::Reload { outer_stamp }),
                1 => prop_oneof![1u16..=20, 1000u16..=1050]
                    .prop_map(|count| InboxOp::StderrBurst { count }),
                1 => Just(InboxOp::DrainStderr),
                3 => Just(InboxOp::PlainLine),
                6 => (arb_target_net(), 0u64..12, any::<bool>()).prop_map(
                    |(net, version, changes_state)| InboxOp::Answer {
                        net,
                        version,
                        changes_state,
                    },
                ),
                6 => (0u64..=10_000).prop_map(|now_ms| InboxOp::Receive { now_ms }),
                1 => Just(InboxOp::OverflowByBytes),
                1 => (0u8..4).prop_map(|reason_idx| InboxOp::Die { reason_idx }),
            ]
        }

        fn non_event_ids(inbox: &Inbox) -> Vec<String> {
            inbox
                .lines
                .iter()
                .filter_map(|incoming| match incoming {
                    Incoming::Line(line) => serde_json::from_str::<Value>(line).ok()?["id"]
                        .as_str()
                        .map(str::to_string),
                    Incoming::Answer(ans) => serde_json::from_str::<Value>(&ans.line).ok()?["id"]
                        .as_str()
                        .map(str::to_string),
                    Incoming::Event(_) => None,
                })
                .collect()
        }

        #[derive(Debug, Clone)]
        enum StreamOp {
            Opening,
            Opened,
            WorkerEvent {
                seq: u64,
                ours: bool,
            },
            Projection {
                ours: bool,
            },
            StreamGap {
                restarted: bool,
                current_seq: Option<u64>,
            },
            WorkerUnavailable,
            Paused,
            Unreached,
            NextWait,
            SendGetState,
            SendStep,
            CheckReleased,
        }

        fn arb_stream_op() -> impl Strategy<Value = StreamOp> {
            prop_oneof![
                3 => Just(StreamOp::Opening),
                3 => Just(StreamOp::Opened),
                5 => (1u64..=30, any::<bool>())
                    .prop_map(|(seq, ours)| StreamOp::WorkerEvent { seq, ours }),
                2 => any::<bool>().prop_map(|ours| StreamOp::Projection { ours }),
                3 => (any::<bool>(), proptest::option::of(0u64..=30)).prop_map(
                    |(restarted, current_seq)| StreamOp::StreamGap {
                        restarted,
                        current_seq,
                    },
                ),
                2 => Just(StreamOp::WorkerUnavailable),
                2 => Just(StreamOp::Paused),
                2 => Just(StreamOp::Unreached),
                3 => Just(StreamOp::NextWait),
                3 => Just(StreamOp::SendGetState),
                2 => Just(StreamOp::SendStep),
                3 => Just(StreamOp::CheckReleased),
            ]
        }

        fn arb_non_null_value() -> impl Strategy<Value = Value> {
            prop_oneof![
                any::<bool>().prop_map(Value::Bool),
                any::<i64>().prop_map(Value::from),
                any::<String>().prop_map(Value::String),
                Just(json!([])),
                Just(json!([{"place": "A"}])),
                Just(json!({"a": 1})),
            ]
        }

        fn arb_request_method() -> impl Strategy<Value = String> {
            prop_oneof![
                proptest::sample::select(vec![
                    "get_state".to_string(),
                    "get_log".to_string(),
                    "get_token".to_string(),
                    "get_place_tokens".to_string(),
                    "distinct".to_string(),
                    "query".to_string(),
                    "set_filter".to_string(),
                    "fire".to_string(),
                    "step".to_string(),
                    "start".to_string(),
                    "stop".to_string(),
                    "reset".to_string(),
                    "inject".to_string(),
                    "switch_on".to_string(),
                    "switch_off".to_string(),
                    "press".to_string(),
                    "describe".to_string(),
                    "load".to_string(),
                ]),
                any::<String>(),
            ]
        }

        fn arb_request_params() -> impl Strategy<Value = Value> {
            let key = proptest::sample::select(vec![
                "path".to_string(),
                "nested_id".to_string(),
                "id".to_string(),
                "place".to_string(),
                "port".to_string(),
                "offset".to_string(),
                "limit".to_string(),
                "after".to_string(),
                "token_limit".to_string(),
                "key".to_string(),
                "places".to_string(),
                "filter".to_string(),
                "prefix".to_string(),
                "transition".to_string(),
                "wait".to_string(),
                "token".to_string(),
                "control".to_string(),
                "value".to_string(),
            ]);
            let val = prop_oneof![Just(Value::Null), arb_non_null_value()];
            prop_oneof![
                Just(Value::Null),
                arb_non_null_value(),
                proptest::collection::btree_map(key, val, 0..=6).prop_map(|m| {
                    let mut map = Map::new();
                    for (k, v) in m {
                        map.insert(k, v);
                    }
                    Value::Object(map)
                }),
            ]
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn segment_encodes_and_round_trips_utf8(text in any::<String>()) {
                let encoded = segment(&text);
                let bytes = encoded.as_bytes();
                let mut decoded = Vec::with_capacity(text.len());
                let mut i = 0;
                while i < bytes.len() {
                    let b = bytes[i];
                    let allowed = b.is_ascii_alphanumeric()
                        || matches!(b, b'-' | b'.' | b'_' | b'~' | b'%');
                    prop_assert!(allowed, "unexpected byte {b:#x} in {encoded:?}");
                    if b == b'%' {
                        prop_assert!(i + 2 < bytes.len(), "truncated escape in {encoded:?}");
                        let hi = hex_val(bytes[i + 1]);
                        let lo = hex_val(bytes[i + 2]);
                        prop_assert!(
                            hi.is_some() && lo.is_some(),
                            "non-uppercase-hex escape in {encoded:?}"
                        );
                        let byte = (hi.unwrap() << 4) | lo.unwrap();
                        let unreserved = byte.is_ascii_alphanumeric()
                            || matches!(byte, b'-' | b'.' | b'_' | b'~');
                        prop_assert!(!unreserved, "unreserved byte {byte:#x} was encoded");
                        decoded.push(byte);
                        i += 3;
                    } else {
                        decoded.push(b);
                        i += 1;
                    }
                }
                prop_assert_eq!(decoded, text.as_bytes());
            }

            #[test]
            fn status_line_truncates_utf8_at_three_hundred_chars(
                status in any::<u16>(),
                body in arb_status_body(),
            ) {
                let out = status_line(status, &body);
                let head = format!("{status} {}", reason_phrase(status).unwrap_or("error"));
                let trimmed = body.trim();
                if trimmed.is_empty() {
                    prop_assert_eq!(out, head);
                } else {
                    let prefix = format!("{head}: ");
                    let rest = out.strip_prefix(&prefix);
                    prop_assert!(rest.is_some(), "expected prefix {prefix:?} in {out:?}");
                    let rest = rest.unwrap();
                    let count = trimmed.chars().count();
                    if count > QUOTED_CHARS {
                        let excerpt = rest.strip_suffix("...");
                        prop_assert!(excerpt.is_some(), "expected ellipsis in {out:?}");
                        let excerpt = excerpt.unwrap();
                        prop_assert_eq!(excerpt.chars().count(), QUOTED_CHARS);
                        let expected: String = trimmed.chars().take(QUOTED_CHARS).collect();
                        prop_assert_eq!(excerpt, expected);
                    } else {
                        prop_assert!(rest.chars().count() <= QUOTED_CHARS);
                        prop_assert_eq!(rest, trimmed);
                    }
                }
            }

            #[test]
            fn event_chunks_match_event_lines_for_arbitrary_splits(
                bytes in arb_sse_bytes(),
                chunk_lens in proptest::collection::vec(
                    prop_oneof![Just(0usize), Just(1usize), 2usize..=16, 17usize..=64],
                    0..=48,
                ),
            ) {
                let complete_len = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
                let mut whole = EventLines::default();
                let expected: Vec<Event> = bytes
                    .split_inclusive(|&b| b == b'\n')
                    .filter_map(|line| whole.line(line))
                    .collect();

                let mut chunks = EventChunks::default();
                let mut got = Vec::new();
                let mut offset = 0;
                for len in chunk_lens {
                    let take = len.min(bytes.len() - offset);
                    got.extend(chunks.chunk(&bytes[offset..offset + take]));
                    offset += take;
                }
                if offset < bytes.len() {
                    got.extend(chunks.chunk(&bytes[offset..]));
                }
                prop_assert_eq!(&got, &expected);
                prop_assert_eq!(chunks.tail.as_slice(), &bytes[complete_len..]);

                // Single-byte chunks produce the same events and tail.
                let mut by_one = EventChunks::default();
                let mut got_one = Vec::new();
                for byte in &bytes {
                    got_one.extend(by_one.chunk(std::slice::from_ref(byte)));
                }
                prop_assert_eq!(&got_one, &expected);
                prop_assert_eq!(by_one.tail.as_slice(), &bytes[complete_len..]);
            }

            #[test]
            fn relay_request_never_panics_on_arbitrary_lines(line in any::<String>()) {
                let relay = Relay::new("http://server/", "n-1", CLIENT.into());
                match relay.request(&line) {
                    Ok(req) => {
                        prop_assert!(req.url.starts_with("http://server/api/nets/n-1"));
                    }
                    Err(err_line) => {
                        let parsed: Value =
                            serde_json::from_str(&err_line).expect("error line is JSON");
                        prop_assert!(parsed["id"].is_string());
                        prop_assert!(parsed["error"]["code"].is_string());
                        prop_assert!(parsed["error"]["message"].is_string());
                    }
                }
            }

            #[test]
            fn relay_request_never_panics_on_structured_json(
                id in any::<String>(),
                method in arb_request_method(),
                params in arb_request_params(),
            ) {
                let relay = Relay::new("http://server/", "n-1", CLIENT.into());
                let line = json!({"id": id, "method": method, "params": params}).to_string();
                match relay.request(&line) {
                    Ok(req) => {
                        prop_assert_eq!(req.id, id);
                        prop_assert!(req.url.starts_with("http://server/api/nets/n-1"));
                    }
                    Err(err_line) => {
                        let parsed: Value =
                            serde_json::from_str(&err_line).expect("error line is JSON");
                        prop_assert_eq!(parsed["id"].as_str(), Some(id.as_str()));
                        prop_assert!(parsed["error"]["code"].is_string());
                        prop_assert!(parsed["error"]["message"].is_string());
                    }
                }
            }

            #[test]
            fn outer_only_methods_reject_path_or_nested_id_locally(
                method_idx in 0..OUTER_ONLY.len(),
                id in any::<String>(),
                address_mode in 0u8..3,
                values in (arb_non_null_value(), arb_non_null_value()),
            ) {
                let method = OUTER_ONLY[method_idx];
                let (path_val, nested_val) = values;
                let mut params = Map::new();
                params.insert("transition".to_string(), json!("T"));
                params.insert("control".to_string(), json!("c"));
                match address_mode {
                    0 => {
                        params.insert("path".to_string(), path_val);
                    }
                    1 => {
                        params.insert("nested_id".to_string(), nested_val);
                    }
                    _ => {
                        params.insert("path".to_string(), path_val);
                        params.insert("nested_id".to_string(), nested_val);
                    }
                }
                let line = json!({
                    "id": id,
                    "method": method,
                    "params": Value::Object(params),
                })
                .to_string();
                let relay = Relay::new("http://server", "n-1", CLIENT.into());
                let err_line = relay
                    .request(&line)
                    .expect_err("outer-only method must reject locally");
                let parsed: Value = serde_json::from_str(&err_line).expect("JSON error");
                prop_assert_eq!(parsed["id"].as_str(), Some(id.as_str()));
                prop_assert_eq!(parsed["error"]["code"].as_str(), Some("invalid_params"));
            }
        }

        proptest! {
            #![proptest_config(crate::prop::config(64))]

            #[test]
            fn gate_and_queue_release_in_fifo_barrier_order_without_deadlock(
                ops in proptest::collection::vec(arb_gate_op(), 0..=80),
            ) {
                let mut queue: Queue<usize> = Queue::default();
                let mut gate = Gate::default();
                let mut next_id: usize = 0;
                let mut total_filters: u64 = 0;
                let mut passed_filters: u64 = 0;
                let mut in_flight_filter: Option<u64> = None;
                let mut filters_before: Vec<u64> = Vec::new();
                let mut is_filter: Vec<bool> = Vec::new();
                let mut released: Vec<usize> = Vec::new();

                for op in ops {
                    match op {
                        GateOp::UnsentTurn { sets_filter } => {
                            let before_sent = gate.sent;
                            let turn = gate.turn(sets_filter);
                            prop_assert_eq!(gate.sent, before_sent);
                            prop_assert_eq!(
                                turn.ticket(),
                                sets_filter.then_some(before_sent + 1)
                            );
                        }
                        GateOp::Send { sets_filter } => {
                            let id = next_id;
                            next_id += 1;
                            let needed = total_filters;
                            filters_before.push(needed);
                            is_filter.push(sets_filter);
                            if sets_filter {
                                total_filters += 1;
                            }
                            let turn = gate.turn(sets_filter);
                            gate.sent(turn);
                            let gate_ok = gate.may_go(turn);
                            match queue.send(sets_filter, id) {
                                Some((q_turn, q_id)) => {
                                    prop_assert!(gate_ok);
                                    prop_assert_eq!(q_id, id);
                                    prop_assert_eq!(q_turn.ticket(), turn.ticket());
                                    prop_assert!(passed_filters >= needed);
                                    released.push(q_id);
                                    if sets_filter {
                                        prop_assert!(in_flight_filter.is_none());
                                        in_flight_filter = q_turn.ticket();
                                    }
                                }
                                None => {
                                    prop_assert!(!gate_ok);
                                    prop_assert!(passed_filters < needed);
                                }
                            }
                        }
                        GateOp::CompleteFilter => {
                            if let Some(ticket) = in_flight_filter.take() {
                                gate.pass(ticket);
                                let going = queue.pass(ticket);
                                passed_filters += 1;
                                prop_assert_eq!(ticket, passed_filters);
                                for (idx, (turn, req_id)) in going.iter().enumerate() {
                                    prop_assert!(gate.may_go(*turn));
                                    prop_assert_eq!(filters_before[*req_id], passed_filters);
                                    if idx > 0 {
                                        prop_assert!(going[idx - 1].1 < *req_id);
                                    }
                                    released.push(*req_id);
                                    if is_filter[*req_id] {
                                        prop_assert_eq!(idx + 1, going.len());
                                        prop_assert!(in_flight_filter.is_none());
                                        in_flight_filter = turn.ticket();
                                    }
                                }
                                for (turn, _) in &queue.waiting {
                                    prop_assert!(!gate.may_go(*turn));
                                }
                            }
                        }
                        GateOp::PassStale(offset) => {
                            if passed_filters > 0 {
                                let stale = 1 + (offset % passed_filters);
                                let going = queue.pass(stale);
                                prop_assert!(going.is_empty());
                                gate.pass(stale);
                            }
                        }
                    }
                }

                // Drain every remaining in-flight filter: bounded by total_filters, no deadlock.
                let mut steps = 0u64;
                while let Some(ticket) = in_flight_filter.take() {
                    steps += 1;
                    prop_assert!(steps <= total_filters, "filter gate deadlocked");
                    gate.pass(ticket);
                    let going = queue.pass(ticket);
                    passed_filters += 1;
                    prop_assert_eq!(ticket, passed_filters);
                    for (idx, (turn, req_id)) in going.iter().enumerate() {
                        prop_assert!(gate.may_go(*turn));
                        prop_assert_eq!(filters_before[*req_id], passed_filters);
                        released.push(*req_id);
                        if is_filter[*req_id] {
                            prop_assert_eq!(idx + 1, going.len());
                            in_flight_filter = turn.ticket();
                        }
                    }
                }
                prop_assert!(queue.waiting.is_empty());
                prop_assert_eq!(passed_filters, total_filters);
                prop_assert_eq!(released, (0..next_id).collect::<Vec<_>>());
            }

            #[test]
            fn inbox_and_hold_respect_caps_order_baselines_and_death(
                ops in proptest::collection::vec(arb_inbox_op(), 0..=60),
            ) {
                let mut inbox = Inbox::default();
                let mut hold = Hold::default();
                let mut clock_ms: u64 = 0;
                let mut next_seq: usize = 0;
                let mut expected_immediate: VecDeque<String> = VecDeque::new();
                let mut pending_sc: HashMap<String, u64> = HashMap::new();
                let mut outer_stamps: HashMap<String, u64> = HashMap::new();
                let mut expected_outer_answered: u64 = 0;
                let mut first_death: Option<String> = None;
                let mut hold_errored = false;
                let mut did_overflow = false;

                for op in ops {
                    match op {
                        InboxOp::OuterEvent { version } => {
                            inbox.deliver(
                                "fired",
                                json!({"transition": "T", "marking_stamp": version}),
                                Some(version),
                            );
                        }
                        InboxOp::InnerEvent { idx, inner_stamp } => {
                            let nested_id = format!("c-{idx}");
                            inbox.deliver(
                                "nested",
                                json!({
                                    "path": [{"place": "P", "token": "1", "net": "n"}],
                                    "nested_id": nested_id,
                                    "event": {
                                        "method": "added",
                                        "params": {
                                            "place": "A",
                                            "id": "1",
                                            "label": "x",
                                            "marking_stamp": inner_stamp,
                                        }
                                    },
                                    "marking_stamp": inbox.stream_stamp,
                                    "running": false, "running_stamp": 0,
                                }),
                                None,
                            );
                        }
                        InboxOp::Reload { outer_stamp } => {
                            inbox.deliver(
                                "reloaded",
                                json!({"generation": 2, "reason": "reset"}),
                                Some(outer_stamp),
                            );
                            prop_assert!(inbox.inner_stamps.is_empty());
                        }
                        InboxOp::StderrBurst { count } => {
                            for i in 0..count {
                                inbox.deliver(
                                    "subprocess_output",
                                    json!({"text": format!("log-{i}")}),
                                    None,
                                );
                            }
                        }
                        InboxOp::DrainStderr => {
                            let drained = inbox.stderr();
                            prop_assert!(drained.len() <= UNREAD_STDERR);
                            prop_assert!(inbox.stderr.is_empty());
                        }
                        InboxOp::PlainLine => {
                            let id = format!("line-{next_seq}");
                            next_seq += 1;
                            inbox.push(Incoming::Line(
                                json!({"id": id, "result": {}}).to_string(),
                            ));
                            if !hold_errored {
                                expected_immediate.push_back(id);
                            }
                        }
                        InboxOp::Answer {
                            net,
                            version,
                            changes_state,
                        } => {
                            let prefix = if changes_state { "sc" } else { "rd" };
                            let id = format!("{prefix}-{next_seq}");
                            next_seq += 1;
                            let since = Duration::from_millis(clock_ms);
                            if matches!(net, TargetNet::Outer) {
                                outer_stamps.insert(id.clone(), version);
                            }
                            inbox.push(answer(&id, version, net.addressed(), changes_state, since));
                            if !hold_errored {
                                if changes_state {
                                    pending_sc.insert(id, version);
                                } else {
                                    expected_immediate.push_back(id);
                                }
                            }
                        }
                        InboxOp::OverflowByBytes => {
                            if !did_overflow {
                                did_overflow = true;
                                let before = non_event_ids(&inbox);
                                let big = format!(
                                    r#"{{"method":"fired","params":{{"pad":"{}"}}}}"#,
                                    "x".repeat(UNREAD_BYTES),
                                );
                                inbox.push(Incoming::Event(big));
                                let after = non_event_ids(&inbox);
                                prop_assert_eq!(after, before);
                                prop_assert_eq!(inbox.unread_events, 1);
                                prop_assert!(inbox.unread_bytes <= UNREAD_BYTES);
                            }
                        }
                        InboxOp::Die { reason_idx } => {
                            let reason = format!("dead-{reason_idx}");
                            inbox.die(reason.clone());
                            first_death.get_or_insert(reason);
                            prop_assert_eq!(inbox.dead(), first_death.clone());
                        }
                        InboxOp::Receive { now_ms } => {
                            clock_ms = now_ms;
                            let now = Duration::from_millis(now_ms);
                            if hold_errored {
                                let err = hold
                                    .receive(&mut inbox, now)
                                    .expect_err("must keep returning error forever");
                                prop_assert_eq!(Some(err.0), first_death.clone());
                            } else {
                                match hold.receive(&mut inbox, now) {
                                    Ok(lines) => {
                                        let mut seen_sc = false;
                                        for line in &lines {
                                            let val: Value =
                                                serde_json::from_str(line).expect("JSON line");
                                            if val.get("method").is_some() {
                                                prop_assert!(
                                                    !seen_sc,
                                                    "notification appeared after state-changing answer"
                                                );
                                            } else if let Some(id) = val["id"].as_str() {
                                                if id.starts_with("sc-") {
                                                    seen_sc = true;
                                                    prop_assert!(pending_sc.remove(id).is_some());
                                                } else {
                                                    let expected = expected_immediate.pop_front();
                                                    prop_assert_eq!(expected.as_deref(), Some(id));
                                                }
                                                if let Some(&v) = outer_stamps.get(id) {
                                                    expected_outer_answered = v;
                                                }
                                            }
                                        }
                                        prop_assert_eq!(
                                            hold.answered_stamp,
                                            expected_outer_answered
                                        );
                                        if first_death.is_some() {
                                            prop_assert!(!lines.is_empty());
                                            prop_assert_eq!(hold.held(), 0);
                                        }
                                    }
                                    Err(err) => {
                                        prop_assert_eq!(Some(err.0), first_death.clone());
                                        prop_assert!(expected_immediate.is_empty());
                                        prop_assert!(pending_sc.is_empty());
                                        prop_assert_eq!(hold.held(), 0);
                                        hold_errored = true;
                                    }
                                }
                            }
                        }
                    }

                    prop_assert!(inbox.unread_events <= UNREAD_EVENTS);
                    prop_assert!(inbox.unread_bytes <= UNREAD_BYTES);
                    prop_assert!(inbox.stderr.len() <= UNREAD_STDERR);
                }

                // Finish by ensuring die() flushes every pending line and then errors forever.
                if first_death.is_none() {
                    inbox.die("final-end".into());
                    first_death = Some("final-end".into());
                }
                let final_reason = first_death.unwrap();
                if !hold_errored {
                    match hold.receive(&mut inbox, Duration::from_millis(clock_ms)) {
                        Ok(lines) => {
                            prop_assert!(!lines.is_empty());
                            let mut seen_sc = false;
                            for line in &lines {
                                let val: Value = serde_json::from_str(line).expect("JSON line");
                                if val.get("method").is_some() {
                                    prop_assert!(!seen_sc);
                                } else if let Some(id) = val["id"].as_str() {
                                    if id.starts_with("sc-") {
                                        seen_sc = true;
                                        prop_assert!(pending_sc.remove(id).is_some());
                                    } else {
                                        let expected = expected_immediate.pop_front();
                                        prop_assert_eq!(expected.as_deref(), Some(id));
                                    }
                                    if let Some(&v) = outer_stamps.get(id) {
                                        expected_outer_answered = v;
                                    }
                                }
                            }
                            prop_assert_eq!(hold.answered_stamp, expected_outer_answered);
                            prop_assert!(expected_immediate.is_empty());
                            prop_assert!(pending_sc.is_empty());
                            prop_assert_eq!(hold.held(), 0);
                            let err = hold
                                .receive(&mut inbox, Duration::from_millis(clock_ms))
                                .expect_err("error after flush");
                            prop_assert_eq!(err.0, final_reason.clone());
                        }
                        Err(err) => {
                            prop_assert_eq!(err.0, final_reason.clone());
                            prop_assert!(expected_immediate.is_empty());
                            prop_assert!(pending_sc.is_empty());
                            prop_assert_eq!(hold.held(), 0);
                        }
                    }
                }
                inbox.push(Incoming::Line(json!({"id": "late", "result": {}}).to_string()));
                let err1 = hold
                    .receive(&mut inbox, Duration::ZERO)
                    .expect_err("stays errored");
                let err2 = hold
                    .receive(&mut inbox, Duration::from_secs(999))
                    .expect_err("stays errored forever");
                prop_assert_eq!(err1.0, final_reason.clone());
                prop_assert_eq!(err2.0, final_reason);
            }

            #[test]
            fn stream_cursor_backoff_and_ahead_deferral_follow_state_machine(
                ops in proptest::collection::vec(arb_stream_op(), 0..=80),
            ) {
                let relay = Relay::new("http://server", "n-1", CLIENT.into());
                let mut stream = relay.stream();
                let mut inbox = Inbox::default();

                let mut model_cursor: Option<u64> = None;
                let mut model_skipped = false;
                let mut model_opened = false;
                let mut model_gap: Option<String> = None;
                let mut model_owed: Option<String> = None;
                let mut model_delay = FIRST_RETRY;
                let mut model_reached = false;
                let mut deferred_ids: Vec<String> = Vec::new();
                let mut next_req_id: usize = 0;

                for op in ops {
                    match op {
                        StreamOp::Opening => {
                            let after = stream.opening();
                            model_skipped = model_cursor.is_none();
                            prop_assert_eq!(after, model_cursor.unwrap_or(SKIP_REPLAY_AFTER));
                        }
                        StreamOp::Opened => {
                            stream.opened(&mut inbox);
                            let reason = model_gap
                                .take()
                                .or_else(|| model_owed.take())
                                .or_else(|| model_opened.then(|| RECONNECTED.to_string()));
                            model_opened = true;
                            let mut expected = Vec::new();
                            match reason {
                                Some(r) if model_skipped => model_owed = Some(r),
                                Some(r) => expected.push(format!("stream_gap {r}")),
                                None => {}
                            }
                            prop_assert_eq!(methods(&mut inbox), expected);
                        }
                        StreamOp::WorkerEvent { seq, ours } => {
                            let net = if ours { "n-1" } else { "n-2" };
                            let ev = Event {
                                name: None,
                                data: json!({
                                    "seq": seq,
                                    "scope": "net",
                                    "net_id": net,
                                    "kind": "fired",
                                    "data": {},
                                    "marking_stamp": seq,
                                })
                                .to_string(),
                            };
                            prop_assert_eq!(stream.dispatch(&ev, &mut inbox), Flow::Go);
                            model_delay = FIRST_RETRY;
                            let mut expected = Vec::new();
                            if let Some(r) = model_owed.take() {
                                expected.push(format!("stream_gap {r}"));
                            }
                            model_reached = true;
                            let last = model_cursor.unwrap_or(0);
                            if seq <= last {
                                model_cursor = Some(seq);
                                expected.push("stream_gap restarted".to_string());
                            } else {
                                model_cursor = Some(last.max(seq));
                            }
                            if ours {
                                expected.push("fired".to_string());
                            }
                            prop_assert_eq!(methods(&mut inbox), expected);
                        }
                        StreamOp::Projection { ours } => {
                            let net = if ours { "n-1" } else { "n-2" };
                            let ev = Event {
                                name: None,
                                data: json!({
                                    "seq": 0,
                                    "scope": "net",
                                    "net_id": net,
                                    "kind": "projection",
                                    "data": {"filters": []},
                                })
                                .to_string(),
                            };
                            prop_assert_eq!(stream.dispatch(&ev, &mut inbox), Flow::Go);
                            let expected = if ours {
                                vec!["projection".to_string()]
                            } else {
                                Vec::new()
                            };
                            prop_assert_eq!(methods(&mut inbox), expected);
                        }
                        StreamOp::StreamGap {
                            restarted,
                            current_seq,
                        } => {
                            let reason = if restarted { "restarted" } else { "evicted" };
                            let mut data = json!({"reason": reason});
                            if let Some(cur) = current_seq {
                                data["current_seq"] = json!(cur);
                            }
                            let ev = Event {
                                name: None,
                                data: json!({
                                    "seq": 0,
                                    "kind": "stream_gap",
                                    "data": data,
                                })
                                .to_string(),
                            };
                            prop_assert_eq!(stream.dispatch(&ev, &mut inbox), Flow::Go);
                            model_delay = FIRST_RETRY;
                            let mut expected = Vec::new();
                            if model_skipped {
                                model_cursor = current_seq.or(model_cursor);
                            } else {
                                model_cursor =
                                    current_seq.or(if restarted { Some(0) } else { model_cursor });
                                expected.push(format!("stream_gap {reason}"));
                            }
                            if let Some(r) = model_owed.take() {
                                expected.push(format!("stream_gap {r}"));
                            }
                            model_reached = true;
                            prop_assert_eq!(methods(&mut inbox), expected);
                        }
                        StreamOp::WorkerUnavailable => {
                            let ev = Event {
                                name: Some("worker_unavailable".to_string()),
                                data: json!({"reason": "ConnectError"}).to_string(),
                            };
                            prop_assert_eq!(stream.dispatch(&ev, &mut inbox), Flow::Close);
                            model_gap = Some("worker unavailable: ConnectError".to_string());
                            prop_assert!(methods(&mut inbox).is_empty());
                        }
                        StreamOp::Paused => {
                            stream.paused();
                            model_cursor = None;
                            model_gap = Some(PAUSED.to_string());
                        }
                        StreamOp::Unreached => {
                            let released = stream.unreached(&mut inbox);
                            if model_reached {
                                prop_assert!(released.is_empty());
                            } else {
                                model_reached = true;
                                model_gap.get_or_insert_with(|| UNREACHED.to_string());
                                let expected = std::mem::take(&mut deferred_ids);
                                let expected_refs: Vec<&str> =
                                    expected.iter().map(String::as_str).collect();
                                prop_assert_eq!(ids_of(&released), expected_refs);
                            }
                        }
                        StreamOp::NextWait => {
                            let wait = stream.next_wait();
                            prop_assert!((FIRST_RETRY..=LAST_RETRY).contains(&wait));
                            prop_assert_eq!(wait, model_delay);
                            model_delay = (model_delay * 2).min(LAST_RETRY);
                        }
                        StreamOp::SendGetState => {
                            next_req_id += 1;
                            let id = format!("s-{next_req_id}");
                            let req = request(&relay, &id, "get_state", &json!({}));
                            match inbox.ahead(req) {
                                Some(r) => {
                                    prop_assert!(model_reached);
                                    prop_assert_eq!(r.id, id);
                                }
                                None => {
                                    prop_assert!(!model_reached);
                                    deferred_ids.push(id);
                                }
                            }
                        }
                        StreamOp::SendStep => {
                            next_req_id += 1;
                            let id = format!("t-{next_req_id}");
                            let req = request(&relay, &id, "step", &json!({}));
                            let passed = inbox.ahead(req);
                            prop_assert!(passed.is_some());
                            prop_assert_eq!(passed.unwrap().id, id);
                        }
                        StreamOp::CheckReleased => {
                            let released = inbox.released();
                            if model_reached {
                                let expected = std::mem::take(&mut deferred_ids);
                                let expected_refs: Vec<&str> =
                                    expected.iter().map(String::as_str).collect();
                                prop_assert_eq!(ids_of(&released), expected_refs);
                            } else {
                                prop_assert!(released.is_empty());
                            }
                        }
                    }
                    prop_assert_eq!(stream.cursor, model_cursor);
                    prop_assert!((FIRST_RETRY..=LAST_RETRY).contains(&stream.delay));
                }
            }
        }
    }
}
