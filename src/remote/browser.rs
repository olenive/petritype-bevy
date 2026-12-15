//! A net already loaded on a petritype-server worker, reached from a page
//! in a browser (protocol §9, DESIGN §3.4): [`BrowserTransport`].
//!
//! This is the second carrier of `relay`'s rules, beside `http`'s, on the
//! browser's own `fetch` and timers. `relay` decides, as it does for the
//! desktop: what a request line becomes, what an answer or an event means,
//! the hold rule, the filter gate, the wait of a state read for the
//! stream's marker, and the stream's cursor. Here they are
//! carried out on the page's one thread: each request and each connection
//! of the event stream is a `fetch` started with `spawn_local`, a wait is a
//! browser timer, and the time the hold rule reads is `performance.now()`.
//!
//! A [`Transport`] must be `Send` and `Sync`, and JavaScript's handles are
//! neither. So the transport holds only plain data: its relay state behind
//! a lock, and a key. The handles that ending it must reach, the abort
//! controller of every fetch in the air, every timer set and the page's
//! `visibilitychange` listener, live in a registry of the page's thread
//! under that key, and dropping the transport takes them out and ends them.
//! Every wait the transport starts is one of those, so each ends the moment
//! the transport is dropped, and the work waiting on it ends with it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;
use std::time::Duration;

use bevy::log::debug;
use js_sys::{Function, Promise, Reflect, Uint8Array};
use serde_json::Value;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AbortController, Document, Headers, ReadableStreamDefaultReader, ReadableStreamReadResult,
    RequestCredentials, RequestInit, RequestMode, Response,
};

use super::relay::{
    EventChunks, Flow, Hold, Inbox, Incoming, Queue, READ_TIMEOUT, Relay, Request, SignIn, Stream,
    Turn,
};
use super::transport::{Transport, TransportError, Wake};

/// Why a wait ended that the transport's drop ended, though nothing reads
/// it then.
const GONE: &str = "the transport has been dropped";

/// A net already loaded on a petritype-server worker, reached from a page
/// in a browser and signed in by the page's session cookie (protocol §9).
///
/// It speaks to the server as [`HttpTransport`](crate::HttpTransport) does,
/// on the desktop, with `http`: the same routes and bodies, the same
/// response lines, the same stream rules, hold rule and filter gate, all
/// decided in one place. It differs in how it carries them and signs in:
///
/// - **Requests** are the browser's `fetch` to the API origin given at
///   construction, with `mode: cors` and `credentials: include`, so that the
///   browser sends the session cookie it holds for that origin. There is no
///   `Authorization` header, and no response header is read;
///   `Content-Type: application/json` goes with a body. Each request keeps
///   the desktop's timeout, with an abort controller and a timer. The 16 MiB
///   limit the desktop puts on an answer's body is not enforced.
/// - **The event stream** is a `fetch` too, with `Accept:
///   text/event-stream`, its body read as it arrives. It is not an
///   `EventSource`, which hides the status of a refusal, so that a lapsed
///   session does not look like a dropped stream. It resumes by the `after`
///   query parameter, as the desktop one does, and sends no `Last-Event-ID`.
/// - **A lapsed session.** A 401 on any request or on the stream ends the
///   transport with the reason `the session has ended`, whichever refusal
///   comes back first, and the refused request gets no response line. The
///   stream's other refusals end it with their own status, as on the
///   desktop: 404 (not this user's worker), 400 (a worker not ready) and
///   429 (the account already holds its limit of event streams). An ended
///   transport closes its stream at once and opens no other.
/// - **The filter gate** keeps a request sent after a `set_filter` in a
///   queue until the filter has been answered, where the desktop makes its
///   thread wait.
/// - **No state ahead of the stream**, as on the desktop: a `get_state`
///   sent before the stream's first marker waits for it, kept in the
///   inbox, and goes then.
/// - **A hidden page holds no stream.** When the page is hidden the stream
///   is ended on purpose and not reopened. When it is shown again the stream
///   opens from now, skipping the replay as a first connection does, and
///   that is a gap, said when the worker's marker comes, so
///   [`RemoteNet`](crate::RemoteNet) fetches the state again after it.
///   Without this the events of the hours a tab was hidden would land
///   in one burst on return, and the account's stream would be held while
///   nobody looks. A page hidden when the transport starts opens no stream
///   until it is shown, its first state read waiting meanwhile, and its
///   first connection is a gap too.
///   [`streaming_while_hidden`](BrowserTransport::streaming_while_hidden)
///   switches the rule off, to measure the burst it avoids.
/// - **Dropping it ends everything at once**: the stream and every request
///   in the air are aborted, every timer is cleared, and the page's
///   listener is removed. Nothing it started goes on or keeps memory, and
///   the server sees the stream close at once, where the desktop's waits
///   for its next line.
///
/// It mints its client id with `crypto.randomUUID()`, which a browser offers
/// only to a page served over HTTPS or from the loopback address; without
/// it the transport ends at once and says why. There is no `describe` or
/// `load`, so [`skips_handshake`](Transport::skips_handshake) is true; inner
/// nets and the projection work as over the desktop's HTTP.
/// [`RemoteNet::connect_browser`](crate::RemoteNet::connect_browser) makes
/// one and connects to it.
///
/// It lives on the page's thread, where its methods start the work they
/// need and return at once.
pub struct BrowserTransport {
    shared: Arc<Shared>,
    /// The API origin, the net, the client id this connection minted, and
    /// the session it signs in by.
    relay: Relay,
    /// The key of this transport's handles in the page's registry.
    key: u64,
    /// Whether the stream and the page's listener have been started.
    started: bool,
    /// Whether a hidden page holds no stream: true unless
    /// [`streaming_while_hidden`](BrowserTransport::streaming_while_hidden)
    /// said otherwise.
    closes_when_hidden: bool,
    /// The answers held back, and what `receive` keeps between calls.
    hold: Hold,
}

