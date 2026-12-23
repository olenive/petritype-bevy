//! The API origin: sign-in, the cross-origin headers, the refusal of a
//! forged request, the server's routes and the worker's event stream, by
//! the rules the server session described for the browser viewer.
//!
//! In order, for every request:
//!
//! 1. A preflight (`OPTIONS`) is answered before anything else, sign-in
//!    included: for a configured page origin, with every method and request
//!    header it asks for allowed.
//! 2. A request that carries the session cookie and is not `GET`, `HEAD`
//!    or `OPTIONS` is refused `403` when its `Origin` is neither this
//!    origin's own nor a configured page origin (`null`, and more than one
//!    `Origin`, included), or when it has no `Origin` and `Sec-Fetch-Site`
//!    says `cross-site`.
//! 3. `/sign-in`, `/sign-out`, `/streams`, `/busy`, `/hold-streams` and
//!    `/slow-states` need no sign-in.
//!    Everything else needs the session cookie or `Authorization: Bearer`
//!    with the stand-in's token, and is `401` without.
//!
//! Every answer to a configured page origin carries
//! `Access-Control-Allow-Origin` with that origin, credentials allowed, and
//! the three headers a page may read named in
//! `Access-Control-Expose-Headers`.
//!
//! **A busy net, for tests.** `POST /busy?answer=net_busy&count=N`, or
//! `answer=timeout`, is the stand-in's own hook, outside `/api`, taken only
//! from the loopback address: the next `N` relayed routes, the ones under
//! `/api/nets/{net}/` the server passes to the worker (every one but the
//! filter route, which the server keeps itself), are answered as the
//! control plane answers them while the net runs a transition function that
//! does not end. `net_busy` is `503` and the request is not sent to the
//! runner; `timeout` is `504` at once, and the request reaches the runner a
//! second after, as one the worker took and goes on with, its answer
//! discarded and its notifications on the stream. `count=0` ends it, and
//! `GET /busy` says how many are left.
//!
//! **A step while a step is in progress.** As the control plane does for a
//! step, the stand-in refuses a `fire` or a `step` while one of the net is
//! in progress, from the moment it takes one until its runner has answered
//! it, which it does at launch: `409` with
//! `{"detail": "A step is already in progress for this net"}` and no
//! `reason`, before any hook, counted by none and sent to no runner. A step
//! the hook answers `timeout` is in progress until the runner has answered
//! it a second later; one it answers `net_busy` was not sent and is over at
//! once.
//!
//! **A stream the worker has not yet answered, for tests.** `POST
//! /hold-streams?on=1`, taken only from the loopback address as `/busy` is,
//! makes every event stream opened from then on wait after its headers and
//! its `projection` announcement, before the worker's marker and replay, as
//! one does whose worker the control plane has not yet reached; `on=0` lets
//! them go, and `GET /hold-streams` says whether it is on and how many
//! wait. A stream that skips the replay misses every event made while it
//! waits, as it would on the server.
//!
//! **A state read whose answer comes late, for tests.** `POST
//! /slow-states?ms=N&count=K`, from the loopback address likewise, makes the
//! next `K` reads of the loaded net's whole state a viewer makes (`GET
//! .../execution/state` with a `client` id and naming no inner net and no
//! token limit) answered `N` ms after the runner answered them: the state is
//! read at once and its answer waits, so that what the net does meanwhile
//! reaches the viewer's stream ahead of it, as the stream can overtake a
//! relay's answer. `count=0` ends it, and `GET /slow-states` says how many
//! are left.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::http::{Reply, hex, iso8601, random_bytes};
use super::inverse::{self, Routed};
use super::runner::Runner;
use super::wire::{Recorded, filter_route, projection_event, read_request};

/// The session cookie's name.
pub const COOKIE: &str = "petritype_test_page_session";
/// The response headers a page may read across origins.
pub const EXPOSED: &str = "Server-Timing, X-Correlation-Id, X-Backend-Slow";
/// How long a connection may take to send its request.
const REQUEST_PATIENCE: Duration = Duration::from_secs(30);
/// How long a route waits for the runner before it answers `504 timeout`,
/// the control plane's bound: a read, a step, a press, a stop.
const ANSWER_PATIENCE: Duration = Duration::from_secs(15);
/// The same for `start` and `reset`.
const SLOW_ANSWER_PATIENCE: Duration = Duration::from_secs(60);
/// How long after its `504 timeout` a busy route reaches the runner, so
/// that the answer comes well before what the request does, as it does
/// from a control plane that waited for a transition function that went on.
const BUSY_LAG: Duration = Duration::from_secs(1);
/// How often a stream held by `/hold-streams` looks whether its socket has
/// closed.
const HELD_POLL: Duration = Duration::from_millis(50);
/// The control plane's words for a request not sent to a busy net.
const NET_BUSY_WORDS: &str = "Sixteen requests already wait behind the transition function the net \
                              is running, so this one was not sent. Ask again later.";
