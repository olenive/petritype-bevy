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
//! 3. `/sign-in`, `/sign-out`, `/streams` and `/busy` need no sign-in.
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
//! control plane answers them while the net runs a transition body that
//! does not end. `net_busy` is `503` and the request is not sent to the
//! runner; `timeout` is `504` at once, and the request reaches the runner a
//! second after, as one the worker took and goes on with, its answer
//! discarded and its notifications on the stream. `count=0` ends it, and
//! `GET /busy` says how many are left.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use super::http::{Reply, hex, iso8601, random_bytes};
use super::inverse::{self, Routed};
use super::runner::Runner;
use super::wire::{Recorded, filter_route, projection_event, read_request};

/// The session cookie's name.
pub const COOKIE: &str = "petritype_proof_session";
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
/// from a control plane that waited for a body that went on.
const BUSY_LAG: Duration = Duration::from_secs(1);
/// The control plane's words for a request not sent to a busy net.
const NET_BUSY_WORDS: &str = "Sixteen requests already wait behind the transition body the net \
                              is running, so this one was not sent. Ask again later.";
/// The control plane's words for a request a busy net did not answer.
const TIMEOUT_WORDS: &str = "The net did not answer within 15 seconds: it is running a \
                             transition body. The request goes on on the worker, and what it \
                             does arrives on the event stream.";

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

/// A relayed route answered as a busy net answers it: `503 net_busy`, not
/// sent; or `504 timeout` now, and the request sent to the runner a moment
/// later, its answer discarded.
fn busy_reply(api: &Arc<Api>, answer: BusyAnswer, routed: Routed) -> Reply {
    let words = match answer {
        BusyAnswer::NetBusy => NET_BUSY_WORDS,
        BusyAnswer::Timeout => {
            lock(&api.routed).push(routed.clone());
            let api = Arc::clone(api);
            thread::spawn(move || {
                thread::sleep(BUSY_LAG);
                let patience = patience(&routed.method);
                let _ = api.runner.call(&routed.method, routed.params, patience);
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
        "not_loaded" | "not_serializable" | "closed_net" => 409,
        "unsupported" => 501,
        code if code.starts_with("unknown_") => 404,
        _ => 500,
    }
}

/// The net's row, or a route under it, answered by the runner, or as a
/// busy net answers it while the hook `/busy` says so.
fn route(api: &Arc<Api>, request: &Recorded, path: &str) -> Reply {
    let Some(rest) = path
        .strip_prefix("/api/nets/")
        .and_then(|rest| rest.strip_prefix(api.net_id.as_str()))
    else {
        return Reply::json(404, &json!({"detail": "Not Found"}));
    };
    if rest.is_empty() {
        if request.method != "GET" {
            return Reply::json(405, &json!({"detail": "Method Not Allowed"}));
        }
        return Reply::json(
            200,
            &json!({"id": api.net_id, "definition_name": api.net_name,
                    "instance_name": "proof", "load_state": "loaded",
                    "worker_id": api.worker_id, "user_id": "proof"}),
        );
    }
    if !rest.starts_with('/') {
        // Another net, whose id begins with this one's.
        return Reply::json(
            404,
            &json!({"detail": "Net not found", "reason": "net_not_found"}),
        );
    }
    let routed = match inverse::request(&request.method, rest, &request.query(), &request.body) {
        Ok(routed) => routed,
        Err(refused) => return Reply::json(refused.status, &refused.body()),
    };
    if routed.method == "set_filter" {
        // The server's own refusals: no client, or a clause it cannot
        // evaluate.
        let answer = filter_route(request, 0);
        if answer.status != 200 {
            return Reply::json(answer.status, &answer.body);
        }
    } else if let Some(answer) = api.take_busy() {
        // The server keeps the filters itself, so only the other routes
        // reach a busy net.
        return busy_reply(api, answer, routed);
    }
    lock(&api.routed).push(routed.clone());
    let patience = patience(&routed.method);
    match api.runner.call(&routed.method, routed.params, patience) {
        Ok(line) => match (line.get("result"), line.get("error")) {
            (Some(result), _) => Reply::json(200, result),
            (None, Some(error)) => {
                let code = error["code"].as_str().unwrap_or("internal");
                let detail = error["message"].as_str().unwrap_or_default();
                Reply::json(status_of(code), &json!({"detail": detail, "reason": code}))
            }
            (None, None) => Reply::json(
                500,
                &json!({"detail": "the runner's answer had no result", "reason": "internal"}),
            ),
        },
        Err(words) => Reply::json(504, &json!({"detail": words, "reason": "timeout"})),
    }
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
/// from `after`, then each event as it comes, and a keepalive comment
/// whenever nothing has come for a while, until a write fails or the
/// socket has closed.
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
