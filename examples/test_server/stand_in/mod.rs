//! The stand-in for petritype-server behind the test page: two origins on
//! the loopback address, the Rust runner in process behind the routes.
//!
//! - **The page's origin** ([`page`]) serves the page and the bundle that
//!   `wasm-bindgen` makes, every answer under the content security policy
//!   the server session intends to send, with a nonce fresh on each.
//! - **The API origin** ([`api`]) answers the server's routes, the ones the
//!   viewer's `relay` writes, and the worker's event stream. It signs in
//!   with a session cookie (`GET /sign-in`) or, for the desktop, a bearer
//!   token; it sends the cross-origin headers for the page's origin with
//!   credentials; it refuses a request that carries the cookie and changes
//!   something from another origin; and it counts its event streams and
//!   refuses the twenty-fifth.
//! - **Behind the routes** ([`runner`]) the runner's state machine holds
//!   `post-office`, or the traffic light, a net that never runs dry. Each
//!   route becomes the protocol request it stands for ([`inverse`]), each
//!   response becomes the route's answer, and each notification goes into
//!   the worker's buffer, numbered and in the worker's envelope.
//!
//! **Where it differs from the server.** The server keeps a filter for
//! each client and projects that client's reads and stream itself, and
//! never passes `set_filter` to the net process, which every viewer
//! shares. The stand-in passes it to the runner, which projects its one
//! connection: right for one viewer, and a filter set by one viewer is
//! every viewer's. Its stream's `projection` announcement lists the filters
//! the runner holds, whichever client set them, so that a viewer that
//! opens a stream clears a filter it did not set. It keeps the loaded
//! net's filter across a reset, as the server does, and forgets the inner
//! nets' with them. Besides: it serves one net on one worker, counts every
//! event stream against one account, issues sessions it forgets when it
//! stops, and sends no `heartbeat`, `memory_stats` or `log` events. Its
//! routes are the server's version 2 build's (`GET /place-tokens`, `POST
//! /enable` and `/disable`, `POST /distinct`), and it waits for the runner
//! as long as the control plane waits for a worker before it answers
//! `timeout`: fifteen seconds, sixty for `start` and `reset`.
//!
//! Seen on the server on 25 November 2026, beside a Python net: a stream
//! opens with a `projection` announcement for every net on the worker,
//! where the stand-in has one; the worker sends `heartbeat` events while a
//! long transition function runs (in four runs the first after the bound
//! came 19 to 35 seconds into a firing of 40), which the viewer keeps and
//! which do not end its busy words; a step that outlasts the bound is
//! answered `504 timeout` in the server's own words, which offer a retry by
//! `X-Idempotency-Key`; and a net the account does not hold is refused as
//! the stand-in now refuses one ([`api`]).
//!
//! Seen on the server the same day, beside two Rust nets (petritype-rs
//! 0.3.0): a net whose transition function runs inline answers nothing
//! until its firing lands, so every read waits and is answered
//! `504 timeout` after fifteen seconds, as the stand-in's hook answers; a
//! request that would make the seventeenth waiting is answered
//! `503 net_busy` at once; a `step` sent while a step of any client's is
//! still in progress is answered `409` with a `detail` alone,
//! `A step is already in progress for this net`, which the stand-in
//! answers too since 26 November 2026 (see [`api`]); a `start` is answered
//! only when the first firing lands, and a `stop` is answered
//! `504 timeout` when the landing is more than fifteen seconds away, in
//! words of its own, and takes at the landing; the landing after such a
//! stop says `running: true`, and only the next `heartbeat` says the net
//! stopped; and a reset keeps the marking version, the generation moving,
//! as the stand-in's runner does.
//!
//! **A busy net, for tests.** The hook `POST /busy?answer=net_busy&count=N`
//! (or `answer=timeout`), on the API origin and from the loopback address
//! only, makes the next `N` relayed routes answer as the control plane
//! answers while the net runs a transition function: `503 net_busy`, not
//! sent, or `504 timeout`, sent to the runner a second after its answer
//! (see [`api`]). [`StandIn::set_busy`] does the same in process. A step
//! while a step of the net is in progress, a step the hook answered
//! `timeout` among them until the runner has answered it, is refused `409`
//! with no `reason`, as the control plane refuses it, before any hook.
//!
//! **A stream the worker has not yet answered, for tests.** The hook `POST
//! /hold-streams?on=1`, on the API origin and from the loopback address
//! only, holds every event stream opened from then on after its headers
//! and its announcement, before the worker's marker, until `on=0`; what
//! the net does meanwhile never reaches a stream that skips the replay, as
//! on the server (see [`api`]). And `POST /slow-states?ms=N&count=K`
//! answers the next `K` whole state reads of a viewer `N` ms after the
//! runner answered them, so that what the net does meanwhile reaches the
//! viewer's stream ahead of the answer.
//!
//! **The page alone, for a server outside it.** [`PageAlone`] serves the
//! page's origin only, its policy naming an outside API origin, a
//! petritype-server's, where the stand-in's own API origin stands
//! otherwise; no API origin and no runner of the stand-in's start, so the
//! page offers no sign-in of the stand-in's.
//!
//! It is a stand-in for one machine and one person: its random text (the
//! nonce, the session, the token) is not drawn from a cryptographic
//! generator, and it reads requests without limits on their size.

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use petritype_runner::NetEntry;

