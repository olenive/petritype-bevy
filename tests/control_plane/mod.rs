//! A fake petritype-server control plane for `tests/remote_http.rs`: a
//! `TcpListener` on `127.0.0.1`, a minimal HTTP/1.1 reader, a router the
//! test scripts per method and path, a record of every request, and
//! server-sent event streams the test writes events into, closes, or has
//! refused.
//!
//! Every answer closes its connection (`Connection: close`), so each
//! request arrives on a connection of its own and is served on a thread of
//! its own: a slow answer holds up nothing else. A path with no script is
//! answered `404 {"detail": "Not Found"}`, as FastAPI answers one. An
//! event stream is sent in chunks, one per event, as uvicorn sends one.

#![cfg(feature = "http")]
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long a wait for a request or a stream may take before the test
/// fails.
const PATIENCE: Duration = Duration::from_secs(10);

/// One request the fake received.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// `GET`, `POST`.
    pub method: String,
    /// The path with its query, as sent.
    pub target: String,
    /// Every header, its name in lower case.
    pub headers: Vec<(String, String)>,
    /// The body, as text.
    pub body: String,
    /// Whether its answer has been written.
    pub answered: bool,
}

impl Recorded {
    /// A header's value, by its name in lower case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The path without its query.
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }

    /// The body as JSON, or `null`.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    /// Whether it is `method` on `path` (without the query).
    pub fn is(&self, method: &str, path: &str) -> bool {
        self.method == method && self.path() == path
    }
}

/// How the fake answers.
#[derive(Debug, Clone)]
pub struct Answer {
    /// The status code.
    pub status: u16,
    /// The JSON body.
    pub body: Value,
    /// How long to wait before answering.
    pub delay: Duration,
}

impl Answer {
    /// `200` with `body`.
    pub fn ok(body: Value) -> Self {
        Self::status(200, body)
    }

    /// `status` with `body`.
    pub fn status(status: u16, body: Value) -> Self {
        Self {
            status,
            body,
            delay: Duration::ZERO,
        }
    }

    /// The same answer, `delay` later.
    pub fn after(self, delay: Duration) -> Self {
        Self { delay, ..self }
    }
}

/// What the listener's threads and the test share.
#[derive(Default)]
struct State {
    /// The answer a route gets every time, by `(method, path)`.
    always: HashMap<(String, String), Answer>,
    /// Answers a route gets once each, before `always`.
    once: HashMap<(String, String), VecDeque<Answer>>,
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

    /// A comment line, as a keepalive is.
    pub fn comment(&self, text: &str) {
        self.write(&format!(": {text}\n\n"));
    }

    /// Ends the stream without its last chunk, as a dropped connection
    /// does.
    pub fn close(&self) {
        let _ = self.shared.lock().streams[self.index].shutdown(Shutdown::Both);
    }
}

// ----- the envelope ----------------------------------------------------------------

/// The worker's envelope around a net's event.
pub fn net_event(seq: u64, net_id: &str, kind: &str, data: Value, version: u64) -> Value {
    json!({
        "seq": seq, "scope": "net", "net_id": net_id, "kind": kind,
        "ts": "2026-10-05T12:00:00+00:00", "data": data,
        "marking_version": version, "running": false,
    })
}

/// The worker's envelope around one of its own events.
pub fn worker_event(seq: u64, kind: &str, data: Value) -> Value {
    json!({
        "seq": seq, "scope": "worker", "net_id": null, "kind": kind,
        "ts": "2026-10-05T12:00:00+00:00", "data": data,
        "marking_version": null, "running": null,
    })
}

/// The worker's `stream_gap` marker (`event_buffer.gap_marker`).
pub fn gap_marker(reason: &str, after: u64, current_seq: u64) -> Value {
    let seq = if reason == "restarted" { 0 } else { after };
    worker_event(
        seq,
        "stream_gap",
        json!({"reason": reason, "after": after, "current_seq": current_seq}),
    )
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
        .or_else(|| state.always.get(&key).cloned())
        .unwrap_or_else(|| Answer::status(404, json!({"detail": "Not Found"})));
    let index = state.requests.len();
    state.requests.push(request);
    shared.changed.notify_all();
    drop(state);
    thread::sleep(answer.delay);
    write_answer(&connection, &answer);
    shared.lock().requests[index].answered = true;
    shared.changed.notify_all();
}

/// The request line, the headers and a body by `Content-Length`.
fn read_request(connection: &TcpStream) -> Option<Recorded> {
    let mut reader = BufReader::new(connection);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_lowercase(), value.trim().to_string()));
    }
    let length: usize = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Recorded {
        method,
        target,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
        answered: false,
    })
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
