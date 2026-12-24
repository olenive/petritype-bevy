//! The Rust runner in process behind the routes, and the worker's event
//! buffer the streams read.
//!
//! `petritype_runner::Owner` is the runner's state machine: it takes a
//! request, word that a transition function returned, or a tick, and gives
//! back lines; the net calls its own functions. One thread drives it the
//! way the runner's own binary does (`petritype_runner::main`): a
//! function's return, told by `Owner::wake_on_return`, comes as an input, a
//! net that ran a function inline is ticked again once nothing else waits,
//! and the owner is ticked when the earliest real-time limit of a firing in
//! flight is due. Every line it writes is either a response, which goes
//! back to the route that asked, or a notification, which the buffer
//! numbers and wraps in the worker's envelope for the streams.
//!
//! A `heartbeat` goes every [`HEARTBEAT`], as the runner's own loop sends
//! it: the counts the owner keeps in its status cell, and the marking
//! stamp, `running` and `running_stamp` as the last lines it wrote said
//! them. What a real worker does that this does not: it keeps no log of
//! its own besides the buffer, sends no `memory_stats` or `log` events, and
//! serves one net.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use petritype_runner::protocol::Request;
use petritype_runner::{Input, NetEntry, Outgoing, Owner, StatusCell};
use serde_json::{Value, json};

use super::http::iso8601;
use super::wire::{gap_marker, net_event};

/// The heartbeat period: every second while loaded, as the runner's own
/// loop sends one (protocol §7.2), so that a viewer hears `running` change
/// when another client starts or stops the net.
const HEARTBEAT: Duration = Duration::from_secs(1);
/// How many events the buffer keeps for a stream that reconnects; one
/// whose cursor is older is told the replay is incomplete.
const KEPT: usize = 10_000;

/// What the owner's thread is handed.
enum Message {
    /// A request, and where its response goes.
    Request(Request, Sender<Value>),
    /// The transition function of a firing the owner launched returned,
    /// `pace` ago.
    Returned,
}

/// The projections the runner holds, by the net they project: `None` for
/// the loaded net, an inner net by its nested id; each the members
/// `set_filter` gave it, `filter`, `places` and `prefix`, as an object.
type Filters = BTreeMap<Option<String>, Value>;

/// The runner in process: requests in, responses back, notifications into
/// the buffer.
pub struct Runner {
    to_owner: Mutex<Sender<Message>>,
    events: Arc<Events>,
    filters: Arc<Mutex<Filters>>,
    /// The number of the next request's id.
    next_id: AtomicU64,
}

/// The shared state, whatever a panicking holder left it as.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Runner {
    /// The runner's state machine carrying `entries`, with `net` loaded, on
    /// a thread of its own. The return of each transition function on a
    /// thread of its own is told to the owner `pace` after it ends, and a
    /// net running its functions inline fires again `pace` after each, so
    /// that a running net fires at a pace a viewer can follow; zero is as
    /// fast as the functions go. A request that comes meanwhile lands what
    /// has returned at once, as the runner lands it whatever input comes
    /// next. `clock` is the clock the net is loaded on, the real one when
    /// `None` (protocol §6.2). `net_id` is the net's id on the stand-in,
    /// which the envelope carries.
    pub fn start(
        entries: Vec<NetEntry>,
        net: &str,
        clock: Option<Value>,
        net_id: &str,
        pace: Duration,
    ) -> Result<Runner, String> {
        let events = Arc::new(Events::new(net_id));
        let filters = Arc::new(Mutex::new(Filters::new()));
        let status = StatusCell::default();
        let mut owner = Owner::new(entries, Arc::clone(&status), HEARTBEAT);
        let (to_owner, inbox) = mpsc::channel();
        let wake = to_owner.clone();
        owner.wake_on_return(move || {
            if pace.is_zero() {
                let _ = wake.send(Message::Returned);
                return;
            }
            let wake = wake.clone();
            thread::spawn(move || {
                thread::sleep(pace);
                let _ = wake.send(Message::Returned);
            });
        });
        let mut params = json!({"net": net, "params": {}});
        if let Some(clock) = clock {
            params["clock"] = clock;
        }
        let load =
            Request::parse(&json!({"id": "load", "method": "load", "params": params}).to_string())
                .map_err(|error| error.message)?;
        let mut loaded = None;
        for outgoing in owner.handle(Input::Request(load)) {
            if let Outgoing::Line(line) = outgoing {
                let line: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                if line.get("id").is_some() {
                    loaded = Some(line);
                } else {
                    events.push(&line);
                }
            }
        }
        match loaded {
            Some(line) if line.get("result").is_some() => {}
            Some(line) => {
                return Err(format!(
                    "the runner would not load {net}: {}",
                    line["error"]
                ));
            }
            None => return Err(format!("the runner did not answer the load of {net}")),
        }
        let driver = Driver {
            owner,
            events: Arc::clone(&events),
            filters: Arc::clone(&filters),
            pace,
            replies: HashMap::new(),
            status,
            said: Said::default(),
        };
        thread::Builder::new()
            .name("stand-in runner".into())
            .spawn(move || driver.run(&inbox))
            .map_err(|error| format!("could not start the runner's thread: {error}"))?;
        Ok(Runner {
            to_owner: Mutex::new(to_owner),
            events,
            filters,
            next_id: AtomicU64::new(1),
        })
    }

    /// Sends `method` with `params` and waits for its response line, at
    /// most `patience`.
    pub fn call(&self, method: &str, params: Value, patience: Duration) -> Result<Value, String> {
        let id = format!("stand-in-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let line = json!({"id": id, "method": method, "params": params}).to_string();
        let request = Request::parse(&line).map_err(|error| error.message)?;
        let (reply, answer) = mpsc::channel();
        lock(&self.to_owner)
            .send(Message::Request(request, reply))
            .map_err(|_| "the runner has stopped".to_string())?;
        answer
            .recv_timeout(patience)
            .map_err(|_| format!("the runner did not answer `{method}` within {patience:?}"))
    }

    /// The worker's event buffer.
    pub fn events(&self) -> &Arc<Events> {
        &self.events
    }

    /// The projections the runner holds, the loaded net's first, as a
    /// stream's `projection` announcement lists them.
    pub fn filters(&self) -> Vec<(Option<String>, Value)> {
        lock(&self.filters)
            .iter()
            .map(|(net, filter)| (net.clone(), filter.clone()))
            .collect()
    }
}