/// The control plane's words for a request a busy net did not answer.
const TIMEOUT_WORDS: &str = "The net did not answer within 15 seconds: it is running a \
                             transition function. The request goes on on the worker, and what it \
                             does arrives on the event stream.";
/// The control plane's words for a step while a step of the net is still
/// in progress, its whole body, with no `reason`.
const STEP_IN_PROGRESS_WORDS: &str = "A step is already in progress for this net";

/// What the API origin knows and keeps.
pub struct Api {
    pub net_id: String,
    /// The net's name in the runner, the row's `definition_name`.
    pub net_name: String,
    pub worker_id: String,
    /// The bearer token the desktop may sign in with.
    pub token: String,
    /// This origin's own spellings: `localhost`, `127.0.0.1` and, when it
    /// listens there, `[::1]`, at its port.
    pub own: Vec<String>,
    /// The configured page origins, spelt the same three ways.
    pub pages: Vec<String>,
    /// Where sign-in sends the browser back when it was not told where.
    pub home: String,
    /// The cookie is `SameSite=None; Secure` rather than `SameSite=Lax`.
    pub cross_site_cookie: bool,
    /// How often an idle stream writes a keepalive comment.
    pub keepalive: Duration,
    /// How many event streams may be open at once.
    pub stream_limit: usize,
    pub log: bool,
    pub runner: Runner,
    /// The sessions signed in, by the cookie's value.
    pub sessions: Mutex<HashSet<String>>,
    pub streams: Mutex<Counts>,
    /// Every request a route became, oldest first, for the tests.
    pub routed: Mutex<Vec<Routed>>,
    /// How the next relayed routes are answered, by the hook `/busy`.
    pub busy: Mutex<Busy>,
    /// Whether a step of the net is in progress: taken, and not yet
    /// answered by the runner ([`Stepping`]).
    pub stepping: AtomicBool,
    /// Whether new streams wait before the worker's marker, by the hook
    /// `/hold-streams`, and how many wait.
    pub held_streams: Mutex<HeldStreams>,
    /// Woken when the hook lets the waiting streams go.
    pub streams_let_go: Condvar,
    /// The next viewers' state reads answered late, by the hook
    /// `/slow-states`.
    pub slow_states: Mutex<SlowStates>,
}

/// The state reads the hook `/slow-states` answers late.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SlowStates {
    /// How late, after the runner's answer.
    pub delay: Duration,
    /// How many are left.
    pub left: usize,
}

/// The streams the hook `/hold-streams` holds before the worker's marker.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HeldStreams {
    /// Whether a stream opened now waits.
    pub on: bool,
    /// How many wait now.
    pub waiting: usize,
}

/// How a busy net answers a relayed route (see the module).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyAnswer {
    /// `503 net_busy`: the request is not sent.
    NetBusy,
    /// `504 timeout`: the request goes on.
    Timeout,
}

impl BusyAnswer {
    /// The answer by its protocol code.
    pub fn named(code: &str) -> Option<BusyAnswer> {
        match code {
            "net_busy" => Some(BusyAnswer::NetBusy),
            "timeout" => Some(BusyAnswer::Timeout),
            _ => None,
        }
    }

    /// Its protocol code, the answer's `reason`.
    pub fn code(self) -> &'static str {
        match self {
            BusyAnswer::NetBusy => "net_busy",
            BusyAnswer::Timeout => "timeout",
        }
    }
}

/// The next relayed routes a busy net answers, as the hook `/busy` set.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Busy {
    /// How they are answered; `None` once none is left.
    pub answer: Option<BusyAnswer>,
    /// How many are left.
    pub left: usize,
}

impl Api {
    /// The next relayed routes are answered `answer`, `count` of them; a
    /// count of 0 ends it.
    pub fn set_busy(&self, answer: BusyAnswer, count: usize) {
        *lock(&self.busy) = Busy {
            answer: (count > 0).then_some(answer),
            left: count,
        };
    }

