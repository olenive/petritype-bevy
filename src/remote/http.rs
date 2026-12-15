//! A net already loaded on a petritype-server worker, reached over HTTP and
//! server-sent events (protocol §9, DESIGN §3.4): [`HttpTransport`].
//!
//! This is the carrier, on `ureq` and `std` threads. Requests become the
//! server's routes under `/api/nets/{net}`, each performed on a thread of
//! its own; notifications arrive on the worker's event stream,
//! `/api/workers/{worker}/events`, read on one more thread. Both write lines
//! in the protocol's shapes into one queue that
//! [`receive`](Transport::receive) drains, so [`RemoteNet`](crate::RemoteNet)
//! reads them as it reads a pipe.
//!
//! What a request line becomes, what an answer or an event means, and the
//! things a pipe gives and a relay does not are decided in `relay`, which
//! performs nothing. Here they are carried out: a request's notifications
//! come before its response (the hold rule, applied in `receive` with the
//! time since the transport was made), a request sent after `set_filter` is
//! read through the new filter (the filter gate, at which a request's
//! thread waits on a `Condvar` until its turn may go), no state is read
//! ahead of the stream (a `get_state` before the stream's first marker is
//! kept in the inbox, and the stream thread sends it once the marker comes),
//! and a stretch of the stream that was lost is said out loud, as a
//! `stream_gap` notification (the stream thread opens, reads and naps as
//! `relay`'s stream rules say).

use std::fmt;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

use bevy::log::debug;
use ureq::config::Config;
use ureq::http::Response;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::time::Duration as Wait;
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport as Wire,
};
use ureq::{Agent, Body};

use super::relay::{
    BODY_LIMIT, EventLines, Flow, Gate, Hold, Inbox, Incoming, READ_TIMEOUT, Relay, Request,
    Stream, Turn, error_line,
};
use super::transport::{Transport, TransportError, Wake};