#[path = "api.rs"]
pub mod api;
#[path = "http.rs"]
pub mod http;
#[path = "inverse.rs"]
pub mod inverse;
#[path = "page.rs"]
pub mod page;
#[path = "runner.rs"]
pub mod runner;

/// The request reader and the envelope's shapes, shared with the fake
/// control plane of the viewer's HTTP tests.
#[path = "../../../tests/control_plane/wire.rs"]
#[allow(dead_code)]
pub mod wire;

/// The Rust runner's example nets, `post-office` and `traffic-light` among
/// them, included by path as the viewer's tests include them. It belongs to
/// petritype-rs, so `cargo fmt` here leaves it alone.
#[path = "../../../../petritype-rs/petritype-runner/examples/parcel_runner/nets.rs"]
#[allow(dead_code, unreachable_pub, unused_imports, clippy::all)]
#[rustfmt::skip]
mod nets;

use api::{Api, BusyAnswer, Counts};
use inverse::Routed;
use page::Site;
use runner::Runner;

/// The worker the net is on, as its row names it.
pub const WORKER_ID: &str = "7a6b5c4d-3e2f-4a1b-9c8d-7e6f5a4b3c2d";
/// The net's id when none is given.
pub const NET_ID: &str = "0d1e2f3a-4b5c-4d6e-8f70-819203a4b5c6";

/// Which net the runner holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// `post-office`, the conformance net of encapsulated nets: a letter is
    /// delivered and a forgery refused, and then it is dry until a reset.
    PostOffice,
    /// `traffic-light`, whose light changes for ever: a net that never runs
    /// dry, for long measurements.
    TrafficLight,
    /// `bakery`, the conformance net of timed transitions, on a simulated
    /// clock that stands still from 06:00: a net whose clock only an
    /// `advance` moves, which a relay has no route for.
    Bakery,
}

impl Held {
    /// The net's name in the runner.
    pub fn name(self) -> &'static str {
        match self {
            Held::PostOffice => "post-office",
            Held::TrafficLight => "traffic-light",
            Held::Bakery => "bakery",
        }
    }

    /// The clock the net is loaded on (protocol §6.2): `bakery`'s simulated
    /// clock, standing still at 06:00 UTC on 2026-12-12, as its transcripts
    /// load it; the real clock for the others.
    pub fn clock(self) -> Option<serde_json::Value> {
        match self {
            Held::Bakery => Some(serde_json::json!({
                "kind": "simulated",
                "start": "2026-12-12T06:00:00.000Z"
            })),
            Held::PostOffice | Held::TrafficLight => None,
        }
    }

    /// The net by its name in the runner.
    pub fn named(name: &str) -> Option<Held> {
        match name {
            "post-office" => Some(Held::PostOffice),
            "traffic-light" => Some(Held::TrafficLight),
            "bakery" => Some(Held::Bakery),
            _ => None,
        }
    }

    fn entries(self) -> Vec<NetEntry> {
        match self {
            Held::PostOffice => nets::post_office_registry(),
            Held::TrafficLight => nets::traffic_light_registry(),
            Held::Bakery => nets::bakery_registry(),
        }
    }
}

