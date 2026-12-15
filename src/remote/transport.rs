//! How lines reach a net process and come back: the [`Transport`] trait,
//! [`ChildTransport`], a net process on pipes, [`TcpTransport`], a net
//! inside a program that is already running, and [`ScriptedTransport`], the
//! one a test drives by hand. The fourth, `HttpTransport`, a net on a
//! petritype-server worker, is in `http.rs` behind the `http` feature, and
//! the fifth, `BrowserTransport`, the same net from a page in a browser, in
//! `browser.rs` behind the `browser` feature on `wasm32`.
//!
//! A browser spawns no process and opens no socket, so the pipe and TCP
//! transports are not compiled for `wasm32`.

use std::collections::VecDeque;
use std::fmt;
#[cfg(not(target_arch = "wasm32"))]
use std::io::{self, BufRead, BufReader, Read, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
#[cfg(not(target_arch = "wasm32"))]
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
#[cfg(not(target_arch = "wasm32"))]
use std::thread;
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

use serde_json::Value;

/// A line-by-line connection to a net process.
///
/// [`RemoteNet`](crate::RemoteNet) owns one and calls it once per frame from
/// a system, so nothing here may block: [`receive`](Transport::receive)
/// hands back whatever has arrived and returns at once. A child process on
/// pipes is one implementation ([`ChildTransport`]); a TCP connection to a
/// program that hosts its own net is another ([`TcpTransport`]);
/// [`ScriptedTransport`] is a third, for tests; `HttpTransport`, with the
/// `http` feature, is the fourth.
pub trait Transport: Send + Sync + 'static {
    /// Writes one request line. The line comes without a trailing newline;
    /// the transport adds it.
    ///
    /// # Errors
    ///
    /// When the far end is gone.
    fn send(&mut self, line: &str) -> Result<(), TransportError>;

    /// Every line that has arrived since the last call, oldest first,
    /// without blocking.
    ///
    /// # Errors
    ///
    /// When the far end is gone.
    fn receive(&mut self) -> Result<Vec<String>, TransportError>;

    /// The net process's stderr since the last call, line by line, for the
    /// log. None by default.
    fn stderr(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Whether the far end already holds a loaded net and does not speak
    /// `describe` or `load`, as a net on a petritype-server worker does.
    /// [`RemoteNet`](crate::RemoteNet) then skips the handshake: the
    /// connection starts at [`Syncing`](crate::Phase::Syncing) and its first
    /// request is `get_state`. False by default.
    fn skips_handshake(&self) -> bool {
        false
    }

    /// Whether a request can name an inner net with `nested_id` (protocol
    /// §12.1), which every inner view needs
    /// ([`RemoteNet::descend`](crate::RemoteNet::descend),
    /// [`RemoteNet::open_inner`](crate::RemoteNet::open_inner),
    /// [`RemoteNet::peek`](crate::RemoteNet::peek)): true for a net process
    /// on pipes, and for `HttpTransport`, since petritype-server relays
    /// inner nets' addresses. True by default; a transport that cannot says
    /// false, and every inner view is refused over it; a transport that
    /// wraps another says what the inner one says.
    fn addresses_inner_nets(&self) -> bool {
        true
    }

    /// Whether the far end takes `set_filter` (protocol §13.4), which a
    /// projection needs ([`RemoteNet::project`](crate::RemoteNet::project)):
    /// true for a net process on pipes, and for `HttpTransport`, since
    /// petritype-server keeps a filter per client. True by default; a
    /// transport that cannot says false, and the projection is refused over
    /// it; a transport that wraps another says what the inner one says.
    fn sets_filters(&self) -> bool {
        true
    }

    /// Whether the far end takes `advance` and `set_clock_rate` (protocol
    /// §6.3), which the controls of a simulated clock send
    /// ([`RemoteNet::moves_clock`](crate::RemoteNet::moves_clock)): true
    /// for a net process on pipes; false for `HttpTransport` and
    /// `BrowserTransport`, since petritype-server has no route for them.
    /// True by default; a transport that cannot says false, and the
    /// controls are not drawn; a transport that wraps another says what the
    /// inner one says.
    fn moves_clock(&self) -> bool {
        true
    }

    /// Whether the order the lines arrive in is the order the net process
    /// wrote them in, answers and notifications alike, as on a pipe or a
    /// socket to it: then every line's word on whether the net runs is
    /// believed as it comes. A relay's answers and its event stream travel
    /// apart, so an answer can come after a notification written later
    /// (`HttpTransport` and `BrowserTransport` say false), and an answer's
    /// or a state's `running` then counts only when it is at least as new
    /// as what the viewer holds (DESIGN §4.1). True by default; a transport
    /// that wraps another says what the inner one says.
    fn keeps_order(&self) -> bool {
        true
    }

    /// Hands the transport a function to call when a line arrives, so that
    /// an app that draws only on change
    /// ([`DrawOnChangePlugin`](crate::DrawOnChangePlugin)) draws the frame
    /// that reads it. The transport calls it at most once between two calls
    /// of [`receive`](Transport::receive), for the first line to arrive
    /// after the last call, and when the far end goes, from whatever thread
    /// noticed. Every transport here calls it; the default does nothing,
    /// and a transport that keeps it is read at the next frame drawn for any
    /// other reason.
    fn set_wake(&mut self, wake: Wake) {
        let _ = wake;
    }
}

/// A function that wakes the app's event loop from outside it, so that a
/// frame is drawn soon: what a [`Transport`] calls when a line arrives
/// while the app draws only on change
/// ([`DrawOnChangePlugin`](crate::DrawOnChangePlugin) makes one from the
/// windowing library's event loop). Cheap to clone, and safe to call from
/// any thread.
#[derive(Clone)]
pub struct Wake(Arc<dyn Fn() + Send + Sync>);

impl Wake {
    /// A wake that calls `wake`.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Wake {
        Wake(Arc::new(wake))
    }

    /// Wakes the event loop.
    pub fn wake(&self) {
        (self.0)();
    }
}

