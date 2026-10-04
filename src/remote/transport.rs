//! How lines reach a net process and come back: the [`Transport`] trait,
//! and [`ScriptedTransport`], the one a test drives by hand.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;

/// A line-by-line connection to a net process.
///
/// [`RemoteNet`](crate::RemoteNet) owns one and calls it once per frame from
/// a system, so nothing here may block: [`receive`](Transport::receive)
/// hands back whatever has arrived and returns at once. A child process on
/// pipes is one implementation (the next slice); [`ScriptedTransport`] is
/// another, for tests.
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
