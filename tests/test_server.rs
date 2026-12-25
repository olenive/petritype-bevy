//! The stand-in for petritype-server behind the test page
//! (`examples/test_server`), started in process on free ports, with the
//! `http` feature only.
//!
//! These separate the stand-in's faults from the browser carrier's. The
//! desktop carrier, `HttpTransport` with the bearer token, drives it as a
//! browser would drive it with the cookie: every route the relay writes
//! comes back as the request line it came from, and a headless viewer goes
//! live, fires and runs the net. The rules a browser meets are checked over
//! plain sockets: the origin rule, sign-in and sign-out, the preflight, the
//! count of event streams, and the page's policy header, the stand-in's and
//! the one it serves the page alone under for a server outside it.

#![cfg(feature = "http")]

mod common;

/// The stand-in, as the example builds it; the tests use a part of it.
#[path = "../examples/test_server/stand_in/mod.rs"]
#[allow(dead_code)]
mod stand_in;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use common::*;
use petritype_bevy::{HttpTransport, RunMode, Stepper};
use stand_in::api::{BusyAnswer, COOKIE, EXPOSED};
use stand_in::{Config, Held, PageAlone, StandIn, WORKER_ID};

/// How long any one wait may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(10);

// ----- the stand-in ----------------------------------------------------------------

/// A page directory and a bundle directory of their own, with a page, a
/// script and a module of WebAssembly's magic number.
fn site(name: &str) -> (PathBuf, PathBuf) {
    static MADE: AtomicU64 = AtomicU64::new(0);
    // Cargo's directory for the tests' own files, under `target`.
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "petritype-test-page-{name}-{}-{}",
        std::process::id(),
        MADE.fetch_add(1, Ordering::Relaxed)
    ));
    let (page, bundle) = (root.join("page"), root.join("bundle"));
    std::fs::create_dir_all(&page).expect("a page directory");
    std::fs::create_dir_all(&bundle).expect("a bundle directory");
    std::fs::write(page.join("index.html"), "<!doctype html><p>test page</p>\n").expect("a page");
    std::fs::write(page.join("start.js"), "export {};\n").expect("a script");
    std::fs::write(bundle.join("browser_bg.wasm"), b"\0asm\x01\0\0\0").expect("a module");
    (page, bundle)
}

/// A stand-in holding `net`, on free ports, quiet but for its streams.
fn start_holding(net: Held, pace: Duration) -> StandIn {
    let (page_dir, bundle_dir) = site(net.name());
    StandIn::start(Config {
        page_port: 0,
        api_port: 0,
        page_dir,
        bundle_dir,
        net,
        token: Some("test_page_token".into()),
        pace,
        keepalive: Duration::from_millis(500),
        log: false,
        ..Config::default()
    })
    .expect("the stand-in starts")
}

fn start() -> StandIn {
    start_holding(Held::PostOffice, Duration::ZERO)
}

/// The API origin by its address, so that no name is looked up.
fn api_url(stand_in: &StandIn) -> String {
    format!("http://127.0.0.1:{}", stand_in.ports().1)
}

fn page_origin(stand_in: &StandIn) -> String {
    format!("http://localhost:{}", stand_in.ports().0)
}

fn net_path(stand_in: &StandIn, rest: &str) -> String {
    format!("/api/nets/{}{rest}", stand_in.net_id())
}

// ----- plain HTTP over a socket ----------------------------------------------------

/// An answer, read whole.
#[derive(Debug)]
struct Http {
    status: u16,
    /// Every header, its name in lower case.
    headers: Vec<(String, String)>,
    body: String,
}

impl Http {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

/// The request's head: its line, a `Host`, the headers given, and the
/// body's length.
fn head(method: &str, path: &str, port: u16, headers: &[(&str, &str)], body: &str) -> String {
    let mut text = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n");
    for (name, value) in headers {
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    text
}

/// Splits an answer's head into its status and headers.
fn read_head(text: &str) -> (u16, Vec<(String, String)>) {
    let mut lines = text.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .expect("a status line");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_lowercase(), value.trim().to_string()))
        .collect();
    (status, headers)
}