impl fmt::Debug for BrowserTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserTransport")
            .field("server", &self.relay.server())
            .field("net_id", &self.relay.net_id())
            .field("client", &self.relay.client())
            .field("started", &self.started)
            .field("held", &self.hold.held())
            .finish_non_exhaustive()
    }
}

/// What the transport and the work it started share.
#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    /// Set when the transport is dropped: every piece of work it started
    /// ends at its next step and adds nothing.
    stopped: AtomicBool,
}

/// The relay state, behind one lock, taken for a moment and never across a
/// wait.
#[derive(Debug)]
struct State {
    inbox: Inbox,
    /// The filter gate, and the requests waiting at it.
    queue: Queue<Request>,
    stream: Stream,
    /// The net's worker, once its row has been read.
    worker: Option<String>,
    /// Whether the page is hidden, as last heard.
    hidden: bool,
    /// Which run of the stream is the current one: hiding or showing the
    /// page moves it on, and a run that is no longer current ends.
    following: u64,
}

/// The shared state, whatever a panicking holder left it as.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    /// Whether the run of the stream `following` is still the current one:
    /// not once the transport has been dropped or has ended.
    fn following(&self, following: u64) -> bool {
        if self.stopped() {
            return false;
        }
        let state = self.state();
        state.following == following && state.inbox.dead().is_none()
    }
}

impl BrowserTransport {
    /// A transport to the net `net_id` on the server whose API is at
    /// `api_origin` (for example `https://api.petritype.example`; a trailing
    /// slash is ignored), signed in by the session cookie the browser holds
    /// for that origin. It mints its client id, under which the server will
    /// keep its filters.
    ///
    /// Nothing is sent until the first `send` or `receive`.
    pub fn connect(api_origin: &str, net_id: &str) -> BrowserTransport {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let key = MADE.fetch_add(1, Ordering::Relaxed);
        PAGE.with(|page| page.borrow_mut().insert(key, Handles::default()));
        let mut inbox = Inbox::default();
        let client = mint_client().unwrap_or_else(|reason| {
            inbox.die(reason);
            String::new()
        });
        let relay = Relay::new(api_origin, net_id, client).signed_in_by(SignIn::Session);
        let state = State {
            inbox,
            queue: Queue::default(),
            stream: relay.stream(),
            worker: None,
            hidden: false,
            following: 0,
        };
        BrowserTransport {
            shared: Arc::new(Shared {
                state: Mutex::new(state),
                stopped: AtomicBool::new(false),
            }),
            relay,
            key,
            started: false,
            closes_when_hidden: true,
            hold: Hold::default(),
        }
    }