/// How long a connection to the server may take, TLS included.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a waiting stream thread looks to see whether it should stop,
/// between naps and between reads of its connection.
const STOP_POLL: Duration = Duration::from_millis(50);
/// Why a read of the stream's connection was given up.
const ENDED: &str = "the transport has ended";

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
/// when it carries one, `http_<status>` marked `by_status` when it does
/// not, `unreachable`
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
/// as query parameters of `get_state`, `get_place_tokens`, `get_token` and
/// `get_log`, and as fields of the body of `inject`, `query`, `distinct` and
/// `set_filter`. `step`, `start`, `stop`, `reset`, `switch_on` and
/// `switch_off` act on the outer net only, and one that names an inner net is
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
/// the filter route that `set_filter` becomes. The server refuses a filter
/// that names a net parameter, which it cannot evaluate, with
/// `invalid_params`, and that is the answer `set_filter` gets. A stream opened with the id
/// first lists the client's filters that stand, one `projection` line per
/// net, which this transport hands over as a notification like any other;
/// [`RemoteNet`](crate::RemoteNet) sets again a projection the server no
/// longer holds, and clears a filter it holds that the connection does not
/// project. So [`sets_filters`](Transport::sets_filters) is true.
///
/// **Order.** A net process writes a request's notifications before its
/// response (protocol §3), and the mirror and the stepper depend on it
/// (DESIGN §5). Over HTTP the answer can overtake the stream, so the answer
/// to `step`, `start`, `stop`, `reset`, `inject`, `switch_on` or
/// `switch_off` is held back when its `marking_version` is above two
/// baselines: the version of the net's latest event on the stream, and the
/// version of the latest answer handed over that carried one (a
/// `get_state` answer among them). Versions are per net (protocol §12.3),
/// so an answer about an inner net,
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
/// **The first state.** The first connection asks the worker to skip its
/// replay, and hears nothing from before the worker's marker, so a
/// `get_state` sent before the marker waits for it and goes then: the
/// state is read after every event the stream will miss, and the start is
/// the net row's and the stream's round trips later. Nothing waits once the
/// marker has come. If the net's row or the stream is refused, the
/// waiting read is made first and its answer handed over before the end,
/// so a net the server does not hold closes the connection with
/// `get_state failed: net_not_found: ...`; if a connection fails or ends
/// before the marker, the read goes without it, and the next marker is a
/// gap.
///
/// **Gaps.** The stream is reopened when it ends, after a second, or after
/// a wait that doubles up to thirty seconds while the server reports the
/// worker unavailable, and resumes from the last event seen. Every reopen,
/// a marker from the worker saying its replay is incomplete, and a sequence
/// that started over (a worker restart) is handed over as a `stream_gap`
/// notification, which [`RemoteNet`](crate::RemoteNet) answers with a
/// fresh `get_state`. A reopen that still skips the replay, since no
/// marker came before, says its gap when its marker comes.
///
/// **Refusals.** A token the server refuses, a net that is not on a worker,
/// or an event stream the server refuses with an error status ends the
/// transport: once the lines already queued are handed over,
/// [`receive`](Transport::receive) and [`send`](Transport::send) fail with
/// the reason. A 401 on any request or on the stream ends it in one set of
/// words, `the server refused the token: 401 Unauthorized: ...`, whichever
/// refusal comes back first, and the refused request gets no response
/// line. An ended transport closes its event stream at once and opens no
/// other. A token of scope `read` is enough to watch, and to set a filter,
/// which changes only what this client is shown; the routes that change the
/// net need `operate`, and refuse a `read` token with a 403 that comes back
/// as that request's error.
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
/// thread reads its connection a twentieth of a second at a time, and
/// between reads it sees the transport has gone and closes the connection,
/// so the server sees the stream close at once. A request in the air
/// finishes on its own thread and its answer is discarded.
pub struct HttpTransport {
    shared: Arc<Shared>,
    /// The requests' connections.
    agent: Agent,
    /// The stream thread's, which close once the transport has ended
    /// ([`Closing`]).
    stream_agent: Agent,
    /// The server, the net and the client id this connection minted for
    /// itself, under which the server keeps its filters.
    relay: Relay,
    /// `Bearer <token>`.
    authorization: String,
    /// The moment the transport was made: the time the hold rule reads is
    /// the time since.
    origin: Instant,
    /// Whether the stream thread has been started.
    started: bool,
    /// The answers held back, and what `receive` keeps between calls.
    hold: Hold,
}

impl fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the token.
        f.debug_struct("HttpTransport")
            .field("server", &self.relay.server())
            .field("net_id", &self.relay.net_id())
            .field("client", &self.relay.client())
            .field("started", &self.started)
            .field("held", &self.hold.held())
            .finish_non_exhaustive()
    }
}

/// What the transport and its threads share.
#[derive(Debug, Default)]
struct Shared {
    inbox: Mutex<Inbox>,
    /// Set when the transport is dropped or has ended; the stream thread
    /// checks it, and closes its connection once it is set.
    stop: AtomicBool,
    /// Which requests may go, by the `set_filter` requests sent and
    /// answered.
    gate: Mutex<Gate>,
    /// Wakes the requests waiting at the gate when a filter passes it.
    moved: Condvar,
}

/// Passes the gate for one `set_filter` when dropped: once its answer is
/// queued, or if its thread ends any other way.
struct Passing<'a> {
    shared: &'a Shared,
    ticket: u64,
}

impl Drop for Passing<'_> {
    fn drop(&mut self) {
        self.shared.pass(self.ticket);
    }
}