/// How the stand-in starts.
#[derive(Debug, Clone)]
pub struct Config {
    /// The page's port; 0 takes a free one.
    pub page_port: u16,
    /// The API's port; 0 takes a free one.
    pub api_port: u16,
    /// The page's files.
    pub page_dir: PathBuf,
    /// The bundle `wasm-bindgen` made, served under `/bundle/`.
    pub bundle_dir: PathBuf,
    pub net: Held,
    /// The net's id on the stand-in.
    pub net_id: String,
    /// The bearer token the desktop may sign in with; one is made when
    /// `None`.
    pub token: Option<String>,
    /// The API origin's host as the page's policy names it, `localhost` or
    /// `127.0.0.1`.
    pub api_host: String,
    /// The session cookie is `SameSite=None; Secure` rather than
    /// `SameSite=Lax`.
    pub cross_site_cookie: bool,
    /// The least time a transition function takes, so that a running net
    /// fires at a pace a viewer can follow.
    pub pace: Duration,
    /// How often an idle event stream writes a keepalive comment.
    pub keepalive: Duration,
    /// How many event streams may be open at once.
    pub stream_limit: usize,
    /// Whether every request is logged, beside the streams' opening and
    /// closing, which always are.
    pub log: bool,
    /// The API origin of a server outside the stand-in, as
    /// [`outside_origin`] reads it: set, only the page's origin is served
    /// ([`PageAlone`]), its policy naming this origin, and the fields of
    /// the stand-in's own API and runner are not used.
    pub outside_api: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            page_port: 8770,
            api_port: 8771,
            page_dir: PathBuf::from("web/test-page"),
            bundle_dir: PathBuf::from("target/browser-bundle"),
            net: Held::PostOffice,
            net_id: NET_ID.to_string(),
            token: None,
            api_host: "localhost".into(),
            cross_site_cookie: false,
            pace: Duration::from_millis(200),
            keepalive: Duration::from_secs(3),
            stream_limit: 24,
            log: true,
            outside_api: None,
        }
    }
}

/// An outside API origin as the command line gives it, `http://` or
/// `https://` and a host with an optional port, a trailing slash dropped;
/// `None` for anything else, a path, a query or user information included.
pub fn outside_origin(text: &str) -> Option<String> {
    let origin = text.strip_suffix('/').unwrap_or(text);
    let rest = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))?;
    // A host is a name or an IPv4 address, or an IPv6 one in brackets.
    let (host_ok, after) = match rest.strip_prefix('[') {
        Some(inside) => {
            let (address, after) = inside.split_once(']')?;
            let ok =
                !address.is_empty() && address.chars().all(|c| c.is_ascii_hexdigit() || c == ':');
            (ok, after)
        }
        None => {
            let end = rest.find(':').unwrap_or(rest.len());
            let host = &rest[..end];
            let ok = !host.is_empty()
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
            (ok, &rest[end..])
        }
    };
    let port_ok = match after.strip_prefix(':') {
        None => after.is_empty(),
        Some(port) => {
            !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port > 0)
        }
    };
    (host_ok && port_ok).then(|| origin.to_string())
}

/// The page's origin alone, for a server outside the stand-in: the page and
/// the bundle under a policy that names the outside API origin, on the
/// loopback address, listening until the process exits.
pub struct PageAlone {
    site: Arc<Site>,
    page_port: u16,
    net_id: String,
    v6: bool,
}

