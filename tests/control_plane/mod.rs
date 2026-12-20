//! A fake petritype-server control plane for `tests/remote_http.rs`: a
//! `TcpListener` on `127.0.0.1`, a minimal HTTP/1.1 reader, a router the
//! test scripts per method and path (and, where one path serves several
//! nets, per query parameter, or by a function of the request), a record of
//! every request with when it came and when it was answered, and
//! server-sent event streams the test writes events into, closes, or has
//! refused.
//!
//! The shapes are the server's (`petritype_server/execution/proxy.py`,
//! `projected_reads.py`, `projected_stream.py`, and its tests
//! `test_relay_inner_nets.py` and `test_relay_projection.py`), with the
//! routes of its version 2 build, where no name is a segment of a route:
//! an inner net's `path` and `nested_id` as query parameters of the reads
//! and fields of the bodies, `GET .../place-tokens?place=`, `POST
//! .../enable` and `/disable` with the transition in the body, `POST
//! .../query`, `POST .../distinct`, the filter route `POST
//! .../filter?client=` and its refusals ([`filter_route`]), the `nested`
//! envelope ([`nested_event`]) and the stream's `projection` announcement,
//! sent with no SSE id ([`projection_event`],
//! [`EventStream::send_unnumbered`]). A test scripts the answers by path,
//! so these are the paths its tests ask for.
//!
//! Every answer closes its connection (`Connection: close`), so each
//! request arrives on a connection of its own and is served on a thread of
//! its own: a slow answer holds up nothing else. A path with no script is
//! answered `404 {"detail": "Not Found"}`, as FastAPI answers one. An
//! event stream is sent in chunks, one per event, as uvicorn sends one.
//!
//! The request reader, [`Recorded`], [`Answer`] and the envelope's shapes
//! are in `wire.rs`, which the stand-in of `examples/test_server` shares.

#![cfg(feature = "http")]
#![allow(dead_code)]

mod wire;

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use wire::read_request;
pub use wire::{
    Answer, Hold, Recorded, filter_route, gap_marker, nested_event, net_event, projection_event,
    worker_event,
};

/// How long a wait for a request or a stream may take before the test
/// fails.
const PATIENCE: Duration = Duration::from_secs(10);

/// An answer made from the request, for a route whose answer depends on
/// its query or body.
pub type Responder = Arc<dyn Fn(&Recorded) -> Answer + Send + Sync>;

/// A route's answer for requests whose query holds certain parameters.
struct Where {
    method: String,
    path: String,
    /// Every one of these must be in the query, decoded.
    query: Vec<(String, String)>,
    answer: Answer,
    /// Whether it is given once and then forgotten.
    once: bool,
}

/// What the listener's threads and the test share.
#[derive(Default)]
struct State {
    /// The answer a route gets every time, by `(method, path)`.
    always: HashMap<(String, String), Answer>,
    /// Answers a route gets once each, before `always`.
    once: HashMap<(String, String), VecDeque<Answer>>,
    /// Answers for requests whose query holds certain parameters, before
    /// the others; the one naming the most parameters wins, and of those
    /// the last given, as a later `on` replaces an earlier.
    wheres: Vec<Where>,
    /// Answers made from the request, after `wheres`, before `always`.
    responders: HashMap<(String, String), Responder>,
    requests: Vec<Recorded>,
    /// Every event stream opened, oldest first.
    streams: Vec<TcpStream>,
    /// What an event stream is answered with instead, when set.
    stream_refusal: Option<Answer>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until `ready` holds, failing the test after a while.
    fn wait<T>(&self, what: &str, mut ready: impl FnMut(&State) -> Option<T>) -> T {
        let deadline = Instant::now() + PATIENCE;
        let mut state = self.lock();
        loop {
            if let Some(found) = ready(&state) {
                return found;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "the fake control plane waited {PATIENCE:?} for {what}; it has seen {:#?}",
                state
                    .requests
                    .iter()
                    .map(|r| format!("{} {}", r.method, r.target))
                    .collect::<Vec<_>>()
            );
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

/// The fake control plane, listening from creation until the test binary
/// exits. Dropping it closes every event stream it holds.
pub struct ControlPlane {
    port: u16,
    shared: Arc<Shared>,
}

impl ControlPlane {
    /// Listens on a free port of `127.0.0.1`.
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = listener.local_addr().expect("an address").port();
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
        });
        let accepting = Arc::clone(&shared);
        thread::spawn(move || {
            for connection in listener.incoming() {
                let Ok(connection) = connection else {
                    continue;
                };
                let shared = Arc::clone(&accepting);
                thread::spawn(move || serve(&shared, connection));
            }
        });
        Self { port, shared }
    }