/// The shared state, whatever a panicking holder left it as.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn inbox(&self) -> MutexGuard<'_, Inbox> {
        lock(&self.inbox)
    }

    fn gate(&self) -> MutexGuard<'_, Gate> {
        lock(&self.gate)
    }

    /// Waits until the request of `turn` may go.
    fn wait(&self, turn: Turn) {
        let mut gate = self.gate();
        while !gate.may_go(turn) {
            gate = self
                .moved
                .wait(gate)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The `set_filter` with `ticket` has been answered.
    fn pass(&self, ticket: u64) {
        self.gate().pass(ticket);
        self.moved.notify_all();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Ends the transport, keeping the first reason given: the stream thread
    /// closes its connection and opens no other.
    fn end(&self, reason: String) {
        self.inbox().die(reason);
        self.stop.store(true, Ordering::Relaxed);
    }
}

// ----- the stream's connections --------------------------------------------------

/// The stream thread's connections: the default ones (TCP, TLS, a proxy),
/// each wrapped so that a read waits for the server a twentieth of a second
/// at a time and, between those waits, gives up once the transport has
/// ended or been dropped. A blocking read cannot be ended from another
/// thread, and the stream is quiet between events for up to thirty seconds,
/// so without this an ended transport would hold its stream open until the
/// next keepalive.
///
/// This is `ureq`'s `unversioned` transport interface, which may change in
/// a minor version of `ureq`.
#[derive(Debug)]
struct Closing {
    shared: Arc<Shared>,
}

impl Connector<Box<dyn Wire>> for Closing {
    type Out = ClosingWire;

    fn connect(
        &self,
        _details: &ConnectionDetails,
        chained: Option<Box<dyn Wire>>,
    ) -> Result<Option<ClosingWire>, ureq::Error> {
        Ok(chained.map(|inner| ClosingWire {
            inner,
            shared: Arc::clone(&self.shared),
        }))
    }
}

/// One connection of the stream thread's (see [`Closing`]).
#[derive(Debug)]
struct ClosingWire {
    inner: Box<dyn Wire>,
    shared: Arc<Shared>,
}

impl Wire for ClosingWire {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let limit = match timeout.after {
            Wait::Exact(limit) => Some(limit),
            Wait::NotHappening => None,
        };
        let started = Instant::now();
        loop {
            if self.shared.stopped() {
                return Err(ureq::Error::Io(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    ENDED,
                )));
            }
            let left = limit.map(|limit| limit.saturating_sub(started.elapsed()));
            let wait = left
                .map_or(STOP_POLL, |left| left.min(STOP_POLL))
                .max(Duration::from_millis(1));
            let slice = NextTimeout {
                after: Wait::from(wait),
                reason: timeout.reason,
            };
            match self.inner.await_input(slice) {
                // Nothing yet, and time left: look again.
                Err(ureq::Error::Timeout(_)) if left.is_none_or(|left| left > wait) => {}
                done => return done,
            }
        }
    }

    fn is_open(&mut self) -> bool {
        !self.shared.stopped() && self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

/// A fresh client id, in a UUID's form (version 4): random bits from the
/// standard library's per-process random keys, mixed with the clock, the
/// process id and a counter, so that no two transports share one.
fn mint_client() -> String {
    static MINTED: AtomicU64 = AtomicU64::new(0);
    let count = MINTED.fetch_add(1, Ordering::Relaxed);
    let nanos = crate::clock::now()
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
        let config = || {
            Config::builder()
                // An error status is an answer to read, not a failed hop.
                .http_status_as_error(false)
                .timeout_connect(Some(CONNECT_TIMEOUT))
                .build()
        };
        let shared = Arc::<Shared>::default();
        let closing = Closing {
            shared: Arc::clone(&shared),
        };
        let stream_agent = Agent::with_parts(
            config(),
            DefaultConnector::new().chain(closing),
            DefaultResolver::default(),
        );
        HttpTransport {
            shared,
            agent: Agent::new_with_config(config()),
            stream_agent,
            relay: Relay::new(server, net_id, mint_client()),
            authorization: format!("Bearer {token}"),
            origin: Instant::now(),
            started: false,
            hold: Hold::default(),
        }
    }

    /// Starts the stream thread, once.
    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        let reader = Reader {
            shared: Arc::clone(&self.shared),
            agent: self.stream_agent.clone(),
            requests: self.agent.clone(),
            origin: self.origin,
            relay: self.relay.clone(),
            authorization: self.authorization.clone(),
            stream: self.relay.stream(),
        };
        let started = thread::Builder::new()
            .name("petritype http stream".into())
            .spawn(move || reader.run());
        if let Err(error) = started {
            self.shared.end(format!(
                "could not start the event stream's thread: {error}"
            ));
        }
    }
}