    /// The same transport with the hidden-page rule switched off, for one
    /// comparison only: the stream stays open while the page is hidden, as
    /// the desktop's does, and what it brings meanwhile waits for the
    /// viewer's next frame, which a browser does not draw for a hidden
    /// page. Nothing listens for the page being hidden or shown. Call it
    /// before the first `send` or `receive`.
    pub fn streaming_while_hidden(mut self) -> BrowserTransport {
        self.closes_when_hidden = false;
        self
    }

    /// Listens for the page being hidden or shown, and opens the stream
    /// unless the page is hidden, once.
    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        if self.shared.state().inbox.dead().is_some() {
            return;
        }
        let Some(document) = web_sys::window().and_then(|window| window.document()) else {
            self.shared
                .state()
                .inbox
                .die("the browser transport needs a page with a document".into());
            return;
        };
        if self.closes_when_hidden {
            listen(&self.shared, &self.relay, self.key, document.clone());
        }
        let hidden = self.closes_when_hidden && document.hidden();
        let following = {
            let mut state = self.shared.state();
            state.hidden = hidden;
            if hidden {
                // A state read before the page is shown may be old by then.
                state.stream.paused();
            }
            state.following
        };
        if !hidden {
            spawn_local(follow(
                Arc::clone(&self.shared),
                self.relay.clone(),
                self.key,
                following,
            ));
        }
    }
}

impl Transport for BrowserTransport {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        self.start();
        if let Some(reason) = self.shared.state().inbox.dead() {
            return Err(TransportError(reason));
        }
        let request = match self.relay.request(line) {
            Ok(request) => request,
            Err(answer) => {
                self.shared.state().inbox.push(Incoming::Line(answer));
                return Ok(());
            }
        };
        // It takes its turn at the gate now, and goes now if every filter
        // sent before it has been answered; otherwise it waits in the queue.
        let sets_filter = request.call.sets_filter;
        let going = self.shared.state().queue.send(sets_filter, request);
        if let Some((turn, request)) = going {
            go(&self.shared, self.key, turn, request);
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        self.start();
        let now = page_time();
        self.hold.receive(&mut self.shared.state().inbox, now)
    }

    fn stderr(&mut self) -> Vec<String> {
        self.shared.state().inbox.stderr()
    }

    fn skips_handshake(&self) -> bool {
        true
    }

    fn set_wake(&mut self, wake: Wake) {
        self.shared.state().inbox.set_wake(wake);
    }

    // `addresses_inner_nets` and `sets_filters` keep their defaults, true,
    // as the desktop's HTTP transport's do (DESIGN §3.5, §3.6).

    /// As over the desktop's HTTP: the answers and the stream travel apart.
    fn keeps_order(&self) -> bool {
        false
    }

    /// petritype-server has no route for `advance` or `set_clock_rate`.
    fn moves_clock(&self) -> bool {
        false
    }
}

impl Drop for BrowserTransport {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Relaxed);
        forget(self.key);
    }
}

// ----- the page's handles -------------------------------------------------

/// One thing the transport waits on in the page.
enum Pending {
    /// A fetch, ended by aborting it: its promise, and any read of its
    /// body, fail.
    Fetch(AbortController),
    /// A timer, ended by clearing it and failing the promise that waits on
    /// it, so that nothing waits for ever.
    Timer { id: i32, fail: Function },
}

impl Pending {
    fn end(self) {
        match self {
            Pending::Fetch(controller) => controller.abort(),
            Pending::Timer { id, fail } => {
                if let Some(window) = web_sys::window() {
                    window.clear_timeout_with_handle(id);
                }
                // Failing a promise that has settled does nothing.
                let _ = fail.call0(&JsValue::NULL);
            }
        }
    }
}

/// Whose a wait is: hiding the page ends the stream's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Stream,
    Request,
}

/// One transport's handles in the page.
#[derive(Default)]
struct Handles {
    /// Every wait in the air, by a number of its own.
    pending: HashMap<u64, (Part, Pending)>,
    /// The number of the next wait.
    next: u64,
    /// The `visibilitychange` listener, and the document it listens on.
    listener: Option<(Document, Closure<dyn FnMut()>)>,
}