    /// The step being relayed, now in progress, or `None` if another step
    /// of the net is in progress still.
    fn begin_step(api: &Arc<Api>) -> Option<Stepping> {
        api.stepping
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            .then(|| Stepping(Arc::clone(api)))
    }

    /// How the route being relayed is answered, if the net is busy for it,
    /// counting it.
    fn take_busy(&self) -> Option<BusyAnswer> {
        let mut busy = lock(&self.busy);
        let answer = busy.answer?;
        busy.left -= 1;
        if busy.left == 0 {
            busy.answer = None;
        }
        Some(answer)
    }
}

/// A step of the net in progress, as the control plane counts one: from the
/// moment the stand-in takes it until the runner has answered it, which for
/// a step the hook `/busy` answers `504 timeout` is a second and more after
/// that answer. Dropped, the step is over.
struct Stepping(Arc<Api>);

impl Drop for Stepping {
    fn drop(&mut self) {
        self.0.stepping.store(false, Ordering::SeqCst);
    }
}

/// The event streams, as `GET /streams` reports them.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Open now.
    pub open: usize,
    /// Opened since the stand-in started.
    pub opened: u64,
    /// Closed since the stand-in started.
    pub closed: u64,
    /// Refused with 429.
    pub refused: u64,
}

/// The shared state, whatever a panicking holder left it as.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads one request off `connection` and answers it, or holds it open as
/// an event stream.
pub fn serve(api: &Arc<Api>, connection: TcpStream) {
    let _ = connection.set_read_timeout(Some(REQUEST_PATIENCE));
    let Some(request) = read_request(&connection) else {
        return;
    };
    let cors = cors(api, &request);
    let path = request.path().to_string();
    let worker = path
        .strip_prefix("/api/workers/")
        .and_then(|rest| rest.strip_suffix("/events"));
    let reply = if request.method == "OPTIONS" {
        preflight(&request, &cors)
    } else if forged(api, &request) {
        Reply::json(
            403,
            &json!({"detail": "the request's Origin is not allowed to change anything here"}),
        )
    } else if request.method == "GET" && path == "/sign-in" {
        sign_in(api, &request)
    } else if request.method == "GET" && path == "/sign-out" {
        sign_out(api, &request)
    } else if request.method == "GET" && path == "/streams" {
        let counts = *lock(&api.streams);
        // `seq`, the worker's latest event, says how many events a stream
        // open all along would have carried since an earlier reading.
        Reply::json(
            200,
            &json!({"open": counts.open, "limit": api.stream_limit, "opened": counts.opened,
                    "closed": counts.closed, "refused": counts.refused,
                    "seq": api.runner.events().last()}),
        )
    } else if path == "/busy" {
        busy_hook(api, &connection, &request)
    } else if path == "/hold-streams" {
        hold_hook(api, &connection, &request)
    } else if path == "/slow-states" {
        slow_hook(api, &connection, &request)
    } else if !signed_in(api, &request) {
        Reply::json(401, &json!({"detail": "Not authenticated"}))
            .header("WWW-Authenticate", "Bearer")
    } else if let (Some(worker), "GET") = (worker, request.method.as_str()) {
        match stream(api, &connection, &request, worker, &cors) {
            Some(reply) => reply,
            // The stream was served, and has ended.
            None => return,
        }
    } else {
        route(api, &request, &path)
    };
    if api.log {
        println!("api {} {} {}", request.method, path, reply.status);
    }
    reply.headers(&cors).write(&connection, false);
}

// ----- the rules -------------------------------------------------------------------

/// Every value of the header `name`, in order.
fn all<'a>(request: &'a Recorded, name: &str) -> Vec<&'a str> {
    request
        .headers
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
        .collect()
}

/// The cross-origin headers of an answer: for a request from one
/// configured page origin, that origin with credentials and the headers a
/// page may read; for any other, none but `Vary`.
fn cors(api: &Api, request: &Recorded) -> Vec<(String, String)> {
    let mut headers = vec![("Vary".to_string(), "Origin".to_string())];
    if let [origin] = all(request, "origin").as_slice()
        && api.pages.iter().any(|page| page == origin)
    {
        headers.extend([
            ("Access-Control-Allow-Origin".into(), origin.to_string()),
            ("Access-Control-Allow-Credentials".into(), "true".into()),
            ("Access-Control-Expose-Headers".into(), EXPOSED.into()),
        ]);
    }
    headers
}