impl Transport for HttpTransport {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        self.start();
        if let Some(reason) = self.shared.inbox().dead() {
            return Err(TransportError(reason));
        }
        let request = match self.relay.request(line) {
            Ok(request) => request,
            Err(answer) => {
                self.shared.inbox().push(Incoming::Line(answer));
                return Ok(());
            }
        };
        // The filters sent before it are answered first; a filter is the
        // next one through the gate.
        let turn = self.shared.gate().turn(request.call.sets_filter);
        let id = request.id.clone();
        let method = request.call.method.clone();
        let agent = self.agent.clone();
        let authorization = self.authorization.clone();
        let shared = Arc::clone(&self.shared);
        let origin = self.origin;
        let started = thread::Builder::new()
            .name(format!("petritype http {method}"))
            .spawn(move || {
                let _passing = turn.ticket().map(|ticket| Passing {
                    shared: &shared,
                    ticket,
                });
                shared.wait(turn);
                // A state read before the stream has reached the worker is
                // kept in the inbox, and the stream thread sends it then.
                let Some(request) = shared.inbox().ahead(request) else {
                    return;
                };
                carry(&shared, &agent, &authorization, &request, origin);
            });
        match started {
            Ok(_) => self.shared.gate().sent(turn),
            Err(error) => {
                let message = format!("could not start a thread for `{method}`: {error}");
                self.shared
                    .inbox()
                    .push(Incoming::Line(error_line(&id, "unreachable", &message)));
            }
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        self.start();
        let mut inbox = self.shared.inbox();
        // Read under the lock, so that every answer queued is no younger.
        let now = self.origin.elapsed();
        self.hold.receive(&mut inbox, now)
    }

    fn stderr(&mut self) -> Vec<String> {
        self.shared.inbox().stderr()
    }

    fn skips_handshake(&self) -> bool {
        true
    }

    fn set_wake(&mut self, wake: Wake) {
        self.shared.inbox().set_wake(wake);
    }

    // `addresses_inner_nets` and `sets_filters` keep their defaults, true:
    // the server relays inner nets' addresses and keeps a filter per client
    // (DESIGN §3.5, §3.6).

    /// The answers come on their own connections and the notifications on
    /// the stream, so either can overtake the other.
    fn keeps_order(&self) -> bool {
        false
    }

    /// petritype-server has no route for `advance` or `set_clock_rate`.
    fn moves_clock(&self) -> bool {
        false
    }
}