thread_local! {
    /// The handles of every transport alive on the page, by key: an entry
    /// is made with the transport and taken out, everything in it ended,
    /// when it is dropped.
    static PAGE: RefCell<HashMap<u64, Handles>> = RefCell::new(HashMap::new());
}

/// A wait in the air, which ends it when dropped, done or not: aborting a
/// fetch that has finished, or clearing a timer that has run, does nothing.
struct Held {
    key: u64,
    number: u64,
}

impl Drop for Held {
    fn drop(&mut self) {
        let pending = PAGE.with(|page| {
            page.borrow_mut()
                .get_mut(&self.key)
                .and_then(|handles| handles.pending.remove(&self.number))
        });
        if let Some((_, pending)) = pending {
            pending.end();
        }
    }
}

/// Keeps `pending` among the handles of the transport `key`, as `part` of
/// its work. A transport already dropped keeps nothing: the wait is ended
/// at once, and there is `None`.
fn hold(key: u64, part: Part, pending: Pending) -> Option<Held> {
    let kept = PAGE.with(|page| match page.borrow_mut().get_mut(&key) {
        Some(handles) => {
            let number = handles.next;
            handles.next += 1;
            handles.pending.insert(number, (part, pending));
            Ok(number)
        }
        None => Err(pending),
    });
    match kept {
        Ok(number) => Some(Held { key, number }),
        Err(pending) => {
            pending.end();
            None
        }
    }
}

/// Ends the stream's waits of the transport `key`: its fetch, or its wait
/// before the next connection.
fn end_stream(key: u64) {
    let ended: Vec<Pending> = PAGE.with(|page| {
        let mut page = page.borrow_mut();
        let Some(handles) = page.get_mut(&key) else {
            return Vec::new();
        };
        handles
            .pending
            .extract_if(|_, (part, _)| *part == Part::Stream)
            .map(|(_, (_, pending))| pending)
            .collect()
    });
    for pending in ended {
        pending.end();
    }
}

/// Takes the transport `key`'s handles out of the registry and ends them:
/// every wait in the air, and the page's listener.
fn forget(key: u64) {
    let Some(handles) = PAGE.with(|page| page.borrow_mut().remove(&key)) else {
        return;
    };
    for (_, pending) in handles.pending.into_values() {
        pending.end();
    }
    if let Some((document, listener)) = handles.listener {
        let _ = document.remove_event_listener_with_callback(
            "visibilitychange",
            listener.as_ref().unchecked_ref(),
        );
    }
}

// ----- the page ---------------------------------------------------------------

/// Listens on `document` for the page being hidden or shown, for the
/// transport `key`.
fn listen(shared: &Arc<Shared>, relay: &Relay, key: u64, document: Document) {
    let listener = {
        let (shared, relay, document) = (Arc::clone(shared), relay.clone(), document.clone());
        Closure::<dyn FnMut()>::new(move || seen(&shared, &relay, key, document.hidden()))
    };
    let added = document
        .add_event_listener_with_callback("visibilitychange", listener.as_ref().unchecked_ref());
    if let Err(error) = added {
        debug!(
            "could not listen for the page being hidden: {}",
            describe(error)
        );
        return;
    }
    let unkept = PAGE.with(|page| match page.borrow_mut().get_mut(&key) {
        Some(handles) => {
            handles.listener = Some((document, listener));
            None
        }
        None => Some((document, listener)),
    });
    if let Some((document, listener)) = unkept {
        let _ = document.remove_event_listener_with_callback(
            "visibilitychange",
            listener.as_ref().unchecked_ref(),
        );
    }
}

/// The page was hidden or shown. A hidden page holds no stream: the
/// current run ends, and the next connection opens from now and is a gap.
/// A page shown again starts a run.
fn seen(shared: &Arc<Shared>, relay: &Relay, key: u64, hidden: bool) {
    let following = {
        let mut state = shared.state();
        if shared.stopped() || state.hidden == hidden || state.inbox.dead().is_some() {
            return;
        }
        state.hidden = hidden;
        state.following += 1;
        if hidden {
            state.stream.paused();
        }
        state.following
    };
    if hidden {
        debug!("the page is hidden: the event stream is closed until it is shown");
        end_stream(key);
    } else {
        debug!("the page is shown: the event stream opens from now");
        spawn_local(follow(Arc::clone(shared), relay.clone(), key, following));
    }
}

