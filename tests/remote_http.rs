//! A net on a petritype-server worker, headless: the remote source over
//! `HttpTransport` against a fake control plane (`tests/control_plane`),
//! with the `http` feature only.
//!
//! Every app here runs `MinimalPlugins` plus `MirrorPlugin`, with frames
//! stepped by hand as in `tests/remote.rs`, while the transport's threads
//! talk to the fake over real sockets; so every wait polls `update` with a
//! short nap, for ten seconds at most. The states and notifications are the
//! Python-shaped ones of `tests/common`, carried in the worker's envelope,
//! but for the inner nets' (a Rust-shaped transit city whose bus holds a
//! cabin, as in `tests/nested.rs`) and the projection's (a small keyed zoo,
//! as in `tests/keys.rs`, through a filter the fake keeps per client as the
//! relay does). After every update the token entities must be the mirror's
//! tokens. The last two tests run against a real server, and only when
//! `PETRITYPE_SERVER_URL`, `PETRITYPE_NET_ID` and `PETRITYPE_TOKEN` are set.

#![cfg(feature = "http")]

mod common;
mod control_plane;

use std::collections::HashMap;
use std::time::Instant;

use common::*;
use control_plane::{
    Answer, ControlPlane, EventStream, Hold, Recorded, filter_route, gap_marker, nested_event,
    net_event, projection_event, worker_event,
};
use petritype::control::{Action, ControlKind, Value as ControlValue};
use petritype::{Filter, Parameter, Query};
use petritype_bevy::{
    HttpTransport, InnerStatus, InnerWindows, NetEvents, OpenInnerWindow, OuterNotes, PressAnswer,
    PressStatus, ResetNet, RunMode, SidePanel, Stepper, TokenFilter,
};

const NET: &str = "6f1c2d4e-8a90-4b1c-9d2e-3f4a5b6c7d8e";
const OTHER_NET: &str = "11111111-2222-4333-8444-555555555555";
const WORKER: &str = "0b7e5a3c-1d2f-4e6a-8b9c-0d1e2f3a4b5c";
const TOKEN: &str = "petri_pat_0123456789abcdef";
/// The cursor a first connection asks with.
const SKIP_REPLAY: u64 = 1_000_000_000_000;
/// The worker's sequence when a test connects, which the marker on the
/// first connection seeds the cursor with.
const START_SEQ: u64 = 100;
/// How long any one wait may take before the test fails.
const PATIENCE: Duration = Duration::from_secs(10);
/// The sleep between two updates: the transport's threads run meanwhile.
const NAP: Duration = Duration::from_millis(5);

fn net_path(rest: &str) -> String {
    format!("/api/nets/{NET}{rest}")
}

fn events_path() -> String {
    format!("/api/workers/{WORKER}/events")
}

fn bearer() -> String {
    format!("Bearer {TOKEN}")
}

/// The net's row, as `GET /api/nets/{id}` answers it.
fn net_row() -> Value {
    json!({"id": NET, "definition_name": "parcel_distribution",
           "instance_name": "parcels", "load_state": "loaded", "worker_id": WORKER,
           "user_id": "someone"})
}

// ----- what the app sent and received ----------------------------------------------

/// Every line the app sent to the transport and received from it.
#[derive(Debug, Clone, Default)]
struct Lines {
    sent: Arc<Mutex<Vec<String>>>,
    received: Arc<Mutex<Vec<String>>>,
}

impl Lines {
    fn received(&self) -> Vec<Value> {
        let received = self.received.lock().expect("not poisoned");
        received
            .iter()
            .map(|line| serde_json::from_str(line).expect("a JSON line"))
            .collect()
    }

    /// The id of the last request of `method` sent.
    #[track_caller]
    fn id_of(&self, method: &str) -> String {
        let sent = self.sent.lock().expect("not poisoned");
        sent.iter()
            .rev()
            .map(|line| serde_json::from_str::<Value>(line).expect("a JSON line"))
            .find(|request| request["method"] == method)
            .and_then(|request| request["id"].as_str().map(str::to_string))
            .unwrap_or_else(|| panic!("no `{method}` was sent"))
    }

    /// Where the answer to `id` is among the lines received.
    fn answer_at(&self, id: &str) -> Option<usize> {
        self.received().iter().position(|line| line["id"] == id)
    }

    /// The error answering `id`, once it has been received.
    fn error_for(&self, id: &str) -> Option<Value> {
        self.received()
            .into_iter()
            .find(|line| line["id"] == id && line.get("error").is_some())
            .map(|line| line["error"].clone())
    }

    /// Where the first `method` notification is among the lines received.
    fn notification_at(&self, method: &str) -> Option<usize> {
        self.received()
            .iter()
            .position(|line| line.get("id").is_none() && line["method"] == method)
    }

    fn methods_received(&self) -> Vec<String> {
        self.received()
            .iter()
            .filter_map(|line| line["method"].as_str().map(str::to_string))
            .collect()
    }
}

/// A transport that records every line through it, and is otherwise the
/// one it wraps.
struct Recording<T> {
    inner: T,
    lines: Lines,
}

impl<T: Transport> Transport for Recording<T> {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        self.lines
            .sent
            .lock()
            .expect("not poisoned")
            .push(line.to_string());
        self.inner.send(line)
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        let lines = self.inner.receive()?;
        self.lines
            .received
            .lock()
            .expect("not poisoned")
            .extend(lines.iter().cloned());
        Ok(lines)
    }

    fn stderr(&mut self) -> Vec<String> {
        self.inner.stderr()
    }

    fn skips_handshake(&self) -> bool {
        self.inner.skips_handshake()
    }

    fn addresses_inner_nets(&self) -> bool {
        self.inner.addresses_inner_nets()
    }

    fn sets_filters(&self) -> bool {
        self.inner.sets_filters()
    }

    fn keeps_order(&self) -> bool {
        self.inner.keeps_order()
    }
}

// ----- the app ---------------------------------------------------------------------

/// The fake answers the net's row.
fn serve_net(cp: &ControlPlane) {
    cp.on("GET", &format!("/api/nets/{NET}"), Answer::ok(net_row()));
}

/// An app connected to the fake, recording its lines. The net name and
/// load parameters given are ignored, as there is no `load`.
fn app_on(cp: &ControlPlane) -> (App, Lines) {
    let lines = Lines::default();
    // The trailing slash is the transport's to drop.
    let transport = HttpTransport::connect(&format!("{}/", cp.url()), NET, TOKEN);
    let remote = RemoteNet::connect(
        Recording {
            inner: transport,
            lines: lines.clone(),
        },
        Some("a net that is not there"),
        json!({"ignored": true}),
    );
    (headless(remote), lines)
}

/// Updates the app, napping between updates, until `done` holds. Fails
/// after ten seconds, or as soon as the connection closes when that is
/// not what is awaited.
#[track_caller]
fn wait_for(app: &mut App, what: &str, mut done: impl FnMut(&mut App) -> bool) {
    let started = Instant::now();
    loop {
        update(app);
        if done(app) {
            return;
        }
        let closed = matches!(phase(app), Phase::Closed(_));
        if closed || started.elapsed() > PATIENCE {
            panic!(
                "{} waiting for {what}: phase {:?}, stepper {:?}, log {:?}",
                if closed { "closed" } else { "timed out" },
                phase(app),
                fire_phase(app),
                remote(app).log().collect::<Vec<_>>(),
            );
        }
        std::thread::sleep(NAP);
    }
}

/// Some frames, napping between them.
fn idle(app: &mut App, frames: usize) {
    for _ in 0..frames {
        update(app);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn fire_phase(app: &App) -> FirePhase {
    FirePhase::of(app.world().resource::<Stepper>())
}

fn request_fire(app: &mut App) {
    app.world_mut().resource_mut::<Stepper>().request_fire();
}

fn mode(app: &App) -> RunMode {
    *app.world().resource::<RunMode>()
}

fn select(app: &mut App, selection: Selection) {
    *app.world_mut().resource_mut::<Selection>() = selection;
}

fn remote_mut(app: &mut App) -> Mut<'_, RemoteNet> {
    app.world_mut().resource_mut::<RemoteNet>()
}

/// Whole-state fetches in this generation.
fn sync(app: &App) -> u64 {
    match epoch(app) {
        Some(Epoch::Remote { sync, .. }) => sync,
        _ => 0,
    }
}

fn version(app: &mut App) -> u64 {
    read(app, |view| view.version())
}

fn logged(app: &App, text: &str) -> bool {
    remote(app).log().any(|line| line == text)
}

fn gaps_logged(app: &App) -> Vec<String> {
    remote(app)
        .log()
        .filter(|line| line.starts_with("stream gap"))
        .map(str::to_string)
        .collect()
}

/// A client id is a UUID's form, version 4.
#[track_caller]
fn assert_uuid(id: &str) {
    let lengths: Vec<usize> = id.split('-').map(str::len).collect();
    assert_eq!(lengths, [8, 4, 4, 4, 12], "{id}");
    assert!(
        id.chars().all(|c| c == '-' || c.is_ascii_hexdigit()),
        "{id}"
    );
    assert_eq!(id.as_bytes()[14], b'4', "{id}");
}

/// Updates the app until its first event stream is open, and answers it
/// as the worker answers a connection that skips the replay: with the
/// marker saying where its sequence is, [`START_SEQ`]. Until the marker
/// the viewer reads no state.
#[track_caller]
fn first_stream(cp: &ControlPlane, app: &mut App) -> EventStream {
    wait_for(app, "the event stream to open", |_| cp.streams_opened() > 0);
    let stream = cp.wait_stream(0);
    stream.send(0, &gap_marker("restarted", SKIP_REPLAY, START_SEQ));
    stream
}

/// A fake serving `state` and an app gone live on it, its event stream
/// open and its cursor seeded at [`START_SEQ`] by the worker's marker.
struct Rig {
    cp: ControlPlane,
    app: App,
    lines: Lines,
    stream: EventStream,
    /// The client id the transport minted, from its event stream.
    client: String,
    /// The last sequence number sent.
    seq: u64,
    /// The last marking stamp sent.
    version: u64,
}

impl Rig {
    fn live(state: Value) -> Rig {
        let version = state["marking_stamp"].as_u64().expect("a version");
        let cp = ControlPlane::start();
        serve_net(&cp);
        cp.on("GET", &net_path("/execution/state"), Answer::ok(state));
        let (mut app, lines) = app_on(&cp);
        // The first connection asks to skip the replay, and the worker's
        // answer is a marker saying where its sequence is.
        let stream = first_stream(&cp, &mut app);
        wait_for(&mut app, "the connection to go live", |app| {
            phase(app) == Phase::Live
        });
        let client = cp
            .wait_request("the event stream", |r| r.path() == events_path())
            .param("client")
            .expect("a client id");
        Rig {
            cp,
            app,
            lines,
            stream,
            client,
            seq: START_SEQ,
            version,
        }
    }

    /// One of the net's events, its envelope stamped with the version in
    /// `data` or else the last one sent.
    fn event(&mut self, kind: &str, data: Value) {
        self.event_of(NET, kind, data);
    }

    /// An event of another net on the same worker.
    fn event_of(&mut self, net: &str, kind: &str, data: Value) {
        self.seq += 1;
        let version = data["marking_stamp"].as_u64().unwrap_or(self.version);
        if net == NET {
            self.version = version;
        }
        self.stream
            .send(self.seq, &net_event(self.seq, net, kind, data, version));
    }

    /// One of the worker's own events.
    fn worker(&mut self, kind: &str, data: Value) {
        self.seq += 1;
        self.stream
            .send(self.seq, &worker_event(self.seq, kind, data));
    }

    #[track_caller]
    fn wait(&mut self, what: &str, done: impl FnMut(&mut App) -> bool) {
        wait_for(&mut self.app, what, done);
    }

    /// Updates the app until the fake has seen a request that `matches`,
    /// for a request the app sends from a system.
    #[track_caller]
    fn wait_request(&mut self, what: &str, matches: impl Fn(&Recorded) -> bool) -> Recorded {
        let cp = &self.cp;
        let mut found = None;
        wait_for(&mut self.app, what, |_| {
            found = cp.requests().into_iter().find(|r| matches(r));
            found.is_some()
        });
        found.expect("found")
    }
}

/// Sort's launch as firing `firing`, taking parcel `token`.
fn launched(firing: u64, token: u64, version: u64) -> Value {
    json!({"firing": firing, "transition": "Sort", "launched_at": "2026-12-08T10:00:00.000Z",
           "tokens": [{"arc": "parcel", "place": "Receiving", "id": token.to_string(),
                       "does": "take"}],
           "marking_stamp": version, "running": false, "running_stamp": 0})
}

/// Sort's landing of firing `firing`: parcel `from` passed on as `made`.
fn landed(firing: u64, made: u64, from: u64, version: u64) -> Value {
    json!({"firing": firing, "transition": "Sort",
           "produced": [{"arc": "parcel", "place": "Sorting", "id": made.to_string(),
                         "label": parcel(from)}],
           "duration_ms": 0.5, "marking_stamp": version, "running": false, "running_stamp": 0})
}

/// The answer to a `fire`, written at launch (protocol §6.3): the firings
/// of Sort it launched, none ended yet; none when nothing could launch.
fn fire_answer(firings: &[u64], version: u64) -> Answer {
    let firings: Vec<Value> = firings
        .iter()
        .map(|firing| json!({"firing": firing, "transition": "Sort"}))
        .collect();
    Answer::ok(
        json!({"firings": firings, "marking_stamp": version, "running": false, "running_stamp": 0}),
    )
}

// ----- going live --------------------------------------------------------------------

#[test]
fn going_live_reads_the_net_row_opens_the_stream_and_fetches_the_state() {
    let cp = ControlPlane::start();
    serve_net(&cp);
    cp.on(
        "GET",
        &net_path("/execution/state"),
        Answer::ok(python_state(1)),
    );
    let (mut app, lines) = app_on(&cp);
    assert_eq!(phase(&app), Phase::Syncing, "no handshake to wait for");
    // The state is read once the stream's marker has come, and not before:
    // an event between the two would be lost.
    wait_for(&mut app, "the event stream to open", |_| {
        cp.streams_opened() > 0
    });
    idle(&mut app, 10);
    assert_eq!(cp.count("GET", &net_path("/execution/state")), 0);
    assert_eq!(phase(&app), Phase::Syncing);
    cp.wait_stream(0)
        .send(0, &gap_marker("restarted", SKIP_REPLAY, START_SEQ));
    wait_for(&mut app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });

    let row = cp.wait_request("the net's row", |r| {
        r.is("GET", &format!("/api/nets/{NET}"))
    });
    assert_eq!(row.header("authorization"), Some(bearer().as_str()));
    let stream = cp.wait_request("the event stream", |r| r.path() == events_path());
    // The stream carries the client id the transport minted, under which
    // the server keeps this connection's filters.
    let client = stream.param("client").expect("a client id");
    assert_uuid(&client);
    assert_eq!(
        stream.target,
        format!("{}?after={SKIP_REPLAY}&client={client}", events_path())
    );
    assert_eq!(stream.header("authorization"), Some(bearer().as_str()));
    assert_eq!(stream.header("accept"), Some("text/event-stream"));
    let state = cp.wait_request("the state", |r| r.is("GET", &net_path("/execution/state")));
    assert_eq!(
        state.target,
        net_path(&format!("/execution/state?client={client}")),
        "no token limit, the client id alone"
    );
    assert_eq!(state.header("authorization"), Some(bearer().as_str()));

    // No describe, no load: three routes and nothing else.
    let routes: HashSet<String> = cp
        .requests()
        .iter()
        .map(|r| format!("{} {}", r.method, r.path()))
        .collect();
    let expected: HashSet<String> = [
        format!("GET /api/nets/{NET}"),
        format!("GET {}", events_path()),
        format!("GET {}", net_path("/execution/state")),
    ]
    .into_iter()
    .collect();
    assert_eq!(routes, expected);
    let sent = lines.sent.lock().expect("not poisoned").clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains(r#""method":"get_state""#), "{sent:?}");

    assert_eq!(remote(&app).runtime(), Some("python"));
    assert_eq!(remote(&app).runtime_version(), None);
    assert_eq!(remote(&app).net_name(), Some("parcel-distribution"));
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 1,
            sync: 1
        })
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=7).map(token).collect::<Vec<_>>()
    );
    assert_eq!(token_entities(&mut app).len(), 7);
    assert_mirror_exact(&mut app);
}