/// A preflight: for a configured page origin, the method and the headers
/// it asks for, whatever they are; for any other, a refusal with no
/// cross-origin header, which the browser reads as a no.
fn preflight(request: &Recorded, cors: &[(String, String)]) -> Reply {
    let allowed = cors
        .iter()
        .any(|(name, _)| name == "Access-Control-Allow-Origin");
    if !allowed {
        return Reply::json(403, &json!({"detail": "Disallowed CORS origin"}));
    }
    let method = request
        .header("access-control-request-method")
        .unwrap_or("GET");
    let mut reply = Reply::empty(204)
        .header("Access-Control-Allow-Methods", method)
        .header("Access-Control-Max-Age", "600")
        .header(
            "Vary",
            "Access-Control-Request-Method, Access-Control-Request-Headers",
        );
    if let Some(headers) = request.header("access-control-request-headers") {
        reply = reply.header("Access-Control-Allow-Headers", headers);
    }
    reply
}

/// The value of the session cookie, if the request carries it.
fn cookie(request: &Recorded) -> Option<String> {
    all(request, "cookie")
        .into_iter()
        .flat_map(|header| header.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_string())
}

/// Whether a request that carries the session cookie and changes something
/// comes from a page it should not: its `Origin` neither this origin's own
/// nor a configured page's, `null` and more than one included, or no
/// `Origin` and a browser saying the request is cross-site.
fn forged(api: &Api, request: &Recorded) -> bool {
    if matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS") || cookie(request).is_none() {
        return false;
    }
    match all(request, "origin").as_slice() {
        [] => request
            .header("sec-fetch-site")
            .is_some_and(|site| site.eq_ignore_ascii_case("cross-site")),
        [origin] => !api
            .own
            .iter()
            .chain(&api.pages)
            .any(|known| known == origin),
        _ => true,
    }
}

/// Whether the request is signed in: a session cookie the stand-in issued
/// and has not ended, or the bearer token.
fn signed_in(api: &Api, request: &Recorded) -> bool {
    let session = cookie(request).is_some_and(|value| lock(&api.sessions).contains(&value));
    let bearer = request
        .header("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| token == api.token);
    session || bearer
}

// ----- sign-in ---------------------------------------------------------------------

/// The cookie's attributes: `HttpOnly` always, as the real one is, and
/// `SameSite=Lax` without `Secure`, or `SameSite=None; Secure` for the
/// cross-site experiment.
fn attributes(api: &Api) -> &'static str {
    if api.cross_site_cookie {
        "Path=/; HttpOnly; SameSite=None; Secure"
    } else {
        "Path=/; HttpOnly; SameSite=Lax"
    }
}

/// Where to send the browser back to: the `return` it was given, if that
/// is an address on a configured page origin, and the page's home
/// otherwise, so that the sign-in page sends nobody elsewhere.
fn back(api: &Api, request: &Recorded) -> String {
    request
        .param("return")
        .filter(|back| {
            api.pages.iter().any(|page| {
                back == page
                    || back
                        .strip_prefix(page.as_str())
                        .is_some_and(|rest| rest.starts_with(['/', '?']))
            })
        })
        .unwrap_or_else(|| format!("{}/", api.home))
}

/// A small page with a link back, for a browser that does not follow the
/// redirect.
fn moved(words: &str, back: &str) -> Vec<u8> {
    let back = back
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;");
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{words}</title>\
         <p>{words} <a href=\"{back}\">Back to the page</a></p>\n"
    )
    .into_bytes()
}

/// `GET /sign-in`: a fresh session, its cookie set on this origin, and the
/// browser sent back to the page.
fn sign_in(api: &Api, request: &Recorded) -> Reply {
    let session = hex(&random_bytes(16));
    lock(&api.sessions).insert(session.clone());
    let back = back(api, request);
    Reply::bytes(303, "text/html; charset=utf-8", moved("Signed in.", &back))
        .header(
            "Set-Cookie",
            &format!("{COOKIE}={session}; {}", attributes(api)),
        )
        .header("Location", &back)
        .header("Cache-Control", "no-store")
}