/// The page's time, `performance.now()`, since the page was opened: the
/// time the hold rule reads.
fn page_time() -> Duration {
    let millis = web_sys::window()
        .and_then(|window| window.performance())
        .map_or(0.0, |performance| performance.now());
    Duration::try_from_secs_f64(millis / 1000.0).unwrap_or_default()
}

/// A fresh client id, `crypto.randomUUID()`, or why there is none.
fn mint_client() -> Result<String, String> {
    let window = web_sys::window().ok_or("the browser transport needs a page's window")?;
    let crypto = window.crypto().map_err(describe)?;
    // A browser offers it only in a secure context, and calling it where
    // it is missing would throw.
    let offered = Reflect::get(&crypto, &JsValue::from_str("randomUUID"))
        .is_ok_and(|uuid| uuid.is_function());
    if !offered {
        return Err(
            "the browser offers no crypto.randomUUID(): serve the page over HTTPS or from localhost"
                .into(),
        );
    }
    Ok(crypto.random_uuid())
}

/// A JavaScript error as text: an `Error`'s message, a string as it is, and
/// anything else as the console would show it.
fn describe(error: JsValue) -> String {
    match error.dyn_ref::<js_sys::Error>() {
        Some(error) => String::from(error.message()),
        None => error.as_string().unwrap_or_else(|| format!("{error:?}")),
    }
}

// ----- waits --------------------------------------------------------------------

/// Waits `delay` on a browser timer, held as `part` of the transport
/// `key`'s work: true once the time is up, false if the wait was ended
/// first, by the transport's drop or, for the stream's, a hidden page, or
/// no timer could be set.
async fn sleep(key: u64, part: Part, delay: Duration) -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    let millis = i32::try_from(delay.as_millis()).unwrap_or(i32::MAX);
    let mut timer = None;
    let up = Promise::new(&mut |resolve, fail| {
        if let Ok(id) =
            window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, millis)
        {
            timer = Some(Pending::Timer { id, fail });
        }
    });
    // A promise that is never awaited holds nothing of ours.
    let Some(timer) = timer else {
        return false;
    };
    let Some(_held) = hold(key, part, timer) else {
        return false;
    };
    JsFuture::from(up).await.is_ok()
}

/// `work`, or `None` if `limit` passes first, timed as `part` of the
/// transport `key`'s work. The work given up is dropped, which ends what it
/// waits on.
async fn within<T>(
    key: u64,
    part: Part,
    limit: Duration,
    work: impl Future<Output = T>,
) -> Option<T> {
    let mut work = pin!(work);
    let mut timer = pin!(sleep(key, part, limit));
    poll_fn(|context| {
        if let Poll::Ready(done) = work.as_mut().poll(context) {
            return Poll::Ready(Some(done));
        }
        // The time is up, or the wait was ended with the transport.
        timer.as_mut().poll(context).map(|_| None)
    })
    .await
}

/// Starts a fetch of `url`, with the session cookie, held as `part` of the
/// transport `key`'s work: its response once its status is in, with the
/// hold that aborts it when dropped, so the body is read before that.
async fn fetch(
    key: u64,
    part: Part,
    url: &str,
    post: bool,
    body: Option<&Value>,
    accept: Option<&str>,
) -> Result<(Response, Held), String> {
    let window = web_sys::window().ok_or("the browser transport needs a page's window")?;
    let controller = AbortController::new().map_err(describe)?;
    let headers = Headers::new().map_err(describe)?;
    let init = RequestInit::new();
    init.set_method(if post { "POST" } else { "GET" });
    init.set_mode(RequestMode::Cors);
    // The session cookie the browser holds for the API origin.
    init.set_credentials(RequestCredentials::Include);
    init.set_signal(Some(&controller.signal()));
    if let Some(accept) = accept {
        headers.set("Accept", accept).map_err(describe)?;
    }
    if let Some(body) = body {
        headers
            .set("Content-Type", "application/json")
            .map_err(describe)?;
        init.set_body(&JsValue::from_str(&body.to_string()));
    }
    init.set_headers(&headers);
    let held = hold(key, part, Pending::Fetch(controller)).ok_or(GONE)?;
    let response = JsFuture::from(window.fetch_with_str_and_init(url, &init))
        .await
        .map_err(describe)?;
    let response = response.dyn_into::<Response>().map_err(describe)?;
    Ok((response, held))
}