    /// `http://127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// Answers `method` on `path` (without a query) with `answer` from now
    /// on, after any answers given with [`once`](ControlPlane::once).
    pub fn on(&self, method: &str, path: &str, answer: Answer) {
        self.shared
            .lock()
            .always
            .insert((method.to_string(), path.to_string()), answer);
    }

    /// Answers the next `method` on `path` with `answer`, once.
    pub fn once(&self, method: &str, path: &str, answer: Answer) {
        self.shared
            .lock()
            .once
            .entry((method.to_string(), path.to_string()))
            .or_default()
            .push_back(answer);
    }

    /// Answers `method` on `path` with `answer` from now on when the query
    /// holds every one of `query`'s parameters: an inner net's state by its
    /// `nested_id`, a count read by `token_limit=0`.
    pub fn on_where(&self, method: &str, path: &str, query: &[(&str, &str)], answer: Answer) {
        self.add_where(method, path, query, answer, false);
    }

    /// The same, once.
    pub fn once_where(&self, method: &str, path: &str, query: &[(&str, &str)], answer: Answer) {
        self.add_where(method, path, query, answer, true);
    }

    fn add_where(
        &self,
        method: &str,
        path: &str,
        query: &[(&str, &str)],
        answer: Answer,
        once: bool,
    ) {
        self.shared.lock().wheres.push(Where {
            method: method.to_string(),
            path: path.to_string(),
            query: query
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            answer,
            once,
        });
    }

    /// Answers `method` on `path` with what `respond` makes of each
    /// request, from now on.
    pub fn on_with(
        &self,
        method: &str,
        path: &str,
        respond: impl Fn(&Recorded) -> Answer + Send + Sync + 'static,
    ) {
        self.shared
            .lock()
            .responders
            .insert((method.to_string(), path.to_string()), Arc::new(respond));
    }

    /// Answers every event stream opened from now on with `answer`.
    pub fn refuse_streams(&self, answer: Answer) {
        self.shared.lock().stream_refusal = Some(answer);
    }

    /// Every request so far, oldest first.
    pub fn requests(&self) -> Vec<Recorded> {
        self.shared.lock().requests.clone()
    }

    /// How many `method` requests on `path` (without the query) there have
    /// been.
    pub fn count(&self, method: &str, path: &str) -> usize {
        self.shared
            .lock()
            .requests
            .iter()
            .filter(|r| r.is(method, path))
            .count()
    }

    /// Waits for the first request that `matches`, and returns it.
    #[track_caller]
    pub fn wait_request(&self, what: &str, matches: impl Fn(&Recorded) -> bool) -> Recorded {
        self.shared.wait(what, |state| {
            state.requests.iter().find(|r| matches(r)).cloned()
        })
    }

    /// Waits until the `n`th `method` request on `path` (counting from 1)
    /// has been answered, and returns it.
    #[track_caller]
    pub fn wait_answered(&self, method: &str, path: &str, n: usize) -> Recorded {
        let what = format!("answer {n} to {method} {path}");
        self.shared.wait(&what, |state| {
            state
                .requests
                .iter()
                .filter(|r| r.is(method, path))
                .nth(n - 1)
                .filter(|r| r.answered)
                .cloned()
        })
    }

    /// Waits for the `n`th event stream (counting from 0) to open.
    #[track_caller]
    pub fn wait_stream(&self, n: usize) -> EventStream {
        self.shared.wait(&format!("event stream {n}"), |state| {
            (state.streams.len() > n).then_some(())
        });
        EventStream {
            shared: Arc::clone(&self.shared),
            index: n,
        }
    }

    /// How many event streams have opened.
    pub fn streams_opened(&self) -> usize {
        self.shared.lock().streams.len()
    }
}