/// A reset made on the server in the moments between the viewer's start
/// and its stream reaching the worker, as seen once on the server on 25
/// November 2026: the stream skips the replay, so the `reloaded` that went
/// out before the worker's marker never comes on it, and a state read
/// before the marker would hold the old generation for good. The state is
/// read after the marker, and is the new one.
#[test]
fn a_reset_before_the_stream_reaches_the_worker_is_in_the_state_read_after_it() {
    let cp = ControlPlane::start();
    serve_net(&cp);
    let state = net_path("/execution/state");
    // The generation the net is in when the viewer starts: two parcels
    // sorted.
    let mut sorted = python_state_with(1, 4, 3..=7, 5);
    sorted["marking"]["places"]["Sorting"] = json!({"count": 2, "tokens": [
        {"id": "8", "label": parcel(1)}, {"id": "9", "label": parcel(2)}]});
    cp.on("GET", &state, Answer::ok(sorted));
    let (mut app, _lines) = app_on(&cp);
    // The stream opens, and the worker has not yet answered it: time for a
    // state read, were one sent, to go and come back.
    wait_for(&mut app, "the event stream to open", |_| {
        cp.streams_opened() > 0
    });
    let stream = cp.wait_stream(0);
    idle(&mut app, 20);
    // The net is reset on the server by another hand: a new generation, the
    // version where it was, as a Python net keeps it. Its `reloaded` goes
    // out to the streams the worker holds, and this one is not yet among
    // them.
    cp.on("GET", &state, Answer::ok(python_state_with(2, 4, 1..=7, 7)));
    // The worker reaches the stream: its marker, after the reset.
    stream.send(0, &gap_marker("restarted", SKIP_REPLAY, START_SEQ));
    wait_for(&mut app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });
    idle(&mut app, 10);
    assert_eq!(
        epoch(&app),
        Some(Epoch::Remote {
            generation: 2,
            sync: 1
        })
    );
    assert_eq!(
        tokens_of(&mut app, RECEIVING),
        (1..=7).map(token).collect::<Vec<_>>()
    );
    assert!(tokens_of(&mut app, SORTING).is_empty());
    assert_eq!(
        cp.count("GET", &state),
        1,
        "one state, read after the marker"
    );
    assert_mirror_exact(&mut app);
}

#[test]
fn a_relayed_state_of_another_protocol_version_closes_the_connection() {
    // No `describe` over HTTP: the state says the version, and a worker
    // whose net speaks version 1 is refused, saying which version it speaks
    // and which this viewer needs.
    let cp = ControlPlane::start();
    serve_net(&cp);
    let mut state = python_state(1);
    state["protocol_version"] = json!(2);
    cp.on("GET", &net_path("/execution/state"), Answer::ok(state));
    let (mut app, _lines) = app_on(&cp);
    first_stream(&cp, &mut app);
    let started = Instant::now();
    while !matches!(phase(&app), Phase::Closed(_)) {
        assert!(
            started.elapsed() < PATIENCE,
            "never closed: {:?}",
            phase(&app)
        );
        update(&mut app);
        std::thread::sleep(NAP);
    }
    assert_eq!(
        phase(&app),
        Phase::Closed(
            "the runtime speaks protocol version 2, and this viewer needs version 4".into()
        )
    );
    assert!(
        app.world().resource::<ViewIndex>().places.is_empty(),
        "nothing is drawn"
    );
}

// ----- notifications -----------------------------------------------------------------

#[test]
fn a_launched_and_landed_pair_over_the_stream_moves_tokens_and_the_version() {
    let mut rig = Rig::live(python_state(1));
    rig.event("launched", launched(1, 1, 1));
    rig.wait("the launch", |app| version(app) == 1);
    assert_eq!(
        transition_state(&mut rig.app, SORT),
        TransitionState::Running
    );
    assert!(token_view(&mut rig.app, token(1)).is_none());

    rig.event("landed", landed(1, 8, 1, 2));
    rig.wait("the landing", |app| version(app) == 2);
    assert_eq!(tokens_of(&mut rig.app, SORTING), [token(8)]);
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        (2..=7).map(token).collect::<Vec<_>>()
    );
    assert_eq!(read(&mut rig.app, |view| view.counts().landed), 1);
    assert_eq!(read(&mut rig.app, |view| view.in_flight_count()), 0);
    assert_eq!(sync(&rig.app), 1, "no resync");
    assert_eq!(rig.cp.count("GET", &net_path("/execution/state")), 1);
}

#[test]
fn a_notification_the_state_already_reflects_is_ignored() {
    let mut rig = Rig::live(python_state_with(1, 5, 1..=7, 7));
    // A relay can deliver these after the state that reflects them.
    rig.event("launched", launched(1, 1, 5));
    rig.event("launched", launched(2, 2, 3));
    // And then the next one, which applies.
    rig.event("launched", launched(3, 3, 6));
    rig.wait("the next version", |app| version(app) == 6);
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        [1, 2, 4, 5, 6, 7].map(token)
    );
    assert_eq!(sync(&rig.app), 1, "no resync");
    assert_eq!(rig.cp.count("GET", &net_path("/execution/state")), 1);
    assert!(gaps_logged(&rig.app).is_empty());
}

#[test]
fn the_hosts_own_events_and_other_nets_are_kept_apart() {
    let mut rig = Rig::live(python_state(1));
    rig.event("subprocess_output", json!({"text": "sorting parcel 1"}));
    rig.event("memory_stats", json!({"rss_mb": 120}));
    rig.event("log", json!({"text": "a host log line"}));
    rig.worker("log", json!({"text": "worker: a line of its own"}));
    rig.worker("memory_stats", json!({"rss_mb": 900}));
    rig.event_of(OTHER_NET, "launched", launched(1, 2, 1));
    rig.event("launched", launched(1, 1, 1));
    rig.wait("the net's own launch", |app| version(app) == 1);

    assert_eq!(
        remote(&rig.app).log().collect::<Vec<_>>(),
        ["sorting parcel 1"]
    );
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        (2..=7).map(token).collect::<Vec<_>>(),
        "the other net's launch did not touch this one"
    );
    assert_eq!(rig.lines.methods_received(), ["launched"]);
    assert_eq!(sync(&rig.app), 1);
}

// ----- the hold rule -------------------------------------------------------------------