// ----- the owner's thread ---------------------------------------------------------

/// What the owner's thread keeps.
struct Driver {
    owner: Owner,
    events: Arc<Events>,
    filters: Arc<Mutex<Filters>>,
    pace: Duration,
    /// Where each request in the air is answered, with the request itself
    /// for a `set_filter`, whose answer moves the filters held.
    replies: HashMap<String, (Sender<Value>, Option<Value>)>,
    /// The owner's status cell: what a heartbeat counts.
    status: StatusCell,
    /// What the lines the owner wrote last said of the net.
    said: Said,
}

/// What the owner's lines say of the loaded net (protocol §4), which a
/// heartbeat, written here, says again.
#[derive(Default)]
struct Said {
    marking_stamp: u64,
    running: bool,
    running_stamp: u64,
}

impl Said {
    /// Takes what `line` says of the net. An answer's `marking_stamp` may
    /// be a net's inside, which it need not name, and every change is told
    /// by a notification besides, so only a notification's counts; a
    /// `start` and a `stop` are told by their answers alone, and `running`
    /// is the process's wherever it is said.
    fn hear(&mut self, line: &Value) {
        if let Some(stamp) = line["params"]["marking_stamp"].as_u64() {
            self.marking_stamp = stamp;
        }
        let said = line.get("params").or_else(|| line.get("result"));
        let Some(said) = said else {
            return;
        };
        if let Some(running) = said["running"].as_bool() {
            self.running = running;
        }
        if let Some(stamp) = said["running_stamp"].as_u64() {
            self.running_stamp = stamp;
        }
    }
}