impl PageAlone {
    /// Listens on the page's port, on `127.0.0.1` and, if it can, `::1`,
    /// for the page `config` names, its policy naming the API origin `api`.
    pub fn start(config: &Config, api: &str) -> Result<PageAlone, String> {
        let page4 = TcpListener::bind(("127.0.0.1", config.page_port))
            .map_err(|error| format!("127.0.0.1 port {}: {error}", config.page_port))?;
        let page_port = page4
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let page6 = TcpListener::bind(("::1", page_port)).ok();
        let v6 = page6.is_some();
        let site = Arc::new(Site {
            page: config.page_dir.clone(),
            bundle: config.bundle_dir.clone(),
            api: api.to_string(),
            log: config.log,
        });
        let serve_page: Arc<dyn Fn(TcpStream) + Send + Sync> = {
            let site = Arc::clone(&site);
            Arc::new(move |connection| page::serve(&site, &connection))
        };
        for listener in [Some(page4), page6].into_iter().flatten() {
            accept(listener, Arc::clone(&serve_page));
        }
        Ok(PageAlone {
            site,
            page_port,
            net_id: config.net_id.clone(),
            v6,
        })
    }

    /// The page's origin, `http://localhost:<port>`.
    pub fn page_origin(&self) -> String {
        format!("http://localhost:{}", self.page_port)
    }

    /// The outside API origin the page's policy names.
    pub fn api_origin(&self) -> &str {
        &self.site.api
    }

    /// The page's port.
    pub fn port(&self) -> u16 {
        self.page_port
    }

    /// The address to open: the page, told the outside API origin, the net,
    /// and that the API is not the stand-in's (`outside=1`), so that it
    /// offers no sign-in and no count of the stand-in's event streams.
    pub fn page_url(&self) -> String {
        format!(
            "{}/?api={}&net={}&outside=1",
            self.page_origin(),
            self.site.api,
            self.net_id
        )
    }

    /// Whether the IPv6 loopback address is listened on too.
    pub fn on_v6(&self) -> bool {
        self.v6
    }
}

/// The stand-in, listening until the process exits.
pub struct StandIn {
    api: Arc<Api>,
    site: Arc<Site>,
    page_port: u16,
    api_port: u16,
}

/// The origins `port` is reached at: by `localhost`, by `127.0.0.1` and,
/// when listened on, by `[::1]`.
fn origins(port: u16, v6: bool) -> Vec<String> {
    let mut origins = vec![
        format!("http://localhost:{port}"),
        format!("http://127.0.0.1:{port}"),
    ];
    if v6 {
        origins.push(format!("http://[::1]:{port}"));
    }
    origins
}

/// Serves every connection `listener` takes with `serve`, each on a thread
/// of its own.
fn accept(listener: TcpListener, serve: Arc<dyn Fn(TcpStream) + Send + Sync>) {
    thread::spawn(move || {
        for connection in listener.incoming() {
            let Ok(connection) = connection else {
                continue;
            };
            let serve = Arc::clone(&serve);
            thread::spawn(move || serve(connection));
        }
    });
}