/// Over a relay a `fire`'s answer, written at launch, comes on its own
/// connection and may overtake the stream: it is held until the stream has
/// brought its launch, then handed over, and the landing that follows on
/// the stream ends the Fire. The lines reach the viewer in the order a pipe
/// gives them: the launch, the answer, then the landing of a firing whose
/// transition function ran on a thread. A Fire names no transition, so its
/// request has no body.
#[test]
fn a_fire_answer_that_overtakes_its_notifications_waits_for_them() {
    let mut rig = Rig::live(python_state(1));
    let fire = net_path("/execution/fire");
    rig.cp.on("POST", &fire, fire_answer(&[1], 1));
    request_fire(&mut rig.app);
    update(&mut rig.app);
    assert_eq!(fire_phase(&rig.app), FirePhase::Requested);
    let sent = rig.cp.wait_answered("POST", &fire, 1);
    assert_eq!(sent.body, "", "no transition, no wait: no body");
    let id = rig.lines.id_of("fire");

    // The answer is in and its launch is not: it waits.
    idle(&mut rig.app, 30);
    assert_eq!(fire_phase(&rig.app), FirePhase::Requested);
    assert_eq!(rig.lines.answer_at(&id), None, "the answer is held");

    rig.event("launched", launched(1, 1, 1));
    let mut seen = vec![FirePhase::Requested];
    let mut record = |app: &mut App| {
        let now = fire_phase(app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        now
    };
    rig.wait("the firing drawn running", |app| {
        record(app) == FirePhase::Running(SORT)
    });
    rig.event("landed", landed(1, 8, 1, 2));
    rig.wait("the Fire to finish", |app| record(app) == FirePhase::Ready);
    assert!(seen.contains(&FirePhase::Absorbing(SORT)), "{seen:?}");
    assert!(seen.contains(&FirePhase::Settling(SORT)), "{seen:?}");
    assert_eq!(read(&mut rig.app, |view| view.counts().landed), 1);
    assert_eq!(sync(&rig.app), 1, "no resync");
    assert!(gaps_logged(&rig.app).is_empty());
    // The order a pipe gives: the launch, the answer, then the landing.
    let launch = rig.lines.notification_at("launched").expect("launched");
    let answer = rig.lines.answer_at(&id).expect("the answer");
    let landing = rig.lines.notification_at("landed").expect("landed");
    assert!(
        launch < answer && answer < landing,
        "{launch} {answer} {landing}"
    );

    // An answer whose launch never comes is handed over at the limit, so a
    // dead stream cannot wedge the controls.
    rig.cp.on("POST", &fire, fire_answer(&[2], 3));
    request_fire(&mut rig.app);
    update(&mut rig.app);
    rig.cp.wait_answered("POST", &fire, 2);
    let answered = Instant::now();
    let id = rig.lines.id_of("fire");
    let lines = rig.lines.clone();
    rig.wait("the held answer", |_| lines.answer_at(&id).is_some());
    let held = answered.elapsed();
    assert!(
        held >= Duration::from_millis(1500) && held < Duration::from_secs(3),
        "held for {held:?}"
    );
    rig.wait("the stepper", |app| fire_phase(app) == FirePhase::Ready);
}

#[test]
fn an_answer_that_changed_nothing_is_not_held_on_a_quiet_stream() {
    // No event of the net comes on the stream: only the state's answer has
    // said where the net is.
    let mut rig = Rig::live(python_state_with(1, 7, 1..=7, 7));
    rig.cp.on(
        "POST",
        &net_path("/execution/stop"),
        Answer::ok(
            json!({"status": "stopped", "marking_stamp": 7, "running": false, "running_stamp": 0}),
        ),
    );
    rig.cp.on(
        "POST",
        &net_path("/enable"),
        Answer::ok(json!({"marking_stamp": 7})),
    );
    rig.cp
        .on("POST", &net_path("/execution/fire"), fire_answer(&[], 7));
    let asks = [
        ("stop", json!({}), "/execution/stop"),
        ("switch_on", json!({"transition": "Sort"}), "/enable"),
    ];
    for (method, params, path) in asks {
        let id = remote_mut(&mut rig.app)
            .request(method, params)
            .expect("sent");
        rig.cp.wait_answered("POST", &net_path(path), 1);
        let answered = Instant::now();
        let lines = rig.lines.clone();
        rig.wait("the answer", |_| lines.answer_at(&id).is_some());
        let took = answered.elapsed();
        assert!(
            took < Duration::from_millis(500),
            "`{method}` took {took:?}"
        );
    }

    // A Fire that launched nothing.
    request_fire(&mut rig.app);
    update(&mut rig.app);
    assert_eq!(fire_phase(&rig.app), FirePhase::Requested);
    rig.cp
        .wait_answered("POST", &net_path("/execution/fire"), 1);
    let answered = Instant::now();
    rig.wait("the stepper", |app| fire_phase(app) == FirePhase::Ready);
    let took = answered.elapsed();
    assert!(took < Duration::from_millis(500), "`fire` took {took:?}");
    assert!(rig.lines.methods_received().is_empty(), "no notifications");
}

#[test]
fn the_hold_follows_versions_that_start_over() {
    // Live at a high version, which the stream says too.
    let mut rig = Rig::live(python_state_with(1, 50, 1..=7, 7));
    rig.event(
        "enabled",
        json!({"transitions": {"Sort": {"enabling_degree": 1, "waiting_for_free_token": false,
                                        "firable": true, "waiting_for_thread": false}},
               "marking_stamp": 50, "running": false, "running_stamp": 0}),
    );
    // The net is loaded again on the server's page: a new process, whose
    // versions start over.
    rig.cp.on(
        "GET",
        &net_path("/execution/state"),
        Answer::ok(python_state_with(2, 1, 1..=7, 7)),
    );
    rig.event(
        "reloaded",
        json!({"generation": 2, "reason": "load", "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    rig.wait("the reloaded net", |app| {
        remote(app).generation() == 2 && phase(app) == Phase::Live
    });
    assert_eq!(version(&mut rig.app), 1);

    // A Fire answered at its launch, version 2, before the launch is on the
    // stream waits for it, though the stream and the first answer once
    // said 50.
    let fire = net_path("/execution/fire");
    rig.cp.on("POST", &fire, fire_answer(&[1], 2));
    request_fire(&mut rig.app);
    update(&mut rig.app);
    rig.cp.wait_answered("POST", &fire, 1);
    let id = rig.lines.id_of("fire");
    idle(&mut rig.app, 30);
    assert_eq!(fire_phase(&rig.app), FirePhase::Requested);
    assert_eq!(rig.lines.answer_at(&id), None, "the answer is held");

    rig.event("launched", launched(1, 1, 2));
    rig.event("landed", landed(1, 8, 1, 3));
    let mut seen = vec![FirePhase::Requested];
    rig.wait("the Fire to finish", |app| {
        let now = fire_phase(app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        now == FirePhase::Ready
    });
    assert!(seen.contains(&FirePhase::Absorbing(SORT)), "{seen:?}");
    assert!(seen.contains(&FirePhase::Settling(SORT)), "{seen:?}");
    assert_eq!(version(&mut rig.app), 3);
    assert_eq!(
        epoch(&rig.app),
        Some(Epoch::Remote {
            generation: 2,
            sync: 1
        }),
        "no resync"
    );
    assert!(gaps_logged(&rig.app).is_empty());
    let launch = rig.lines.notification_at("launched").expect("launched");
    let answer = rig.lines.answer_at(&id).expect("the answer");
    assert!(launch < answer, "{launch} {answer}");
}

// ----- errors --------------------------------------------------------------------------

#[test]
fn error_answers_become_protocol_errors() {
    let mut rig = Rig::live(python_state(1));
    let lines = rig.lines.clone();

    // A protocol error keeps its code: the token is not asked again.
    rig.cp.on(
        "GET",
        &net_path("/tokens/1"),
        Answer::status(
            404,
            json!({"detail": "no token 1 in this generation", "reason": "unknown_token"}),
        ),
    );
    select(
        &mut rig.app,
        Selection::Token {
            place: RECEIVING,
            token: token(1),
        },
    );
    update(&mut rig.app);
    let id = lines.id_of("get_token");
    rig.wait("the token's refusal", |_| lines.error_for(&id).is_some());
    let error = lines.error_for(&id).expect("an error");
    assert_eq!(
        error,
        json!({"code": "unknown_token", "message": "no token 1 in this generation"})
    );
    idle(&mut rig.app, 10);
    assert_eq!(
        rig.cp.count("GET", &net_path("/tokens/1")),
        1,
        "not asked again"
    );
    assert_eq!(remote(&rig.app).token_value(token(1)), None);
    assert_eq!(phase(&rig.app), Phase::Live);

    // A Fire the control plane gave up waiting for.
    rig.cp.on(
        "POST",
        &net_path("/execution/fire"),
        Answer::status(
            504,
            json!({"detail": "The net did not answer within 15 seconds.", "reason": "timeout"}),
        ),
    );
    request_fire(&mut rig.app);
    update(&mut rig.app);
    let id = lines.id_of("fire");
    rig.wait("the Fire's error", |app| {
        lines.error_for(&id).is_some() && fire_phase(app) == FirePhase::Ready
    });
    assert_eq!(lines.error_for(&id).expect("an error")["code"], "timeout");
    assert_eq!(mode(&rig.app), RunMode::Idle);
    assert_eq!(phase(&rig.app), Phase::Live);

    // A route the server does not have.
    let id = remote_mut(&mut rig.app)
        .request("get_log", json!({"after": 3}))
        .expect("sent");
    rig.wait("the 404", |_| lines.error_for(&id).is_some());
    let error = lines.error_for(&id).expect("an error");
    assert_eq!(error["code"], "http_404");
    assert_eq!(
        error["message"],
        json!(r#"404 Not Found: {"detail":"Not Found"}"#)
    );
    rig.cp.wait_request("the history", |r| {
        r.target == net_path("/execution/history?after=3")
    });

    // A method with no route at all is refused without a request.
    let before = rig.cp.requests().len();
    let id = remote_mut(&mut rig.app)
        .request("set_param", json!({"param": "trucks", "value": 3}))
        .expect("sent");
    rig.wait("the refusal", |_| lines.error_for(&id).is_some());
    assert_eq!(
        lines.error_for(&id).expect("an error")["code"],
        "unsupported"
    );
    assert_eq!(rig.cp.requests().len(), before);
    assert_eq!(phase(&rig.app), Phase::Live);
}

#[test]
fn a_refused_token_or_event_stream_closes_the_connection() {
    let cp = ControlPlane::start();
    let refused = Answer::status(401, json!({"detail": "Invalid or expired token"}));
    cp.on("GET", &format!("/api/nets/{NET}"), refused.clone());
    cp.on("GET", &net_path("/execution/state"), refused);
    let (mut app, _) = app_on(&cp);
    wait_for(&mut app, "the connection to close", |app| {
        matches!(phase(app), Phase::Closed(_))
    });
    let Phase::Closed(reason) = phase(&app) else {
        unreachable!()
    };
    // The token's words, whether the net's row or the state was refused
    // first.
    assert_eq!(
        reason,
        r#"the server refused the token: 401 Unauthorized: {"detail":"Invalid or expired token"}"#
    );
    idle(&mut app, 5);
    assert_eq!(cp.streams_opened(), 0);

    let cp = ControlPlane::start();
    serve_net(&cp);
    cp.on(
        "GET",
        &net_path("/execution/state"),
        Answer::ok(python_state(1)),
    );
    cp.refuse_streams(Answer::status(
        403,
        json!({"detail": "This token's scope does not cover this route."}),
    ));
    let (mut app, _) = app_on(&cp);
    wait_for(&mut app, "the connection to close", |app| {
        matches!(phase(app), Phase::Closed(_))
    });
    let Phase::Closed(reason) = phase(&app) else {
        unreachable!()
    };
    assert!(reason.contains("event stream"), "{reason}");
    assert!(reason.contains("403"), "{reason}");
}

/// Updates the app, napping between updates, until the connection closes,
/// and says why it closed.
#[track_caller]
fn until_closed(app: &mut App) -> String {
    let started = Instant::now();
    loop {
        update(app);
        if let Phase::Closed(reason) = phase(app) {
            return reason;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "timed out waiting for the connection to close: phase {:?}",
            phase(app)
        );
        std::thread::sleep(NAP);
    }
}

#[test]
fn a_token_refused_on_a_request_ends_the_connection_in_its_words_and_closes_the_stream_at_once() {
    let mut rig = Rig::live(python_state(1));
    rig.cp.on(
        "POST",
        &net_path("/execution/fire"),
        Answer::status(401, json!({"detail": "Invalid or expired token"})),
    );
    request_fire(&mut rig.app);
    let reason = until_closed(&mut rig.app);
    assert_eq!(
        reason,
        r#"the server refused the token: 401 Unauthorized: {"detail":"Invalid or expired token"}"#
    );
    // The stream, quiet all along, is closed at once, not at its next line.
    assert!(
        rig.stream.closed_within(Duration::from_millis(500)),
        "the ended transport's stream is still open"
    );
    // No response line for the refused Fire, nothing asked after, and no
    // stream opened again, past the first reconnect's wait.
    let asked = rig.cp.requests().len();
    std::thread::sleep(Duration::from_millis(1500));
    idle(&mut rig.app, 10);
    assert_eq!(rig.cp.requests().len(), asked);
    assert_eq!(rig.cp.streams_opened(), 1);
    assert_eq!(rig.lines.answer_at(&rig.lines.id_of("fire")), None);
    assert_eq!(fire_phase(&rig.app), FirePhase::Ready);
    assert_eq!(mode(&rig.app), RunMode::Idle);
}

#[test]
fn a_write_an_encapsulated_net_refuses_with_409_is_that_requests_error_and_changes_nothing() {
    let mut rig = Rig::live(python_state(1));
    let detail = "Staging Area is not a port of the net parcels: a write from outside an \
                  encapsulated net lands only at its ports";
    rig.cp.on(
        "POST",
        &net_path("/inject"),
        Answer::status(409, json!({"detail": detail, "reason": "encapsulated_net"})),
    );
    let before = [RECEIVING, STAGING].map(|place| tokens_of(&mut rig.app, place));
    let id = remote_mut(&mut rig.app)
        .request(
            "inject",
            json!({"place": "Staging Area", "token": {"id": 99, "deferrals": 0}}),
        )
        .expect("sent");
    let lines = rig.lines.clone();
    rig.wait("the refusal", |_| lines.error_for(&id).is_some());
    // The protocol's code, read from the body's `reason`, with the
    // runner's words, which the viewer logs as it logs a pipe's.
    assert_eq!(
        lines.error_for(&id),
        Some(json!({"code": "encapsulated_net", "message": detail}))
    );
    idle(&mut rig.app, 10);
    assert_eq!(phase(&rig.app), Phase::Live);
    assert_eq!(version(&mut rig.app), 0);
    assert_eq!(
        [RECEIVING, STAGING].map(|place| tokens_of(&mut rig.app, place)),
        before
    );
    assert_eq!(remote(&rig.app).busy(), None);
    assert_eq!(remote(&rig.app).status(), "live");
}

// ----- a busy net ------------------------------------------------------------------------

/// The control plane's answer for a request not sent to a busy net.
fn net_busy() -> Answer {
    Answer::status(
        503,
        json!({"detail": "Sixteen requests already wait behind the transition function the net \
                          is running, so this one was not sent. Ask again later.",
               "reason": "net_busy"}),
    )
}

/// The control plane's answer for a request a busy net did not answer.
fn timed_out() -> Answer {
    Answer::status(
        504,
        json!({"detail": "The net did not answer within 15 seconds: it is running a \
                          transition function.",
               "reason": "timeout"}),
    )
}

/// The app's own time, by its real clock, which a headless app moves by
/// one frame each update.
fn app_time(app: &App) -> Duration {
    app.world().resource::<Time<Real>>().elapsed()
}

impl Lines {
    /// The ids of every `method` request sent, oldest first.
    fn ids_sent(&self, method: &str) -> Vec<String> {
        let sent = self.sent.lock().expect("not poisoned");
        sent.iter()
            .map(|line| serde_json::from_str::<Value>(line).expect("a JSON line"))
            .filter(|request| request["method"] == method)
            .filter_map(|request| request["id"].as_str().map(str::to_string))
            .collect()
    }
}

/// Updates the app frame by frame until the connection is live, noting by
/// the app's clock when each refusal of a `get_state` was read and when
/// each `get_state` was sent, the first included.
#[track_caller]
fn state_asks_until_live(app: &mut App, lines: &Lines) -> (Vec<Duration>, Vec<Duration>) {
    let started = Instant::now();
    let (mut refused, mut asked) = (Vec::new(), Vec::new());
    let mut sent = lines.ids_sent("get_state").len();
    loop {
        update(app);
        let now = app_time(app);
        let ids = lines.ids_sent("get_state");
        if ids.len() > sent {
            asked.push(now);
            sent = ids.len();
        }
        let errors = ids
            .iter()
            .filter(|id| lines.error_for(id).is_some())
            .count();
        if errors > refused.len() {
            refused.push(now);
            // From the refusal until the next answer, the status says so.
            assert_eq!(remote(app).busy(), Some("the net is busy"));
            assert_eq!(remote(app).status(), "syncing, the net is busy");
        }
        if phase(app) == Phase::Live {
            return (refused, asked);
        }
        assert!(!matches!(phase(app), Phase::Closed(_)), "{:?}", phase(app));
        assert!(
            started.elapsed() < PATIENCE * 2,
            "timed out: {:?}",
            phase(app)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_busy_net_is_asked_for_its_first_state_again_no_sooner_than_five_seconds_after_each_refusal() {
    let cp = ControlPlane::start();
    serve_net(&cp);
    let state = net_path("/execution/state");
    cp.once("GET", &state, net_busy());
    cp.once("GET", &state, timed_out());
    cp.on("GET", &state, Answer::ok(python_state(1)));
    let (mut app, lines) = app_on(&cp);
    // The worker's marker, from a thread of its own, so that the first ask
    // is counted from the first frame.
    let (refused, asked) = std::thread::scope(|scope| {
        scope.spawn(|| {
            cp.wait_stream(0)
                .send(0, &gap_marker("restarted", SKIP_REPLAY, START_SEQ));
        });
        state_asks_until_live(&mut app, &lines)
    });
    assert_eq!(
        (refused.len(), asked.len()),
        (2, 3),
        "{refused:?} {asked:?}"
    );
    for (refusal, ask) in refused.iter().zip(&asked[1..]) {
        let waited = *ask - *refusal;
        // Never sooner, and not much later: within a frame of the floor.
        assert!(
            waited >= Duration::from_secs(5) && waited < Duration::from_millis(5100),
            "asked again {waited:?} after a refusal"
        );
    }
    assert_eq!(cp.count("GET", &state), 3);
    // The answer that came ends the words.
    assert_eq!(remote(&app).busy(), None);
    assert_eq!(remote(&app).status(), "live");
    assert!(!read(&mut app, |view| view.places()).is_empty());
}

#[test]
fn after_a_gap_a_busy_net_keeps_the_drawing_and_an_event_ends_the_words_and_the_wait() {
    let mut rig = Rig::live(python_state(1));
    let state = net_path("/execution/state");
    rig.cp.once("GET", &state, timed_out());
    rig.cp
        .on("GET", &state, Answer::ok(python_state_with(1, 1, 2..=7, 6)));
    let before = tokens_of(&mut rig.app, RECEIVING);
    let places = read(&mut rig.app, |view| view.places().len());
    // A dropped stream: the reopen is a gap, and the state read after it
    // is answered `timeout`.
    rig.stream.close();
    rig.stream = rig.cp.wait_stream(1);
    let lines = rig.lines.clone();
    rig.wait("the refusal", |app| {
        lines.ids_sent("get_state").len() == 2 && remote(app).busy().is_some()
    });
    let refused = app_time(&rig.app);
    assert_eq!(remote(&rig.app).status(), "syncing, the net is busy");
    // The drawing stays as it was.
    assert_eq!(tokens_of(&mut rig.app, RECEIVING), before);
    assert_eq!(read(&mut rig.app, |view| view.places().len()), places);
    // An event of the net, a launch, ends the busy time: the words go, the state it
    // owes is asked in that frame, well before five seconds after the
    // refusal, and the event is not applied to a state that may have
    // missed others.
    rig.event("launched", launched(1, 1, 1));
    rig.wait("the words to go", |app| remote(app).busy().is_none());
    assert_eq!(remote(&rig.app).status(), "syncing");
    assert_eq!(lines.ids_sent("get_state").len(), 3);
    assert!(app_time(&rig.app) - refused < Duration::from_secs(5));
    assert_eq!(tokens_of(&mut rig.app, RECEIVING), before);
    // The connection is live on it.
    rig.wait("live again", |app| phase(app) == Phase::Live);
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        (2..=7).map(token).collect::<Vec<_>>()
    );
    assert_eq!(rig.cp.count("GET", &state), 3);
}

/// A `fire` the control plane did not get answered in time, the net busy
/// with an inline transition function, is let go: not sent again, and
/// Repeat Fire over. It goes on, and its launch and landing arrive on the
/// stream as from outside. One the control plane did not send may be asked
/// again, and goes: answered at its launch, its launch and landing then on
/// the stream.
#[test]
fn a_fire_a_busy_net_did_not_answer_is_let_go_and_its_effect_arrives_on_the_stream() {
    let mut rig = Rig::live(python_state(1));
    let fire = net_path("/execution/fire");
    rig.cp.on("POST", &fire, timed_out());
    *rig.app.world_mut().resource_mut::<RunMode>() = RunMode::RepeatFire;
    rig.wait("the Fire to be let go", |app| {
        fire_phase(app) == FirePhase::Ready && remote(app).busy().is_some()
    });
    // Not sent again, Repeat Fire over, and the net still live.
    assert_eq!(mode(&rig.app), RunMode::Idle);
    idle(&mut rig.app, 30);
    assert_eq!(rig.cp.count("POST", &fire), 1);
    assert_eq!(phase(&rig.app), Phase::Live);
    assert_eq!(remote(&rig.app).status(), "live, the net is busy");
    // The Fire went on: what it did arrives on the stream, and ends the
    // words.
    rig.event("launched", launched(1, 1, 1));
    rig.event("landed", landed(1, 8, 1, 2));
    rig.wait("the firing", |app| version(app) == 2);
    assert_eq!(remote(&rig.app).busy(), None);
    assert_eq!(read(&mut rig.app, |view| view.counts().landed), 1);
    assert_eq!(fire_phase(&rig.app), FirePhase::Ready, "not followed");
    assert_eq!(rig.cp.count("POST", &fire), 1);

    // A Fire not sent may be asked again, and goes.
    rig.cp.on("POST", &fire, net_busy());
    request_fire(&mut rig.app);
    rig.wait("the refusal", |app| {
        fire_phase(app) == FirePhase::Ready && remote(app).busy().is_some()
    });
    rig.cp.on("POST", &fire, fire_answer(&[2], 3));
    request_fire(&mut rig.app);
    update(&mut rig.app);
    rig.cp.wait_answered("POST", &fire, 3);
    rig.event("launched", launched(2, 2, 3));
    rig.event("landed", landed(2, 9, 2, 4));
    let mut followed = false;
    rig.wait("the second Fire's landing", |app| {
        followed |= fire_phase(app) == FirePhase::Settling(SORT);
        fire_phase(app) == FirePhase::Ready && version(app) == 4
    });
    assert!(followed, "the second Fire followed its firing");
    assert_eq!(remote(&rig.app).busy(), None);
    assert_eq!(read(&mut rig.app, |view| view.counts().landed), 2);
    assert_eq!(rig.cp.count("POST", &fire), 3);
}

#[test]
fn a_start_a_busy_net_did_not_answer_goes_on_and_one_not_sent_leaves_the_mode() {
    let mut rig = Rig::live(python_state(1));
    let start = net_path("/execution/start");
    let stop = net_path("/execution/stop");
    rig.cp.on(
        "POST",
        &stop,
        Answer::ok(
            json!({"status": "stopped", "marking_stamp": 0, "running": false, "running_stamp": 0}),
        ),
    );
    rig.cp.on("POST", &start, timed_out());
    *rig.app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    rig.wait("the start's answer", |app| remote(app).busy().is_some());
    idle(&mut rig.app, 10);
    // It goes on: the mode stays, and nothing is sent again.
    assert_eq!(mode(&rig.app), RunMode::Activate);
    assert_eq!(rig.cp.count("POST", &start), 1);
    *rig.app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
    rig.wait_request("the stop", |r| r.is("POST", &stop));

    // A start not sent leaves the mode, so that it may be asked again.
    rig.cp.on("POST", &start, net_busy());
    *rig.app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    rig.wait("the mode to go back", |app| {
        mode(app) == RunMode::Idle && remote(app).busy().is_some()
    });
    assert_eq!(rig.cp.count("POST", &start), 2);
}

/// Outside test 4's case: Activate sends `start`, the run ends within a
/// frame or two, its end comes on the stream, and then the answer to
/// `start`, running at the version it started at. Older news may not say
/// the net runs after the stream said it stopped: the viewer shows stopped,
/// and the next press of Activate sends `start`. Until 2026-11-25 the answer
/// said running, for as long as nothing more came. The answer is held until
/// the viewer has heard the run's end.
#[test]
fn a_start_answered_after_its_run_has_ended_leaves_the_net_stopped_and_activate_starts_again() {
    let mut rig = Rig::live(python_state(1));
    let start = net_path("/execution/start");
    let hold = Hold::default();
    rig.cp.on(
        "POST",
        &start,
        Answer::ok(json!({"status": "started", "marking_stamp": 0,
                          "running": true, "running_stamp": 1}))
        .held(&hold),
    );
    *rig.app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    rig.wait_request("the start", |r| r.is("POST", &start));
    // The run, and its end, while the answer is held.
    rig.event(
        "launched",
        json!({"firing": 1, "transition": "Sort",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "parcel", "place": "Receiving", "id": "1", "does": "take"}],
               "marking_stamp": 1, "running": true, "running_stamp": 1}),
    );
    rig.event(
        "execution_stopped",
        json!({"reason": "no_enabled_transitions", "marking_stamp": 1, "running": false, "running_stamp": 2}),
    );
    let lines = rig.lines.clone();
    rig.wait("the run's end", |_| {
        lines.notification_at("execution_stopped").is_some()
    });
    hold.open();
    let id = lines.id_of("start");
    rig.wait("the start's answer", |_| lines.answer_at(&id).is_some());
    assert!(
        lines.answer_at(&id) > lines.notification_at("execution_stopped"),
        "the answer after the run's end"
    );
    idle(&mut rig.app, 10);
    assert!(!remote(&rig.app).running(), "the run has ended");
    assert_eq!(mode(&rig.app), RunMode::Idle);
    assert_eq!(version(&mut rig.app), 1);
    // Activate again: a `start`.
    *rig.app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    let cp = &rig.cp;
    wait_for(&mut rig.app, "the second start", |_| {
        cp.count("POST", &start) == 2
    });
    assert_eq!(rig.cp.count("POST", &net_path("/execution/stop")), 0);
}

#[test]
fn an_inner_view_a_busy_net_refused_stays_and_is_read_again_later() {
    let mut rig = Rig::city();
    rig.cp.once_where(
        "GET",
        &net_path("/execution/state"),
        &[("nested_id", CABIN)],
        net_busy(),
    );
    let view = remote_mut(&mut rig.app)
        .open_inner(DEPOT, token(1))
        .expect("a view of the cabin");
    rig.wait("the refusal", |app| remote(app).busy().is_some());
    let refused = app_time(&rig.app);
    assert_eq!(
        remote(&rig.app).inner_status(view),
        Some(InnerStatus::Opening)
    );
    rig.wait("the cabin", |app| {
        remote(app).inner_status(view) == Some(InnerStatus::Live)
    });
    assert!(app_time(&rig.app) - refused >= Duration::from_secs(5));
    assert_eq!(rig.cabin_reads().len(), 2);
    assert_eq!(phase(&rig.app), Phase::Live);
}

// ----- the stream ---------------------------------------------------------------------

#[test]
fn a_dropped_stream_reconnects_from_its_cursor_and_a_gap_refetches() {
    let mut rig = Rig::live(python_state(1));
    rig.event("launched", launched(1, 1, 1));
    rig.wait("the launch", |app| version(app) == 1);
    rig.cp.on(
        "GET",
        &net_path("/execution/state"),
        Answer::ok(python_state_with(1, 1, 2..=7, 6)),
    );

    // A dropped connection reopens from the last event seen, and the reopen
    // alone is a gap: what was missed is unknown.
    rig.stream.close();
    rig.stream = rig.cp.wait_stream(1);
    let after = |n: u64| {
        move |r: &Recorded| r.path() == events_path() && r.param("after") == Some(n.to_string())
    };
    let reopened = rig.cp.wait_request("the reconnect", after(START_SEQ + 1));
    assert_eq!(reopened.param("client"), Some(rig.client.clone()));
    assert_eq!(reopened.header("authorization"), Some(bearer().as_str()));
    rig.wait("the refetch after the reopen", |app| {
        sync(app) == 2 && phase(app) == Phase::Live
    });
    assert_eq!(gaps_logged(&rig.app), ["stream gap: reconnected"]);

    // The worker could not replay what followed the cursor.
    rig.stream
        .send(START_SEQ + 1, &gap_marker("evicted", START_SEQ + 1, 140));
    rig.wait("the refetch after the marker", |app| {
        sync(app) == 3 && phase(app) == Phase::Live
    });
    assert!(logged(&rig.app, "stream gap: evicted"));
    assert_eq!(rig.cp.count("GET", &net_path("/execution/state")), 3);

    // The control plane cannot reach the worker: it says so and closes.
    // The transport waits, reopens from the marker's sequence, and the
    // reopen is the gap.
    rig.stream.send_named(
        "worker_unavailable",
        &json!({"worker_id": WORKER, "reason": "ConnectError"}),
    );
    rig.stream.close();
    rig.stream = rig.cp.wait_stream(2);
    rig.cp
        .wait_request("the reconnect from the marker", after(140));
    rig.wait("the refetch after the outage", |app| {
        sync(app) == 4 && phase(app) == Phase::Live
    });
    assert!(logged(
        &rig.app,
        "stream gap: worker unavailable: ConnectError"
    ));
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        (2..=7).map(token).collect::<Vec<_>>()
    );
}

/// Over a relay the stream can bring an event the worker made after it read
/// a state ahead of that read's answer. It is kept, and applied once the
/// state is in; one the state reflects applies nothing. Until 2026-11-25 it
/// was dropped, and the viewer stayed behind until the net next moved. The
/// answer is held until the viewer has heard both events.
#[test]
fn an_event_made_after_the_state_was_read_that_overtakes_its_answer_is_applied_once_it_is_in() {
    let mut rig = Rig::live(python_state(1));
    let state = net_path("/execution/state");
    // The read after the reconnect is answered at version 1, once let go.
    let hold = Hold::default();
    rig.cp.on(
        "GET",
        &state,
        Answer::ok(python_state_with(1, 1, 2..=7, 6)).held(&hold),
    );
    rig.stream.close();
    rig.stream = rig.cp.wait_stream(1);
    let cp = &rig.cp;
    wait_for(&mut rig.app, "the read after the gap", |_| {
        cp.count("GET", &state) == 2
    });
    // The launch the state reflects, then one made after the read, both on
    // the stream before the answer.
    rig.event("launched", launched(1, 1, 1));
    rig.event("launched", launched(2, 2, 2));
    let lines = rig.lines.clone();
    rig.wait("both launches", |_| {
        lines
            .methods_received()
            .iter()
            .filter(|method| *method == "launched")
            .count()
            == 2
    });
    assert_eq!(phase(&rig.app), Phase::Syncing, "the state is still read");
    hold.open();
    rig.wait("the state and the newer launch", |app| {
        phase(app) == Phase::Live && sync(app) == 2 && version(app) == 2
    });
    idle(&mut rig.app, 20);
    assert_eq!(version(&mut rig.app), 2);
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        (3..=7).map(token).collect::<Vec<_>>()
    );
    assert_eq!(rig.cp.count("GET", &state), 2, "nothing read again");
    assert_mirror_exact(&mut rig.app);
}

// ----- route shapes ---------------------------------------------------------------------

#[test]
fn a_capped_place_pages_by_its_route_and_names_are_encoded_in_paths() {
    // Not the seed: Receiving holds 300 parcels, more than a state lists, so
    // that the place is capped at its first 200.
    let mut rig = Rig::live(python_state_with(1, 0, 1..=200, 300));
    rig.event("launched", launched(1, 250, 1));
    let page = rig.wait_request("the page", |r| r.path() == net_path("/place-tokens"));
    assert_eq!(page.method, "GET");
    assert_eq!(
        page.target,
        net_path(&format!(
            "/place-tokens?place=Receiving&offset=0&limit=200&client={}",
            rig.client
        ))
    );
    // A control plane without this route answers a plain 404, which stops
    // the paging and nothing else.
    let lines = rig.lines.clone();
    let id = lines.id_of("get_place_tokens");
    rig.wait("the 404", |_| lines.error_for(&id).is_some());
    assert_eq!(lines.error_for(&id).expect("an error")["code"], "http_404");
    idle(&mut rig.app, 10);
    assert_eq!(phase(&rig.app), Phase::Live);
    assert_eq!(version(&mut rig.app), 1);
    assert_eq!(read(&mut rig.app, |view| view.count(RECEIVING)), 299);
    assert_eq!(rig.cp.count("GET", &net_path("/place-tokens")), 1);

    // A name is a body's field or a query's value, never a segment of the
    // route; an id lands in the path percent-encoded.
    remote_mut(&mut rig.app)
        .request("switch_off", json!({"transition": "Dispatch Truck"}))
        .expect("sent");
    remote_mut(&mut rig.app)
        .request(
            "distinct",
            json!({"key": "class", "places": ["Forest", {"place": "Level 1", "port": "Lobby"}]}),
        )
        .expect("sent");
    remote_mut(&mut rig.app)
        .request("get_token", json!({"id": "7/8 x"}))
        .expect("sent");
    remote_mut(&mut rig.app)
        .request(
            "inject",
            json!({"place": "Staging Area", "token": {"id": 9, "deferrals": 0}}),
        )
        .expect("sent");
    let switch_off = rig
        .cp
        .wait_request("the switch", |r| r.is("POST", &net_path("/disable")));
    assert_eq!(switch_off.target, net_path("/disable"));
    assert_eq!(switch_off.json(), json!({"transition": "Dispatch Truck"}));
    assert_eq!(switch_off.header("content-type"), Some("application/json"));
    let distinct = rig
        .cp
        .wait_request("the values", |r| r.is("POST", &net_path("/distinct")));
    assert_eq!(distinct.target, net_path("/distinct"));
    assert_eq!(
        distinct.json(),
        json!({"key": "class", "places": ["Forest", {"place": "Level 1", "port": "Lobby"}]})
    );
    let fetch = rig.cp.wait_request("the token", |r| {
        r.method == "GET" && r.path().contains("/tokens/7")
    });
    assert_eq!(
        fetch.target,
        net_path(&format!("/tokens/7%2F8%20x?client={}", rig.client))
    );
    let inject = rig
        .cp
        .wait_request("the injection", |r| r.is("POST", &net_path("/inject")));
    assert_eq!(
        inject.json(),
        json!({"place": "Staging Area", "token": {"id": 9, "deferrals": 0}})
    );
    assert_eq!(inject.header("content-type"), Some("application/json"));
    assert_eq!(inject.header("authorization"), Some(bearer().as_str()));
}

/// Over a relay requests run side by side: a `fire` the net is slow to
/// answer, busy with an inline transition function, does not hold up a
/// token fetched after it. The fire's answer is held until the token's has
/// come.
#[test]
fn a_slow_fire_does_not_hold_up_a_token_fetched_after_it() {
    let mut rig = Rig::live(python_state(1));
    let hold = Hold::default();
    rig.cp.on(
        "POST",
        &net_path("/execution/fire"),
        fire_answer(&[], 0).held(&hold),
    );
    rig.cp.on(
        "GET",
        &net_path("/tokens/1"),
        Answer::ok(
            json!({"id": "1", "place": "Receiving", "type_name": "Parcel",
                          "marking_stamp": 0, "running": false, "running_stamp": 0,
                          "kind": "json", "value": {"id": 1, "deferrals": 0}}),
        ),
    );
    request_fire(&mut rig.app);
    update(&mut rig.app);
    rig.cp
        .wait_request("the Fire", |r| r.is("POST", &net_path("/execution/fire")));
    select(
        &mut rig.app,
        Selection::Token {
            place: RECEIVING,
            token: token(1),
        },
    );
    rig.wait("the token's answer", |app| {
        remote(app).token_value(token(1)).is_some()
    });
    assert_eq!(
        rig.lines.answer_at(&rig.lines.id_of("fire")),
        None,
        "the Fire is held"
    );
    hold.open();
    rig.wait("the Fire's answer", |app| {
        fire_phase(app) == FirePhase::Ready
    });
    let fire = rig
        .lines
        .answer_at(&rig.lines.id_of("fire"))
        .expect("the Fire's answer");
    let fetched = rig
        .lines
        .answer_at(&rig.lines.id_of("get_token"))
        .expect("the token's answer");
    assert!(fetched < fire, "the token at {fetched}, the Fire at {fire}");
}

// ----- inner nets ------------------------------------------------------------------------

const DEPOT: PlaceId = PlaceId::new(0);
const PLATFORM: PlaceId = PlaceId::new(1);
const DOOR: PlaceId = PlaceId::new(0);
const SEATS: PlaceId = PlaceId::new(1);
/// The cabin's nested id, opaque on the wire.
const CABIN: &str = "c-17";
/// The cabin's path while its bus, token 1, is in `Depot`.
/// The cabin's path: the bus's net, one step (protocol §12.1).
fn cabin_path() -> Value {
    json!([{"place": "Depot", "token": "1", "net": "cabin"}])
}
/// The city's version when a test connects.
const CITY: u64 = 10;
/// The cabin's version in [`cabin`].
const INNER: u64 = 4;

/// A small transit city, Rust-shaped: `Depot` (nested) holding the bus,
/// token 1, whose cabin holds `aboard` passengers; `Platform@Depot` with
/// one waiting, token 2.
fn city(aboard: usize) -> Value {
    json!({
        "protocol_version": 4, "runtime": "rust", "net": "transit", "generation": 1,
        "marking_stamp": CITY, "running": false, "running_stamp": 0,
        "topology": {
            "places": [
                {"name": "Depot", "type_name": "transit::Vehicle", "serializable": true,
                 "nested": true, "stepping": "inner_first"},
                {"name": "Platform@Depot", "type_name": "alloc::string::String", "serializable": true},
            ],
            "transitions": [wire_transition("Board Depot")],
            "arcs": [
                {"name": "passenger", "place": "Platform@Depot", "transition": "Board Depot",
                 "direction": "in", "does": "take"},
                {"name": "vehicle", "place": "Depot", "transition": "Board Depot",
                 "direction": "in", "does": "take", "reaches": [{"place": "Door"}]},
                {"name": "vehicle", "place": "Depot", "transition": "Board Depot",
                 "direction": "out", "count": 1},
            ],
            "tie_break": "first_declared",
        },
        "transitions": {"Board Depot": {"switched_on": true, "enabled": true, "reserved": [], "in_flight": [], "between_tries": [],
                                        "enabling_degree": 1, "waiting_for_free_token": false,
                                        "firable": true, "waiting_for_thread": false,
                                        "counts": {"reserved": 3, "launched": 3, "landed": 3, "failed": 0}}},
        "marking": {"places": {
            "Depot": {"count": 1, "tokens": [{"id": "1", "label": "Bus 1",
                "nets": [{"name": "cabin", "nested_id": CABIN, "path": cabin_path(),
                          "template": "Cabin", "marking_stamp": INNER, "count": aboard}]}]},
            "Platform@Depot": {"count": 1, "tokens": [{"id": "2", "label": "\"P9\""}]},
        }},
        "progress": {"counts": {"reserved": 3, "launched": 3, "landed": 3, "failed": 0}, "last_landed": "Board Depot",
                     "last_progress_at": "2026-12-07T10:00:00Z"},
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    })
}

/// The cabin as `get_state {nested_id}` answers it at `version`: `Door`
/// and `Seats` holding these tokens, its own ids.
fn cabin(version: u64, door: &[u64], seats: &[u64]) -> Value {
    let listed = |ids: &[u64]| -> Value {
        let tokens: Vec<Value> = ids
            .iter()
            .map(|id| json!({"id": id.to_string(), "label": format!("\"P{id}\"")}))
            .collect();
        json!({"count": ids.len(), "tokens": tokens})
    };
    json!({
        "protocol_version": 4, "runtime": "rust", "net": "cabin", "generation": 1,
        "marking_stamp": version, "running": false, "running_stamp": 0,
        "path": cabin_path(), "nested_id": CABIN, "template": "Cabin",
        "topology": {
            "places": [
                {"name": "Door", "type_name": "alloc::string::String", "serializable": true},
                {"name": "Seats", "type_name": "alloc::string::String", "serializable": true},
            ],
            "transitions": [wire_transition("Sit")],
            "arcs": [
                {"name": "passenger", "place": "Door", "transition": "Sit", "direction": "in",
                 "does": "take"},
                {"name": "seats", "place": "Seats", "transition": "Sit", "direction": "out", "count": 1},
            ],
            "tie_break": "first_declared",
        },
        "transitions": {"Sit": {"switched_on": true, "enabled": !door.is_empty(), "reserved": [], "in_flight": [], "between_tries": [],
                                "enabling_degree": u32::from(!door.is_empty()),
                                "waiting_for_free_token": false, "firable": !door.is_empty(), "waiting_for_thread": false,
                                "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}}},
        "marking": {"places": {"Door": listed(door), "Seats": listed(seats)}},
        "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}, "last_landed": null,
                     "last_progress_at": null},
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    })
}

impl Rig {
    /// A city whose cabin the fake answers by its nested id.
    fn city() -> Rig {
        let rig = Rig::live(city(2));
        rig.serve_cabin(cabin(INNER, &[1, 2], &[]));
        rig
    }

    /// The fake answers a read of the cabin with `state` from now on.
    fn serve_cabin(&self, state: Value) {
        self.cp.on_where(
            "GET",
            &net_path("/execution/state"),
            &[("nested_id", CABIN)],
            Answer::ok(state),
        );
    }

    /// One of the cabin's events, in a `nested` wrapper at the city's
    /// version.
    fn nested(&mut self, method: &str, params: Value) {
        self.seq += 1;
        let event = nested_event(
            self.seq,
            NET,
            (cabin_path(), CABIN),
            (method, params),
            self.version,
        );
        self.stream.send(self.seq, &event);
    }

    /// Every read of the cabin's state so far.
    fn cabin_reads(&self) -> Vec<Recorded> {
        self.cp
            .requests()
            .into_iter()
            .filter(|r| {
                r.is("GET", &net_path("/execution/state"))
                    && r.param("nested_id").as_deref() == Some(CABIN)
            })
            .collect()
    }
}

/// The count of the tokens inside the bus's nets, which its badge shows
/// while it is hovered or selected.
fn count_inside(app: &mut App) -> Option<usize> {
    app.world_mut()
        .run_system_once(|net: NetReader| net.view().inner_count(DEPOT, token(1)))
        .expect("the reader runs")
}

#[test]
fn a_descent_reads_the_inner_net_by_its_nested_id_and_its_events_reach_the_view() {
    // The transport says it can name an inner net without being started.
    assert!(HttpTransport::connect("http://127.0.0.1:9", NET, TOKEN).addresses_inner_nets());
    let mut rig = Rig::city();
    assert_eq!(count_inside(&mut rig.app), Some(2));

    assert!(remote_mut(&mut rig.app).descend(DEPOT, token(1)));
    rig.wait("the cabin on the canvas", |app| {
        remote(app).net_name() == Some("cabin")
    });
    let reads = rig.cabin_reads();
    assert_eq!(reads.len(), 1);
    assert_eq!(
        reads[0].target,
        net_path(&format!(
            "/execution/state?nested_id={CABIN}&client={}",
            rig.client
        )),
        "named by its nested id, never its path"
    );
    assert_eq!(phase(&rig.app), Phase::Live);
    assert_eq!(remote(&rig.app).notice(), None);
    assert_eq!(
        remote(&rig.app).breadcrumb().as_deref(),
        Some("transit > Depot/#1/cabin")
    );
    assert_eq!(tokens_of(&mut rig.app, DOOR), [token(1), token(2)]);
    assert_eq!(version(&mut rig.app), INNER);

    // A firing inside, over the stream: applied to the view at the cabin's
    // own versions, while the city's own events still reach the city.
    rig.nested(
        "launched",
        json!({"firing": 1, "transition": "Sit",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "passenger", "place": "Door", "id": "1", "does": "take"}],
               "marking_stamp": INNER + 1, "running": false, "running_stamp": 0}),
    );
    rig.nested(
        "landed",
        json!({"firing": 1, "transition": "Sit",
               "produced": [{"arc": "seats", "place": "Seats", "id": "3", "label": "\"P1\""}],
               "duration_ms": 0.2, "marking_stamp": INNER + 2, "running": false, "running_stamp": 0}),
    );
    rig.event(
        "added",
        json!({"place": "Platform@Depot", "id": "4", "label": "\"P10\"",
               "marking_stamp": CITY + 1, "running": false, "running_stamp": 0}),
    );
    rig.wait("the firing inside", |app| version(app) == INNER + 2);
    assert_eq!(tokens_of(&mut rig.app, DOOR), [token(2)]);
    assert_eq!(tokens_of(&mut rig.app, SEATS), [token(3)]);
    assert_mirror_exact(&mut rig.app);
    assert_eq!(rig.cabin_reads().len(), 1, "no gap, no read");
    assert!(gaps_logged(&rig.app).is_empty());

    // Back up: the city, kept live meanwhile, with nothing fetched.
    let reads = rig.cp.requests().len();
    assert!(remote_mut(&mut rig.app).ascend());
    rig.wait("the city on the canvas", |app| {
        remote(app).net_name() == Some("transit")
    });
    assert_eq!(version(&mut rig.app), CITY + 1);
    assert_eq!(tokens_of(&mut rig.app, PLATFORM), [token(2), token(4)]);
    assert_eq!(count_inside(&mut rig.app), Some(2), "one off, one on");
    assert_eq!(rig.cp.requests().len(), reads);
    rig.serve_cabin(cabin(INNER + 2, &[2], &[3]));

    // The peek: the cabin's counts, from one read with no tokens.
    remote_mut(&mut rig.app).peek(CABIN);
    rig.wait("the peek", |app| remote(app).peek_answer(CABIN).is_some());
    let peek = rig.cabin_reads().pop().expect("the peek's read");
    assert_eq!(peek.param("token_limit").as_deref(), Some("0"));
    let answer = remote(&rig.app).peek_answer(CABIN).expect("a peek").clone();
    assert_eq!(answer.places, [("Door".into(), 1), ("Seats".into(), 1)]);

    // The side panel and a window share one view of the cabin.
    rig.app.world_mut().resource_mut::<SidePanel>().open = true;
    select(
        &mut rig.app,
        Selection::Token {
            place: DEPOT,
            token: token(1),
        },
    );
    rig.wait("the panel's view", |app| {
        let panel = app.world().resource::<SidePanel>();
        panel
            .view()
            .is_some_and(|view| remote(app).inner_status(view) == Some(InnerStatus::Live))
    });
    let panel = rig.app.world().resource::<SidePanel>();
    let view = panel.view().expect("a view");
    let line = panel.status_line(
        Some(remote(&rig.app)),
        rig.app.world().resource::<OuterNotes>(),
    );
    assert!(line.starts_with("transit > Depot/#1/cabin"), "{line}");
    rig.app.world_mut().write_message(OpenInnerWindow {
        place: DEPOT,
        token: token(1),
    });
    idle(&mut rig.app, 5);
    let windows = rig.app.world().resource::<InnerWindows>();
    assert_eq!(windows.len(), 1);
    assert!(
        windows.of_view(view).is_some(),
        "the panel's view, held again"
    );
    assert_eq!(remote(&rig.app).inner_views(), [view]);
    assert_mirror_exact(&mut rig.app);
}

#[test]
fn an_inject_into_an_inner_net_names_it_and_its_answer_waits_for_the_inner_event() {
    let mut rig = Rig::city();
    let view = remote_mut(&mut rig.app)
        .open_inner(DEPOT, token(1))
        .expect("a view of the cabin");
    rig.wait("the cabin's state", |app| {
        remote(app).inner_status(view) == Some(InnerStatus::Live)
    });
    rig.cp.on(
        "POST",
        &net_path("/inject"),
        Answer::ok(
            json!({"status": "injected", "id": "9", "marking_stamp": INNER + 1,
                   "running": false, "running_stamp": 0,
                          "path": cabin_path(), "nested_id": CABIN}),
        ),
    );
    let id = remote_mut(&mut rig.app)
        .request(
            "inject",
            json!({"place": "Door", "token": "Zed", "nested_id": CABIN}),
        )
        .expect("sent");
    let inject = rig.cp.wait_answered("POST", &net_path("/inject"), 1);
    assert_eq!(inject.target, net_path("/inject"));
    assert_eq!(
        inject.json(),
        json!({"place": "Door", "token": "Zed", "nested_id": CABIN})
    );

    // The answer is in at the cabin's version, which no event of the
    // cabin has reached: it waits, whatever the city's own version says.
    idle(&mut rig.app, 30);
    assert_eq!(rig.lines.answer_at(&id), None, "the answer is held");
    rig.nested(
        "added",
        json!({"place": "Door", "id": "9", "label": "\"Zed\"",
               "marking_stamp": INNER + 1, "running": false, "running_stamp": 0}),
    );
    let lines = rig.lines.clone();
    rig.wait("the answer", |_| lines.answer_at(&id).is_some());
    let added = rig
        .lines
        .notification_at("nested")
        .expect("the cabin's line");
    let answer = rig.lines.answer_at(&id).expect("the answer");
    assert!(added < answer, "the order a pipe gives: {added} {answer}");
    let door = |app: &mut App| remote(app).inner_net_view(view).map(|net| net.count(DOOR));
    rig.wait("the token inside", |app| door(app) == Some(3));

    // So the change is known to have come from outside any firing, and
    // the next firing of the city does not claim it.
    rig.event(
        "launched",
        json!({"firing": 1, "transition": "Board Depot",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "passenger", "place": "Platform@Depot", "id": "2",
                           "does": "take"}],
               "marking_stamp": CITY + 1, "running": true, "running_stamp": 1}),
    );
    rig.wait("the city's firing", |app| version(app) == CITY + 1);
    let touch = remote(&rig.app).outer_touch(view).expect("a touch").clone();
    assert_eq!(touch.transition, None);
    assert_eq!(touch.places, [DOOR]);
}