impl Driver {
    /// Feeds the owner until every sender is gone: requests and returns as
    /// they come, a tick when nothing else waits and the net asked for one
    /// (after the pace), and a tick when the earliest real-time limit of a
    /// firing in flight is due. Nothing else wakes it.
    fn run(mut self, inbox: &Receiver<Message>) {
        let mut asked: Option<Instant> = None;
        let mut beat_at = Instant::now() + HEARTBEAT;
        loop {
            let woken = self.owner.wake_in().map(|wait| Instant::now() + wait);
            let due = [asked, woken, Some(beat_at)].into_iter().flatten().min();
            let message = match due {
                Some(due) => inbox.recv_timeout(due.saturating_duration_since(Instant::now())),
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            if matches!(message, Err(RecvTimeoutError::Timeout)) && Instant::now() >= beat_at {
                self.beat();
                beat_at = Instant::now() + HEARTBEAT;
                continue;
            }
            let input = match message {
                Ok(Message::Request(request, reply)) => {
                    let set_filter =
                        (request.method == "set_filter").then(|| request.params.clone());
                    self.replies.insert(request.id.clone(), (reply, set_filter));
                    Input::Request(request)
                }
                Ok(Message::Returned) => Input::Returned,
                Err(RecvTimeoutError::Timeout) => {
                    asked = None;
                    Input::Tick
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            self.handle(input);
            if self.owner.wants_tick() && asked.is_none() {
                asked = Some(Instant::now() + self.pace);
            }
        }
    }

    /// Hands one input to the owner and carries out what it says.
    fn handle(&mut self, input: Input) {
        let mut reloaded = false;
        for outgoing in self.owner.handle(input) {
            match outgoing {
                Outgoing::Line(line) => {
                    let line: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    self.said.hear(&line);
                    match line.get("id").and_then(Value::as_str) {
                        Some(id) => self.answer(id.to_string(), line),
                        None => {
                            reloaded |= line["method"] == "reloaded";
                            self.events.push(&line);
                        }
                    }
                }
                // No route asks for `shutdown`.
                Outgoing::Exit => {}
            }
        }
        if reloaded {
            self.filter_again();
        }
    }

    /// Puts a `heartbeat` into the buffer (protocol §7.2): the firings
    /// reserved, in flight and between tries and the abandoned functions
    /// the owner counts, the one in flight longest, and the stamps and
    /// `running` as its lines last said them.
    fn beat(&mut self) {
        let now = lock(&self.status).clone();
        let mut params = json!({
            "reserved": now.reserved, "in_flight": now.in_flight,
            "between_tries": now.between_tries, "abandoned": now.abandoned,
            "marking_stamp": self.said.marking_stamp,
            "running": self.said.running, "running_stamp": self.said.running_stamp,
        });
        if let Some(longest) = &now.longest {
            params["longest"] = json!({"firing": longest.firing, "transition": longest.transition,
                                      "launched_at": iso8601(longest.launched_at)});
        }
        self.events
            .push(&json!({"method": "heartbeat", "params": params}));
    }

    /// Hands a response to the route waiting for it, and keeps the filters
    /// held in step with a `set_filter` the runner took.
    fn answer(&mut self, id: String, line: Value) {
        let Some((reply, set_filter)) = self.replies.remove(&id) else {
            return;
        };
        if let (Some(params), Some(result)) = (set_filter, line.get("result")) {
            let net = params
                .get("nested_id")
                .or_else(|| result.get("nested_id"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let inner = params.get("path").is_some_and(|path| path != &json!([]));
            // A net named by path alone whose answer gives no nested id
            // cannot be listed; the loaded net is the empty path.
            if net.is_some() || !inner {
                // What the projection is: the members beside the address,
                // and with none of them a clear.
                let members: serde_json::Map<String, Value> = ["filter", "places", "prefix"]
                    .into_iter()
                    .filter_map(|name| {
                        let member = params.get(name).filter(|member| !member.is_null())?;
                        Some((name.to_string(), member.clone()))
                    })
                    .collect();
                let mut filters = lock(&self.filters);
                if members.is_empty() {
                    filters.remove(&net);
                } else {
                    filters.insert(net, Value::Object(members));
                }
            }
        }
        let _ = reply.send(line);
    }

    /// After a reset the runner holds no filter: every inner net is new,
    /// and the loaded net's projection went with the old one. The server
    /// keeps a client's filter of the loaded net across a reset, so it is
    /// set again here, before any request that came after the reset is
    /// read; the inner nets' are forgotten.
    fn filter_again(&mut self) {
        let outer = {
            let mut filters = lock(&self.filters);
            filters.retain(|net, _| net.is_none());
            filters.get(&None).cloned()
        };
        let Some(filter) = outer else {
            return;
        };
        let line = json!({"id": "stand-in-refilter", "method": "set_filter",
                          "params": filter})
        .to_string();
        let Ok(request) = Request::parse(&line) else {
            return;
        };
        for outgoing in self.owner.handle(Input::Request(request)) {
            if let Outgoing::Line(line) = outgoing {
                let line: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                if line.get("id").is_none() {
                    self.events.push(&line);
                } else if line.get("error").is_some() {
                    lock(&self.filters).remove(&None);
                }
            }
        }
    }
}

// ----- the worker's event buffer ------------------------------------------------------

/// The worker's events, numbered, in its envelope, the last [`KEPT`] of
/// them kept for a stream that reconnects.
pub struct Events {
    net_id: String,
    buffer: Mutex<Buffer>,
    /// Woken by every event, and by a stream whose socket has closed.
    arrived: Condvar,
}

#[derive(Default)]
struct Buffer {
    /// `(seq, data)`, oldest first: the envelope as one line of JSON.
    kept: VecDeque<(u64, String)>,
    /// The sequence number of the latest event, 0 before any.
    last: u64,
}

/// What a stream opening at a cursor is owed.
pub struct Replay {
    /// The worker's `stream_gap` marker, when the replay is not the whole
    /// of what followed the cursor, or the cursor is ahead of the worker.
    pub marker: Option<Value>,
    /// The events after the cursor, `(seq, data)`.
    pub events: Vec<(u64, String)>,
    /// The cursor to read on from.
    pub cursor: u64,
}

impl Events {
    fn new(net_id: &str) -> Events {
        Events {
            net_id: net_id.to_string(),
            buffer: Mutex::new(Buffer::default()),
            arrived: Condvar::new(),
        }
    }

    /// Numbers a notification line, wraps it in the worker's envelope and
    /// wakes the streams. The envelope's `marking_stamp`, `running`
    /// and `running_stamp` are the notification's own; a `nested` one
    /// carries the loaded net's.
    fn push(&self, notification: &Value) {
        let kind = notification["method"].as_str().unwrap_or_default();
        let data = notification
            .get("params")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let mut buffer = lock(&self.buffer);
        buffer.last += 1;
        let seq = buffer.last;
        let mut envelope = net_event(seq, &self.net_id, kind, data.clone(), 0);
        for said in ["marking_stamp", "running", "running_stamp"] {
            envelope[said] = data.get(said).cloned().unwrap_or(Value::Null);
        }
        envelope["ts"] = Value::String(iso8601(SystemTime::now()));
        buffer.kept.push_back((seq, envelope.to_string()));
        if buffer.kept.len() > KEPT {
            buffer.kept.pop_front();
        }
        drop(buffer);
        self.arrived.notify_all();
    }

    /// What a stream opened with `after=` is owed, as the worker's buffer
    /// answers it: a cursor ahead of the worker (the first connection's
    /// skip-replay cursor among them) gets the `restarted` marker saying
    /// where the sequence is, and nothing else; a cursor older than the
    /// buffer gets the `evicted` marker and what is kept; any other gets
    /// what followed it.
    pub fn replay(&self, after: u64) -> Replay {
        let buffer = lock(&self.buffer);
        let last = buffer.last;
        if after > last {
            return Replay {
                marker: Some(marker("restarted", after, last)),
                events: Vec::new(),
                cursor: last,
            };
        }
        let oldest = buffer.kept.front().map_or(last + 1, |(seq, _)| *seq);
        let marker = (after + 1 < oldest).then(|| marker("evicted", after, last));
        Replay {
            marker,
            events: buffer.since(after),
            cursor: last,
        }
    }

    /// The events after `cursor`, waiting up to `patience` for one if there
    /// is none yet, or until [`wake`](Events::wake) is called and `gone`
    /// says to stop. A cursor the buffer has dropped events after gets the
    /// `evicted` marker first, as a reconnect would.
    pub fn wait(
        &self,
        cursor: u64,
        patience: Duration,
        gone: impl Fn() -> bool,
    ) -> (Option<Value>, Vec<(u64, String)>) {
        let deadline = Instant::now() + patience;
        let mut buffer = lock(&self.buffer);
        while buffer.last <= cursor && !gone() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            buffer = self
                .arrived
                .wait_timeout(buffer, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let oldest = buffer.kept.front().map_or(buffer.last + 1, |(seq, _)| *seq);
        let marker = (buffer.last > cursor && cursor + 1 < oldest)
            .then(|| marker("evicted", cursor, buffer.last));
        (marker, buffer.since(cursor))
    }

    /// Wakes every stream waiting, so that one whose socket has closed sees
    /// it at once.
    pub fn wake(&self) {
        self.arrived.notify_all();
    }

    /// The sequence number of the latest event, 0 before any.
    pub fn last(&self) -> u64 {
        lock(&self.buffer).last
    }
}

/// The worker's `stream_gap` marker, stamped now.
fn marker(reason: &str, after: u64, current_seq: u64) -> Value {
    let mut marker = gap_marker(reason, after, current_seq);
    marker["ts"] = Value::String(iso8601(SystemTime::now()));
    marker
}

impl Buffer {
    /// The events kept after `cursor`.
    fn since(&self, cursor: u64) -> Vec<(u64, String)> {
        self.kept
            .iter()
            .filter(|(seq, _)| *seq > cursor)
            .cloned()
            .collect()
    }
}