/// One request on a connection of its own, its answer read to the end.
fn exchange(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> Http {
    let mut connection = TcpStream::connect(("127.0.0.1", port)).expect("the stand-in listens");
    connection
        .set_read_timeout(Some(PATIENCE))
        .expect("a timeout");
    connection
        .write_all(format!("{}{body}", head(method, path, port, headers, body)).as_bytes())
        .expect("the request is written");
    let mut raw = Vec::new();
    connection
        .read_to_end(&mut raw)
        .expect("the answer is read");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("a head and a body");
    let (status, headers) = read_head(head);
    Http {
        status,
        headers,
        body: body.to_string(),
    }
}

/// An event stream held open: the socket, and the head of its answer.
struct OpenStream {
    connection: TcpStream,
    status: u16,
    headers: Vec<(String, String)>,
}

/// Opens the worker's event stream with `headers`, reading the answer's
/// head and leaving the socket open.
fn open_stream(stand_in: &StandIn, worker: &str, headers: &[(&str, &str)]) -> OpenStream {
    open_stream_after(stand_in, worker, 1_000_000_000_000, headers)
}

/// The same, from the cursor `after`.
fn open_stream_after(
    stand_in: &StandIn,
    worker: &str,
    after: u64,
    headers: &[(&str, &str)],
) -> OpenStream {
    let port = stand_in.ports().1;
    let path = format!("/api/workers/{worker}/events?after={after}&client=c-1");
    let mut connection = TcpStream::connect(("127.0.0.1", port)).expect("the stand-in listens");
    connection
        .set_read_timeout(Some(PATIENCE))
        .expect("a timeout");
    connection
        .write_all(head("GET", &path, port, headers, "").as_bytes())
        .expect("the request is written");
    let mut raw = Vec::new();
    let mut byte = [0; 1];
    while !raw.ends_with(b"\r\n\r\n") {
        let read = connection.read(&mut byte).expect("the head is read");
        assert_eq!(read, 1, "the head ended early: {raw:?}");
        raw.push(byte[0]);
    }
    let (status, headers) = read_head(&String::from_utf8_lossy(&raw));
    OpenStream {
        connection,
        status,
        headers,
    }
}

impl OpenStream {
    /// Reads the stream until `text` has come, failing after a while.
    fn read_until(&mut self, text: &str) -> String {
        let deadline = Instant::now() + PATIENCE;
        let mut seen = String::new();
        let mut buffer = [0; 4096];
        while !seen.contains(text) {
            assert!(Instant::now() < deadline, "no {text:?} in {seen}");
            match self.connection.read(&mut buffer) {
                Ok(0) => panic!("the stream ended before {text:?}: {seen}"),
                Ok(read) => seen.push_str(&String::from_utf8_lossy(&buffer[..read])),
                Err(error) => panic!("the stream failed before {text:?}: {error}; {seen}"),
            }
        }
        seen
    }
}

fn bearer() -> (&'static str, &'static str) {
    ("Authorization", "Bearer test_page_token")
}

/// Signs in, and the session cookie's `name=value`.
fn sign_in(stand_in: &StandIn) -> String {
    let answer = exchange(stand_in.ports().1, "GET", "/sign-in", &[], "");
    assert_eq!(answer.status, 303, "{answer:?}");
    let cookie = answer.header("set-cookie").expect("a cookie");
    cookie.split(';').next().expect("its value").to_string()
}

/// Waits until `done` holds, failing after a while.
#[track_caller]
fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < PATIENCE, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ----- the routes, both ways ---------------------------------------------------------

/// Every method the relay has a route for, with params of every shape it
/// carries: numbers, a nested id, a path of steps whose names hold `/` and
/// `#`, the empty path, a port, repeated places, a filter, a token, a
/// value and a value of `null`.
fn every_route() -> Vec<(&'static str, Value)> {
    let path = json!([{"place": "Depot/North", "token": "17", "net": "#cabin"}]);
    let filter = json!({"function": "equal", "key": "class", "value": "Bird"});
    vec![
        ("get_state", json!({})),
        ("get_state", json!({"token_limit": 5})),
        ("get_state", json!({"nested_id": "c-17", "token_limit": 0})),
        ("get_state", json!({"path": path})),
        ("get_state", json!({"path": []})),
        ("get_log", json!({"after": 3, "limit": 10})),
        ("get_log", json!({"after": 3, "nested_id": "c-17"})),
        ("get_token", json!({"id": "3"})),
        ("get_token", json!({"id": "7/8", "nested_id": "c-17"})),
        (
            "get_place_tokens",
            json!({"place": "Staging Area", "offset": 0, "limit": 200}),
        ),
        (
            "get_place_tokens",
            json!({"place": "Level 1", "port": "Lobby", "offset": 0, "limit": 200,
                   "nested_id": "c-17"}),
        ),
        (
            "distinct",
            json!({"key": "class", "places": ["Forest", "Wet Land"], "path": path}),
        ),
        (
            "distinct",
            json!({"key": "class", "places": [{"place": "Level 1", "port": "Lobby"}],
                   "nested_id": "c-17"}),
        ),
        (
            "query",
            json!({"filter": filter, "token_limit": 10, "nested_id": "c-17"}),
        ),
        (
            "query",
            json!({"filter": filter, "places": ["Forest"], "prefix": "Fo", "token_limit": 10}),
        ),
        ("set_filter", json!({"filter": filter, "nested_id": "c-17"})),
        (
            "set_filter",
            json!({"filter": filter, "places": ["Forest", {"place": "Level 1", "port": "Lobby"}],
                   "prefix": "Fo"}),
        ),
        ("set_filter", json!({"places": ["Forest"]})),
        ("set_filter", json!({})),
        ("step", json!({})),
        ("stop", json!({})),
        ("start", json!({})),
        ("reset", json!({})),
        ("inject", json!({"place": "Letters", "token": "Dear Bea"})),
        (
            "inject",
            json!({"place": "Posts", "port": "Inbox", "token": "Zed", "path": path}),
        ),
        // A saved net, with what it was built with, goes as it was given.
        (
            "inject",
            json!({"place": "Posts", "token": {
                "template": "Post", "marking": {"Inbox": []}, "params": {"slots": 3},
                "built_with": {"slots": 2}, "switched_on": {"Deliver": true},
                "stepping": {}}}),
        ),
        ("switch_on", json!({"transition": "Dispatch Truck"})),
        ("switch_off", json!({"transition": "Forge"})),
        ("press", json!({"control": "car", "value": "Taxi"})),
        ("press", json!({"control": "lights", "value": false})),
        ("press", json!({"control": "change", "value": null})),
    ]
}

/// The params as the relay sends them: a field given as `null` is absent.
fn without_nulls(params: &Value) -> Value {
    let fields = params.as_object().expect("an object");
    Value::Object(
        fields
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

#[test]
fn every_route_the_relay_writes_comes_back_as_the_request_line_it_came_from() {
    let stand_in = start();
    let mut transport =
        HttpTransport::connect(&api_url(&stand_in), stand_in.net_id(), "test_page_token");
    let routes = every_route();
    for (n, (method, params)) in routes.iter().enumerate() {
        let line = json!({"id": format!("r{n}"), "method": method, "params": params});
        transport.send(&line.to_string()).expect("sent");
    }
    // Every request is answered, whatever the runner made of it.
    let mut answered = HashSet::new();
    eventually("every answer", || {
        for line in transport.receive().expect("the transport lives") {
            let line: Value = serde_json::from_str(&line).expect("a JSON line");
            if let Some(id) = line["id"].as_str() {
                answered.insert(id.to_string());
            }
        }
        answered.len() == routes.len()
    });
    // The relay sends them side by side, so they come in any order.
    let mut routed = stand_in.routed();
    assert_eq!(routed.len(), routes.len(), "{routed:#?}");
    for (method, params) in &routes {
        let expected = without_nulls(params);
        let found = routed
            .iter()
            .position(|line| line.method == *method && line.params == expected)
            .unwrap_or_else(|| panic!("no {method} {expected} among {routed:#?}"));
        routed.remove(found);
    }
}

#[test]
fn a_filter_the_server_cannot_apply_or_without_a_client_is_refused_before_the_runner() {
    let stand_in = start();
    let port = stand_in.ports().1;
    let path = net_path(&stand_in, "/filter?client=c-1");
    let with_param = json!({"filter": {"function": "all_of", "filters": [
        {"function": "present", "key": "price"},
        {"function": "at_most", "key": "price", "parameter": "limit"}]}});
    let answer = exchange(port, "POST", &path, &[bearer()], &with_param.to_string());
    assert_eq!(answer.status, 422);
    assert_eq!(answer.json()["reason"], "invalid_params");
    let answer = exchange(
        port,
        "POST",
        &net_path(&stand_in, "/filter"),
        &[bearer()],
        "{}",
    );
    assert_eq!(answer.status, 422);
    assert!(stand_in.routed().is_empty(), "{:?}", stand_in.routed());
    // A refusal of the runner's own is `{detail, reason}` with its code.
    let answer = exchange(
        port,
        "GET",
        &net_path(&stand_in, "/tokens/99"),
        &[bearer()],
        "",
    );
    assert_eq!(answer.status, 404, "{answer:?}");
    assert_eq!(answer.json()["reason"], "unknown_token");
}

#[test]
fn the_version_1_routes_are_not_found() {
    let stand_in = start();
    let port = stand_in.ports().1;
    for (method, rest) in [
        ("GET", "/places/Letters/tokens?offset=0&limit=10"),
        ("POST", "/transitions/Deliver/disable"),
    ] {
        let answer = exchange(port, method, &net_path(&stand_in, rest), &[bearer()], "");
        assert_eq!(answer.status, 404, "{method} {rest}: {answer:?}");
    }
    assert!(stand_in.routed().is_empty(), "{:?}", stand_in.routed());
}

/// A net the account does not hold is refused as petritype-server refused
/// one on 25 November 2026: the row with the server's words alone, a route
/// under it with `net_not_found`, which the desktop viewer closes with. A
/// net whose id begins with the stand-in's is another net.
#[test]
fn a_net_the_account_does_not_hold_is_refused_as_the_server_refuses_it() {
    let stand_in = start();
    let port = stand_in.ports().1;
    let other = "00000000-0000-4000-8000-000000000000";
    let row = exchange(port, "GET", &format!("/api/nets/{other}"), &[bearer()], "");
    assert_eq!(row.status, 404, "{row:?}");
    assert_eq!(row.json(), json!({"detail": "Net not found"}));
    let longer = format!("{}0", stand_in.net_id());
    for (method, net, rest) in [
        ("GET", other, "/execution/state"),
        ("POST", other, "/execution/step"),
        ("GET", other, "/place-tokens?place=Letters"),
        ("GET", longer.as_str(), "/execution/state"),
    ] {
        let answer = exchange(
            port,
            method,
            &format!("/api/nets/{net}{rest}"),
            &[bearer()],
            "",
        );
        assert_eq!(answer.status, 404, "{method} {rest}: {answer:?}");
        assert_eq!(
            answer.json(),
            json!({"detail": format!("No net {net} belongs to this user."),
                   "reason": "net_not_found"})
        );
    }
    assert!(stand_in.routed().is_empty(), "{:?}", stand_in.routed());

    // The desktop viewer closes with the server's reason, or with the row's
    // refusal when the stream's thread reads it first.
    let mut app = headless(RemoteNet::connect_http(
        &api_url(&stand_in),
        other,
        stand_in.token(),
    ));
    let started = Instant::now();
    let reason = loop {
        update(&mut app);
        if let Phase::Closed(reason) = phase(&app) {
            break reason;
        }
        assert!(started.elapsed() < PATIENCE, "never closed");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(
        reason == format!("get_state failed: net_not_found: No net {other} belongs to this user.")
            || reason
                == format!(
                    r#"could not read net {other}: 404 Not Found: {{"detail":"Net not found"}}"#
                ),
        "{reason}"
    );
}

// ----- a busy net ----------------------------------------------------------------------

/// `POST /busy` with `query`, and its answer.
fn hook(stand_in: &StandIn, query: &str) -> Http {
    exchange(
        stand_in.ports().1,
        "POST",
        &format!("/busy?{query}"),
        &[],
        "",
    )
}

#[test]
fn the_busy_hook_answers_the_next_relayed_routes_net_busy_without_sending_them() {
    let stand_in = start();
    let port = stand_in.ports().1;
    let state = net_path(&stand_in, "/execution/state");
    let set = hook(&stand_in, "answer=net_busy&count=2");
    assert_eq!(set.status, 200, "{set:?}");
    assert_eq!(set.json(), json!({"answer": "net_busy", "left": 2}));
    // The hook needs no sign-in, and is no route of the server's.
    let read = exchange(port, "GET", "/busy", &[], "");
    assert_eq!(read.json(), json!({"answer": "net_busy", "left": 2}));
    // The net's row and the filter route are the control plane's own, and
    // the event stream is no relayed route: none of them is counted.
    let row = exchange(port, "GET", &net_path(&stand_in, ""), &[bearer()], "");
    assert_eq!(row.status, 200);
    let filter = exchange(
        port,
        "POST",
        &net_path(&stand_in, "/filter?client=c-1"),
        &[bearer()],
        "{}",
    );
    assert_eq!(filter.status, 200, "{filter:?}");
    let mut stream = open_stream(&stand_in, WORKER_ID, &[bearer()]);
    assert_eq!(stream.status, 200);
    stream.read_until("\"current_seq\"");
    assert_eq!(stand_in.busy_left(), 2);
    let routed = stand_in.routed().len();
    for left in [1, 0] {
        let answer = exchange(port, "GET", &state, &[bearer()], "");
        assert_eq!(answer.status, 503, "{answer:?}");
        assert_eq!(answer.json()["reason"], "net_busy");
        assert!(
            answer.json()["detail"]
                .as_str()
                .is_some_and(|detail| !detail.is_empty())
        );
        assert_eq!(stand_in.busy_left(), left);
    }
    assert_eq!(stand_in.routed().len(), routed, "not sent to the runner");
    let answer = exchange(port, "GET", &state, &[bearer()], "");
    assert_eq!(answer.status, 200, "{answer:?}");
    assert_eq!(
        exchange(port, "GET", "/busy", &[], "").json(),
        json!({"answer": null, "left": 0})
    );
    // A count of 0 ends it; an answer the hook does not know is refused.
    hook(&stand_in, "answer=timeout&count=5");
    assert_eq!(hook(&stand_in, "answer=timeout&count=0").json()["left"], 0);
    assert_eq!(exchange(port, "GET", &state, &[bearer()], "").status, 200);
    assert_eq!(hook(&stand_in, "answer=asleep&count=1").status, 422);
    assert_eq!(hook(&stand_in, "answer=net_busy").status, 422);
}

#[test]
fn a_route_the_busy_hook_answers_timeout_goes_on_and_its_effect_arrives_on_the_stream() {
    let stand_in = start();
    let port = stand_in.ports().1;
    let mut stream = open_stream(&stand_in, WORKER_ID, &[bearer()]);
    stream.read_until("\"current_seq\"");
    stand_in.set_busy(BusyAnswer::Timeout, 1);
    let step = net_path(&stand_in, "/execution/step");
    let asked = Instant::now();
    let answer = exchange(port, "POST", &step, &[bearer()], "");
    assert_eq!(answer.status, 504, "{answer:?}");
    assert_eq!(answer.json()["reason"], "timeout");
    // Answered at once, before the runner has the step.
    assert!(
        asked.elapsed() < Duration::from_millis(250),
        "{:?}",
        asked.elapsed()
    );
    // The runner took it a moment after: the letter is delivered, and the
    // stream says so.
    stream.read_until("\"kind\":\"landed\"");
    assert!(
        stand_in
            .routed()
            .iter()
            .any(|routed| routed.method == "step"),
        "{:?}",
        stand_in.routed()
    );
    let state = exchange(
        port,
        "GET",
        &net_path(&stand_in, "/execution/state"),
        &[bearer()],
        "",
    )
    .json();
    assert_eq!(state["marking"]["places"]["Letters"]["count"], 0, "{state}");
}

#[test]
fn a_step_while_a_step_is_in_progress_is_refused_409_with_no_reason_and_reaches_no_runner() {
    let stand_in = start();
    let port = stand_in.ports().1;
    let mut stream = open_stream(&stand_in, WORKER_ID, &[bearer()]);
    stream.read_until("\"current_seq\"");
    // The first step is answered `timeout` and goes on: it reaches the
    // runner a second later, and is in progress until the runner answers.
    stand_in.set_busy(BusyAnswer::Timeout, 2);
    let step = net_path(&stand_in, "/execution/step");
    let first = exchange(port, "POST", &step, &[bearer()], "");
    assert_eq!(first.status, 504, "{first:?}");
    // A second step meanwhile is refused at once, in the control plane's
    // words and with no reason; the hook does not count it, and the runner
    // never has it.
    let second = exchange(port, "POST", &step, &[bearer()], "");
    assert_eq!(second.status, 409, "{second:?}");
    assert_eq!(
        second.json(),
        json!({"detail": "A step is already in progress for this net"})
    );
    assert_eq!(stand_in.busy_left(), 1);
    // Once the first step has landed, a step goes again.
    stream.read_until("\"kind\":\"landed\"");
    stand_in.set_busy(BusyAnswer::Timeout, 0);
    eventually("the first step to be over", || {
        exchange(port, "POST", &step, &[bearer()], "").status == 200
    });
    let steps = stand_in
        .routed()
        .iter()
        .filter(|routed| routed.method == "step")
        .count();
    assert_eq!(steps, 2, "{:?}", stand_in.routed());
}

// ----- the desktop viewer against it ------------------------------------------------

/// A headless viewer on the stand-in over the desktop's carrier.
fn viewer_on(stand_in: &StandIn) -> App {
    headless(RemoteNet::connect_http(
        &api_url(stand_in),
        stand_in.net_id(),
        stand_in.token(),
    ))
}

/// Updates the app, napping between updates, until `done` holds.
#[track_caller]
fn wait_for(app: &mut App, what: &str, mut done: impl FnMut(&mut App) -> bool) {
    let started = Instant::now();
    loop {
        update(app);
        if done(app) {
            return;
        }
        let closed = matches!(phase(app), Phase::Closed(_));
        assert!(
            !closed && started.elapsed() < PATIENCE,
            "waiting for {what}: phase {:?}, log {:?}",
            phase(app),
            remote(app).log().collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

const LETTERS: PlaceId = PlaceId::new(0);

/// The stand-in holds `bakery` on a simulated clock that stands still at
/// 06:00: the desktop viewer draws its timed transitions waiting for the
/// clock, and, the server having no route for `advance` or
/// `set_clock_rate`, its connection moves no clock, so the clock's
/// controls are not offered.
#[test]
fn the_desktop_viewer_draws_bakery_waiting_for_a_clock_the_relay_cannot_move() {
    let stand_in = start_holding(Held::Bakery, Duration::ZERO);
    let mut app = viewer_on(&stand_in);
    wait_for(&mut app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });
    assert!(!remote(&app).moves_clock(), "a relay moves no clock");
    let names = read(&mut app, |view| {
        view.transitions()
            .into_iter()
            .map(|summary| summary.name)
            .collect::<Vec<_>>()
    });
    let states: Vec<(String, TransitionState)> = (0..names.len())
        .map(|i| {
            let id = TransitionId::new(i as u32);
            (names[i].clone(), transition_state(&mut app, id))
        })
        .collect();
    for (name, state) in &states {
        let wanted = if ["Rise", "Stir", "Open"].contains(&name.as_str()) {
            TransitionState::Waiting
        } else {
            TransitionState::Idle
        };
        assert_eq!(*state, wanted, "{name}: {states:?}");
    }
}

#[test]
fn the_desktop_viewer_goes_live_on_post_office_and_a_fire_delivers_the_letter() {
    let stand_in = start();
    let mut app = viewer_on(&stand_in);
    wait_for(&mut app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });
    let places = read(&mut app, |view| {
        view.places()
            .into_iter()
            .map(|place| (place.name, place.count))
            .collect::<Vec<_>>()
    });
    assert_eq!(
        places,
        [
            ("Letters".to_string(), 1),
            ("Forgeries".to_string(), 1),
            ("Posts".to_string(), 2)
        ]
    );
    assert_eq!(remote(&app).runtime(), Some("rust"));
    eventually("the event stream", || stand_in.counts().open == 1);

    app.world_mut().resource_mut::<Stepper>().request_fire();
    wait_for(&mut app, "the letter to go and the Fire to end", |app| {
        read(app, |view| view.count(LETTERS)) == 0
            && read(app, |view| view.counts().landed) == 1
            && FirePhase::of(app.world().resource::<Stepper>()) == FirePhase::Ready
    });
    // Delivered into the front post's inbox, its port: the posts stay.
    let posts = read(&mut app, |view| view.places()[2].count);
    assert_eq!(posts, 2);
}

#[test]
fn the_desktop_viewer_waits_out_a_busy_net_and_lets_go_of_a_fire_it_did_not_answer() {
    let stand_in = start();
    // The first state is refused once: the viewer says so, and asks again
    // five seconds later by its clock.
    stand_in.set_busy(BusyAnswer::NetBusy, 1);
    let mut app = viewer_on(&stand_in);
    wait_for(&mut app, "the refusal", |app| remote(app).busy().is_some());
    assert_eq!(remote(&app).status(), "syncing, the net is busy");
    wait_for(&mut app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });
    assert_eq!(remote(&app).status(), "live");
    eventually("the event stream", || stand_in.counts().open == 1);
    // A `fire` answered `timeout`: the stepper is let go, and the letter
    // arrives on the stream as the firing goes on.
    stand_in.set_busy(BusyAnswer::Timeout, 1);
    app.world_mut().resource_mut::<Stepper>().request_fire();
    wait_for(&mut app, "the letter to go", |app| {
        read(app, |view| view.count(LETTERS)) == 0
            && FirePhase::of(app.world().resource::<Stepper>()) == FirePhase::Ready
    });
    assert_eq!(remote(&app).busy(), None, "the event ended the words");
    let fires = stand_in
        .routed()
        .iter()
        .filter(|routed| routed.method == "fire")
        .count();
    assert_eq!(fires, 1, "not sent again");
}

#[test]
fn the_desktop_viewer_starts_and_stops_the_traffic_light() {
    let stand_in = start_holding(Held::TrafficLight, Duration::from_millis(20));
    let mut app = viewer_on(&stand_in);
    wait_for(&mut app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    wait_for(&mut app, "the light to change three times", |app| {
        read(app, |view| view.counts().landed) >= 3 && remote(app).running()
    });
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
    wait_for(&mut app, "the light to stop", |app| !remote(app).running());
    // One firing may still be on its way home when `stop` is answered.
    let mut last = read(&mut app, |view| view.counts().landed);
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(150));
        for _ in 0..5 {
            update(&mut app);
        }
        let now = read(&mut app, |view| view.counts().landed);
        if now == last {
            break;
        }
        last = now;
    }
    std::thread::sleep(Duration::from_millis(200));
    for _ in 0..5 {
        update(&mut app);
    }
    assert_eq!(
        read(&mut app, |view| view.counts().landed),
        last,
        "it stopped"
    );
    assert_eq!(phase(&app), Phase::Live);
}

// ----- the rules a browser meets --------------------------------------------------------

#[test]
fn sign_in_sets_an_http_only_cookie_and_sign_out_ends_the_session() {
    let stand_in = start();
    let port = stand_in.ports().1;
    let row = net_path(&stand_in, "");
    // Nothing signed in.
    let answer = exchange(port, "GET", &row, &[], "");
    assert_eq!(answer.status, 401);
    assert_eq!(answer.json(), json!({"detail": "Not authenticated"}));
    let made_up = format!("{COOKIE}=0123456789abcdef");
    assert_eq!(
        exchange(port, "GET", &row, &[("Cookie", &made_up)], "").status,
        401
    );
    let stream = open_stream(&stand_in, WORKER_ID, &[]);
    assert_eq!(stream.status, 401);

    // Sign-in sends the browser back to the page it came from, on a
    // configured page origin only.
    let back = format!("{}/test-page/?api=x&net=y", page_origin(&stand_in));
    let encoded: String = back
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect();
    let answer = exchange(port, "GET", &format!("/sign-in?return={encoded}"), &[], "");
    assert_eq!(answer.status, 303);
    assert_eq!(answer.header("location"), Some(back.as_str()));
    let set = answer.header("set-cookie").expect("a cookie");
    assert!(set.starts_with(&format!("{COOKIE}=")), "{set}");
    assert!(
        set.contains("; HttpOnly") && set.contains("; SameSite=Lax"),
        "{set}"
    );
    assert!(!set.contains("Secure"), "{set}");
    let elsewhere = exchange(
        port,
        "GET",
        "/sign-in?return=http%3A%2F%2Fevil.example%2F",
        &[],
        "",
    );
    assert_eq!(
        elsewhere.header("location"),
        Some(format!("{}/", page_origin(&stand_in)).as_str())
    );

    let cookie = set.split(';').next().expect("its value").to_string();
    let answer = exchange(port, "GET", &row, &[("Cookie", &cookie)], "");
    assert_eq!(answer.status, 200, "{answer:?}");
    assert_eq!(answer.json()["worker_id"], WORKER_ID);
    let other = format!("theme=dark; {cookie}; lang=en");
    assert_eq!(
        exchange(port, "GET", &row, &[("Cookie", &other)], "").status,
        200
    );
    let mut stream = open_stream(&stand_in, WORKER_ID, &[("Cookie", &cookie)]);
    assert_eq!(stream.status, 200);
    stream.read_until("\"kind\":\"stream_gap\"");
    drop(stream);

    // Signed out, the cookie the browser may still hold is refused.
    let answer = exchange(port, "GET", "/sign-out", &[("Cookie", &cookie)], "");
    assert_eq!(answer.status, 303);
    assert!(
        answer
            .header("set-cookie")
            .is_some_and(|set| set.contains("Max-Age=0"))
    );
    assert_eq!(
        exchange(port, "GET", &row, &[("Cookie", &cookie)], "").status,
        401
    );
    assert_eq!(
        exchange(
            port,
            "POST",
            &net_path(&stand_in, "/execution/stop"),
            &[("Cookie", &cookie), ("Origin", &page_origin(&stand_in))],
            ""
        )
        .status,
        401
    );
    // The token still signs in.
    assert_eq!(exchange(port, "GET", &row, &[bearer()], "").status, 200);
}

#[test]
fn the_cross_site_experiment_sets_a_secure_cookie_for_every_site() {
    let (page_dir, bundle_dir) = site("cross-site");
    let stand_in = StandIn::start(Config {
        page_port: 0,
        api_port: 0,
        page_dir,
        bundle_dir,
        cross_site_cookie: true,
        log: false,
        ..Config::default()
    })
    .expect("the stand-in starts");
    let answer = exchange(stand_in.ports().1, "GET", "/sign-in", &[], "");
    let set = answer.header("set-cookie").expect("a cookie");
    assert!(
        set.contains("; HttpOnly") && set.contains("; SameSite=None; Secure"),
        "{set}"
    );
}

#[test]
fn a_change_with_the_cookie_from_a_foreign_origin_is_refused_before_any_route() {
    let stand_in = start();
    let (page_port, port) = stand_in.ports();
    let cookie = sign_in(&stand_in);
    let stop = net_path(&stand_in, "/execution/stop");
    let post = |headers: &[(&str, &str)]| {
        let mut all = vec![("Cookie", cookie.as_str())];
        all.extend_from_slice(headers);
        exchange(port, "POST", &stop, &all, "")
    };
    let page_by_name = page_origin(&stand_in);
    let page_by_address = format!("http://127.0.0.1:{page_port}");
    let own = format!("http://localhost:{port}");
    for allowed in [&page_by_name, &page_by_address, &own] {
        let answer = post(&[("Origin", allowed.as_str())]);
        assert_eq!(answer.status, 200, "{allowed}: {answer:?}");
    }
    let answer = post(&[("Origin", &page_by_name)]);
    assert_eq!(
        answer.header("access-control-allow-origin"),
        Some(page_by_name.as_str())
    );
    assert_eq!(
        answer.header("access-control-allow-credentials"),
        Some("true")
    );
    assert_eq!(
        answer.header("access-control-expose-headers"),
        Some(EXPOSED)
    );
    let routed = stand_in.routed().len();
    for refused in [
        vec![("Origin", "http://evil.example")],
        vec![("Origin", "null")],
        vec![
            ("Origin", page_by_name.as_str()),
            ("Origin", "http://evil.example"),
        ],
        vec![
            ("Origin", page_by_name.as_str()),
            ("Origin", page_by_name.as_str()),
        ],
        vec![("Sec-Fetch-Site", "cross-site")],
        vec![("Origin", "http://localhost:1")],
    ] {
        let answer = post(&refused);
        assert_eq!(answer.status, 403, "{refused:?}: {answer:?}");
        assert_eq!(answer.header("access-control-allow-origin"), None);
    }
    assert_eq!(
        stand_in.routed().len(),
        routed,
        "no refused request was routed"
    );
    // No Origin and a browser saying same-site, or saying nothing, as a
    // tool does: allowed.
    assert_eq!(post(&[("Sec-Fetch-Site", "same-site")]).status, 200);
    assert_eq!(post(&[]).status, 200);
    // The rule is the cookie's: a token from anywhere, and a read with the
    // cookie from anywhere, are not refused by it.
    let answer = exchange(
        port,
        "POST",
        &stop,
        &[bearer(), ("Origin", "http://evil.example")],
        "",
    );
    assert_eq!(answer.status, 200);
    let state = net_path(&stand_in, "/execution/state");
    let answer = exchange(
        port,
        "GET",
        &state,
        &[("Cookie", &cookie), ("Origin", "http://evil.example")],
        "",
    );
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("access-control-allow-origin"), None);
}

#[test]
fn a_preflight_is_answered_for_any_method_and_header_before_sign_in() {
    let stand_in = start();
    let port = stand_in.ports().1;
    let origin = page_origin(&stand_in);
    let path = net_path(&stand_in, "/inject");
    for (method, headers) in [
        ("POST", "content-type"),
        ("DELETE", "content-type, x-made-up, accept"),
    ] {
        let answer = exchange(
            port,
            "OPTIONS",
            &path,
            &[
                ("Origin", &origin),
                ("Access-Control-Request-Method", method),
                ("Access-Control-Request-Headers", headers),
            ],
            "",
        );
        assert_eq!(answer.status, 204, "{answer:?}");
        assert_eq!(
            answer.header("access-control-allow-origin"),
            Some(origin.as_str())
        );
        assert_eq!(
            answer.header("access-control-allow-credentials"),
            Some("true")
        );
        assert_eq!(answer.header("access-control-allow-methods"), Some(method));
        assert_eq!(answer.header("access-control-allow-headers"), Some(headers));
    }
    // From an origin not configured: no.
    let answer = exchange(
        port,
        "OPTIONS",
        &path,
        &[
            ("Origin", "http://evil.example"),
            ("Access-Control-Request-Method", "POST"),
        ],
        "",
    );
    assert_eq!(answer.status, 403);
    assert_eq!(answer.header("access-control-allow-origin"), None);
    // A refused sign-in carries the cross-origin headers, so that a page
    // can read its status.
    let answer = exchange(
        port,
        "GET",
        &net_path(&stand_in, ""),
        &[("Origin", &origin)],
        "",
    );
    assert_eq!(answer.status, 401);
    assert_eq!(
        answer.header("access-control-allow-origin"),
        Some(origin.as_str())
    );
}

#[test]
fn the_twenty_fifth_stream_is_refused_and_a_closed_socket_frees_its_slot() {
    let stand_in = start();
    let port = stand_in.ports().1;
    let mut streams: Vec<OpenStream> = (0..24)
        .map(|_| open_stream(&stand_in, WORKER_ID, &[bearer()]))
        .collect();
    for stream in &streams {
        assert_eq!(stream.status, 200);
        assert!(
            stream
                .headers
                .iter()
                .any(|(name, value)| name == "content-type" && value == "text/event-stream")
        );
    }
    assert_eq!(stand_in.counts().open, 24);
    let refused = open_stream(&stand_in, WORKER_ID, &[bearer()]);
    assert_eq!(refused.status, 429);
    let counts = exchange(port, "GET", "/streams", &[], "").json();
    assert_eq!(
        (
            counts["open"].clone(),
            counts["refused"].clone(),
            counts["limit"].clone()
        ),
        (json!(24), json!(1), json!(24))
    );
    // A socket that closes is counted closed at once, not at the next
    // keepalive.
    let closed_at = Instant::now();
    drop(streams.pop());
    eventually("the closed stream to be counted", || {
        stand_in.counts().open == 23
    });
    assert!(
        closed_at.elapsed() < Duration::from_millis(400),
        "{:?}",
        closed_at.elapsed()
    );
    let mut again = open_stream(&stand_in, WORKER_ID, &[bearer()]);
    assert_eq!(again.status, 200);
    // Each event reaches every stream; a quiet one hears keepalives.
    again.read_until(": keepalive");
    exchange(
        port,
        "POST",
        &net_path(&stand_in, "/execution/step"),
        &[bearer()],
        "",
    );
    again.read_until("\"kind\":\"landed\"");
    streams[0].read_until("\"kind\":\"landed\"");
    drop(streams);
    drop(again);
    eventually("every stream to be counted closed", || {
        stand_in.counts().open == 0
    });
    let counts = stand_in.counts();
    assert_eq!((counts.opened, counts.closed, counts.refused), (25, 25, 1));
    // A worker that is not this one: 404, before any count.
    let other = open_stream(&stand_in, "another-worker", &[bearer()]);
    assert_eq!(other.status, 404);
    assert_eq!(stand_in.counts().opened, 25);
}

#[test]
fn a_reconnect_resumes_from_its_cursor_and_the_first_connection_is_told_where_the_sequence_is() {
    let stand_in = start();
    let port = stand_in.ports().1;
    let mut first = open_stream(&stand_in, WORKER_ID, &[bearer()]);
    let opening = first.read_until("\"current_seq\"");
    assert!(opening.contains("\"kind\":\"projection\""), "{opening}");
    assert!(opening.contains("\"reason\":\"restarted\""), "{opening}");
    // One firing at a time: Deliver first, then Forge.
    let fire = net_path(&stand_in, "/execution/fire");
    exchange(port, "POST", &fire, &[bearer()], "");
    let seen = first.read_until("\"kind\":\"landed\"");
    let seq: u64 = seen
        .lines()
        .filter_map(|line| line.strip_prefix("id: "))
        .filter_map(|id| id.parse().ok())
        .max()
        .expect("numbered events");
    drop(first);
    exchange(port, "POST", &fire, &[bearer()], "");
    // From the cursor: what followed it, without a marker.
    let mut again = open_stream_after(&stand_in, WORKER_ID, seq, &[bearer()]);
    assert_eq!(again.status, 200);
    // Forge took the forgery and the encapsulated post, whose ledger refused
    // it.
    let seen = again.read_until("\"kind\":\"failed\"");
    assert!(!seen.contains("stream_gap"), "{seen}");
    assert!(!seen.contains(&format!("id: {seq}\n")), "{seen}");
    assert!(seen.contains(&format!("id: {}\n", seq + 1)), "{seen}");
}

/// Every event of the net says whether it runs with how often that has
/// changed (protocol §4), in its data and on the envelope around it. A
/// `stop` is told by its answer alone, and the heartbeat after it says the
/// stamp that answer gave, and the loaded net's marking stamp though a net
/// inside, whose own is another, was read last.
#[test]
fn every_event_carries_the_stamps_and_a_heartbeat_says_a_stop_the_stream_did_not() {
    let stand_in = start_holding(Held::PostOffice, Duration::from_secs(3600));
    let port = stand_in.ports().1;
    let mut stream = open_stream(&stand_in, stand_in::WORKER_ID, &[bearer()]);
    stream.read_until("stream_gap");
    let ask = |method: &str, path: &str| {
        let answer = exchange(port, method, &net_path(&stand_in, path), &[bearer()], "");
        assert_eq!(answer.status, 200, "{answer:?}");
        answer.json()
    };
    let runs = |answer: &Value| (answer["running"].clone(), answer["running_stamp"].clone());
    let started = ask("POST", "/execution/start");
    assert_eq!(runs(&started), (json!(true), json!(1)));
    let stopped = ask("POST", "/execution/stop");
    assert_eq!(runs(&stopped), (json!(false), json!(2)));
    // At rest: a read lands what has returned.
    let mut whole = Value::Null;
    eventually("the firing's landing", || {
        whole = ask("GET", "/execution/state");
        whole["progress"]["counts"]["launched"] == whole["progress"]["counts"]["landed"]
    });
    let post = &whole["marking"]["places"]["Posts"]["tokens"][0]["nets"][0]["nested_id"];
    let post = post.as_str().expect("the post's nested id");
    let inside = ask("GET", &format!("/execution/state?nested_id={post}"));
    assert_ne!(inside["marking_stamp"], whole["marking_stamp"]);

    // Two heartbeats: the second is written after that read.
    let mut seen = String::new();
    for _ in 0..2 {
        seen += &stream.read_until("\"kind\":\"heartbeat\"");
        seen += &stream.read_until("\n\n");
    }
    let events: Vec<Value> = seen
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str(data).ok())
        .filter(|event: &Value| event["scope"] == "net" && event["seq"] != 0)
        .collect();
    for event in &events {
        for said in ["marking_stamp", "running", "running_stamp"] {
            assert!(!event[said].is_null(), "{said}: {event}");
            assert_eq!(event[said], event["data"][said], "{said}: {event}");
        }
    }
    let beat = events
        .iter()
        .rfind(|event| event["kind"] == "heartbeat")
        .expect("a heartbeat");
    assert_eq!(runs(beat), runs(&stopped));
    assert_eq!(beat["marking_stamp"], whole["marking_stamp"], "{beat}");
}

#[test]
fn a_page_answer_carries_the_policy_with_a_fresh_nonce_and_no_isolation_header() {
    let stand_in = start();
    let port = stand_in.ports().0;
    let api = stand_in.api_origin();
    assert_eq!(api, format!("http://localhost:{}", stand_in.ports().1));
    let nonce = |answer: &Http| -> String {
        let policy = answer.header("content-security-policy").expect("a policy");
        let nonce = policy
            .split("'nonce-")
            .nth(1)
            .and_then(|rest| rest.split('\'').next())
            .expect("a nonce")
            .to_string();
        assert_eq!(policy, stand_in::page::policy(&api, &nonce));
        nonce
    };
    let page = exchange(port, "GET", "/", &[], "");
    assert_eq!(page.status, 200);
    assert_eq!(
        page.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(page.body, "<!doctype html><p>test page</p>\n");
    for header in [
        "cross-origin-opener-policy",
        "cross-origin-embedder-policy",
        "cross-origin-resource-policy",
    ] {
        assert_eq!(page.header(header), None, "{header}");
    }
    let script = exchange(port, "GET", "/start.js", &[], "");
    assert_eq!(
        script.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    let module = exchange(port, "GET", "/bundle/browser_bg.wasm", &[], "");
    assert_eq!(module.header("content-type"), Some("application/wasm"));
    let missing = exchange(port, "GET", "/../Cargo.toml", &[], "");
    assert_eq!(missing.status, 404);
    let refused = exchange(port, "POST", "/", &[], "");
    assert_eq!(refused.status, 405);
    let nonces: HashSet<String> = [&page, &script, &module, &missing, &refused]
        .into_iter()
        .map(nonce)
        .collect();
    assert_eq!(nonces.len(), 5, "a nonce fresh on every answer");
    // From the browser's cache.
    let tag = page.header("etag").expect("an entity tag");
    let cached = exchange(port, "GET", "/", &[("If-None-Match", tag)], "");
    assert_eq!(cached.status, 304);
    assert!(cached.body.is_empty());
    nonce(&cached);
}

// ----- the page alone, for a server outside the stand-in -------------------------------

#[test]
fn an_outside_api_origin_is_http_or_https_a_host_and_a_port_with_no_path() {
    for (given, read) in [
        ("http://localhost:8000", "http://localhost:8000"),
        ("http://localhost:8000/", "http://localhost:8000"),
        (
            "https://api.petritype.example",
            "https://api.petritype.example",
        ),
        ("http://127.0.0.1:8000", "http://127.0.0.1:8000"),
        ("http://[::1]:8000", "http://[::1]:8000"),
    ] {
        assert_eq!(
            stand_in::outside_origin(given).as_deref(),
            Some(read),
            "{given}"
        );
    }
    for refused in [
        "localhost:8000",
        "ftp://localhost:8000",
        "http://",
        "http://localhost:8000/api",
        "http://localhost:8000?x=1",
        "http://user@localhost:8000",
        "http://localhost:",
        "http://localhost:0",
        "http://localhost:99999",
        "http://local host:8000",
    ] {
        assert_eq!(stand_in::outside_origin(refused), None, "{refused}");
    }
}

#[test]
fn for_an_outside_server_the_page_alone_is_served_under_a_policy_that_names_it() {
    let outside = "http://localhost:8000";
    // The test page itself, and a port the stand-in's API would take,
    // free a moment ago.
    let page_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("web/test-page");
    let (_, bundle_dir) = site("outside");
    let api_port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port();
    let config = Config {
        page_port: 0,
        api_port,
        page_dir,
        bundle_dir,
        net_id: "net-on-the-server".into(),
        log: false,
        outside_api: Some(outside.into()),
        ..Config::default()
    };
    let page = PageAlone::start(&config, outside).expect("the page is served");
    let port = page.port();
    assert_eq!(page.api_origin(), outside);
    assert_eq!(
        page.page_url(),
        format!("http://localhost:{port}/?api={outside}&net=net-on-the-server&outside=1")
    );

    // The policy names the outside origin where the stand-in's API origin
    // stands otherwise, and no other.
    let answer = exchange(port, "GET", "/", &[], "");
    assert_eq!(answer.status, 200);
    let policy = answer.header("content-security-policy").expect("a policy");
    let nonce = policy
        .split("'nonce-")
        .nth(1)
        .and_then(|rest| rest.split('\'').next())
        .expect("a nonce");
    assert_eq!(policy, stand_in::page::policy(outside, nonce));
    assert!(
        policy.contains("connect-src 'self' http://localhost:8000 ws://localhost:8000;"),
        "{policy}"
    );
    let origins: HashSet<&str> = policy
        .split([' ', ';'])
        .filter(|word| word.contains("://"))
        .collect();
    assert_eq!(
        origins,
        HashSet::from(["http://localhost:8000", "ws://localhost:8000"])
    );

    // No API of the stand-in's: nothing listens on its port, and the page's
    // origin answers none of its routes, sign-in among them.
    assert!(
        TcpStream::connect(("127.0.0.1", api_port)).is_err(),
        "something listens on the stand-in's API port"
    );
    for path in [
        "/sign-in",
        "/sign-out",
        "/streams",
        "/busy",
        "/api/nets/net-on-the-server/execution/state",
    ] {
        let answer = exchange(port, "GET", path, &[("Origin", outside)], "");
        assert_eq!(answer.status, 404, "{path}");
        assert_eq!(answer.header("access-control-allow-origin"), None, "{path}");
    }
    // Nor does the page name one: the page and its script hold no origin
    // of their own, and take the API from the address.
    for path in ["/", "/start.js"] {
        let body = exchange(port, "GET", path, &[], "").body;
        for host in ["localhost:", "127.0.0.1:"] {
            assert!(!body.contains(host), "{path} names {host}");
        }
    }
}
