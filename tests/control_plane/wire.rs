//! What the fake control plane of `tests/remote_http.rs` and the stand-in
//! of `examples/test_server` share: a request read off a socket, with the
//! helpers that read its query and body, and the shapes of the server's
//! answers and of the worker's envelope around an event.
//!
//! The request reader is minimal HTTP/1.1: a request line, headers, and a
//! body by `Content-Length`, nothing chunked. The shapes are the server's
//! (`petritype_server/execution/proxy.py`, `projected_reads.py`,
//! `projected_stream.py`, and its tests `test_relay_inner_nets.py` and
//! `test_relay_projection.py`).

use std::io::{BufRead, BufReader, Read};
use std::net::TcpStream;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// One request received.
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
    /// When it arrived.
    pub at: Instant,
    /// When its answer was written.
    pub answered_at: Option<Instant>,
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

    /// The query's parameters in order, percent-decoded.
    pub fn query(&self) -> Vec<(String, String)> {
        let Some((_, query)) = self.target.split_once('?') else {
            return Vec::new();
        };
        query
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                (decode(key), decode(value))
            })
            .collect()
    }

    /// The first value of a query parameter, decoded.
    pub fn param(&self, name: &str) -> Option<String> {
        self.query()
            .into_iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    }

    /// Every value of a repeated query parameter, decoded, in order.
    pub fn params(&self, name: &str) -> Vec<String> {
        self.query()
            .into_iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value)
            .collect()
    }
}

/// `%XX` decoded, as a query parameter is read.
pub fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// How a route is answered: a status and a JSON body, once its hold is
/// open, after a delay.
#[derive(Debug, Clone)]
pub struct Answer {
    /// The status code.
    pub status: u16,
    /// The JSON body.
    pub body: Value,
    /// What the answer waits for before it is written, if anything.
    pub hold: Option<Hold>,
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
            hold: None,
            delay: Duration::ZERO,
        }
    }

    /// The same answer, `delay` later.
    pub fn after(self, delay: Duration) -> Self {
        Self { delay, ..self }
    }

    /// The same answer, written only once `hold` is open: the test says
    /// when it comes, whatever else takes how long.
    pub fn held(self, hold: &Hold) -> Self {
        Self {
            hold: Some(hold.clone()),
            ..self
        }
    }
}

/// Shut until the test opens it; clones are the same hold.
#[derive(Debug, Clone, Default)]
pub struct Hold(Arc<(Mutex<bool>, Condvar)>);

impl Hold {
    /// Opens it, for every answer waiting at it and every one to come.
    pub fn open(&self) {
        let (open, changed) = &*self.0;
        *open.lock().unwrap_or_else(PoisonError::into_inner) = true;
        changed.notify_all();
    }

    /// Waits until it is open.
    pub fn wait(&self) {
        let (open, changed) = &*self.0;
        let mut open = open.lock().unwrap_or_else(PoisonError::into_inner);
        while !*open {
            open = changed.wait(open).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

// ----- the envelope ----------------------------------------------------------------

/// The worker's envelope around a net's event.
pub fn net_event(seq: u64, net_id: &str, kind: &str, data: Value, version: u64) -> Value {
    json!({
        "seq": seq, "scope": "net", "net_id": net_id, "kind": kind,
        "ts": "2026-10-05T12:00:00+00:00", "data": data,
        "marking_stamp": version, "running": false, "running_stamp": 0,
    })
}

/// The worker's envelope around one of its own events.
pub fn worker_event(seq: u64, kind: &str, data: Value) -> Value {
    json!({
        "seq": seq, "scope": "worker", "net_id": null, "kind": kind,
        "ts": "2026-10-05T12:00:00+00:00", "data": data,
        "marking_stamp": null, "running": null, "running_stamp": null,
    })
}

/// The worker's envelope around a `nested` notification (protocol §12.4):
/// the inner net's `method` and `params` whole inside `event`, the wrapper
/// and the envelope at the loaded net's `version`, which it does not move.
pub fn nested_event(
    seq: u64,
    net_id: &str,
    (path, nested_id): (Value, &str),
    (method, params): (&str, Value),
    version: u64,
) -> Value {
    net_event(
        seq,
        net_id,
        "nested",
        json!({"path": path, "nested_id": nested_id,
               "event": {"method": method, "params": params},
               "marking_stamp": version, "running": false, "running_stamp": 0}),
        version,
    )
}

/// The control plane's `projection` announcement, which a stream opened
/// with `?client=` begins with, one per net
/// (`projected_stream.announcements`): seq 0, no versions, `filters` every
/// projection the relay holds for the client on the net, each the members
/// `set_filter` gave it (`filter`, `places`, `prefix`, an object in
/// `held`), with `nested_id` beside them for an inner net, the net's own
/// first; empty when it holds none.
pub fn projection_event(net_id: &str, held: &[(Option<&str>, Value)]) -> Value {
    let filters: Vec<Value> = held
        .iter()
        .map(|(nested_id, members)| {
            let mut entry = members.clone();
            if let Some(nested_id) = nested_id {
                entry["nested_id"] = json!(nested_id);
            }
            entry
        })
        .collect();
    json!({
        "seq": 0, "scope": "net", "net_id": net_id, "notebook_id": null, "kind": "projection",
        "ts": "2026-10-14T12:00:00+00:00", "data": {"net_id": net_id, "filters": filters},
        "marking_stamp": null, "running": null, "running_stamp": null,
    })
}

/// The filter route as the control plane answers it
/// (`projected_reads.set_client_filter`, `proxy.filter_for_client`):
/// without `?client=`, or with a filter that names a net parameter, in
/// `all_of` too, `422 invalid_params`, in the server's words; otherwise
/// `{marking_stamp}` of the net, `version`.
pub fn filter_route(request: &Recorded, version: u64) -> Answer {
    let refuse =
        |detail: String| Answer::status(422, json!({"detail": detail, "reason": "invalid_params"}));
    if request
        .param("client")
        .is_none_or(|client| client.is_empty())
    {
        return refuse(
            "a filter belongs to a client: give ?client= with the id the client sends on its \
             stream and its reads"
                .to_string(),
        );
    }
    let body = request.json();
    let mut named: Vec<String> = Vec::new();
    naming_a_parameter(&body["filter"], &mut named);
    if !named.is_empty() {
        return refuse(format!(
            "a client's filter is applied by the relay, which projects by values only; the \
             filter on {} names a net parameter",
            named.join(", ")
        ));
    }
    Answer::ok(json!({"marking_stamp": version}))
}

/// The keys, as `'key'`, of every comparison in `filter` that names a net
/// parameter, `all_of` searched.
fn naming_a_parameter(filter: &Value, named: &mut Vec<String>) {
    if filter
        .get("parameter")
        .is_some_and(|parameter| !parameter.is_null())
        && let Some(key) = filter["key"].as_str()
    {
        named.push(format!("'{key}'"));
    }
    for inner in filter["filters"].as_array().into_iter().flatten() {
        naming_a_parameter(inner, named);
    }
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

// ----- reading a request ------------------------------------------------------------

/// The request line, the headers and a body by `Content-Length`.
pub fn read_request(connection: &TcpStream) -> Option<Recorded> {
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
        at: Instant::now(),
        answered_at: None,
    })
}