/// `GET /sign-out`: the session ends here, so its cookie is refused from
/// now on whatever the browser keeps, the cookie is cleared, and the
/// browser is sent back to the page.
fn sign_out(api: &Api, request: &Recorded) -> Reply {
    if let Some(session) = cookie(request) {
        lock(&api.sessions).remove(&session);
    }
    let back = back(api, request);
    Reply::bytes(303, "text/html; charset=utf-8", moved("Signed out.", &back))
        .header(
            "Set-Cookie",
            &format!("{COOKIE}=; Max-Age=0; {}", attributes(api)),
        )
        .header("Location", &back)
        .header("Cache-Control", "no-store")
}

// ----- a busy net ------------------------------------------------------------------

/// `/busy`, the stand-in's own hook (see the module), from the loopback
/// address only: `POST ?answer=net_busy|timeout&count=N` sets how the next
/// `N` relayed routes are answered, and `GET` says how many are left.
fn busy_hook(api: &Api, connection: &TcpStream, request: &Recorded) -> Reply {
    let loopback = connection
        .peer_addr()
        .is_ok_and(|peer| peer.ip().is_loopback());
    if !loopback {
        return Reply::json(
            403,
            &json!({"detail": "the busy hook is for the loopback address"}),
        );
    }
    match request.method.as_str() {
        "GET" => {}
        "POST" => {
            let answer = request
                .param("answer")
                .and_then(|answer| BusyAnswer::named(&answer));
            let count = request.param("count").map(|count| count.parse::<usize>());
            let (Some(answer), Some(Ok(count))) = (answer, count) else {
                return Reply::json(
                    422,
                    &json!({"detail": "give ?answer=net_busy or timeout, and &count=N"}),
                );
            };
            api.set_busy(answer, count);
        }
        _ => return Reply::json(405, &json!({"detail": "Method Not Allowed"})),
    }
    let busy = *lock(&api.busy);
    Reply::json(
        200,
        &json!({"answer": busy.answer.map(BusyAnswer::code), "left": busy.left}),
    )
}

/// `/hold-streams`, the stand-in's own hook (see the module), from the
/// loopback address only: `POST ?on=1` holds every stream opened from now
/// on before the worker's marker, `POST ?on=0` lets them go, and `GET`
/// says whether it is on and how many wait.
fn hold_hook(api: &Api, connection: &TcpStream, request: &Recorded) -> Reply {
    let loopback = connection
        .peer_addr()
        .is_ok_and(|peer| peer.ip().is_loopback());
    if !loopback {
        return Reply::json(
            403,
            &json!({"detail": "the hold hook is for the loopback address"}),
        );
    }
    match request.method.as_str() {
        "GET" => {}
        "POST" => {
            let on = match request.param("on").as_deref() {
                Some("1") => true,
                Some("0") => false,
                _ => return Reply::json(422, &json!({"detail": "give ?on=1 or ?on=0"})),
            };
            lock(&api.held_streams).on = on;
            api.streams_let_go.notify_all();
        }
        _ => return Reply::json(405, &json!({"detail": "Method Not Allowed"})),
    }
    let held = *lock(&api.held_streams);
    Reply::json(200, &json!({"on": held.on, "waiting": held.waiting}))
}

/// `/slow-states`, the stand-in's own hook (see the module), from the
/// loopback address only: `POST ?ms=N&count=K` answers the next `K` whole
/// state reads of a viewer `N` ms late, and `GET` says how many are left.
fn slow_hook(api: &Api, connection: &TcpStream, request: &Recorded) -> Reply {
    let loopback = connection
        .peer_addr()
        .is_ok_and(|peer| peer.ip().is_loopback());
    if !loopback {
        return Reply::json(
            403,
            &json!({"detail": "the slow-states hook is for the loopback address"}),
        );
    }
    match request.method.as_str() {
        "GET" => {}
        "POST" => {
            let number = |name: &str| {
                request
                    .param(name)
                    .and_then(|text| text.parse::<u64>().ok())
            };
            let (Some(ms), Some(count)) = (number("ms"), number("count")) else {
                return Reply::json(422, &json!({"detail": "give ?ms=N&count=K"}));
            };
            *lock(&api.slow_states) = SlowStates {
                delay: Duration::from_millis(ms),
                left: usize::try_from(count).unwrap_or(usize::MAX),
            };
        }
        _ => return Reply::json(405, &json!({"detail": "Method Not Allowed"})),
    }
    let slow = *lock(&api.slow_states);
    Reply::json(
        200,
        &json!({"ms": slow.delay.as_millis(), "left": slow.left}),
    )
}