impl StandIn {
    /// Loads the net into the runner and listens on both origins, on
    /// `127.0.0.1` and, if it can, `::1`.
    pub fn start(config: Config) -> Result<StandIn, String> {
        let bind = |host: &str, port: u16| {
            TcpListener::bind((host, port)).map_err(|error| format!("{host} port {port}: {error}"))
        };
        let page4 = bind("127.0.0.1", config.page_port)?;
        let api4 = bind("127.0.0.1", config.api_port)?;
        let port = |listener: &TcpListener| listener.local_addr().map(|address| address.port());
        let page_port = port(&page4).map_err(|error| error.to_string())?;
        let api_port = port(&api4).map_err(|error| error.to_string())?;
        // The loopback address of IPv6 too, where a browser may try
        // `localhost` first; not every machine has it.
        let page6 = TcpListener::bind(("::1", page_port)).ok();
        let api6 = TcpListener::bind(("::1", api_port)).ok();
        let runner = Runner::start(
            config.net.entries(),
            config.net.name(),
            config.net.clock(),
            &config.net_id,
            config.pace,
        )?;
        let token = config
            .token
            .clone()
            .unwrap_or_else(|| format!("test_page_{}", http::hex(&http::random_bytes(16))));
        let pages = origins(page_port, page6.is_some());
        let api = Arc::new(Api {
            net_id: config.net_id.clone(),
            net_name: config.net.name().into(),
            worker_id: WORKER_ID.into(),
            token,
            own: origins(api_port, api6.is_some()),
            home: pages[0].clone(),
            pages,
            cross_site_cookie: config.cross_site_cookie,
            keepalive: config.keepalive,
            stream_limit: config.stream_limit,
            log: config.log,
            runner,
            sessions: Mutex::default(),
            streams: Mutex::default(),
            routed: Mutex::default(),
            busy: Mutex::default(),
            stepping: AtomicBool::new(false),
            held_streams: Mutex::default(),
            streams_let_go: Condvar::new(),
            slow_states: Mutex::default(),
        });
        let site = Arc::new(Site {
            page: config.page_dir.clone(),
            bundle: config.bundle_dir.clone(),
            api: format!("http://{}:{api_port}", config.api_host),
            log: config.log,
        });
        let serve_page: Arc<dyn Fn(TcpStream) + Send + Sync> = {
            let site = Arc::clone(&site);
            Arc::new(move |connection| page::serve(&site, &connection))
        };
        let serve_api: Arc<dyn Fn(TcpStream) + Send + Sync> = {
            let api = Arc::clone(&api);
            Arc::new(move |connection| api::serve(&api, connection))
        };
        for listener in [Some(page4), page6].into_iter().flatten() {
            accept(listener, Arc::clone(&serve_page));
        }
        for listener in [Some(api4), api6].into_iter().flatten() {
            accept(listener, Arc::clone(&serve_api));
        }
        Ok(StandIn {
            api,
            site,
            page_port,
            api_port,
        })
    }

    /// The page's origin, `http://localhost:<port>`.
    pub fn page_origin(&self) -> String {
        format!("http://localhost:{}", self.page_port)
    }

    /// The API origin as the page's policy names it.
    pub fn api_origin(&self) -> String {
        self.site.api.clone()
    }

    /// The page's port and the API's.
    pub fn ports(&self) -> (u16, u16) {
        (self.page_port, self.api_port)
    }

    /// The address to open: the page, told the API origin and the net.
    pub fn page_url(&self) -> String {
        format!(
            "{}/?api={}&net={}",
            self.page_origin(),
            self.api_origin(),
            self.api.net_id
        )
    }

    /// Whether the IPv6 loopback address is listened on too.
    pub fn on_v6(&self) -> bool {
        self.api.own.len() > 2
    }

    /// The bearer token.
    pub fn token(&self) -> &str {
        &self.api.token
    }

    /// The net's id.
    pub fn net_id(&self) -> &str {
        &self.api.net_id
    }

    /// The event streams now.
    #[allow(dead_code, reason = "read by tests/test_server.rs")]
    pub fn counts(&self) -> Counts {
        *self
            .api
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The next `count` relayed routes answer as a busy net answers them,
    /// as the hook `POST /busy` sets it; a count of 0 ends it.
    #[allow(dead_code, reason = "used by tests/test_server.rs")]
    pub fn set_busy(&self, answer: BusyAnswer, count: usize) {
        self.api.set_busy(answer, count);
    }

    /// How many relayed routes are still to answer busy.
    #[allow(dead_code, reason = "read by tests/test_server.rs")]
    pub fn busy_left(&self) -> usize {
        self.api
            .busy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .left
    }

    /// Every request a route became, oldest first.
    #[allow(dead_code, reason = "read by tests/test_server.rs")]
    pub fn routed(&self) -> Vec<Routed> {
        self.api
            .routed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}