// ----- subnet places over the stream ---------------------------------------------

/// A hero's label, as the Python runner writes it: a hero of no
/// experience who has not fought yet.
fn hero_label(name: &str) -> String {
    format!("{{\"name\":\"{name}\",\"xp\":0,\"fought\":false}}")
}

/// A place of the conformance net `levels` (protocol §11) whose tokens are
/// heroes.
fn hero_place(name: &str) -> Value {
    json!({"name": name, "type_name": "Hero", "serializable": true})
}

/// An arc of `levels`: every one is named `hero`, and each input takes one.
fn hero_arc(place: Value, transition: &str, direction: &str) -> Value {
    let mut arc = json!({"name": "hero", "transition": transition, "direction": direction});
    match place {
        Value::String(place) => arc["place"] = json!(place),
        pair => {
            arc["place"] = pair["place"].clone();
            arc["port"] = pair["port"].clone();
        }
    }
    if direction == "in" {
        arc["does"] = json!("take");
    } else {
        arc["count"] = json!(1);
    }
    arc
}

/// The world of `levels` as the relay serves it when loaded (protocol
/// §12.7): Ada, Bram and Cato at the door, and two levels, subnet places
/// whose ports are `Lobby` and `Exit Hall`, empty.
fn levels_world() -> Value {
    let level = |name: &str| {
        json!({"name": name, "type_name": "Level", "subnet": true, "stepping": "inner_first",
               "ports": [hero_place("Lobby"), hero_place("Exit Hall")]})
    };
    let port = |level: &str, port: &str| json!({"place": level, "port": port});
    let empty = |nested_id: &str, name: &str| {
        json!({"subnet": {"nested_id": nested_id, "path": [{"place": name}],
                          "template": "Level", "marking_stamp": 0, "count": 0},
               "ports": {"Lobby": {"count": 0, "tokens": []},
                         "Exit Hall": {"count": 0, "tokens": []}}})
    };
    let hero = |id: &str, name: &str| json!({"id": id, "label": hero_label(name)});
    json!({
        "protocol_version": 4, "runtime": "python", "net": "levels", "generation": 1,
        "marking_stamp": 0, "running": false, "running_stamp": 0,
        "topology": {
            "places": [hero_place("Door"), level("Level 1"), level("Level 2"),
                       hero_place("Outside")],
            "transitions": [wire_transition("Enter"), wire_transition("Climb"),
                            wire_transition("Leave")],
            "arcs": [
                hero_arc(json!("Door"), "Enter", "in"),
                hero_arc(port("Level 1", "Lobby"), "Enter", "out"),
                hero_arc(port("Level 1", "Exit Hall"), "Climb", "in"),
                hero_arc(port("Level 2", "Lobby"), "Climb", "out"),
                hero_arc(port("Level 2", "Exit Hall"), "Leave", "in"),
                hero_arc(json!("Outside"), "Leave", "out"),
            ],
            "tie_break": "first_declared",
        },
        "transitions": {},
        "marking": {"places": {
            "Door": {"count": 3,
                     "tokens": [hero("1", "Ada"), hero("2", "Bram"), hero("3", "Cato")]},
            "Level 1": empty("1", "Level 1"),
            "Level 2": empty("2", "Level 2"),
            "Outside": {"count": 0, "tokens": []},
        }},
        "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                     "last_landed": null, "last_progress_at": null},
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    })
}