/// How late the answer to this request is to come, if the hook
/// `/slow-states` says so: a whole state read of a viewer, counted.
fn take_slow(api: &Api, request: &Recorded, routed: &Routed) -> Option<Duration> {
    let whole = routed.method == "get_state"
        && routed
            .params
            .as_object()
            .is_some_and(serde_json::Map::is_empty)
        && request
            .param("client")
            .is_some_and(|client| !client.is_empty());
    if !whole {
        return None;
    }
    let mut slow = lock(&api.slow_states);
    if slow.left == 0 {
        return None;
    }
    slow.left -= 1;
    Some(slow.delay)
}

/// While the hook `/hold-streams` is on, a stream waits here, before the
/// worker's marker, until the hook lets it go or its socket closes:
/// whether to go on.
fn wait_while_held(api: &Api, gone: &AtomicBool) -> bool {
    let mut held = lock(&api.held_streams);
    if !held.on {
        return true;
    }
    held.waiting += 1;
    println!(
        "event stream held before the worker's marker: {} waiting",
        held.waiting
    );
    while held.on && !gone.load(Ordering::Relaxed) {
        held = api
            .streams_let_go
            .wait_timeout(held, HELD_POLL)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
    held.waiting -= 1;
    !gone.load(Ordering::Relaxed)
}

/// A relayed route answered as a busy net answers it: `503 net_busy`, not
/// sent; or `504 timeout` now, and the request sent to the runner a moment
/// later, its answer discarded. A step answered so, `stepping`, is in
/// progress until the runner has answered it, or over at once if not sent.
fn busy_reply(
    api: &Arc<Api>,
    answer: BusyAnswer,
    routed: Routed,
    stepping: Option<Stepping>,
) -> Reply {
    let words = match answer {
        BusyAnswer::NetBusy => NET_BUSY_WORDS,
        BusyAnswer::Timeout => {
            lock(&api.routed).push(routed.clone());
            let api = Arc::clone(api);
            thread::spawn(move || {
                thread::sleep(BUSY_LAG);
                let patience = patience(&routed.method);
                let _ = api.runner.call(&routed.method, routed.params, patience);
                drop(stepping);
            });
            TIMEOUT_WORDS
        }
    };
    let status = match answer {
        BusyAnswer::NetBusy => 503,
        BusyAnswer::Timeout => 504,
    };
    Reply::json(status, &json!({"detail": words, "reason": answer.code()}))
}

// ----- routes ----------------------------------------------------------------------

/// How long a route waits for the runner: the control plane's bound for
/// the method.
fn patience(method: &str) -> Duration {
    match method {
        "start" | "reset" => SLOW_ANSWER_PATIENCE,
        _ => ANSWER_PATIENCE,
    }
}

/// The status of a refusal from the runner, by its code. The viewer reads
/// the body's `reason`, not the status, as the routes note asks.
fn status_of(code: &str) -> u16 {
    match code {
        "invalid_params" | "invalid_token" => 422,
        "not_loaded" | "not_serializable" | "encapsulated_net" | "key_failed" => 409,
        "unsupported" => 501,
        code if code.starts_with("unknown_") => 404,
        _ => 500,
    }
}

/// The runner's `error` as the route's answer (protocol §9): its status by
/// its code, its message as `detail`, its code as `reason`, and its `data`
/// where it has one.
fn error_reply(error: &Value) -> Reply {
    let code = error["code"].as_str().unwrap_or("internal");
    let detail = error["message"].as_str().unwrap_or_default();
    let mut body = json!({"detail": detail, "reason": code});
    if let Some(data) = error.get("data") {
        body["data"] = data.clone();
    }
    Reply::json(status_of(code), &body)
}

/// A net the account does not hold, answered as petritype-server answered
/// one on 25 November 2026: its row `404` with the server's words alone, and
/// a route under it `404` with the reason `net_not_found`, which the viewer
/// reads and says.
fn not_held(id: &str, rest: &str) -> Reply {
    if rest.is_empty() {
        Reply::json(404, &json!({"detail": "Net not found"}))
    } else {
        Reply::json(
            404,
            &json!({"detail": format!("No net {id} belongs to this user."),
                    "reason": "net_not_found"}),
        )
    }
}

/// The net's row, or a route under it, answered by the runner, or as a
/// busy net answers it while the hook `/busy` says so. A step while a step
/// of the net is in progress is refused first, as the control plane
/// refuses it without asking the worker: `409` with its words alone, no
/// `reason`, counted by no hook and sent to no runner.
fn route(api: &Arc<Api>, request: &Recorded, path: &str) -> Reply {
    let Some(under) = path.strip_prefix("/api/nets/") else {
        return Reply::json(404, &json!({"detail": "Not Found"}));
    };
    let (id, rest) = under.split_at(under.find('/').unwrap_or(under.len()));
    if id != api.net_id {
        return not_held(id, rest);
    }
    if rest.is_empty() {
        if request.method != "GET" {
            return Reply::json(405, &json!({"detail": "Method Not Allowed"}));
        }
        return Reply::json(
            200,
            &json!({"id": api.net_id, "definition_name": api.net_name,
                    "instance_name": "test-page", "load_state": "loaded",
                    "worker_id": api.worker_id, "user_id": "test-page"}),
        );
    }
    let routed = match inverse::request(&request.method, rest, &request.query(), &request.body) {
        Ok(routed) => routed,
        Err(refused) => return Reply::json(refused.status, &refused.body()),
    };
    let stepping = match routed.method.as_str() {
        "fire" | "step" => match Api::begin_step(api) {
            Some(stepping) => Some(stepping),
            None => return Reply::json(409, &json!({"detail": STEP_IN_PROGRESS_WORDS})),
        },
        _ => None,
    };
    if routed.method == "set_filter" {
        // The server's own refusals: no client, or a filter it cannot
        // evaluate, one that names a net parameter.
        let answer = filter_route(request, 0);
        if answer.status != 200 {
            return Reply::json(answer.status, &answer.body);
        }
    } else if let Some(answer) = api.take_busy() {
        // The server keeps the filters itself, so only the other routes
        // reach a busy net.
        return busy_reply(api, answer, routed, stepping);
    }
    lock(&api.routed).push(routed.clone());
    let patience = patience(&routed.method);
    let late = take_slow(api, request, &routed);
    let answered = api.runner.call(&routed.method, routed.params, patience);
    drop(stepping);
    let reply = match answered {
        Ok(line) => match (line.get("result"), line.get("error")) {
            (Some(result), _) => Reply::json(200, result),
            (None, Some(error)) => error_reply(error),
            (None, None) => Reply::json(
                500,
                &json!({"detail": "the runner's answer had no result", "reason": "internal"}),
            ),
        },
        Err(words) => Reply::json(504, &json!({"detail": words, "reason": "timeout"})),
    };
    if let Some(late) = late {
        // Read at once, answered late.
        thread::sleep(late);
    }
    reply
}

// ----- the event stream ------------------------------------------------------------

/// Counts an open stream, and counts it closed when dropped.
struct Open<'a> {
    api: &'a Api,
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        let mut counts = lock(&self.api.streams);
        counts.open -= 1;
        counts.closed += 1;
        let open = counts.open;
        drop(counts);
        println!("event stream closed: {open} open");
    }
}

