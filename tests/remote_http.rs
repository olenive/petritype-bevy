//! A net on a petritype-server worker, headless: the remote source over
//! `HttpTransport` against a fake control plane (`tests/control_plane`),
//! with the `http` feature only.
//!
//! Every app here runs `MinimalPlugins` plus `MirrorPlugin`, with frames
//! stepped by hand as in `tests/remote.rs`, while the transport's threads
//! talk to the fake over real sockets; so every wait polls `update` with a
//! short nap, for ten seconds at most. The states and notifications are the
//! Python-shaped ones of `tests/common`, carried in the worker's envelope.
//! After every update the token entities must be the mirror's tokens. The
//! last test runs against a real server, and only when
//! `PETRITYPE_SERVER_URL`, `PETRITYPE_NET_ID` and `PETRITYPE_TOKEN` are set.

#![cfg(feature = "http")]

mod common;
mod control_plane;

use std::time::Instant;

use common::*;
use control_plane::{
    Answer, ControlPlane, EventStream, Recorded, gap_marker, net_event, worker_event,
};
use petritype_bevy::{
    HttpTransport, InnerWindows, OpenInnerWindow, OuterNotes, ResetNet, RunMode, SidePanel,
    StepPhase, Stepper, TokenFilter,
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
                step_phase(app),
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

fn step_phase(app: &App) -> StepPhase {
    app.world().resource::<Stepper>().phase()
}

fn request_step(app: &mut App) {
    app.world_mut().resource_mut::<Stepper>().request_step();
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

/// A fake serving `state` and an app gone live on it, its event stream
/// open and its cursor seeded at [`START_SEQ`] by the worker's marker.
struct Rig {
    cp: ControlPlane,
    app: App,
    lines: Lines,
    stream: EventStream,
    /// The last sequence number sent.
    seq: u64,
    /// The last marking version sent.
    version: u64,
}

impl Rig {
    fn live(state: Value) -> Rig {
        let version = state["marking_version"].as_u64().expect("a version");
        let cp = ControlPlane::start();
        serve_net(&cp);
        cp.on("GET", &net_path("/execution/state"), Answer::ok(state));
        let (mut app, lines) = app_on(&cp);
        wait_for(&mut app, "the connection to go live", |app| {
            phase(app) == Phase::Live
        });
        let stream = cp.wait_stream(0);
        // The first connection asks to skip the replay, and the worker's
        // answer is a marker saying where its sequence is.
        stream.send(0, &gap_marker("restarted", SKIP_REPLAY, START_SEQ));
        Rig {
            cp,
            app,
            lines,
            stream,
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
        let version = data["marking_version"].as_u64().unwrap_or(self.version);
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

fn launched(token: u64, version: u64) -> Value {
    json!({"transition": "Sort", "consumed": [["Receiving", token.to_string()]],
           "marking_version": version, "running": false})
}

fn distributed(made: u64, from: u64, version: u64) -> Value {
    json!({"transition": "Sort", "produced": [["Sorting", made.to_string(), parcel(from)]],
           "duration_ms": 0.5, "marking_version": version, "running": false})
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
    wait_for(&mut app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });

    let row = cp.wait_request("the net's row", |r| {
        r.is("GET", &format!("/api/nets/{NET}"))
    });
    assert_eq!(row.header("authorization"), Some(bearer().as_str()));
    let stream = cp.wait_request("the event stream", |r| r.path() == events_path());
    assert_eq!(
        stream.target,
        format!("{}?after={SKIP_REPLAY}", events_path())
    );
    assert_eq!(stream.header("authorization"), Some(bearer().as_str()));
    assert_eq!(stream.header("accept"), Some("text/event-stream"));
    let state = cp.wait_request("the state", |r| r.is("GET", &net_path("/execution/state")));
    assert_eq!(state.target, net_path("/execution/state"), "no query");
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
        (1..=8).map(token).collect::<Vec<_>>()
    );
    assert_eq!(token_entities(&mut app).len(), 8);
    assert_mirror_exact(&mut app);
}

// ----- notifications -----------------------------------------------------------------

#[test]
fn a_launched_and_distributed_pair_over_the_stream_moves_tokens_and_the_version() {
    let mut rig = Rig::live(python_state(1));
    rig.event("launched", launched(1, 1));
    rig.wait("the launch", |app| version(app) == 1);
    assert_eq!(
        transition_state(&mut rig.app, SORT),
        TransitionState::Running
    );
    assert!(token_view(&mut rig.app, token(1)).is_none());

    rig.event("distributed", distributed(9, 1, 2));
    rig.wait("the landing", |app| version(app) == 2);
    assert_eq!(tokens_of(&mut rig.app, SORTING), [token(9)]);
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        (2..=8).map(token).collect::<Vec<_>>()
    );
    assert_eq!(read(&mut rig.app, |view| view.fired_count()), 1);
    assert_eq!(read(&mut rig.app, |view| view.in_flight_count()), 0);
    assert_eq!(sync(&rig.app), 1, "no resync");
    assert_eq!(rig.cp.count("GET", &net_path("/execution/state")), 1);
}

#[test]
fn a_notification_the_state_already_reflects_is_ignored() {
    let mut rig = Rig::live(python_state_with(1, 5, 1..=8, 8));
    // A relay can deliver these after the state that reflects them.
    rig.event("launched", launched(1, 5));
    rig.event("launched", launched(2, 3));
    // And then the next one, which applies.
    rig.event("launched", launched(3, 6));
    rig.wait("the next version", |app| version(app) == 6);
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        [1, 2, 4, 5, 6, 7, 8].map(token)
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
    rig.event_of(OTHER_NET, "launched", launched(2, 1));
    rig.event("launched", launched(1, 1));
    rig.wait("the net's own launch", |app| version(app) == 1);

    assert_eq!(
        remote(&rig.app).log().collect::<Vec<_>>(),
        ["sorting parcel 1"]
    );
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        (2..=8).map(token).collect::<Vec<_>>(),
        "the other net's launch did not touch this one"
    );
    assert_eq!(rig.lines.methods_received(), ["launched"]);
    assert_eq!(sync(&rig.app), 1);
}

// ----- the hold rule -------------------------------------------------------------------

#[test]
fn a_step_answer_that_overtakes_its_notifications_waits_for_them() {
    let mut rig = Rig::live(python_state(1));
    let step = net_path("/execution/step");
    rig.cp.on(
        "POST",
        &step,
        Answer::ok(
            json!({"fired": true, "transition": "Sort", "marking_version": 2, "running": false}),
        ),
    );
    request_step(&mut rig.app);
    update(&mut rig.app);
    assert_eq!(step_phase(&rig.app), StepPhase::Requested);
    rig.cp.wait_answered("POST", &step, 1);
    let id = rig.lines.id_of("step");

    // The answer is in and its notifications are not: it waits.
    idle(&mut rig.app, 30);
    assert_eq!(step_phase(&rig.app), StepPhase::Requested);
    assert_eq!(rig.lines.answer_at(&id), None, "the answer is held");

    rig.event("launched", launched(1, 1));
    rig.event("distributed", distributed(9, 1, 2));
    let mut seen = vec![StepPhase::Requested];
    rig.wait("the step to finish", |app| {
        let now = step_phase(app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        now == StepPhase::Ready
    });
    assert!(seen.contains(&StepPhase::Absorbing(SORT)), "{seen:?}");
    assert!(seen.contains(&StepPhase::Settling(SORT)), "{seen:?}");
    assert_eq!(read(&mut rig.app, |view| view.fired_count()), 1);
    assert_eq!(sync(&rig.app), 1, "no resync");
    assert!(gaps_logged(&rig.app).is_empty());
    // The order a pipe gives: the notifications, then the answer.
    let launch = rig.lines.notification_at("launched").expect("launched");
    let landing = rig
        .lines
        .notification_at("distributed")
        .expect("distributed");
    let answer = rig.lines.answer_at(&id).expect("the answer");
    assert!(
        launch < landing && landing < answer,
        "{launch} {landing} {answer}"
    );

    // An answer whose notifications never come is handed over at the
    // limit, so a dead stream cannot wedge the controls.
    rig.cp.on(
        "POST",
        &step,
        Answer::ok(
            json!({"fired": true, "transition": "Sort", "marking_version": 4, "running": false}),
        ),
    );
    request_step(&mut rig.app);
    update(&mut rig.app);
    rig.cp.wait_answered("POST", &step, 2);
    let answered = Instant::now();
    let id = rig.lines.id_of("step");
    let lines = rig.lines.clone();
    rig.wait("the held answer", |_| lines.answer_at(&id).is_some());
    let held = answered.elapsed();
    assert!(
        held >= Duration::from_millis(1500) && held < Duration::from_secs(3),
        "held for {held:?}"
    );
    rig.wait("the stepper", |app| step_phase(app) == StepPhase::Ready);
}

#[test]
fn an_answer_that_changed_nothing_is_not_held_on_a_quiet_stream() {
    // No event of the net comes on the stream: only the state's answer has
    // said where the net is.
    let mut rig = Rig::live(python_state_with(1, 7, 1..=8, 8));
    rig.cp.on(
        "POST",
        &net_path("/execution/stop"),
        Answer::ok(json!({"status": "stopped", "marking_version": 7, "running": false})),
    );
    rig.cp.on(
        "POST",
        &net_path("/transitions/Sort/enable"),
        Answer::ok(json!({"marking_version": 7})),
    );
    rig.cp.on(
        "POST",
        &net_path("/execution/step"),
        Answer::ok(json!({"fired": false, "marking_version": 7, "running": false})),
    );
    let asks = [
        ("stop", json!({}), "/execution/stop"),
        (
            "enable",
            json!({"transition": "Sort"}),
            "/transitions/Sort/enable",
        ),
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

    // A step that fired nothing.
    request_step(&mut rig.app);
    update(&mut rig.app);
    assert_eq!(step_phase(&rig.app), StepPhase::Requested);
    rig.cp
        .wait_answered("POST", &net_path("/execution/step"), 1);
    let answered = Instant::now();
    rig.wait("the stepper", |app| step_phase(app) == StepPhase::Ready);
    let took = answered.elapsed();
    assert!(took < Duration::from_millis(500), "`step` took {took:?}");
    assert!(rig.lines.methods_received().is_empty(), "no notifications");
}

#[test]
fn the_hold_follows_versions_that_start_over() {
    // Live at a high version, which the stream says too.
    let mut rig = Rig::live(python_state_with(1, 50, 1..=8, 8));
    rig.event(
        "fireable",
        json!({"transitions": ["Sort"], "marking_version": 50, "running": false}),
    );
    // The net is loaded again on the server's page: a new process, whose
    // versions start over.
    rig.cp.on(
        "GET",
        &net_path("/execution/state"),
        Answer::ok(python_state_with(2, 1, 1..=8, 8)),
    );
    rig.event(
        "reloaded",
        json!({"generation": 2, "reason": "load", "marking_version": 1, "running": false}),
    );
    rig.wait("the reloaded net", |app| {
        remote(app).generation() == 2 && phase(app) == Phase::Live
    });
    assert_eq!(version(&mut rig.app), 1);

    // A step answered at version 3 before its notifications waits for them,
    // though the stream and the first answer once said 50.
    let step = net_path("/execution/step");
    rig.cp.on(
        "POST",
        &step,
        Answer::ok(
            json!({"fired": true, "transition": "Sort", "marking_version": 3, "running": false}),
        ),
    );
    request_step(&mut rig.app);
    update(&mut rig.app);
    rig.cp.wait_answered("POST", &step, 1);
    let id = rig.lines.id_of("step");
    idle(&mut rig.app, 30);
    assert_eq!(step_phase(&rig.app), StepPhase::Requested);
    assert_eq!(rig.lines.answer_at(&id), None, "the answer is held");

    rig.event("launched", launched(1, 2));
    rig.event("distributed", distributed(9, 1, 3));
    let mut seen = vec![StepPhase::Requested];
    rig.wait("the step to finish", |app| {
        let now = step_phase(app);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
        now == StepPhase::Ready
    });
    assert!(seen.contains(&StepPhase::Absorbing(SORT)), "{seen:?}");
    assert!(seen.contains(&StepPhase::Settling(SORT)), "{seen:?}");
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
    let landing = rig
        .lines
        .notification_at("distributed")
        .expect("distributed");
    let answer = rig.lines.answer_at(&id).expect("the answer");
    assert!(landing < answer, "{landing} {answer}");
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

    // A step the control plane gave up waiting for.
    rig.cp.on(
        "POST",
        &net_path("/execution/step"),
        Answer::status(
            504,
            json!({"detail": "The step had not landed after 15s.", "reason": "timeout"}),
        ),
    );
    request_step(&mut rig.app);
    update(&mut rig.app);
    let id = lines.id_of("step");
    rig.wait("the step's error", |app| {
        lines.error_for(&id).is_some() && step_phase(app) == StepPhase::Ready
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
    assert!(reason.contains("401"), "{reason}");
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

// ----- the stream ---------------------------------------------------------------------

#[test]
fn a_dropped_stream_reconnects_from_its_cursor_and_a_gap_refetches() {
    let mut rig = Rig::live(python_state(1));
    rig.event("launched", launched(1, 1));
    rig.wait("the launch", |app| version(app) == 1);
    rig.cp.on(
        "GET",
        &net_path("/execution/state"),
        Answer::ok(python_state_with(1, 1, 2..=8, 7)),
    );

    // A dropped connection reopens from the last event seen, and the reopen
    // alone is a gap: what was missed is unknown.
    rig.stream.close();
    rig.stream = rig.cp.wait_stream(1);
    let reopened = rig.cp.wait_request("the reconnect", |r| {
        r.target == format!("{}?after={}", events_path(), START_SEQ + 1)
    });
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
    rig.cp.wait_request("the reconnect from the marker", |r| {
        r.target == format!("{}?after=140", events_path())
    });
    rig.wait("the refetch after the outage", |app| {
        sync(app) == 4 && phase(app) == Phase::Live
    });
    assert!(logged(
        &rig.app,
        "stream gap: worker unavailable: ConnectError"
    ));
    assert_eq!(
        tokens_of(&mut rig.app, RECEIVING),
        (2..=8).map(token).collect::<Vec<_>>()
    );
}

// ----- route shapes ---------------------------------------------------------------------

#[test]
fn a_capped_place_pages_by_its_route_and_names_are_encoded_in_paths() {
    let mut rig = Rig::live(python_state_with(1, 0, 1..=200, 300));
    rig.event("launched", launched(250, 1));
    let page = rig.wait_request("the page", |r| {
        r.path() == net_path("/places/Receiving/tokens")
    });
    assert_eq!(page.method, "GET");
    assert_eq!(
        page.target,
        net_path("/places/Receiving/tokens?offset=0&limit=200")
    );
    // The control plane does not relay this route yet: its plain 404 stops
    // the paging and nothing else.
    let lines = rig.lines.clone();
    let id = lines.id_of("get_place_tokens");
    rig.wait("the 404", |_| lines.error_for(&id).is_some());
    assert_eq!(lines.error_for(&id).expect("an error")["code"], "http_404");
    idle(&mut rig.app, 10);
    assert_eq!(phase(&rig.app), Phase::Live);
    assert_eq!(version(&mut rig.app), 1);
    assert_eq!(read(&mut rig.app, |view| view.count(RECEIVING)), 299);
    assert_eq!(
        rig.cp.count("GET", &net_path("/places/Receiving/tokens")),
        1
    );

    // Names and ids land in the path percent-encoded.
    remote_mut(&mut rig.app)
        .request("disable", json!({"transition": "Dispatch Truck"}))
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
    let disable = rig.cp.wait_request("the switch", |r| {
        r.method == "POST" && r.path().contains("/transitions/")
    });
    assert_eq!(
        disable.target,
        net_path("/transitions/Dispatch%20Truck/disable")
    );
    let fetch = rig.cp.wait_request("the token", |r| {
        r.method == "GET" && r.path().contains("/tokens/7")
    });
    assert_eq!(fetch.target, net_path("/tokens/7%2F8%20x"));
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

#[test]
fn a_slow_step_does_not_hold_up_a_token_fetched_after_it() {
    let mut rig = Rig::live(python_state(1));
    rig.cp.on(
        "POST",
        &net_path("/execution/step"),
        Answer::ok(json!({"fired": false, "marking_version": 0, "running": false}))
            .after(Duration::from_secs(1)),
    );
    rig.cp.on(
        "GET",
        &net_path("/tokens/1"),
        Answer::ok(
            json!({"id": "1", "place": "Receiving", "type_name": "Parcel",
                          "kind": "json", "value": {"id": 1, "deferrals": 0}}),
        ),
    );
    request_step(&mut rig.app);
    update(&mut rig.app);
    rig.cp
        .wait_request("the step", |r| r.is("POST", &net_path("/execution/step")));
    select(
        &mut rig.app,
        Selection::Token {
            place: RECEIVING,
            token: token(1),
        },
    );
    rig.wait("both answers", |app| {
        remote(app).token_value(token(1)).is_some() && step_phase(app) == StepPhase::Ready
    });
    let step = rig
        .lines
        .answer_at(&rig.lines.id_of("step"))
        .expect("the step's answer");
    let fetched = rig
        .lines
        .answer_at(&rig.lines.id_of("get_token"))
        .expect("the token's answer");
    assert!(fetched < step, "the token at {fetched}, the step at {step}");
}

// ----- a real server -----------------------------------------------------------------------

/// Goes live on a real server's net, takes one step, resets it, and says
/// what it saw. Skips unless `PETRITYPE_SERVER_URL`, `PETRITYPE_NET_ID`
/// and `PETRITYPE_TOKEN` (of scope `operate`) are set and the net is
/// loaded.
#[test]
fn a_token_that_holds_nets_is_badged_and_descending_into_it_is_refused() {
    // The server relays no `nested_id` yet, which the transport says
    // without being started.
    assert!(!HttpTransport::connect("http://127.0.0.1:9", NET, TOKEN).addresses_inner_nets());

    let mut state = python_state(1);
    state["topology"]["places"][0]["nested"] = json!(true);
    state["marking"]["places"]["Receiving"]["tokens"][0]["nets"] = json!([
        {"name": "contents", "nested_id": "5", "path": "parcel-distribution/Receiving/#1/contents",
         "count": 2}
    ]);
    let mut rig = Rig::live(state);
    let badge = |app: &mut App| {
        app.world_mut()
            .run_system_once(|net: NetReader| net.view().inner_count(RECEIVING, token(1)))
            .expect("the reader runs")
    };
    assert_eq!(badge(&mut rig.app), Some(2), "the badge needs no address");
    let states = |cp: &ControlPlane| {
        cp.requests()
            .iter()
            .filter(|r| r.target.contains("/execution/state"))
            .count()
    };
    let before = states(&rig.cp);
    assert!(!remote_mut(&mut rig.app).descend(RECEIVING, token(1)));
    assert_eq!(
        remote(&rig.app).notice(),
        Some("descend needs a direct runner")
    );
    idle(&mut rig.app, 5);
    assert_eq!(states(&rig.cp), before, "nothing is asked");
    assert_eq!(phase(&rig.app), Phase::Live);
    assert!(remote(&rig.app).address().is_none());

    // Every other inner view is refused the same way: one opened by hand,
    // the side panel's, a window's, and the inspector's peek; the token
    // stays selected and badged.
    assert_eq!(
        remote_mut(&mut rig.app).open_inner(RECEIVING, token(1)),
        Err("descend needs a direct runner".to_string())
    );
    rig.app.world_mut().resource_mut::<SidePanel>().open = true;
    *rig.app.world_mut().resource_mut::<Selection>() = Selection::Token {
        place: RECEIVING,
        token: token(1),
    };
    rig.app.world_mut().write_message(OpenInnerWindow {
        place: RECEIVING,
        token: token(1),
    });
    idle(&mut rig.app, 5);
    let panel = rig.app.world().resource::<SidePanel>();
    assert_eq!(panel.view(), None);
    assert_eq!(
        panel.status_line(
            Some(remote(&rig.app)),
            rig.app.world().resource::<OuterNotes>()
        ),
        "descend needs a direct runner"
    );
    assert!(rig.app.world().resource::<InnerWindows>().is_empty());
    assert_eq!(remote(&rig.app).peek_answer("5"), None);
    assert!(remote(&rig.app).inner_views().is_empty());
    assert_eq!(
        states(&rig.cp),
        before,
        "still nothing asked of the inner net"
    );
    assert_eq!(badge(&mut rig.app), Some(2));
}

#[test]
fn the_projection_is_refused_and_the_filter_stays_the_viewers() {
    // The server has no `set_filter` route, which the transport says
    // without being started.
    assert!(!HttpTransport::connect("http://127.0.0.1:9", NET, TOKEN).sets_filters());

    let mut rig = Rig::live(python_state(1));
    assert!(!remote(&rig.app).can_project());
    let before = rig.cp.requests().len();
    {
        let mut filter = rig.app.world_mut().resource_mut::<TokenFilter>();
        filter.toggle("class", "Bird".into());
        filter.projected = true;
    }
    idle(&mut rig.app, 5);
    assert!(!remote(&rig.app).is_projected());
    assert_eq!(rig.cp.requests().len(), before, "nothing is asked");
    assert_eq!(phase(&rig.app), Phase::Live);
}

#[test]
fn a_real_server_goes_live_steps_and_resets() {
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
                step_phase(app)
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
        remote(&app).marking_version()
    );

    request_step(&mut app);
    update(&mut app);
    patient(&mut app, "the step", |app| {
        step_phase(app) == StepPhase::Ready
    });
    eprintln!(
        "stepped: fired {}, version {}",
        read(&mut app, |view| view.fired_count()),
        remote(&app).marking_version()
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