/// A response's body as text.
async fn text(response: &Response) -> Result<String, String> {
    let promise = response.text().map_err(describe)?;
    let text = JsFuture::from(promise).await.map_err(describe)?;
    Ok(text.as_string().unwrap_or_default())
}

// ----- requests -------------------------------------------------------------------

/// Starts `request`, whose turn at the gate is `turn`, for the transport
/// `key`, unless it reads a state before the stream has reached the worker:
/// then the inbox keeps it, and the stream sends it once it has.
fn go(shared: &Arc<Shared>, key: u64, turn: Turn, request: Request) {
    let kept = shared.state().inbox.ahead(request);
    if let Some(request) = kept {
        launch(shared, key, turn.ticket(), request);
    }
}

/// Performs `request` for the transport `key`, and queues its response
/// line, unless the transport has been dropped meanwhile; a `set_filter`
/// passes the gate with its `ticket` once it is done.
fn launch(shared: &Arc<Shared>, key: u64, ticket: Option<u64>, request: Request) {
    let shared = Arc::clone(shared);
    spawn_local(async move {
        let _passing = ticket.map(|ticket| Passing {
            shared: Arc::clone(&shared),
            key,
            ticket,
        });
        let answered = perform(key, &request).await;
        if shared.stopped() {
            return;
        }
        keep_answer(&shared, key, answered);
    });
}

/// Queues the answer to a request, or, for a lapsed session, ends the
/// transport in its own words. An ended transport holds no stream: the
/// server sees it close now, and nothing more piles up unread.
fn keep_answer(shared: &Shared, key: u64, answered: Result<Incoming, String>) {
    match answered {
        Ok(incoming) => shared.state().inbox.push(incoming),
        Err(reason) => {
            shared.state().inbox.die(reason);
            end_stream(key);
        }
    }
}

/// Passes the gate for one `set_filter` when dropped, once its answer is
/// queued or its fetch has ended any other way, and starts the requests
/// that may go now.
struct Passing {
    shared: Arc<Shared>,
    key: u64,
    ticket: u64,
}

impl Drop for Passing {
    fn drop(&mut self) {
        let going = self.shared.state().queue.pass(self.ticket);
        if self.shared.stopped() {
            return;
        }
        for (turn, request) in going {
            go(&self.shared, self.key, turn, request);
        }
    }
}

/// Performs one request for the transport `key` and reads its answer as a
/// response line, or the reason the transport ends if the server refused
/// the session.
async fn perform(key: u64, request: &Request) -> Result<Incoming, String> {
    let call = &request.call;
    let answer = async {
        let (response, _held) = fetch(
            key,
            Part::Request,
            &request.url,
            call.post,
            call.body.as_ref(),
            None,
        )
        .await?;
        let status = response.status();
        let body = text(&response).await?;
        Ok::<_, String>((status, body))
    };
    match within(key, Part::Request, call.timeout, answer).await {
        Some(Ok((status, body))) => request.answer(status, &body, page_time()),
        Some(Err(error)) => Ok(request.unreachable(&error)),
        None => {
            let waited = format!("no answer within {} seconds", call.timeout.as_secs());
            Ok(request.unreachable(&waited))
        }
    }
}

// ----- the event stream ---------------------------------------------------------

/// One run of the stream: finds the net's worker, once for the transport,
/// then reads its stream, reconnecting after each end, until the run is no
/// longer current (the transport dropped, the page hidden) or the server
/// refuses, which ends the transport.
async fn follow(shared: Arc<Shared>, relay: Relay, key: u64, following: u64) {
    let known = shared.state().worker.clone();
    let worker = match known {
        Some(worker) => worker,
        None => match look_up(&relay, key).await {
            Ok(worker) => {
                shared.state().worker = Some(worker.clone());
                worker
            }
            Err(reason) => {
                if shared.following(following) {
                    refused(&shared, key, reason).await;
                }
                return;
            }
        },
    };
    while shared.following(following) {
        if let Err(reason) = connect(&shared, &relay, key, &worker, following).await {
            if shared.following(following) {
                refused(&shared, key, reason).await;
            }
            return;
        }
        if !shared.following(following) {
            return;
        }
        // A connection that ended before the worker said anything to it:
        // the state reads kept for the stream go without it.
        let kept = {
            let mut state = shared.state();
            let State { stream, inbox, .. } = &mut *state;
            stream.unreached(inbox)
        };
        for request in kept {
            launch(&shared, key, None, request);
        }
        let wait = shared.state().stream.next_wait();
        if !sleep(key, Part::Stream, wait).await {
            return;
        }
    }
}