impl fmt::Debug for Wake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Wake")
    }
}

/// Where a transport keeps its [`Wake`], shared with the threads that fill
/// it: the first line after each read calls the wake, and the lines after
/// it, until the next read, do not.
#[derive(Debug, Default, Clone)]
pub(crate) struct WakeSlot(Arc<WakeSlotState>);

#[derive(Debug, Default)]
struct WakeSlotState {
    wake: Mutex<Option<Wake>>,
    /// Set once the wake has been called for the lines not yet read.
    rung: AtomicBool,
}

impl WakeSlot {
    /// Keeps `wake`, in place of any kept before.
    pub(crate) fn set(&self, wake: Wake) {
        *self.0.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(wake);
    }

    /// A line has arrived, or the far end has gone: wakes the event loop,
    /// unless it has been woken since the last read.
    pub(crate) fn arrived(&self) {
        if !self.0.rung.swap(true, Ordering::AcqRel) {
            let wake = self
                .0
                .wake
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(wake) = wake {
                wake.wake();
            }
        }
    }

    /// The lines are about to be read, so the next to arrive wakes the event
    /// loop again. Called before the read, so that a line arriving during it
    /// is not left waiting without a wake.
    pub(crate) fn reading(&self) {
        self.0.rung.store(false, Ordering::Release);
    }
}

/// Why a [`Transport`] could not send or receive: the far end is gone, in
/// the transport's own words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError(
    /// What happened, for a human.
    pub String,
);

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TransportError {}

/// How long dropping a [`ChildTransport`] waits for the net process to exit
/// on its own before killing it.
#[cfg(not(target_arch = "wasm32"))]
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// How often that wait looks.
#[cfg(not(target_arch = "wasm32"))]
const EXIT_POLL: Duration = Duration::from_millis(10);