impl Drop for ControlPlane {
    fn drop(&mut self) {
        for stream in &self.shared.lock().streams {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// One open event stream, which the test writes server-sent events into.
pub struct EventStream {
    shared: Arc<Shared>,
    index: usize,
}

impl EventStream {
    /// Writes `text` as one chunk, as uvicorn streams a response.
    fn write(&self, text: &str) {
        let state = self.shared.lock();
        let mut stream = &state.streams[self.index];
        let chunk = format!("{:x}\r\n{text}\r\n", text.len());
        // A closed stream is the test's own doing; what it writes is lost,
        // as it would be.
        let _ = stream
            .write_all(chunk.as_bytes())
            .and_then(|()| stream.flush());
    }

    /// An ordinary event: `id: <id>` and `data: <data>`.
    pub fn send(&self, id: u64, data: &Value) {
        self.write(&format!("id: {id}\ndata: {data}\n\n"));
    }

    /// A named event, as the control plane sends `worker_unavailable`.
    pub fn send_named(&self, event: &str, data: &Value) {
        self.write(&format!("event: {event}\ndata: {data}\n\n"));
    }

    /// An event with no `id:` line, as the control plane sends its own
    /// `projection` announcement: it moves no viewer's cursor.
    pub fn send_unnumbered(&self, data: &Value) {
        self.write(&format!("data: {data}\n\n"));
    }

    /// A comment line, as a keepalive is.
    pub fn comment(&self, text: &str) {
        self.write(&format!(": {text}\n\n"));
    }

    /// Ends the stream without its last chunk, as a dropped connection
    /// does.
    pub fn close(&self) {
        let _ = self.shared.lock().streams[self.index].shutdown(Shutdown::Both);
    }

    /// Whether the viewer closes its end of the stream within `within`: a
    /// read that finds the connection at its end. The viewer sends nothing
    /// after its request, so anything else is a stream still open.
    pub fn closed_within(&self, within: Duration) -> bool {
        let Ok(mut reader) = self.shared.lock().streams[self.index].try_clone() else {
            return true;
        };
        let deadline = Instant::now() + within;
        let mut buffer = [0; 64];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let _ = reader.set_read_timeout(Some(left));
            match reader.read(&mut buffer) {
                Ok(0) => return true,
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return false;
                }
                Err(_) => return true,
            }
        }
    }
}

// ----- serving -----------------------------------------------------------------------

/// Reads one request off `connection` and answers it, or holds it open as
/// an event stream.
fn serve(shared: &Shared, connection: TcpStream) {
    let Some(mut request) = read_request(&connection) else {
        return;
    };
    let path = request.path().to_string();
    let is_stream =
        request.method == "GET" && path.starts_with("/api/workers/") && path.ends_with("/events");
    let mut state = shared.lock();
    if is_stream {
        if let Some(refusal) = state.stream_refusal.clone() {
            request.answered = true;
            request.answered_at = Some(Instant::now());
            state.requests.push(request);
            shared.changed.notify_all();
            drop(state);
            write_answer(&connection, &refusal);
            return;
        }
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                    Cache-Control: no-cache\r\nTransfer-Encoding: chunked\r\n\r\n";
        let mut writer = &connection;
        if writer
            .write_all(head.as_bytes())
            .and_then(|()| writer.flush())
            .is_err()
        {
            return;
        }
        request.answered = true;
        request.answered_at = Some(Instant::now());
        state.requests.push(request);
        state.streams.push(connection);
        shared.changed.notify_all();
        return;
    }
    let key = (request.method.clone(), path);
    let answer = state
        .once
        .get_mut(&key)
        .and_then(VecDeque::pop_front)
        .or_else(|| take_where(&mut state, &request))
        .or_else(|| state.responders.get(&key).map(|respond| respond(&request)))
        .or_else(|| state.always.get(&key).cloned())
        .unwrap_or_else(|| Answer::status(404, json!({"detail": "Not Found"})));
    let index = state.requests.len();
    state.requests.push(request);
    shared.changed.notify_all();
    drop(state);
    if let Some(hold) = &answer.hold {
        hold.wait();
    }
    thread::sleep(answer.delay);
    write_answer(&connection, &answer);
    let mut state = shared.lock();
    state.requests[index].answered = true;
    state.requests[index].answered_at = Some(Instant::now());
    drop(state);
    shared.changed.notify_all();
}

/// The answer of the most specific `on_where` or `once_where` the request
/// matches, forgetting one given once.
fn take_where(state: &mut State, request: &Recorded) -> Option<Answer> {
    let query = request.query();
    let path = request.path();
    let best = state
        .wheres
        .iter()
        .enumerate()
        .filter(|(_, route)| {
            route.method == request.method
                && route.path == path
                && route.query.iter().all(|pair| query.contains(pair))
        })
        .max_by_key(|(index, route)| (route.query.len(), *index))
        .map(|(index, _)| index)?;
    let answer = state.wheres[best].answer.clone();
    if state.wheres[best].once {
        state.wheres.remove(best);
    }
    Some(answer)
}

/// Writes a JSON answer and lets the connection close.
fn write_answer(connection: &TcpStream, answer: &Answer) {
    let body = answer.body.to_string();
    let reason = match answer.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Status",
    };
    let text = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        answer.status,
        body.len()
    );
    let mut writer = connection;
    let _ = writer
        .write_all(text.as_bytes())
        .and_then(|()| writer.flush());
    let _ = connection.shutdown(Shutdown::Write);
}