impl Drop for HttpTransport {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

// ----- requests --------------------------------------------------------------

/// Performs one request and queues its response line; a refused token ends
/// the transport instead, in its own words, and the stream closes now.
fn carry(shared: &Shared, agent: &Agent, authorization: &str, request: &Request, origin: Instant) {
    match perform(agent, authorization, request, origin) {
        Ok(incoming) => shared.inbox().push(incoming),
        Err(reason) => shared.end(reason),
    }
}

/// Performs each request on a thread of its own, as `send` does once a
/// request's turn has come: the state reads the stream kept until it
/// reached the worker.
fn carry_each(
    shared: &Arc<Shared>,
    agent: &Agent,
    authorization: &str,
    origin: Instant,
    requests: Vec<Request>,
) {
    for request in requests {
        let id = request.id.clone();
        let method = request.call.method.clone();
        let (shared_here, agent, authorization) =
            (Arc::clone(shared), agent.clone(), authorization.to_string());
        let started = thread::Builder::new()
            .name(format!("petritype http {method}"))
            .spawn(move || carry(&shared_here, &agent, &authorization, &request, origin));
        if let Err(error) = started {
            let message = format!("could not start a thread for `{method}`: {error}");
            shared
                .inbox()
                .push(Incoming::Line(error_line(&id, "unreachable", &message)));
        }
    }
}

/// Performs one request and reads its answer as a response line, or the
/// reason the transport ends if the server refused the token.
fn perform(
    agent: &Agent,
    authorization: &str,
    request: &Request,
    origin: Instant,
) -> Result<Incoming, String> {
    let call = &request.call;
    let sent = if call.post {
        let builder = agent
            .post(&request.url)
            .config()
            .timeout_recv_response(Some(call.timeout))
            .timeout_recv_body(Some(call.timeout))
            .build()
            .header("Authorization", authorization);
        match &call.body {
            Some(body) => builder
                .header("Content-Type", "application/json")
                .send(body.to_string()),
            None => builder.send_empty(),
        }
    } else {
        agent
            .get(&request.url)
            .config()
            .timeout_recv_response(Some(call.timeout))
            .timeout_recv_body(Some(call.timeout))
            .build()
            .header("Authorization", authorization)
            .call()
    };
    let mut response = match sent {
        Ok(response) => response,
        Err(error) => return Ok(request.unreachable(&error)),
    };
    let status = response.status().as_u16();
    match read_text(&mut response) {
        Ok(text) => request.answer(status, &text, origin.elapsed()),
        Err(error) => Ok(request.unreachable(&error)),
    }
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

// ----- the event stream --------------------------------------------------------

/// The stream thread: what it opens connections with, and the stream's own
/// rules and state between them.
struct Reader {
    shared: Arc<Shared>,
    agent: Agent,
    /// What the requests are made with, for the state reads kept until the
    /// stream reached the worker, and the moment the hold rule reads the
    /// time from.
    requests: Agent,
    origin: Instant,
    relay: Relay,
    authorization: String,
    stream: Stream,
}

impl Reader {
    /// Finds the net's worker, then reads its stream, reconnecting until the
    /// transport is dropped or the server refuses.
    fn run(mut self) {
        let worker = match self.worker() {
            Ok(worker) => worker,
            Err(reason) => return self.refused(reason),
        };
        while !self.shared.stopped() {
            if let Err(reason) = self.connect(&worker) {
                return self.refused(reason);
            }
            if self.shared.stopped() {
                return;
            }
            // A connection that ended before the worker said anything to
            // it: the state reads kept for the stream go without it.
            let kept = self.stream.unreached(&mut self.shared.inbox());
            self.launch(kept);
            let wait = self.stream.next_wait();
            if !self.nap(wait) {
                return;
            }
        }
    }

    /// The server refused the net's row or its stream, or could not be
    /// reached for the row: the transport ends for `reason`. The state reads
    /// kept for the stream are made first, here, their answers queued
    /// before the end, so that a read the server refuses too names the
    /// refusal in its own words, as it did when it went at once.
    fn refused(&mut self, reason: String) {
        let kept = self.stream.unreached(&mut self.shared.inbox());
        for request in kept {
            if self.shared.stopped() {
                break;
            }
            carry(
                &self.shared,
                &self.requests,
                &self.authorization,
                &request,
                self.origin,
            );
        }
        self.shared.end(reason);
    }

    /// Sends the state reads the stream kept, each on a thread of its own.
    fn launch(&self, requests: Vec<Request>) {
        if !requests.is_empty() {
            carry_each(
                &self.shared,
                &self.requests,
                &self.authorization,
                self.origin,
                requests,
            );
        }
    }

    /// The `worker_id` of the net's row, or why there is none.
    fn worker(&self) -> Result<String, String> {
        let mut response = self
            .agent
            .get(&self.relay.net_row_url())
            .config()
            .timeout_recv_response(Some(READ_TIMEOUT))
            .timeout_recv_body(Some(READ_TIMEOUT))
            .build()
            .header("Authorization", &self.authorization)
            .call()
            .map_err(|error| format!("could not reach {}: {error}", self.relay.server()))?;
        let status = response.status().as_u16();
        let text = read_text(&mut response)
            .map_err(|error| format!("could not read net {}: {error}", self.relay.net_id()))?;
        self.relay.worker(status, &text)
    }

    /// Opens the stream and reads it until it ends. `Err` is a refusal,
    /// which ends the transport; anything else is reconnected.
    fn connect(&mut self, worker: &str) -> Result<(), String> {
        let url = self.relay.events_url(worker, self.stream.opening());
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
            return Err(self.relay.stream_refused(status.as_u16(), &text));
        }
        self.stream.opened(&mut self.shared.inbox());
        self.read(response.into_body().into_reader());
        Ok(())
    }

    /// Reads events off one connection until it ends, a read fails, the
    /// server says the worker is unavailable, or the transport is dropped.
    fn read(&mut self, body: impl Read) {
        let mut reader = BufReader::new(body);
        let mut buffer = Vec::new();
        let mut events = EventLines::default();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            if self.shared.stopped() {
                return;
            }
            let Some(event) = events.line(&buffer) else {
                continue;
            };
            // The marker lets go the state reads kept for the stream, under
            // the same lock as a request kept, so that none is missed.
            let (flow, released) = {
                let mut inbox = self.shared.inbox();
                let flow = self.stream.dispatch(&event, &mut inbox);
                (flow, inbox.released())
            };
            self.launch(released);
            if flow == Flow::Close {
                return;
            }
        }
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

    use ureq::http::StatusCode;

    use super::*;
    use crate::remote::relay::reason_phrase;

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
        assert_ne!(one.relay.client(), other.relay.client());
        assert!(format!("{one:?}").contains(one.relay.client()));
        assert!(!format!("{one:?}").contains("Bearer"), "never the token");
    }