/// A net process on pipes: requests go to its stdin, its stdout is read
/// line by line as the protocol's lines, and its stderr is kept for the
/// log (protocol §3).
///
/// [`spawn`](ChildTransport::spawn) starts the process and one thread per
/// output pipe, each reading lines as they come (with no cap on a line's
/// length) into a channel, so [`receive`](Transport::receive) and
/// [`stderr`](Transport::stderr) only drain what has arrived and never
/// block. Once stdout has ended and every line written before the end has
/// been handed over, `receive` fails, saying how the process exited if it
/// has.
///
/// Dropping it closes the process's stdin, which is how the protocol tells
/// a net process to exit, waits up to two seconds for it to do so, and
/// kills it if it has not. [`RemoteNet::spawn`](crate::RemoteNet::spawn)
/// makes one and connects to it:
///
/// ```no_run
/// use std::process::Command;
/// use petritype_bevy::RemoteNet;
///
/// let command = Command::new("../petritype-rs/target/debug/examples/parcel_runner");
/// let remote = RemoteNet::spawn(command, Some("parcel-distribution"), serde_json::json!({}))
///     .expect("the runner starts");
/// # drop(remote);
/// ```
#[cfg(not(target_arch = "wasm32"))]
pub struct ChildTransport {
    child: Child,
    /// `None` once dropped, which is the end of file the process exits on.
    stdin: Option<ChildStdin>,
    /// A `Mutex` only because a `Receiver` is not `Sync`.
    stdout: Mutex<Receiver<String>>,
    /// The same, for stderr.
    stderr: Mutex<Receiver<String>>,
    /// Set by the first failure to write; every later `send` repeats it.
    send_error: Option<TransportError>,
    /// Set once stdout has ended and every line has been handed over;
    /// every later `receive` repeats it.
    receive_error: Option<TransportError>,
    /// What the reading threads call when a line arrives.
    wake: WakeSlot,
}

#[cfg(not(target_arch = "wasm32"))]
impl ChildTransport {
    /// Spawns `command` with stdin, stdout and stderr piped and reads its
    /// output on threads.
    ///
    /// # Errors
    ///
    /// When the process cannot be started (no such program, no permission)
    /// or a reading thread cannot be.
    pub fn spawn(mut command: Command) -> io::Result<ChildTransport> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let wake = WakeSlot::default();
        match Self::read_output(&mut child, &wake) {
            Ok((stdout, stderr)) => Ok(ChildTransport {
                stdin: child.stdin.take(),
                child,
                stdout: Mutex::new(stdout),
                stderr: Mutex::new(stderr),
                send_error: None,
                receive_error: None,
                wake,
            }),
            Err(error) => {
                // Nothing will ever read it: stop it rather than leave it.
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }

    /// Starts a thread per output pipe of `child`, and returns the channels
    /// they read into.
    fn read_output(
        child: &mut Child,
        wake: &WakeSlot,
    ) -> io::Result<(Receiver<String>, Receiver<String>)> {
        let missing = |pipe: &str| io::Error::other(format!("the net process has no {pipe} pipe"));
        let stdout = child.stdout.take().ok_or_else(|| missing("stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| missing("stderr"))?;
        Ok((
            read_lines("petritype net stdout", stdout, wake.clone())?,
            read_lines("petritype net stderr", stderr, wake.clone())?,
        ))
    }

    /// Why stdout ended, as far as can be told without waiting.
    fn ended(&mut self) -> TransportError {
        match self.child.try_wait() {
            Ok(Some(status)) => TransportError(format!("the net process exited with {status}")),
            _ => TransportError("the net process closed its output".into()),
        }
    }
}

/// Starts a thread reading `pipe` line by line into a channel, without the
/// line endings and without empty lines, ringing `wake` for each line and
/// at the end. It ends, closing the channel, when the pipe reaches end of
/// file or fails. Bytes that are not UTF-8 are replaced rather than ending
/// the pipe: a net process's stderr is free text.
#[cfg(not(target_arch = "wasm32"))]
fn read_lines(
    name: &str,
    pipe: impl Read + Send + 'static,
    wake: WakeSlot,
) -> io::Result<Receiver<String>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new().name(name.into()).spawn(move || {
        let mut reader = BufReader::new(pipe);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            while buffer.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                buffer.pop();
            }
            if buffer.is_empty() {
                continue;
            }
            let line = String::from_utf8_lossy(&buffer).into_owned();
            if tx.send(line).is_err() {
                // The transport is gone; nobody is listening.
                break;
            }
            wake.arrived();
        }
        // The channel closes as the thread ends: the end is news too.
        drop(tx);
        wake.arrived();
    })?;
    Ok(rx)
}