/// Level 1's own state, which the relay answers by its nested id: `Walk
/// In`, `Fight` back into the arena for a hero who has not fought, and
/// `Win` on to the exit hall for one who has.
fn levels_level() -> Value {
    let port = |name: &str| {
        let mut place = hero_place(name);
        place["port"] = json!(true);
        place
    };
    let filtered = |transition: &str, filter: &str| {
        let mut arc = hero_arc(json!("Arena"), transition, "in");
        arc["filter"] = json!({"function": filter});
        arc
    };
    json!({
        "protocol_version": 4, "runtime": "python", "net": "Level 1", "generation": 1,
        "marking_stamp": 0, "running": false, "running_stamp": 0,
        "path": [{"place": "Level 1"}], "nested_id": "1", "template": "Level",
        "topology": {"places": [port("Lobby"), hero_place("Arena"), port("Exit Hall")],
                     "transitions": [wire_transition("Walk In"), wire_transition("Fight"),
                                     wire_transition("Win")],
                     "arcs": [hero_arc(json!("Lobby"), "Walk In", "in"),
                              hero_arc(json!("Arena"), "Walk In", "out"),
                              filtered("Fight", "has_not_fought"),
                              hero_arc(json!("Arena"), "Fight", "out"),
                              filtered("Win", "has_fought"),
                              hero_arc(json!("Exit Hall"), "Win", "out")],
                     "tie_break": "first_declared"},
        "transitions": {},
        "marking": {"places": {"Lobby": {"count": 0, "tokens": []},
                               "Arena": {"count": 0, "tokens": []},
                               "Exit Hall": {"count": 0, "tokens": []}}},
        "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                     "last_landed": null, "last_progress_at": null},
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    })
}

