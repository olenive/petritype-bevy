//! How lines reach a net process and come back: the [`Transport`] trait,
//! [`ChildTransport`], a net process on pipes, [`TcpTransport`], a net
//! inside a program that is already running, and [`ScriptedTransport`], the
//! one a test drives by hand. The fourth, `HttpTransport`, a net on a
//! petritype-server worker, is in `http.rs` behind the `http` feature.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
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
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// How often that wait looks.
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
}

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
        match Self::read_output(&mut child) {
            Ok((stdout, stderr)) => Ok(ChildTransport {
                stdin: child.stdin.take(),
                child,
                stdout: Mutex::new(stdout),
                stderr: Mutex::new(stderr),
                send_error: None,
                receive_error: None,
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
    fn read_output(child: &mut Child) -> io::Result<(Receiver<String>, Receiver<String>)> {
        let missing = |pipe: &str| io::Error::other(format!("the net process has no {pipe} pipe"));
        let stdout = child.stdout.take().ok_or_else(|| missing("stdout"))?;
        let stderr = child.stderr.take().ok_or_else(|| missing("stderr"))?;
        Ok((
            read_lines("petritype net stdout", stdout)?,
            read_lines("petritype net stderr", stderr)?,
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
/// line endings and without empty lines. It ends, closing the channel, when
/// the pipe reaches end of file or fails. Bytes that are not UTF-8 are
/// replaced rather than ending the pipe: a net process's stderr is free text.
fn read_lines(name: &str, pipe: impl Read + Send + 'static) -> io::Result<Receiver<String>> {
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
        }
    })?;
    Ok(rx)
}

/// Every line in `channel` now, and whether its thread has finished.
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
}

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
pub struct TcpTransport {
    stream: TcpStream,
    /// A `Mutex` only because a `Receiver` is not `Sync`.
    incoming: Mutex<Receiver<String>>,
    /// Set by the first failure to write; every later `send` repeats it.
    send_error: Option<TransportError>,
    /// Set once the connection has ended and every line has been handed
    /// over; every later `receive` repeats it.
    receive_error: Option<TransportError>,
}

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
        let incoming = read_lines("petritype host connection", stream.try_clone()?)?;
        Ok(TcpTransport {
            stream,
            incoming: Mutex::new(incoming),
            send_error: None,
            receive_error: None,
        })
    }
}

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
}

impl Drop for TcpTransport {
    fn drop(&mut self) {
        // Ends the reading thread, which holds a clone of the connection.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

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
            },
            ScriptedHandle { script },
        )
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
        Ok(script.incoming.drain(..).collect())
    }

    fn stderr(&mut self) -> Vec<String> {
        lock(&self.script).stderr.drain(..).collect()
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
    /// process had written it.
    pub fn push(&self, line: impl Into<String>) {
        lock(&self.script).incoming.push_back(line.into());
    }

    /// A line of stderr for the app to log on its next pump.
    pub fn push_stderr(&self, line: impl Into<String>) {
        lock(&self.script).stderr.push_back(line.into());
    }

    /// Ends the connection: from now on the transport's `send` and
    /// `receive` fail, as if the net process had exited.
    pub fn close(&self) {
        lock(&self.script).closed = true;
    }
}

/// `(id, method, params)` of one request line.
fn read_request(line: &str) -> (String, String, Value) {
    let value: Value = serde_json::from_str(line).unwrap_or(Value::Null);
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    (text("id"), text("method"), value["params"].clone())
}