/// Every line in `channel` now, and whether its thread has finished.
#[cfg(not(target_arch = "wasm32"))]
fn drain(channel: &mut Mutex<Receiver<String>>) -> (Vec<String>, bool) {
    let channel = channel.get_mut().unwrap_or_else(PoisonError::into_inner);
    let mut lines = Vec::new();
    loop {
        match channel.try_recv() {
            Ok(line) => lines.push(line),
            Err(TryRecvError::Empty) => return (lines, false),
            Err(TryRecvError::Disconnected) => return (lines, true),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Transport for ChildTransport {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        if let Some(error) = &self.send_error {
            return Err(error.clone());
        }
        let written = match self.stdin.as_mut() {
            Some(stdin) => stdin
                .write_all(line.as_bytes())
                .and_then(|()| stdin.write_all(b"\n"))
                .and_then(|()| stdin.flush()),
            None => Err(io::Error::other("its stdin is closed")),
        };
        written.map_err(|error| {
            let error = TransportError(format!("could not write to the net process: {error}"));
            self.send_error = Some(error.clone());
            error
        })
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        if let Some(error) = &self.receive_error {
            return Err(error.clone());
        }
        self.wake.reading();
        let (lines, ended) = drain(&mut self.stdout);
        if ended && lines.is_empty() {
            // Every line written before the end has been handed over.
            let error = self.ended();
            self.receive_error = Some(error.clone());
            return Err(error);
        }
        Ok(lines)
    }

    fn stderr(&mut self) -> Vec<String> {
        drain(&mut self.stderr).0
    }

    fn set_wake(&mut self, wake: Wake) {
        self.wake.set(wake);
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ChildTransport {
    fn drop(&mut self) {
        // End of file on stdin is the protocol's way to say "exit".
        drop(self.stdin.take());
        let deadline = Instant::now() + EXIT_GRACE;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => thread::sleep(EXIT_POLL),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl fmt::Debug for ChildTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChildTransport")
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}

/// A net inside a program that is already running, reached over TCP: the
/// program hosts its own net with `petritype_runner::HostServer` and this
/// is a viewer attaching to it.
///
/// The connection carries the protocol as newline-delimited JSON, as a
/// net process's pipes do. The far end already holds its net and reads it
/// out, nothing more:
///
/// - there is no `describe` or `load`
///   ([`skips_handshake`](Transport::skips_handshake) is true), so the
///   connection starts at [`Syncing`](crate::Phase::Syncing) and its first
///   request is `get_state`;
/// - the program fires and changes its own net, and refuses `step`,
///   `start`, `stop`, `reset`, `inject` and `press` as `unsupported`, so
///   the view belongs in [`ViewMode::ReadOnly`](crate::ViewMode::ReadOnly);
/// - it takes no `set_filter` ([`sets_filters`](Transport::sets_filters) is
///   false): the token filter works on what the view holds, and the
///   connection is not projected.
///
/// Inner nets are addressed as over a pipe, so every inner view works.
///
/// [`connect`](TcpTransport::connect) opens the connection and starts one
/// thread that reads lines as they come, so
/// [`receive`](Transport::receive) only drains what has arrived. Once the
/// program has closed the connection and every line before the end has been
/// handed over, `receive` fails. Dropping it closes the connection; the
/// program goes on. [`RemoteNet::attach`](crate::RemoteNet::attach) makes
/// one and connects to it:
///
/// ```no_run
/// use petritype_bevy::RemoteNet;
///
/// let remote = RemoteNet::attach("127.0.0.1:7878").expect("the program is listening");
/// # drop(remote);
/// ```
#[cfg(not(target_arch = "wasm32"))]
pub struct TcpTransport {
    stream: TcpStream,
    /// A `Mutex` only because a `Receiver` is not `Sync`.
    incoming: Mutex<Receiver<String>>,
    /// Set by the first failure to write; every later `send` repeats it.
    send_error: Option<TransportError>,
    /// Set once the connection has ended and every line has been handed
    /// over; every later `receive` repeats it.
    receive_error: Option<TransportError>,
    /// What the reading thread calls when a line arrives.
    wake: WakeSlot,
}

#[cfg(not(target_arch = "wasm32"))]
impl TcpTransport {
    /// Connects to a program hosting a net at `address`, for example
    /// `"127.0.0.1:7878"`, and reads what it sends on a thread.
    ///
    /// # Errors
    ///
    /// When nothing listens at the address, it cannot be resolved, or the
    /// reading thread cannot be started.
    pub fn connect(address: impl ToSocketAddrs) -> io::Result<TcpTransport> {
        let stream = TcpStream::connect(address)?;
        // Requests are single small lines, each waiting for its answer.
        stream.set_nodelay(true)?;
        let wake = WakeSlot::default();
        let incoming = read_lines(
            "petritype host connection",
            stream.try_clone()?,
            wake.clone(),
        )?;
        Ok(TcpTransport {
            stream,
            incoming: Mutex::new(incoming),
            send_error: None,
            receive_error: None,
            wake,
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Transport for TcpTransport {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        if let Some(error) = &self.send_error {
            return Err(error.clone());
        }
        let mut framed = String::with_capacity(line.len() + 1);
        framed.push_str(line);
        framed.push('\n');
        self.stream.write_all(framed.as_bytes()).map_err(|error| {
            let error = TransportError(format!("could not write to the host program: {error}"));
            self.send_error = Some(error.clone());
            error
        })
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        if let Some(error) = &self.receive_error {
            return Err(error.clone());
        }
        self.wake.reading();
        let (lines, ended) = drain(&mut self.incoming);
        if ended && lines.is_empty() {
            let error = TransportError("the host program closed the connection".into());
            self.receive_error = Some(error.clone());
            return Err(error);
        }
        Ok(lines)
    }

    fn skips_handshake(&self) -> bool {
        true
    }

    fn sets_filters(&self) -> bool {
        false
    }

    fn set_wake(&mut self, wake: Wake) {
        self.wake.set(wake);
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for TcpTransport {
    fn drop(&mut self) {
        // Ends the reading thread, which holds a clone of the connection.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl fmt::Debug for TcpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpTransport")
            .field("peer", &self.stream.peer_addr().ok())
            .finish_non_exhaustive()
    }
}

/// What a [`ScriptedTransport`] and its [`ScriptedHandle`] share.
#[derive(Debug, Default)]
struct Script {
    sent: Vec<String>,
    incoming: VecDeque<String>,
    stderr: VecDeque<String>,
    closed: bool,
    /// What a pushed line or a close rings.
    wake: WakeSlot,
}

/// A transport with nothing on the other end but a test: it records every
/// line sent and hands back whatever the test pushed.
///
/// Make one with [`ScriptedTransport::new`], give the transport to
/// [`RemoteNet::connect`](crate::RemoteNet::connect), and keep the
/// [`ScriptedHandle`] to play the net process:
///
/// ```
/// use petritype_bevy::{RemoteNet, ScriptedTransport};
///
/// let (transport, handle) = ScriptedTransport::new();
/// let remote = RemoteNet::connect(transport, Some("parcel-distribution"), serde_json::json!({}));
/// // Each frame, the app sends what it has to send; the test answers with
/// // handle.push(...) and reads what was sent with handle.take_sent().
/// # drop((remote, handle));
/// ```
#[derive(Debug)]
pub struct ScriptedTransport {
    script: Arc<Mutex<Script>>,
    /// Whether it plays a pipe, whose lines come in the order they were
    /// written, or a relay ([`out_of_order`](ScriptedTransport::out_of_order)).
    keeps_order: bool,
}

/// The test's end of a [`ScriptedTransport`]. Cheap to clone; every clone
/// sees the same lines.
#[derive(Debug, Clone)]
pub struct ScriptedHandle {
    script: Arc<Mutex<Script>>,
}

/// The shared script, whatever a panicking holder left it as.
fn lock(script: &Mutex<Script>) -> MutexGuard<'_, Script> {
    script.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What sending to or receiving from a closed script says.
const CLOSED: &str = "the scripted net process has closed";

impl ScriptedTransport {
    /// A transport and the handle that plays its far end.
    pub fn new() -> (ScriptedTransport, ScriptedHandle) {
        let script = Arc::new(Mutex::new(Script::default()));
        (
            ScriptedTransport {
                script: Arc::clone(&script),
                keeps_order: true,
            },
            ScriptedHandle { script },
        )
    }

    /// The same transport playing a relay rather than a pipe: its
    /// [`keeps_order`](Transport::keeps_order) is false, so that a test can
    /// bring an answer after notifications the net wrote later, as a
    /// relay's stream can.
    pub fn out_of_order(self) -> ScriptedTransport {
        ScriptedTransport {
            keeps_order: false,
            ..self
        }
    }
}

impl Transport for ScriptedTransport {
    fn send(&mut self, line: &str) -> Result<(), TransportError> {
        let mut script = lock(&self.script);
        if script.closed {
            return Err(TransportError(CLOSED.into()));
        }
        script.sent.push(line.to_string());
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        let mut script = lock(&self.script);
        if script.closed {
            return Err(TransportError(CLOSED.into()));
        }
        script.wake.reading();
        Ok(script.incoming.drain(..).collect())
    }

    fn stderr(&mut self) -> Vec<String> {
        lock(&self.script).stderr.drain(..).collect()
    }

    fn set_wake(&mut self, wake: Wake) {
        lock(&self.script).wake.set(wake);
    }

    fn keeps_order(&self) -> bool {
        self.keeps_order
    }
}

impl ScriptedHandle {
    /// Every line the app has sent, oldest first. They stay recorded.
    pub fn sent(&self) -> Vec<String> {
        lock(&self.script).sent.clone()
    }

    /// Every line the app has sent, oldest first, forgetting them.
    pub fn take_sent(&self) -> Vec<String> {
        std::mem::take(&mut lock(&self.script).sent)
    }

    /// Every line the app has sent, read as requests: `(id, method,
    /// params)`, oldest first. A line that is not a request object reads
    /// as empty strings and `null`. They stay recorded.
    pub fn sent_requests(&self) -> Vec<(String, String, Value)> {
        self.sent().iter().map(|line| read_request(line)).collect()
    }

    /// A line for the app to receive on its next pump, as if the net
    /// process had written it. It calls the transport's wake, as a line
    /// from a net process does ([`Transport::set_wake`]).
    pub fn push(&self, line: impl Into<String>) {
        let wake = {
            let mut script = lock(&self.script);
            script.incoming.push_back(line.into());
            script.wake.clone()
        };
        wake.arrived();
    }

    /// A line of stderr for the app to log on its next pump.
    pub fn push_stderr(&self, line: impl Into<String>) {
        lock(&self.script).stderr.push_back(line.into());
    }

    /// Ends the connection: from now on the transport's `send` and
    /// `receive` fail, as if the net process had exited.
    pub fn close(&self) {
        let wake = {
            let mut script = lock(&self.script);
            script.closed = true;
            script.wake.clone()
        };
        wake.arrived();
    }
}

/// `(id, method, params)` of one request line.
fn read_request(line: &str) -> (String, String, Value) {
    let value: Value = serde_json::from_str(line).unwrap_or(Value::Null);
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    (text("id"), text("method"), value["params"].clone())
}