    #[test]
    fn the_gate_holds_a_request_until_the_filters_before_it_are_answered() {
        let shared = Arc::new(Shared::default());
        let order = Arc::new(Mutex::new(Vec::new()));
        // Two filters sent, then a read.
        let (first_turn, second_turn, read_turn) = {
            let mut gate = shared.gate();
            let first = gate.turn(true);
            gate.sent(first);
            let second = gate.turn(true);
            gate.sent(second);
            (first, second, gate.turn(false))
        };
        // The read and the second filter start first; the first filter
        // last.
        let spawn = |turn: Turn, name: &'static str| {
            let shared = Arc::clone(&shared);
            let order = Arc::clone(&order);
            thread::spawn(move || {
                let _passing = turn.ticket().map(|ticket| Passing {
                    shared: &shared,
                    ticket,
                });
                shared.wait(turn);
                order.lock().expect("not poisoned").push(name);
            })
        };
        let read = spawn(read_turn, "read");
        let second = spawn(second_turn, "second filter");
        thread::sleep(Duration::from_millis(50));
        assert!(order.lock().expect("not poisoned").is_empty());
        let first = spawn(first_turn, "first filter");
        for handle in [first, second, read] {
            handle.join().expect("the thread ends");
        }
        assert_eq!(
            *order.lock().expect("not poisoned"),
            ["first filter", "second filter", "read"]
        );
    }

    #[test]
    fn the_relays_reason_phrases_are_those_ureq_reads_statuses_with() {
        for status in 100..=999 {
            let code = StatusCode::from_u16(status).expect("a status");
            assert_eq!(reason_phrase(status), code.canonical_reason(), "{status}");
        }
    }
}