/// Writes `text` as one chunk, as uvicorn streams a response.
fn chunk(mut connection: &TcpStream, text: &str) -> std::io::Result<()> {
    connection.write_all(format!("{:x}\r\n{text}\r\n", text.len()).as_bytes())?;
    connection.flush()
}

/// `GET /api/workers/{worker}/events?after=&client=`: the worker's events
/// from the cursor `after`, held open until the socket closes. `None` once
/// it has been served; an answer instead when it is refused: `404` for a
/// worker that is not this one, `429` when [`Api::stream_limit`] streams
/// are open already.
fn stream(
    api: &Arc<Api>,
    connection: &TcpStream,
    request: &Recorded,
    worker: &str,
    cors: &[(String, String)],
) -> Option<Reply> {
    if worker != api.worker_id {
        return Some(Reply::json(404, &json!({"detail": "Worker not found"})));
    }
    let after = match request.param("after").map(|after| after.parse::<u64>()) {
        None => 0,
        Some(Ok(after)) => after,
        Some(Err(_)) => {
            return Some(Reply::json(
                422,
                &json!({"detail": "`after` must be a whole number"}),
            ));
        }
    };
    {
        let mut counts = lock(&api.streams);
        if counts.open >= api.stream_limit {
            counts.refused += 1;
            let open = counts.open;
            drop(counts);
            println!("event stream refused with 429: {open} open");
            return Some(Reply::json(
                429,
                &json!({"detail": format!("this account already holds {} event streams",
                                          api.stream_limit)}),
            ));
        }
        counts.open += 1;
        counts.opened += 1;
        println!("event stream opened: {} open", counts.open);
    }
    let _open = Open { api };
    let mut head = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\
         Transfer-Encoding: chunked\r\n",
    );
    for (name, value) in cors {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let mut writer = connection;
    if writer.write_all(head.as_bytes()).is_err() {
        return None;
    }
    // A socket that closes ends the stream at once: the browser closes it
    // when the viewer aborts its fetch, and nothing else is ever read.
    let gone = Arc::new(AtomicBool::new(false));
    if let Ok(mut reader) = connection.try_clone() {
        let (gone, api) = (Arc::clone(&gone), Arc::clone(api));
        let _ = reader.set_read_timeout(None);
        thread::spawn(move || {
            let mut buffer = [0; 256];
            while matches!(reader.read(&mut buffer), Ok(read) if read > 0) {}
            gone.store(true, Ordering::Relaxed);
            api.runner.events().wake();
        });
    }
    follow(api, connection, request, after, &gone);
    let _ = connection.shutdown(Shutdown::Both);
    None
}