/// The server refused the net's row or its stream, or could not be reached
/// for the row: the transport ends for `reason`. The state reads kept for
/// the stream are made first, their answers queued before the end, so that
/// a read the server refuses too names the refusal in its own words, as it
/// did when it went at once.
async fn refused(shared: &Arc<Shared>, key: u64, reason: String) {
    let kept = {
        let mut state = shared.state();
        let State { stream, inbox, .. } = &mut *state;
        stream.unreached(inbox)
    };
    for request in kept {
        if shared.stopped() || shared.state().inbox.dead().is_some() {
            break;
        }
        let answered = perform(key, &request).await;
        if shared.stopped() {
            return;
        }
        keep_answer(shared, key, answered);
    }
    shared.state().inbox.die(reason);
}

/// The `worker_id` of the net's row, or why there is none.
async fn look_up(relay: &Relay, key: u64) -> Result<String, String> {
    let row = async {
        let (response, _held) = fetch(key, Part::Stream, &relay.net_row_url(), false, None, None)
            .await
            .map_err(|error| format!("could not reach {}: {error}", relay.server()))?;
        let status = response.status();
        let body = text(&response)
            .await
            .map_err(|error| format!("could not read net {}: {error}", relay.net_id()))?;
        relay.worker(status, &body)
    };
    within(key, Part::Stream, READ_TIMEOUT, row)
        .await
        .unwrap_or_else(|| {
            Err(format!(
                "could not reach {}: no answer within {} seconds",
                relay.server(),
                READ_TIMEOUT.as_secs()
            ))
        })
}

/// Opens the stream and reads it until it ends, the server says the worker
/// is unavailable, or the run is no longer current. `Err` is a refusal,
/// which ends the transport; anything else is reconnected.
async fn connect(
    shared: &Arc<Shared>,
    relay: &Relay,
    key: u64,
    worker: &str,
    following: u64,
) -> Result<(), String> {
    let after = shared.state().stream.opening();
    let url = relay.events_url(worker, after);
    let opened = fetch(
        key,
        Part::Stream,
        &url,
        false,
        None,
        Some("text/event-stream"),
    )
    .await;
    // Dropped on every return, which aborts the connection.
    let (response, _held) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            debug!("the event stream could not be opened: {error}");
            return Ok(());
        }
    };
    if !response.ok() {
        let body = text(&response).await.unwrap_or_default();
        return Err(relay.stream_refused(response.status(), &body));
    }
    if !shared.following(following) {
        return Ok(());
    }
    {
        let mut state = shared.state();
        let State { stream, inbox, .. } = &mut *state;
        stream.opened(inbox);
    }
    let Some(body) = response.body() else {
        return Ok(());
    };
    let reader: ReadableStreamDefaultReader = body.get_reader().unchecked_into();
    let mut chunks = EventChunks::default();
    loop {
        let Ok(read) = JsFuture::from(reader.read()).await else {
            return Ok(());
        };
        if !shared.following(following) {
            return Ok(());
        }
        let read: ReadableStreamReadResult = read.unchecked_into();
        if read.get_done() != Some(false) {
            return Ok(());
        }
        let Ok(bytes) = read.get_value().dyn_into::<Uint8Array>() else {
            continue;
        };
        let events = chunks.chunk(&bytes.to_vec());
        // The marker lets go the state reads kept for the stream.
        let (flow, released) = {
            let mut state = shared.state();
            let State { stream, inbox, .. } = &mut *state;
            let flow = events
                .iter()
                .map(|event| stream.dispatch(event, inbox))
                .find(|flow| *flow == Flow::Close)
                .unwrap_or(Flow::Go);
            (flow, inbox.released())
        };
        for request in released {
            launch(shared, key, None, request);
        }
        if flow == Flow::Close {
            return Ok(());
        }
    }
}
