//! The client's reading of the protocol: lines in, typed values out.
//!
//! These are the protocol's shapes as a viewer needs them. A message that
//! lacks a field the protocol always sends is refused, naming the field,
//! as both runners refuse it (protocol §2): a field always sent, and one
//! always sent where the message itself says it is (a place's
//! `serializable` but on a subnet place, an input arc's `count`, a step's
//! `transition` where it fired, [`answer_lacks`], a stop's `waiting` where
//! it stopped waiting, [`notification_lacks`]). A field the protocol
//! may leave out defaults, unknown fields are ignored, a transition's
//! `detail` is a free value, and a token's keys keep only the values a key
//! may have (a string, a whole number, a boolean or a finite number with a
//! fraction), dropping any other with its key. A line this version cannot
//! read is skipped with a warning and never closes the connection; an
//! unknown notification is skipped quietly, as protocol §2 asks. A
//! topology is refused, as in both runners, for an arc's `count` that is
//! neither a number nor `"all"`, a key's `kind` that is not one of the four
//! words (or an `optional` that is not true or false), and an arc's
//! `filter` with no `function` or with members that do not fit it.
//!
//! A net with subnet places (protocol §12.7) names a port of one of them by
//! a pair, the subnet place and the port's own name: `port` beside `place`,
//! read into a [`PlaceName`] where a firing's token names one.
//!
//! Not every field read here is shown yet: the whole shape is kept so that
//! the next slices, and a reader of this file, see the protocol as it is.

use std::collections::BTreeMap;
use std::fmt;

use bevy::log::debug;

use crate::viewer_log::warned;
use petritype::{ArcKey, Comparison, Counts, Does, KeyKind, KeyValue, Operand};
use serde::Deserialize;
use serde::de::{self, Deserializer};
use serde_json::Value;

use super::PathStep;
use crate::reader::BindingSummary;

/// One line from the net process, read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Line {
    /// The answer to one of our requests.
    Response {
        /// The request's id.
        id: String,
        /// Its result, or why it failed.
        outcome: Result<Value, ErrorBody>,
    },
    /// Something the net process says of its own accord.
    Notification(Notification),
}

/// `{"message", "code", "data"?}` of an error response.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub(crate) struct ErrorBody {
    /// Free text for a human.
    pub(crate) message: String,
    /// One of the protocol's closed set of codes.
    pub(crate) code: String,
    /// What the code carries beside its message, as it came: a failed
    /// key's names ([`key`](ErrorBody::key)); absent for most codes.
    #[serde(default)]
    pub(crate) data: Option<Value>,
    /// Set by a relay, never by a net, on a refusal whose body carried no
    /// `reason`, which it could name only by its HTTP status
    /// (`http_<status>`): the word of the server or of something in front
    /// of it, not of the net (DESIGN §3.4).
    #[serde(default)]
    pub(crate) by_status: bool,
    /// Set by the connection, never by a net, on the answer to a request
    /// that waited for its firings: one refused a thread or an executor for
    /// a later try has launched already (protocol §6.3).
    #[serde(skip)]
    pub(crate) waited: bool,
}

/// The code of an error whose request's change was made, or whose firings
/// ended, where a key of a token could not be worked out again (protocol
/// §13.1).
pub(crate) const KEY_FAILED: &str = "key_failed";

/// Whether an error of `code` leaves the change its request made, or what
/// it launched, standing, or may: the net's own code failed after it
/// (`key_failed`, `net_function_failed`), or something else did
/// (`internal`), and what was done is told by its own lines (protocol §3).
/// Any other code is a refusal, which changed nothing.
pub(crate) fn may_stand(code: &str) -> bool {
    matches!(code, KEY_FAILED | "net_function_failed" | "internal")
}

impl ErrorBody {
    /// An error the viewer words itself, or a net in process's by the
    /// protocol's code for it.
    pub(crate) fn of(code: &str, message: impl Into<String>) -> Self {
        ErrorBody {
            message: message.into(),
            code: code.to_string(),
            ..ErrorBody::default()
        }
    }

    /// Whether what the request asked for may have been done, all or in
    /// part ([`may_stand`]): then it is no refusal, and is not called one.
    pub(crate) fn may_stand(&self) -> bool {
        may_stand(&self.code)
            || self.waited && matches!(self.code.as_str(), "thread_unavailable" | "no_spawner")
    }

    /// What became of the request, for the log: `refused`, or `failed`
    /// where what it asked for may have been done.
    pub(crate) fn became(&self) -> &'static str {
        if self.may_stand() {
            "failed"
        } else {
            "refused"
        }
    }

    /// The message with every reason in it (protocol §3), where the message
    /// says the first three of a kind and counts the rest: its first reason,
    /// then each of `data.also`. `None` where the message leaves none out.
    pub(crate) fn in_full(&self) -> Option<String> {
        use crate::said::{ALSO, joined};
        let also: Vec<&str> = self
            .data
            .as_ref()?
            .get("also")?
            .as_array()?
            .iter()
            .filter_map(|reason| reason["message"].as_str())
            .collect();
        let bare = |reason: &str| reason.trim_end_matches('.').to_string();
        let following = |reason: &str| self.message.find(&format!("{ALSO}{}", bare(reason)));
        let Some(first) = following(also.first()?).map(|at| &self.message[..at]) else {
            // Worded some other way: after the message, what it leaves out.
            let mut left = also
                .into_iter()
                .filter(|reason| !self.message.contains(&bare(reason)))
                .peekable();
            left.peek()?;
            return Some(joined(std::iter::once(self.message.as_str()).chain(left)));
        };
        let all = also.iter().all(|reason| following(reason).is_some());
        (!all).then(|| joined(std::iter::once(first).chain(also)))
    }

    /// The key that failed, for `key_failed`.
    pub(crate) fn key(&self) -> Option<KeyFailure> {
        (self.code == KEY_FAILED).then_some(())?;
        serde_json::from_value(self.data.clone()?).ok()
    }

    /// What an error of its code lacks that the protocol always sends with
    /// it, or `None`: `key_failed` its `data` (§13.1).
    fn lacks(&self) -> Option<String> {
        if self.code != KEY_FAILED {
            return None;
        }
        key_data_lacks(self.data.as_ref(), "`code: \"key_failed\"`")
    }
}

/// The key of a token that could not be worked out again as a net the token
/// carries changed (protocol §13.1): `{key, place, token, path?,
/// nested_id?}`, the same in an error's `data` and in a stop's.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct KeyFailure {
    /// The key.
    pub(crate) key: String,
    /// The place the token rests in.
    pub(crate) place: String,
    /// The token's id.
    pub(crate) token: String,
    /// The way down to the place's net; absent for the loaded net.
    #[serde(default, deserialize_with = "some_path")]
    pub(crate) path: Option<Vec<PathStep>>,
    /// That net's nested id; absent for the loaded net.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
}

/// Reads a stop's `data` as the key it names; any other `data` as none,
/// since one that must name a key and does not has refused the line before
/// ([`notification_lacks`]).
fn key_data<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<KeyFailure>, D::Error> {
    let data = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(data).ok())
}

/// What `data`, sent with `given`, lacks of a key's failure
/// ([`KeyFailure`]), or `None`.
fn key_data_lacks(data: Option<&Value>, given: &str) -> Option<String> {
    let Some(data) = data.filter(|data| !data.is_null()) else {
        return Some(format!(
            "missing field `data`, which the protocol always sends with {given}"
        ));
    };
    KeyFailure::deserialize(data)
        .err()
        .map(|error| format!("the `data` sent with {given} could not be read: {error}"))
}

impl fmt::Display for ErrorBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

/// Reads one line, or says why not and skips it.
///
/// An object with a string `id` is a response; an object with a `method`
/// and no `id` is a notification; anything else is not the protocol and is
/// skipped with a warning. A notification whose method this version does
/// not know is skipped too, without one.
pub(crate) fn parse_line(line: &str) -> Option<Line> {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(error) => {
            warned!("skipped a line from the net process that is not JSON ({error}): {line}");
            return None;
        }
    };
    let Value::Object(mut object) = value else {
        warned!("skipped a line from the net process that is not an object: {line}");
        return None;
    };
    if let Some(Value::String(id)) = object.remove("id") {
        // A response always carries `result` or `error`, and an error its
        // `message` and `code` (protocol §3), and `key_failed` its `data`
        // (§13.1): one that does not is refused as an error, naming what it
        // lacks and saying what it said.
        let unreadable = |why: String| ErrorBody::of("internal", why);
        let outcome = match (object.remove("error"), object.remove("result")) {
            (Some(error), _) => Err(match serde_json::from_value::<ErrorBody>(error) {
                Ok(error) => match error.lacks() {
                    Some(why) => unreadable(format!("the error could not be read: {why}: {error}")),
                    None => error,
                },
                Err(error) => unreadable(format!("the error could not be read: {error}")),
            }),
            (None, Some(result)) => Ok(result),
            (None, None) => Err(unreadable(
                "the response could not be read: missing field `result`".into(),
            )),
        };
        return Some(Line::Response { id, outcome });
    }
    let Some(Value::String(method)) = object.remove("method") else {
        warned!(
            "skipped a line from the net process that is neither a response nor a notification: {line}"
        );
        return None;
    };
    let params = object.remove("params").unwrap_or(Value::Null);
    match read_notification(&method, params) {
        Ok(Some(notification)) => Some(Line::Notification(notification)),
        Ok(None) => {
            debug!("skipped a notification this viewer does not know: {method}");
            None
        }
        Err(error) => {
            warned!("skipped a `{method}` notification that could not be read ({error}): {line}");
            None
        }
    }
}

/// Reads one notification from its `method` and `params`: `Ok(None)` for a
/// method this version does not know, which is skipped quietly (protocol
/// §2), and an error for one it knows that does not read. A `nested`
/// wrapping a method this version does not know is unknown too. The line
/// parser and the `event` of a `nested` both read through here, so an inner
/// notification is read exactly as a top-level one is.
fn read_notification(method: &str, params: Value) -> Result<Option<Notification>, String> {
    if !Notification::METHODS.contains(&method) {
        return Ok(None);
    }
    if method == "nested" {
        let inner = params["event"]["method"].as_str().unwrap_or_default();
        if !Notification::METHODS.contains(&inner) || inner == "nested" {
            return Ok(None);
        }
    }
    if let Some(why) = notification_lacks(method, &params) {
        return Err(why);
    }
    let tagged = serde_json::json!({ "method": method, "params": params });
    serde_json::from_value(tagged)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// The field a notification `method` lacks that the protocol always sends
/// where the notification says it is, or `None`: what a stop whose reason
/// is `waiting` waits for (§6.3, §7.2), and the `data` that names the key of
/// one whose reason is `key_failed` (§13.1), which both runners send.
fn notification_lacks(method: &str, params: &Value) -> Option<String> {
    if method != "execution_stopped" {
        return None;
    }
    match params.get("reason").and_then(Value::as_str) {
        Some(WAITING_REASON) if params.get("waiting").is_none_or(Value::is_null) => Some(format!(
            "missing field `waiting`, which the protocol always sends with `reason: \
             {WAITING_REASON:?}`"
        )),
        Some(KEY_FAILED) => key_data_lacks(params.get("data"), "`reason: \"key_failed\"`"),
        _ => None,
    }
}

/// The reason of an `execution_stopped` whose run stopped at rest with
/// something to wait for, which its `waiting` says (§6.3).
pub(super) const WAITING_REASON: &str = "waiting";

/// The `event` of a `nested`: an object `{method, params}`, read as a line's
/// notification is.
fn inner_event<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Box<Notification>, D::Error> {
    let Value::Object(mut object) = Value::deserialize(deserializer)? else {
        return Err(de::Error::custom("a nested event is not an object"));
    };
    let Some(Value::String(method)) = object.remove("method") else {
        return Err(de::Error::custom("a nested event has no method"));
    };
    let params = object.remove("params").unwrap_or(Value::Null);
    match read_notification(&method, params) {
        Ok(Some(notification)) => Ok(Box::new(notification)),
        Ok(None) => Err(de::Error::custom(format!(
            "a nested `{method}` is not a notification this viewer reads"
        ))),
        Err(error) => Err(de::Error::custom(error)),
    }
}

/// Reads a result into its shape, saying which method's result failed:
/// one that lacks a field the protocol always sends is refused, naming
/// it, a field always sent where the answer itself says it is
/// ([`answer_lacks`]) as well.
pub(crate) fn decode<T: for<'de> Deserialize<'de>>(
    method: &str,
    value: Value,
) -> Result<T, String> {
    if let Some(why) = answer_lacks(method, &value) {
        return Err(format!("the answer to `{method}` could not be read: {why}"));
    }
    serde_json::from_value(value)
        .map_err(|error| format!("the answer to `{method}` could not be read: {error}"))
}

/// The field an answer to `method` lacks that the protocol always sends,
/// in every answer but `describe`'s ([`Running`], §6), or where the answer
/// says it is, or `None`: what a firing it names carries by its `status`
/// (§6.3, [`firing_lacks`]), a press's `reason` where it did nothing (§6.6),
/// and a token's `value` or `text` by its `kind` (§6.5).
fn answer_lacks(method: &str, answer: &Value) -> Option<String> {
    if method != "describe"
        && let Some(field) = ["running", "running_stamp"]
            .into_iter()
            .find(|field| answer.get(field).is_none())
    {
        return Some(format!("missing field `{field}`"));
    }
    let lacks = |field: &str, given: &str| {
        answer.get(field).is_none().then(|| {
            format!("missing field `{field}`, which the protocol always sends with {given}")
        })
    };
    match method {
        "fire" | "step" | "press" => {
            if method == "press" && answer.get("status").and_then(Value::as_str) == Some("nothing")
            {
                return lacks("reason", "`status: \"nothing\"`");
            }
            answer
                .get("firings")
                .and_then(Value::as_array)
                .and_then(|firings| firings.iter().find_map(firing_lacks))
        }
        "get_token" => match answer.get("kind").and_then(Value::as_str) {
            Some("json") => lacks("value", "`kind: \"json\"`"),
            Some("text") => lacks("text", "`kind: \"text\"`"),
            _ => None,
        },
        _ => None,
    }
}

/// The field a firing an answer names lacks that the protocol always sends
/// with its `status` (§6.3): `produced` with `landed`, `kind` and `error`
/// with `failed`.
fn firing_lacks(firing: &Value) -> Option<String> {
    let needs: &[&str] = match firing.get("status").and_then(Value::as_str) {
        Some("landed") => &["produced"],
        Some("failed") => &["kind", "error"],
        _ => &[],
    };
    let status = firing
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    needs
        .iter()
        .find(|field| firing.get(**field).is_none())
        .map(|field| {
            format!(
                "missing field `{field}` of a firing, which the protocol always sends with \
                 `status: {status:?}`"
            )
        })
}

/// Reads a field the protocol always sends that the viewer keeps as an
/// option, `null` as `None`: a message without it is refused, naming it,
/// where `#[serde(default)]` would read its absence as `None`.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(deserializer)
}

// ----- results ---------------------------------------------------------------

/// Whether the net process is running on its own, and how often that has
/// changed (protocol §4), which stand beside each other in every
/// notification and in every answer but `describe`'s: what orders one word
/// on `running` against another (`running`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) struct Running {
    /// Whether it is running.
    pub(crate) running: bool,
    /// How often that has changed, from 0.
    pub(crate) running_stamp: u64,
}

impl Running {
    /// What an answer's `result` says, or `None` for one that does not say
    /// both, `describe`'s among them.
    pub(crate) fn of_answer(result: &Value) -> Option<Running> {
        Some(Running {
            running: result.get("running")?.as_bool()?,
            running_stamp: result.get("running_stamp")?.as_u64()?,
        })
    }
}

/// The answer to `describe` (protocol §6.1).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Describe {
    /// The protocol version the net process speaks; `None` when it does not
    /// say.
    #[serde(default)]
    pub(crate) protocol_version: Option<u64>,
    /// `"python"`, `"rust"`, ...
    pub(crate) runtime: String,
    /// The runtime's own version.
    #[serde(deserialize_with = "present")]
    pub(crate) runtime_version: Option<String>,
    /// The nets it carries.
    pub(crate) nets: Vec<NetDescription>,
}

/// One net in [`Describe`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[allow(dead_code)]
pub(crate) struct NetDescription {
    /// What `load` names it by.
    pub(crate) name: String,
    /// What it is for.
    #[serde(default)]
    pub(crate) description: Option<String>,
    /// A hosting hint, which a viewer ignores.
    #[serde(default)]
    pub(crate) mode: Option<String>,
}

/// The answer to `load`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[allow(dead_code)]
pub(crate) struct LoadResult {
    /// The generation now loaded.
    pub(crate) generation: u64,
    /// The marking stamp at the time.
    pub(crate) marking_stamp: u64,
}

/// The answer to `get_state` (protocol §5).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[allow(dead_code)]
pub(crate) struct State {
    /// The protocol version; `None` when the state does not say.
    #[serde(default)]
    pub(crate) protocol_version: Option<u64>,
    /// The runtime.
    pub(crate) runtime: String,
    /// The loaded net's name.
    pub(crate) net: String,
    /// Loads and resets so far.
    pub(crate) generation: u64,
    /// The marking stamp this state reflects.
    pub(crate) marking_stamp: u64,
    /// The clock the net goes by, the loaded net's for every net inside it
    /// (protocol §5).
    pub(crate) clock: Clock,
    /// The net's shape.
    pub(crate) topology: Topology,
    /// Each transition's state, by name.
    pub(crate) transitions: BTreeMap<String, TransitionState>,
    /// The tokens.
    pub(crate) marking: Marking,
    /// The runner's firing statistics.
    pub(crate) progress: Progress,
    /// The net's own firings whose functions the engine abandoned and which
    /// have not been told returned (protocol §5, §6.3); empty when there
    /// are none.
    pub(crate) abandoned: Vec<AbandonedFiring>,
    /// The loaded net's thread limit, and the threads in use (protocol
    /// §5, §6.3).
    pub(crate) threads: ThreadLimit,
    /// What the net waits for, worked out as the state was read (protocol
    /// §5); absent where nothing waits.
    #[serde(default, deserialize_with = "checked")]
    pub(crate) waiting: Option<Waiting>,
    /// The path of the inner net this is the state of (protocol §12.3);
    /// absent for the outer net.
    #[serde(default, deserialize_with = "some_path")]
    pub(crate) path: Option<Vec<PathStep>>,
    /// Its nested id; absent for the outer net.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
    /// The template that built it, when the runtime knows one.
    #[serde(default)]
    pub(crate) template: Option<String>,
    /// For an inner net a firing holds (protocol §12.3): the firings that
    /// hold it, oldest first; empty when none does.
    #[serde(default)]
    pub(crate) held_by: Vec<Holder>,
}

/// The clock a net goes by, as a state tells it (protocol §5): `real` or
/// `simulated`, its reading, the rate of a simulated one, and the earliest
/// instant anything is due in the loaded net's tree, absent when nothing
/// is. The instants are kept as the wire writes them, and read where they
/// are shown.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Clock {
    /// `real` or `simulated`.
    pub(crate) kind: ClockKind,
    /// Its reading.
    pub(crate) now: String,
    /// The rate of a simulated clock; absent for the real clock.
    #[serde(default)]
    pub(crate) rate: Option<f64>,
    /// The earliest instant anything is due in the loaded net's tree.
    #[serde(default)]
    pub(crate) next_due: Option<String>,
}

/// The kind of a net's clock (protocol §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ClockKind {
    /// It follows the time of day.
    Real,
    /// It starts at an instant and runs at a rate.
    Simulated,
}

/// The net's shape, by names (protocol §5.1). `hints` is not read: the
/// layout is the viewer's.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub(crate) struct Topology {
    /// Every place, each with the fields the protocol always sends for it
    /// ([`places_in_full`]).
    #[serde(deserialize_with = "places_in_full")]
    pub(crate) places: Vec<Place>,
    /// Every transition, a batch transition's bounds read as the runners
    /// read them ([`transitions_in_full`]).
    #[serde(deserialize_with = "transitions_in_full")]
    pub(crate) transitions: Vec<Transition>,
    /// Every arc, each input arc with the fields the protocol always sends
    /// for it ([`arcs_in_full`]).
    #[serde(deserialize_with = "arcs_in_full")]
    pub(crate) arcs: Vec<TopologyArc>,
    /// The controls the net declares, in declaration order (§5.1); absent
    /// when it declares none. Each is read on its own, so that one this
    /// version cannot read is dropped with a warning and the rest kept.
    #[serde(default, deserialize_with = "controls")]
    pub(crate) controls: Vec<Control>,
    /// The net's groups, in declared order (§5.1); absent when it declares
    /// none.
    #[serde(default)]
    pub(crate) groups: Vec<String>,
    /// Whether the net's definition declares it exposed (§5.1), so that
    /// anyone outside it may write to any of its places; absent, it does
    /// not. Read leniently ([`declared_exposed`]).
    #[serde(default, deserialize_with = "declared_exposed")]
    pub(crate) exposed: bool,
    /// How the net breaks a tie among the transitions it could launch,
    /// which share one priority, when it has no selector (§5.1), as written:
    /// `"first_declared"`, `"last_declared"`, `"round_robin"`, or a word
    /// this version does not know, kept as it came.
    pub(crate) tie_break: String,
    /// The name of the net's selector, which chooses in the tie-break's
    /// place (§5.1); absent for a net with none.
    #[serde(default)]
    pub(crate) selector: Option<String>,
}

impl Topology {
    /// Whether the net is encapsulated (§5.1, §12.7): every net is, unless it
    /// declares itself exposed, so that from outside it a token is put, taken
    /// or replaced only at its ports, and a net that marks none takes no
    /// token from outside at all.
    pub(crate) fn is_encapsulated(&self) -> bool {
        !self.exposed
    }

    /// Whether the net marks one of its own places a port. A port listed
    /// in a subnet place's `ports` is the subnet's, marked in the subnet's
    /// own topology.
    pub(crate) fn marks_port(&self) -> bool {
        self.places.iter().any(|place| place.port)
    }
}

/// Reads a topology's `exposed` leniently: `true` declares the net exposed, and
/// `false`, `null` and absence do not. Anything else (a string, a number,
/// an object) declares nothing, with a warning: the net reads as one that
/// does not declare itself exposed, and the rest of the topology as ever.
fn declared_exposed<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(match Option::<Value>::deserialize(deserializer)? {
        None => false,
        Some(Value::Bool(exposed)) => exposed,
        Some(other) => {
            warned!("ignored a topology's `exposed`, which is neither true nor false: {other}");
            false
        }
    })
}

/// A control in [`Topology`] (protocol §5.1): what the net asks the viewer
/// to draw, and what `press` names. The strings are read as the core's
/// kinds by the mirror, which drops a kind or an action it does not know.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Control {
    /// Unique within the net: what `press` names.
    pub(crate) name: String,
    /// What is shown; the name when `null`.
    #[serde(deserialize_with = "present")]
    pub(crate) label: Option<String>,
    /// The widget: `"button"`, `"toggle"`, `"slider"`, `"select"` or
    /// `"text"`.
    pub(crate) kind: String,
    /// The place or transition it acts on, by name.
    #[serde(default)]
    pub(crate) node: Option<String>,
    /// What kind of thing a press does: `"inject"`, `"fire"`, `"switch"`,
    /// `"launch"` or `"cancel"`.
    #[serde(default)]
    pub(crate) action: Option<String>,
    /// The kind's settings; keys this version does not know are ignored.
    #[serde(default)]
    pub(crate) config: Option<ControlConfig>,
}

/// A control's `config` (protocol §5.1): each key by kind.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub(crate) struct ControlConfig {
    /// The initial value of a toggle, a slider or a select.
    #[serde(default)]
    pub(crate) value: Option<Value>,
    /// A select's options; anything but a string among them is dropped.
    #[serde(default)]
    pub(crate) options: Option<Vec<Value>>,
    /// A slider's smallest value.
    #[serde(default)]
    pub(crate) start: Option<f64>,
    /// A slider's largest value.
    #[serde(default)]
    pub(crate) stop: Option<f64>,
    /// A slider's increment.
    #[serde(default)]
    pub(crate) step: Option<f64>,
    /// A text box's hint while it is empty.
    #[serde(default)]
    pub(crate) placeholder: Option<String>,
}

/// Reads `controls` one by one, dropping with a warning any that does not
/// read, so that a control this version cannot read never fails the state.
fn controls<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Control>, D::Error> {
    let values = Option::<Vec<Value>>::deserialize(deserializer)?.unwrap_or_default();
    Ok(values
        .into_iter()
        .filter_map(
            |value| match serde_json::from_value::<Control>(value.clone()) {
                Ok(control) => Some(control),
                Err(error) => {
                    warned!("skipped a control that could not be read ({error}): {value}");
                    None
                }
            },
        )
        .collect())
}

/// A place's `style` (protocol §5.1): `{"fill": "token"}`, the one style so
/// far. A fill this version does not know is read as no style by the
/// mirror.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub(crate) struct PlaceStyle {
    /// How the place is filled.
    #[serde(deserialize_with = "present")]
    pub(crate) fill: Option<String>,
}

/// Reads a place's `style` leniently: anything that is not a style object
/// is no style, with a warning, rather than a state that cannot be read.
fn place_style<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<PlaceStyle>, D::Error> {
    let Some(value) = Option::<Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    match serde_json::from_value::<PlaceStyle>(value.clone()) {
        Ok(style) => Ok(Some(style)),
        Err(error) => {
            warned!("ignored a place style that could not be read ({error}): {value}");
            Ok(None)
        }
    }
}

/// A place in [`Topology`], or a port in a subnet place's `ports`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Place {
    /// Unique within the net; a port's, unique among its subnet place's
    /// ports.
    pub(crate) name: String,
    /// The runtime's spelling of its token type.
    #[serde(deserialize_with = "present")]
    pub(crate) type_name: Option<String>,
    /// Whether its tokens have a JSON form.
    #[serde(default)]
    pub(crate) serializable: bool,
    /// Whether its tokens may hold nets of their own (protocol §12.2).
    #[serde(default)]
    pub(crate) nested: bool,
    /// The rule by which deep stepping fires the nets it holds (§12.3),
    /// by its protocol name: `inner_first`, `take_turns`, `outer_first` or
    /// `passive`. Present exactly on a place that holds nets.
    #[serde(default)]
    pub(crate) stepping: Option<String>,
    /// The keys it derives from its tokens, in declaration order (§13.1);
    /// absent for a place that declares none.
    #[serde(default)]
    pub(crate) keys: Vec<Key>,
    /// How a viewer draws the place (§5.1), absent when the net declares
    /// nothing.
    #[serde(default, deserialize_with = "place_style")]
    pub(crate) style: Option<PlaceStyle>,
    /// Whether it is a subnet place, which holds a net of its own and no
    /// tokens (§12.7); its `type_name` is then its template's.
    #[serde(default)]
    pub(crate) subnet: bool,
    /// A subnet place's port places, in its subnet's declaration order,
    /// each with the fields that place has in the subnet's own topology.
    #[serde(default)]
    pub(crate) ports: Vec<Place>,
    /// Whether the net around this one reaches the place as a port, in a
    /// subnet's own topology (§12.7).
    #[serde(default)]
    pub(crate) port: bool,
    /// The group it is in (§5.1), absent for a place in no group and for a
    /// port in a subnet place's `ports`, whose group is its subnet's.
    #[serde(default)]
    pub(crate) group: Option<String>,
    /// The most tokens it may hold, 1 or more (§5.1), absent for a place
    /// that declares none; a port in `ports` carries its own.
    #[serde(default)]
    pub(crate) capacity: Option<u32>,
    /// How many tokens a token leaving it must leave behind (§5.1), absent
    /// for a place that declares none above 0.
    #[serde(default)]
    pub(crate) minimum: Option<u32>,
}

/// A transition in [`Topology`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Transition {
    /// Unique within the net.
    pub(crate) name: String,
    /// The runtime's free introspection object.
    #[serde(default)]
    pub(crate) detail: Option<Value>,
    /// The group it is in (§5.1), absent for a transition in no group.
    #[serde(default)]
    pub(crate) group: Option<String>,
    /// Its guard (§5.1, §13.5), absent for a transition with none; one that
    /// does not fit its function refuses the topology, as a filter does.
    #[serde(default)]
    pub(crate) guard: Option<Guard>,
    /// Its binding function (§5.1, §13.5), absent for a transition with
    /// none; one that does not fit its function refuses the topology, as a
    /// guard does.
    #[serde(default)]
    pub(crate) binding_function: Option<BindingFunction>,
    /// The name of its placement function (§5.1), absent for a transition
    /// with none; one that is not its name alone refuses the topology, as
    /// it does in the runners ([`placement_function`]).
    #[serde(default, deserialize_with = "placement_function")]
    pub(crate) placement_function: Option<String>,
    /// How its transition function runs (§5.1): `"thread"`, `"inline"` or
    /// `"async"`; the mirror reads any other word as not said, with a
    /// warning.
    pub(crate) runs: String,
    /// Whether a firing chosen for it is reserved and waits for a
    /// `launch` (§5.1, §6.3).
    pub(crate) waits_for_launch: bool,
    /// The seconds of real time one of its firings may take (§5.1, §6.3).
    pub(crate) real_time_limit: f64,
    /// The most of its firings that may be reserved, in flight or between
    /// tries at once (§5.1); the mirror reads one that is not at least 1 as
    /// not said, with a warning.
    pub(crate) auto_concurrency: u64,
    /// How many of its calls share one of a run's threads (§5.1); the
    /// mirror reads one that is not at least 1 as not said, with a warning.
    pub(crate) per_thread: u64,
    /// Its priority as declared (§5.1): a number, or the name of its
    /// priority function as a string. Anything else, `null` among it, is
    /// read as not said, with a warning.
    #[serde(deserialize_with = "declared_priority")]
    pub(crate) priority: Option<crate::reader::PrioritySummary>,
    /// Its declaration that a function of it reads state the net does not
    /// hold (§5.1); absent when it declares none.
    #[serde(default)]
    pub(crate) reads_external_state: Option<ExternalState>,
    /// Its timing, when it is due once enabled (§5.1); absent on a
    /// transition that is not timed.
    #[serde(default)]
    pub(crate) timing: Option<Timing>,
    /// Its net-time deadline, by when each firing must land after its
    /// launch (§5.1); absent on one that declares none.
    #[serde(default)]
    pub(crate) net_time_deadline: Option<Timing>,
    /// How many times one of its firings' function may be started (§5.1).
    pub(crate) tries: u32,
    /// The wait between two tries of one of its firings (§5.1), on one of
    /// more than 1 try; absent otherwise.
    #[serde(default)]
    pub(crate) wait_between_tries: Option<Timing>,
    /// Whether a failure of one of its firings, a cancel excepted,
    /// switches it off (§5.1).
    pub(crate) switched_off_when_failed: bool,
    /// The fewest times one of its firings does it, on a batch transition
    /// (§5.1); absent on any other.
    #[serde(default)]
    pub(crate) batch_at_least: Option<u32>,
    /// The most times one of its firings does it, on a batch transition
    /// (§5.1); absent on any other.
    #[serde(default)]
    pub(crate) batch_at_most: Option<BatchAtMost>,
}

impl Transition {
    /// Its batch firing as the library declares one, which writes the
    /// words its box draws; `None` for a transition that does not fire in
    /// batches.
    pub(crate) fn batch(&self) -> Option<petritype::Batch> {
        let at_least = self.batch_at_least?;
        let at_most = match self.batch_at_most? {
            BatchAtMost::Number(most) => Some(most),
            BatchAtMost::Any => None,
        };
        Some(petritype::Batch { at_least, at_most })
    }

    /// What the protocol refuses in its batch bounds, as both runners
    /// refuse it: one without the other, a bound of 0, a least above a
    /// numeric most; or `None`.
    fn batch_fault(&self) -> Option<String> {
        let name = &self.name;
        let refused = |why: String, because: &str| {
            Some(format!(
                "transition {name:?} carries {why}, which the protocol refuses there{because}"
            ))
        };
        let missing = |field: &str, beside: &str| {
            Some(format!(
                "missing field `{field}` on transition {name:?}, which the protocol always sends \
                 beside `{beside}`"
            ))
        };
        let at_least_1 = ": a bound of a batch is 1 or more";
        match (self.batch_at_least, self.batch_at_most) {
            (None, None) => None,
            (Some(_), None) => missing("batch_at_most", "batch_at_least"),
            (None, Some(_)) => missing("batch_at_least", "batch_at_most"),
            (Some(0), _) => refused("a `batch_at_least` of 0".into(), at_least_1),
            (_, Some(BatchAtMost::Number(0))) => {
                refused("a `batch_at_most` of 0".into(), at_least_1)
            }
            (Some(least), Some(BatchAtMost::Number(most))) if least > most => refused(
                format!("a `batch_at_least` of {least} above a `batch_at_most` of {most}"),
                "",
            ),
            _ => None,
        }
    }
}

/// The most of a batch transition (§5.1): a whole number or `"any"`.
/// Anything else refuses the topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BatchAtMost {
    /// A number of times.
    Number(u32),
    /// `"any"`: as many times as fit.
    Any,
}

impl<'de> Deserialize<'de> for BatchAtMost {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value == "any" {
            return Ok(BatchAtMost::Any);
        }
        whole(&value).map(BatchAtMost::Number).ok_or_else(|| {
            de::Error::custom(format!(
                "a batch's most is a number or \"any\", not {value}"
            ))
        })
    }
}

/// Reads a topology's `transitions`, refusing one whose batch bounds the
/// protocol refuses ([`Transition::batch_fault`]), as both runners do.
fn transitions_in_full<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Transition>, D::Error> {
    let transitions = Vec::<Transition>::deserialize(deserializer)?;
    match transitions.iter().find_map(Transition::batch_fault) {
        Some(why) => Err(de::Error::custom(why)),
        None => Ok(transitions),
    }
}

/// A transition's `timing`, `net_time_deadline` or `wait_between_tries`
/// (protocol §5.1), read into the library's own [`petritype::Timing`],
/// which writes the words the box draws: `{"function": "after", "length":
/// 300.0}`; `{"function": "every", "length", "anchor"?}`; `{"function":
/// "daily_at", "time", "utc_offset"}`; a wait's `{"function": "doubling",
/// "length"}`; or a designer's by its name alone, kept as a function of
/// that name that is never asked. An argument may be `{"parameter":
/// name}`. One with no `function`, or with members that do not fit it,
/// refuses the topology, as both runners refuse it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Timing(pub(crate) petritype::Timing);

impl Timing {
    /// Reads one, or says what is wrong with its shape. A null member is
    /// absent (§2).
    pub(crate) fn read(value: &Value) -> Result<petritype::Timing, String> {
        let Value::Object(object) = value else {
            return Err("a timing is an object".into());
        };
        let object: serde_json::Map<String, Value> = object
            .iter()
            .filter(|(_, member)| !member.is_null())
            .map(|(name, member)| (name.clone(), member.clone()))
            .collect();
        let function = match object.get("function") {
            Some(Value::String(function)) if !function.is_empty() => function.as_str(),
            _ => return Err("a timing has a \"function\", a name".into()),
        };
        let (required, optional): (&[&str], &[&str]) = match function {
            "after" | "doubling" => (&["length"], &[]),
            "every" => (&["length"], &["anchor"]),
            "daily_at" => (&["time", "utc_offset"], &[]),
            _ => (&[], &[]),
        };
        if let Some(unknown) = object.keys().find(|member| {
            *member != "function"
                && !required.contains(&member.as_str())
                && !optional.contains(&member.as_str())
        }) {
            return Err(format!("timing {function:?} has no {unknown:?}"));
        }
        if let Some(missing) = required
            .iter()
            .find(|member| !object.contains_key(**member))
        {
            return Err(format!("timing {function:?} needs a {missing:?}"));
        }
        let length = |more_than_zero: bool| {
            timing_argument(&object["length"], "length", |value| {
                value
                    .as_f64()
                    .filter(|seconds| {
                        seconds.is_finite()
                            && (*seconds > 0.0 || (!more_than_zero && *seconds == 0.0))
                    })
                    .and_then(|seconds| std::time::Duration::try_from_secs_f64(seconds).ok())
                    .ok_or_else(|| {
                        format!("timing {function:?} has a \"length\" that is no number of seconds it can have")
                    })
            })
        };
        let text = |member: &str| {
            timing_argument(&object[member], member, |value| {
                value.as_str().map(str::to_owned).ok_or_else(|| {
                    format!("timing {function:?} has a {member:?} that is no string")
                })
            })
        };
        Ok(match function {
            "after" => petritype::Timing::after(length(false)?),
            "doubling" => petritype::Timing::doubling(length(true)?),
            "every" => {
                let every = petritype::Timing::every(length(true)?);
                match object.get("anchor") {
                    Some(anchor) => every
                        .anchor(timing_argument(anchor, "anchor", |value| {
                            value.as_str().and_then(crate::clock::parse).ok_or_else(|| {
                                "timing \"every\" has an \"anchor\" that is no instant".to_owned()
                            })
                        })?)
                        .into(),
                    None => every.into(),
                }
            }
            "daily_at" => petritype::Timing::daily_at(text("time")?, text("utc_offset")?),
            // A designer's: known by its name alone, and never asked here.
            name => petritype::Timing::function(name, (), |_: petritype::SystemTime| {
                None::<petritype::SystemTime>
            }),
        })
    }
}

impl<'de> Deserialize<'de> for Timing {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Timing::read(&value).map(Timing).map_err(de::Error::custom)
    }
}

/// One argument of a timing: `{"parameter": "<name>"}` alone, or what
/// `value` reads.
fn timing_argument<T>(
    given: &Value,
    member: &str,
    value: impl FnOnce(&Value) -> Result<T, String>,
) -> Result<petritype::TimingArgument<T>, String> {
    let Value::Object(object) = given else {
        return value(given).map(petritype::TimingArgument::Value);
    };
    match (object.len(), object.get("parameter")) {
        (1, Some(Value::String(name))) if !name.is_empty() => {
            Ok(petritype::TimingArgument::Parameter(name.clone()))
        }
        _ => Err(format!(
            "a timing's {member:?} given as a parameter is {{\"parameter\": \"<name>\"}} alone"
        )),
    }
}

/// A transition's `reads_external_state` (§5.1): each part only when
/// stated, `{}` for the declaration alone.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub(crate) struct ExternalState {
    /// How many seconds an answer holds before a run waiting with nothing
    /// to do asks again.
    #[serde(default)]
    pub(crate) recheck_every: Option<f64>,
    /// What is read, in a few words.
    #[serde(default)]
    pub(crate) what: Option<String>,
}

/// Reads a transition's declared `priority`: a number, or a function's
/// name as a string; anything else is ignored, with a warning. It is
/// always sent, so a transition without one is refused.
fn declared_priority<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<crate::reader::PrioritySummary>, D::Error> {
    use crate::reader::PrioritySummary;
    Ok(match Value::deserialize(deserializer)? {
        Value::Number(number) => number.as_f64().map(PrioritySummary::Number),
        Value::String(name) => Some(PrioritySummary::Function { name }),
        other => {
            warned!("ignored a transition's priority, neither a number nor a name: {other}");
            None
        }
    })
}

/// A key a [`Place`] declares (§13.1): `{"name": "table", "kind": "whole"}`,
/// with `"optional": true` for a key a token may lack.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Key {
    /// Unique among the place's keys.
    pub(crate) name: String,
    /// What kind of value it is: `"string"`, `"whole"`, `"boolean"` or
    /// `"real"`, a number with a fraction. Any other word refuses the
    /// topology.
    #[serde(deserialize_with = "key_kind")]
    pub(crate) kind: KeyKind,
    /// Whether a token may have no value for it, written only when true;
    /// `null` is its absence, and anything but true or false refuses the
    /// topology, as a kind that is not one of the four words does.
    #[serde(default)]
    pub(crate) optional: Option<bool>,
}

impl Key {
    /// The key as every source describes it.
    pub(crate) fn summary(&self) -> crate::reader::KeySummary {
        crate::reader::KeySummary::new(self.name.clone(), self.kind, self.optional.unwrap_or(false))
    }
}

/// Reads a key's `kind`, one of the protocol's four words, as the core's.
fn key_kind<'de, D: Deserializer<'de>>(deserializer: D) -> Result<KeyKind, D::Error> {
    let word = String::deserialize(deserializer)?;
    match word.as_str() {
        "string" => Ok(KeyKind::Str),
        "whole" => Ok(KeyKind::Int),
        "boolean" => Ok(KeyKind::Bool),
        "real" => Ok(KeyKind::Float),
        _ => Err(de::Error::custom(format!(
            "a key's kind is \"string\", \"whole\", \"boolean\" or \"real\", not {word:?}"
        ))),
    }
}

/// An arc in [`Topology`] (§5.1): an input arc is `{name, place, port?,
/// transition, direction: "in", does, list_of?, at_least?, filter?,
/// reaches?, cancels_reserved?}`, an inhibitor arc with `count` in place of
/// `list_of` and no `cancels_reserved`; an
/// output arc `{name, place, port?, transition, direction: "out",
/// passes_on?}` with `count`, or `at_least` and `at_most`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct TopologyArc {
    /// As its transition declares it, unique among the transition's arcs
    /// of the same direction.
    pub(crate) name: String,
    /// The place end: the place, or for a port its subnet place.
    pub(crate) place: String,
    /// The port of the subnet place `place` the arc ends at (§12.7).
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// The transition end.
    pub(crate) transition: String,
    /// `"in"` or `"out"`.
    pub(crate) direction: String,
    /// What an input arc does with its tokens, as written: `"take"`,
    /// `"read"` or `"inhibit"`. A word this version does not know reads, an
    /// older runner's `"mutate"` and `"snapshot"` among them, and the mirror
    /// keeps the arc and draws it as unknown.
    #[serde(default)]
    pub(crate) does: Option<String>,
    /// The list of tokens an input arc that takes or reads declares, a
    /// number or every token; absent where it takes or reads one token.
    #[serde(default)]
    pub(crate) list_of: Option<ListOf>,
    /// How many tokens hold an inhibitor arc's transition back; for an
    /// output arc, exactly how many one firing produces along it, where it
    /// declares no range.
    #[serde(default)]
    pub(crate) count: Option<Count>,
    /// The least number of tokens the arc carries: for an input arc whose
    /// list is every token, how many must be present; for an output arc,
    /// the least of its range.
    #[serde(default)]
    pub(crate) at_least: Option<u32>,
    /// The most of an output arc's range.
    #[serde(default)]
    pub(crate) at_most: Option<AtMost>,
    /// The input arc whose tokens an output arc passes on, by name.
    #[serde(default)]
    pub(crate) passes_on: Option<String>,
    /// The filter an input arc chooses its token with, as declared
    /// (§13.5).
    #[serde(default)]
    pub(crate) filter: Option<Filter>,
    /// The places of its tokens' nets an input arc on a place of nets says
    /// its transition function changes, each with what the function puts
    /// and removes there, in the declared order (§5.1); absent, and so empty,
    /// for an arc that names none. An entry that is no object with a
    /// `place` refuses the arc ([`reaches`]).
    #[serde(default, deserialize_with = "reaches")]
    pub(crate) reaches: Vec<ReachEntry>,
    /// Whether an input arc that takes cancels the firings reserved in the
    /// nets of the tokens it takes (§5.1, §12.6): written only as `true`,
    /// `null` read as absent, as both runners read it, and refused on any
    /// other arc and as anything else ([`arc_lacks`]).
    #[serde(default)]
    pub(crate) cancels_reserved: Option<bool>,
    /// On an input arc that takes, `"binding_function"` where its
    /// transition's binding function chooses its tokens (§13.5); absent
    /// otherwise, and refused on any other arc and as any other word.
    #[serde(default)]
    pub(crate) chosen_by: Option<String>,
}

/// An entry of an input arc's `reaches` (§5.1): the place, by its name in
/// the nets the arc's tokens carry, and, where the entry declares them,
/// what the transition function puts there for each net taken, in an output
/// arc's forms, the input arc whose tokens it moves there, and what the
/// function removes there, `removes` or `removes_at_least` and
/// `removes_at_most`. A most of 0 for what is put is no longer sent, and
/// refuses the topology: an entry that puts none there states a removal
/// alone.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct ReachEntry {
    /// The place.
    pub(crate) place: String,
    /// Exactly how many tokens the transition function puts there.
    #[serde(default)]
    pub(crate) count: Option<Count>,
    /// The least of its range, with `at_most`.
    #[serde(default)]
    pub(crate) at_least: Option<u32>,
    /// The most of its range, with `at_least`.
    #[serde(default)]
    pub(crate) at_most: Option<AtMost>,
    /// The input arc whose tokens the transition function moves there.
    #[serde(default)]
    pub(crate) passes_on: Option<String>,
    /// Exactly how many tokens the transition function removes there, 1 or
    /// more.
    #[serde(default)]
    pub(crate) removes: Option<u32>,
    /// The least of the range it removes, with `removes_at_most`.
    #[serde(default)]
    pub(crate) removes_at_least: Option<u32>,
    /// The most of the range it removes, with `removes_at_least`: a number
    /// of 1 or more, or `"any"`.
    #[serde(default)]
    pub(crate) removes_at_most: Option<AtMost>,
}

impl ReachEntry {
    /// What is wrong with what the entry removes, in the words of a
    /// refusal, or `None`, as both runners read it: an exact removal of 0,
    /// both an exact removal and a range, half a range, a most of 0 or of
    /// as many as an input arc, or a least above a numeric most.
    fn removal_fault(&self) -> Option<String> {
        match &self.removes_at_most {
            Some(AtMost::Number(0)) => return Some("a removal's most of 0".to_owned()),
            Some(AtMost::AsManyAs(arc)) => {
                return Some(format!(
                    "a removal's most of as many as {arc:?}, where a removal is a number or \"any\""
                ));
            }
            _ => {}
        }
        match (self.removes, self.removes_at_least, &self.removes_at_most) {
            (Some(0), ..) => Some("a removal of 0".to_owned()),
            (Some(_), None, None) | (None, None, None) => None,
            (Some(_), ..) => Some("both an exact removal and a range".to_owned()),
            (None, Some(_), None) => Some("a removal's least with no most".to_owned()),
            (None, None, Some(_)) => Some("a removal's most with no least".to_owned()),
            (None, Some(least), Some(AtMost::Number(most))) if *most < least => Some(format!(
                "a removal's least of {least} above its most of {most}"
            )),
            (None, Some(_), Some(_)) => None,
        }
    }
}

/// What is wrong with the number an output arc or a reach entry carries
/// for what is put, in the words of a refusal, or `None`: a count that is
/// no number of 1 or more and no as-many-as, both a count and a range, half
/// a range, a most of 0, or a least above a numeric most. `required`
/// refuses neither form too.
fn number_fault(
    count: Option<&Count>,
    at_least: Option<u32>,
    at_most: Option<&AtMost>,
    required: bool,
) -> Option<String> {
    match (count, at_least, at_most) {
        (Some(Count::Number(0)), ..) => Some(format!(
            "a count of {}, where a count is a number of 1 or more or as many as an input arc",
            count.map(Count::words).unwrap_or_default()
        )),
        (Some(_), None, None) => None,
        (Some(_), ..) => Some("both a count and a range".to_owned()),
        (None, None, None) if required => Some("neither a count nor a range".to_owned()),
        (None, None, None) => None,
        (None, Some(_), None) => Some("a least with no most".to_owned()),
        (None, None, Some(_)) => Some("a most with no least".to_owned()),
        (None, Some(least), Some(most)) => match most {
            AtMost::Number(0) => Some("a most of 0".to_owned()),
            AtMost::Number(most) if *most < least => {
                Some(format!("a least of {least} above a most of {most}"))
            }
            _ => None,
        },
    }
}

impl TopologyArc {
    /// What is wrong with the numbers the arc carries, its reach entries'
    /// included, in the words of a refusal, or `None` (§5.1): an input
    /// arc's count is a number; an output arc carries `count`,
    /// a number of 1 or more or as many as an input arc, or `at_least` and
    /// `at_most`, a number of 1 or more and not below the least, `"any"`
    /// or as many as an input arc; and a reach entry likewise for what it
    /// puts, but with a count optional, and what it removes in its own
    /// forms ([`ReachEntry::removal_fault`]). An arc of a direction this
    /// version does not know is passed over here, as the mirror passes it
    /// over.
    fn number_fault(&self) -> Option<String> {
        let said = |direction: &str, why: String| {
            Some(format!(
                "{direction} arc {:?} of transition {:?} carries {why}, which the protocol \
                 refuses",
                self.name, self.transition
            ))
        };
        if self.direction != "in" {
            if self.direction != "out" {
                return None;
            }
            return number_fault(
                self.count.as_ref(),
                self.at_least,
                self.at_most.as_ref(),
                true,
            )
            .and_then(|why| said("output", why));
        }
        if let Some(count @ Count::AsManyAs(_)) = &self.count {
            return said("input", format!("a count of {}", count.words()));
        }
        self.reaches.iter().find_map(|entry| {
            number_fault(
                entry.count.as_ref(),
                entry.at_least,
                entry.at_most.as_ref(),
                false,
            )
            .or_else(|| entry.removal_fault())
            .and_then(|why| {
                said(
                    "input",
                    format!("a reach entry for {:?} with {why}", entry.place),
                )
            })
        })
    }
}

/// Reads a topology's `places`, refusing a place that lacks a field the
/// protocol always sends for it (§5.1, §12.7), as both runners do:
/// `serializable` on every place but a subnet place, `stepping` on a place
/// that holds nets, and a subnet place's `ports`, each port checked as a
/// place; and, as both runners do, a place with a `capacity` of 0.
fn places_in_full<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Place>, D::Error> {
    let places = Vec::<Value>::deserialize(deserializer)?;
    if let Some(why) = places.iter().find_map(place_lacks) {
        return Err(de::Error::custom(why));
    }
    places
        .into_iter()
        .map(|place| serde_json::from_value(place).map_err(de::Error::custom))
        .collect()
}

/// The field `place` lacks that the protocol always sends there, or a
/// `capacity` of 0, or `None`.
fn place_lacks(place: &Value) -> Option<String> {
    let name = place
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let missing = |field: &str| {
        Some(format!(
            "missing field `{field}` on place {name:?}, which the protocol always sends there"
        ))
    };
    let has = |field: &str| place.get(field).is_some();
    let says = |field: &str| place.get(field) == Some(&Value::Bool(true));
    if place.get("capacity").and_then(Value::as_u64) == Some(0) {
        return Some(format!(
            "place {name:?} carries a capacity of 0, which the protocol refuses: a capacity is \
             1 or more"
        ));
    }
    if says("subnet") {
        if !has("ports") {
            return missing("ports");
        }
        if !has("stepping") {
            return missing("stepping");
        }
        return place["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(place_lacks);
    }
    if !has("serializable") {
        return missing("serializable");
    }
    if says("nested") && !has("stepping") {
        return missing("stepping");
    }
    None
}

/// Reads a topology's `arcs`, refusing an arc that lacks a field the
/// protocol always sends for it or carries one it refuses there (§5.1), as
/// both runners do ([`arc_lacks`]); and an arc whose numbers, or a reach
/// entry's, are in no form of their own ([`TopologyArc::number_fault`]).
fn arcs_in_full<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<TopologyArc>, D::Error> {
    let arcs = Vec::<Value>::deserialize(deserializer)?;
    if let Some(why) = arcs.iter().find_map(arc_lacks) {
        return Err(de::Error::custom(why));
    }
    let arcs = arcs
        .into_iter()
        .map(|arc| serde_json::from_value::<TopologyArc>(arc).map_err(de::Error::custom))
        .collect::<Result<Vec<_>, _>>()?;
    match arcs.iter().find_map(TopologyArc::number_fault) {
        Some(why) => Err(de::Error::custom(why)),
        None => Ok(arcs),
    }
}

/// What `chosen_by` says of an arc, the one word the protocol writes there.
const CHOSEN_BY: &str = "binding_function";

/// The field the arc `arc` lacks that the protocol always sends there, or
/// the field it carries where the protocol refuses it, or `None` (§5.1): an
/// input arc's `does`; an arc that takes or reads carries no `count`, and
/// its `at_least` where its `list_of` is `"all"`; an inhibitor arc its
/// `count`; neither it nor an output arc a `list_of`; and only an arc that
/// takes carries `cancels_reserved`, only as `true`, and `chosen_by`, only
/// as `"binding_function"`. An arc whose
/// `does` this version does not know is read as it stands.
fn arc_lacks(arc: &Value) -> Option<String> {
    let text = |field: &str| arc.get(field).and_then(Value::as_str).unwrap_or_default();
    let has = |field: &str| arc.get(field).is_some();
    let missing = |field: &str| {
        Some(format!(
            "missing field `{field}` on input arc {:?} of transition {:?}, which the protocol \
             always sends there",
            text("name"),
            text("transition")
        ))
    };
    let refused = |kind: &str, what: &str| {
        Some(format!(
            "{kind} arc {:?} of transition {:?} carries {what}, which the protocol refuses there",
            text("name"),
            text("transition")
        ))
    };
    let cancels = arc
        .get("cancels_reserved")
        .filter(|cancels| !cancels.is_null());
    let chosen_by = arc.get("chosen_by").filter(|chooser| !chooser.is_null());
    if let Some(chooser) = chosen_by.filter(|chooser| *chooser != CHOSEN_BY)
        && let direction @ ("in" | "out") = text("direction")
    {
        let kind = if direction == "in" { "input" } else { "output" };
        return refused(
            kind,
            &format!("`chosen_by: {chooser}`, where the protocol writes only {CHOSEN_BY:?}"),
        );
    }
    match text("direction") {
        "in" | "out" if cancels.is_some_and(|cancels| cancels != &Value::Bool(true)) => {
            let kind = if text("direction") == "in" {
                "input"
            } else {
                "output"
            };
            return refused(
                kind,
                "`cancels_reserved` other than `true`, which the protocol writes only as true, \
                 where an arc takes and cancels what is reserved",
            );
        }
        "in" => {}
        "out" if has("list_of") => return refused("output", "a `list_of`"),
        "out" if cancels.is_some() => {
            return refused(
                "output",
                "`cancels_reserved`, which only an arc that takes declares",
            );
        }
        "out" if chosen_by.is_some() => {
            return refused(
                "output",
                "`chosen_by`: a binding function decides only arcs that take",
            );
        }
        _ => return None,
    }
    if !has("does") {
        return missing("does");
    }
    match text("does") {
        does @ ("read" | "inhibit") if cancels.is_some() => refused(
            "input",
            &format!(
                "`cancels_reserved` and {}: only an arc that takes cancels what is reserved in \
                 the nets of the tokens it takes",
                if does == "read" { "reads" } else { "inhibits" }
            ),
        ),
        does @ ("read" | "inhibit") if chosen_by.is_some() => refused(
            "input",
            &format!(
                "`chosen_by` and {}: a binding function decides only arcs that take",
                if does == "read" { "reads" } else { "inhibits" }
            ),
        ),
        "take" | "read" if has("count") => refused(
            "input",
            "a `count`, which an arc that takes or reads declares as `list_of`",
        ),
        "take" | "read" if text("list_of") == "all" && !has("at_least") => missing("at_least"),
        "inhibit" if has("list_of") => refused("inhibitor", "a `list_of`"),
        "inhibit" if !has("count") => missing("count"),
        _ => None,
    }
}

/// An arc's `count` (§5.1): a number of tokens; on an output arc or a
/// reach entry `{"as_many_as": "<input arc>"}`, as many as that input arc
/// took. Anything else refuses the topology, and so does a form where it
/// may not stand ([`TopologyArc::number_fault`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Count {
    /// A number of tokens.
    Number(u32),
    /// As many as the input arc of this name took in the same firing.
    AsManyAs(String),
}

impl Count {
    /// The count as a refusal names it.
    fn words(&self) -> String {
        match self {
            Count::Number(count) => count.to_string(),
            Count::AsManyAs(arc) => format!("as many as {arc:?}"),
        }
    }
}

/// The list of tokens an arc that takes or reads declares, its `list_of`
/// (§5.1): a number of 1 or more, the arc weight, or `"all"`, every token,
/// with the arc's `at_least`. Anything else refuses the topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListOf {
    /// A number of tokens, 1 or more.
    Number(u32),
    /// `"all"`: every token.
    All,
}

impl<'de> Deserialize<'de> for ListOf {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value == "all" {
            return Ok(ListOf::All);
        }
        whole(&value)
            .filter(|count| *count >= 1)
            .map(ListOf::Number)
            .ok_or_else(|| {
                de::Error::custom(format!(
                    "a list_of is a number of 1 or more or \"all\", not {value}"
                ))
            })
    }
}

/// The arc a number follows, read from `{"as_many_as": "<input arc>"}`
/// and nothing else, or `None` for any other value.
fn as_many_as(value: &Value) -> Option<String> {
    let object = value.as_object()?;
    match (object.len(), object.get("as_many_as")) {
        (1, Some(Value::String(arc))) => Some(arc.clone()),
        _ => None,
    }
}

/// A whole number of 0 or more that fits a `u32`, or `None`.
fn whole(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|number| u32::try_from(number).ok())
}

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        whole(&value)
            .map(Count::Number)
            .or_else(|| as_many_as(&value).map(Count::AsManyAs))
            .ok_or_else(|| {
                de::Error::custom(format!(
                    "a count is a number or {{\"as_many_as\": an arc}}, not {value}"
                ))
            })
    }
}

/// The most of an output arc's or a reach entry's range (§5.1): a number,
/// `"any"`, or `{"as_many_as": "<input arc>"}`, which a reach entry's
/// removal may not be. Anything else refuses the topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AtMost {
    /// A number, 1 or more.
    Number(u32),
    /// `"any"`: any number from the least.
    Any,
    /// As many as the input arc of this name took in the same firing.
    AsManyAs(String),
}

impl<'de> Deserialize<'de> for AtMost {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value == "any" {
            return Ok(AtMost::Any);
        }
        whole(&value)
            .map(AtMost::Number)
            .or_else(|| as_many_as(&value).map(AtMost::AsManyAs))
            .ok_or_else(|| {
                de::Error::custom(format!(
                    "a most is a number, \"any\" or {{\"as_many_as\": an arc}}, not {value}"
                ))
            })
    }
}

/// Reads an arc's `reaches` (§5.1): a list of entries, each an object
/// with a `place` ([`ReachEntry`]). Anything else, a list of names as an
/// older runner sent it included, refuses the arc, and with it the
/// topology, naming the entry.
fn reaches<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<ReachEntry>, D::Error> {
    Vec::<Value>::deserialize(deserializer)?
        .into_iter()
        .map(|entry| {
            if !entry.get("place").is_some_and(Value::is_string) {
                return Err(de::Error::custom(format!(
                    "a reach entry is an object with a `place`, not {entry}"
                )));
            }
            serde_json::from_value(entry).map_err(de::Error::custom)
        })
        .collect()
}

/// A filter as the protocol writes it (§13.2): one object with `"function"`
/// first. The standard ones, `{"function": "greater_than", "key": "weight",
/// "value": 20.0}` with `"parameter": name` in place of `value`, `one_of`
/// with `"values"`, `all_of` with `"filters"`, and `absent` and `present`
/// with the key alone; a designer's filter by its name alone, with `"over":
/// "all"` for a filter over all.
///
/// Read as the runners read one, strictly, unlike the rest of this module:
/// a filter with no `function`, or whose members do not fit its function,
/// refuses the topology (see [`Filter::read`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Filter {
    /// `equal` and the five other comparisons.
    Compare {
        /// How.
        comparison: Comparison,
        /// The key's name.
        key: String,
        /// A fixed value or a net parameter by name.
        operand: Operand,
    },
    /// `one_of`.
    OneOf {
        /// The key's name.
        key: String,
        /// The values, at least one.
        values: Vec<KeyValue>,
    },
    /// `all_of`.
    AllOf {
        /// The filters, at least one.
        filters: Vec<Filter>,
    },
    /// `absent`.
    Absent {
        /// The key's name.
        key: String,
    },
    /// `present`.
    Present {
        /// The key's name.
        key: String,
    },
    /// A designer's filter, by its name: of one token, or over all the
    /// tokens of an arc whose count is all.
    Function {
        /// Its name.
        name: String,
        /// Whether it is over all the tokens (`"over": "all"`).
        over_all: bool,
    },
}

/// The members each standard function has beside `function`; `None` for a
/// designer's, which has none but `over`.
fn filter_members(function: &str) -> Option<&'static [&'static str]> {
    Some(match function {
        "one_of" => &["key", "values"],
        "all_of" => &["filters"],
        "absent" | "present" => &["key"],
        _ if Comparison::named(function).is_some() => &["key", "value", "parameter"],
        _ => return None,
    })
}

impl Filter {
    /// Reads a filter (§13.2) as the runners read one: an object whose
    /// `function` is a string, with the members its function has and no
    /// other, a member given as `null` being absent (§2). A comparison has a
    /// string `key` and exactly one of `value`, a key value, and
    /// `parameter`, a string; `one_of` a `key` and a non-empty list `values`
    /// of key values; `all_of` a non-empty list `filters` of filters;
    /// `absent` and `present` a `key`. Any other function is a designer's,
    /// with nothing beside its name but, for a filter over all, `"over":
    /// "all"`.
    ///
    /// # Errors
    ///
    /// What is wrong with the shape.
    pub(crate) fn read(value: &Value) -> Result<Filter, String> {
        let Value::Object(object) = value else {
            return Err("a filter is an object".into());
        };
        let object: serde_json::Map<String, Value> = object
            .iter()
            .filter(|(_, member)| !member.is_null())
            .map(|(name, member)| (name.clone(), member.clone()))
            .collect();
        let Some(function) = object.get("function") else {
            return Err("a filter has a \"function\"".into());
        };
        let Value::String(function) = function else {
            return Err("a filter's \"function\" is a string".into());
        };
        let allowed = filter_members(function).unwrap_or(&["over"]);
        if let Some(unknown) = object
            .keys()
            .find(|member| *member != "function" && !allowed.contains(&member.as_str()))
        {
            return Err(format!("filter {function:?} has no {unknown:?}"));
        }
        let key = || match object.get("key") {
            Some(Value::String(key)) => Ok(key.clone()),
            _ => Err(format!("filter {function:?} needs a string \"key\"")),
        };
        if let Some(comparison) = Comparison::named(function) {
            let operand = match (object.get("value"), object.get("parameter")) {
                (Some(value), None) => Operand::Value(key_value(value).ok_or_else(|| {
                    format!(
                        "filter {function:?} has a \"value\" that is not a string, a number or \
                         true or false"
                    )
                })?),
                (None, Some(Value::String(parameter))) => Operand::Parameter(parameter.clone()),
                (None, Some(_)) => {
                    return Err(format!(
                        "filter {function:?} has a \"parameter\" that is not a string"
                    ));
                }
                (Some(_), Some(_)) => {
                    return Err(format!(
                        "filter {function:?} has a \"value\" or a \"parameter\", not both"
                    ));
                }
                (None, None) => {
                    return Err(format!(
                        "filter {function:?} needs a \"value\" or a \"parameter\""
                    ));
                }
            };
            return Ok(Filter::Compare {
                comparison,
                key: key()?,
                operand,
            });
        }
        match function.as_str() {
            "one_of" => {
                let values = object
                    .get("values")
                    .and_then(Value::as_array)
                    .filter(|values| !values.is_empty())
                    .and_then(|values| values.iter().map(key_value).collect::<Option<Vec<_>>>())
                    .ok_or(
                        "filter \"one_of\" needs a non-empty list \"values\" of strings, numbers \
                         and true or false",
                    )?;
                Ok(Filter::OneOf {
                    key: key()?,
                    values,
                })
            }
            "all_of" => {
                let filters = object
                    .get("filters")
                    .and_then(Value::as_array)
                    .filter(|filters| !filters.is_empty())
                    .ok_or("filter \"all_of\" needs a non-empty list \"filters\"")?;
                Ok(Filter::AllOf {
                    filters: filters.iter().map(Filter::read).collect::<Result<_, _>>()?,
                })
            }
            "absent" => Ok(Filter::Absent { key: key()? }),
            "present" => Ok(Filter::Present { key: key()? }),
            name => {
                let over_all = match object.get("over") {
                    None => false,
                    Some(Value::String(over)) if over == "all" => true,
                    Some(_) => return Err(format!("filter {name:?}'s \"over\" is \"all\"")),
                };
                Ok(Filter::Function {
                    name: name.to_owned(),
                    over_all,
                })
            }
        }
    }
}

/// A topology's filter is read as [`Filter::read`] reads one: one that does
/// not fit its function refuses the topology, as it does in the runners.
impl<'de> Deserialize<'de> for Filter {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Filter::read(&value).map_err(de::Error::custom)
    }
}

/// A transition's guard as the protocol writes it (§5.1, §13.5), in a
/// filter's shape: `{"function": "same_key", "arcs": [{"arc": "parcel",
/// "key": "zone"}, {"arc": "van", "key": "zone"}]}`, `{"function":
/// "all_of", "guards": [..]}`, and a designer's guard by its name alone,
/// `{"function": "fits"}`, what it reads not listed.
///
/// Read as the runners read one, strictly (see [`Guard::read`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Guard {
    /// `same_key`: two input arcs, each with a key of its place, in the
    /// order the designer wrote them.
    SameKey {
        /// The two arcs and their keys.
        arcs: [ArcKey; 2],
    },
    /// `all_of`.
    AllOf {
        /// The guards, at least one.
        guards: Vec<Guard>,
    },
    /// A designer's guard, by its name.
    Function {
        /// Its name.
        name: String,
    },
}

impl Guard {
    /// Reads a guard as the runners read one: an object whose `function` is
    /// a string of one character or more, a member given as `null` being
    /// absent (§2). `same_key` has `arcs` alone, a list of exactly two
    /// objects of a string `arc` and a string `key`, each of one character
    /// or more, the two arcs different; `all_of` has `guards` alone, a
    /// non-empty list of guards; any other function is a designer's, with
    /// nothing beside its name.
    ///
    /// # Errors
    ///
    /// What is wrong with the shape.
    pub(crate) fn read(value: &Value) -> Result<Guard, String> {
        let Value::Object(object) = value else {
            return Err("a guard is an object".into());
        };
        let object: serde_json::Map<String, Value> = object
            .iter()
            .filter(|(_, member)| !member.is_null())
            .map(|(name, member)| (name.clone(), member.clone()))
            .collect();
        let Some(function) = object.get("function") else {
            return Err("a guard has a \"function\"".into());
        };
        let Value::String(function) = function else {
            return Err("a guard's \"function\" is a string".into());
        };
        if function.is_empty() {
            return Err("a guard's \"function\" is named by the empty string".into());
        }
        let allowed: &[&str] = match function.as_str() {
            "same_key" => &["arcs"],
            "all_of" => &["guards"],
            _ => &[],
        };
        if let Some(unknown) = object
            .keys()
            .find(|member| *member != "function" && !allowed.contains(&member.as_str()))
        {
            return Err(format!("guard {function:?} has no {unknown:?}"));
        }
        match function.as_str() {
            "same_key" => {
                let sides = object
                    .get("arcs")
                    .and_then(Value::as_array)
                    .filter(|sides| sides.len() == 2)
                    .ok_or("guard \"same_key\" needs a list \"arcs\" of two arcs")?;
                let arcs = [arc_key(&sides[0])?, arc_key(&sides[1])?];
                if arcs[0].arc == arcs[1].arc {
                    return Err(format!(
                        "guard \"same_key\" pairs arc {:?} with itself",
                        arcs[0].arc
                    ));
                }
                Ok(Guard::SameKey { arcs })
            }
            "all_of" => {
                let guards = object
                    .get("guards")
                    .and_then(Value::as_array)
                    .filter(|guards| !guards.is_empty())
                    .ok_or("guard \"all_of\" needs a non-empty list \"guards\"")?;
                Ok(Guard::AllOf {
                    guards: guards.iter().map(Guard::read).collect::<Result<_, _>>()?,
                })
            }
            name => Ok(Guard::Function {
                name: name.to_owned(),
            }),
        }
    }
}

/// One side of a `same_key`: exactly `{"arc", "key"}`, each a string of
/// one character or more.
fn arc_key(side: &Value) -> Result<ArcKey, String> {
    let name = |member: &str| match side.get(member) {
        Some(Value::String(name)) if !name.is_empty() => Ok(name.clone()),
        _ => Err(format!(
            "each arc of guard \"same_key\" has a string {member:?} of one character or more"
        )),
    };
    match side.as_object() {
        Some(side) if side.len() == 2 => {}
        _ => return Err("each arc of guard \"same_key\" is {\"arc\", \"key\"}".into()),
    }
    Ok(ArcKey {
        arc: name("arc")?,
        key: name("key")?,
    })
}

/// A topology's guard is read as [`Guard::read`] reads one: one that does
/// not fit its function refuses the topology, as it does in the runners.
impl<'de> Deserialize<'de> for Guard {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        Guard::read(&value).map_err(de::Error::custom)
    }
}

/// A transition's binding function as the protocol writes it (§5.1, §13.5),
/// in a filter's shape: `{"function": "as_much_as_fits", "arc": "parcels",
/// "least": 1, "most": {"parameter": "load"}}`, the least and the most only
/// where given; `{"function": "declaration_order", "arcs": ["a", "b"]}` and
/// `even_shares` alike, `[]` naming none, so every arc of all; and a
/// designer's by its name alone, `{"function": "heaviest_two"}`.
///
/// Read as the runners read one, strictly (see [`BindingFunction::read`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BindingFunction(pub(crate) BindingSummary);

impl BindingFunction {
    /// Reads a binding function as the runners read one: an object whose
    /// `function` is a string of one character or more, a member given as
    /// `null` being absent (§2). `as_much_as_fits` has `arc`, a name, and
    /// perhaps `least`, a whole number of 0 or more, and `most`, one of 1 or
    /// more, each a net parameter by its name instead; `declaration_order`
    /// and `even_shares` have `arcs` alone, a list of names, perhaps empty;
    /// any other function is a designer's, with nothing beside its name.
    ///
    /// # Errors
    ///
    /// What is wrong with the shape.
    pub(crate) fn read(value: &Value) -> Result<Self, String> {
        let Value::Object(object) = value else {
            return Err("a binding function is an object".into());
        };
        let member = |name: &str| object.get(name).filter(|member| !member.is_null());
        let function = match member("function") {
            None => return Err("a binding function has a \"function\"".into()),
            Some(Value::String(function)) if !function.is_empty() => function.as_str(),
            Some(_) => {
                return Err(
                    "a binding function's \"function\" is a string of one character or more".into(),
                );
            }
        };
        let (required, optional): (&[&str], &[&str]) = match function {
            "as_much_as_fits" => (&["arc"], &["least", "most"]),
            "declaration_order" | "even_shares" => (&["arcs"], &[]),
            _ => (&[], &[]),
        };
        if let Some((unknown, _)) = object.iter().find(|(name, member)| {
            !member.is_null()
                && *name != "function"
                && !required.contains(&name.as_str())
                && !optional.contains(&name.as_str())
        }) {
            return Err(format!("binding function {function:?} has no {unknown:?}"));
        }
        let name = |value: &Value| match value {
            Value::String(name) if !name.is_empty() => Some(name.clone()),
            _ => None,
        };
        let arcs = || {
            member("arcs")
                .and_then(Value::as_array)
                .and_then(|arcs| arcs.iter().map(name).collect::<Option<Vec<String>>>())
                .ok_or_else(|| {
                    format!(
                        "binding function {function:?} needs \"arcs\", a list of names, each of \
                         one character or more"
                    )
                })
        };
        let bound = |which: &str, lowest: u32| {
            member(which)
                .map(|given| binding_bound(given, which, lowest))
                .transpose()
        };
        Ok(BindingFunction(match function {
            "as_much_as_fits" => BindingSummary::AsMuchAsFits {
                arc: member("arc").and_then(name).ok_or(
                    "binding function \"as_much_as_fits\" needs an \"arc\", a string of one \
                     character or more",
                )?,
                least: bound("least", 0)?,
                most: bound("most", 1)?,
            },
            "declaration_order" => BindingSummary::DeclarationOrder { arcs: arcs()? },
            "even_shares" => BindingSummary::EvenShares { arcs: arcs()? },
            designers => BindingSummary::Function {
                name: designers.to_owned(),
            },
        }))
    }
}

/// A bound of `as_much_as_fits`, its `least` or `most`, named `which`:
/// `{"parameter": "<name>"}` alone, or a whole number of `lowest` or more.
fn binding_bound(
    given: &Value,
    which: &str,
    lowest: u32,
) -> Result<petritype::BindingBound, String> {
    let parameter = given
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get("parameter"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(|name| petritype::BindingBound::Parameter(name.to_owned()));
    let number = given
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .filter(|number| *number >= lowest)
        .map(petritype::BindingBound::Number);
    parameter.or(number).ok_or_else(|| {
        format!(
            "binding function \"as_much_as_fits\" has a {which:?} that is a whole number, \
             {lowest} or more, or {{\"parameter\": \"<name>\"}}, not {given}"
        )
    })
}

/// A topology's binding function is read as [`BindingFunction::read`] reads
/// one: one that does not fit its function refuses the topology, as it does
/// in the runners.
impl<'de> Deserialize<'de> for BindingFunction {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        BindingFunction::read(&value).map_err(de::Error::custom)
    }
}

/// Reads a transition's `placement_function` as the runners read one: its
/// name alone, `{"function": "interleave"}`, a string of one character or
/// more. Anything else, a member beside it among them, refuses the
/// topology; a `placement_function` of `null` is none.
fn placement_function<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let Some(value) = Option::<Value>::deserialize(deserializer)? else {
        return Ok(None);
    };
    let Value::Object(object) = &value else {
        return Err(de::Error::custom(format!(
            "a placement function is an object, its name alone as \"function\", not {value}"
        )));
    };
    let name = match object.get("function") {
        Some(Value::String(name)) if !name.is_empty() => name,
        _ => {
            return Err(de::Error::custom(format!(
                "a placement function has its name, a string of one character or more, as \
                 \"function\", not {value}"
            )));
        }
    };
    if let Some(other) = object.keys().find(|member| *member != "function") {
        return Err(de::Error::custom(format!(
            "placement function {name:?} is its name alone, with no {other:?}"
        )));
    }
    Ok(Some(name.clone()))
}

/// A JSON value as a key value: a string, an integer that fits an `i64`, a
/// boolean, or a finite number with a fraction (protocol §13.1); `None`
/// for anything else, an integer too large for an `i64` among them.
pub(crate) fn key_value(value: &Value) -> Option<KeyValue> {
    match value {
        Value::String(text) => Some(KeyValue::Str(text.clone())),
        Value::Number(number) if number.is_f64() => number
            .as_f64()
            .filter(|fraction| fraction.is_finite())
            .map(KeyValue::Float),
        Value::Number(number) => number.as_i64().map(KeyValue::Int),
        Value::Bool(flag) => Some(KeyValue::Bool(*flag)),
        _ => None,
    }
}

/// A key value as the JSON value it is on the wire: a number with a
/// fraction as a JSON number (`null` for one that is not finite, which no
/// token's key is).
pub(crate) fn key_value_json(value: &KeyValue) -> Value {
    match value {
        KeyValue::Str(text) => Value::String(text.clone()),
        KeyValue::Int(number) => Value::from(*number),
        KeyValue::Bool(flag) => Value::Bool(*flag),
        KeyValue::Float(number) => Value::from(*number),
    }
}

/// A token's keys, `{name: value}`, keeping the values a key may have and
/// dropping any other with its key; anything but an object is no keys.
fn keys_from(value: Option<Value>) -> Option<BTreeMap<String, KeyValue>> {
    let Value::Object(map) = value? else {
        return None;
    };
    Some(
        map.into_iter()
            .filter_map(|(name, value)| Some((name, key_value(&value)?)))
            .collect(),
    )
}

/// Reads a token's `keys` leniently (see [`keys_from`]).
fn keys<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<BTreeMap<String, KeyValue>>, D::Error> {
    Ok(keys_from(Option::<Value>::deserialize(deserializer)?))
}

/// How an entry names a place (protocol §7.1, §12.7): a place of the net's
/// own by its name, or a port of one of its subnet places by the pair of
/// that subnet place and the port's own name, never by a combined name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PlaceName {
    /// The place's name, or for a port its subnet place's.
    pub(crate) place: String,
    /// For a port, its own name, unique among its subnet place's ports.
    pub(crate) port: Option<String>,
}

impl PlaceName {
    /// A place of the net's own.
    pub(crate) fn own(place: impl Into<String>) -> Self {
        Self {
            place: place.into(),
            port: None,
        }
    }

    /// The port `port` of the subnet place `place`.
    pub(crate) fn port(place: impl Into<String>, port: impl Into<String>) -> Self {
        Self {
            place: place.into(),
            port: Some(port.into()),
        }
    }

    /// The name a notification gives as `place` and `port?`.
    pub(crate) fn of(place: &str, port: Option<&str>) -> Self {
        Self {
            place: place.to_string(),
            port: port.map(str::to_string),
        }
    }

    /// As the wire writes it in a filter's `places`: the name, or the pair
    /// as an object.
    pub(crate) fn json(&self) -> Value {
        match &self.port {
            None => Value::String(self.place.clone()),
            Some(port) => serde_json::json!({ "place": self.place, "port": port }),
        }
    }
}

impl fmt::Display for PlaceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.port {
            None => write!(f, "{:?}", self.place),
            Some(port) => write!(f, "port {port:?} of {:?}", self.place),
        }
    }
}

/// A `path` value as a list of steps (protocol §12.1), or `None`, with a
/// warning, for one that does not read: a viewer shows a path and names
/// every inner net by its nested id, so a path it cannot read is one it
/// does not know rather than a state it cannot read.
fn path_from(value: Value) -> Option<Vec<PathStep>> {
    match serde_json::from_value::<Vec<PathStep>>(value.clone()) {
        Ok(path) => Some(path),
        Err(error) => {
            warned!("ignored a path that could not be read ({error}): {value}");
            None
        }
    }
}

/// Reads a `path` that is always there, leniently (see [`path_from`]):
/// one that is absent or does not read is empty.
fn path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<PathStep>, D::Error> {
    Ok(Option::<Value>::deserialize(deserializer)?
        .and_then(path_from)
        .unwrap_or_default())
}

/// Reads an optional `path` leniently (see [`path_from`]): one that does
/// not read is absent.
fn some_path<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<PathStep>>, D::Error> {
    Ok(Option::<Value>::deserialize(deserializer)?.and_then(path_from))
}

/// Reads a list of key values leniently, dropping any other value.
fn key_values<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<KeyValue>>, D::Error> {
    Ok(Option::<Vec<Value>>::deserialize(deserializer)?
        .map(|values| values.iter().filter_map(key_value).collect()))
}

/// One transition's state (protocol §5.2).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct TransitionState {
    /// The switch.
    pub(crate) switched_on: bool,
    /// Whether it is enabled: its arcs, guard and switch would let it fire.
    pub(crate) enabled: bool,
    /// Its firings reserved and not launched, in the order reserved, each
    /// with its reservation and its tokens; empty when none is.
    pub(crate) reserved: Vec<ReservedFiring>,
    /// Its firings in flight, oldest first, each with its launch and its
    /// tokens; empty when none is.
    pub(crate) in_flight: Vec<InFlightFiring>,
    /// Its firings between tries, in the order first launched, each shaped
    /// as one in flight with its `try_number`, the tries made so far, and
    /// its `next_try_at`; empty when none is.
    pub(crate) between_tries: Vec<BetweenTriesFiring>,
    /// How many more of its firings could start now.
    pub(crate) enabling_degree: u32,
    /// Whether it is enabled with degree 0, every token it fits in use.
    pub(crate) waiting_for_free_token: bool,
    /// Whether it is firable: enabled, and held back by no transition of
    /// higher priority that is firable or in flight.
    pub(crate) firable: bool,
    /// Whether it is firable, its tokens free, and its transition function
    /// does not fit the thread limit.
    pub(crate) waiting_for_thread: bool,
    /// Its firings since load or reset.
    #[serde(deserialize_with = "counts")]
    pub(crate) counts: Counts,
    /// The priority of its oldest binding; absent when it has no binding,
    /// or its priority function failed.
    #[serde(default)]
    pub(crate) priority: Option<f64>,
    /// What holds it back by priority, as the library names it; absent
    /// when nothing does.
    #[serde(default)]
    pub(crate) outranked_by: Option<OutrankedBy>,
    /// Whether its guard or a filter failed as its enabling was worked
    /// out, which tells it not enabled: written only while it did.
    #[serde(default)]
    pub(crate) enabling_failed: bool,
    /// Whether its priority function failed.
    #[serde(default)]
    pub(crate) priority_failed: bool,
    /// For a timed transition enabled, since when it has been: the start
    /// its due instant is worked out from.
    #[serde(default)]
    pub(crate) enabled_since: Option<String>,
    /// For a timed transition enabled, the instant it is due, from which
    /// it is firable, priority allowing.
    #[serde(default)]
    pub(crate) due: Option<String>,
    /// Whether its timing failed.
    #[serde(default)]
    pub(crate) timing_failed: bool,
    /// The limit that alone keeps it from being enabled, when it has the
    /// tokens for a firing; absent otherwise.
    #[serde(default)]
    pub(crate) held_back: Option<HeldBack>,
}

/// Why a transition that has the tokens for a firing is not enabled, when
/// a place's limit alone keeps it so (protocol §5.2): which limit, the
/// transition's arc whose limit it is, and the place, named as in a
/// [`RoomReserved`]. No numbers: the marking and the topology hold them.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct HeldBack {
    /// `"minimum"` or `"room"`; a word this version does not know reads.
    pub(crate) limit: String,
    /// The transition's arc whose limit it is.
    pub(crate) arc: String,
    /// The place, or the subnet place of a port.
    pub(crate) place: String,
    /// The port of the subnet place `place`.
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// The nested id of the net a token carries that the place is in.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
}

/// The room a firing reserved or in flight holds in one place for the
/// tokens it may produce there, beyond those it has out of it (protocol
/// §5.2, §7.1): a place of the firing's own net named as an arc names its
/// place, or one of a net a token it took carries, by that net's
/// `nested_id` and the place's name there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct RoomReserved {
    /// The place, or the subnet place of a port.
    pub(crate) place: String,
    /// The port of the subnet place `place`.
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// The nested id of the net a token carries that the place is in.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
    /// The room.
    pub(crate) room: u32,
}

/// An arc of every token that took fewer tokens than its filter accepted,
/// held to them by a place's limit (protocol §5.2, §7.1): how many it
/// left, and the place whose limit it was, named as in a [`RoomReserved`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct LeftBehind {
    /// The input arc.
    pub(crate) arc: String,
    /// How many tokens its filter accepted that it left in its place.
    pub(crate) left: u32,
    /// The place, or the subnet place of a port.
    pub(crate) place: String,
    /// The port of the subnet place `place`.
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// The nested id of the net a token carries that the place is in.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
    /// `"minimum"` or `"room"`; a word this version does not know reads.
    pub(crate) limit: String,
}

/// One firing in flight, in its transition's state (protocol §5.2).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct InFlightFiring {
    /// The firing's id, as its `launched` gave it.
    pub(crate) firing: u64,
    /// When it was launched.
    pub(crate) launched_at: String,
    /// For a firing of a timed transition, the due instant it was chosen
    /// for.
    #[serde(default)]
    pub(crate) due_at: Option<String>,
    /// Its net-time deadline, where its transition declares one.
    #[serde(default)]
    pub(crate) deadline_at: Option<String>,
    /// Every token it took or reads that the connection's filter keeps, in
    /// arc order, each with its whole token entry.
    pub(crate) tokens: Vec<InFlightToken>,
    /// The room it holds; absent, and so empty, where it holds none.
    #[serde(default)]
    pub(crate) room_reserved: Vec<RoomReserved>,
    /// What a place's limit held its arcs of every token to; absent, and
    /// so empty, where it held none.
    #[serde(default)]
    pub(crate) left_behind: Vec<LeftBehind>,
    /// The number of its try in flight, where above 1; `launched_at` is
    /// its first try's all the same.
    #[serde(default)]
    pub(crate) try_number: Option<u32>,
    /// Whether its cancel was asked and it has not ended: `true` on the
    /// wire once it was, the key absent otherwise. It ends as cancelled, so
    /// that its deadline and its next try are due nowhere (protocol §6.3).
    #[serde(default)]
    pub(crate) cancel_asked: bool,
    /// On a batch firing, how many times it does its transition; absent
    /// on any other.
    #[serde(default)]
    pub(crate) times: Option<u32>,
}

/// One firing between tries, in its transition's state (protocol §5.2):
/// shaped as one in flight, with the tries made so far and when the next
/// is due, both always written.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct BetweenTriesFiring {
    /// The firing, as an `in_flight` entry gives it.
    #[serde(flatten)]
    pub(crate) firing: InFlightFiring,
    /// The tries made so far: 1 after the first failed.
    pub(crate) try_number: u32,
    /// When its next try is due, on the net's clock.
    pub(crate) next_try_at: String,
}

/// One firing reserved, in its transition's state (protocol §5.2): shaped
/// as one in flight, with when it was reserved.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct ReservedFiring {
    /// The firing's id, as its `reserved` gave it.
    pub(crate) firing: u64,
    /// When it was reserved.
    pub(crate) reserved_at: String,
    /// For a firing of a timed transition, the due instant it was chosen
    /// for.
    #[serde(default)]
    pub(crate) due_at: Option<String>,
    /// Every token it took or reads that the connection's filter keeps, in
    /// arc order, each with its whole token entry.
    pub(crate) tokens: Vec<InFlightToken>,
    /// The room it holds, from its reservation; absent, and so empty,
    /// where it holds none.
    #[serde(default)]
    pub(crate) room_reserved: Vec<RoomReserved>,
    /// What a place's limit held its arcs of every token to; absent, and
    /// so empty, where it held none.
    #[serde(default)]
    pub(crate) left_behind: Vec<LeftBehind>,
    /// Whether its cancel was asked and it has not ended: `true` on the
    /// wire once it was, the key absent otherwise. It is never launched.
    #[serde(default)]
    pub(crate) cancel_asked: bool,
    /// On a batch firing, how many times it does its transition; absent
    /// on any other.
    #[serde(default)]
    pub(crate) times: Option<u32>,
}

/// One token of a firing in flight: its arc, its place and what the arc
/// does, as a `launched` lists them, and its whole token entry, a token
/// taken as well as one read.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct InFlightToken {
    /// The input arc that took or reads it, by its name.
    arc: String,
    /// The place it was taken from or is read in.
    place: String,
    /// The port of the subnet place `place`, for a port place.
    #[serde(default)]
    port: Option<String>,
    /// What the arc does.
    #[serde(deserialize_with = "does")]
    does: Does,
    /// The token's entry.
    #[serde(flatten)]
    pub(crate) token: Token,
}

impl InFlightToken {
    /// The token as a `launched` lists it.
    pub(crate) fn firing_token(&self) -> FiringToken {
        FiringToken {
            arc: self.arc.clone(),
            place: PlaceName::of(&self.place, self.port.as_deref()),
            id: self.token.id.clone(),
            does: self.does,
        }
    }
}

/// What holds back an enabled transition by priority (protocol §5.2): the
/// transition the `outranked` refusal names, its priority, and the firing
/// in flight when what outranks is one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct OutrankedBy {
    /// The transition of higher priority.
    pub(crate) transition: String,
    /// That priority.
    pub(crate) priority: f64,
    /// The firing in flight that outranks, when it is a firing.
    #[serde(default)]
    pub(crate) firing: Option<u64>,
}

/// A firing that holds a token or a net (protocol §5.3, §12.3): reserved,
/// in flight, or abandoned, its function not returned.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
pub(crate) struct Holder {
    /// The firing's id, in the net it is a firing of.
    pub(crate) firing: u64,
    /// Its transition's name, in that net.
    pub(crate) transition: String,
    /// That net's nested id, when it is not the loaded net.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
    /// Whether the firing is reserved and waits for its launch: `true` on
    /// the wire while it is, the key absent otherwise.
    #[serde(default)]
    pub(crate) reserved: bool,
    /// Whether the firing is between tries: `true` on the wire while it
    /// is, the key absent otherwise.
    #[serde(default)]
    pub(crate) between_tries: bool,
    /// Whether its cancel was asked and it has not ended: `true` on the
    /// wire once it was, the key absent otherwise.
    #[serde(default)]
    pub(crate) cancel_asked: bool,
}

/// One place of a held net whose room changed (protocol §7.1): its new
/// `coming`, the room its holder reserved there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct HeldPlace {
    /// The place, by its name in the held net.
    pub(crate) place: String,
    /// How many tokens are coming to it now.
    pub(crate) coming: u32,
}

/// What an `enabled` notification tells of one transition (protocol §7.2):
/// its enabling degree, whether it waits for a free token, whether it is
/// firable, whether it waits for a thread, what outranks it, whether its
/// guard or a filter failed, whether its priority function failed and, for
/// a timed one, since when it has been
/// enabled, when it is due and whether its timing failed, under a
/// transition's state's names (§5.2). Enabled while either of the first
/// two is said.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub(crate) struct Enabling {
    /// How many more of its firings could start now.
    pub(crate) enabling_degree: u32,
    /// Whether it is enabled with degree 0, every token it fits in use.
    pub(crate) waiting_for_free_token: bool,
    /// Whether it is firable.
    pub(crate) firable: bool,
    /// Whether it is firable, its tokens free, and its transition function
    /// does not fit the thread limit.
    pub(crate) waiting_for_thread: bool,
    /// What holds it back by priority; absent when nothing does.
    #[serde(default)]
    pub(crate) outranked_by: Option<OutrankedBy>,
    /// Whether its guard or a filter failed as its enabling was worked
    /// out, which tells it not enabled: written only while it did.
    #[serde(default)]
    pub(crate) enabling_failed: bool,
    /// Whether its priority function failed.
    #[serde(default)]
    pub(crate) priority_failed: bool,
    /// For a timed transition enabled, since when it has been.
    #[serde(default)]
    pub(crate) enabled_since: Option<String>,
    /// For a timed transition enabled, when it is due.
    #[serde(default)]
    pub(crate) due: Option<String>,
    /// Whether its timing failed.
    #[serde(default)]
    pub(crate) timing_failed: bool,
    /// The limit that alone keeps it from being enabled; absent when none
    /// does.
    #[serde(default)]
    pub(crate) held_back: Option<HeldBack>,
}

/// What a net waits for (protocol §5 `waiting`), as a state, an `idle` or
/// an `execution_stopped` tells it: the kind, the words for people, and the
/// fields its kind carries, from which the status line is composed
/// ([`Told::of_wire`](crate::marked::Told::of_wire)); nothing is read from
/// the words. Read through [`checked`]: a wait that lacks a field its kind
/// always carries is refused, naming the field, with the message that
/// carries it (DESIGN §4.1). A kind, or a word of `what`, `use` or a
/// holder's `state`, that this version does not know, and a path or an
/// instant that does not read, leave the words to be shown as they are.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub(crate) struct Waiting {
    /// `"launch"`, `"clock"`, `"switch"`, `"free_token"` or `"held"`.
    pub(crate) kind: String,
    /// The runtime's own words, which end where it is.
    pub(crate) words: String,
    /// For a launch, a switch, and a try or a deadline on the clock, the
    /// firing.
    #[serde(default)]
    pub(crate) firing: Option<u64>,
    /// The transition, by its name in its net; for every kind but `held`.
    #[serde(default)]
    pub(crate) transition: Option<String>,
    /// The way down to the net it is about; absent for the loaded net.
    #[serde(default)]
    pub(crate) path: Option<Value>,
    /// For the clock, the instant.
    #[serde(default)]
    pub(crate) at: Option<String>,
    /// For the clock, what is due then: `"fire"`, `"recheck"`, `"try"` or
    /// `"deadline"`.
    #[serde(default)]
    pub(crate) what: Option<String>,
    /// For the clock, whether it is the deadline of a firing between tries
    /// whose transition is switched off.
    #[serde(default)]
    pub(crate) switched_off: Option<bool>,
    /// For a launch, what the net waits for on the clock beside it; absent
    /// where nothing is.
    #[serde(default)]
    pub(crate) clock: Option<Box<Waiting>>,
    /// For a free token and a net held still, the token; absent of kind
    /// `held` where the net inside whose state it is, at `path`, is itself
    /// held.
    #[serde(default)]
    pub(crate) token: Option<WaitingToken>,
    /// For a free token, what the transition would do with it: `"take"`,
    /// `"read"`, `"handed"` or `"at_place"`.
    #[serde(default, rename = "use")]
    pub(crate) token_use: Option<String>,
    /// For a free token and a net held still, the firing that holds the
    /// token; for the clock, the firing that holds the net something has
    /// come due in, absent where none does.
    #[serde(default)]
    pub(crate) holder: Option<WaitingHolder>,
}

/// A token a wait names (protocol §5 `waiting`): `{place, port?, id}`, a
/// port's by its subnet place and its name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct WaitingToken {
    /// The place, or the subnet place whose port it is.
    pub(crate) place: String,
    /// The port, for a token at one.
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// Its id, a string.
    pub(crate) id: String,
}

/// The firing that holds a token a wait names, or the net something due is
/// in (protocol §5 `waiting`):
/// `{firing?, transition, path?, nested_id?, state}`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct WaitingHolder {
    /// The firing, where one is listed.
    #[serde(default)]
    pub(crate) firing: Option<u64>,
    /// Its transition, by its name in its net.
    pub(crate) transition: String,
    /// The way down to its net; absent for the loaded net.
    #[serde(default)]
    pub(crate) path: Option<Value>,
    /// How it holds the token: `"reads"`, `"keeps"`, `"in_flight"`,
    /// `"reserved"` or `"between_tries"`.
    pub(crate) state: String,
}

impl Waiting {
    /// The field this wait lacks that the protocol always sends with its
    /// kind, or with the clock beside a launch, or `None`; a kind this
    /// version does not know needs none.
    fn lacks(&self) -> Option<String> {
        let kind = self.kind.as_str();
        let has = |field: &'static str, present: bool| (!present).then_some(field);
        let missing = match kind {
            "launch" | "switch" => has("firing", self.firing.is_some())
                .or_else(|| has("transition", self.transition.is_some())),
            "clock" => has("at", self.at.is_some())
                .or_else(|| has("what", self.what.is_some()))
                .or_else(|| has("transition", self.transition.is_some()))
                .or_else(|| has("switched_off", self.switched_off.is_some())),
            "free_token" => has("transition", self.transition.is_some())
                .or_else(|| has("token", self.token.is_some()))
                .or_else(|| has("use", self.token_use.is_some()))
                .or_else(|| has("holder", self.holder.is_some())),
            // Its `token` is left out where the net the wait is of is itself
            // held.
            "held" => has("holder", self.holder.is_some()),
            _ => None,
        };
        if let Some(field) = missing {
            return Some(format!(
                "missing field `{field}` of a wait, which the protocol always sends with \
                 `kind: {kind:?}`"
            ));
        }
        // A try or a deadline is a firing's.
        if let Some(what @ ("try" | "deadline")) = self.what.as_deref()
            && kind == "clock"
            && self.firing.is_none()
        {
            return Some(format!(
                "missing field `firing` of a wait, which the protocol always sends with \
                 `what: {what:?}`"
            ));
        }
        self.clock.as_deref().and_then(Waiting::lacks)
    }
}

/// Reads a wait ([`Waiting`]), refusing one that lacks a field its kind
/// always carries, naming the field ([`Waiting::lacks`]); `null` as none.
fn checked<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Waiting>, D::Error> {
    let waiting = Option::<Waiting>::deserialize(deserializer)?;
    match waiting.as_ref().and_then(Waiting::lacks) {
        Some(why) => Err(de::Error::custom(why)),
        None => Ok(waiting),
    }
}

/// [`checked`], boxed, for a notification, which a wait would make large.
fn checked_boxed<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Box<Waiting>>, D::Error> {
    checked(deserializer).map(|waiting| waiting.map(Box::new))
}

/// The loaded net's thread limit (protocol §5, §6.3): how many threads the
/// calls may use at once, what the calls in flight on threads use, counted
/// over the loaded net and every net inside it, and whether the system
/// refuses a thread in that tree.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct ThreadLimit {
    /// The thread limit `load` set.
    pub(crate) limit: u64,
    /// What is in use, as `[per_thread, count]` pairs in ascending
    /// `per_thread`, each with `count` above 0; empty when no call is on a
    /// thread.
    pub(crate) in_use: Vec<(u64, u64)>,
    /// Whether the system refuses a thread: written `true` while it does,
    /// and left out otherwise ([`only_true`]).
    #[serde(default, deserialize_with = "only_true")]
    pub(crate) refused: bool,
}

/// Reads a field the protocol writes only as `true` and leaves out
/// otherwise, refusing `false`, as both runners refuse it.
fn only_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    if bool::deserialize(deserializer)? {
        Ok(true)
    } else {
        Err(de::Error::custom(
            "`refused: false`, which the protocol never writes: `refused` is `true` or left out",
        ))
    }
}

impl Enabling {
    /// Whether the transition is enabled: it could start a firing, or it
    /// waits for a free token to.
    pub(crate) fn enabled(&self) -> bool {
        self.enabling_degree > 0 || self.waiting_for_free_token
    }
}

/// A `launched`'s `launch_value` (protocol §7.1) as the core's control
/// value: a boolean, a number or a text; anything else reads as none.
pub(crate) fn launch_value(value: &Value) -> petritype::control::Value {
    use petritype::control::Value as Launch;
    match value {
        Value::Bool(on) => Launch::Bool(*on),
        Value::Number(number) => number.as_f64().map_or(Launch::None, Launch::Number),
        Value::String(text) => Launch::Text(text.clone()),
        _ => Launch::None,
    }
}

/// Reads a `counts` object (protocol §5.2, §5.4) as the core's [`Counts`],
/// refused without any one of the four.
fn counts<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Counts, D::Error> {
    #[derive(Deserialize)]
    struct Told {
        reserved: u64,
        launched: u64,
        landed: u64,
        failed: u64,
    }
    let told = Told::deserialize(deserializer)?;
    Ok(Counts {
        reserved: told.reserved,
        launched: told.launched,
        landed: told.landed,
        failed: told.failed,
    })
}

/// The tokens of every place (protocol §5.3).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub(crate) struct Marking {
    /// By place name, each with the fields the protocol always sends for
    /// it ([`marking_in_full`]).
    #[serde(deserialize_with = "marking_in_full")]
    pub(crate) places: BTreeMap<String, PlaceMarking>,
}

/// Reads a marking's `places`, refusing an entry that lacks a field the
/// protocol always sends for it (§5.3, §12.7): a place's `count` and
/// `tokens`, and a subnet place's `ports`, each port's with its `count` and
/// `tokens`.
fn marking_in_full<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, PlaceMarking>, D::Error> {
    let entries = BTreeMap::<String, Value>::deserialize(deserializer)?;
    if let Some(why) = entries
        .iter()
        .find_map(|(name, entry)| marking_lacks(name, entry))
    {
        return Err(de::Error::custom(why));
    }
    entries
        .into_iter()
        .map(|(name, entry)| {
            Ok((
                name,
                serde_json::from_value(entry).map_err(de::Error::custom)?,
            ))
        })
        .collect()
}

/// The field the marking of the place `name` lacks that the protocol always
/// sends there, or `None`.
fn marking_lacks(name: &str, entry: &Value) -> Option<String> {
    let missing = |field: &str| {
        Some(format!(
            "missing field `{field}` on the marking of place {name:?}, which the protocol \
             always sends there"
        ))
    };
    if entry.get("subnet").is_some() {
        let Some(ports) = entry.get("ports") else {
            return missing("ports");
        };
        return ports
            .as_object()
            .into_iter()
            .flatten()
            .find_map(|(port, entry)| marking_lacks(port, entry));
    }
    ["count", "tokens"]
        .into_iter()
        .find(|field| entry.get(field).is_none())
        .and_then(missing)
}

/// One place's tokens: the true count and the oldest ones. A subnet place's
/// entry is instead its subnet and its ports' tokens (§12.7).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub(crate) struct PlaceMarking {
    /// How many tokens the place holds.
    #[serde(default)]
    pub(crate) count: usize,
    /// The oldest, capped.
    #[serde(default)]
    pub(crate) tokens: Vec<Token>,
    /// How many of them a connection's filter lets through, while one is
    /// set (§13.4); the tokens are then only those.
    #[serde(default)]
    pub(crate) matching: Option<usize>,
    /// For a place that declares a capacity, the tokens firings reserved
    /// or in flight took from it (§5.3); absent for any other place.
    #[serde(default)]
    pub(crate) out: Option<u32>,
    /// For a place that declares a capacity, the room firings reserved or
    /// in flight hold in it beyond their tokens out of it (§5.3); absent
    /// for any other place.
    #[serde(default)]
    pub(crate) coming: Option<u32>,
    /// For a subnet place, its subnet as a token's net is listed, without
    /// `name`: its nested id, path, template and the count of tokens
    /// inside, its ports included.
    #[serde(default)]
    pub(crate) subnet: Option<NetRef>,
    /// For a subnet place, each port's count and tokens by the port's name,
    /// as a place's are given.
    #[serde(default)]
    pub(crate) ports: BTreeMap<String, PlaceMarking>,
}

/// A token on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[allow(dead_code)]
pub(crate) struct Token {
    /// A decimal id.
    pub(crate) id: String,
    /// Short display text.
    pub(crate) label: String,
    /// A CSS hex colour.
    #[serde(default)]
    pub(crate) fill: Option<String>,
    /// Only when it differs from the place's.
    #[serde(default)]
    pub(crate) type_name: Option<String>,
    /// The nets it holds, only when it holds some (protocol §12.2).
    #[serde(default)]
    pub(crate) nets: Option<Vec<NetRef>>,
    /// Its keys, only when its place declares some (protocol §13.1).
    #[serde(default, deserialize_with = "keys")]
    pub(crate) keys: Option<BTreeMap<String, KeyValue>>,
    /// The firings that hold it, oldest first; empty when it is free.
    #[serde(default)]
    pub(crate) held_by: Vec<Holder>,
}

/// One net a token holds, as a token entry lists it (protocol §12.2).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub(crate) struct NetRef {
    /// Its name within the token: `""` for a token that is a net.
    #[serde(default)]
    pub(crate) name: String,
    /// Its nested id: opaque, compared as a string, stable while the token
    /// moves (§12.1).
    pub(crate) nested_id: String,
    /// Its path as the marking stood when it was listed, a list of steps
    /// (§12.1); empty when unreadable.
    #[serde(deserialize_with = "path")]
    pub(crate) path: Vec<PathStep>,
    /// The template that built it, when the runtime knows one.
    #[serde(default)]
    pub(crate) template: Option<String>,
    /// Its own marking stamp, which its `count` is as of: which of its
    /// lines the count has in it, and whether what a reader holds of the
    /// net is older.
    pub(crate) marking_stamp: u64,
    /// How many tokens it holds over all its places: a hint, read with the
    /// outer state.
    pub(crate) count: usize,
}

impl NetRef {
    /// Counts a line of the net that brought it to `stamp` and moved its
    /// count by `delta`, unless the entry is as of that stamp or a later
    /// one, and so has it already; whether it counted.
    pub(crate) fn count_line(&mut self, stamp: u64, delta: isize) -> bool {
        if stamp <= self.marking_stamp {
            return false;
        }
        self.marking_stamp = stamp;
        self.count = self.count.saturating_add_signed(delta);
        true
    }

    /// Takes the count of `other`, an entry of the same net, where that is
    /// as of a later stamp.
    pub(crate) fn no_older_than(&mut self, other: &NetRef) {
        if other.nested_id == self.nested_id && other.marking_stamp > self.marking_stamp {
            self.marking_stamp = other.marking_stamp;
            self.count = other.count;
        }
    }
}

/// The runner's firing statistics (protocol §5.4).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[allow(dead_code)]
pub(crate) struct Progress {
    /// The net's firings since load or reset, its own transitions' added
    /// up.
    #[serde(deserialize_with = "counts")]
    pub(crate) counts: Counts,
    /// The net's own transition whose firing landed most recently.
    #[serde(deserialize_with = "present")]
    pub(crate) last_landed: Option<String>,
    /// When the last firing landed.
    #[serde(deserialize_with = "present")]
    pub(crate) last_progress_at: Option<String>,
}

/// A firing whose function the engine abandoned has not returned, as a
/// state lists it (protocol §5, §6.3).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct AbandonedFiring {
    /// The firing's id.
    pub(crate) firing: u64,
    /// Its transition's name.
    pub(crate) transition: String,
    /// The generation it belongs to, when that is an earlier one than the
    /// state's: a `reset` or `load` cancelled it while its function ran.
    #[serde(default)]
    pub(crate) generation: Option<u64>,
    /// Why it was abandoned: `timed_out`, `deadline_passed` or `cancelled`.
    pub(crate) kind: String,
    /// When its firing was launched.
    pub(crate) launched_at: String,
}

/// The answer to `get_place_tokens`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[allow(dead_code)]
pub(crate) struct PlaceTokens {
    /// The place asked for, or for a port its subnet place.
    pub(crate) place: String,
    /// The port asked for, of the subnet place `place` (§12.7).
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// The marking stamp the page reflects.
    pub(crate) marking_stamp: u64,
    /// The true count.
    pub(crate) count: usize,
    /// Where the page starts.
    pub(crate) offset: usize,
    /// The page size used.
    pub(crate) limit: usize,
    /// The page.
    pub(crate) tokens: Vec<Token>,
    /// How many tokens of the place a connection's filter lets through,
    /// while one is set (§13.4).
    #[serde(default)]
    pub(crate) matching: Option<usize>,
    /// Whether tokens follow it.
    pub(crate) has_more: bool,
    /// The inner net's path, for a page of an inner net.
    #[serde(default, deserialize_with = "some_path")]
    pub(crate) path: Option<Vec<PathStep>>,
    /// The inner net's nested id, for a page of an inner net.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
}

/// The answer to `get_token` (protocol §6.5).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct TokenValue {
    /// The id asked for.
    #[allow(dead_code)]
    pub(crate) id: String,
    /// The place holding it.
    #[allow(dead_code)]
    pub(crate) place: String,
    /// Its type, as the runtime spells it.
    #[serde(deserialize_with = "present")]
    #[allow(dead_code)]
    pub(crate) type_name: Option<String>,
    /// The marking stamp of the net the token is in, which the answer is
    /// as of.
    pub(crate) marking_stamp: u64,
    /// `"json"` or `"text"`.
    pub(crate) kind: String,
    /// The value, for `kind: "json"`.
    #[serde(default)]
    pub(crate) value: Option<Value>,
    /// The full rendering, for `kind: "text"`.
    #[serde(default)]
    pub(crate) text: Option<String>,
    /// The inner net's nested id, for a token of an inner net.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) nested_id: Option<String>,
    /// The nets the token holds, only when it holds some (§12.2).
    #[serde(default)]
    pub(crate) nets: Option<Vec<NetRef>>,
    /// The firings that hold it, as a token entry gives them.
    #[serde(default)]
    pub(crate) held_by: Vec<Holder>,
}

/// The answer to `fire` or `step` (protocol §6.3), written at launch.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct FireResult {
    /// The firings it launched; empty when nothing could launch and nothing
    /// forbids launching.
    pub(crate) firings: Vec<AnsweredFiring>,
    /// The firings it reserved for transitions that wait for their launch,
    /// shaped as those under `firings`; absent when it reserved none.
    #[serde(default)]
    pub(crate) reserved: Vec<AnsweredFiring>,
    /// The marking stamp after the launches.
    #[allow(dead_code)]
    pub(crate) marking_stamp: u64,
}

/// One firing an answer names (protocol §6.3): its id and transition, the
/// inner net it is in, and its end when it had ended as the answer was
/// written.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct AnsweredFiring {
    /// The firing's id in its net.
    pub(crate) firing: u64,
    /// Its transition's name.
    pub(crate) transition: String,
    /// The inner net's path, when the firing is inside one (§12.3).
    #[serde(default, deserialize_with = "some_path")]
    pub(crate) path: Option<Vec<PathStep>>,
    /// The inner net's nested id, when the firing is inside one.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) nested_id: Option<String>,
    /// `"landed"` or `"failed"` when it had ended; absent while it is in
    /// flight.
    #[serde(default)]
    pub(crate) status: Option<String>,
    /// How it failed, with `status: "failed"`.
    #[serde(default)]
    pub(crate) kind: Option<String>,
    /// The error's text, with `status: "failed"`.
    #[serde(default)]
    pub(crate) error: Option<String>,
}

impl AnsweredFiring {
    /// Whether it is a firing of a net inside the loaded net.
    pub(crate) fn is_inside(&self) -> bool {
        self.path.as_ref().is_some_and(|path| !path.is_empty()) || self.nested_id.is_some()
    }
}

/// The answer to `press` (protocol §6.6).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct PressResult {
    /// `"pressed"` when the control applied something, `"nothing"` when it
    /// chose not to.
    pub(crate) status: String,
    /// Why nothing was done.
    #[serde(default)]
    pub(crate) reason: Option<String>,
    /// The firing a control that fires launched, as `fire` names it.
    #[serde(default)]
    pub(crate) firings: Option<Vec<AnsweredFiring>>,
    /// The firing a fire control reserved, its transition waiting for its
    /// launch, as `fire` names it: the press is answered `pressed` all the
    /// same, and nothing waits for the firing.
    #[serde(default)]
    pub(crate) reserved: Option<Vec<AnsweredFiring>>,
    /// The marking stamp after whatever it did.
    #[allow(dead_code)]
    pub(crate) marking_stamp: u64,
}

/// The answer to `query` (protocol §13.3).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct QueryResult {
    /// The marking stamp it reflects.
    pub(crate) marking_stamp: u64,
    /// How many tokens matched.
    pub(crate) count: usize,
    /// The first `token_limit` of them.
    pub(crate) matches: Vec<QueryMatch>,
}

/// One token a `query` found.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct QueryMatch {
    /// The place it is in, or for a port its subnet place.
    pub(crate) place: String,
    /// The port it is in, of the subnet place `place` (§12.7).
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// The token entry, keys included.
    pub(crate) token: Token,
    /// Its JSON value, where its place is serializable.
    #[serde(default)]
    pub(crate) json: Option<Value>,
}

/// The answer to `distinct` (protocol §13.3).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct DistinctResult {
    /// The marking stamp it reflects.
    #[allow(dead_code)]
    pub(crate) marking_stamp: u64,
    /// The key asked about.
    pub(crate) key: String,
    /// Its values, in order of first appearance.
    #[serde(deserialize_with = "key_values")]
    pub(crate) values: Option<Vec<KeyValue>>,
}

// ----- notifications ---------------------------------------------------------

/// A token a `launched` took or read (protocol §7.1):
/// `{"arc", "place", "port"?, "id", "does"}`, the place a name or, with
/// `port`, a port of that subnet place (§12.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FiringToken {
    /// The input arc that took or read it, by its name.
    pub(crate) arc: String,
    /// The place it is in.
    pub(crate) place: PlaceName,
    /// Its id.
    pub(crate) id: String,
    /// [`Does::Take`] for a token taken out of its place, [`Does::Read`]
    /// for one read where it lies.
    pub(crate) does: Does,
}

impl FiringToken {
    /// Whether the firing took it out of its place.
    pub(crate) fn taken(&self) -> bool {
        self.does == Does::Take
    }
}

impl<'de> Deserialize<'de> for FiringToken {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            arc: String,
            place: String,
            #[serde(default)]
            port: Option<String>,
            id: String,
            does: String,
        }
        let raw = Raw::deserialize(deserializer)?;
        let does = does_of::<D::Error>(&raw.does)?;
        Ok(FiringToken {
            arc: raw.arc,
            place: PlaceName::of(&raw.place, raw.port.as_deref()),
            id: raw.id,
            does,
        })
    }
}

/// What a token's arc does, `take` or `read`, or why not.
fn does_of<E: de::Error>(word: &str) -> Result<Does, E> {
    match word {
        "take" => Ok(Does::Take),
        "read" => Ok(Does::Read),
        other => Err(E::custom(format!(
            "a launched token's `does` is `take` or `read`, not {other:?}"
        ))),
    }
}

/// Reads a token's `does`, `take` or `read`.
fn does<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Does, D::Error> {
    does_of(&String::deserialize(deserializer)?)
}

/// A token a `failed` put back (protocol §7.1): `{"arc", "place",
/// "port"?, "id"}`, the arc the input arc that had taken it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PutBack {
    /// The input arc that had taken it, by its name.
    pub(crate) arc: String,
    /// The place it is back in.
    pub(crate) place: PlaceName,
    /// Its id.
    pub(crate) id: String,
}

impl<'de> Deserialize<'de> for PutBack {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            arc: String,
            place: String,
            #[serde(default)]
            port: Option<String>,
            id: String,
        }
        let raw = Raw::deserialize(deserializer)?;
        Ok(PutBack {
            arc: raw.arc,
            place: PlaceName::of(&raw.place, raw.port.as_deref()),
            id: raw.id,
        })
    }
}

/// A token a `landed` produced (protocol §7.1): `{"arc", "place", "port"?,
/// "id", "label", "fill"?, "keys"?}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Produced {
    /// The output arc it went by, by its name.
    pub(crate) arc: String,
    /// The place it went to.
    pub(crate) place: PlaceName,
    /// Its id.
    pub(crate) id: String,
    /// Its label.
    pub(crate) label: String,
    /// Its fill, when it has one.
    pub(crate) fill: Option<String>,
    /// Its keys, when its place declares some.
    pub(crate) keys: Option<BTreeMap<String, KeyValue>>,
}

impl<'de> Deserialize<'de> for Produced {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            arc: String,
            place: String,
            #[serde(default)]
            port: Option<String>,
            id: String,
            label: String,
            #[serde(default)]
            fill: Option<String>,
            #[serde(default, deserialize_with = "keys")]
            keys: Option<BTreeMap<String, KeyValue>>,
        }
        let raw = Raw::deserialize(deserializer)?;
        Ok(Produced {
            arc: raw.arc,
            place: PlaceName::of(&raw.place, raw.port.as_deref()),
            id: raw.id,
            label: raw.label,
            fill: raw.fill,
            keys: raw.keys,
        })
    }
}

/// The firing in flight a heartbeat names (protocol §7.2): the one
/// launched earliest in the tree, with its net's address when that is a
/// net inside.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Longest {
    /// The firing's id, in its net.
    pub(crate) firing: u64,
    /// Its transition's name.
    pub(crate) transition: String,
    /// When it was launched.
    pub(crate) launched_at: String,
    /// Its net's path, for a net inside.
    #[serde(default, deserialize_with = "some_path")]
    pub(crate) path: Option<Vec<PathStep>>,
    /// Its net's nested id, for a net inside.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
}

/// A notification (protocol §7), each carrying the marking stamp after it,
/// whether the net process is running and how often that has changed.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
#[allow(dead_code)]
pub(crate) enum Notification {
    /// A firing reserved, for a transition that waits for its launch: the
    /// tokens it takes are out of their places, held for it, and its
    /// transition function waits for a `launch`. It is told `launched` at
    /// its launch, or `failed` when a cancel ends it first.
    Reserved {
        /// The firing's id in its net, which the notifications that launch
        /// and end it carry too.
        firing: u64,
        /// The transition reserved.
        transition: String,
        /// When it was reserved: the time a state's `reserved` gives it.
        reserved_at: String,
        /// For a firing of a timed transition, the due instant it was
        /// chosen for.
        #[serde(default)]
        due_at: Option<String>,
        /// Every token it took or reads, with its arc.
        tokens: Vec<FiringToken>,
        /// The room it reserved, held from now; empty when none.
        #[serde(default)]
        room_reserved: Vec<RoomReserved>,
        /// What a place's limit held its arcs of every token to; empty when
        /// nothing.
        #[serde(default)]
        left_behind: Vec<LeftBehind>,
        /// On a batch firing, how many times it does its transition,
        /// fixed from here; absent on any other.
        #[serde(default)]
        times: Option<u32>,
        /// The new marking stamp of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_stamps: BTreeMap<String, u64>,
        /// The new marking stamp of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_stamp: Option<u64>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A firing launched: the tokens it takes are out of their places,
    /// and its transition function may run. Every firing is told so, and
    /// then as `landed` or `failed` with the same `firing`; a firing
    /// reserved first was told `reserved` with its tokens.
    Launched {
        /// The firing's id in its net, which the notification that ends
        /// it carries too: what pairs the two.
        firing: u64,
        /// The transition launched.
        transition: String,
        /// When it was launched: the time a state's `in_flight` gives it.
        launched_at: String,
        /// For a firing of a timed transition, the due instant it was
        /// chosen for.
        #[serde(default)]
        due_at: Option<String>,
        /// Its net-time deadline, worked out at its launch, where its
        /// transition declares one.
        #[serde(default)]
        deadline_at: Option<String>,
        /// Every token it took or read, with its arc; `None` for a firing
        /// reserved first, whose `reserved` told them.
        #[serde(default)]
        tokens: Option<Vec<FiringToken>>,
        /// The value its launch handed it: a boolean, a number or a text;
        /// absent when it handed none.
        #[serde(default)]
        launch_value: Option<Value>,
        /// The room it reserved, as a `reserved` tells it; empty for a
        /// firing reserved first, whose `reserved` told it, and where
        /// there is none.
        #[serde(default)]
        room_reserved: Vec<RoomReserved>,
        /// What a place's limit held its arcs of every token to, as a
        /// `reserved` tells it; empty for a firing reserved first, and
        /// where there is nothing.
        #[serde(default)]
        left_behind: Vec<LeftBehind>,
        /// On a batch firing, how many times it does its transition, fixed
        /// from here; absent on any other, and on a firing reserved first,
        /// whose `reserved` told it.
        #[serde(default)]
        times: Option<u32>,
        /// The new marking stamp of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_stamps: BTreeMap<String, u64>,
        /// The new marking stamp of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_stamp: Option<u64>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A firing landed: what its transition function produced is in its
    /// places.
    Landed {
        /// The firing's id, as its `launched` gave it.
        firing: u64,
        /// The transition that landed.
        transition: String,
        /// The tokens it made, with their arcs.
        produced: Vec<Produced>,
        /// How long the firing was in flight.
        #[serde(deserialize_with = "present")]
        duration_ms: Option<f64>,
        /// What the firing meant, as its transition function handed it
        /// back; absent when the function set none.
        #[serde(default)]
        note: Option<String>,
        /// The new marking stamp of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_stamps: BTreeMap<String, u64>,
        /// The new marking stamp of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_stamp: Option<u64>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A firing failed: nothing landed, and what it took is back.
    Failed {
        /// The firing's id, as its `launched` gave it.
        firing: u64,
        /// The transition whose firing failed.
        transition: String,
        /// What failed: `"transition_function"`, `"placement_function"` or
        /// `"net_function"` for the function that failed, `"token_copy"` or
        /// `"parameter_copy"` for a copy of a token or a net parameter that
        /// failed as a later try launched, `"result"` for a result that
        /// could not be placed, `"timed_out"` for a firing past its
        /// real-time limit, `"deadline_passed"` for one past its net-time
        /// deadline, or `"cancelled"` for a firing cancelled or dropped; a
        /// word this version does not know reads.
        kind: String,
        /// The error's text.
        error: String,
        /// The tokens the firing took, each back where it stood.
        put_back: Vec<PutBack>,
        /// Whether its function, abandoned, has not returned: it holds the
        /// tokens its firing read and those put back until its
        /// `function_returned`.
        #[serde(default)]
        abandoned: bool,
        /// The new marking stamp of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_stamps: BTreeMap<String, u64>,
        /// The new marking stamp of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_stamp: Option<u64>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A try of a firing failed and another follows (protocol §6.3): the
    /// firing is between tries, its tokens and room with it, and nothing
    /// the try produced landed. The last try's failure is a `failed`.
    TryFailed {
        /// The firing's id, as its `launched` gave it.
        firing: u64,
        /// Its transition.
        transition: String,
        /// The number of the try that failed: 1 for the first.
        try_number: u32,
        /// `"transition_function"`, `"placement_function"` or
        /// `"timed_out"`, as a `failed` gives it; a word this version does
        /// not know reads.
        kind: String,
        /// The error's text.
        error: String,
        /// When the next try is due, on the net's clock.
        next_try_at: String,
        /// Whether the try's function, abandoned, has not returned: the
        /// next try waits for its return.
        #[serde(default)]
        abandoned: bool,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A try of a firing after its first was launched (protocol §6.3).
    TryLaunched {
        /// The firing's id, as its `launched` gave it.
        firing: u64,
        /// Its transition.
        transition: String,
        /// The number of the try: 2 or more.
        try_number: u32,
        /// When this try was launched.
        launched_at: String,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// The function of a failed firing, which the engine abandoned,
    /// returned: the net's `abandoned` no longer lists it.
    FunctionReturned {
        /// The id of the firing it ran for.
        firing: u64,
        /// That firing's transition.
        transition: String,
        /// The generation the firing belongs to, when that is an earlier
        /// one than the net's now.
        #[serde(default)]
        generation: Option<u64>,
        /// What went wrong as the function ended, once abandoned, in the
        /// words a `failed`'s `error` has; absent for a return that went
        /// well.
        #[serde(default)]
        error: Option<String>,
        /// The new marking stamp of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7): what the function kept there
        /// coming free. Empty when it changed none.
        #[serde(default)]
        subnet_marking_stamps: BTreeMap<String, u64>,
        /// The new marking stamp of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_stamp: Option<u64>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// Who holds a net a token carries directly changed, or the room its
    /// holder reserved in it (protocol §7.1, §12.3): told on that net's
    /// own stream, inside `nested`.
    Held {
        /// The firings that hold the net now, as its state names them;
        /// empty once none does.
        held_by: Vec<Holder>,
        /// Each place of the net whose `coming` changed with it, with the
        /// new value; absent when no room changed.
        #[serde(default)]
        places: Vec<HeldPlace>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A token arrived from outside.
    Added {
        /// Where.
        place: String,
        /// The port of the subnet place `place` it happened in (§12.7).
        #[serde(default)]
        port: Option<String>,
        /// Its id.
        id: String,
        /// For a write a transition function made into a net its firing's
        /// token carries: that firing's id, in the net that holds the
        /// token.
        #[serde(default)]
        firing: Option<u64>,
        /// Its label.
        label: String,
        /// Its fill.
        #[serde(default)]
        fill: Option<String>,
        /// Its keys, when its place declares some.
        #[serde(default, deserialize_with = "keys")]
        keys: Option<BTreeMap<String, KeyValue>>,
        /// The new marking stamp of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_stamps: BTreeMap<String, u64>,
        /// The new marking stamp of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_stamp: Option<u64>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A token was removed from outside.
    Removed {
        /// Where from.
        place: String,
        /// The port of the subnet place `place` it happened in (§12.7).
        #[serde(default)]
        port: Option<String>,
        /// Its id.
        id: String,
        /// For a write a transition function made into a net its firing's
        /// token carries: that firing's id, in the net that holds the
        /// token.
        #[serde(default)]
        firing: Option<u64>,
        /// The new marking stamp of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_stamps: BTreeMap<String, u64>,
        /// The new marking stamp of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_stamp: Option<u64>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A token changed in place.
    Mutated {
        /// Where.
        place: String,
        /// The port of the subnet place `place` it happened in (§12.7).
        #[serde(default)]
        port: Option<String>,
        /// Its id.
        id: String,
        /// For a write a transition function made into a net its firing's
        /// token carries: that firing's id, in the net that holds the
        /// token.
        #[serde(default)]
        firing: Option<u64>,
        /// Its new label.
        #[serde(default)]
        label: Option<String>,
        /// Its fill after the change, should a runtime send one: the
        /// protocol's `mutated` has none, and a reader is lenient (§10).
        #[serde(default)]
        fill: Option<String>,
        /// Its keys after the change, when its place declares some.
        #[serde(default, deserialize_with = "keys")]
        keys: Option<BTreeMap<String, KeyValue>>,
        /// The new marking stamp of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_stamps: BTreeMap<String, u64>,
        /// The new marking stamp of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_stamp: Option<u64>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// Stands in for an `added`, `removed` or `mutated` about a token the
    /// connection's filter hides (§13.4): it moves the marking stamp, and says
    /// only where and what.
    Hidden {
        /// `"added"`, `"removed"` or `"mutated"`.
        kind: String,
        /// The place it happened in.
        place: String,
        /// The port of the subnet place `place` it happened in (§12.7).
        #[serde(default)]
        port: Option<String>,
        /// The new marking stamp of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_stamps: BTreeMap<String, u64>,
        /// The new marking stamp of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_stamp: Option<u64>,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A switch changed.
    Switched {
        /// The transition.
        transition: String,
        /// Its switch now.
        switched_on: bool,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// `set_param` took effect.
    ParamChanged {
        /// The parameter's name.
        param: String,
        /// The marking stamp after it.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// The marking was replaced wholesale: refetch.
    Reloaded {
        /// The generation now.
        generation: u64,
        /// `"load"`, `"reset"` or `"resync"`.
        reason: String,
        /// The marking stamp now.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// Each transition whose enabling degree or waiting changed since the
    /// last `enabled`; one no longer enabled is told at 0, not waiting.
    Enabled {
        /// By name, only those whose entry changed; may be none.
        transitions: BTreeMap<String, Enabling>,
        /// The loaded net's thread limit, when the threads in use changed.
        #[serde(default)]
        threads: Option<ThreadLimit>,
        /// The marking stamp now.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// The loaded net's clock was moved or given a new rate (protocol
    /// §6.3, §7.2): its reading, its rate and the earliest instant anything
    /// is due in the tree, so that every viewer follows.
    Clock {
        /// Its reading.
        now: String,
        /// Its rate.
        rate: f64,
        /// The earliest instant anything is due in the loaded net's tree;
        /// absent when nothing is.
        #[serde(default)]
        next_due: Option<String>,
        /// The marking stamp now.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A `"24/7"` net found nothing to fire.
    Idle {
        /// When the spell began.
        #[serde(deserialize_with = "present")]
        idle_since: Option<String>,
        /// The earliest instant anything is due in the tree, while
        /// anything is.
        #[serde(default)]
        next_due: Option<String>,
        /// What it waits for, where it waits.
        #[serde(default, deserialize_with = "checked_boxed")]
        waiting: Option<Box<Waiting>>,
        /// The marking stamp now.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// The net stopped running on its own.
    ExecutionStopped {
        /// Why.
        reason: String,
        /// The kind of failure, for a failure: Rust's `"error"`,
        /// `"selection"` or `"panic"`, or the Python exception's class
        /// (§6.3).
        #[serde(default)]
        error_type: Option<String>,
        /// The failure's text.
        #[serde(default)]
        message: Option<String>,
        /// For `"key_failed"`, the key, always sent then
        /// ([`notification_lacks`]).
        #[serde(default, deserialize_with = "key_data")]
        data: Option<KeyFailure>,
        /// Beside a wait for the clock, the earliest instant anything is
        /// due in the loaded net's tree.
        #[serde(default)]
        next_due: Option<String>,
        /// For `"waiting"`, what it waits for, always sent then
        /// ([`notification_lacks`]); for `"until_reached"`, what was due by
        /// then and had not launched, where a turn more, or a landing, could
        /// let it launch.
        #[serde(default, deserialize_with = "checked_boxed")]
        waiting: Option<Box<Waiting>>,
        /// The marking stamp now.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// Periodic while loaded: four counts over the whole tree, and the
    /// firing that has run longest.
    Heartbeat {
        /// The firings reserved in the loaded net and every net inside it.
        reserved: u64,
        /// The firings in flight in the loaded net and every net inside it.
        in_flight: u64,
        /// The firings between tries in the loaded net and every net inside
        /// it.
        between_tries: u64,
        /// The abandoned functions that make the tree refuse launches.
        abandoned: u64,
        /// The firing in flight launched earliest; absent when none is.
        #[serde(default)]
        longest: Option<Longest>,
        /// The marking stamp now.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// Progress of a `load`.
    LoadProgress {
        /// The stage.
        #[serde(deserialize_with = "present")]
        step: Option<String>,
        /// Free text.
        #[serde(deserialize_with = "present")]
        message: Option<String>,
        /// The marking stamp now.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// An event inside an inner net (protocol §12.4): the notification
    /// that net would send on its own, wrapped once whatever the depth. Not
    /// a state notification of the outer net: `marking_stamp` is the
    /// outer net's, unchanged, and the inner net's is in `event`.
    Nested {
        /// The inner net's path as the marking stood when the event
        /// happened, a list of steps (§12.1); empty when unreadable.
        #[serde(deserialize_with = "path")]
        path: Vec<PathStep>,
        /// The inner net's nested id.
        nested_id: String,
        /// The inner notification, read as a line's is.
        #[serde(deserialize_with = "inner_event")]
        event: Box<Notification>,
        /// The outer net's marking stamp, which this does not move.
        marking_stamp: u64,
        /// Whether the net process is running.
        running: bool,
        /// How often that has changed.
        running_stamp: u64,
    },
    /// A relay lost part of what the net process said (protocol §9): refetch.
    /// Never sent by a net process; the HTTP transport writes it. It carries
    /// no marking stamp and says nothing of `running`.
    StreamGap {
        /// Why, in the relay's words: `evicted`, `restarted`, `reconnected`,
        /// `worker unavailable: ...`; `unknown` when it does not say.
        #[serde(default = "unknown")]
        reason: String,
    },
    /// A relay's word, as a stream opened with a client id begins, on the
    /// filters it holds for that client on the net (protocol §13.4;
    /// petritype-server's `projection {net_id, filters}`): every one, the
    /// loaded net's first, an inner net's with its `nested_id`; none when
    /// the list is empty or missing. One line per net. Never sent by a net
    /// process; the HTTP transport passes it on. It carries no marking stamp
    /// and says nothing of `running`.
    Projection {
        /// The filters held, by address.
        #[serde(default)]
        filters: Vec<HeldFilter>,
    },
}

/// One projection a relay holds for a client (`projection`): on the inner
/// net `nested_id`, or on the loaded net without one, with the members
/// `set_filter` gave it, `filter`, `places` and `prefix`, as the relay
/// writes them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct HeldFilter {
    /// The inner net the filter is on; none for the loaded net.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
    /// The filter.
    #[serde(default)]
    pub(crate) filter: Option<Value>,
    /// The places it is limited to.
    #[serde(default)]
    pub(crate) places: Option<Value>,
    /// The name prefix it is limited to.
    #[serde(default)]
    pub(crate) prefix: Option<Value>,
}

impl HeldFilter {
    /// The members held, as `set_filter` carries them beside the address.
    pub(crate) fn projection(&self) -> serde_json::Map<String, Value> {
        [
            ("filter", &self.filter),
            ("places", &self.places),
            ("prefix", &self.prefix),
        ]
        .into_iter()
        .filter_map(|(name, member)| Some((name.to_string(), member.clone()?)))
        .collect()
    }
}

/// The reason a `stream_gap` that gives none reads as.
fn unknown() -> String {
    "unknown".to_string()
}

impl Notification {
    /// Every method this version reads; any other is skipped.
    pub(crate) const METHODS: [&'static str; 24] = [
        "reserved",
        "launched",
        "landed",
        "failed",
        "try_failed",
        "try_launched",
        "function_returned",
        "held",
        "added",
        "removed",
        "mutated",
        "hidden",
        "switched",
        "param_changed",
        "reloaded",
        "enabled",
        "clock",
        "idle",
        "execution_stopped",
        "heartbeat",
        "load_progress",
        "nested",
        "stream_gap",
        "projection",
    ];

    /// The marking stamp a state notification moves the marking to, or `None`
    /// for one that does not move it (protocol §7.2).
    pub(crate) fn state_stamp(&self) -> Option<u64> {
        match self {
            Notification::Reserved { marking_stamp, .. }
            | Notification::Launched { marking_stamp, .. }
            | Notification::Landed { marking_stamp, .. }
            | Notification::Failed { marking_stamp, .. }
            | Notification::TryFailed { marking_stamp, .. }
            | Notification::TryLaunched { marking_stamp, .. }
            | Notification::FunctionReturned { marking_stamp, .. }
            | Notification::Held { marking_stamp, .. }
            | Notification::Added { marking_stamp, .. }
            | Notification::Removed { marking_stamp, .. }
            | Notification::Mutated { marking_stamp, .. }
            | Notification::Hidden { marking_stamp, .. }
            | Notification::Switched { marking_stamp, .. }
            | Notification::ParamChanged { marking_stamp, .. } => Some(*marking_stamp),
            _ => None,
        }
    }

    /// The new marking stamp of each subnet whose port places this changed, by
    /// subnet place (protocol §12.7): what the views of those subnets move
    /// to. `None` for a notification that changed none.
    pub(crate) fn subnet_stamps(&self) -> Option<&BTreeMap<String, u64>> {
        match self {
            Notification::Reserved {
                subnet_marking_stamps,
                ..
            }
            | Notification::Launched {
                subnet_marking_stamps,
                ..
            }
            | Notification::Landed {
                subnet_marking_stamps,
                ..
            }
            | Notification::Failed {
                subnet_marking_stamps,
                ..
            }
            | Notification::FunctionReturned {
                subnet_marking_stamps,
                ..
            }
            | Notification::Added {
                subnet_marking_stamps,
                ..
            }
            | Notification::Removed {
                subnet_marking_stamps,
                ..
            }
            | Notification::Mutated {
                subnet_marking_stamps,
                ..
            }
            | Notification::Hidden {
                subnet_marking_stamps,
                ..
            } => Some(subnet_marking_stamps).filter(|stamps| !stamps.is_empty()),
            _ => None,
        }
    }

    /// The new marking stamp of the net around this one, a subnet, when this
    /// changed one of this net's port places (protocol §12.7): what the
    /// mirror of that net moves to.
    pub(crate) fn outer_stamp(&self) -> Option<u64> {
        match self {
            Notification::Reserved {
                outer_marking_stamp,
                ..
            }
            | Notification::Launched {
                outer_marking_stamp,
                ..
            }
            | Notification::Landed {
                outer_marking_stamp,
                ..
            }
            | Notification::Failed {
                outer_marking_stamp,
                ..
            }
            | Notification::FunctionReturned {
                outer_marking_stamp,
                ..
            }
            | Notification::Added {
                outer_marking_stamp,
                ..
            }
            | Notification::Removed {
                outer_marking_stamp,
                ..
            }
            | Notification::Mutated {
                outer_marking_stamp,
                ..
            }
            | Notification::Hidden {
                outer_marking_stamp,
                ..
            } => *outer_marking_stamp,
            _ => None,
        }
    }

    /// Whether this is a transition firing: what flashes the box of the
    /// subnet place whose subnet it fired in, at whatever depth. A
    /// reservation is not: its firing has not started. A try launched or
    /// failed is.
    pub(crate) fn fires(&self) -> bool {
        matches!(
            self,
            Notification::Launched { .. }
                | Notification::Failed { .. }
                | Notification::TryFailed { .. }
                | Notification::TryLaunched { .. }
        )
    }

    /// Whether the net process said it is running, and how often that has
    /// changed, or `None` for a relay's `stream_gap` or `projection`, which
    /// do not say.
    pub(crate) fn running(&self) -> Option<Running> {
        match self {
            Notification::Reserved {
                running,
                running_stamp,
                ..
            }
            | Notification::Launched {
                running,
                running_stamp,
                ..
            }
            | Notification::Landed {
                running,
                running_stamp,
                ..
            }
            | Notification::Failed {
                running,
                running_stamp,
                ..
            }
            | Notification::TryFailed {
                running,
                running_stamp,
                ..
            }
            | Notification::TryLaunched {
                running,
                running_stamp,
                ..
            }
            | Notification::FunctionReturned {
                running,
                running_stamp,
                ..
            }
            | Notification::Held {
                running,
                running_stamp,
                ..
            }
            | Notification::Added {
                running,
                running_stamp,
                ..
            }
            | Notification::Removed {
                running,
                running_stamp,
                ..
            }
            | Notification::Mutated {
                running,
                running_stamp,
                ..
            }
            | Notification::Hidden {
                running,
                running_stamp,
                ..
            }
            | Notification::Switched {
                running,
                running_stamp,
                ..
            }
            | Notification::ParamChanged {
                running,
                running_stamp,
                ..
            }
            | Notification::Reloaded {
                running,
                running_stamp,
                ..
            }
            | Notification::Enabled {
                running,
                running_stamp,
                ..
            }
            | Notification::Clock {
                running,
                running_stamp,
                ..
            }
            | Notification::Idle {
                running,
                running_stamp,
                ..
            }
            | Notification::ExecutionStopped {
                running,
                running_stamp,
                ..
            }
            | Notification::Heartbeat {
                running,
                running_stamp,
                ..
            }
            | Notification::LoadProgress {
                running,
                running_stamp,
                ..
            }
            | Notification::Nested {
                running,
                running_stamp,
                ..
            } => Some(Running {
                running: *running,
                running_stamp: *running_stamp,
            }),
            Notification::StreamGap { .. } | Notification::Projection { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn notification(line: &str) -> Notification {
        match parse_line(line) {
            Some(Line::Notification(n)) => n,
            other => panic!("not a notification: {other:?}"),
        }
    }

    /// What a line says that a net at rest from the start says running, or
    /// not: its stamp 1 or 0.
    fn says(running: bool) -> Option<Running> {
        Some(Running {
            running,
            running_stamp: u64::from(running),
        })
    }

    fn result(line: &str) -> Value {
        match parse_line(line) {
            Some(Line::Response {
                outcome: Ok(value), ..
            }) => value,
            other => panic!("not a result: {other:?}"),
        }
    }

    /// A state with every field the protocol always sends, of a net with
    /// no places and no arcs and the given `transitions`, each with no
    /// state of its own: what a test adds to, or takes a field from.
    fn full_state(transitions: Value) -> Value {
        json!({
            "protocol_version": 4, "runtime": "rust", "net": "n", "generation": 1,
            "marking_stamp": 4, "running": false, "running_stamp": 0,
            "topology": {"places": [], "transitions": transitions, "arcs": [],
                         "tie_break": "first_declared"},
            "transitions": {},
            "marking": {"places": {}},
            "progress": {"counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0},
                         "last_landed": null, "last_progress_at": null},
            "abandoned": [], "threads": {"limit": 4, "in_use": []}, "clock": {"kind": "real", "now": "2026-12-08T10:00:00.000Z"},
        })
    }

    /// A topology with every field the protocol always sends.
    fn full_topology(places: Value, transitions: Value, arcs: Value) -> Value {
        json!({"places": places, "transitions": transitions, "arcs": arcs,
               "tie_break": "first_declared"})
    }

    /// A place that declares no type, its tokens with no JSON form.
    fn plain_place(name: &str) -> Value {
        json!({"name": name, "type_name": null, "serializable": false})
    }

    /// A refusal's message counts the reasons past the third of a kind,
    /// which `data.also` names: the log's words have them all, the first in
    /// the words it has alone, whatever way the message is worded.
    #[test]
    fn an_error_is_told_in_full_from_its_message_and_the_others_in_its_data() {
        let error = |message: &str, also: &[&str]| {
            let also: Vec<Value> = also
                .iter()
                .map(|message| json!({"code": "tokens_being_read", "message": message}))
                .collect();
            ErrorBody {
                message: message.to_string(),
                code: "below_minimum".to_string(),
                data: Some(json!({ "also": also })),
                ..ErrorBody::default()
            }
        };
        let told = "the shelf keeps 2; also, a reads; also, b reads; also, c reads, and 2 more";
        assert_eq!(
            error(
                told,
                &["a reads.", "b reads.", "c reads.", "d reads.", "e reads."]
            )
            .in_full()
            .as_deref(),
            Some(
                "the shelf keeps 2; also, a reads; also, b reads; also, c reads; also, d reads; \
                 also, e reads."
            )
        );
        assert_eq!(
            error("the shelf keeps 2, and a reads", &["a reads", "b reads"])
                .in_full()
                .as_deref(),
            Some("the shelf keeps 2, and a reads; also, b reads"),
            "worded another way"
        );
        assert_eq!(
            error("the shelf keeps 2; also, a reads", &["a reads"]).in_full(),
            None,
            "none left out"
        );
        assert_eq!(ErrorBody::of("not_enabled", "no").in_full(), None);
    }

    #[test]
    fn a_firing_is_read_as_its_launch_and_its_landing_each_naming_it() {
        let launched = notification(
            r##"{"method":"launched","params":{"firing":7,"transition":"Sort",
                "launched_at":"2026-12-08T10:00:00.000Z","tokens":[{"arc":"parcel","place":"Receiving","id":"1","does":"take"},
                          {"arc":"rates","place":"Rates","id":"3","does":"read","extra":1}],
                "marking_stamp":6,"running":false,"running_stamp":0}}"##,
        );
        let Notification::Launched {
            firing,
            transition,
            tokens,
            marking_stamp,
            ..
        } = launched
        else {
            panic!("not launched: {launched:?}");
        };
        assert_eq!((firing, transition.as_str(), marking_stamp), (7, "Sort", 6));
        let tokens = tokens.expect("a launch not reserved lists its tokens");
        assert_eq!(
            tokens,
            [
                FiringToken {
                    arc: "parcel".into(),
                    place: PlaceName::own("Receiving"),
                    id: "1".into(),
                    does: Does::Take,
                },
                FiringToken {
                    arc: "rates".into(),
                    place: PlaceName::own("Rates"),
                    id: "3".into(),
                    does: Does::Read,
                },
            ]
        );
        assert!(tokens[0].taken() && !tokens[1].taken());

        let landed = notification(
            r##"{"method":"landed","params":{"firing":7,"transition":"Sort",
                "produced":[{"arc":"sorted","place":"Sorting","id":"9","label":"Parcel(id=1)","fill":"#d94f4f"},
                            {"arc":"sorted","place":"Sorting","id":"10","label":"Parcel(id=2)"}],
                "duration_ms":3.5,"marking_stamp":7,"running":false,"running_stamp":0}}"##,
        );
        let Notification::Landed {
            firing,
            produced,
            duration_ms,
            marking_stamp,
            ..
        } = landed
        else {
            panic!("not landed: {landed:?}");
        };
        assert_eq!(firing, 7, "the launch's id");
        assert_eq!(produced[0].arc, "sorted");
        assert_eq!(produced[0].place, PlaceName::own("Sorting"));
        assert_eq!(produced[0].fill.as_deref(), Some("#d94f4f"));
        assert_eq!(produced[0].label, "Parcel(id=1)");
        assert_eq!(produced[1].fill, None);
        assert_eq!((duration_ms, marking_stamp), (Some(3.5), 7));
    }

    /// A state tells each firing in flight with its launch and every
    /// token it took or reads, each with its whole entry; who holds a
    /// token, and an inner net a firing holds; what outranks a transition
    /// and whether its priority failed; and what a transition declares it
    /// reads that the net does not hold. An `enabled` entry tells the two
    /// as the state does, a `launched` its time, refused without it, a
    /// write inside the firing that made it, and the heartbeat two counts
    /// and the longest firing.
    #[test]
    fn what_the_wire_tells_of_a_firing_is_read() {
        let mut transition = crate::remote::testing::transition("Sort");
        transition["reads_external_state"] = json!({"what": "the clock", "recheck_every": 0.25});
        let mut state = full_state(json!([
            transition,
            crate::remote::testing::transition("Dismiss")
        ]));
        let seven = json!([{"firing": 7, "transition": "Sort"},
                           {"firing": 2, "transition": "Dry", "nested_id": "5", "reserved": true}]);
        state["transitions"] = json!({
            "Sort": {"switched_on": true, "enabled": true, "enabling_degree": 0,
                     "waiting_for_free_token": false, "firable": false,
                     "waiting_for_thread": false, "counts": {"reserved": 1, "launched": 1, "landed": 0, "failed": 0},
                     "outranked_by": {"transition": "Dismiss", "priority": 1.0, "firing": 9},
                     "reserved": [], "between_tries": [], "in_flight": [{"firing": 7, "launched_at": "2026-12-08T10:00:00.000Z",
                         "tokens": [
                             {"arc": "parcel", "place": "Receiving", "does": "take", "id": "4",
                              "label": "Parcel(4)", "fill": "#d94f4f"},
                             {"arc": "rates", "place": "Box", "port": "Rates", "does": "read",
                              "id": "3", "label": "Rates", "held_by": seven}]}]},
            "Dismiss": {"switched_on": true, "enabled": true, "enabling_degree": 1,
                        "waiting_for_free_token": false, "firable": false,
                        "waiting_for_thread": false, "reserved": [], "in_flight": [], "between_tries": [], "priority_failed": true,
                        "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}},
        });
        state["held_by"] = json!([{"firing": 7, "transition": "Sort"}]);
        let read: State = decode("get_state", state.clone()).expect("the state reads");
        let sort = &read.transitions["Sort"];
        let firing = &sort.in_flight[0];
        assert_eq!(
            (firing.firing, firing.launched_at.as_str()),
            (7, "2026-12-08T10:00:00.000Z")
        );
        let tokens: Vec<FiringToken> = firing
            .tokens
            .iter()
            .map(InFlightToken::firing_token)
            .collect();
        assert_eq!(
            tokens,
            [
                FiringToken {
                    arc: "parcel".into(),
                    place: PlaceName::own("Receiving"),
                    id: "4".into(),
                    does: Does::Take,
                },
                FiringToken {
                    arc: "rates".into(),
                    place: PlaceName::port("Box", "Rates"),
                    id: "3".into(),
                    does: Does::Read,
                }
            ]
        );
        assert_eq!(
            (
                firing.tokens[0].token.label.as_str(),
                firing.tokens[0].token.fill.as_deref()
            ),
            ("Parcel(4)", Some("#d94f4f")),
            "a token taken, with its whole entry"
        );
        assert_eq!(
            firing.tokens[1].token.held_by,
            [
                Holder {
                    firing: 7,
                    transition: "Sort".into(),
                    nested_id: None,
                    reserved: false,
                    between_tries: false,
                    cancel_asked: false,
                },
                Holder {
                    firing: 2,
                    transition: "Dry".into(),
                    nested_id: Some("5".into()),
                    reserved: true,
                    between_tries: false,
                    cancel_asked: false,
                }
            ]
        );
        assert_eq!(
            sort.outranked_by,
            Some(OutrankedBy {
                transition: "Dismiss".into(),
                priority: 1.0,
                firing: Some(9)
            })
        );
        assert!(!sort.priority_failed && read.transitions["Dismiss"].priority_failed);
        assert_eq!(read.transitions["Dismiss"].outranked_by, None);
        assert_eq!(read.held_by.len(), 1, "the net a firing holds");
        assert_eq!(
            read.topology.transitions[0].reads_external_state,
            Some(ExternalState {
                recheck_every: Some(0.25),
                what: Some("the clock".into())
            })
        );
        assert_eq!(read.topology.transitions[1].reads_external_state, None);
        let mut old = state;
        old["transitions"]["Dismiss"]["in_flight"] = json!(false);
        assert!(
            decode::<State>("get_state", old).is_err(),
            "a yes or no is no list"
        );

        let n = notification(
            r#"{"method":"enabled","params":{"transitions":{
                "Work":{"enabling_degree":1,"waiting_for_free_token":false,"firable":false,
                        "waiting_for_thread":false,
                        "outranked_by":{"transition":"Dismiss","priority":1.0}},
                "Rush":{"enabling_degree":1,"waiting_for_free_token":false,"firable":false,
                        "waiting_for_thread":false,"priority_failed":true}},
                "marking_stamp":7,"running":false,"running_stamp":0}}"#,
        );
        let Notification::Enabled { transitions, .. } = n else {
            panic!("an enabled");
        };
        assert_eq!(
            transitions["Work"]
                .outranked_by
                .as_ref()
                .map(|by| by.transition.as_str()),
            Some("Dismiss")
        );
        assert!(transitions["Rush"].priority_failed);

        let launched = r#"{"method":"launched","params":{"firing":7,"transition":"Sort",
            "launched_at":"2026-12-08T10:00:00.000Z","tokens":[],
            "marking_stamp":5,"running":false,"running_stamp":0}}"#;
        assert!(matches!(
            notification(launched),
            Notification::Launched { launched_at, .. } if launched_at == "2026-12-08T10:00:00.000Z"
        ));
        let without = launched.replace(r#""launched_at":"2026-12-08T10:00:00.000Z","#, "");
        assert_eq!(parse_line(&without), None, "refused without its time");

        let added = notification(
            r#"{"method":"added","params":{"place":"Door","id":"50","label":"x","firing":3,
                "marking_stamp":6,"running":false,"running_stamp":0}}"#,
        );
        assert!(matches!(
            added,
            Notification::Added {
                firing: Some(3),
                ..
            }
        ));

        let beat = notification(
            r#"{"method":"heartbeat","params":{"reserved":0,"in_flight":3,"between_tries":0,"abandoned":1,
                "longest":{"firing":7,"transition":"Sort","launched_at":"2026-12-08T10:00:00.000Z",
                           "path":[{"place":"Depot","token":"17","net":"cabin"}],"nested_id":"3"},
                "marking_stamp":42,"running":true,"running_stamp":1}}"#,
        );
        let Notification::Heartbeat {
            in_flight,
            abandoned,
            longest: Some(longest),
            ..
        } = beat
        else {
            panic!("a heartbeat with its longest firing");
        };
        assert_eq!((in_flight, abandoned), (3, 1));
        assert_eq!(
            (longest.firing, longest.nested_id.as_deref()),
            (7, Some("3"))
        );
        assert_eq!(
            longest.path,
            Some(vec![PathStep::token("Depot", "17", "cabin")])
        );
    }

    #[test]
    fn a_failure_names_its_firing_its_kind_and_what_it_put_back() {
        let n = notification(
            r#"{"method":"failed","params":{"firing":8,"transition":"Glaze","kind":"transition_function",
                "error":"cracked","put_back":[{"arc":"cup","place":"Bench","id":"2"}],
                "marking_stamp":9,"running":false,"running_stamp":0}}"#,
        );
        assert_eq!(
            n,
            Notification::Failed {
                firing: 8,
                transition: "Glaze".into(),
                kind: "transition_function".into(),
                error: "cracked".into(),
                put_back: vec![PutBack {
                    arc: "cup".into(),
                    place: PlaceName::own("Bench"),
                    id: "2".into(),
                }],
                abandoned: false,
                subnet_marking_stamps: BTreeMap::new(),
                outer_marking_stamp: None,
                marking_stamp: 9,
                running: false,
                running_stamp: 0,
            }
        );
    }

    #[test]
    fn a_firing_token_without_its_arc_or_id_or_with_an_unknown_does_is_refused() {
        for token in [
            r#"{"place":"Receiving","id":"1","does":"take"}"#,
            r#"{"arc":"parcel","place":"Receiving","does":"take"}"#,
            r#"{"arc":"parcel","place":"Receiving","id":"1","does":"inhibit"}"#,
            r#"["Receiving","1"]"#,
        ] {
            let line = format!(
                r#"{{"method":"launched","params":{{"firing":1,"transition":"Sort","launched_at":"2026-12-08T10:00:00.000Z","tokens":[{token}],"marking_stamp":1,
                "running":false,"running_stamp":0}}}}"#
            );
            assert_eq!(parse_line(&line), None, "{token}");
        }
        let unnamed = r#"{"method":"landed","params":{"transition":"Sort","produced":[],"duration_ms":1.0,"marking_stamp":1,
        "running":false,"running_stamp":0}}"#;
        assert_eq!(parse_line(unnamed), None, "a landing that names no firing");
        let old = serde_json::json!({"transition": "Sort", "consumed": [["Receiving", "1"]],
            "marking_stamp": 1});
        assert_eq!(
            read_notification("fired", old),
            Ok(None),
            "`fired` is a method this version does not know, skipped quietly"
        );
    }

    #[test]
    fn a_python_state_with_a_free_detail_hints_and_fills_is_read() {
        let value = result(
            r##"{"id":"3","result":{"protocol_version":4,"runtime":"python","net":"n",
                "generation":1,"marking_stamp":0,"running":false,"running_stamp":0,"extra":{"a":1},
                "topology":{"places":[{"name":"A","type_name":"Parcel","serializable":true,"shiny":true}],
                  "transitions":[{"name":"T","detail":{"function_name":"t","signature":"(p: Parcel) -> Parcel","docstring":null},
                                  "runs":"thread", "waits_for_launch":false,"real_time_limit":300.0,"tries":1,"switched_off_when_failed":false,"auto_concurrency":1,
                                  "per_thread":1,"priority":0.0}],
                  "arcs":[{"name":"p","place":"A","transition":"T","direction":"in",
                           "does":"take"}],
                  "tie_break":"first_declared",
                  "hints":{"positions":{"A":{"x":0,"y":0}}}},
                "transitions":{"T":{"switched_on":true,"enabled":true,"reserved":[], "in_flight":[],"between_tries":[],
                                    "enabling_degree":1,"waiting_for_free_token":false,
                                    "firable":true,"waiting_for_thread":false,
                                    "counts":{"reserved":0, "launched":0,"landed":0,"failed":0}}},
                "marking":{"places":{"A":{"count":1,"tokens":[{"id":"1","label":"P","fill":"#00ff00"}]}}},
                "progress":{"counts":{"reserved":0, "launched":0,"landed":0,"failed":0},"last_landed":null,
                            "last_progress_at":null},
                "abandoned":[],"threads":{"limit":4,"in_use":[]},
                "clock":{"kind":"real","now":"2026-12-08T10:00:00.000Z"}}}"##,
        );
        let state: State = decode("get_state", value).expect("the state reads");
        assert_eq!(state.runtime, "python");
        assert_eq!(
            state.topology.places[0].type_name.as_deref(),
            Some("Parcel")
        );
        let detail = state.topology.transitions[0]
            .detail
            .as_ref()
            .expect("a detail");
        assert_eq!(detail["function_name"], json!("t"));
        let token = &state.marking.places["A"].tokens[0];
        assert_eq!(token.fill.as_deref(), Some("#00ff00"));
        assert_eq!(state.transitions["T"].priority, None);
    }

    /// The three counts are read where the state tells them, on the net's
    /// progress and on each transition, each count in its own field, with
    /// the transition last landed and the moment of the last progress; a
    /// state or a transition that leaves them out, or a count, or the last
    /// landed or the moment, is refused, naming it, as each is always sent.
    #[test]
    fn the_counts_of_the_net_and_of_each_transition_are_read() {
        let mut twice = crate::remote::testing::transition("T");
        twice["auto_concurrency"] = json!(2);
        let mut state = full_state(json!([twice, crate::remote::testing::transition("U")]));
        state["marking_stamp"] = json!(9);
        state["transitions"] = json!({
            "T": {"switched_on": true, "enabled": true,
                  "reserved": [], "between_tries": [], "in_flight": [{"firing": 1, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": []}],
                  "enabling_degree": 1, "waiting_for_free_token": false, "firable": true, "waiting_for_thread": false,
                  "counts": {"reserved": 5, "launched": 5, "landed": 3, "failed": 1}},
            "U": {"switched_on": true, "enabled": false, "reserved": [], "in_flight": [], "between_tries": [],
                  "enabling_degree": 0, "waiting_for_free_token": false, "firable": false, "waiting_for_thread": false,
                  "counts": {"reserved": 0, "launched": 0, "landed": 2, "failed": 0}},
        });
        state["progress"] = json!({"counts": {"reserved": 7, "launched": 7, "landed": 5, "failed": 1},
                                   "last_landed": "U",
                                   "last_progress_at": "2026-12-06T10:00:00Z"});
        let state: State = decode("get_state", state).expect("the state reads");
        let counts = |launched, landed, failed| Counts {
            reserved: launched,
            launched,
            landed,
            failed,
        };
        assert_eq!(state.progress.counts, counts(7, 5, 1));
        assert_eq!(state.progress.last_landed.as_deref(), Some("U"));
        assert_eq!(
            state.progress.last_progress_at.as_deref(),
            Some("2026-12-06T10:00:00Z")
        );
        assert_eq!(state.transitions["T"].counts, counts(5, 3, 1));
        assert_eq!(state.transitions["T"].counts.unended(), 1);
        assert_eq!(state.transitions["U"].counts, counts(0, 2, 0));

        let mut whole = full_state(json!([crate::remote::testing::transition("T")]));
        whole["transitions"] = json!({"T": crate::remote::testing::transition_state(1)});
        let refused = |change: &dyn Fn(&mut Value)| {
            let mut bare = whole.clone();
            change(&mut bare);
            decode::<State>("get_state", bare).expect_err("refused")
        };
        let refusal = refused(&|bare| {
            bare.as_object_mut().unwrap().remove("progress");
        });
        assert!(refusal.contains("`progress`"), "{refusal}");
        let refusal = refused(&|bare| {
            bare["transitions"]["T"]
                .as_object_mut()
                .unwrap()
                .remove("counts");
        });
        assert!(refusal.contains("`counts`"), "{refusal}");
        for field in ["reserved", "launched", "landed", "failed"] {
            let refusal = refused(&|bare| {
                bare["transitions"]["T"]["counts"]
                    .as_object_mut()
                    .unwrap()
                    .remove(field);
            });
            assert!(refusal.contains(&format!("`{field}`")), "{refusal}");
            let refusal = refused(&|bare| {
                bare["progress"]["counts"]
                    .as_object_mut()
                    .unwrap()
                    .remove(field);
            });
            assert!(refusal.contains(&format!("`{field}`")), "{refusal}");
        }
        for field in ["last_landed", "last_progress_at"] {
            let refusal = refused(&|bare| {
                bare["progress"].as_object_mut().unwrap().remove(field);
            });
            assert!(refusal.contains(&format!("`{field}`")), "{refusal}");
        }
        let read: State = decode("get_state", whole).expect("the whole state reads");
        assert_eq!(read.progress, Progress::default());
        assert_eq!(read.progress.counts, counts(0, 0, 0));
        assert_eq!(read.transitions["T"].counts, counts(0, 0, 0));
    }

    /// A transition says how its transition function runs and its real-time
    /// limit, a net's state the firings whose functions were abandoned,
    /// each with why and its launch, and a failure may be out of time and
    /// say its function was abandoned; a state, a transition or an
    /// abandoned entry that leaves them out is refused, naming the field,
    /// as each is always sent.
    #[test]
    fn how_a_transition_function_runs_its_limit_and_the_abandoned_functions_are_read() {
        let transition = |name: &str, runs: &str, limit: f64| {
            json!({"name": name, "runs": runs, "waits_for_launch": false, "real_time_limit": limit, "tries": 1, "switched_off_when_failed": false,
                   "auto_concurrency": 1, "per_thread": 1, "priority": 0.0})
        };
        let mut state = full_state(json!([
            transition("Dry", "thread", 0.05),
            transition("Glaze", "inline", 300.0),
            transition("Ship", "async", 0.05)
        ]));
        state["abandoned"] = json!([{"firing": 3, "transition": "Dry", "kind": "timed_out",
                                     "launched_at": "2026-12-08T10:00:00.000Z"},
                                    {"firing": 3, "transition": "Dry", "generation": 1,
                                     "kind": "cancelled",
                                     "launched_at": "2026-12-08T09:00:00.000Z"}]);
        let read: State = decode("get_state", state.clone()).expect("the state reads");
        let told: Vec<_> = read
            .topology
            .transitions
            .iter()
            .map(|t| (t.name.as_str(), t.runs.as_str(), t.real_time_limit))
            .collect();
        assert_eq!(
            told,
            [
                ("Dry", "thread", 0.05),
                ("Glaze", "inline", 300.0),
                ("Ship", "async", 0.05)
            ]
        );
        assert_eq!(
            read.abandoned,
            [
                AbandonedFiring {
                    firing: 3,
                    transition: "Dry".into(),
                    generation: None,
                    kind: "timed_out".into(),
                    launched_at: "2026-12-08T10:00:00.000Z".into(),
                },
                AbandonedFiring {
                    firing: 3,
                    transition: "Dry".into(),
                    generation: Some(1),
                    kind: "cancelled".into(),
                    launched_at: "2026-12-08T09:00:00.000Z".into(),
                }
            ],
            "one of an earlier generation, by the same id"
        );

        for field in ["runs", "real_time_limit"] {
            let mut bare = state.clone();
            bare["topology"]["transitions"][1]
                .as_object_mut()
                .unwrap()
                .remove(field);
            let refused = decode::<State>("get_state", bare).expect_err("refused");
            assert!(refused.contains(&format!("`{field}`")), "{refused}");
        }
        for field in ["kind", "launched_at"] {
            let mut bare = state.clone();
            bare["abandoned"][0].as_object_mut().unwrap().remove(field);
            let refused = decode::<State>("get_state", bare).expect_err("refused");
            assert!(refused.contains(&format!("`{field}`")), "{refused}");
        }
        let mut bare = state;
        bare.as_object_mut().unwrap().remove("abandoned");
        let refused = decode::<State>("get_state", bare).expect_err("refused");
        assert!(refused.contains("`abandoned`"), "{refused}");

        let failed = notification(
            r#"{"method":"failed","params":{"firing":3,"transition":"Dry","kind":"timed_out",
                "error":"firing 3 of transition 'Dry' ran out of its real_time_limit of 0.05 s: it ended late, and its result is refused",
                "put_back":[{"arc":"pot","place":"Rack","id":"1"}],
                "marking_stamp":5,"running":false,"running_stamp":0}}"#,
        );
        assert!(matches!(
            &failed,
            Notification::Failed { kind, abandoned: false, .. } if kind == "timed_out"
        ));
        let abandoned = notification(
            r#"{"method":"failed","params":{"firing":3,"transition":"Dry","kind":"timed_out",
                "error":"firing 3 of transition 'Dry' ran out of its real_time_limit of 0.05 s: its function, abandoned, has not returned, and no net launches beside it until it returns",
                "put_back":[],"abandoned":true,"marking_stamp":5,"running":false,"running_stamp":0}}"#,
        );
        assert!(matches!(
            &abandoned,
            Notification::Failed {
                abandoned: true,
                ..
            }
        ));
    }

    /// A transition says its auto-concurrency and how many of its calls
    /// share a thread, and its state its enabling degree and whether it
    /// waits for a free token; a transition or a state that leaves one out
    /// is refused, naming it, as each is always sent.
    #[test]
    fn the_auto_concurrency_the_enabling_degree_and_the_waiting_are_read() {
        let transition = |name: &str, firings: u64, calls: u64| {
            json!({"name": name, "runs": "thread", "waits_for_launch": false, "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false,
                   "auto_concurrency": firings, "per_thread": calls, "priority": 0.0})
        };
        let mut state = full_state(json!([
            transition("Check the Front", 2, 10),
            transition("Dismiss", 1, 1)
        ]));
        let entry = |degree: u32, waiting: bool, in_flight: bool| {
            let in_flight: Vec<Value> = in_flight
                .then(|| {
                    json!({"firing": 1, "launched_at": "2026-12-08T10:00:00.000Z",
                                "tokens": []})
                })
                .into_iter()
                .collect();
            json!({"switched_on": true, "enabled": degree > 0 || waiting,
                   "reserved": [], "in_flight": in_flight, "between_tries": [], "enabling_degree": degree,
                   "waiting_for_free_token": waiting, "firable": true, "waiting_for_thread": false,
                   "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}})
        };
        state["transitions"] = json!({
            "Check the Front": entry(1, false, true),
            "Dismiss": entry(0, true, false),
        });
        let read: State = decode("get_state", state.clone()).expect("the state reads");
        let declared: Vec<_> = read
            .topology
            .transitions
            .iter()
            .map(|t| (t.name.as_str(), t.auto_concurrency, t.per_thread))
            .collect();
        assert_eq!(declared, [("Check the Front", 2, 10), ("Dismiss", 1, 1)]);
        let told = |name: &str| {
            let t = &read.transitions[name];
            (t.enabling_degree, t.waiting_for_free_token)
        };
        assert_eq!(told("Check the Front"), (1, false));
        assert_eq!(told("Dismiss"), (0, true));

        for field in ["auto_concurrency", "per_thread"] {
            let mut bare = state.clone();
            bare["topology"]["transitions"][1]
                .as_object_mut()
                .unwrap()
                .remove(field);
            let refused = decode::<State>("get_state", bare).expect_err("refused");
            assert!(refused.contains(&format!("`{field}`")), "{refused}");
        }
        for field in [
            "switched_on",
            "enabled",
            "in_flight",
            "between_tries",
            "enabling_degree",
            "waiting_for_free_token",
            "counts",
        ] {
            let mut bare = state.clone();
            bare["transitions"]["Dismiss"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            let refused = decode::<State>("get_state", bare).expect_err("refused");
            assert!(refused.contains(&format!("`{field}`")), "{refused}");
        }
    }

    /// A transition says its priority as declared, a number or a
    /// function's name, anything else read as not said, and one that says
    /// none is refused, naming `priority`; its state says whether it is
    /// firable, refused without it, and the priority of its binding, left
    /// out when it has none.
    #[test]
    fn the_declared_priority_the_firable_and_the_bindings_priority_are_read() {
        use crate::reader::PrioritySummary;
        let transition = |name: &str, priority: Value| {
            json!({"name": name, "runs": "thread", "waits_for_launch": false, "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false,
                   "auto_concurrency": 1, "per_thread": 1, "priority": priority})
        };
        let mut state = full_state(json!([
            transition("Dismiss", json!(5.0)),
            transition("Call the Roll", json!("urgency")),
            transition("Inspect", json!(0.0)),
            transition("Odd", json!(true)),
        ]));
        let entry = |enabled: bool, waiting: bool, firable: bool, priority: Option<f64>| {
            let mut entry = json!({"switched_on": true, "enabled": enabled, "reserved": [], "in_flight": [], "between_tries": [],
                                   "enabling_degree": u32::from(enabled && !waiting),
                                   "waiting_for_free_token": waiting, "firable": firable, "waiting_for_thread": false,
                                   "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}});
            if let Some(priority) = priority {
                entry["priority"] = json!(priority);
            }
            entry
        };
        state["transitions"] = json!({
            "Dismiss": entry(true, true, true, Some(5.0)),
            "Call the Roll": entry(true, false, false, Some(2.5)),
            "Inspect": entry(false, false, false, None),
            "Odd": entry(false, false, false, None),
        });
        let read: State = decode("get_state", state.clone()).expect("the state reads");
        let declared: Vec<_> = read
            .topology
            .transitions
            .iter()
            .map(|t| (t.name.as_str(), t.priority.clone()))
            .collect();
        assert_eq!(
            declared,
            [
                ("Dismiss", Some(PrioritySummary::Number(5.0))),
                (
                    "Call the Roll",
                    Some(PrioritySummary::Function {
                        name: "urgency".into()
                    })
                ),
                ("Inspect", Some(PrioritySummary::Number(0.0))),
                ("Odd", None),
            ]
        );
        let told = |name: &str| {
            let t = &read.transitions[name];
            (t.firable, t.priority)
        };
        assert_eq!(told("Dismiss"), (true, Some(5.0)), "waiting and firable");
        assert_eq!(told("Call the Roll"), (false, Some(2.5)), "outranked");
        assert_eq!(told("Inspect"), (false, None), "no binding");

        let mut bare = state.clone();
        bare["topology"]["transitions"][2]
            .as_object_mut()
            .unwrap()
            .remove("priority");
        let refused = decode::<State>("get_state", bare).expect_err("refused");
        assert!(refused.contains("`priority`"), "{refused}");
        for field in ["firable", "waiting_for_thread"] {
            let mut bare = state.clone();
            bare["transitions"]["Call the Roll"]
                .as_object_mut()
                .unwrap()
                .remove(field);
            let refused = decode::<State>("get_state", bare).expect_err("refused");
            assert!(refused.contains(&format!("`{field}`")), "{refused}");
        }
    }

    /// A state says the loaded net's thread limit and what is in use by
    /// `per_thread`, as `threads`, and one without it is refused, the old
    /// `capacity` in its place too: the protocol always sends it.
    #[test]
    fn a_state_says_the_thread_limit_and_one_without_it_is_refused() {
        let mut state = crate::remote::testing::city(0);
        state["threads"] = json!({"limit": 4, "in_use": [[1, 2], [10, 3]]});
        let read: State = decode("get_state", state.clone()).expect("the state reads");
        assert_eq!(
            read.threads,
            ThreadLimit {
                limit: 4,
                in_use: vec![(1, 2), (10, 3)],
                refused: false,
            }
        );
        state.as_object_mut().unwrap().remove("threads");
        let refused = decode::<State>("get_state", state.clone()).expect_err("refused");
        assert!(refused.contains("`threads`"), "{refused}");
        state["capacity"] = json!({"threads": 4, "in_use": [[1, 2], [10, 3]]});
        let refused = decode::<State>("get_state", state.clone()).expect_err("refused");
        assert!(refused.contains("`threads`"), "the old name: {refused}");
        state["threads"] = json!({"threads": 4, "in_use": []});
        let refused = decode::<State>("get_state", state).expect_err("refused");
        assert!(refused.contains("`limit`"), "the old inner name: {refused}");
    }

    /// `threads` says while the system refuses a thread, `refused: true`,
    /// in a state and in an `enabled` that may carry nothing else; absent,
    /// it does not. `false`, which the protocol never writes, is refused
    /// naming the field, as both runners refuse it: the state is not read
    /// and the line is skipped.
    #[test]
    fn threads_say_while_the_system_refuses_a_thread() {
        let mut state = crate::remote::testing::city(0);
        state["threads"] = json!({"limit": 2, "in_use": [[1, 1]], "refused": true});
        let read: State = decode("get_state", state.clone()).expect("the state reads");
        assert_eq!(
            read.threads,
            ThreadLimit {
                limit: 2,
                in_use: vec![(1, 1)],
                refused: true,
            }
        );
        state["threads"] = json!({"limit": 2, "in_use": [[1, 1]]});
        let read: State = decode("get_state", state.clone()).expect("the state reads");
        assert!(!read.threads.refused, "absent, it does not");
        state["threads"]["refused"] = json!(false);
        let refused = decode::<State>("get_state", state).expect_err("refused");
        assert!(refused.contains("`refused`"), "{refused}");

        let begins = notification(
            r#"{"method":"enabled","params":{"transitions":{},
                "threads":{"limit":2,"in_use":[[1,1]],"refused":true},
                "marking_stamp":8,"running":false,"running_stamp":0}}"#,
        );
        assert_eq!(
            begins,
            Notification::Enabled {
                transitions: BTreeMap::new(),
                threads: Some(ThreadLimit {
                    limit: 2,
                    in_use: vec![(1, 1)],
                    refused: true,
                }),
                marking_stamp: 8,
                running: false,
                running_stamp: 0,
            },
            "the refusal alone"
        );
        let line = r#"{"method":"enabled","params":{"transitions":{},
            "threads":{"limit":2,"in_use":[],"refused":false},
            "marking_stamp":9,"running":false,"running_stamp":0}}"#;
        assert!(parse_line(line).is_none(), "skipped");
    }

    /// `enabled` tells, by name, each transition whose enabling degree,
    /// waiting, firable or waiting for a thread changed, and is enabled
    /// while either of the first two is said, firable or not; an entry that
    /// leaves one of the four out does not read, nor does the enabled set as
    /// a list, as it was before, and the line is skipped. The thread limit
    /// comes, as `threads`, when what is in use changed, and then the
    /// transitions may be none.
    #[test]
    fn enabled_tells_each_transition_that_changed_by_name() {
        let n = notification(
            r#"{"method":"enabled","params":{"transitions":{
                "Check the Front":{"enabling_degree":2,"waiting_for_free_token":false,
                                   "firable":false,"waiting_for_thread":false},
                "Dismiss":{"enabling_degree":0,"waiting_for_free_token":true,"firable":true,
                           "waiting_for_thread":false},
                "Inspect":{"enabling_degree":1,"waiting_for_free_token":false,"firable":true,
                           "waiting_for_thread":true}},
                "marking_stamp":7,"running":false,"running_stamp":0}}"#,
        );
        let enabling =
            |enabling_degree, waiting_for_free_token, firable, waiting_for_thread| Enabling {
                enabling_degree,
                waiting_for_free_token,
                firable,
                waiting_for_thread,
                ..Enabling::default()
            };
        assert_eq!(
            n,
            Notification::Enabled {
                transitions: BTreeMap::from([
                    (
                        "Check the Front".to_string(),
                        enabling(2, false, false, false)
                    ),
                    ("Dismiss".to_string(), enabling(0, true, true, false)),
                    ("Inspect".to_string(), enabling(1, false, true, true)),
                ]),
                threads: None,
                marking_stamp: 7,
                running: false,
                running_stamp: 0,
            }
        );
        let threads = notification(
            r#"{"method":"enabled","params":{"transitions":{},
                "threads":{"limit":4,"in_use":[[1,2],[10,3]]},
                "marking_stamp":8,"running":false,"running_stamp":0}}"#,
        );
        assert_eq!(
            threads,
            Notification::Enabled {
                transitions: BTreeMap::new(),
                threads: Some(ThreadLimit {
                    limit: 4,
                    in_use: vec![(1, 2), (10, 3)],
                    refused: false,
                }),
                marking_stamp: 8,
                running: false,
                running_stamp: 0,
            },
            "the threads alone"
        );
        assert!(
            enabling(2, false, false, false).enabled(),
            "enabled and outranked is enabled"
        );
        assert!(
            enabling(0, true, true, false).enabled(),
            "waiting is enabled"
        );
        assert!(
            enabling(1, false, true, true).enabled(),
            "waiting for a thread is enabled"
        );
        assert!(!enabling(0, false, false, false).enabled());
        assert_eq!(n.state_stamp(), None, "it moves no stamp");
        assert!(
            read_notification(
                "enabled",
                json!({"transitions": ["Check the Front"], "marking_stamp": 7,
                       "running": false, "running_stamp": 0})
            )
            .is_err()
        );
        for field in [
            "enabling_degree",
            "waiting_for_free_token",
            "firable",
            "waiting_for_thread",
        ] {
            let mut entry = json!({"enabling_degree": 1, "waiting_for_free_token": false,
                                   "firable": true, "waiting_for_thread": false});
            entry.as_object_mut().unwrap().remove(field);
            let refused = read_notification(
                "enabled",
                json!({"transitions": {"Dismiss": entry}, "marking_stamp": 7,
                       "running": false, "running_stamp": 0}),
            )
            .expect_err("refused");
            assert!(refused.contains(&format!("`{field}`")), "{refused}");
        }
    }

    /// `function_returned` names the firing whose abandoned function
    /// returned, and what went wrong as it ended, if anything did; it is a
    /// state notification: it moves the marking stamp by one.
    #[test]
    fn a_function_returned_is_read_and_moves_the_stamp() {
        assert!(Notification::METHODS.contains(&"function_returned"));
        let n = notification(
            r#"{"method":"function_returned","params":{"firing":3,"transition":"Dry",
                "marking_stamp":6,"running":false,"running_stamp":0}}"#,
        );
        assert_eq!(
            n,
            Notification::FunctionReturned {
                firing: 3,
                transition: "Dry".into(),
                generation: None,
                error: None,
                subnet_marking_stamps: BTreeMap::new(),
                outer_marking_stamp: None,
                marking_stamp: 6,
                running: false,
                running_stamp: 0,
            }
        );
        // The Rust runner's line, word for word.
        let failed = notification(
            r#"{"method":"function_returned","params":{"firing":4,"transition":"Dry",
                "generation":2,"error":"panicked: Cracked dish broke as it cooled",
                "subnet_marking_stamps":{"Kiln":5},"marking_stamp":9,"running":false,"running_stamp":0}}"#,
        );
        assert_eq!(
            failed,
            Notification::FunctionReturned {
                firing: 4,
                transition: "Dry".into(),
                generation: Some(2),
                error: Some("panicked: Cracked dish broke as it cooled".into()),
                subnet_marking_stamps: BTreeMap::from([("Kiln".to_string(), 5)]),
                outer_marking_stamp: None,
                marking_stamp: 9,
                running: false,
                running_stamp: 0,
            }
        );
        let earlier = notification(
            r#"{"method":"function_returned","params":{"firing":3,"transition":"Dry",
                "generation":1,"marking_stamp":7,"running":false,"running_stamp":0}}"#,
        );
        assert!(
            matches!(
                earlier,
                Notification::FunctionReturned {
                    generation: Some(1),
                    ..
                }
            ),
            "of an earlier generation: {earlier:?}"
        );
        assert_eq!(n.state_stamp(), Some(6));
        assert_eq!(n.running(), says(false));
        assert!(!n.fires(), "nothing fires");
        assert_eq!((n.subnet_stamps(), n.outer_stamp()), (None, None));
        // What an abandoned function kept at a port comes free at its
        // return, a change of the port for the net across (§12.7).
        let across = notification(
            r#"{"method":"function_returned","params":{"firing":3,"transition":"Dry",
                "subnet_marking_stamps":{"Rack":4},"outer_marking_stamp":9,
                "marking_stamp":8,"running":false,"running_stamp":0}}"#,
        );
        assert_eq!(
            across.subnet_stamps(),
            Some(&BTreeMap::from([("Rack".to_string(), 4)]))
        );
        assert_eq!(across.outer_stamp(), Some(9));
    }

    /// `held` tells who holds a net a token carries and the room its holder
    /// reserved there, inside `nested`: a state notification of that net,
    /// moving its marking stamp by one. `places` is absent when no room
    /// changed; a line without `held_by` is refused, naming it.
    #[test]
    fn a_held_line_is_read_inside_nested_and_moves_the_held_nets_stamp() {
        assert!(Notification::METHODS.contains(&"held"));
        let n = notification(
            r#"{"method":"nested","params":{"path":[{"place":"Crates","token":"4","net":""}],
                "nested_id":"7","event":{"method":"held","params":{
                "held_by":[{"firing":9,"transition":"Pack","reserved":true}],
                "places":[{"place":"Slots","coming":1}],
                "marking_stamp":3,"running":false,"running_stamp":0}},
                "marking_stamp":12,"running":false,"running_stamp":0}}"#,
        );
        let Notification::Nested { event, .. } = &n else {
            panic!("a nested line: {n:?}");
        };
        assert_eq!(
            **event,
            Notification::Held {
                held_by: vec![Holder {
                    firing: 9,
                    transition: "Pack".into(),
                    nested_id: None,
                    reserved: true,
                    between_tries: false,
                    cancel_asked: false,
                }],
                places: vec![HeldPlace {
                    place: "Slots".into(),
                    coming: 1,
                }],
                marking_stamp: 3,
                running: false,
                running_stamp: 0,
            }
        );
        assert_eq!(event.state_stamp(), Some(3));
        assert_eq!(event.running(), says(false));
        assert!(!event.fires());
        let let_go = read_notification(
            "held",
            json!({"held_by": [], "marking_stamp": 4, "running": true, "running_stamp": 1}),
        )
        .expect("read")
        .expect("known");
        assert_eq!(
            let_go,
            Notification::Held {
                held_by: vec![],
                places: vec![],
                marking_stamp: 4,
                running: true,
                running_stamp: 1,
            }
        );
        let refused = read_notification(
            "held",
            json!({"marking_stamp": 4,
                                                       "running": true, "running_stamp": 1}),
        )
        .expect_err("refused");
        assert!(refused.contains("`held_by`"), "{refused}");
    }

    /// A Rust detail, and an earlier runner's with `detachable`, are read as
    /// they are.
    #[test]
    fn a_rust_detail_is_read_as_a_free_value() {
        for detail in [
            json!({"params": ["u32"]}),
            json!({"params": ["u32"], "detachable": true}),
        ] {
            let mut value = crate::remote::testing::transition("Sort");
            value["detail"] = detail.clone();
            let transition: Transition = serde_json::from_value(value).expect("it reads");
            assert_eq!(transition.detail, Some(detail));
        }
    }

    #[test]
    fn an_unknown_notification_is_skipped() {
        assert_eq!(
            parse_line(r#"{"method":"teleported","params":{"marking_stamp":3}}"#),
            None
        );
    }

    #[test]
    fn a_line_that_is_not_an_object_is_skipped() {
        assert_eq!(parse_line("[1, 2]"), None);
        assert_eq!(parse_line("not json at all"), None);
        assert_eq!(parse_line(r#"{"neither": true}"#), None);
    }

    #[test]
    fn a_stream_gap_is_read_with_or_without_a_reason() {
        let gap = notification(r#"{"method":"stream_gap","params":{"reason":"evicted"}}"#);
        assert_eq!(
            gap,
            Notification::StreamGap {
                reason: "evicted".into()
            }
        );
        assert_eq!((gap.state_stamp(), gap.running()), (None, None));
        let gap = notification(r#"{"method":"stream_gap","params":{}}"#);
        assert_eq!(
            gap,
            Notification::StreamGap {
                reason: "unknown".into()
            }
        );
    }

    /// Each projection a relay holds, with its address and the members
    /// `set_filter` gave it: a filter, places and a prefix, each kept as
    /// written and only when it is there.
    #[test]
    fn a_relays_projection_lists_every_filter_held_on_the_net_or_none() {
        let held = notification(
            r#"{"method":"projection","params":{"net_id":"n-1","filters":[
                {"filter":{"function":"one_of","key":"class","values":["Mammal"]}},
                {"nested_id":"4","filter":{"function":"equal","key":"class","value":"Bird"},
                 "places":["Forest"],"prefix":"Fo"},
                {"nested_id":"5","prefix":"Fo"}]}}"#,
        );
        let mammals = json!({"function": "one_of", "key": "class", "values": ["Mammal"]});
        let birds = json!({"function": "equal", "key": "class", "value": "Bird"});
        assert_eq!(
            held,
            Notification::Projection {
                filters: vec![
                    HeldFilter {
                        nested_id: None,
                        filter: Some(mammals.clone()),
                        places: None,
                        prefix: None,
                    },
                    HeldFilter {
                        nested_id: Some("4".into()),
                        filter: Some(birds.clone()),
                        places: Some(json!(["Forest"])),
                        prefix: Some(json!("Fo")),
                    },
                    HeldFilter {
                        nested_id: Some("5".into()),
                        filter: None,
                        places: None,
                        prefix: Some(json!("Fo")),
                    },
                ],
            }
        );
        let Notification::Projection { filters } = &held else {
            unreachable!()
        };
        let members: Vec<Value> = filters
            .iter()
            .map(|held| Value::Object(held.projection()))
            .collect();
        assert_eq!(
            members,
            [
                json!({"filter": mammals}),
                json!({"filter": birds, "places": ["Forest"], "prefix": "Fo"}),
                json!({"prefix": "Fo"}),
            ],
            "as set_filter carries them"
        );
        assert_eq!((held.state_stamp(), held.running()), (None, None));
        let none =
            notification(r#"{"method":"projection","params":{"net_id":"n-1","filters":[]}}"#);
        assert_eq!(none, Notification::Projection { filters: vec![] });
        let unsaid = notification(r#"{"method":"projection","params":{"net_id":"n-1"}}"#);
        assert_eq!(unsaid, Notification::Projection { filters: vec![] });
    }

    #[test]
    fn a_nested_notification_wraps_one_read_as_a_line_is() {
        let n = notification(
            r#"{"method":"nested","params":{"path":[{"place":"Depot","token":"17","net":"cabin"}],
                "nested_id":"3",
                "event":{"method":"launched","params":{"firing":1,"transition":"Sit",
                         "launched_at":"2026-12-08T10:00:00.000Z","tokens":[{"arc":"guest","place":"Door","id":"1","does":"take"}],
                         "marking_stamp":4,"running":false,"running_stamp":0}},
                "marking_stamp":42,"running":true,"running_stamp":1}}"#,
        );
        let Notification::Nested {
            path,
            nested_id,
            event,
            marking_stamp,
            running,
            running_stamp,
        } = &n
        else {
            panic!("not nested: {n:?}");
        };
        assert_eq!(
            (&path[..], nested_id.as_str()),
            (&[PathStep::token("Depot", "17", "cabin")][..], "3")
        );
        assert_eq!((*marking_stamp, *running, *running_stamp), (42, true, 1));
        assert_eq!(event.state_stamp(), Some(4), "the inner stamp is inside");
        assert!(
            matches!(**event, Notification::Launched { ref transition, .. } if transition == "Sit")
        );
        assert_eq!(
            n.state_stamp(),
            None,
            "not a state notification of the outer net"
        );
        assert_eq!(n.running(), says(true));

        // One around a method this viewer does not know is skipped, quietly.
        assert_eq!(
            parse_line(
                r#"{"method":"nested","params":{"path":[{"place":"p"}],"nested_id":"3",
                    "event":{"method":"teleported","params":{}},"marking_stamp":1,
                    "running":false,"running_stamp":0}}"#
            ),
            None
        );
        // One around a known method that does not read is skipped too.
        assert_eq!(
            parse_line(
                r#"{"method":"nested","params":{"path":[{"place":"p"}],"nested_id":"3",
                    "event":{"method":"added","params":{"place":7,"id":"1","label":"x",
                             "marking_stamp":1,"running":false,"running_stamp":0}},
                    "marking_stamp":1,"running":false,"running_stamp":0}}"#
            ),
            None
        );
    }

    #[test]
    fn nets_nested_places_and_an_inner_state_are_read() {
        let mut value = full_state(json!([]));
        value["net"] = json!("cabin");
        value["marking_stamp"] = json!(2);
        value["path"] = json!([{"place": "Depot", "token": "1", "net": "cabin"}]);
        value["nested_id"] = json!("3");
        value["template"] = json!("Cabin");
        value["topology"]["places"] = json!([
            {"name": "Depot", "type_name": null, "serializable": false, "nested": true,
             "stepping": "passive"},
            plain_place("Door"),
        ]);
        value["marking"] = json!({"places": {"Depot": {"count": 1, "tokens": [
            {"id": "1", "label": "Bus", "nets": [
                {"name": "cabin", "nested_id": "3",
                 "path": [{"place": "Depot", "token": "1", "net": "cabin"}],
                 "template": "Cabin", "marking_stamp": 2, "count": 2, "unknown": true}]},
            {"id": "2", "label": "Tram"},
        ]}}});
        let state: State = decode("get_state", value).expect("it reads");
        assert_eq!(state.nested_id.as_deref(), Some("3"));
        assert_eq!(state.template.as_deref(), Some("Cabin"));
        assert_eq!(
            state.path.as_deref(),
            Some(&[PathStep::token("Depot", "1", "cabin")][..])
        );
        let places = &state.topology.places;
        assert!(places[0].nested);
        assert_eq!(places[0].stepping.as_deref(), Some("passive"));
        assert!(!places[1].nested);
        assert_eq!(
            places[1].stepping, None,
            "a place that holds no nets has no rule"
        );
        let tokens = &state.marking.places["Depot"].tokens;
        let nets = tokens[0].nets.as_ref().expect("the bus holds a net");
        assert_eq!(
            nets[..],
            [NetRef {
                name: "cabin".into(),
                nested_id: "3".into(),
                path: vec![PathStep::token("Depot", "1", "cabin")],
                template: Some("Cabin".into()),
                marking_stamp: 2,
                count: 2,
            }]
        );
        assert_eq!(tokens[1].nets, None, "absent means none");
    }

    #[test]
    fn a_path_is_a_list_of_steps_whose_names_hold_any_character() {
        // A place named with `/` and one starting with `#`, which version 1
        // could not spell, and a subnet's step, which names a place alone.
        let n = notification(
            r##"{"method":"nested","params":{"path":[
                    {"place":"Depot/North","token":"17","net":"cabin/main"},
                    {"place":"Level 3"},
                    {"place":"#Lobby","token":"4","net":"","extra":1}],
                "nested_id":"9",
                "event":{"method":"added","params":{"place":"#Door/1","id":"2","label":"x",
                         "marking_stamp":3,"running":false,"running_stamp":0}},
                "marking_stamp":7,"running":false,"running_stamp":0}}"##,
        );
        let Notification::Nested { path, event, .. } = &n else {
            panic!("not nested: {n:?}");
        };
        assert_eq!(
            path[..],
            [
                PathStep::token("Depot/North", "17", "cabin/main"),
                PathStep::subnet("Level 3"),
                PathStep::token("#Lobby", "4", ""),
            ]
        );
        assert!(
            matches!(**event, Notification::Added { ref place, .. } if place == "#Door/1"),
            "a place name is read as given"
        );
        assert_eq!(
            super::super::path_text(path),
            "Depot/North/#17/cabin/main > Level 3 > #Lobby/#4/",
            "breadcrumb text, for display only"
        );

        // A step must name its place, and a token's net by both its token
        // and its name; a path that does not read is one the viewer does
        // not know, and the rest of the line still reads.
        for bad in [
            json!("transit/Depot/#17/cabin"),
            json!([{"token": "1", "net": "cabin"}]),
            json!([{"place": "Depot", "token": "1"}]),
            json!([{"place": "Depot", "net": "cabin"}]),
            json!([{"place": 3}]),
            json!([{"place": "Depot", "token": 1, "net": "cabin"}]),
        ] {
            let page: PlaceTokens = serde_json::from_value(
                json!({"place": "Door", "marking_stamp": 3, "count": 0, "offset": 0,
                       "limit": 200, "tokens": [],
                       "running": false, "running_stamp": 0, "has_more": false, "path": bad,
                       "nested_id": "3"}),
            )
            .expect("the page reads");
            assert_eq!(page.path, None, "{bad}");
            assert_eq!(page.nested_id.as_deref(), Some("3"));
        }
        let mut state = full_state(json!([]));
        state["path"] = json!([]);
        state["net"] = json!("transit");
        let state: State = decode("get_state", state).expect("it reads");
        assert_eq!(state.path.as_deref(), Some(&[][..]), "the loaded net");
    }

    #[test]
    fn keys_ride_on_produced_entries_added_mutated_and_tokens_leniently() {
        let n = notification(
            r##"{"method":"landed","params":{"firing":2,"transition":"Settle",
                "produced":[{"arc":"bird","place":"Wetland","id":"9","label":"Robin","fill":null,
                             "keys":{"species":"Robin","legs":2,"weight":0.5,
                                     "wings":2.0,"eggs":18446744073709551615,"nest":null}},
                            {"arc":"kite","place":"Sky","id":"10","label":"Kite","fill":"#ff0000"}],
                "duration_ms":1.0,"marking_stamp":4,"running":false,"running_stamp":0}}"##,
        );
        let Notification::Landed { produced, .. } = n else {
            panic!("not landed");
        };
        assert_eq!(produced[0].fill, None, "null is no fill");
        let keys = produced[0].keys.as_ref().expect("keys");
        assert_eq!(keys["species"], KeyValue::from("Robin"));
        assert_eq!(keys["legs"], KeyValue::Int(2));
        assert_eq!(
            keys["weight"],
            KeyValue::Float(0.5),
            "a number with a fraction"
        );
        assert_eq!(
            keys["wings"],
            KeyValue::Float(2.0),
            "written with a fraction, a fraction"
        );
        assert!(!keys.contains_key("eggs"), "too large for a whole number");
        assert!(!keys.contains_key("nest"), "null is no key value");
        assert_eq!(
            (produced[1].fill.as_deref(), &produced[1].keys),
            (Some("#ff0000"), &None)
        );

        let n = notification(
            r#"{"method":"mutated","params":{"place":"Forest","id":"1",
                "keys":{"class":"Bird","flies":true},"marking_stamp":5,"running":false,"running_stamp":0}}"#,
        );
        let Notification::Mutated { keys, label, .. } = n else {
            panic!("not mutated");
        };
        assert_eq!(label, None);
        assert_eq!(keys.expect("keys")["flies"], KeyValue::Bool(true));
        let n = notification(
            r#"{"method":"added","params":{"place":"Forest","id":"1","label":"x","keys":[1],
                "marking_stamp":6,"running":false,"running_stamp":0}}"#,
        );
        assert!(
            matches!(n, Notification::Added { keys: None, .. }),
            "keys that are not an object are none"
        );

        let token: Token = serde_json::from_value(json!({"id": "1", "label": "x"})).unwrap();
        assert_eq!(token.keys, None, "absent means the place declares none");
    }

    #[test]
    fn hidden_is_a_state_notification() {
        let n = notification(
            r#"{"method":"hidden","params":{"kind":"added","place":"Forest","marking_stamp":7,
            "running":true,"running_stamp":1}}"#,
        );
        assert_eq!(
            n,
            Notification::Hidden {
                kind: "added".into(),
                place: "Forest".into(),
                port: None,
                subnet_marking_stamps: BTreeMap::new(),
                outer_marking_stamp: None,
                marking_stamp: 7,
                running: true,
                running_stamp: 1,
            }
        );
        assert_eq!((n.state_stamp(), n.running()), (Some(7), says(true)));
    }

    /// Every shape of filter protocol §13.2 gives reads, as the runners
    /// read it: the comparisons with a fixed value or a parameter, `one_of`,
    /// `all_of`, `absent`, `present`, a designer's filter by its name and a
    /// filter over all; a member given as `null` is absent.
    #[test]
    fn a_keyed_arc_carries_its_filter_in_every_shape() {
        let read = |filter: Value| -> Filter {
            let arc: TopologyArc = serde_json::from_value(json!({
                "name": "parcel", "place": "Dock", "transition": "Weigh", "direction": "in",
                "does": "take", "filter": filter,
            }))
            .expect("it reads");
            arc.filter.expect("a filter")
        };
        let compare = |comparison, key: &str, operand| Filter::Compare {
            comparison,
            key: key.into(),
            operand,
        };
        assert_eq!(
            read(json!({"function": "greater_than", "key": "weight", "value": 20.5})),
            compare(
                Comparison::GreaterThan,
                "weight",
                Operand::Value(KeyValue::Float(20.5))
            )
        );
        assert_eq!(
            read(json!({"function": "greater_than", "key": "weight", "value": 20})),
            compare(
                Comparison::GreaterThan,
                "weight",
                Operand::Value(KeyValue::Int(20))
            ),
            "a whole number as written"
        );
        assert_eq!(
            read(json!({"function": "at_most", "key": "weight", "parameter": "limit"})),
            compare(
                Comparison::AtMost,
                "weight",
                Operand::Parameter("limit".into())
            )
        );
        for (name, comparison) in [
            ("equal", Comparison::Equal),
            ("not_equal", Comparison::NotEqual),
            ("less_than", Comparison::LessThan),
            ("at_least", Comparison::AtLeast),
        ] {
            assert_eq!(
                read(json!({"function": name, "key": "flying", "value": true})),
                compare(comparison, "flying", Operand::Value(KeyValue::Bool(true)))
            );
        }
        assert_eq!(
            read(json!({"function": "one_of", "key": "zone", "values": [7, 9]})),
            Filter::OneOf {
                key: "zone".into(),
                values: vec![KeyValue::Int(7), KeyValue::Int(9)],
            }
        );
        assert_eq!(
            read(json!({"function": "all_of", "filters": [
                {"function": "present", "key": "courier"},
                {"function": "absent", "key": "class"}]})),
            Filter::AllOf {
                filters: vec![
                    Filter::Present {
                        key: "courier".into()
                    },
                    Filter::Absent {
                        key: "class".into()
                    },
                ],
            }
        );
        assert_eq!(
            read(json!({"function": "two_heaviest", "over": "all"})),
            Filter::Function {
                name: "two_heaviest".into(),
                over_all: true,
            }
        );
        assert_eq!(
            read(json!({"function": "even_zone"})),
            Filter::Function {
                name: "even_zone".into(),
                over_all: false,
            }
        );
        assert_eq!(
            read(json!({"function": "absent", "key": "courier", "value": null, "over": null})),
            Filter::Absent {
                key: "courier".into()
            },
            "a member given as null is absent"
        );
    }

    /// A filter with no `function`, or whose members do not fit its
    /// function, refuses the arc, and with it the topology, as it does in
    /// the runners (protocol §13.2); an arc's `filter` of `null` is none.
    #[test]
    fn a_filter_that_does_not_fit_its_function_refuses_the_topology() {
        let topology = |filter: Value| {
            full_topology(
                json!([plain_place("Dock")]),
                json!([crate::remote::testing::transition("Weigh")]),
                json!([{"name": "parcel", "place": "Dock", "transition": "Weigh",
                        "direction": "in", "does": "take", "filter": filter}]),
            )
        };
        for bad in [
            json!({}),
            json!(["equal"]),
            json!({"clauses": [{"key": "class", "values": ["Bird"]}]}),
            json!({"key": "zone", "values": [7]}),
            json!({"function": 3}),
            json!({"function": "equal", "key": "zone"}),
            json!({"function": "equal", "value": 7}),
            json!({"function": "equal", "key": "zone", "value": 7, "parameter": "home"}),
            json!({"function": "equal", "key": "zone", "value": [7]}),
            json!({"function": "equal", "key": "zone", "value": null}),
            json!({"function": "equal", "key": "zone", "parameter": 7}),
            json!({"function": "equal", "key": "zone", "value": 7, "values": [7]}),
            json!({"function": "one_of", "key": "zone", "values": []}),
            json!({"function": "one_of", "key": "zone", "values": [null]}),
            json!({"function": "one_of", "key": "zone", "value": 7}),
            json!({"function": "all_of", "filters": []}),
            json!({"function": "all_of", "filters": [{"key": "zone"}]}),
            json!({"function": "absent"}),
            json!({"function": "present", "key": "courier", "value": 1}),
            // Gone from the wire: now a designer's name, which has no members.
            json!({"function": "equal_to_input", "key": "name", "input": "Orders",
                   "input_key": "courier"}),
            json!({"function": "even_zone", "key": "zone"}),
            json!({"function": "two_heaviest", "over": "some"}),
        ] {
            assert!(
                serde_json::from_value::<Topology>(topology(bad.clone())).is_err(),
                "{bad}"
            );
        }
        let none: Topology = serde_json::from_value(topology(Value::Null)).expect("it reads");
        assert_eq!(none.arcs[0].filter, None);
    }

    /// A transition's guard reads in every shape protocol §13.5 gives, as
    /// the runners read it: `same_key` with its two arcs in the order
    /// written, `all_of`, and a designer's guard by its name, any function
    /// this version does not know being one; a member given as `null` is
    /// absent, and so is a `guard` of `null`.
    #[test]
    fn a_transition_carries_its_guard_in_every_shape() {
        let read = |guard: Value| -> Option<Guard> {
            let mut load = crate::remote::testing::transition("Load");
            load["guard"] = guard;
            let topology: Topology =
                serde_json::from_value(full_topology(json!([]), json!([load]), json!([])))
                    .expect("it reads");
            topology.transitions[0].guard.clone()
        };
        let side = |arc: &str, key: &str| ArcKey {
            arc: arc.into(),
            key: key.into(),
        };
        let pair = Guard::SameKey {
            arcs: [side("van", "zone"), side("parcel", "zone")],
        };
        assert_eq!(
            read(json!({"function": "same_key",
                        "arcs": [{"arc": "van", "key": "zone"}, {"arc": "parcel", "key": "zone"}]})),
            Some(pair.clone()),
            "the arcs in the order written"
        );
        let fits = Guard::Function {
            name: "fits".into(),
        };
        assert_eq!(read(json!({"function": "fits"})), Some(fits.clone()));
        assert_eq!(
            read(json!({"function": "all_of", "guards": [
                {"function": "same_key",
                 "arcs": [{"arc": "van", "key": "zone"}, {"arc": "parcel", "key": "zone"}]},
                {"function": "all_of", "guards": [{"function": "fits"}]}]})),
            Some(Guard::AllOf {
                guards: vec![
                    pair,
                    Guard::AllOf {
                        guards: vec![fits.clone()],
                    },
                ],
            })
        );
        assert_eq!(
            read(json!({"function": "fits", "arcs": null})),
            Some(fits),
            "a member given as null is absent"
        );
        assert_eq!(read(Value::Null), None);
        let unguarded: Topology = serde_json::from_value(full_topology(
            json!([]),
            json!([crate::remote::testing::transition("Load")]),
            json!([]),
        ))
        .expect("it reads");
        assert_eq!(unguarded.transitions[0].guard, None);
    }

    /// A guard that is not an object, has no string `function` or names
    /// it by the empty string, or whose members do not fit its function,
    /// refuses the topology, as it does in the runners (protocol §13.5): a
    /// designer's guard has no members, `same_key` exactly two `{"arc",
    /// "key"}` of non-empty strings naming two arcs, and `all_of` a
    /// non-empty list of guards.
    #[test]
    fn a_guard_that_does_not_fit_its_function_refuses_the_topology() {
        for bad in [
            json!("fits"),
            json!(["fits"]),
            json!({}),
            json!({"arcs": []}),
            json!({"function": 3}),
            json!({"function": ""}),
            json!({"function": "fits", "reads": ["parcel"]}),
            json!({"function": "same_key"}),
            json!({"function": "same_key", "arcs": [{"arc": "parcel", "key": "zone"}]}),
            json!({"function": "same_key", "arcs": [
                {"arc": "parcel", "key": "zone"}, {"arc": "van", "key": "zone"},
                {"arc": "truck", "key": "zone"}]}),
            json!({"function": "same_key",
                   "arcs": [{"arc": "parcel", "key": "zone"}, {"arc": "parcel", "key": "id"}]}),
            json!({"function": "same_key",
                   "arcs": [{"arc": "parcel", "key": "zone"}, {"arc": "van", "key": ""}]}),
            json!({"function": "same_key",
                   "arcs": [{"arc": "parcel", "key": "zone"}, {"arc": "van", "key": 7}]}),
            json!({"function": "same_key",
                   "arcs": [{"arc": "parcel", "key": "zone", "also": 1},
                            {"arc": "van", "key": "zone"}]}),
            json!({"function": "same_key", "arcs": [{"arc": "parcel", "key": "zone"}, "van"]}),
            json!({"function": "same_key", "key": "zone"}),
            json!({"function": "all_of"}),
            json!({"function": "all_of", "guards": []}),
            json!({"function": "all_of", "guards": [{"no": "function"}]}),
            json!({"function": "all_of", "guards": [{"function": "fits"}], "arcs": []}),
        ] {
            let mut load = crate::remote::testing::transition("Load");
            load["guard"] = bad.clone();
            let topology = full_topology(json!([]), json!([load]), json!([]));
            assert!(
                serde_json::from_value::<Topology>(topology).is_err(),
                "{bad}"
            );
        }
    }

    /// A transition's placement function reads by its name alone (protocol
    /// §5.1); one of `null`, or none, is none. One that is not an object,
    /// has no string `function` or names it by the empty string, or has
    /// any member beside it, even `null`, refuses the topology, as it does
    /// in the runners.
    #[test]
    fn a_transition_carries_its_placement_function_by_its_name_alone() {
        let read = |placement: Option<Value>| {
            let mut line_up = crate::remote::testing::transition("Line Up");
            if let Some(placement) = placement {
                line_up["placement_function"] = placement;
            }
            serde_json::from_value::<Topology>(full_topology(
                json!([]),
                json!([line_up]),
                json!([]),
            ))
            .map(|topology| topology.transitions[0].placement_function.clone())
        };
        assert_eq!(
            read(Some(json!({"function": "soup_salad_soup"}))).expect("it reads"),
            Some("soup_salad_soup".to_string())
        );
        assert_eq!(read(Some(Value::Null)).expect("it reads"), None);
        assert_eq!(read(None).expect("it reads"), None);
        for bad in [
            json!("soup_salad_soup"),
            json!(["soup_salad_soup"]),
            json!({}),
            json!({"name": "soup_salad_soup"}),
            json!({"function": 3}),
            json!({"function": null}),
            json!({"function": ""}),
            json!({"function": "soup_salad_soup", "arcs": ["soups_out", "salad_out"]}),
            json!({"function": "soup_salad_soup", "arcs": null}),
        ] {
            assert!(read(Some(bad.clone())).is_err(), "{bad}");
        }
    }

    /// A place's keys in declared order, each with its kind and whether a
    /// token may lack it; anything but a kind of the four words, or an
    /// `optional` that is neither true nor false, refuses the topology.
    #[test]
    fn a_place_carries_its_keys_with_their_kinds() {
        // A place's keys in declared order, each with its kind, a field
        // this version does not know ignored.
        let place: Place = serde_json::from_value(json!({"name": "Forest", "type_name": null,
                                                         "serializable": false, "keys": [
            {"name": "species", "kind": "string"}, {"name": "legs", "kind": "whole"},
            {"name": "flies", "kind": "boolean", "since": 2}, {"name": "weight", "kind": "real"},
        ]}))
        .unwrap();
        let key = |name: &str, kind| Key {
            name: name.into(),
            kind,
            optional: None,
        };
        assert_eq!(
            place.keys,
            [
                key("species", KeyKind::Str),
                key("legs", KeyKind::Int),
                key("flies", KeyKind::Bool),
                key("weight", KeyKind::Float),
            ]
        );
        // A key a token may lack says so, and only then; `null` is its
        // absence.
        let place: Place = serde_json::from_value(json!({"name": "Dock", "type_name": null,
                                                         "serializable": false, "keys": [
            {"name": "courier", "kind": "string", "optional": true},
            {"name": "zone", "kind": "whole", "optional": false},
            {"name": "weight", "kind": "real", "optional": null},
        ]}))
        .unwrap();
        let summaries: Vec<crate::reader::KeySummary> =
            place.keys.iter().map(Key::summary).collect();
        assert_eq!(
            summaries,
            [
                crate::reader::KeySummary::new("courier", KeyKind::Str, true),
                crate::reader::KeySummary::new("zone", KeyKind::Int, false),
                crate::reader::KeySummary::new("weight", KeyKind::Float, false),
            ]
        );
        let keyed = |name: &str, keys: Value| {
            let mut place = plain_place(name);
            place["keys"] = keys;
            place
        };
        for odd in [json!("yes"), json!(1)] {
            let keys = json!([{"name": "courier", "kind": "string", "optional": odd}]);
            assert!(
                serde_json::from_value::<Place>(keyed("Dock", keys)).is_err(),
                "{odd}"
            );
        }
        let bare: Place = serde_json::from_value(plain_place("Sky")).unwrap();
        assert!(bare.keys.is_empty());
        // A kind that is not one of the four words, or none, refuses the
        // place, and with it the topology.
        for odd in [json!("integer"), json!("Real"), json!(1), Value::Null] {
            let keys = json!([{"name": "weight", "kind": odd}]);
            assert!(
                serde_json::from_value::<Place>(keyed("Forest", keys)).is_err(),
                "{odd}"
            );
        }
        assert!(serde_json::from_value::<Place>(keyed("Forest", json!([{"name": "w"}]))).is_err());
        let topology = full_topology(
            json!([keyed(
                "Forest",
                json!([{"name": "weight", "kind": "decimal"}])
            )]),
            json!([]),
            json!([]),
        );
        assert!(serde_json::from_value::<Topology>(topology).is_err());
    }

    /// Protocol §5.1: an arc carries its name, and an input arc what it
    /// does, the list it declares, a number or every token with how many
    /// must be present, or none for one token, and an inhibitor arc its
    /// count. What an arc does is kept as written, a word this version does
    /// not know with it; a `list_of` that is neither a number of 1 or more
    /// nor `"all"`, or a count that is no number, refuses the arc, and with
    /// it the topology, and so does an arc with no name.
    #[test]
    fn an_arc_reads_its_name_what_it_does_and_how_many() {
        let arc = |fields: Value| -> Result<TopologyArc, serde_json::Error> {
            let mut value = json!({"name": "parcels", "place": "Staging Area",
                                   "transition": "Dispatch Truck", "direction": "in"});
            if let (Some(arc), Value::Object(fields)) = (value.as_object_mut(), fields) {
                arc.extend(fields);
            }
            serde_json::from_value(value)
        };
        let reset = arc(json!({"does": "take", "list_of": "all", "at_least": 0})).unwrap();
        assert_eq!(
            (
                reset.name.as_str(),
                reset.does.as_deref(),
                reset.list_of,
                reset.count,
                reset.at_least
            ),
            ("parcels", Some("take"), Some(ListOf::All), None, Some(0))
        );
        let read = arc(json!({"does": "read"})).unwrap();
        assert_eq!(
            (
                read.does.as_deref(),
                read.list_of,
                read.count,
                read.at_least
            ),
            (Some("read"), None, None, None)
        );
        for count in [1, 2] {
            let listed = arc(json!({"does": "take", "list_of": count})).unwrap();
            assert_eq!(
                (listed.list_of, listed.count),
                (Some(ListOf::Number(count)), None)
            );
        }
        let inhibitor = arc(json!({"does": "inhibit", "count": 1})).expect("it reads");
        assert_eq!(
            (inhibitor.does.as_deref(), inhibitor.count),
            (Some("inhibit"), Some(Count::Number(1)))
        );
        let odd = [
            json!("some"),
            json!("1"),
            json!("ALL"),
            json!(-1),
            json!(1.5),
            json!(true),
            json!([1]),
            json!({"all": true}),
        ];
        for odd in &odd {
            assert!(
                arc(json!({"does": "take", "list_of": odd})).is_err(),
                "{odd}"
            );
            assert!(
                arc(json!({"does": "inhibit", "count": odd})).is_err(),
                "{odd}"
            );
        }
        assert!(arc(json!({"does": "read", "list_of": 0})).is_err());
        assert!(arc(json!({"does": "inhibit", "count": "all"})).is_err());
        let output: TopologyArc = serde_json::from_value(json!({
            "name": "left", "place": "Staging Area", "transition": "Dispatch Truck",
            "direction": "out", "count": 1,
        }))
        .unwrap();
        assert_eq!(
            (
                output.name.as_str(),
                output.place.as_str(),
                output.transition.as_str(),
                output.direction.as_str()
            ),
            ("left", "Staging Area", "Dispatch Truck", "out")
        );
        // An older runner sent the index of the result an output arc took
        // as `slot`: it is ignored, as any member this version does not know.
        let old: TopologyArc = serde_json::from_value(json!({
            "name": "left", "place": "Staging Area", "transition": "Dispatch Truck",
            "direction": "out", "count": 1, "slot": 1,
        }))
        .expect("an output arc with a slot reads");
        assert_eq!(old, output);
        assert!(
            serde_json::from_value::<TopologyArc>(json!({
                "place": "Staging Area", "transition": "Dispatch Truck", "direction": "out", "count": 1,
            }))
            .is_err(),
            "an arc with no name"
        );
        let topology = full_topology(
            json!([plain_place("Staging Area")]),
            json!([crate::remote::testing::transition("Dispatch Truck")]),
            json!([{"name": "parcels", "place": "Staging Area", "transition": "Dispatch Truck",
                    "direction": "in", "does": "take", "list_of": "every"}]),
        );
        assert!(serde_json::from_value::<Topology>(topology).is_err());
    }

    /// Protocol §5.1: an arc that takes or reads declares its list as
    /// `list_of`, so a reader refuses the topology where such an arc
    /// carries a `count`, a 1 included, as it refuses a `list_of` on an
    /// inhibitor arc or an output arc, naming the arc; an arc whose `does`
    /// this version does not know is read as it stands.
    #[test]
    fn a_count_on_an_arc_that_takes_or_reads_is_refused_and_a_list_of_elsewhere() {
        let read = |arc: Value| {
            let topology = full_topology(
                json!([plain_place("Dock")]),
                json!([crate::remote::testing::transition("Ship")]),
                json!([arc]),
            );
            serde_json::from_value::<Topology>(topology).map_err(|error| error.to_string())
        };
        let arc = |direction: &str, fields: Value| {
            let mut arc = json!({"name": "crate", "place": "Dock", "transition": "Ship",
                                 "direction": direction});
            if let (Some(arc), Value::Object(fields)) = (arc.as_object_mut(), fields) {
                arc.extend(fields);
            }
            arc
        };
        for does in ["take", "read"] {
            for count in [json!(1), json!(2), json!("all")] {
                let refused = read(arc("in", json!({"does": does, "count": count})))
                    .expect_err(&format!("{does} {count}"));
                assert!(
                    refused.contains(
                        "input arc \"crate\" of transition \"Ship\" carries a `count`, which an \
                         arc that takes or reads declares as `list_of`, which the protocol \
                         refuses there"
                    ),
                    "{does} {count}: {refused}"
                );
            }
            read(arc("in", json!({"does": does}))).expect("one token reads");
            read(arc("in", json!({"does": does, "list_of": 1}))).expect("a list of 1 reads");
        }
        let refused = read(arc(
            "in",
            json!({"does": "inhibit", "count": 1, "list_of": 2}),
        ))
        .expect_err("a list on an inhibitor arc");
        assert!(
            refused.contains("inhibitor arc \"crate\" of transition \"Ship\" carries a `list_of`"),
            "{refused}"
        );
        let refused = read(arc("out", json!({"count": 1, "list_of": 1})))
            .expect_err("a list on an output arc");
        assert!(
            refused.contains("output arc \"crate\" of transition \"Ship\" carries a `list_of`"),
            "{refused}"
        );
        read(arc("in", json!({"does": "snapshot", "count": 2}))).expect("an unknown arc reads");
        read(arc("in", json!({"does": "snapshot"}))).expect("an unknown arc needs no count");
    }

    /// Protocol §5.1: an arc that takes may carry `cancels_reserved: true`,
    /// read as it stands, and an arc that carries none, or `null`, cancels
    /// nothing; a reader refuses it on an arc that reads or inhibits, on an
    /// output arc and as anything but `true`, naming the arc. An arc whose
    /// `does` this version does not know is read as it stands.
    #[test]
    fn cancels_reserved_is_read_on_an_arc_that_takes_and_refused_elsewhere() {
        let read = |arc: Value| {
            let topology = full_topology(
                json!([plain_place("Sea")]),
                json!([crate::remote::testing::transition("Scrap")]),
                json!([arc]),
            );
            serde_json::from_value::<Topology>(topology).map_err(|error| error.to_string())
        };
        let arc = |direction: &str, fields: Value| {
            let mut arc = json!({"name": "ship", "place": "Sea", "transition": "Scrap",
                                 "direction": direction});
            if let (Some(arc), Value::Object(fields)) = (arc.as_object_mut(), fields) {
                arc.extend(fields);
            }
            arc
        };
        let cancels = |topology: Topology| topology.arcs[0].cancels_reserved == Some(true);
        assert!(cancels(
            read(arc("in", json!({"does": "take", "cancels_reserved": true}))).expect("it reads")
        ));
        assert!(cancels(
            read(arc(
                "in",
                json!({"does": "take", "list_of": "all", "at_least": 0, "cancels_reserved": true})
            ))
            .expect("on a reset arc")
        ));
        assert!(!cancels(
            read(arc("in", json!({"does": "take"}))).expect("none")
        ));
        assert!(!cancels(
            read(arc("in", json!({"does": "take", "cancels_reserved": null})))
                .expect("null, as absent")
        ));
        assert!(cancels(
            read(arc(
                "in",
                json!({"does": "snapshot", "cancels_reserved": true})
            ))
            .expect("an unknown arc reads")
        ));
        for (does, verb) in [("read", "reads"), ("inhibit", "inhibits")] {
            let mut fields = json!({"does": does, "cancels_reserved": true});
            if does == "inhibit" {
                fields["count"] = json!(1);
            }
            let refused = read(arc("in", fields)).expect_err(does);
            assert!(
                refused.contains(&format!(
                    "input arc \"ship\" of transition \"Scrap\" carries `cancels_reserved` and \
                     {verb}: only an arc that takes cancels what is reserved in the nets of the \
                     tokens it takes, which the protocol refuses there"
                )),
                "{does}: {refused}"
            );
        }
        let refused = read(arc("out", json!({"count": 1, "cancels_reserved": true})))
            .expect_err("on an output arc");
        assert!(
            refused.contains(
                "output arc \"ship\" of transition \"Scrap\" carries `cancels_reserved`, which \
                 only an arc that takes declares"
            ),
            "{refused}"
        );
        for odd in [json!(false), json!(1), json!("true")] {
            let refused = read(arc("in", json!({"does": "take", "cancels_reserved": odd})))
                .expect_err(&format!("{odd}"));
            assert!(
                refused.contains(
                    "input arc \"ship\" of transition \"Scrap\" carries `cancels_reserved` \
                     other than `true`"
                ),
                "{odd}: {refused}"
            );
        }
    }

    /// Protocol §5.1: a topology carries `exposed: true` when the net's
    /// definition declares it exposed, and a net is encapsulated unless it
    /// does, whether or not it marks a port. Absent, `null` or `false`, the net
    /// declares nothing; an odd value (a string, a number, an object, a
    /// list) declares nothing too, and the topology reads either way, its
    /// places and ports with it. A port listed in a subnet place's `ports`
    /// is the subnet's, and the net around marks no port by it.
    #[test]
    fn a_topology_reads_whether_its_net_is_exposed_leniently() {
        let topology = |ports: bool, exposed: Option<Value>| -> Topology {
            let mut inbox = plain_place("Inbox");
            inbox["port"] = json!(ports);
            let mut value =
                full_topology(json!([inbox, plain_place("Ledger")]), json!([]), json!([]));
            if let Some(exposed) = exposed {
                value["exposed"] = exposed;
            }
            serde_json::from_value(value).expect("the topology reads")
        };
        // Present: the post declared exposed, its port or not.
        let exposed = topology(true, Some(json!(true)));
        assert!(exposed.exposed);
        assert!(
            !exposed.is_encapsulated(),
            "exposed, though it marks a port"
        );
        assert!(exposed.marks_port());
        assert!(topology(false, Some(json!(true))).exposed);
        assert!(!topology(false, Some(json!(true))).is_encapsulated());
        // Absent, `null` or `false`: the net is encapsulated, a port or none.
        for said in [None, Some(Value::Null), Some(json!(false))] {
            let with_port = topology(true, said.clone());
            assert!(!with_port.exposed, "{said:?}");
            assert!(
                with_port.is_encapsulated(),
                "a port and no exposed: {said:?}"
            );
            assert!(with_port.marks_port(), "{said:?}");
            let without = topology(false, said.clone());
            assert!(
                without.is_encapsulated(),
                "no port and no exposed: {said:?}"
            );
            assert!(!without.marks_port(), "{said:?}");
        }
        // Odd: nothing declared, and the rest read as ever.
        for odd in [
            json!("yes"),
            json!("true"),
            json!(1),
            json!({"exposed": true}),
            json!([true]),
        ] {
            let read = topology(true, Some(odd.clone()));
            assert!(!read.exposed, "{odd} declares nothing");
            assert!(
                read.is_encapsulated(),
                "{odd}: encapsulated, declaring nothing"
            );
            assert_eq!(read.places.len(), 2, "{odd}");
            assert!(read.places[0].port, "{odd}");
        }

        // A subnet place's ports are the subnet's: the net around it marks
        // none of its own, and is encapsulated as any net that declares
        // nothing.
        let mut lobby = plain_place("Lobby");
        lobby["port"] = json!(true);
        let around: Topology = serde_json::from_value(full_topology(
            json!([{"name": "Level 1", "type_name": "Level", "subnet": true,
                    "stepping": "inner_first", "ports": [lobby]}]),
            json!([]),
            json!([]),
        ))
        .expect("a net with a subnet place reads");
        assert!(!around.marks_port());
        assert!(around.is_encapsulated());
    }

    /// A topology of one transition, `T`, with the arcs given, on the
    /// places `In`, a place of nets, and `Out`.
    fn arcs_topology(arcs: Value) -> Value {
        full_topology(
            json!([{"name": "In", "type_name": null, "serializable": false,
                    "nested": true, "stepping": "inner_first"},
                   plain_place("Out")]),
            json!([crate::remote::testing::transition("T")]),
            arcs,
        )
    }

    /// A topology of one arc that takes from `In`, with `reaches` as given,
    /// or none.
    fn reaching_topology(reaches: Option<Value>) -> Result<Topology, serde_json::Error> {
        let mut arc = json!({"name": "unit", "place": "In", "transition": "T",
                             "direction": "in", "does": "take",
                             "filter": {"function": "equal", "key": "size", "value": 0}});
        if let Some(reaches) = reaches {
            arc["reaches"] = reaches;
        }
        serde_json::from_value(arcs_topology(json!([arc])))
    }

    /// A reach entry for `place` that declares nothing more.
    fn reach_entry(place: &str) -> ReachEntry {
        ReachEntry {
            place: place.to_string(),
            count: None,
            at_least: None,
            at_most: None,
            passes_on: None,
            removes: None,
            removes_at_least: None,
            removes_at_most: None,
        }
    }

    /// Protocol §5.1: an input arc on a place of nets may carry `reaches`,
    /// the places of its tokens' nets its transition function changes, each
    /// an object with its `place` and, where it declares them, `count` or
    /// `at_least` and `at_most`, and `passes_on`, in the order written; a
    /// field this version does not know is passed over. Absent, there are
    /// none. An entry that is no object with a `place`, a list of names as
    /// an older runner sent it among them, refuses the topology, and so
    /// does `reaches` that is no list, and an entry whose number is in no
    /// form of its own.
    #[test]
    fn an_arc_reads_the_places_it_reaches_and_refuses_an_entry_that_is_no_object() {
        let topology = reaching_topology;
        let read = topology(Some(json!([
            {"place": "Orders In", "count": {"as_many_as": "unit"}, "passes_on": "unit", "aim": 3},
            {"place": "Log", "at_least": 1, "at_most": "any"},
            {"place": "Seats", "count": 2},
            {"place": "Doors"},
        ])))
        .expect("the topology reads");
        let entry = reach_entry;
        assert_eq!(
            read.arcs[0].reaches,
            [
                ReachEntry {
                    count: Some(Count::AsManyAs("unit".into())),
                    passes_on: Some("unit".into()),
                    ..entry("Orders In")
                },
                ReachEntry {
                    at_least: Some(1),
                    at_most: Some(AtMost::Any),
                    ..entry("Log")
                },
                ReachEntry {
                    count: Some(Count::Number(2)),
                    ..entry("Seats")
                },
                entry("Doors"),
            ],
            "in the order written"
        );
        assert_eq!(read.arcs[0].does.as_deref(), Some("take"));
        assert!(read.arcs[0].filter.is_some());
        assert!(topology(None).expect("it reads").arcs[0].reaches.is_empty());
        for odd in [
            json!(["Orders In"]),
            json!(["Orders In", {"place": "Shots Out"}]),
            json!([3]),
            json!([null]),
            json!([{"port": "Orders In"}]),
            json!([{"place": 3}]),
            json!("Orders In"),
            json!({"Shots Out": true}),
            json!(3),
            Value::Null,
            json!([{"place": "P", "count": 0}]),
            json!([{"place": "P", "count": "all"}]),
            json!([{"place": "P", "count": -1}]),
            json!([{"place": "P", "count": 1, "at_least": 0, "at_most": 1}]),
            json!([{"place": "P", "at_least": 0}]),
            json!([{"place": "P", "at_most": 2}]),
            json!([{"place": "P", "at_least": 3, "at_most": 2}]),
            json!([{"place": "P", "at_least": 0, "at_most": "lots"}]),
            json!([{"place": "P", "count": {"as_many_as": "unit", "and": 1}}]),
            json!([{"place": "P", "count": {"as_many_as": 1}}]),
        ] {
            assert!(topology(Some(odd.clone())).is_err(), "{odd} is refused");
        }
    }

    /// Protocol §5.1, §12.7: a reach entry carries what the transition
    /// function removes there where it states it, `removes`, a number of 1
    /// or more, or `removes_at_least` and `removes_at_most`, a number of 1
    /// or more or `"any"`, beside what it puts, as the conformance nets
    /// `trays` and `transit` send them. A removal in no form of its own
    /// refuses the topology, as both runners refuse it, and so does a most
    /// of 0 for what is put, which the protocol no longer sends: an entry
    /// that puts none there states a removal alone.
    #[test]
    fn a_reach_entry_reads_what_its_function_removes_and_refuses_a_most_of_0_for_what_it_puts() {
        let read = reaching_topology(Some(json!([
            {"place": "Shots Out", "removes_at_least": 1, "removes_at_most": "any"},
            {"place": "Orders In", "count": {"as_many_as": "change"}, "passes_on": "change",
             "removes": 1},
            {"place": "Doors Closed", "removes_at_least": 0, "removes_at_most": "any"},
            {"place": "Log", "count": 2, "removes_at_least": 0, "removes_at_most": 3},
        ])))
        .expect("the topology reads");
        assert_eq!(
            read.arcs[0].reaches,
            [
                ReachEntry {
                    removes_at_least: Some(1),
                    removes_at_most: Some(AtMost::Any),
                    ..reach_entry("Shots Out")
                },
                ReachEntry {
                    count: Some(Count::AsManyAs("change".into())),
                    passes_on: Some("change".into()),
                    removes: Some(1),
                    ..reach_entry("Orders In")
                },
                ReachEntry {
                    removes_at_least: Some(0),
                    removes_at_most: Some(AtMost::Any),
                    ..reach_entry("Doors Closed")
                },
                ReachEntry {
                    count: Some(Count::Number(2)),
                    removes_at_least: Some(0),
                    removes_at_most: Some(AtMost::Number(3)),
                    ..reach_entry("Log")
                },
            ],
            "in the order written"
        );

        // A most of 0 for what is put, the form before 2026-12-14, alone
        // and beside a removal.
        for put_none in [
            json!([{"place": "Shots Out", "at_least": 0, "at_most": 0}]),
            json!([{"place": "Shots Out", "at_least": 0, "at_most": 0, "removes": 1}]),
        ] {
            let refused = reaching_topology(Some(put_none.clone()))
                .expect_err("a most of 0 for what is put is refused")
                .to_string();
            assert!(
                refused.contains("\"Shots Out\" with a most of 0"),
                "{put_none}: {refused}"
            );
        }
        for odd in [
            json!([{"place": "P", "removes": 0}]),
            json!([{"place": "P", "removes": -1}]),
            json!([{"place": "P", "removes": "any"}]),
            json!([{"place": "P", "removes": 1, "removes_at_least": 0, "removes_at_most": 1}]),
            json!([{"place": "P", "removes": 1, "removes_at_most": 1}]),
            json!([{"place": "P", "removes_at_least": 1}]),
            json!([{"place": "P", "removes_at_most": 2}]),
            json!([{"place": "P", "removes_at_least": 3, "removes_at_most": 2}]),
            json!([{"place": "P", "removes_at_least": 0, "removes_at_most": 0}]),
            json!([{"place": "P", "removes_at_least": 0, "removes_at_most": {"as_many_as": "unit"}}]),
            json!([{"place": "P", "removes_at_least": 0, "removes_at_most": "lots"}]),
            json!([{"place": "P", "removes_at_least": -1, "removes_at_most": "any"}]),
        ] {
            assert!(
                reaching_topology(Some(odd.clone())).is_err(),
                "{odd} is refused"
            );
        }
    }

    /// Protocol §5.1: an output arc carries `count`, a number of 1 or more
    /// or as many as an input arc took, or `at_least` and `at_most`, the
    /// most a number of 1 or more and not below the least, `"any"` or as
    /// many as an input arc took; and `passes_on`, the input arc whose
    /// tokens it passes on. One that carries neither form, both, or a
    /// number in no form of its own refuses the topology, and so does an
    /// input arc whose count follows another arc.
    #[test]
    fn an_output_arc_reads_its_count_or_its_range_and_what_it_passes_on() {
        let topology = |fields: Value| -> Result<Topology, serde_json::Error> {
            let mut arc = json!({"name": "made", "place": "Out", "transition": "T",
                                 "direction": "out"});
            if let (Some(arc), Value::Object(fields)) = (arc.as_object_mut(), fields) {
                arc.extend(fields);
            }
            serde_json::from_value(arcs_topology(json!([
                {"name": "unit", "place": "In", "transition": "T", "direction": "in",
                 "does": "take", "list_of": "all", "at_least": 0},
                arc,
            ])))
        };
        let read = |fields: Value| {
            let arc = topology(fields.clone()).expect("the topology reads").arcs[1].clone();
            (arc.count, arc.at_least, arc.at_most, arc.passes_on)
        };
        assert_eq!(
            read(json!({"count": 3})),
            (Some(Count::Number(3)), None, None, None)
        );
        assert_eq!(
            read(json!({"count": {"as_many_as": "unit"}, "passes_on": "unit"})),
            (
                Some(Count::AsManyAs("unit".into())),
                None,
                None,
                Some("unit".into())
            )
        );
        assert_eq!(
            read(json!({"at_least": 0, "at_most": 1})),
            (None, Some(0), Some(AtMost::Number(1)), None)
        );
        assert_eq!(
            read(json!({"at_least": 1, "at_most": "any"})),
            (None, Some(1), Some(AtMost::Any), None)
        );
        assert_eq!(
            read(json!({"at_least": 0, "at_most": {"as_many_as": "unit"}, "passes_on": "unit"})),
            (
                None,
                Some(0),
                Some(AtMost::AsManyAs("unit".into())),
                Some("unit".into())
            )
        );
        for odd in [
            json!({}),
            json!({"passes_on": "unit"}),
            json!({"count": 1, "at_least": 0, "at_most": 1}),
            json!({"at_least": 0}),
            json!({"at_most": 2}),
            json!({"count": 0}),
            json!({"count": "all"}),
            json!({"count": -1}),
            json!({"count": 1.5}),
            json!({"count": "one"}),
            json!({"at_least": 0, "at_most": 0}),
            json!({"at_least": 3, "at_most": 2}),
            json!({"at_least": -1, "at_most": 1}),
            json!({"at_least": 0, "at_most": "lots"}),
            json!({"count": {"as_many_as": "unit", "and": 1}}),
            json!({"count": {"as_many": "unit"}}),
        ] {
            assert!(topology(odd.clone()).is_err(), "{odd} is refused");
        }
        let follows: Result<Topology, _> = serde_json::from_value(arcs_topology(json!([
            {"name": "unit", "place": "In", "transition": "T", "direction": "in",
             "does": "take", "count": {"as_many_as": "unit"}},
        ])));
        assert!(
            follows.is_err(),
            "an input arc's count is a number or \"all\""
        );
    }

    /// Protocol §5.1: a place carries `capacity` exactly when it declares
    /// one and `minimum` exactly when it declares one above 0, a port in a
    /// subnet place's `ports` likewise; absent, it declares none. A
    /// capacity of 0, or a value that is no whole number, refuses the
    /// topology, as both runners refuse it.
    #[test]
    fn a_place_reads_its_capacity_and_minimum_and_a_capacity_of_0_is_refused() {
        let topology = |crane: Value, bay: Value| -> Result<Topology, serde_json::Error> {
            let mut place = plain_place("Crane");
            let mut port = json!({"name": "Bay", "type_name": "int", "serializable": true});
            for (into, fields) in [(&mut place, crane), (&mut port, bay)] {
                if let (Some(into), Value::Object(fields)) = (into.as_object_mut(), fields) {
                    into.extend(fields);
                }
            }
            serde_json::from_value(full_topology(
                json!([place, {"name": "Garage", "type_name": "Depot", "subnet": true,
                               "stepping": "inner_first", "ports": [port]}]),
                json!([]),
                json!([]),
            ))
        };
        let read = topology(json!({"capacity": 5}), json!({"capacity": 2, "minimum": 1}))
            .expect("it reads");
        assert_eq!(
            (read.places[0].capacity, read.places[0].minimum),
            (Some(5), None)
        );
        let bay = &read.places[1].ports[0];
        assert_eq!((bay.capacity, bay.minimum), (Some(2), Some(1)));
        let plain = topology(json!({}), json!({})).expect("it reads");
        assert_eq!(
            (plain.places[0].capacity, plain.places[0].minimum),
            (None, None)
        );
        assert_eq!(
            topology(json!({"minimum": 3}), json!({}))
                .expect("it reads")
                .places[0]
                .minimum,
            Some(3)
        );
        for (crane, bay) in [
            (json!({"capacity": 0}), json!({})),
            (json!({}), json!({"capacity": 0})),
            (json!({"capacity": -1}), json!({})),
            (json!({"capacity": "five"}), json!({})),
            (json!({"minimum": 1.5}), json!({})),
            (json!({}), json!({"minimum": -2})),
        ] {
            assert!(
                topology(crane.clone(), bay.clone()).is_err(),
                "{crane} and {bay} are refused"
            );
        }
    }

    /// Protocol §5.3: the marking of a place that declares a capacity, a
    /// port's under its subnet place included, carries `out` and `coming`;
    /// any other place carries neither.
    #[test]
    fn a_marking_reads_what_a_place_holds_out_and_coming() {
        let marking: Marking = serde_json::from_value(json!({"places": {
            "Crane": {"count": 5, "out": 1, "coming": 2, "tokens": []},
            "Inbox": {"count": 1, "tokens": []},
            "Garage": {"subnet": {"nested_id": "2", "path": [], "marking_stamp": 0, "count": 1},
                       "ports": {"Bay": {"count": 1, "out": 0, "coming": 1, "tokens": []}}},
        }}))
        .expect("the marking reads");
        let crane = &marking.places["Crane"];
        assert_eq!(
            (crane.count, crane.out, crane.coming),
            (5, Some(1), Some(2))
        );
        let inbox = &marking.places["Inbox"];
        assert_eq!((inbox.out, inbox.coming), (None, None));
        let bay = &marking.places["Garage"].ports["Bay"];
        assert_eq!((bay.out, bay.coming), (Some(0), Some(1)));
        let odd: Result<Marking, _> = serde_json::from_value(
            json!({"places": {"Crane": {"count": 5, "out": -1, "coming": 0, "tokens": []}}}),
        );
        assert!(odd.is_err(), "a count of tokens is a whole number");
    }

    /// A transition's state with every field the protocol always sends,
    /// and `fields` beside them.
    fn live(fields: Value) -> Value {
        let mut live = json!({"switched_on": true, "enabled": false, "reserved": [],
                              "in_flight": [], "between_tries": [], "enabling_degree": 0,
                              "waiting_for_free_token": false, "firable": false,
                              "waiting_for_thread": false,
                              "counts": {"reserved": 0, "launched": 0, "landed": 0,
                                         "failed": 0}});
        if let (Some(live), Value::Object(fields)) = (live.as_object_mut(), fields) {
            live.extend(fields);
        }
        live
    }

    /// Protocol §5.1, §5.2, §7.1: a transition's tries, its wait between
    /// them, `doubling` among the waits, and whether a failure switches it
    /// off are read off the topology, a doubling of no length refused as
    /// both runners refuse it; a state lists its firings between tries,
    /// each shaped as one in flight with the tries made and when the next
    /// is due, both required, and a firing in flight past its first try
    /// says its try; a holder says it is between tries; and `try_failed`
    /// and `try_launched` are state notifications that move the marking stamp
    /// and are firings, `abandoned` absent read as false.
    #[test]
    fn tries_firings_between_tries_and_the_notifications_of_a_try_are_read() {
        let polish = json!({"name": "Polish", "runs": "inline", "waits_for_launch": false,
                            "real_time_limit": 300.0, "auto_concurrency": 1, "per_thread": 1,
                            "priority": 0.0, "tries": 2, "switched_off_when_failed": true,
                            "wait_between_tries": {"function": "doubling", "length": 1.0}});
        let read: Transition = serde_json::from_value(polish.clone()).expect("reads");
        assert_eq!(
            (
                read.tries,
                read.switched_off_when_failed,
                read.wait_between_tries.map(|wait| wait.0.wait_words())
            ),
            (2, true, Some("waits 1s doubling".to_string()))
        );
        let mut none = polish.clone();
        none["wait_between_tries"]["length"] = json!(0.0);
        let refused = serde_json::from_value::<Transition>(none).expect_err("refused");
        assert!(refused.to_string().contains("\"length\""), "{refused}");

        let bowl = json!({"arc": "pot", "place": "Rough", "does": "take", "id": "0",
                          "label": "\"Bowl\""});
        let between = json!({"firing": 1, "launched_at": "2026-12-14T08:00:00.000Z",
                             "tokens": [bowl], "try_number": 1,
                             "next_try_at": "2026-12-14T08:00:01.000Z"});
        let state: TransitionState = serde_json::from_value(live(json!({
            "between_tries": [between],
            "in_flight": [{"firing": 3, "launched_at": "2026-12-14T08:00:00.000Z",
                           "tokens": [], "try_number": 2}],
        })))
        .expect("the state reads");
        let listed = &state.between_tries[0];
        assert_eq!(
            (
                listed.firing.firing,
                listed.try_number,
                listed.next_try_at.as_str(),
                listed.firing.tokens.len()
            ),
            (1, 1, "2026-12-14T08:00:01.000Z", 1)
        );
        assert_eq!(state.in_flight[0].try_number, Some(2));
        for field in ["try_number", "next_try_at"] {
            let mut lacking = between.clone();
            lacking.as_object_mut().expect("an entry").remove(field);
            let refused = serde_json::from_value::<TransitionState>(live(
                json!({"between_tries": [lacking]}),
            ))
            .expect_err("refused");
            assert!(refused.to_string().contains(field), "{refused}");
        }
        let holder: Holder = serde_json::from_value(
            json!({"firing": 1, "transition": "Polish", "between_tries": true}),
        )
        .expect("reads");
        assert!(holder.between_tries && !holder.reserved);

        let failed = notification(
            r#"{"method":"try_failed","params":{"firing":1,"transition":"Polish","try_number":1,
                "kind":"transition_function","error":"Bowl needs another coat",
                "next_try_at":"2026-12-14T08:00:01.000Z","marking_stamp":5,
                "running":false,"running_stamp":0}}"#,
        );
        assert!(matches!(
            &failed,
            Notification::TryFailed {
                firing: 1,
                try_number: 1,
                abandoned: false,
                ..
            }
        ));
        let launched = notification(
            r#"{"method":"try_launched","params":{"firing":1,"transition":"Polish","try_number":2,
                "launched_at":"2026-12-14T08:00:01.000Z","marking_stamp":6,
                "running":true,"running_stamp":1}}"#,
        );
        assert!(matches!(
            &launched,
            Notification::TryLaunched { try_number: 2, .. }
        ));
        assert_eq!(
            (failed.state_stamp(), launched.state_stamp()),
            (Some(5), Some(6))
        );
        assert_eq!(
            (failed.running(), launched.running()),
            (says(false), says(true))
        );
        assert!(failed.fires() && launched.fires());
    }

    /// Protocol §5.1, §5.2, §7.1: a batch transition's `batch_at_least`
    /// and `batch_at_most`, a number or `"any"`, are read as the library's
    /// batch, which writes them as its box draws them, and one that does
    /// not fire in batches carries neither; a topology is refused, naming
    /// the transition, for one bound without the other, a bound of 0, a
    /// least above a numeric most or a most in no form of its own, as both
    /// runners refuse it. A batch firing's `times` is read on its
    /// `reserved`, its `launched` and its state's `reserved`, `in_flight`
    /// and `between_tries` entries, and is absent from any other.
    #[test]
    fn a_batch_transitions_bounds_and_a_batch_firings_times_are_read() {
        let topology = |fields: Value| {
            full_topology(
                json!([plain_place("Clay")]),
                json!([
                    crate::remote::testing::transition_with("Throw", fields),
                    crate::remote::testing::transition("Glaze"),
                ]),
                json!([]),
            )
        };
        let read = |fields: Value| {
            serde_json::from_value::<Topology>(topology(fields)).map_err(|error| error.to_string())
        };
        for (fields, drawn) in [
            (
                json!({"batch_at_least": 1, "batch_at_most": "any"}),
                "batch",
            ),
            (
                json!({"batch_at_least": 5, "batch_at_most": "any"}),
                "batch 5..any",
            ),
            (
                json!({"batch_at_least": 1, "batch_at_most": 10}),
                "batch 1..10",
            ),
            (
                json!({"batch_at_least": 5, "batch_at_most": 10}),
                "batch 5..10",
            ),
            (
                json!({"batch_at_least": 3, "batch_at_most": 3}),
                "batch 3..3",
            ),
        ] {
            let read = read(fields.clone()).expect("reads");
            assert_eq!(
                read.transitions
                    .iter()
                    .map(|t| t.batch().map(|batch| batch.to_string()))
                    .collect::<Vec<_>>(),
                [Some(drawn.to_string()), None],
                "{fields}"
            );
        }
        for (fields, refusal) in [
            (
                json!({"batch_at_least": 2}),
                "missing field `batch_at_most` on transition \"Throw\"",
            ),
            (
                json!({"batch_at_most": "any"}),
                "missing field `batch_at_least` on transition \"Throw\"",
            ),
            (
                json!({"batch_at_least": 0, "batch_at_most": "any"}),
                "transition \"Throw\" carries a `batch_at_least` of 0",
            ),
            (
                json!({"batch_at_least": 1, "batch_at_most": 0}),
                "transition \"Throw\" carries a `batch_at_most` of 0",
            ),
            (
                json!({"batch_at_least": 3, "batch_at_most": 2}),
                "a `batch_at_least` of 3 above a `batch_at_most` of 2",
            ),
            (
                json!({"batch_at_least": 1, "batch_at_most": "all"}),
                "a batch's most is a number or \"any\", not \"all\"",
            ),
            (
                json!({"batch_at_least": 1, "batch_at_most": -1}),
                "a batch's most is a number or \"any\", not -1",
            ),
        ] {
            let refused = read(fields.clone()).expect_err("refused");
            assert!(refused.contains(refusal), "{fields}: {refused}");
        }

        let lump = json!({"arc": "lumps", "place": "Clay", "does": "take", "id": "0",
                          "label": "1"});
        let firing = |id: u64, fields: Value| {
            let mut firing = json!({"firing": id, "launched_at": "2026-12-14T08:00:00.000Z",
                                    "tokens": [lump]});
            if let (Some(firing), Value::Object(fields)) = (firing.as_object_mut(), fields) {
                firing.extend(fields);
            }
            firing
        };
        let reserved = json!({"firing": 1, "reserved_at": "2026-12-14T08:00:00.000Z",
                              "tokens": [lump], "times": 2});
        let state: TransitionState = serde_json::from_value(live(json!({
            "reserved": [reserved],
            "in_flight": [firing(2, json!({"times": 3})), firing(3, json!({}))],
            "between_tries": [firing(4, json!({"times": 4, "try_number": 1,
                                                "next_try_at": "2026-12-14T08:00:01.000Z"}))],
        })))
        .expect("the state reads");
        assert_eq!(
            (
                state.reserved[0].times,
                state.in_flight[0].times,
                state.in_flight[1].times,
                state.between_tries[0].firing.times
            ),
            (Some(2), Some(3), None, Some(4))
        );

        let told = |line: &str| match notification(line) {
            Notification::Reserved { times, .. } | Notification::Launched { times, .. } => times,
            other => panic!("not a firing's first moment: {other:?}"),
        };
        assert_eq!(
            [
                told(
                    r#"{"method":"reserved","params":{"firing":1,"transition":"Throw",
                        "reserved_at":"2026-12-14T08:00:00.000Z","tokens":[],"times":2,
                        "marking_stamp":2,"running":false,"running_stamp":0}}"#
                ),
                told(
                    r#"{"method":"launched","params":{"firing":1,"transition":"Throw",
                        "launched_at":"2026-12-14T08:00:00.000Z","marking_stamp":3,
                        "running":false,"running_stamp":0}}"#
                ),
                told(
                    r#"{"method":"launched","params":{"firing":2,"transition":"Throw",
                        "launched_at":"2026-12-14T08:00:00.000Z","tokens":[],"times":3,
                        "marking_stamp":4,"running":false,"running_stamp":0}}"#
                ),
            ],
            [Some(2), None, Some(3)]
        );
    }

    /// Protocol §5.2, §7.1: a firing reserved or in flight, in its
    /// transition's state, and its `reserved` and `launched` carry
    /// `room_reserved` and `left_behind`, each when not empty: a place of
    /// the firing's own net by its name and port, one of a net a token
    /// carries by that net's nested id. A `limit` this version does not
    /// know is kept as it came. Absent, each is empty; an entry that lacks
    /// its room or its count refuses it.
    #[test]
    fn a_firing_reads_the_room_it_reserved_and_what_it_left_behind() {
        let room = json!([{"place": "Crane", "room": 1},
                          {"place": "Garage", "port": "Bay", "room": 2},
                          {"place": "Orders In", "nested_id": "17", "room": 1}]);
        let left = json!([{"arc": "parcels", "left": 3, "place": "Crane", "limit": "room"},
                          {"arc": "all", "left": 1, "place": "Pile", "limit": "minimum"},
                          {"arc": "more", "left": 2, "place": "Seats", "nested_id": "4",
                           "limit": "quota"}]);
        let rooms = vec![
            RoomReserved {
                place: "Crane".into(),
                port: None,
                nested_id: None,
                room: 1,
            },
            RoomReserved {
                place: "Garage".into(),
                port: Some("Bay".into()),
                nested_id: None,
                room: 2,
            },
            RoomReserved {
                place: "Orders In".into(),
                port: None,
                nested_id: Some("17".into()),
                room: 1,
            },
        ];
        let lefts = vec![
            LeftBehind {
                arc: "parcels".into(),
                left: 3,
                place: "Crane".into(),
                port: None,
                nested_id: None,
                limit: "room".into(),
            },
            LeftBehind {
                arc: "all".into(),
                left: 1,
                place: "Pile".into(),
                port: None,
                nested_id: None,
                limit: "minimum".into(),
            },
            LeftBehind {
                arc: "more".into(),
                left: 2,
                place: "Seats".into(),
                port: None,
                nested_id: Some("4".into()),
                limit: "quota".into(),
            },
        ];
        let state: TransitionState = serde_json::from_value(live(json!({
            "reserved": [{"firing": 2, "reserved_at": "2026-12-08T10:00:00.000Z", "tokens": [],
                          "room_reserved": room, "left_behind": left}],
            "in_flight": [{"firing": 1, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": [],
                           "room_reserved": room, "left_behind": left},
                          {"firing": 3, "launched_at": "2026-12-08T10:00:00.000Z",
                           "tokens": []}],
        })))
        .expect("the state reads");
        assert_eq!(state.reserved[0].room_reserved, rooms);
        assert_eq!(state.reserved[0].left_behind, lefts);
        assert_eq!(state.in_flight[0].room_reserved, rooms);
        assert_eq!(state.in_flight[0].left_behind, lefts);
        assert!(state.in_flight[1].room_reserved.is_empty());
        assert!(state.in_flight[1].left_behind.is_empty());

        let told = |method: &str, at: &str, extra: Value| {
            let mut params = json!({"firing": 5, "transition": "Lift", at: "2026-12-08T10:00:00.000Z",
                                    "tokens": [], "marking_stamp": 3, "running": false, "running_stamp": 0});
            if let (Some(params), Value::Object(extra)) = (params.as_object_mut(), extra) {
                params.extend(extra);
            }
            notification(&json!({"method": method, "params": params}).to_string())
        };
        let both = json!({"room_reserved": room, "left_behind": left});
        let Notification::Reserved {
            room_reserved,
            left_behind,
            ..
        } = told("reserved", "reserved_at", both.clone())
        else {
            panic!("a reserved");
        };
        assert_eq!((room_reserved, left_behind), (rooms.clone(), lefts.clone()));
        let Notification::Launched {
            room_reserved,
            left_behind,
            ..
        } = told("launched", "launched_at", both)
        else {
            panic!("a launched");
        };
        assert_eq!((room_reserved, left_behind), (rooms, lefts));
        let Notification::Launched {
            room_reserved,
            left_behind,
            ..
        } = told("launched", "launched_at", json!({}))
        else {
            panic!("a launched");
        };
        assert!(room_reserved.is_empty() && left_behind.is_empty());
        for odd in [
            json!({"room_reserved": [{"place": "Crane"}]}),
            json!({"room_reserved": [{"place": "Crane", "room": "one"}]}),
            json!({"left_behind": [{"arc": "parcels", "place": "Crane", "limit": "room"}]}),
            json!({"left_behind": [{"arc": "parcels", "left": 1, "place": "Crane"}]}),
        ] {
            let mut firing =
                json!({"firing": 1, "launched_at": "2026-12-08T10:00:00.000Z", "tokens": []});
            if let (Some(firing), Value::Object(odd)) = (firing.as_object_mut(), odd.clone()) {
                firing.extend(odd);
            }
            let state: Result<TransitionState, _> =
                serde_json::from_value(live(json!({"in_flight": [firing]})));
            assert!(state.is_err(), "{odd} is refused");
        }
    }

    /// Protocol §5.2, §7.2: a transition's state and its entry in an
    /// `enabled` carry `held_back` exactly when a place's limit alone keeps
    /// it from being enabled: the limit, the arc, and the place, by its name
    /// and port, or by its name in the net a token carries and that net's
    /// nested id. A `limit` this version does not know is kept as it came.
    #[test]
    fn a_transition_reads_why_a_limit_holds_it_back_in_its_state_and_in_enabled() {
        let state: TransitionState = serde_json::from_value(live(json!({
            "held_back": {"limit": "room", "arc": "lifted", "place": "Crane"},
        })))
        .expect("the state reads");
        assert_eq!(
            state.held_back,
            Some(HeldBack {
                limit: "room".into(),
                arc: "lifted".into(),
                place: "Crane".into(),
                port: None,
                nested_id: None,
            })
        );
        let plain: TransitionState =
            serde_json::from_value(live(json!({}))).expect("the state reads");
        assert_eq!(plain.held_back, None);

        let Notification::Enabled { transitions, .. } = notification(
            &json!({"method": "enabled", "params": {"transitions": {
                "Hand Over": {"enabling_degree": 0, "waiting_for_free_token": false,
                              "firable": false, "waiting_for_thread": false,
                              "held_back": {"limit": "room", "arc": "unit",
                                            "place": "Orders In", "nested_id": "17"}},
                "Park": {"enabling_degree": 0, "waiting_for_free_token": false,
                         "firable": false, "waiting_for_thread": false,
                         "held_back": {"limit": "quota", "arc": "car", "place": "Garage",
                                       "port": "Bay"}},
                "Sort": {"enabling_degree": 1, "waiting_for_free_token": false,
                         "firable": true, "waiting_for_thread": false},
            }, "marking_stamp": 3, "running": false, "running_stamp": 0}})
            .to_string(),
        ) else {
            panic!("an enabled");
        };
        assert_eq!(
            transitions["Hand Over"].held_back,
            Some(HeldBack {
                limit: "room".into(),
                arc: "unit".into(),
                place: "Orders In".into(),
                port: None,
                nested_id: Some("17".into()),
            })
        );
        assert_eq!(
            transitions["Park"].held_back,
            Some(HeldBack {
                limit: "quota".into(),
                arc: "car".into(),
                place: "Garage".into(),
                port: Some("Bay".into()),
                nested_id: None,
            })
        );
        assert_eq!(transitions["Sort"].held_back, None);
        let odd: Result<TransitionState, _> = serde_json::from_value(live(json!({
            "held_back": {"limit": "room", "place": "Crane"},
        })));
        assert!(odd.is_err(), "a held back without its arc is refused");
    }

    /// Protocol §12.7: a port is named by its pair, `port` beside `place`
    /// wherever a place is named; and the two marking stamp fields.
    #[test]
    fn a_port_is_read_by_its_pair_wherever_a_place_is_named() {
        let n = notification(
            r#"{"method":"launched","params":{"firing":3,"transition":"Climb",
                "launched_at":"2026-12-08T10:00:00.000Z","tokens":[{"arc":"hero","place":"Level 1","port":"Exit Hall","id":"4","does":"take"}],
                "subnet_marking_stamps":{"Level 1":8},
                "marking_stamp":5,"running":false,"running_stamp":0}}"#,
        );
        let Notification::Launched {
            tokens: Some(tokens),
            ..
        } = &n
        else {
            panic!("not launched with its tokens: {n:?}");
        };
        assert_eq!(tokens[0].place, PlaceName::port("Level 1", "Exit Hall"));
        let n = notification(
            r#"{"method":"landed","params":{"firing":3,"transition":"Climb",
                "produced":[{"arc":"hero","place":"Level 2","port":"Lobby","id":"1",
                             "label":"{\"name\":\"Ada\",\"xp\":1,\"fought\":false}"}],
                "subnet_marking_stamps":{"Level 1":8,"Level 2":1},
                "duration_ms":1.0,"marking_stamp":6,"running":false,"running_stamp":0}}"#,
        );
        let Notification::Landed { produced, .. } = &n else {
            panic!("not landed: {n:?}");
        };
        assert_eq!(produced[0].place, PlaceName::port("Level 2", "Lobby"));
        let stamps = n.subnet_stamps().expect("both levels moved");
        assert_eq!((stamps["Level 1"], stamps["Level 2"]), (8, 1));
        assert_eq!((n.outer_stamp(), n.state_stamp()), (None, Some(6)));
        // A pair and a name side by side.
        let n = notification(
            r#"{"method":"failed","params":{"firing":4,"transition":"Leave","kind":"transition_function",
                "error":"lost","put_back":[{"arc":"hero","place":"Level 2","port":"Exit Hall","id":"3"},
                                           {"arc":"map","place":"Maps","id":"2"}],
                "subnet_marking_stamps":{"Level 2":9},"marking_stamp":7,"running":false,"running_stamp":0}}"#,
        );
        let Notification::Failed { put_back, .. } = &n else {
            panic!("not failed: {n:?}");
        };
        assert_eq!(put_back[0].place, PlaceName::port("Level 2", "Exit Hall"));
        assert_eq!(put_back[1].place, PlaceName::own("Maps"));

        let n = notification(
            r#"{"method":"nested","params":{"path":[{"place":"Level 1"}],"nested_id":"5",
                "event":{"method":"launched","params":{"firing":1,"transition":"Walk In",
                         "launched_at":"2026-12-08T10:00:00.000Z","tokens":[{"arc":"guest","place":"Lobby","id":"4","does":"take"}],
                         "outer_marking_stamp":45,
                         "marking_stamp":9,"running":false,"running_stamp":0}},
                "marking_stamp":45,"running":false,"running_stamp":0}}"#,
        );
        let Notification::Nested { event, .. } = &n else {
            panic!("not nested: {n:?}");
        };
        assert_eq!(
            (event.outer_stamp(), event.subnet_stamps()),
            (Some(45), None)
        );
        assert!(event.fires());

        let n = notification(
            r#"{"method":"added","params":{"place":"Level 1","port":"Lobby","id":"5",
                "label":"{\"name\":\"Bram\",\"xp\":0,\"fought\":false}",
                "subnet_marking_stamps":{"Level 1":9},"marking_stamp":8,"running":false,"running_stamp":0}}"#,
        );
        assert!(
            matches!(&n, Notification::Added { place, port: Some(port), .. }
                if place == "Level 1" && port == "Lobby")
        );
        // A place that is not a name, or a port that is not one, does not
        // read.
        for bad in [r#"{"place":"Level 1"}"#, r#""Level 1","port":7"#, "7"] {
            let line = format!(
                r#"{{"method":"launched","params":{{"firing":1,"transition":"T","launched_at":"2026-12-08T10:00:00.000Z","tokens":[{{"arc":"a","place":{bad},"id":"1","does":"take"}}],"marking_stamp":1,
                "running":false,"running_stamp":0}}}}"#
            );
            assert_eq!(parse_line(&line), None, "{bad}");
        }

        // The topology, the arcs and the marking.
        let mut state = full_state(json!([crate::remote::testing::transition("Enter")]));
        state["topology"]["places"] = json!([{"name": "Level 1", "type_name": "Level",
                                              "subnet": true, "stepping": "inner_first",
                                              "ports": [{"name": "Lobby", "type_name": "Hero",
                                                         "serializable": true},
                                                        {"name": "Exit Hall", "type_name": "Hero",
                                                         "serializable": true}]}]);
        state["topology"]["arcs"] = json!([{"name": "hero", "place": "Level 1", "port": "Lobby",
                                            "transition": "Enter", "direction": "out", "count": 1}]);
        state["transitions"] = json!({"Enter": crate::remote::testing::transition_state(1)});
        state["marking"] = json!({"places": {"Level 1": {
            "subnet": {"nested_id": "5", "path": [{"place": "Level 1"}],
                       "template": "Level", "marking_stamp": 7, "count": 2},
            "ports": {
                "Lobby": {"count": 1, "tokens": [{"id": "3",
                    "label": r#"{"name":"Bram","xp":0,"fought":false}"#}]},
                "Exit Hall": {"count": 1, "tokens": [{"id": "2",
                    "label": r#"{"name":"Ada","xp":1,"fought":true}"#}]},
            },
        }}});
        let state: State = decode("get_state", state).expect("the state reads");
        let level = &state.topology.places[0];
        assert!(level.subnet && !level.port && !level.serializable);
        assert_eq!(level.ports[0].name, "Lobby");
        assert_eq!(level.ports[1].name, "Exit Hall");
        assert_eq!(state.topology.arcs[0].port.as_deref(), Some("Lobby"));
        let entry = &state.marking.places["Level 1"];
        let subnet = entry.subnet.as_ref().expect("a subnet");
        assert_eq!((subnet.nested_id.as_str(), subnet.count), ("5", 2));
        assert_eq!(subnet.path, [PathStep::subnet("Level 1")]);
        assert_eq!(entry.ports["Lobby"].tokens[0].id, "3");
        assert_eq!(entry.ports["Exit Hall"].tokens[0].id, "2");
        // A query names a port by its pair.
        assert_eq!(
            PlaceName::port("Level 1", "Lobby").json(),
            json!({"place": "Level 1", "port": "Lobby"})
        );
    }

    #[test]
    fn an_error_response_keeps_its_code_and_message() {
        let line = r#"{"id":"2","error":{"message":"no such net","code":"unknown_net"}}"#;
        let Some(Line::Response {
            id,
            outcome: Err(error),
        }) = parse_line(line)
        else {
            panic!("not an error");
        };
        assert_eq!(id, "2");
        assert_eq!(error.to_string(), "unknown_net: no such net");
    }

    /// A key that failed is named by the same object in an answer's error
    /// and in a stop (protocol §13.1): read by its fields, in a net inside
    /// too; and one that lacks it, or one of its names, is refused naming
    /// what is missing, the answer keeping what it said.
    #[test]
    fn a_failed_key_is_read_from_an_answer_and_a_stop_and_one_unnamed_is_refused() {
        let whole = json!({"key": "crates", "place": "Bays", "token": "3",
                           "path": [{"place": "Yards", "token": "1", "net": ""}],
                           "nested_id": "7"});
        let expected = KeyFailure {
            key: "crates".into(),
            place: "Bays".into(),
            token: "3".into(),
            path: Some(vec![PathStep::token("Yards", "1", "")]),
            nested_id: Some("7".into()),
        };
        let answered = |data: Option<&Value>| {
            let mut error = json!({"code": "key_failed", "message": "no crates to count"});
            if let Some(data) = data {
                error["data"] = data.clone();
            }
            match parse_line(&json!({"id": "2", "error": error}).to_string()) {
                Some(Line::Response {
                    outcome: Err(error),
                    ..
                }) => error,
                other => panic!("not an error: {other:?}"),
            }
        };
        let stopped = |data: Option<&Value>| {
            let mut params = json!({"reason": "key_failed", "error_type": "KeyRefused",
                                    "message": "no crates to count", "marking_stamp": 5,
                                    "running": false, "running_stamp": 2});
            if let Some(data) = data {
                params["data"] = data.clone();
            }
            read_notification("execution_stopped", params)
        };
        let error = answered(Some(&whole));
        assert_eq!(error.key().as_ref(), Some(&expected));
        assert_eq!(error.data.as_ref(), Some(&whole), "kept as it came");
        assert!(matches!(
            stopped(Some(&whole)),
            Ok(Some(Notification::ExecutionStopped { data: Some(data), .. })) if data == expected
        ));
        let mut here = whole.clone();
        for field in ["path", "nested_id"] {
            here.as_object_mut().expect("an object").remove(field);
        }
        assert!(answered(Some(&here)).key().is_some(), "the loaded net's");

        let mut lacking: Vec<(Option<Value>, &str)> =
            vec![(None, "`data`"), (Some(Value::Null), "`data`")];
        for field in ["key", "place", "token"] {
            let mut bare = whole.clone();
            bare.as_object_mut().expect("an object").remove(field);
            lacking.push((Some(bare), field));
        }
        for (data, named) in lacking {
            let error = answered(data.as_ref());
            assert_eq!(error.code, "internal", "{named}");
            for said in [named, "key_failed: no crates to count"] {
                assert!(error.message.contains(said), "{said}: {error}");
            }
            let refused = stopped(data.as_ref()).expect_err("refused");
            assert!(refused.contains(named), "{refused}");
        }
        // Any other error's `data` is kept, and any other stop needs none.
        let line = json!({"id": "2", "error": {"code": "overtaken", "message": "late",
                                               "data": {"last_applied": 6}}});
        assert!(matches!(
            parse_line(&line.to_string()),
            Some(Line::Response { outcome: Err(error), .. })
                if error.data == Some(json!({"last_applied": 6})) && error.key().is_none()
        ));
    }

    #[test]
    fn controls_and_a_place_style_are_read_one_by_one_and_leniently() {
        let styled = |name: &str, style: Value| {
            let mut place = plain_place(name);
            place["style"] = style;
            place
        };
        let mut topology = full_topology(
            json!([
                styled("Light", json!({"fill": "token", "border": "thick"})),
                styled("Waiting", json!("token")),
                plain_place("Passed"),
            ]),
            json!([]),
            json!([]),
        );
        topology["controls"] = json!([
            {"name": "car", "label": "+ Car", "kind": "text", "node": "Waiting",
             "action": "inject", "config": {"placeholder": "name", "kind": "success"}},
            {"label": "no name", "kind": "button"},
            {"name": "change", "label": "Change", "kind": "button", "node": "Change",
             "action": "fire"},
            {"name": "speed", "label": null, "kind": "slider", "config": {"start": 0,
             "stop": 10, "step": 0.5, "value": 2}},
            {"name": "mode", "label": null, "kind": "select",
             "config": {"options": ["a", 3, "b"], "value": "b"}, "extra": true},
            {"name": "dial", "label": null, "kind": "dial", "config": null},
        ]);
        let topology: Topology = serde_json::from_value(topology)
            .expect("a topology with a control it cannot read still reads");
        assert_eq!(
            topology.places[0].style,
            Some(PlaceStyle {
                fill: Some("token".into())
            }),
            "unknown keys of a style ignored"
        );
        assert_eq!(topology.places[1].style, None, "a style that is no object");
        assert_eq!(topology.places[2].style, None);
        let names: Vec<&str> = topology.controls.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["car", "change", "speed", "mode", "dial"],
            "the control with no name dropped, the rest in order; the unknown kind is \
             the mirror's to drop"
        );
        let car = &topology.controls[0];
        assert_eq!(
            (
                car.label.as_deref(),
                car.kind.as_str(),
                car.node.as_deref(),
                car.action.as_deref()
            ),
            (Some("+ Car"), "text", Some("Waiting"), Some("inject"))
        );
        let config = car.config.clone().expect("a config");
        assert_eq!(config.placeholder.as_deref(), Some("name"));
        let speed = topology.controls[2].config.clone().expect("a config");
        assert_eq!(
            (speed.start, speed.stop, speed.step, speed.value),
            (Some(0.0), Some(10.0), Some(0.5), Some(json!(2)))
        );
        assert_eq!(topology.controls[2].label, None);
        assert_eq!(topology.controls[4].config, None);

        let bare: Topology =
            serde_json::from_value(full_topology(json!([]), json!([]), json!([]))).unwrap();
        assert!(
            bare.controls.is_empty(),
            "absent when the net declares none"
        );

        let pressed: PressResult = serde_json::from_value(
            json!({"status": "pressed", "marking_stamp": 9, "running": false, "running_stamp": 0}),
        )
        .unwrap();
        assert_eq!((pressed.status.as_str(), pressed.reason), ("pressed", None));
        let nothing: PressResult = serde_json::from_value(
            json!({"status": "nothing", "reason": "Change is not enabled", "marking_stamp": 9,
                   "running": false, "running_stamp": 0}),
        )
        .unwrap();
        assert_eq!(nothing.reason.as_deref(), Some("Change is not enabled"));
    }

    /// A `fire`, `step` or press answer lists what it reserved under
    /// `reserved`, shaped as its `firings`, beside the firings it launched,
    /// and the key is absent when it reserved none (protocol §6.3, §6.6).
    #[test]
    fn an_answer_lists_the_firings_it_reserved() {
        let reserved = json!({"firing": 4, "transition": "Approve"});
        let only_reserved = json!({"firings": [], "reserved": [reserved],
                                   "marking_stamp": 3, "running": false, "running_stamp": 0});
        for method in ["fire", "step"] {
            let answer: FireResult =
                decode(method, only_reserved.clone()).expect("an answer that reserved");
            assert!(answer.firings.is_empty(), "{method}: nothing launched");
            assert_eq!(
                answer
                    .reserved
                    .iter()
                    .map(|firing| (
                        firing.firing,
                        firing.transition.as_str(),
                        firing.status.is_none()
                    ))
                    .collect::<Vec<_>>(),
                [(4, "Approve", true)],
                "{method}"
            );
        }
        let none: FireResult = decode(
            "fire",
            json!({"firings": [], "marking_stamp": 3, "running": false, "running_stamp": 0}),
        )
        .expect("an answer that reserved nothing");
        assert!(none.reserved.is_empty());

        let pressed: PressResult = decode(
            "press",
            json!({"status": "pressed", "firings": [], "reserved": [reserved],
                   "running": false, "running_stamp": 0,
                   "marking_stamp": 3}),
        )
        .expect("a press that reserved");
        assert_eq!(pressed.status, "pressed");
        assert_eq!(
            pressed.reserved.as_deref().map(<[AnsweredFiring]>::len),
            Some(1)
        );
    }

    /// A reader refuses a message that lacks a field the protocol always
    /// sends, naming the field (protocol §2): a state, for each part of it
    /// and each kind of place, arc and marking entry, a field sent only
    /// where the message says included; a notification, which is skipped;
    /// an answer whose own fields say a field is sent; a response with
    /// neither `result` nor `error`, and an error without its `code`. A
    /// field the protocol may leave out is not needed, and one that may be
    /// `null` may be.
    #[test]
    fn a_message_that_lacks_a_field_the_protocol_always_sends_is_refused_naming_it() {
        let mut whole = full_state(json!([
            {"name": "Ship", "runs": "thread", "waits_for_launch": false, "real_time_limit": 300.0, "tries": 1, "switched_off_when_failed": false,
             "auto_concurrency": 1, "per_thread": 1, "priority": 0.0}
        ]));
        whole["topology"]["places"] = json!([
            {"name": "Dock", "type_name": "Crate", "serializable": true},
            {"name": "Shelf", "type_name": null, "serializable": true},
            {"name": "Yard", "type_name": "Net", "serializable": false, "nested": true,
             "stepping": "inner_first"},
            {"name": "Hold", "type_name": "hold", "subnet": true, "stepping": "inner_first",
             "ports": [{"name": "Bay", "type_name": "Crate", "serializable": true,
                        "port": true}]},
        ]);
        whole["topology"]["arcs"] = json!([
            {"name": "crate", "place": "Dock", "transition": "Ship", "direction": "in",
             "does": "take"},
            {"name": "all", "place": "Shelf", "transition": "Ship", "direction": "in",
             "does": "read", "list_of": "all", "at_least": 0},
            {"name": "full", "place": "Dock", "transition": "Ship", "direction": "in",
             "does": "inhibit", "count": 1},
            {"name": "out", "place": "Dock", "transition": "Ship", "direction": "out", "count": 1},
        ]);
        whole["transitions"] = json!({
            "Ship": {"switched_on": true, "enabled": true, "reserved": [], "in_flight": [], "between_tries": [],
                     "enabling_degree": 1, "waiting_for_free_token": false, "firable": true, "waiting_for_thread": false,
                     "counts": {"reserved": 0, "launched": 0, "landed": 0, "failed": 0}},
        });
        whole["marking"] = json!({"places": {
            "Dock": {"count": 1, "tokens": [{"id": "1", "label": "Crate(1)"}]},
            "Shelf": {"count": 0, "tokens": []},
            "Yard": {"count": 0, "tokens": []},
            "Hold": {"subnet": {"nested_id": "7", "path": [], "marking_stamp": 0, "count": 0},
                     "ports": {"Bay": {"count": 0, "tokens": []}}},
        }});
        decode::<State>("get_state", whole.clone()).expect("the whole state reads");

        let without = |pointer: &str, field: &str| {
            let mut bare = whole.clone();
            bare.pointer_mut(pointer)
                .and_then(Value::as_object_mut)
                .unwrap_or_else(|| panic!("no object at {pointer:?}"))
                .remove(field)
                .unwrap_or_else(|| panic!("no {field:?} at {pointer:?}"));
            decode::<State>("get_state", bare)
        };
        for (pointer, field) in [
            ("", "runtime"),
            ("", "net"),
            ("", "generation"),
            ("", "marking_stamp"),
            ("", "running"),
            ("", "running_stamp"),
            ("", "topology"),
            ("", "transitions"),
            ("", "marking"),
            ("", "progress"),
            ("", "abandoned"),
            ("/topology", "places"),
            ("/topology", "transitions"),
            ("/topology", "arcs"),
            ("/topology", "tie_break"),
            ("/topology/places/0", "serializable"),
            ("/topology/places/1", "type_name"),
            ("/topology/places/2", "stepping"),
            ("/topology/places/3", "ports"),
            ("/topology/places/3", "stepping"),
            ("/topology/places/3/ports/0", "serializable"),
            ("/topology/transitions/0", "runs"),
            ("/topology/transitions/0", "real_time_limit"),
            ("/topology/transitions/0", "auto_concurrency"),
            ("/topology/transitions/0", "per_thread"),
            ("/topology/transitions/0", "priority"),
            ("/topology/transitions/0", "tries"),
            ("/topology/transitions/0", "switched_off_when_failed"),
            ("/topology/arcs/0", "does"),
            ("/topology/arcs/1", "at_least"),
            ("/topology/arcs/2", "count"),
            ("/transitions/Ship", "switched_on"),
            ("/transitions/Ship", "enabled"),
            ("/transitions/Ship", "in_flight"),
            ("/transitions/Ship", "between_tries"),
            ("/transitions/Ship", "enabling_degree"),
            ("/transitions/Ship", "waiting_for_free_token"),
            ("/transitions/Ship", "firable"),
            ("/transitions/Ship", "counts"),
            ("/transitions/Ship/counts", "landed"),
            ("/marking", "places"),
            ("/marking/places/Dock", "count"),
            ("/marking/places/Dock", "tokens"),
            ("/marking/places/Dock/tokens/0", "label"),
            ("/marking/places/Hold", "ports"),
            ("/marking/places/Hold/subnet", "nested_id"),
            ("/marking/places/Hold/subnet", "path"),
            ("/marking/places/Hold/subnet", "marking_stamp"),
            ("/marking/places/Hold/subnet", "count"),
            ("/marking/places/Hold/ports/Bay", "tokens"),
            ("/progress", "counts"),
            ("/progress", "last_landed"),
            ("/progress", "last_progress_at"),
        ] {
            let refused = without(pointer, field).expect_err(&format!("{pointer} {field}"));
            assert!(
                refused.contains(&format!("`{field}`")),
                "{pointer} {field}: {refused}"
            );
        }

        // A notification that lacks one is skipped, its reason naming it.
        let notifications = [
            (
                "reserved",
                json!({"firing": 1, "transition": "Ship", "reserved_at": "2026-12-08T10:00:00.000Z", "tokens": []}),
            ),
            // `tokens` is left out of the launch of a firing reserved.
            (
                "launched",
                json!({"firing": 1, "transition": "Ship", "launched_at": "2026-12-08T10:00:00.000Z"}),
            ),
            (
                "landed",
                json!({"firing": 1, "transition": "Ship", "produced": [],
                              "duration_ms": 0.5}),
            ),
            (
                "failed",
                json!({"firing": 1, "transition": "Ship", "kind": "raised",
                              "error": "no", "put_back": []}),
            ),
            (
                "try_failed",
                json!({"firing": 1, "transition": "Ship", "try_number": 1, "kind": "transition_function",
                       "error": "no", "next_try_at": "2026-12-08T10:00:01.000Z"}),
            ),
            (
                "try_launched",
                json!({"firing": 1, "transition": "Ship", "try_number": 2,
                       "launched_at": "2026-12-08T10:00:01.000Z"}),
            ),
            (
                "function_returned",
                json!({"firing": 1, "transition": "Ship"}),
            ),
            (
                "added",
                json!({"place": "Dock", "id": "2", "label": "Crate(2)"}),
            ),
            ("removed", json!({"place": "Dock", "id": "2"})),
            ("mutated", json!({"place": "Dock", "id": "1"})),
            ("hidden", json!({"kind": "added", "place": "Dock"})),
            (
                "switched",
                json!({"transition": "Ship", "switched_on": false}),
            ),
            ("param_changed", json!({"param": "rate"})),
            ("reloaded", json!({"generation": 2, "reason": "reset"})),
            ("enabled", json!({"transitions": {}})),
            ("idle", json!({"idle_since": null})),
            ("execution_stopped", json!({"reason": "stopped"})),
            (
                "heartbeat",
                json!({"reserved": 0, "in_flight": 0, "between_tries": 0, "abandoned": 0}),
            ),
            (
                "load_progress",
                json!({"step": "build", "message": "building"}),
            ),
        ];
        for (method, params) in notifications {
            let mut whole = params;
            whole["marking_stamp"] = json!(5);
            whole["running"] = json!(false);
            whole["running_stamp"] = json!(0);
            assert!(
                matches!(read_notification(method, whole.clone()), Ok(Some(_))),
                "{method} reads whole"
            );
            for field in whole
                .as_object()
                .expect("params")
                .keys()
                .cloned()
                .collect::<Vec<_>>()
            {
                let mut bare = whole.clone();
                bare.as_object_mut().expect("params").remove(&field);
                let refused = read_notification(method, bare)
                    .expect_err(&format!("{method} without {field}"));
                assert!(
                    refused.contains(&format!("`{field}`")),
                    "{method} {field}: {refused}"
                );
            }
            assert_eq!(
                parse_line(&json!({"method": method, "params": {}}).to_string()),
                None,
                "{method}: skipped"
            );
        }
        let produced = json!({"firing": 1, "transition": "Ship", "duration_ms": 0.5,
                              "produced": [{"arc": "out", "place": "Dock", "id": "3"}],
                              "marking_stamp": 5, "running": false, "running_stamp": 0});
        let refused = read_notification("landed", produced).expect_err("a produced token's label");
        assert!(refused.contains("`label`"), "{refused}");
        let nested = |event: Value| {
            json!({"path": [], "nested_id": "7", "event": event,
                   "marking_stamp": 5, "running": false, "running_stamp": 0})
        };
        let inner = json!({"method": "removed",
                           "params": {"place": "Bay", "id": "1", "running": false, "running_stamp": 0}});
        let refused = read_notification("nested", nested(inner)).expect_err("inner stamp");
        assert!(refused.contains("`marking_stamp`"), "{refused}");
        let mut wrapper = nested(json!({"method": "removed", "params": {
            "place": "Bay", "id": "1", "marking_stamp": 2, "running": false, "running_stamp": 0}}));
        assert!(matches!(
            read_notification("nested", wrapper.clone()),
            Ok(Some(_))
        ));
        wrapper.as_object_mut().expect("params").remove("nested_id");
        let refused = read_notification("nested", wrapper).expect_err("its nested id");
        assert!(refused.contains("`nested_id`"), "{refused}");

        // An answer whose own fields say a field is sent.
        let answer = |method: &str, answer: Value| decode::<Value>(method, answer);
        let launched = |firing: Value| {
            json!({"firings": [firing], "marking_stamp": 5,
                                              "running": false, "running_stamp": 0})
        };
        for method in ["fire", "step"] {
            let landed = launched(json!({"firing": 1, "transition": "T", "status": "landed"}));
            assert!(answer(method, landed).is_err_and(|e| e.contains("`produced`")));
            for (field, other) in [("kind", "error"), ("error", "kind")] {
                let mut failed = json!({"firing": 1, "transition": "T", "status": "failed"});
                failed[other] = json!("transition_function");
                assert!(
                    answer(method, launched(failed))
                        .is_err_and(|e| e.contains(&format!("`{field}`")))
                );
            }
            let in_flight = launched(json!({"firing": 1, "transition": "T"}));
            assert!(answer(method, in_flight).is_ok(), "in flight, no end");
            let none =
                json!({"firings": [], "marking_stamp": 5, "running": false, "running_stamp": 0});
            assert!(answer(method, none).is_ok(), "nothing launched");
        }
        let press =
            json!({"status": "nothing", "marking_stamp": 5, "running": false, "running_stamp": 0});
        assert!(answer("press", press).is_err_and(|e| e.contains("`reason`")));
        let pressed = json!({"status": "pressed", "marking_stamp": 5,
                             "running": false, "running_stamp": 0});
        assert!(answer("press", pressed).is_ok());
        let fired = json!({"status": "pressed", "marking_stamp": 5,
                           "running": false, "running_stamp": 0,
                           "firings": [{"firing": 2, "transition": "T", "status": "landed"}]});
        assert!(answer("press", fired).is_err_and(|e| e.contains("`produced`")));
        let token = |kind: &str| {
            json!({"id": "1", "place": "Dock", "type_name": "Crate", "kind": kind,
                   "running": false, "running_stamp": 0})
        };
        assert!(answer("get_token", token("json")).is_err_and(|e| e.contains("`value`")));
        assert!(answer("get_token", token("text")).is_err_and(|e| e.contains("`text`")));
        let describe = json!({"protocol_version": 4, "runtime": "rust", "nets": []});
        assert!(
            decode::<Describe>("describe", describe)
                .is_err_and(|e| e.contains("`runtime_version`"))
        );
        let tokens = json!({"place": "Dock", "marking_stamp": 5, "count": 1, "offset": 0,
                            "limit": 200, "tokens": [], "running": false, "running_stamp": 0});
        assert!(
            decode::<PlaceTokens>("get_place_tokens", tokens)
                .is_err_and(|e| e.contains("`has_more`"))
        );

        // Every answer says whether the net runs and how often that has
        // changed, but `describe`'s.
        let says = json!({"running": false, "running_stamp": 0});
        for method in [
            "load",
            "get_token",
            "query",
            "distinct",
            "press",
            "launch",
            "start",
        ] {
            for field in ["running", "running_stamp"] {
                let mut bare = says.clone();
                bare.as_object_mut().expect("an answer").remove(field);
                let refused = answer(method, bare).expect_err(&format!("{method} {field}"));
                assert!(
                    refused.contains(&format!("`{field}`")),
                    "{method}: {refused}"
                );
            }
        }

        // A response with neither `result` nor `error`, and an error
        // without its `code`, are errors naming what they lack.
        let Some(Line::Response {
            outcome: Err(error),
            ..
        }) = parse_line(r#"{"id":"1"}"#)
        else {
            panic!("an error");
        };
        assert!(error.message.contains("`result`"), "{error}");
        let Some(Line::Response {
            outcome: Err(error),
            ..
        }) = parse_line(r#"{"id":"1","error":{"message":"no"}}"#)
        else {
            panic!("an error");
        };
        assert!(error.message.contains("`code`"), "{error}");
    }

    /// A runner that names a net's marking stamp its version, as protocol
    /// version 4 did before the release, says `protocol_version: 4` too: its
    /// lines are refused, naming the field they lack. The stamps of the nets
    /// across a port are read by their names now.
    #[test]
    fn a_line_with_the_earlier_name_of_the_marking_stamp_is_refused_naming_the_stamp() {
        let removed = json!({"place": "Dock", "id": "2", "marking_version": 5,
                             "running": false, "running_stamp": 0});
        let refused = read_notification("removed", removed).expect_err("the earlier name");
        assert!(refused.contains("`marking_stamp`"), "{refused}");
        let mut state = full_state(json!([]));
        let fields = state.as_object_mut().expect("a state");
        let stamp = fields.remove("marking_stamp").expect("a stamp");
        fields.insert("marking_version".to_string(), stamp);
        let refused = decode::<State>("get_state", state).expect_err("the earlier name");
        assert!(refused.contains("`marking_stamp`"), "{refused}");
        let answer = json!({"firings": [], "marking_version": 5, "running": false,
                            "running_stamp": 0});
        let refused = decode::<FireResult>("fire", answer).expect_err("the earlier name");
        assert!(refused.contains("`marking_stamp`"), "{refused}");

        let across = json!({"place": "Hold", "port": "Bay", "id": "1", "marking_stamp": 5,
                            "subnet_marking_stamps": {"Hold": 3}, "outer_marking_stamp": 9,
                            "running": false, "running_stamp": 0});
        let read = read_notification("removed", across)
            .expect("it reads")
            .expect("known");
        assert_eq!(read.subnet_stamps().map(|stamps| stamps["Hold"]), Some(3));
        assert_eq!(read.outer_stamp(), Some(9));
    }

    /// A topology carries its `tie_break`, always, as a word kept as it
    /// came, and its `selector` where the net has one.
    #[test]
    fn a_topology_carries_its_tie_break_and_a_selector_where_it_has_one() {
        let mut state = full_state(json!([]));
        let read = |state: &Value| {
            let topology = decode::<State>("get_state", state.clone())
                .expect("it reads")
                .topology;
            (topology.tie_break, topology.selector)
        };
        assert_eq!(read(&state), ("first_declared".to_string(), None));
        state["topology"]["tie_break"] = json!("round_robin");
        state["topology"]["selector"] = json!("prefer_urgent");
        assert_eq!(
            read(&state),
            ("round_robin".to_string(), Some("prefer_urgent".to_string()))
        );
        state["topology"]["tie_break"] = json!("coin_flip");
        assert_eq!(read(&state).0, "coin_flip", "kept as it came");
    }

    /// A2. A transition's state, an `enabled`, `idle`, `execution_stopped`,
    /// `clock` and the kind of failure `deadline_passed` read as the wire
    /// writes them, and a state without its clock is refused. What the net
    /// waits for, `waiting`, is read from the Rust runner's state, from a
    /// stop `waiting` and from an `idle`; a stop for nothing carries none.
    #[test]
    fn every_new_field_of_the_wire_is_read_and_a_state_without_its_clock_is_refused() {
        use crate::remote::testing::{BakeryTransport, SIX};
        use crate::remote::{Transport, wire};

        let mut transport = BakeryTransport::new();
        for line in [
            json!({"id": "1", "method": "load", "params": {"net": "bakery"}}),
            json!({"id": "2", "method": "get_state", "params": {}}),
        ] {
            transport.send(&line.to_string()).expect("sent");
        }
        let lines = transport.receive().expect("lines");
        let state: serde_json::Value = lines
            .iter()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find(|line| line["id"] == "2")
            .expect("the state")["result"]
            .clone();
        let read: wire::State = wire::decode("get_state", state.clone()).expect("reads");
        assert_eq!(read.clock.kind, wire::ClockKind::Simulated);
        assert_eq!((read.clock.now.as_str(), read.clock.rate), (SIX, Some(0.0)));
        assert_eq!(
            read.transitions["Stir"].due.as_deref(),
            Some("2026-12-12T06:10:00.000Z")
        );
        let waiting = read
            .waiting
            .as_ref()
            .expect("the state says what the net waits for");
        assert_eq!(
            (waiting.kind.as_str(), waiting.at.as_deref()),
            ("clock", Some("2026-12-12T06:10:00.000Z"))
        );
        assert_eq!(
            waiting.words,
            "waits for the clock: transition \"Stir\" is due to fire at 2026-12-12T06:10:00.000Z"
        );
        let mut bare = state;
        bare.as_object_mut().expect("an object").remove("clock");
        let refused = wire::decode::<wire::State>("get_state", bare).expect_err("refused");
        assert!(refused.contains("`clock`"), "{refused}");

        let notification = |line: serde_json::Value| match wire::parse_line(&line.to_string()) {
            Some(Line::Notification(notification)) => notification,
            other => panic!("not a notification: {other:?}"),
        };
        let clock = notification(json!({"method": "clock", "params": {
            "now": "2026-12-12T06:10:00.000Z", "rate": 60, "next_due": "2026-12-12T06:30:00.000Z",
            "marking_stamp": 4, "running": false, "running_stamp": 0}}));
        assert!(matches!(
            clock,
            Notification::Clock {
                marking_stamp: 4,
                ..
            }
        ));
        assert_eq!(clock.running(), says(false));
        assert!(matches!(&clock, Notification::Clock { rate, .. } if *rate == 60.0));
        let rise = json!({"kind": "clock", "words": "waits for the clock: transition \"Rise\" is due to fire at 2026-12-12T07:00:00.000Z",
                          "at": "2026-12-12T07:00:00.000Z", "what": "fire", "transition": "Rise", "switched_off": false});
        let stopped = notification(json!({"method": "execution_stopped", "params": {
            "reason": "waiting", "next_due": "2026-12-12T07:00:00.000Z", "waiting": rise,
            "marking_stamp": 4, "running": false, "running_stamp": 0}}));
        let Notification::ExecutionStopped {
            reason,
            next_due,
            waiting,
            ..
        } = &stopped
        else {
            panic!("a stop");
        };
        assert_eq!(
            (reason.as_str(), next_due.as_deref()),
            ("waiting", Some("2026-12-12T07:00:00.000Z"))
        );
        let rise_read = Waiting {
            kind: "clock".to_string(),
            words: "waits for the clock: transition \"Rise\" is due to fire at \
                    2026-12-12T07:00:00.000Z"
                .to_string(),
            at: Some("2026-12-12T07:00:00.000Z".to_string()),
            transition: Some("Rise".to_string()),
            what: Some("fire".to_string()),
            switched_off: Some(false),
            ..Waiting::default()
        };
        assert_eq!(waiting.as_deref(), Some(&rise_read));
        let idle = notification(json!({"method": "idle", "params": {
            "idle_since": "2026-12-12T06:10:00.000Z", "next_due": "2026-12-12T07:00:00.000Z",
            "waiting": rise, "marking_stamp": 4, "running": true, "running_stamp": 1}}));
        assert!(matches!(
            &idle,
            Notification::Idle {
                next_due: Some(_),
                waiting: Some(waiting),
                ..
            } if **waiting == rise_read
        ));
        let quiet = notification(json!({"method": "execution_stopped", "params": {
            "reason": "no_enabled_transitions", "marking_stamp": 4, "running": false, "running_stamp": 0}}));
        assert!(matches!(
            &quiet,
            Notification::ExecutionStopped { waiting: None, .. }
        ));
        let enabled = notification(
            json!({"method": "enabled", "params": {"transitions": {"Rise": {
            "enabling_degree": 1, "waiting_for_free_token": false, "firable": false,
            "waiting_for_thread": false, "enabled_since": "2026-12-12T06:00:00.000Z",
            "due": "2026-12-12T07:00:00.000Z", "timing_failed": true}},
            "marking_stamp": 4, "running": false, "running_stamp": 0}}),
        );
        let Notification::Enabled { transitions, .. } = enabled else {
            panic!("an enabled");
        };
        let rise = &transitions["Rise"];
        assert_eq!(
            (
                rise.enabled_since.as_deref(),
                rise.due.as_deref(),
                rise.timing_failed
            ),
            (
                Some("2026-12-12T06:00:00.000Z"),
                Some("2026-12-12T07:00:00.000Z"),
                true
            )
        );
        assert_eq!(
            crate::remote::mirror::failure_kind("deadline_passed"),
            petritype::FailureKind::DeadlinePassed
        );
    }

    /// Every kind of wait whole, as the protocol writes it (§5
    /// `waiting`), each field its kind always carries present and each it
    /// may leave out absent.
    fn whole_waits() -> Vec<Value> {
        let holder = json!({"transition": "Look", "state": "reads"});
        vec![
            json!({"kind": "launch", "words": "w", "firing": 4, "transition": "Hold",
                   "clock": {"kind": "clock", "words": "w", "at": "2026-12-08T11:00:00.000Z",
                             "what": "fire", "transition": "Ring", "switched_off": false}}),
            json!({"kind": "clock", "words": "w", "at": "2026-12-08T11:00:00.000Z",
                   "what": "fire", "transition": "Ring", "switched_off": false}),
            json!({"kind": "clock", "words": "w", "at": "2026-12-08T11:00:00.000Z",
                   "what": "try", "firing": 2, "transition": "Charge", "switched_off": false}),
            json!({"kind": "clock", "words": "w", "at": "2026-12-08T11:00:00.000Z",
                   "what": "deadline", "firing": 2, "transition": "Charge",
                   "switched_off": true}),
            json!({"kind": "clock", "words": "w", "at": "2026-12-08T09:00:00.000Z",
                   "what": "fire", "transition": "Ring", "switched_off": false,
                   "holder": holder}),
            json!({"kind": "switch", "words": "w", "firing": 2, "transition": "Charge"}),
            json!({"kind": "free_token", "words": "w", "transition": "Change",
                   "token": {"place": "Light", "id": "0"}, "use": "take", "holder": holder}),
            json!({"kind": "held", "words": "w", "token": {"place": "Shelf", "id": "0"},
                   "holder": holder}),
        ]
    }

    /// A wait that lacks a field its kind always carries (protocol §5
    /// `waiting`), a token or a holder that lacks one of its own, or a
    /// launch whose clock beside it lacks one, is refused naming the field,
    /// as any message that lacks a field the protocol always sends (DESIGN
    /// §4.1): the state that carries it is not read, and an `idle` or an
    /// `execution_stopped` that carries it is skipped. The fields a wait
    /// may leave out (`path`, `nested_id`, a launch's `clock`, the `token` of
    /// a net itself held, a token's `port`, a holder's `firing` and `path`)
    /// are not needed.
    #[test]
    fn a_wait_that_lacks_a_field_its_kind_always_carries_is_refused_naming_it() {
        let state_with = |waiting: &Value| {
            let mut state = full_state(json!([]));
            state["waiting"] = waiting.clone();
            decode::<State>("get_state", state)
        };
        let stopped_with = |waiting: &Value| {
            read_notification(
                "execution_stopped",
                json!({"reason": "waiting", "waiting": waiting, "marking_stamp": 5,
                       "running": false, "running_stamp": 0}),
            )
        };
        let idle_with = |waiting: &Value| {
            read_notification(
                "idle",
                json!({"idle_since": null, "waiting": waiting, "marking_stamp": 5,
                       "running": true, "running_stamp": 1}),
            )
        };
        for whole in whole_waits() {
            assert!(state_with(&whole).is_ok(), "{whole}");
            assert!(matches!(stopped_with(&whole), Ok(Some(_))), "{whole}");
            assert!(matches!(idle_with(&whole), Ok(Some(_))), "{whole}");
            // Each field it carries, each of a token's and a holder's, and
            // each of the clock beside a launch, which may itself be left
            // out.
            let mut pointers: Vec<String> = Vec::new();
            let object = whole.as_object().expect("a wait");
            for (field, value) in object {
                // A clock wait's holder is there only where a firing holds
                // the net, and a held net's token only where a token
                // carries it.
                let may_be_left_out = field == "clock"
                    || (field == "holder" && object["kind"] == "clock")
                    || (field == "token" && object["kind"] == "held");
                if !may_be_left_out {
                    pointers.push(format!("/{field}"));
                }
                if let Some(inner) = value.as_object() {
                    pointers.extend(inner.keys().map(|key| format!("/{field}/{key}")));
                }
            }
            for pointer in pointers {
                let (parent, field) = pointer.rsplit_once('/').expect("a pointer");
                let mut bare = whole.clone();
                bare.pointer_mut(parent)
                    .and_then(Value::as_object_mut)
                    .expect("an object")
                    .remove(field);
                let named = format!("`{field}`");
                let refused = state_with(&bare).expect_err(&format!("{whole}: {pointer}"));
                assert!(refused.contains(&named), "{pointer}: {refused}");
                let refused = stopped_with(&bare).expect_err(&format!("{whole}: {pointer}"));
                assert!(refused.contains(&named), "{pointer}: {refused}");
                assert!(
                    idle_with(&bare).is_err_and(|refused| refused.contains(&named)),
                    "{pointer}"
                );
                assert_eq!(
                    parse_line(
                        &json!({"method": "execution_stopped", "params": {
                            "reason": "waiting", "waiting": bare, "marking_stamp": 5,
                            "running": false, "running_stamp": 0}})
                        .to_string()
                    ),
                    None,
                    "{pointer}: skipped"
                );
            }
        }
        // What a wait may leave out.
        let path = json!([{"place": "Tills", "token": "0", "net": ""}]);
        for mut wait in whole_waits() {
            wait["path"] = path.clone();
            wait["nested_id"] = json!("7");
            if wait.get("token").is_some() {
                wait["token"]["port"] = json!("Inbox");
            }
            if wait.get("holder").is_some() {
                wait["holder"]["firing"] = json!(3);
                wait["holder"]["path"] = path.clone();
                wait["holder"]["nested_id"] = json!("7");
            }
            assert!(state_with(&wait).is_ok(), "{wait}");
        }
        let mut launch = whole_waits().remove(0);
        launch.as_object_mut().expect("a wait").remove("clock");
        assert!(
            state_with(&launch).is_ok(),
            "a launch with nothing beside it"
        );
        // A net inside that is itself held says so with no token (protocol
        // §5 `waiting`, since 2026-12-23).
        let mut held = whole_waits().pop().expect("a wait");
        assert_eq!(held["kind"], "held");
        held.as_object_mut().expect("a wait").remove("token");
        held["holder"]["state"] = json!("between_tries");
        let read = state_with(&held).expect("the state reads").waiting;
        assert!(read.is_some_and(|waits| waits.token.is_none()));
        // A field of the wrong kind does not read.
        let mut odd = whole_waits().remove(5);
        odd["firing"] = json!("two");
        assert!(state_with(&odd).is_err(), "a firing is a number");
    }

    /// A stop whose reason is `waiting` always carries what the net waits
    /// for (protocol §6.3, §7.2), as both runners send it: one without it,
    /// or with `null`, is refused naming the field, and the line skipped,
    /// as any message that lacks a field the protocol always sends (DESIGN
    /// §4.1). A stop for any other reason needs none.
    #[test]
    fn a_stop_waiting_that_carries_no_wait_is_refused_naming_it() {
        for waiting in [None, Some(Value::Null)] {
            let mut params = json!({"reason": "waiting", "marking_stamp": 5,
                                    "running": false, "running_stamp": 0});
            if let Some(waiting) = waiting {
                params["waiting"] = waiting;
            }
            let refused =
                read_notification("execution_stopped", params.clone()).expect_err("refused");
            assert!(refused.contains("`waiting`"), "{refused}");
            let line = json!({"method": "execution_stopped", "params": params});
            assert_eq!(parse_line(&line.to_string()), None, "skipped");
        }
        let whole = json!({"reason": "waiting", "waiting": whole_waits().remove(5),
                           "marking_stamp": 5, "running": false, "running_stamp": 0});
        assert!(matches!(
            read_notification("execution_stopped", whole),
            Ok(Some(Notification::ExecutionStopped {
                waiting: Some(_),
                ..
            }))
        ));
        for reason in [
            "no_enabled_transitions",
            "until_reached",
            "transition_failed",
        ] {
            assert!(
                matches!(
                    read_notification(
                        "execution_stopped",
                        json!({"reason": reason, "marking_stamp": 5, "running": false, "running_stamp": 0})
                    ),
                    Ok(Some(Notification::ExecutionStopped { waiting: None, .. }))
                ),
                "{reason}"
            );
        }
    }

    /// A2. A timing of no shape refuses the topology, as both runners refuse
    /// it; one that fits is the library's own, a fixed length or anchor as a
    /// value and an argument given as a parameter by its name.
    #[test]
    fn a_timing_reads_into_the_librarys_and_one_of_no_shape_is_refused() {
        for (written, words) in [
            (json!({"function": "after", "length": 300.0}), "after 5min"),
            (json!({"function": "after", "length": 0.25}), "after 250ms"),
            (
                json!({"function": "every", "length": {"parameter": "period"}}),
                "every <period>",
            ),
            (
                json!({"function": "every", "length": 60, "anchor": "2027-01-15T09:00:07.000Z"}),
                "every 1min from 2027-01-15T09:00:07.000Z",
            ),
            (
                json!({"function": "daily_at", "time": "08:00", "utc_offset": "+01:00"}),
                "daily at 08:00 +01:00",
            ),
            (json!({"function": "opening_hours"}), "opening_hours"),
        ] {
            let timing = Timing::read(&written).unwrap_or_else(|why| panic!("{written}: {why}"));
            assert_eq!(timing.to_string(), words);
        }
        for refused in [
            json!("after"),
            json!({"length": 5}),
            json!({"function": ""}),
            json!({"function": "after"}),
            json!({"function": "after", "length": -1}),
            json!({"function": "after", "length": "5"}),
            json!({"function": "every", "length": 0}),
            json!({"function": "every", "length": 5, "anchor": "nine o'clock"}),
            json!({"function": "daily_at", "time": "08:00"}),
            json!({"function": "after", "length": {"parameter": ""}}),
            json!({"function": "after", "length": {"parameter": "delay", "also": 1}}),
            json!({"function": "opening_hours", "time": "08:00"}),
        ] {
            assert!(Timing::read(&refused).is_err(), "{refused}");
        }
    }

    mod prop_tests {
        use proptest::prelude::*;
        use serde_json::{Map, json};

        use super::super::*;

        fn arb_short_string() -> impl Strategy<Value = String> {
            prop_oneof![
                proptest::sample::select(vec![
                    "".to_string(),
                    "id".to_string(),
                    "method".to_string(),
                    "params".to_string(),
                    "result".to_string(),
                    "error".to_string(),
                    "code".to_string(),
                    "message".to_string(),
                    "function".to_string(),
                    "key".to_string(),
                    "value".to_string(),
                    "values".to_string(),
                    "parameter".to_string(),
                    "filters".to_string(),
                    "over".to_string(),
                    "all".to_string(),
                    "arcs".to_string(),
                    "arc".to_string(),
                    "guards".to_string(),
                    "length".to_string(),
                    "anchor".to_string(),
                    "time".to_string(),
                    "utc_offset".to_string(),
                    "place".to_string(),
                    "token".to_string(),
                    "net".to_string(),
                    "nested".to_string(),
                    "equal".to_string(),
                    "one_of".to_string(),
                    "all_of".to_string(),
                    "same_key".to_string(),
                    "after".to_string(),
                    "every".to_string(),
                    "daily_at".to_string(),
                    "doubling".to_string(),
                    "stream_gap".to_string(),
                    "projection".to_string(),
                    "launched".to_string(),
                ]),
                proptest::collection::vec(any::<char>(), 0..=16)
                    .prop_map(|cs| cs.into_iter().collect()),
            ]
        }

        fn arb_non_empty_string() -> impl Strategy<Value = String> {
            proptest::collection::vec(any::<char>(), 1..=16).prop_map(|cs| cs.into_iter().collect())
        }

        fn arb_json_value() -> impl Strategy<Value = Value> {
            let leaf = prop_oneof![
                Just(Value::Null),
                any::<bool>().prop_map(Value::Bool),
                any::<i64>().prop_map(Value::from),
                any::<u64>().prop_map(Value::from),
                any::<f64>().prop_map(|f| {
                    serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number)
                }),
                arb_short_string().prop_map(Value::String),
            ];
            leaf.prop_recursive(4, 48, 6, |inner| {
                prop_oneof![
                    proptest::collection::vec(inner.clone(), 0..=6).prop_map(Value::Array),
                    proptest::collection::btree_map(arb_short_string(), inner, 0..=6).prop_map(
                        |m| {
                            let mut obj = Map::new();
                            for (k, v) in m {
                                obj.insert(k, v);
                            }
                            Value::Object(obj)
                        },
                    ),
                ]
            })
        }

        fn arb_non_null_json_value() -> impl Strategy<Value = Value> {
            prop_oneof![
                any::<bool>().prop_map(Value::Bool),
                any::<i64>().prop_map(Value::from),
                arb_short_string().prop_map(Value::String),
                Just(json!([])),
                Just(json!({})),
            ]
        }

        fn arb_key_value() -> impl Strategy<Value = KeyValue> {
            prop_oneof![
                any::<String>().prop_map(KeyValue::Str),
                any::<i64>().prop_map(KeyValue::Int),
                any::<bool>().prop_map(KeyValue::Bool),
                any::<f64>()
                    .prop_filter("finite", |f| f.is_finite())
                    .prop_map(KeyValue::Float),
            ]
        }

        fn place_name_from_json(value: &Value) -> Option<PlaceName> {
            match value {
                Value::String(place) => Some(PlaceName::own(place.clone())),
                Value::Object(map) if map.len() == 2 => {
                    let place = map.get("place")?.as_str()?;
                    let port = map.get("port")?.as_str()?;
                    Some(PlaceName::port(place, port))
                }
                _ => None,
            }
        }

        fn filter_to_json(filter: &Filter) -> Value {
            match filter {
                Filter::Compare {
                    comparison,
                    key,
                    operand,
                } => match operand {
                    Operand::Value(v) => json!({
                        "function": comparison.name(),
                        "key": key,
                        "value": key_value_json(v),
                    }),
                    Operand::Parameter(p) => json!({
                        "function": comparison.name(),
                        "key": key,
                        "parameter": p,
                    }),
                },
                Filter::OneOf { key, values } => json!({
                    "function": "one_of",
                    "key": key,
                    "values": values.iter().map(key_value_json).collect::<Vec<_>>(),
                }),
                Filter::AllOf { filters } => json!({
                    "function": "all_of",
                    "filters": filters.iter().map(filter_to_json).collect::<Vec<_>>(),
                }),
                Filter::Absent { key } => json!({"function": "absent", "key": key}),
                Filter::Present { key } => json!({"function": "present", "key": key}),
                Filter::Function { name, over_all } => {
                    if *over_all {
                        json!({"function": name, "over": "all"})
                    } else {
                        json!({"function": name})
                    }
                }
            }
        }

        fn filter_allowed_keys(filter: &Filter) -> &'static [&'static str] {
            match filter {
                Filter::Compare { .. } => &["function", "key", "value", "parameter"],
                Filter::OneOf { .. } => &["function", "key", "values"],
                Filter::AllOf { .. } => &["function", "filters"],
                Filter::Absent { .. } | Filter::Present { .. } => &["function", "key"],
                Filter::Function { .. } => &["function", "over"],
            }
        }

        fn arb_filter() -> impl Strategy<Value = Filter> {
            let comparison = proptest::sample::select(Comparison::ALL.to_vec());
            let operand = prop_oneof![
                arb_key_value().prop_map(Operand::Value),
                arb_short_string().prop_map(Operand::Parameter),
            ];
            let designer_name = proptest::collection::vec(any::<char>(), 0..=16)
                .prop_map(|cs| cs.into_iter().collect::<String>())
                .prop_filter("designer filter name", |name| {
                    !matches!(name.as_str(), "one_of" | "all_of" | "absent" | "present")
                        && Comparison::named(name).is_none()
                });
            let leaf = prop_oneof![
                (comparison, arb_short_string(), operand).prop_map(|(comparison, key, operand)| {
                    Filter::Compare {
                        comparison,
                        key,
                        operand,
                    }
                },),
                (
                    arb_short_string(),
                    proptest::collection::vec(arb_key_value(), 1..=5),
                )
                    .prop_map(|(key, values)| Filter::OneOf { key, values }),
                arb_short_string().prop_map(|key| Filter::Absent { key }),
                arb_short_string().prop_map(|key| Filter::Present { key }),
                (designer_name, any::<bool>())
                    .prop_map(|(name, over_all)| Filter::Function { name, over_all }),
            ];
            leaf.prop_recursive(3, 24, 4, |inner| {
                proptest::collection::vec(inner, 1..=4)
                    .prop_map(|filters| Filter::AllOf { filters })
            })
        }

        fn inject_nulls_recursively(value: &mut Value, extra_keys: &[String]) {
            if let Value::Object(map) = value {
                for child in map.values_mut() {
                    inject_nulls_recursively(child, extra_keys);
                }
                for key in extra_keys {
                    if !map.contains_key(key) {
                        map.insert(key.clone(), Value::Null);
                    }
                }
            } else if let Value::Array(items) = value {
                for item in items {
                    inject_nulls_recursively(item, extra_keys);
                }
            }
        }

        fn guard_to_json(guard: &Guard) -> Value {
            match guard {
                Guard::SameKey { arcs } => json!({
                    "function": "same_key",
                    "arcs": [
                        {"arc": arcs[0].arc, "key": arcs[0].key},
                        {"arc": arcs[1].arc, "key": arcs[1].key},
                    ],
                }),
                Guard::AllOf { guards } => json!({
                    "function": "all_of",
                    "guards": guards.iter().map(guard_to_json).collect::<Vec<_>>(),
                }),
                Guard::Function { name } => json!({"function": name}),
            }
        }

        fn guard_allowed_keys(guard: &Guard) -> &'static [&'static str] {
            match guard {
                Guard::SameKey { .. } => &["function", "arcs"],
                Guard::AllOf { .. } => &["function", "guards"],
                Guard::Function { .. } => &["function"],
            }
        }

        fn arb_guard() -> impl Strategy<Value = Guard> {
            let same_key = (
                arb_non_empty_string(),
                arb_non_empty_string(),
                arb_non_empty_string(),
                arb_non_empty_string(),
            )
                .prop_filter("distinct arc names", |(a1, _, a2, _)| a1 != a2)
                .prop_map(|(a1, k1, a2, k2)| Guard::SameKey {
                    arcs: [ArcKey { arc: a1, key: k1 }, ArcKey { arc: a2, key: k2 }],
                });
            let func = arb_non_empty_string()
                .prop_filter("designer guard name", |n| n != "same_key" && n != "all_of")
                .prop_map(|name| Guard::Function { name });
            let leaf = prop_oneof![same_key, func];
            leaf.prop_recursive(3, 24, 4, |inner| {
                proptest::collection::vec(inner, 1..=4).prop_map(|guards| Guard::AllOf { guards })
            })
        }

        fn arb_valid_instant() -> impl Strategy<Value = String> {
            let date = (1970u64..=2500, 1u64..=12, 1u64..=28);
            let time = (
                0u64..=23,
                0u64..=59,
                0u64..=59,
                proptest::option::of(0u32..1_000),
                any::<bool>(),
            );
            (date, time).prop_map(|((y, mo, d), (h, mi, s, ms, z))| {
                let suffix = if z { "Z" } else { "+00:00" };
                match ms {
                    Some(ms) => {
                        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}{suffix}")
                    }
                    None => format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}{suffix}"),
                }
            })
        }

        fn arb_valid_timing_json() -> impl Strategy<Value = (Value, &'static [&'static str])> {
            let non_neg_secs = prop_oneof![Just(0.0f64), 0.001f64..=1e12];
            let pos_secs = 0.001f64..=1e12;
            let param = || arb_non_empty_string().prop_map(|name| json!({"parameter": name}));
            let non_neg_arg = prop_oneof![non_neg_secs.prop_map(|s| json!(s)), param()];
            let pos_arg = prop_oneof![pos_secs.prop_map(|s| json!(s)), param()];
            let anchor_arg = prop_oneof![arb_valid_instant().prop_map(Value::String), param()];
            let text_arg = prop_oneof![arb_non_empty_string().prop_map(Value::String), param()];
            let designer_name = arb_non_empty_string().prop_filter("designer timing", |n| {
                !matches!(n.as_str(), "after" | "doubling" | "every" | "daily_at")
            });

            prop_oneof![
                non_neg_arg.prop_map(|len| (
                    json!({"function": "after", "length": len}),
                    &["function", "length"][..],
                )),
                pos_arg.clone().prop_map(|len| (
                    json!({"function": "doubling", "length": len}),
                    &["function", "length"][..],
                )),
                (pos_arg, proptest::option::of(anchor_arg)).prop_map(|(len, anchor)| {
                    let mut obj = json!({"function": "every", "length": len});
                    if let Some(a) = anchor {
                        obj["anchor"] = a;
                    }
                    (obj, &["function", "length", "anchor"][..])
                }),
                (text_arg.clone(), text_arg).prop_map(|(time, offset)| (
                    json!({"function": "daily_at", "time": time, "utc_offset": offset}),
                    &["function", "time", "utc_offset"][..],
                )),
                designer_name.prop_map(|name| (json!({"function": name}), &["function"][..])),
            ]
        }

        proptest! {
            #![proptest_config(crate::prop::config(128))]

            #[test]
            fn parsers_never_panic_on_arbitrary_json_or_strings(
                value in arb_json_value(),
                raw in any::<String>(),
            ) {
                let _ = parse_line(&raw);
                let _ = parse_line(&value.to_string());
                let _ = Filter::read(&value);
                let _ = Guard::read(&value);
                let _ = Timing::read(&value);
                let _ = key_value(&value);
                let _ = keys_from(Some(value.clone()));
                let _ = keys_from(None);
                let _ = path_from(value.clone());
                let prio = declared_priority(value.clone());
                prop_assert!(prio.is_ok());
                match &value {
                    Value::Number(n) if n.as_f64().is_some() => {
                        prop_assert!(matches!(
                            prio.unwrap(),
                            Some(crate::reader::PrioritySummary::Number(_))
                        ));
                    }
                    Value::String(name) => {
                        prop_assert_eq!(
                            prio.unwrap(),
                            Some(crate::reader::PrioritySummary::Function { name: name.clone() })
                        );
                    }
                    _ => {
                        prop_assert_eq!(prio.unwrap(), None);
                    }
                }
            }

            #[test]
            fn key_value_round_trips_through_json(kv in arb_key_value()) {
                let json_val = key_value_json(&kv);
                prop_assert_eq!(key_value(&json_val), Some(kv.clone()));
                // `serde_json` without `float_roundtrip` can drift by a few ULPs
                // on extreme exponents when parsing decimal text back to f64;
                // verify `key_value` preserves the parsed float faithfully.
                let reparsed: Value =
                    serde_json::from_str(&json_val.to_string()).expect("valid JSON");
                match (key_value(&reparsed), &kv) {
                    (Some(KeyValue::Float(got)), KeyValue::Float(want)) => {
                        prop_assert_eq!(Some(got), reparsed.as_f64());
                        let same_zero = got == 0.0 && *want == 0.0;
                        let within_ulps = got.is_sign_positive() == want.is_sign_positive()
                            && got.to_bits().abs_diff(want.to_bits()) <= 8;
                        prop_assert!(
                            same_zero || within_ulps,
                            "float drifted beyond 8 ULPs: got={got:?}, want={want:?}"
                        );
                    }
                    (got, _) => prop_assert_eq!(got, Some(kv)),
                }
            }

            #[test]
            fn key_value_rejects_u64_above_i64_max(n in (i64::MAX as u64 + 1)..=u64::MAX) {
                prop_assert_eq!(key_value(&Value::from(n)), None);
            }

            #[test]
            fn place_name_round_trips_through_json_and_token_entries(
                place in any::<String>(),
                port in proptest::option::of(any::<String>()),
            ) {
                let name = match &port {
                    None => PlaceName::own(place.clone()),
                    Some(p) => PlaceName::port(place.clone(), p.clone()),
                };
                let encoded = name.json();
                match &port {
                    None => prop_assert!(encoded.is_string()),
                    Some(_) => prop_assert!(encoded.is_object()),
                }
                let reparsed: Value =
                    serde_json::from_str(&encoded.to_string()).expect("valid JSON");
                prop_assert_eq!(place_name_from_json(&reparsed), Some(name.clone()));

                let mut firing_obj =
                    json!({"arc": "a", "place": place, "id": "1", "does": "take"});
                let mut put_back_obj = json!({"arc": "a", "place": place, "id": "1"});
                let mut produced_obj =
                    json!({"arc": "a", "place": place, "id": "1", "label": "L"});
                if let Some(p) = &port {
                    firing_obj["port"] = json!(p);
                    put_back_obj["port"] = json!(p);
                    produced_obj["port"] = json!(p);
                }
                let ft: FiringToken =
                    serde_json::from_str(&firing_obj.to_string()).expect("FiringToken reads");
                let pb: PutBack =
                    serde_json::from_str(&put_back_obj.to_string()).expect("PutBack reads");
                let pr: Produced =
                    serde_json::from_str(&produced_obj.to_string()).expect("Produced reads");
                prop_assert_eq!(ft.place, name.clone());
                prop_assert_eq!(pb.place, name.clone());
                prop_assert_eq!(pr.place, name);
            }

            #[test]
            fn filter_read_round_trips_and_treats_null_as_absent(
                filter in arb_filter(),
                extra_keys in proptest::collection::vec(arb_short_string(), 0..=6),
            ) {
                let wire = filter_to_json(&filter);
                prop_assert_eq!(Filter::read(&wire), Ok(filter.clone()));
                prop_assert_eq!(serde_json::from_value::<Filter>(wire.clone()).ok(), Some(filter.clone()));

                let mut with_nulls = wire;
                let mut null_keys = extra_keys;
                null_keys.extend([
                    "parameter".to_string(),
                    "value".to_string(),
                    "over".to_string(),
                    "unknown_extra".to_string(),
                ]);
                inject_nulls_recursively(&mut with_nulls, &null_keys);
                prop_assert_eq!(Filter::read(&with_nulls), Ok(filter));
            }

            #[test]
            fn filter_read_null_invariance_on_arbitrary_objects(
                entries in proptest::collection::btree_map(arb_short_string(), arb_json_value(), 0..=6),
                extra_keys in proptest::collection::vec(arb_short_string(), 0..=6),
            ) {
                let mut base = Map::new();
                for (k, v) in entries {
                    base.insert(k, v);
                }
                let mut with_nulls = base.clone();
                for k in extra_keys {
                    with_nulls.entry(k).or_insert(Value::Null);
                }
                prop_assert_eq!(
                    Filter::read(&Value::Object(with_nulls)),
                    Filter::read(&Value::Object(base)),
                );
            }

            #[test]
            fn filter_read_rejects_unknown_keys_and_invalid_shapes(
                filter in arb_filter(),
                raw_key in arb_short_string(),
                extra_val in arb_non_null_json_value(),
                cmp_idx in 0..Comparison::ALL.len(),
            ) {
                let allowed = filter_allowed_keys(&filter);
                let bad_key = if allowed.contains(&raw_key.as_str()) {
                    format!("{raw_key}_extra")
                } else {
                    raw_key.clone()
                };
                let mut mutated = filter_to_json(&filter);
                mutated
                    .as_object_mut()
                    .expect("filter is an object")
                    .insert(bad_key, extra_val);
                prop_assert!(Filter::read(&mutated).is_err());

                // Empty all_of and one_of are always rejected.
                let empty_all_of = json!({"function": "all_of", "filters": []});
                prop_assert!(Filter::read(&empty_all_of).is_err());
                let empty_one_of = json!({"function": "one_of", "key": raw_key, "values": []});
                prop_assert!(Filter::read(&empty_one_of).is_err());

                // Compare with both value & parameter, or with neither, is rejected.
                let cmp = Comparison::ALL[cmp_idx].name();
                let both_operands = json!({
                    "function": cmp,
                    "key": raw_key,
                    "value": 1,
                    "parameter": "p",
                });
                prop_assert!(Filter::read(&both_operands).is_err());
                let no_operand = json!({"function": cmp, "key": raw_key});
                prop_assert!(Filter::read(&no_operand).is_err());

                // Designer filter with `over` other than "all" is rejected.
                let bad_over = if raw_key == "all" {
                    "not_all".to_string()
                } else {
                    raw_key
                };
                let designer_bad_over = json!({"function": "custom_fn", "over": bad_over});
                prop_assert!(Filter::read(&designer_bad_over).is_err());
            }

            #[test]
            fn guard_read_round_trips_and_validates_strictly(
                guard in arb_guard(),
                raw_key in arb_short_string(),
                extra_val in arb_non_null_json_value(),
                null_keys in proptest::collection::vec(arb_short_string(), 0..=4),
            ) {
                let wire = guard_to_json(&guard);
                prop_assert_eq!(Guard::read(&wire), Ok(guard.clone()));

                let mut with_nulls = wire.clone();
                if let Value::Object(map) = &mut with_nulls {
                    for k in null_keys {
                        map.entry(k).or_insert(Value::Null);
                    }
                }
                prop_assert_eq!(Guard::read(&with_nulls), Ok(guard.clone()));

                let allowed = guard_allowed_keys(&guard);
                let bad_key = if allowed.contains(&raw_key.as_str()) {
                    format!("{raw_key}_extra")
                } else {
                    raw_key
                };
                let mut with_unknown = wire;
                with_unknown
                    .as_object_mut()
                    .expect("guard is an object")
                    .insert(bad_key, extra_val);
                prop_assert!(Guard::read(&with_unknown).is_err());
            }

            #[test]
            fn guard_read_rejects_same_arc_and_invalid_shapes(
                arc in arb_non_empty_string(),
                k1 in arb_non_empty_string(),
                k2 in arb_non_empty_string(),
                extra_key in arb_short_string(),
                wrong_arity in prop_oneof![Just(0usize), Just(1usize), 3usize..=6],
            ) {
                // Identical arc names in same_key are always rejected.
                let same_arc = json!({
                    "function": "same_key",
                    "arcs": [
                        {"arc": arc, "key": k1},
                        {"arc": arc, "key": k2},
                    ],
                });
                prop_assert!(Guard::read(&same_arc).is_err());

                // Wrong number of arcs is rejected.
                let arcs: Vec<Value> = (0..wrong_arity)
                    .map(|i| json!({"arc": format!("{arc}_{i}"), "key": k1}))
                    .collect();
                let bad_arity = json!({"function": "same_key", "arcs": arcs});
                prop_assert!(Guard::read(&bad_arity).is_err());

                // Extra key on an arc entry is rejected.
                let bad_side_key = if matches!(extra_key.as_str(), "arc" | "key") {
                    format!("{extra_key}_extra")
                } else {
                    extra_key
                };
                let mut first = json!({"arc": format!("{arc}_a"), "key": k1});
                first
                    .as_object_mut()
                    .expect("object")
                    .insert(bad_side_key, Value::Null);
                let bad_side = json!({
                    "function": "same_key",
                    "arcs": [first, {"arc": format!("{arc}_b"), "key": k2}],
                });
                prop_assert!(Guard::read(&bad_side).is_err());

                // Empty arc/key, empty all_of, and empty function are rejected.
                let empty_arc = json!({
                    "function": "same_key",
                    "arcs": [{"arc": "", "key": k1}, {"arc": arc, "key": k2}],
                });
                prop_assert!(Guard::read(&empty_arc).is_err());
                let empty_key = json!({
                    "function": "same_key",
                    "arcs": [{"arc": format!("{arc}_a"), "key": ""}, {"arc": format!("{arc}_b"), "key": k2}],
                });
                prop_assert!(Guard::read(&empty_key).is_err());
                let empty_all_of = json!({"function": "all_of", "guards": []});
                prop_assert!(Guard::read(&empty_all_of).is_err());
                let empty_fn = json!({"function": ""});
                prop_assert!(Guard::read(&empty_fn).is_err());
            }

            #[test]
            fn timing_read_validates_strictly_and_treats_null_as_absent(
                timing_and_allowed in arb_valid_timing_json(),
                raw_key in arb_short_string(),
                extra_val in arb_non_null_json_value(),
                null_keys in proptest::collection::vec(arb_short_string(), 0..=4),
            ) {
                let (wire, allowed) = timing_and_allowed;
                let parsed = Timing::read(&wire);
                prop_assert!(parsed.is_ok(), "valid timing rejected: {wire} -> {parsed:?}");
                let expected = parsed.unwrap();

                let mut with_nulls = wire.clone();
                if let Value::Object(map) = &mut with_nulls {
                    for k in null_keys {
                        map.entry(k).or_insert(Value::Null);
                    }
                }
                prop_assert_eq!(Timing::read(&with_nulls), Ok(expected));

                let bad_key = if allowed.contains(&raw_key.as_str()) {
                    format!("{raw_key}_extra")
                } else {
                    raw_key
                };
                let mut with_unknown = wire;
                with_unknown
                    .as_object_mut()
                    .expect("timing is an object")
                    .insert(bad_key, extra_val);
                prop_assert!(Timing::read(&with_unknown).is_err());
            }

            #[test]
            fn timing_read_rejects_invalid_numeric_bounds_and_parameters(
                neg in -1e12f64..=-1e-9,
                huge in 1e25f64..=1e100,
                param_name in arb_non_empty_string(),
                extra_key in arb_short_string(),
                extra_val in arb_json_value(),
            ) {
                // Negative and overflowing lengths rejected on all duration timings.
                for func in ["after", "doubling", "every"] {
                    let neg_v = json!({"function": func, "length": neg});
                    prop_assert!(Timing::read(&neg_v).is_err());
                    let huge_v = json!({"function": func, "length": huge});
                    prop_assert!(Timing::read(&huge_v).is_err());
                    let empty_p = json!({"function": func, "length": {"parameter": ""}});
                    prop_assert!(Timing::read(&empty_p).is_err());
                    let bad_param_key = if extra_key == "parameter" {
                        "extra".to_string()
                    } else {
                        extra_key.clone()
                    };
                    let mut param = json!({"parameter": param_name});
                    param
                        .as_object_mut()
                        .expect("object")
                        .insert(bad_param_key, extra_val.clone());
                    let bad_p = json!({"function": func, "length": param});
                    prop_assert!(Timing::read(&bad_p).is_err());
                }

                // Zero length is rejected for `doubling` and `every` (must be > 0).
                for func in ["doubling", "every"] {
                    let zero_v = json!({"function": func, "length": 0.0});
                    prop_assert!(Timing::read(&zero_v).is_err());
                    let neg_zero_v = json!({"function": func, "length": -0.0});
                    prop_assert!(Timing::read(&neg_zero_v).is_err());
                }

                let empty_fn = json!({"function": ""});
                prop_assert!(Timing::read(&empty_fn).is_err());
            }
        }
    }
}