/// Writes the stream: the client's `projection` announcement, the replay
/// from `after` (once the hook `/hold-streams` lets it go), then each
/// event as it comes, and a keepalive comment whenever nothing has come for
/// a while, until a write fails or the socket has closed.
fn follow(api: &Api, connection: &TcpStream, request: &Recorded, after: u64, gone: &AtomicBool) {
    let events = api.runner.events();
    let event = |seq: u64, data: &str| format!("id: {seq}\ndata: {data}\n\n");
    if request
        .param("client")
        .is_some_and(|client| !client.is_empty())
    {
        // One filter held for the net, one runner, so the announcement is
        // the same for every client (see the module of `runner`).
        let held = api.runner.filters();
        let filters: Vec<(Option<&str>, Value)> = held
            .iter()
            .map(|(net, filter)| (net.as_deref(), filter.clone()))
            .collect();
        let mut announcement = projection_event(&api.net_id, &filters);
        announcement["ts"] = Value::String(iso8601(SystemTime::now()));
        if chunk(connection, &format!("data: {announcement}\n\n")).is_err() {
            return;
        }
    }
    if !wait_while_held(api, gone) {
        return;
    }
    let replay = events.replay(after);
    let mut text = String::new();
    if let Some(marker) = &replay.marker {
        text.push_str(&event(
            marker["seq"].as_u64().unwrap_or(0),
            &marker.to_string(),
        ));
    }
    for (seq, data) in &replay.events {
        text.push_str(&event(*seq, data));
    }
    if !text.is_empty() && chunk(connection, &text).is_err() {
        return;
    }
    let mut cursor = replay.cursor;
    loop {
        let (marker, fresh) = events.wait(cursor, api.keepalive, || gone.load(Ordering::Relaxed));
        if gone.load(Ordering::Relaxed) {
            return;
        }
        let mut text = String::new();
        if let Some(marker) = &marker {
            text.push_str(&event(
                marker["seq"].as_u64().unwrap_or(0),
                &marker.to_string(),
            ));
        }
        for (seq, data) in &fresh {
            text.push_str(&event(*seq, data));
            cursor = cursor.max(*seq);
        }
        if text.is_empty() {
            text.push_str(": keepalive\n\n");
        }
        if chunk(connection, &text).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key that failed is answered with what names it, as the protocol has
    /// a relay pass an error's `data` on; an error without one has none.
    #[test]
    fn an_errors_data_is_passed_on() {
        let data = json!({"key": "crates", "place": "Bays", "token": "3"});
        let read = |error: Value| {
            let reply = error_reply(&error);
            let body: Value = serde_json::from_slice(&reply.body).expect("JSON");
            (reply.status, body)
        };
        assert_eq!(
            read(json!({"code": "key_failed", "message": "no crates", "data": data})),
            (
                409,
                json!({"detail": "no crates", "reason": "key_failed", "data": data})
            )
        );
        assert_eq!(
            read(json!({"code": "internal", "message": "no"})),
            (500, json!({"detail": "no", "reason": "internal"}))
        );
    }
}