/// A net with a subnet place over the relay (protocol §9, §12.7): the
/// level's view addressed by its nested id, a change of its port told by
/// the world and one told by the level, each applied to both views at the
/// version the event gives for each net, nothing read again; and a page of
/// a port and an injection into one, named by the pair on the server's
/// routes.
#[test]
fn a_subnet_place_over_the_relay_keeps_both_views_of_a_port_and_names_it_by_its_pair() {
    const LEVEL_1: PlaceId = PlaceId::new(1);
    const LOBBY_1: PlaceId = PlaceId::new(2);
    const LOBBY: PlaceId = PlaceId::new(0);
    let mut rig = Rig::live(levels_world());
    rig.cp.on_where(
        "GET",
        &net_path("/execution/state"),
        &[("nested_id", "1")],
        Answer::ok(levels_level()),
    );
    let view = remote_mut(&mut rig.app)
        .open_subnet(None, LEVEL_1)
        .expect("a view of the level");
    rig.wait("the level's state", |app| {
        remote(app).inner_status(view) == Some(InnerStatus::Live)
    });
    let level_reads = |rig: &Rig| {
        rig.cp
            .requests()
            .into_iter()
            .filter(|r| {
                r.is("GET", &net_path("/execution/state"))
                    && r.param("nested_id").as_deref() == Some("1")
            })
            .count()
    };
    assert_eq!(level_reads(&rig), 1);
    let lobby_inside = |app: &App| {
        remote(app)
            .inner_net_view(view)
            .map(|net| (net.tokens(LOBBY), net.version()))
    };

    // `Enter`, told by the world: both views at the values given.
    rig.event(
        "launched",
        json!({"firing": 1, "transition": "Enter",
               "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Door", "id": "1", "does": "take"}],
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    rig.event(
        "landed",
        json!({"firing": 1, "transition": "Enter",
               "produced": [{"arc": "hero", "place": "Level 1", "port": "Lobby", "id": "1",
                             "label": hero_label("Ada")}],
               "duration_ms": 0.4, "subnet_marking_stamps": {"Level 1": 1},
               "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    rig.wait("the hero in the lobby", |app| {
        lobby_inside(app) == Some((vec![token(1)], 1))
    });
    assert_eq!(tokens_of(&mut rig.app, LOBBY_1), [token(1)]);
    assert_eq!(version(&mut rig.app), 2);
    assert_eq!(assert_ports_agree(&mut rig.app), 1);

    // `Walk In`, told by the level, the world's version beside its own and
    // on the wrapper.
    rig.seq += 1;
    rig.version = 3;
    let event = nested_event(
        rig.seq,
        NET,
        (json!([{"place": "Level 1"}]), "1"),
        (
            "launched",
            json!({"firing": 1, "transition": "Walk In",
                   "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [{"arc": "hero", "place": "Lobby", "id": "1", "does": "take"}],
                   "outer_marking_stamp": 3, "marking_stamp": 2, "running": false, "running_stamp": 0}),
        ),
        3,
    );
    rig.stream.send(rig.seq, &event);
    rig.wait("the hero walking in", |app| {
        lobby_inside(app) == Some((vec![], 2))
    });
    assert!(tokens_of(&mut rig.app, LOBBY_1).is_empty());
    assert_eq!(version(&mut rig.app), 3);
    assert_eq!(assert_ports_agree(&mut rig.app), 1);
    assert_eq!(level_reads(&rig), 1, "nothing read again");
    assert!(gaps_logged(&rig.app).is_empty());
    assert_eq!(phase(&rig.app), Phase::Live);

    // A port's page and an injection into one go to the server's routes
    // with the port beside its subnet place.
    remote_mut(&mut rig.app)
        .request(
            "get_place_tokens",
            json!({"place": "Level 1", "port": "Exit Hall", "offset": 0, "limit": 10}),
        )
        .expect("sent");
    remote_mut(&mut rig.app)
        .request(
            "inject",
            json!({"place": "Level 1", "port": "Lobby",
                   "token": {"name": "Dee", "xp": 0, "fought": false}}),
        )
        .expect("sent");
    let page = rig
        .cp
        .wait_request("the port's page", |r| r.path() == net_path("/place-tokens"));
    assert_eq!(
        page.target,
        net_path(&format!(
            "/place-tokens?place=Level%201&port=Exit%20Hall&offset=0&limit=10&client={}",
            rig.client
        ))
    );
    let inject = rig
        .cp
        .wait_request("the injection", |r| r.is("POST", &net_path("/inject")));
    assert_eq!(
        inject.json(),
        json!({"place": "Level 1", "port": "Lobby",
                   "token": {"name": "Dee", "xp": 0, "fought": false}})
    );
}

/// What the fake keeps of the relay's filters for the cabin's client, by
/// inner-net address (`None` the city): set and cleared by the filter
/// route's body, as the relay keeps one per address, and read through by
/// the cabin's state reads.
#[derive(Clone, Default)]
struct InnerRelay {
    filters: Arc<Mutex<HashMap<Option<String>, Value>>>,
}

impl InnerRelay {
    /// Serves the city, and the keyed cabin through the filter held for
    /// it.
    fn serve(cp: &ControlPlane) -> InnerRelay {
        let relay = InnerRelay::default();
        let held = relay.clone();
        cp.on_with("POST", &net_path("/filter"), move |request| {
            let answer = filter_route(request, INNER);
            if answer.status == 200 {
                let body = request.json();
                let address = body["nested_id"].as_str().map(str::to_string);
                let mut filters = held.filters.lock().expect("not poisoned");
                match body.get("filter").filter(|filter| !filter.is_null()) {
                    Some(filter) => filters.insert(address, filter.clone()),
                    None => filters.remove(&address),
                };
            }
            answer
        });
        let held = relay.clone();
        cp.on_with("GET", &net_path("/execution/state"), move |request| {
            if request.param("nested_id").as_deref() != Some(CABIN) {
                return Answer::ok(city(2));
            }
            let fares: Option<Vec<String>> = held.held(CABIN).map(|filter| {
                filter["values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|value| value.as_str().map(str::to_string))
                    .collect()
            });
            Answer::ok(keyed_cabin(fares.as_deref()))
        });
        relay
    }

    /// The filter held for an inner net.
    fn held(&self, nested_id: &str) -> Option<Value> {
        self.filters
            .lock()
            .expect("not poisoned")
            .get(&Some(nested_id.to_string()))
            .cloned()
    }

    /// Every filter held, by address.
    fn all(&self) -> HashMap<Option<String>, Value> {
        self.filters.lock().expect("not poisoned").clone()
    }

    /// The relay holds these filters and no others, as after a restart
    /// that lost some and a clear that never reached it.
    fn hold_only(&self, held: &[(Option<&str>, Value)]) {
        let mut filters = self.filters.lock().expect("not poisoned");
        filters.clear();
        for (address, filter) in held {
            filters.insert(address.map(str::to_string), filter.clone());
        }
    }
}

/// The cabin with keys: `Door` holding an adult (1) and a child (2), each
/// keyed by its `fare`; through a filter of `fares`, only the matching
/// listed, with `matching`.
fn keyed_cabin(fares: Option<&[String]>) -> Value {
    let mut state = cabin(INNER, &[], &[]);
    for place in state["topology"]["places"].as_array_mut().expect("places") {
        place["keys"] = json!([{"name": "fare", "kind": "string"}]);
    }
    let tokens = [
        json!({"id": "1", "label": "\"P1\"", "keys": {"fare": "adult"}}),
        json!({"id": "2", "label": "\"P2\"", "keys": {"fare": "child"}}),
    ];
    state["marking"]["places"]["Door"] = match fares {
        None => json!({"count": 2, "tokens": tokens}),
        Some(fares) => {
            let kept: Vec<&Value> = tokens
                .iter()
                .filter(|token| fares.iter().any(|fare| token["keys"]["fare"] == *fare))
                .collect();
            json!({"count": 2, "matching": kept.len(), "tokens": kept})
        }
    };
    state
}

#[test]
fn a_projected_inner_net_is_cleared_by_its_nested_id_when_the_canvas_leaves_it() {
    let mut rig = Rig::live(city(2));
    let relay = InnerRelay::serve(&rig.cp);
    let route = net_path("/filter");
    assert!(remote_mut(&mut rig.app).descend(DEPOT, token(1)));
    rig.wait("the cabin on the canvas", |app| {
        remote(app).net_name() == Some("cabin")
    });

    // The cabin projected through its children, by its nested id.
    {
        let mut filter = token_filter(&mut rig.app);
        filter.toggle("fare", "child".into());
        filter.projected = true;
    }
    let children = json!({"function": "one_of", "key": "fare", "values": ["child"]});
    let set = rig.wait_request("the cabin's filter", |r| r.is("POST", &route));
    assert_eq!(set.json(), json!({"filter": children, "nested_id": CABIN}));
    rig.wait("the cabin projected", |app| {
        remote(app).is_projected() && tokens_of(app, DOOR) == [token(2)]
    });
    assert_eq!(relay.held(CABIN), Some(children));

    // Up, and the switch off: the cabin's view closes, and the relay is
    // told to drop this client's filter on the cabin, by its nested id.
    assert!(remote_mut(&mut rig.app).ascend());
    token_filter(&mut rig.app).projected = false;
    let clear = rig.wait_request("the clear", |r| {
        r.is("POST", &route) && r.json() == json!({"nested_id": CABIN})
    });
    assert_eq!(clear.param("client"), Some(rig.client.clone()));
    let clear = rig.cp.wait_answered("POST", &route, 2);
    assert_eq!(relay.held(CABIN), None);
    assert!(!remote(&rig.app).is_projected());

    // A later view of the cabin, unprojected, reads it whole: the relay
    // holds no filter for it any more.
    let view = remote_mut(&mut rig.app)
        .open_inner(DEPOT, token(1))
        .expect("a view of the cabin");
    rig.wait("the cabin's view", |app| {
        remote(app).inner_status(view) == Some(InnerStatus::Live)
    });
    let read = rig.cabin_reads().pop().expect("the view's read");
    assert!(read.at >= clear.answered_at.expect("answered"));
    let net = remote(&rig.app)
        .inner_net_view(view)
        .expect("the cabin is in");
    assert_eq!(net.tokens(DOOR), [token(1), token(2)]);
    assert_eq!(net.projected_matching(DOOR), None);
    assert_eq!(rig.cp.count("POST", &route), 2);
}

#[test]
fn a_lost_inner_filter_beside_a_stale_outer_one_is_set_again_and_the_outer_one_cleared() {
    let mut rig = Rig::live(city(2));
    let relay = InnerRelay::serve(&rig.cp);
    let route = net_path("/filter");
    assert!(remote_mut(&mut rig.app).descend(DEPOT, token(1)));
    rig.wait("the cabin on the canvas", |app| {
        remote(app).net_name() == Some("cabin")
    });
    {
        let mut filter = token_filter(&mut rig.app);
        filter.toggle("fare", "child".into());
        filter.projected = true;
    }
    let children = json!({"function": "one_of", "key": "fare", "values": ["child"]});
    rig.wait("the cabin projected", |app| {
        remote(app).is_projected() && tokens_of(app, DOOR) == [token(2)]
    });
    assert_eq!(relay.held(CABIN), Some(children.clone()));

    // While the stream is closed the relay loses the cabin's filter, and
    // holds one on the city that this connection does not project (a
    // clear that never reached it). The reopened stream says so, in one
    // line for the net.
    let stale = json!({"function": "equal", "key": "line", "value": "9"});
    relay.hold_only(&[(None, stale.clone())]);
    rig.stream.close();
    rig.stream = rig.cp.wait_stream(1);
    let reopened = rig.cp.wait_request("the reconnect", |r| {
        r.path() == events_path() && r.param("after") == Some(START_SEQ.to_string())
    });
    rig.stream
        .send_unnumbered(&projection_event(NET, &[(None, json!({"filter": stale}))]));

    // The cabin's filter set again by its nested id, the city's cleared,
    // in either order.
    let again = json!({"filter": children, "nested_id": CABIN});
    let set = rig.wait_request("the cabin's filter set again", |r| {
        r.is("POST", &route) && r.at > reopened.at && r.json() == again
    });
    let cleared = rig.wait_request("the city's filter cleared", |r| {
        r.is("POST", &route) && r.at > reopened.at && r.json() == json!({})
    });
    assert_eq!(set.param("client"), Some(rig.client.clone()));
    assert_eq!(cleared.param("client"), Some(rig.client.clone()));

    // The cabin read again through the filter set again, and taken.
    let set = rig.cp.wait_request("the cabin's filter answered", |r| {
        r.is("POST", &route) && r.at > reopened.at && r.json() == again && r.answered
    });
    let read = rig
        .lines
        .sent
        .lock()
        .expect("not poisoned")
        .iter()
        .rev()
        .map(|line| serde_json::from_str::<Value>(line).expect("a JSON line"))
        .find(|request| request["method"] == "get_state" && request["params"]["nested_id"] == CABIN)
        .and_then(|request| request["id"].as_str().map(str::to_string))
        .expect("the cabin read again");
    let lines = rig.lines.clone();
    let only_the_cabins = HashMap::from([(Some(CABIN.to_string()), children.clone())]);
    rig.wait("the cabin projected again, the city's filter gone", |app| {
        lines.answer_at(&read).is_some()
            && relay.all() == only_the_cabins
            && remote(app).is_projected()
            && tokens_of(app, DOOR) == [token(2)]
    });
    let cabin_read = rig.cabin_reads().pop().expect("the cabin's read");
    assert!(cabin_read.at >= set.answered_at.expect("answered"));
    assert_eq!(cabin_read.param("client"), Some(rig.client.clone()));
    let net = remote(&rig.app).inner_net_view(remote(&rig.app).shown_inner().expect("shown"));
    assert_eq!(
        net.expect("the cabin is in").projected_matching(DOOR),
        Some(1)
    );
    assert!(logged(
        &rig.app,
        "projection set again: the relay no longer held it"
    ));
    assert!(logged(
        &rig.app,
        "projection cleared: the relay still held one on the loaded net"
    ));
    idle(&mut rig.app, 10);
    assert_eq!(rig.cp.count("POST", &route), 3);
    assert_eq!(relay.all(), only_the_cabins);
}

// ----- the projection ---------------------------------------------------------------------

const FOREST: PlaceId = PlaceId::new(0);
const WETLAND: PlaceId = PlaceId::new(1);

fn animal(id: u64, species: &str, class: &str) -> Value {
    json!({"id": id.to_string(), "label": species,
           "keys": {"species": species, "class": class}})
}

/// A keyed net at `version`: `Forest` with a robin (0) and a fox (1),
/// `Wetland` with a heron (2). Through a filter of `classes`, as the relay
/// projects a read, each place lists only the matching tokens and says
/// how many match beside its true count.
fn zoo(version: u64, classes: Option<&[String]>) -> Value {
    let habitats = [
        (
            "Forest",
            vec![animal(0, "Robin", "Bird"), animal(1, "Fox", "Mammal")],
        ),
        ("Wetland", vec![animal(2, "Heron", "Bird")]),
    ];
    let mut marking = serde_json::Map::new();
    for (habitat, tokens) in habitats {
        let count = tokens.len();
        let place = match classes {
            None => json!({"count": count, "tokens": tokens}),
            Some(classes) => {
                let kept: Vec<Value> = tokens
                    .into_iter()
                    .filter(|token| {
                        classes
                            .iter()
                            .any(|class| token["keys"]["class"] == json!(class))
                    })
                    .collect();
                json!({"count": count, "matching": kept.len(), "tokens": kept})
            }
        };
        marking.insert(habitat.to_string(), place);
    }
    json!({
        "protocol_version": 4, "runtime": "rust", "net": "wildlife", "generation": 1,
        "marking_stamp": version, "running": false, "running_stamp": 0,
        "topology": {
            "places": [
                {"name": "Forest", "type_name": "wildlife::Species", "serializable": true,
                 "keys": [{"name": "species", "kind": "string"},
                          {"name": "class", "kind": "string"}]},
                {"name": "Wetland", "type_name": "wildlife::Species", "serializable": true,
                 "keys": [{"name": "species", "kind": "string"},
                          {"name": "class", "kind": "string"}]},
            ],
            "transitions": [wire_transition("Migrate")],
            "arcs": [
                {"name": "species", "place": "Forest", "transition": "Migrate", "direction": "in",
                 "does": "take",
                 "filter": {"function": "equal", "key": "class", "value": "Bird"}},
                {"name": "wetland", "place": "Wetland", "transition": "Migrate",
                 "direction": "out", "count": 1},
            ],
            "tie_break": "first_declared",
        },
        "transitions": {"Migrate": {"switched_on": true, "enabled": true, "reserved": [], "in_flight": [], "between_tries": [],
                                    "enabling_degree": 1, "waiting_for_free_token": false,
                                    "firable": true, "waiting_for_thread": false,
                                    "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}}},
        "marking": {"places": marking},
        "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                     "last_landed": null, "last_progress_at": null},
        "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
    })
}

/// What the fake keeps of the relay's projection: the client's filter on
/// the zoo, set and cleared by the filter route, through which its state
/// reads are answered.
#[derive(Clone, Default)]
struct Relay {
    filter: Arc<Mutex<Option<Value>>>,
}

impl Relay {
    /// Serves the zoo at `version` through the filter route and the state
    /// read; the filter's answer comes `delay` late.
    fn serve(cp: &ControlPlane, version: u64, delay: Duration) -> Relay {
        let relay = Relay::default();
        let held = relay.clone();
        cp.on_with("POST", &net_path("/filter"), move |request| {
            let answer = filter_route(request, version);
            if answer.status == 200 {
                *held.filter.lock().expect("not poisoned") = request
                    .json()
                    .get("filter")
                    .filter(|filter| !filter.is_null())
                    .cloned();
            }
            answer.after(delay)
        });
        let held = relay.clone();
        cp.on_with("GET", &net_path("/execution/state"), move |_| {
            let classes = held.classes();
            Answer::ok(zoo(version, classes.as_deref()))
        });
        relay
    }

    /// The classes the held filter lets through, if one is held.
    fn classes(&self) -> Option<Vec<String>> {
        let filter = self.filter.lock().expect("not poisoned").clone()?;
        let values = filter["values"].as_array()?.clone();
        Some(
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect(),
        )
    }

    /// The relay loses the filter, as when the control plane restarts.
    fn forget(&self) {
        *self.filter.lock().expect("not poisoned") = None;
    }

    /// The relay holds `filter` for the client, as when a clear never
    /// reached it.
    fn hold(&self, filter: Value) {
        *self.filter.lock().expect("not poisoned") = Some(filter);
    }
}

fn token_filter(app: &mut App) -> Mut<'_, TokenFilter> {
    app.world_mut().resource_mut::<TokenFilter>()
}

/// `(count, matching)` of a place of the net shown.
fn counted(app: &mut App, place: PlaceId) -> (usize, Option<usize>) {
    app.world_mut()
        .run_system_once(move |net: NetReader| {
            let view = net.view();
            (view.count(place), view.projected_matching(place))
        })
        .expect("the reader runs")
}

fn mammals() -> Value {
    json!({"function": "one_of", "key": "class", "values": ["Mammal"]})
}

/// The zoo live, projected through the Mammal toggle over the relay, its
/// projected state in.
fn projected_zoo() -> (Rig, Relay) {
    let mut rig = Rig::live(zoo(0, None));
    let relay = Relay::serve(&rig.cp, 0, Duration::ZERO);
    {
        let mut filter = token_filter(&mut rig.app);
        filter.toggle("class", "Mammal".into());
        filter.projected = true;
    }
    rig.wait("the projected state", |app| {
        counted(app, FOREST) == (2, Some(1)) && token_entities(app).len() == 1
    });
    (rig, relay)
}

#[test]
fn a_projection_goes_through_the_filter_route_and_its_counts_are_kept_true() {
    // The transport says it takes `set_filter` without being started.
    assert!(HttpTransport::connect("http://127.0.0.1:9", NET, TOKEN).sets_filters());
    let mut rig = Rig::live(zoo(0, None));
    assert!(remote(&rig.app).can_project());
    // The filter's answer comes late, and the state read after it waits.
    let relay = Relay::serve(&rig.cp, 0, Duration::from_millis(300));
    {
        let mut filter = token_filter(&mut rig.app);
        filter.toggle("class", "Mammal".into());
        filter.projected = true;
    }
    let filter = rig.wait_request("the filter", |r| r.is("POST", &net_path("/filter")));
    assert_eq!(
        filter.target,
        net_path(&format!("/filter?client={}", rig.client))
    );
    assert_eq!(filter.json(), json!({"filter": mammals()}));
    rig.wait("the projected state", |app| {
        counted(app, FOREST) == (2, Some(1)) && token_entities(app).len() == 1
    });
    let filter = rig.cp.wait_answered("POST", &net_path("/filter"), 1);
    let read = rig
        .cp
        .requests()
        .into_iter()
        .find(|r| r.is("GET", &net_path("/execution/state")) && r.at > filter.at)
        .expect("the state read after the filter");
    assert_eq!(
        read.target,
        net_path(&format!("/execution/state?client={}", rig.client))
    );
    assert!(
        read.at >= filter.answered_at.expect("answered"),
        "the read reached the relay only once the filter was set"
    );
    assert!(remote(&rig.app).is_projected());
    assert_eq!(token_entities(&mut rig.app), HashSet::from([token(1)]));
    assert_eq!(counted(&mut rig.app, WETLAND), (1, Some(0)));
    assert_mirror_exact(&mut rig.app);

    // A hidden arrival over the stream moves the count and the version.
    rig.event(
        "hidden",
        json!({"kind": "added", "place": "Forest", "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    rig.wait("the hidden arrival", |app| {
        counted(app, FOREST) == (3, Some(1))
    });

    // The fox stops matching: a `removed` no firing explains leaves the
    // counts in doubt, and they are read again. The answer comes ahead of
    // the stream, at a version whose event has not arrived: it waits for
    // it, and is taken then, with no second read.
    let counts = || {
        let mut state = zoo(3, Some(&["Mammal".to_string()]));
        state["marking"]["places"]["Forest"] = json!({"count": 3, "matching": 0, "tokens": []});
        state["marking"]["places"]["Wetland"] = json!({"count": 2, "matching": 0, "tokens": []});
        state
    };
    rig.cp.once_where(
        "GET",
        &net_path("/execution/state"),
        &[("token_limit", "0")],
        Answer::ok(counts()),
    );
    rig.event(
        "removed",
        json!({"place": "Forest", "id": "1", "marking_stamp": 2, "running": false, "running_stamp": 0}),
    );
    let recount = rig.wait_request("the count read", |r| {
        r.param("token_limit").as_deref() == Some("0")
    });
    assert_eq!(recount.param("client"), Some(rig.client.clone()));
    rig.cp
        .wait_answered("GET", &net_path("/execution/state"), 3);
    idle(&mut rig.app, 10);
    assert_eq!(
        counted(&mut rig.app, FOREST),
        (2, Some(0)),
        "drifted, for now"
    );
    rig.event(
        "hidden",
        json!({"kind": "added", "place": "Wetland", "marking_stamp": 3,
               "running": false, "running_stamp": 0}),
    );
    rig.wait("the counts read", |app| {
        counted(app, FOREST) == (3, Some(0)) && version(app) == 3
    });
    assert_eq!(counted(&mut rig.app, WETLAND), (2, Some(0)));
    idle(&mut rig.app, 10);
    let count_reads = rig
        .cp
        .requests()
        .iter()
        .filter(|r| r.param("token_limit").as_deref() == Some("0"))
        .count();
    assert_eq!(count_reads, 1);

    // Off: the filter cleared on the relay, and every token read back.
    token_filter(&mut rig.app).projected = false;
    let cleared = rig.wait_request("the clear", |r| {
        r.is("POST", &net_path("/filter")) && r.json() == json!({})
    });
    assert_eq!(cleared.param("client"), Some(rig.client.clone()));
    rig.wait("every token back", |app| {
        !remote(app).is_projected() && token_entities(app).len() == 3
    });
    assert_eq!(relay.classes(), None);
    assert_eq!(counted(&mut rig.app, FOREST), (2, None));
    assert_mirror_exact(&mut rig.app);
}

#[test]
fn a_filter_naming_a_parameter_is_refused_by_the_relay_and_said_on_the_status_line() {
    let mut rig = Rig::live(zoo(0, None));
    Relay::serve(&rig.cp, 0, Duration::ZERO);
    {
        let mut filter = token_filter(&mut rig.app);
        filter.query = Query::from(Filter::equal("class", Parameter::named("season")));
        filter.projected = true;
    }
    let filter = rig.wait_request("the filter", |r| r.is("POST", &net_path("/filter")));
    assert_eq!(
        filter.json(),
        json!({"filter": {"function": "equal", "key": "class", "parameter": "season"}})
    );
    let id = rig.lines.id_of("set_filter");
    let lines = rig.lines.clone();
    rig.wait("the refusal", |_| lines.error_for(&id).is_some());
    let error = rig.lines.error_for(&id).expect("an error");
    assert_eq!(error["code"], "invalid_params");
    let message = error["message"].as_str().expect("a message").to_string();
    assert!(message.contains("projects by values only"), "{message}");
    assert!(message.contains("'class'"), "{message}");

    // Shown: on the status line and in the log; the net is not projected,
    // and the filter is not sent again.
    let refused = format!("projection refused: {message}");
    rig.wait("the notice", |app| {
        remote(app).notice() == Some(refused.as_str())
    });
    assert!(logged(&rig.app, &refused));
    idle(&mut rig.app, 10);
    assert!(!remote(&rig.app).is_projected());
    assert_eq!(rig.cp.count("POST", &net_path("/filter")), 1);
    assert_eq!(phase(&rig.app), Phase::Live);
    assert_eq!(counted(&mut rig.app, FOREST), (2, None));
    assert_eq!(token_entities(&mut rig.app).len(), 3);
}

#[test]
fn a_stream_that_says_the_filter_stands_is_believed_and_one_that_lost_it_gets_it_again() {
    let (mut rig, relay) = projected_zoo();
    let filters = |cp: &ControlPlane| cp.count("POST", &net_path("/filter"));
    assert_eq!(filters(&rig.cp), 1);

    // The stream drops and reopens with the client id, and says first that
    // the filter stands: the reopen's read is all that is asked.
    rig.stream.close();
    rig.stream = rig.cp.wait_stream(1);
    let reopened = rig.cp.wait_request("the reconnect", |r| {
        r.path() == events_path() && r.param("after") == Some(START_SEQ.to_string())
    });
    assert_eq!(reopened.param("client"), Some(rig.client.clone()));
    rig.stream
        .send_unnumbered(&projection_event(OTHER_NET, &[]));
    rig.stream.send_unnumbered(&projection_event(
        NET,
        &[(None, json!({"filter": mammals()}))],
    ));
    rig.wait("the refetch after the reopen", |app| {
        sync(app) == 3 && phase(app) == Phase::Live
    });
    idle(&mut rig.app, 10);
    assert_eq!(filters(&rig.cp), 1, "it stands: nothing is sent");
    assert!(remote(&rig.app).is_projected());
    assert_eq!(counted(&mut rig.app, FOREST), (2, Some(1)));

    // Reopened again, the relay has lost it (it restarted): it is set again
    // at once, and the state read again through it.
    relay.forget();
    rig.stream.close();
    rig.stream = rig.cp.wait_stream(2);
    rig.stream.send_unnumbered(&projection_event(NET, &[]));
    let again = rig.wait_request("the filter set again", |r| {
        r.is("POST", &net_path("/filter")) && r.at > reopened.at
    });
    assert_eq!(again.json(), json!({"filter": mammals()}));
    assert_eq!(again.param("client"), Some(rig.client.clone()));
    rig.wait("projected again", |app| {
        relay.classes().is_some()
            && phase(app) == Phase::Live
            && counted(app, FOREST) == (2, Some(1))
            && token_entities(app).len() == 1
    });
    assert!(logged(
        &rig.app,
        "projection set again: the relay no longer held it"
    ));
    let again = rig.cp.wait_answered("POST", &net_path("/filter"), 2);
    let last_read = rig
        .cp
        .requests()
        .into_iter()
        .rfind(|r| r.is("GET", &net_path("/execution/state")))
        .expect("a read");
    assert!(last_read.at >= again.answered_at.expect("answered"));
    // The announcements moved no cursor: every reopen asked after the
    // worker's last event.
    let afters: Vec<Option<String>> = rig
        .cp
        .requests()
        .iter()
        .filter(|r| r.path() == events_path())
        .map(|r| r.param("after"))
        .collect();
    assert_eq!(
        afters,
        [
            Some(SKIP_REPLAY.to_string()),
            Some(START_SEQ.to_string()),
            Some(START_SEQ.to_string())
        ]
    );
}

#[test]
fn a_filter_the_relay_holds_for_a_connection_that_projects_nothing_is_cleared() {
    let mut rig = Rig::live(zoo(0, None));
    let relay = Relay::serve(&rig.cp, 0, Duration::ZERO);
    let route = net_path("/filter");
    rig.wait("every token", |app| token_entities(app).len() == 3);
    assert!(!remote(&rig.app).is_projected());

    // The relay holds a filter on the zoo for this client, which projects
    // nothing (a clear that never reached it); the stream drops, and its
    // reopen says so. Another net's filters are not this connection's.
    relay.hold(mammals());
    rig.stream.close();
    rig.stream = rig.cp.wait_stream(1);
    rig.stream.send_unnumbered(&projection_event(
        OTHER_NET,
        &[(None, json!({"filter": mammals()}))],
    ));
    rig.stream.send_unnumbered(&projection_event(
        NET,
        &[(None, json!({"filter": mammals()}))],
    ));
    let cleared = rig.wait_request("the clear", |r| r.is("POST", &route));
    assert_eq!(cleared.json(), json!({}));
    assert_eq!(cleared.param("client"), Some(rig.client.clone()));

    // The zoo read again after it, whole.
    rig.wait("every token read back", |app| {
        relay.classes().is_none()
            && phase(app) == Phase::Live
            && token_entities(app).len() == 3
            && counted(app, FOREST) == (2, None)
    });
    let cleared = rig.cp.wait_answered("POST", &route, 1);
    let last_read = rig
        .cp
        .requests()
        .into_iter()
        .rfind(|r| r.is("GET", &net_path("/execution/state")))
        .expect("a read");
    assert!(last_read.at >= cleared.answered_at.expect("answered"));
    assert!(logged(
        &rig.app,
        "projection cleared: the relay still held one on the loaded net"
    ));
    idle(&mut rig.app, 10);
    assert_eq!(rig.cp.count("POST", &route), 1);
    assert!(!remote(&rig.app).is_projected());
    assert_eq!(counted(&mut rig.app, WETLAND), (1, None));
    assert_mirror_exact(&mut rig.app);
}

// ----- a net's own controls ------------------------------------------------------------------

/// Presses `control` with `value` through `NetEvents::press`, as the legend
/// does: `None` once it is sent, or the answer at once when the connection
/// could not send it.
fn send_press(app: &mut App, control: &str, value: ControlValue) -> Option<PressAnswer> {
    let control = control.to_string();
    app.world_mut()
        .run_system_once(move |mut net: NetEvents| net.press(&control, value.clone()))
        .expect("the press runs")
}

/// Updates the app until the answer to the press of `control` comes, for
/// `patience` at most.
#[track_caller]
fn press_answer(app: &mut App, control: &str, patience: Duration) -> PressAnswer {
    let started = Instant::now();
    loop {
        update(app);
        let answers = app
            .world_mut()
            .run_system_once(|mut net: NetEvents| net.press_answers())
            .expect("the answers are read");
        if let Some(answer) = answers.into_iter().next() {
            assert_eq!(answer.control, control);
            return answer;
        }
        assert!(
            !matches!(phase(app), Phase::Closed(_)) && started.elapsed() < patience,
            "no answer to the press of {control}: phase {:?}",
            phase(app)
        );
        std::thread::sleep(NAP);
    }
}

/// Presses and waits for the answer.
#[track_caller]
fn press(app: &mut App, control: &str, value: ControlValue, patience: Duration) -> PressAnswer {
    send_press(app, control, value).unwrap_or_else(|| press_answer(app, control, patience))
}

/// A press goes to the server's `POST /press` with its control, and its
/// value when it has one, and the answer comes back as the press's:
/// `nothing` with its reason; `pressed`, held until the stream brings the
/// event the press caused; and a refusal with the protocol's code.
#[test]
fn a_press_goes_to_its_route_and_its_answer_comes_back() {
    let mut rig = Rig::live(python_state(1));
    let route = net_path("/press");

    rig.cp.once(
        "POST",
        &route,
        Answer::ok(
            json!({"status": "nothing", "reason": "Change is not enabled",
                   "running": false, "running_stamp": 0,
                          "marking_stamp": 0}),
        ),
    );
    let answer = press(&mut rig.app, "change", ControlValue::None, PATIENCE);
    assert_eq!(
        (answer.status, answer.reason.as_deref()),
        (PressStatus::Nothing, Some("Change is not enabled"))
    );
    let sent = rig.cp.wait_answered("POST", &route, 1);
    assert_eq!(
        sent.json(),
        json!({"control": "change"}),
        "a button has no value"
    );

    rig.cp.once(
        "POST",
        &route,
        Answer::ok(
            json!({"status": "pressed", "marking_stamp": 1, "running": false, "running_stamp": 0}),
        ),
    );
    assert_eq!(
        send_press(&mut rig.app, "car", ControlValue::Text("Taxi".into())),
        None
    );
    let sent = rig.cp.wait_answered("POST", &route, 2);
    assert_eq!(sent.json(), json!({"control": "car", "value": "Taxi"}));
    let id = rig.lines.id_of("press");
    idle(&mut rig.app, 30);
    assert_eq!(rig.lines.answer_at(&id), None, "the answer is held");
    rig.event(
        "added",
        json!({"place": "Receiving", "id": "8", "label": "Taxi",
               "marking_stamp": 1, "running": false, "running_stamp": 0}),
    );
    let answer = press_answer(&mut rig.app, "car", PATIENCE);
    assert_eq!((answer.status, answer.reason), (PressStatus::Pressed, None));
    assert_eq!(read(&mut rig.app, |view| view.count(RECEIVING)), 8);

    rig.cp.once(
        "POST",
        &route,
        Answer::status(
            404,
            json!({"detail": "the net declares no control 'nope'", "reason": "unknown_control"}),
        ),
    );
    let answer = press(&mut rig.app, "nope", ControlValue::None, PATIENCE);
    assert_eq!(
        (answer.status, answer.reason.as_deref()),
        (
            PressStatus::Error("unknown_control".into()),
            Some("the net declares no control 'nope'")
        )
    );
    assert_eq!(phase(&rig.app), Phase::Live);
    assert_mirror_exact(&mut rig.app);
}

// ----- a real server -----------------------------------------------------------------------

/// Goes live on a real server's net, fires it once, resets it, and says
/// what it saw. Skips unless `PETRITYPE_SERVER_URL`, `PETRITYPE_NET_ID`
/// and `PETRITYPE_TOKEN` (of scope `operate`) are set and the net is
/// loaded.
#[test]
fn a_real_server_goes_live_fires_and_resets() {
    let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let (Some(server), Some(net), Some(token)) = (
        var("PETRITYPE_SERVER_URL"),
        var("PETRITYPE_NET_ID"),
        var("PETRITYPE_TOKEN"),
    ) else {
        eprintln!(
            "skipping: set PETRITYPE_SERVER_URL, PETRITYPE_NET_ID and PETRITYPE_TOKEN (scope \
             operate) to run this against a net loaded on a petritype-server"
        );
        return;
    };
    let mut app = headless(RemoteNet::connect_http(&server, &net, &token));
    // Real time: the server answers when it answers.
    app.insert_resource(TimeUpdateStrategy::Automatic);
    let patient = |app: &mut App, what: &str, done: fn(&mut App) -> bool| {
        let started = Instant::now();
        loop {
            update(app);
            if done(app) {
                return;
            }
            assert!(
                !matches!(phase(app), Phase::Closed(_)) && started.elapsed() < 6 * PATIENCE,
                "waiting for {what}: phase {:?}, stepper {:?}",
                phase(app),
                fire_phase(app)
            );
            std::thread::sleep(NAP);
        }
    };
    patient(&mut app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });
    eprintln!(
        "live: runtime {:?}, net {:?}, generation {}, version {}",
        remote(&app).runtime(),
        remote(&app).net_name(),
        remote(&app).generation(),
        remote(&app).marking_stamp()
    );

    request_fire(&mut app);
    update(&mut app);
    patient(&mut app, "the Fire", |app| {
        fire_phase(app) == FirePhase::Ready
    });
    eprintln!(
        "fired: landed {}, version {}",
        read(&mut app, |view| view.counts().landed),
        remote(&app).marking_stamp()
    );

    let generation = remote(&app).generation();
    app.world_mut().write_message(ResetNet);
    let started = Instant::now();
    loop {
        update(&mut app);
        if remote(&app).generation() > generation && phase(&app) == Phase::Live {
            break;
        }
        assert!(
            !matches!(phase(&app), Phase::Closed(_)) && started.elapsed() < 6 * PATIENCE,
            "waiting for the reset: phase {:?}",
            phase(&app)
        );
        std::thread::sleep(NAP);
    }
    eprintln!(
        "reset: generation {}, runtime {:?}",
        remote(&app).generation(),
        remote(&app).runtime()
    );
}

/// Presses a real server's net's controls and says what it answered: a
/// control the net does not declare, which the runtime refuses with
/// `unknown_control`, and the net's first button, if it has one, which the
/// runtime runs; or, for one that fires, refuses with why its transition
/// cannot launch (protocol §6.6), and for any other may answer `nothing`.
/// Skips as the test above does, and when the net declares no control (its
/// runtime may predate them).
#[test]
fn a_real_server_presses_a_control() {
    let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let (Some(server), Some(net), Some(token)) = (
        var("PETRITYPE_SERVER_URL"),
        var("PETRITYPE_NET_ID"),
        var("PETRITYPE_TOKEN"),
    ) else {
        eprintln!(
            "skipping: set PETRITYPE_SERVER_URL, PETRITYPE_NET_ID and PETRITYPE_TOKEN (scope \
             operate) to press a control of a net loaded on a petritype-server"
        );
        return;
    };
    let mut app = headless(RemoteNet::connect_http(&server, &net, &token));
    app.insert_resource(TimeUpdateStrategy::Automatic);
    let started = Instant::now();
    while phase(&app) != Phase::Live {
        update(&mut app);
        assert!(
            !matches!(phase(&app), Phase::Closed(_)) && started.elapsed() < 6 * PATIENCE,
            "waiting for the connection to go live: phase {:?}",
            phase(&app)
        );
        std::thread::sleep(NAP);
    }
    let controls = read(&mut app, |view| view.controls());
    if controls.is_empty() {
        eprintln!("skipping: net {net} declares no controls");
        return;
    }
    eprintln!(
        "controls: {:?}",
        controls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>()
    );

    let undeclared = "a control no net declares";
    let answer = press(&mut app, undeclared, ControlValue::None, 6 * PATIENCE);
    assert_eq!(
        answer.status,
        PressStatus::Error("unknown_control".into()),
        "{answer:?}"
    );

    if let Some(button) = controls
        .iter()
        .find(|control| matches!(control.kind, ControlKind::Button))
    {
        let version = remote(&app).marking_stamp();
        let answer = press(&mut app, &button.name, ControlValue::None, 6 * PATIENCE);
        let fires = button.action == Some(Action::Fire);
        let launch_refused = |code: &str| {
            matches!(
                code,
                "function_still_running"
                    | "net_held"
                    | "not_enabled"
                    | "outranked"
                    | "tokens_being_read"
                    | "carrier_busy"
                    | "waiting_for_thread"
                    | "thread_unavailable"
                    | "no_spawner"
            )
        };
        match &answer.status {
            PressStatus::Pressed => {}
            PressStatus::Nothing if !fires => {}
            PressStatus::Error(code) if fires && launch_refused(code) => {}
            _ => panic!("{answer:?}"),
        }
        eprintln!(
            "pressed {}: {:?} {:?}, version {version} to {}",
            button.name,
            answer.status,
            answer.reason,
            remote(&app).marking_stamp()
        );
    }
}
