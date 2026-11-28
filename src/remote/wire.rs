//! The client's reading of the protocol: lines in, typed values out.
//!
//! These are the protocol's shapes as a viewer needs them, and they are
//! lenient where the runner's own types are strict. Every optional field
//! defaults, unknown fields are ignored, a transition's `detail` is a free
//! value, a produced entry may have three elements, four or five, and a
//! token's keys keep only the values a key may have (a string, an integer
//! or a boolean), dropping any other with its key. A line this
//! version cannot read is skipped with a warning and never closes the
//! connection; an unknown notification is skipped quietly, as protocol §2
//! asks.
//!
//! A net with subnet places (protocol §12.7) names a port of one of them by
//! a pair, the subnet place and the port's own name: [`PlaceName`] where an
//! entry names a place by position, `port` beside `place` everywhere else.
//!
//! Not every field read here is shown yet: the whole shape is kept so that
//! the next slices, and a reader of this file, see the protocol as it is.

use std::collections::BTreeMap;
use std::fmt;

use bevy::log::{debug, warn};
use petritype::KeyValue;
use serde::Deserialize;
use serde::de::{self, Deserializer};
use serde_json::Value;

use super::PathStep;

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

/// `{"message", "code"}` of an error response.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub(crate) struct ErrorBody {
    /// Free text for a human.
    #[serde(default)]
    pub(crate) message: String,
    /// One of the protocol's closed set of codes.
    #[serde(default)]
    pub(crate) code: String,
    /// Set by a relay, never by a net, on a refusal whose body carried no
    /// `reason`, which it could name only by its HTTP status
    /// (`http_<status>`): the word of the server or of something in front
    /// of it, not of the net (DESIGN §3.4).
    #[serde(default)]
    pub(crate) by_status: bool,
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
            warn!("skipped a line from the net process that is not JSON ({error}): {line}");
            return None;
        }
    };
    let Value::Object(mut object) = value else {
        warn!("skipped a line from the net process that is not an object: {line}");
        return None;
    };
    if let Some(Value::String(id)) = object.remove("id") {
        let outcome = match object.remove("error") {
            Some(error) => Err(serde_json::from_value(error).unwrap_or_else(|_| ErrorBody {
                message: "the error could not be read".into(),
                code: "internal".into(),
                by_status: false,
            })),
            None => Ok(object.remove("result").unwrap_or(Value::Null)),
        };
        return Some(Line::Response { id, outcome });
    }
    let Some(Value::String(method)) = object.remove("method") else {
        warn!(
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
            warn!("skipped a `{method}` notification that could not be read ({error}): {line}");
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
    let tagged = serde_json::json!({ "method": method, "params": params });
    serde_json::from_value(tagged)
        .map(Some)
        .map_err(|error| error.to_string())
}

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

/// Reads a result into its shape, saying which method's result failed.
pub(crate) fn decode<T: for<'de> Deserialize<'de>>(
    method: &str,
    value: Value,
) -> Result<T, String> {
    serde_json::from_value(value)
        .map_err(|error| format!("the answer to `{method}` could not be read: {error}"))
}

// ----- results ---------------------------------------------------------------

/// The answer to `describe` (protocol §6.1).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Describe {
    /// The protocol version the net process speaks; `None` when it does not
    /// say.
    #[serde(default)]
    pub(crate) protocol_version: Option<u64>,
    /// `"python"`, `"rust"`, ...
    #[serde(default)]
    pub(crate) runtime: String,
    /// The runtime's own version.
    #[serde(default)]
    pub(crate) runtime_version: Option<String>,
    /// The nets it carries.
    #[serde(default)]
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
    #[serde(default)]
    pub(crate) generation: u64,
    /// The version at the time.
    #[serde(default)]
    pub(crate) marking_version: u64,
}

/// The answer to `get_state` (protocol §5).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[allow(dead_code)]
pub(crate) struct State {
    /// The protocol version; `None` when the state does not say.
    #[serde(default)]
    pub(crate) protocol_version: Option<u64>,
    /// The runtime.
    #[serde(default)]
    pub(crate) runtime: String,
    /// The loaded net's name.
    #[serde(default)]
    pub(crate) net: String,
    /// Loads and resets so far.
    #[serde(default)]
    pub(crate) generation: u64,
    /// The version this state reflects.
    #[serde(default)]
    pub(crate) marking_version: u64,
    /// Whether the net process is running on its own.
    #[serde(default)]
    pub(crate) running: bool,
    /// The net's shape.
    #[serde(default)]
    pub(crate) topology: Topology,
    /// Each transition's state, by name.
    #[serde(default)]
    pub(crate) transitions: BTreeMap<String, TransitionState>,
    /// The tokens.
    #[serde(default)]
    pub(crate) marking: Marking,
    /// The runner's firing statistics.
    #[serde(default)]
    pub(crate) progress: Progress,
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
}

/// The net's shape, by names (protocol §5.1). `hints` is not read: the
/// layout is the viewer's.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub(crate) struct Topology {
    /// Every place.
    #[serde(default)]
    pub(crate) places: Vec<Place>,
    /// Every transition.
    #[serde(default)]
    pub(crate) transitions: Vec<Transition>,
    /// Every edge.
    #[serde(default)]
    pub(crate) edges: Vec<Edge>,
    /// The controls the net declares, in declaration order (§5.1); absent
    /// when it declares none. Each is read on its own, so that one this
    /// version cannot read is dropped with a warning and the rest kept.
    #[serde(default, deserialize_with = "controls")]
    pub(crate) controls: Vec<Control>,
    /// The net's groups, in declared order (§5.1); absent when it declares
    /// none.
    #[serde(default)]
    pub(crate) groups: Vec<String>,
    /// Whether the net's definition declares it open (§5.1), so that
    /// anyone outside it may write to any of its places; absent, it does
    /// not. Read leniently ([`declared_open`]).
    #[serde(default, deserialize_with = "declared_open")]
    pub(crate) open: bool,
}

impl Topology {
    /// Whether the net is closed (§5.1, §12.7): every net is, unless it
    /// declares itself open, so that from outside it a token is put, taken
    /// or replaced only at its ports, and a net that marks none takes no
    /// token from outside at all.
    pub(crate) fn is_closed(&self) -> bool {
        !self.open
    }

    /// Whether the net marks one of its own places a port. A port listed
    /// in a subnet place's `ports` is the subnet's, marked in the subnet's
    /// own topology.
    pub(crate) fn marks_port(&self) -> bool {
        self.places.iter().any(|place| place.port)
    }
}

/// Reads a topology's `open` leniently: `true` declares the net open, and
/// `false`, `null` and absence do not. Anything else (a string, a number,
/// an object) declares nothing, with a warning: the net reads as one that
/// does not declare itself open, and the rest of the topology as ever.
fn declared_open<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(match Option::<Value>::deserialize(deserializer)? {
        None => false,
        Some(Value::Bool(open)) => open,
        Some(other) => {
            warn!("ignored a topology's `open`, which is neither true nor false: {other}");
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
    /// What is shown; the name when absent.
    #[serde(default)]
    pub(crate) label: Option<String>,
    /// The widget: `"button"`, `"toggle"`, `"slider"`, `"select"` or
    /// `"text"`.
    pub(crate) kind: String,
    /// The place or transition it acts on, by name.
    #[serde(default)]
    pub(crate) node: Option<String>,
    /// What kind of thing a press does: `"inject"`, `"fire"` or `"enable"`.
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
                    warn!("skipped a control that could not be read ({error}): {value}");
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
    #[serde(default)]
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
            warn!("ignored a place style that could not be read ({error}): {value}");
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
    #[serde(default)]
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
    pub(crate) key_names: Vec<String>,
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
}

/// An edge in [`Topology`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct Edge {
    /// The place end: the place, or for a port its subnet place.
    pub(crate) place: String,
    /// The port of the subnet place `place` the edge ends at (§12.7).
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// The transition end.
    pub(crate) transition: String,
    /// `"in"` or `"out"`.
    pub(crate) direction: String,
    /// How an input edge reads its place, as written: a name this version
    /// does not know reads, and the mirror draws it as a plain edge.
    #[serde(default)]
    pub(crate) kind: Option<String>,
    /// The output slot.
    #[serde(default)]
    pub(crate) slot: Option<usize>,
    /// The filter of a keyed edge (`take_where`, `mutate_where`,
    /// `read_where`), as declared (§13.5).
    #[serde(default)]
    pub(crate) filter: Option<Filter>,
    /// The ports of its tokens' nets an input edge on a place of nets says
    /// its body reaches, as declared (§5.1, since 2026-11-23); absent, and
    /// so empty, for an edge that names none. Read leniently ([`reaches`]).
    #[serde(default, deserialize_with = "reaches")]
    pub(crate) reaches: Vec<String>,
}

/// Reads an edge's `reaches` leniently: a list of names, an entry that is
/// not a string dropped with a warning. Anything but a list (a lone name,
/// an object, a number) is no names, with a warning, and `null` is no names
/// too: the edge and the rest of the topology read as ever.
fn reaches<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    Ok(match Option::<Value>::deserialize(deserializer)? {
        None => Vec::new(),
        Some(Value::Array(names)) => names
            .into_iter()
            .filter_map(|name| match name {
                Value::String(name) => Some(name),
                other => {
                    warn!("ignored a port an edge reaches that is not a name: {other}");
                    None
                }
            })
            .collect(),
        Some(other) => {
            warn!("ignored the ports an edge reaches, which are not a list of names: {other}");
            Vec::new()
        }
    })
}

/// A filter as the protocol writes it (§13.2): clauses by key, and the
/// places by name, a port by its pair. A clause with none of `values`,
/// `param` and `input` is kept and read as accepting nothing; a clause that
/// does not read (an `input` that is not `{place, port?, key}`, say) is
/// dropped with a warning, a value that is not a key value is dropped, and
/// so is a place entry that is neither a name nor a pair.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub(crate) struct Filter {
    /// Every one must pass.
    #[serde(default, deserialize_with = "clauses")]
    pub(crate) clauses: Vec<Clause>,
    /// The places to look in.
    #[serde(default, deserialize_with = "place_names")]
    pub(crate) places: Option<Vec<PlaceName>>,
    /// The start of the name of every place to look in.
    #[serde(default)]
    pub(crate) prefix: Option<String>,
}

/// One clause of a [`Filter`]: `{key, values}`, `{key, param}` or, in a
/// keyed edge's filter only, `{key, input}` (§13.5).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub(crate) struct Clause {
    /// The key's name.
    #[serde(default)]
    pub(crate) key: String,
    /// The accepted values.
    #[serde(default, deserialize_with = "key_values")]
    pub(crate) values: Option<Vec<KeyValue>>,
    /// The net parameter whose value is accepted.
    #[serde(default)]
    pub(crate) param: Option<String>,
    /// The other input of the same firing whose key's value is accepted.
    #[serde(default)]
    pub(crate) input: Option<InputKey>,
}

/// The source of a clause that chooses by another input of the same firing
/// (§13.5): `{place, port?, key}`, the input place named as an edge names
/// it, a port by its subnet place and `port`, and the key of that place
/// whose value is accepted.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct InputKey {
    /// The input place, or for a port its subnet place.
    pub(crate) place: String,
    /// The port of the subnet place `place`, for a source on a port.
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// The key of the input place.
    pub(crate) key: String,
}

impl InputKey {
    /// The input place by its name, or a port by its pair.
    pub(crate) fn place_name(&self) -> PlaceName {
        PlaceName::of(&self.place, self.port.as_deref())
    }
}

/// Reads a filter's `clauses` leniently: a clause that does not read is
/// dropped with a warning, and the rest of the filter, and of the state
/// around it, still reads.
fn clauses<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Clause>, D::Error> {
    Ok(Option::<Vec<Value>>::deserialize(deserializer)?
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| match Clause::deserialize(&value) {
            Ok(clause) => Some(clause),
            Err(error) => {
                warn!("ignored a clause of a filter that could not be read ({error}): {value}");
                None
            }
        })
        .collect())
}

/// A JSON value as a key value: a string, an integer that fits an `i64`, or
/// a boolean (protocol §13.1); `None` for anything else.
pub(crate) fn key_value(value: &Value) -> Option<KeyValue> {
    match value {
        Value::String(text) => Some(KeyValue::Str(text.clone())),
        Value::Number(number) => number.as_i64().map(KeyValue::Int),
        Value::Bool(flag) => Some(KeyValue::Bool(*flag)),
        _ => None,
    }
}

/// A key value as the JSON value it is on the wire.
pub(crate) fn key_value_json(value: &KeyValue) -> Value {
    match value {
        KeyValue::Str(text) => Value::String(text.clone()),
        KeyValue::Int(number) => Value::from(*number),
        KeyValue::Bool(flag) => Value::Bool(*flag),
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

    /// Reads a place as an entry names it: a string, or the object
    /// `{"place", "port"}` (other keys ignored, §2).
    fn read(value: &Value) -> Result<Self, String> {
        match value {
            Value::String(place) => Ok(Self::own(place.clone())),
            Value::Object(object) => match (object.get("place"), object.get("port")) {
                (Some(Value::String(place)), Some(Value::String(port))) => {
                    Ok(Self::port(place.clone(), port.clone()))
                }
                _ => Err(format!(
                    "a place named by an object needs a string `place` and a string `port`: {value}"
                )),
            },
            other => Err(format!(
                "an entry's place is neither a name nor a port: {other}"
            )),
        }
    }

    /// As the wire writes it in a positional entry or a filter: the name,
    /// or the pair as an object.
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

/// Reads a filter's `places` leniently: each a name or a pair, any other
/// entry dropped with a warning.
fn place_names<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<PlaceName>>, D::Error> {
    Ok(
        Option::<Vec<Value>>::deserialize(deserializer)?.map(|values| {
            values
                .iter()
                .filter_map(|value| match PlaceName::read(value) {
                    Ok(name) => Some(name),
                    Err(error) => {
                        warn!("ignored a place a filter names ({error})");
                        None
                    }
                })
                .collect()
        }),
    )
}

/// A `path` value as a list of steps (protocol §12.1), or `None`, with a
/// warning, for one that does not read: a viewer shows a path and names
/// every inner net by its nested id, so a path it cannot read is one it
/// does not know rather than a state it cannot read.
fn path_from(value: Value) -> Option<Vec<PathStep>> {
    match serde_json::from_value::<Vec<PathStep>>(value.clone()) {
        Ok(path) => Some(path),
        Err(error) => {
            warn!("ignored a path that could not be read ({error}): {value}");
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
    #[serde(default = "yes")]
    pub(crate) enabled: bool,
    /// Whether it could fire now.
    #[serde(default)]
    pub(crate) fireable: bool,
    /// Whether its body is running.
    #[serde(default)]
    pub(crate) in_flight: bool,
    /// The default selector's score, when the runtime has one.
    #[serde(default)]
    pub(crate) priority: Option<f64>,
}

/// A switch the protocol leaves out is on.
fn yes() -> bool {
    true
}

/// The tokens of every place (protocol §5.3).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub(crate) struct Marking {
    /// By place name.
    #[serde(default)]
    pub(crate) places: BTreeMap<String, PlaceMarking>,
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
    #[serde(default)]
    pub(crate) label: String,
    /// A CSS hex colour.
    #[serde(default)]
    pub(crate) color: Option<String>,
    /// Only when it differs from the place's.
    #[serde(default)]
    pub(crate) type_name: Option<String>,
    /// The nets it holds, only when it holds some (protocol §12.2).
    #[serde(default)]
    pub(crate) nets: Option<Vec<NetRef>>,
    /// Its keys, only when its place declares some (protocol §13.1).
    #[serde(default, deserialize_with = "keys")]
    pub(crate) keys: Option<BTreeMap<String, KeyValue>>,
}

/// One net a token holds, as a token entry lists it (protocol §12.2).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub(crate) struct NetRef {
    /// Its name within the token: `""` for a token that is a net.
    #[serde(default)]
    pub(crate) name: String,
    /// Its nested id: opaque, compared as a string, stable while the token
    /// moves (§12.1).
    #[serde(default)]
    pub(crate) nested_id: String,
    /// Its path as the marking stood when it was listed, a list of steps
    /// (§12.1); empty when absent or unreadable.
    #[serde(default, deserialize_with = "path")]
    pub(crate) path: Vec<PathStep>,
    /// The template that built it, when the runtime knows one.
    #[serde(default)]
    pub(crate) template: Option<String>,
    /// How many tokens it holds over all its places: a hint, read with the
    /// outer state.
    #[serde(default)]
    pub(crate) count: usize,
}

/// The runner's firing statistics (protocol §5.4).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[allow(dead_code)]
pub(crate) struct Progress {
    /// Completed firings since load or reset.
    #[serde(default)]
    pub(crate) step_count: u64,
    /// The last transition to complete a firing.
    #[serde(default)]
    pub(crate) last_fired: Option<String>,
    /// Completed firings per transition.
    #[serde(default)]
    pub(crate) fired_counts: BTreeMap<String, u64>,
    /// When the last firing completed.
    #[serde(default)]
    pub(crate) last_progress_at: Option<String>,
}

/// The answer to `get_place_tokens`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[allow(dead_code)]
pub(crate) struct PlaceTokens {
    /// The place asked for, or for a port its subnet place.
    #[serde(default)]
    pub(crate) place: String,
    /// The port asked for, of the subnet place `place` (§12.7).
    #[serde(default)]
    pub(crate) port: Option<String>,
    /// The version the page reflects.
    #[serde(default)]
    pub(crate) marking_version: u64,
    /// The true count.
    #[serde(default)]
    pub(crate) count: usize,
    /// Where the page starts.
    #[serde(default)]
    pub(crate) offset: usize,
    /// The page size used.
    #[serde(default)]
    pub(crate) limit: usize,
    /// The page.
    #[serde(default)]
    pub(crate) tokens: Vec<Token>,
    /// How many tokens of the place a connection's filter lets through,
    /// while one is set (§13.4).
    #[serde(default)]
    pub(crate) matching: Option<usize>,
    /// Whether tokens follow it.
    #[serde(default)]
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
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) place: String,
    /// Its type, as the runtime spells it.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) type_name: Option<String>,
    /// `"json"` or `"text"`.
    #[serde(default)]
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
}

/// The answer to `step` (protocol §6.3).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct StepResult {
    /// Whether a transition was chosen and its firing landed.
    #[serde(default)]
    pub(crate) fired: bool,
    /// The transition chosen, when one was.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) transition: Option<String>,
    /// Whether its body failed.
    #[serde(default)]
    pub(crate) failed: bool,
    /// The version after it.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) marking_version: u64,
    /// Whether the net process is running.
    #[serde(default)]
    pub(crate) running: bool,
    /// The inner net's path, when the firing was inside one (§12.3).
    #[serde(default, deserialize_with = "some_path")]
    #[allow(dead_code)]
    pub(crate) path: Option<Vec<PathStep>>,
    /// The inner net's nested id, when the firing was inside one.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) nested_id: Option<String>,
}

/// The answer to `press` (protocol §6.6).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct PressResult {
    /// `"pressed"` when the control applied something, `"nothing"` when it
    /// chose not to.
    #[serde(default)]
    pub(crate) status: String,
    /// Why nothing was done.
    #[serde(default)]
    pub(crate) reason: Option<String>,
    /// The version after whatever it did.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) marking_version: u64,
}

/// The answer to `query` (protocol §13.3).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct QueryResult {
    /// The version it reflects.
    #[serde(default)]
    pub(crate) marking_version: u64,
    /// How many tokens matched.
    #[serde(default)]
    pub(crate) count: usize,
    /// The first `token_limit` of them.
    #[serde(default)]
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
    /// The version it reflects.
    #[serde(default)]
    #[allow(dead_code)]
    pub(crate) marking_version: u64,
    /// The key asked about.
    #[serde(default)]
    pub(crate) key: String,
    /// Its values, in order of first appearance.
    #[serde(default, deserialize_with = "key_values")]
    pub(crate) values: Option<Vec<KeyValue>>,
}

// ----- notifications ---------------------------------------------------------

/// `[place, id]` of a consumed or removed token, the place a name or, for
/// a port, the object `{"place", "port"}` (protocol §12.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Consumed {
    /// The place it was in.
    pub(crate) place: PlaceName,
    /// Its id.
    pub(crate) id: String,
}

impl<'de> Deserialize<'de> for Consumed {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let items = Vec::<Value>::deserialize(deserializer)?;
        let (place, rest) = entry(&items, 2).map_err(de::Error::custom)?;
        let [id] = rest[..] else {
            return Err(de::Error::custom(
                "a consumed entry needs a place and an id",
            ));
        };
        Ok(Consumed {
            place,
            id: id.to_string(),
        })
    }
}

/// `[place, id, label, color?, keys?]` of a produced token: the colour
/// `null` when the keys follow it without one (protocol §7.1), the place a
/// name or, for a port, the object `{"place", "port"}` (§12.7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Produced {
    /// The place it went to.
    pub(crate) place: PlaceName,
    /// Its id.
    pub(crate) id: String,
    /// Its label.
    pub(crate) label: String,
    /// Its colour, the fourth element when present and not `null`.
    pub(crate) color: Option<String>,
    /// Its keys, the fifth element when its place declares keys.
    pub(crate) keys: Option<BTreeMap<String, KeyValue>>,
}

impl<'de> Deserialize<'de> for Produced {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let items = Vec::<Value>::deserialize(deserializer)?;
        let (place, rest) = entry(&items, 3).map_err(de::Error::custom)?;
        let [id, label] = rest[..] else {
            return Err(de::Error::custom(
                "a produced entry needs a place, an id and a label",
            ));
        };
        Ok(Produced {
            place,
            id: id.to_string(),
            label: label.to_string(),
            color: items.get(3).and_then(Value::as_str).map(str::to_string),
            keys: keys_from(items.get(4).cloned()),
        })
    }
}

/// The first `n` elements of a positional entry: its place, a name or a
/// port's pair, and then strings; anything after them is ignored.
fn entry(items: &[Value], n: usize) -> Result<(PlaceName, Vec<&str>), String> {
    if items.len() < n {
        return Err(format!(
            "an entry needs at least {n} elements, this one has {}",
            items.len()
        ));
    }
    let place = PlaceName::read(&items[0])?;
    let rest = items[1..n]
        .iter()
        .map(|item| {
            item.as_str()
                .ok_or_else(|| format!("an entry's element is not a string: {item}"))
        })
        .collect::<Result<_, _>>()?;
    Ok((place, rest))
}

/// A notification (protocol §7), each carrying the version after it and
/// whether the net process is running.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
#[allow(dead_code)]
pub(crate) enum Notification {
    /// A firing reported in one piece.
    Fired {
        /// The transition that fired.
        transition: String,
        /// The tokens it took.
        #[serde(default)]
        consumed: Vec<Consumed>,
        /// The tokens it made.
        #[serde(default)]
        produced: Vec<Produced>,
        /// How long the body ran.
        #[serde(default)]
        duration_ms: Option<f64>,
        /// The new version of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_versions: BTreeMap<String, u64>,
        /// The new version of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_version: Option<u64>,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// The first piece of a firing in two: inputs taken, body started.
    Launched {
        /// The transition launched.
        transition: String,
        /// The tokens it took.
        #[serde(default)]
        consumed: Vec<Consumed>,
        /// The new version of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_versions: BTreeMap<String, u64>,
        /// The new version of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_version: Option<u64>,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// The second piece: body returned, outputs placed.
    Distributed {
        /// The transition that landed.
        transition: String,
        /// The tokens it made.
        #[serde(default)]
        produced: Vec<Produced>,
        /// How long the body was airborne.
        #[serde(default)]
        duration_ms: Option<f64>,
        /// The new version of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_versions: BTreeMap<String, u64>,
        /// The new version of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_version: Option<u64>,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// A body failed.
    Failed {
        /// The transition whose body failed.
        transition: String,
        /// The error's text.
        #[serde(default)]
        error: String,
        /// Whether the consumed tokens went back.
        #[serde(default)]
        restored: bool,
        /// The tokens the firing took.
        #[serde(default)]
        consumed: Vec<Consumed>,
        /// The new version of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_versions: BTreeMap<String, u64>,
        /// The new version of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_version: Option<u64>,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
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
        /// Its label.
        #[serde(default)]
        label: String,
        /// Its colour.
        #[serde(default)]
        color: Option<String>,
        /// Its keys, when its place declares some.
        #[serde(default, deserialize_with = "keys")]
        keys: Option<BTreeMap<String, KeyValue>>,
        /// The new version of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_versions: BTreeMap<String, u64>,
        /// The new version of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_version: Option<u64>,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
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
        /// The new version of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_versions: BTreeMap<String, u64>,
        /// The new version of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_version: Option<u64>,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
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
        /// Its new label.
        #[serde(default)]
        label: Option<String>,
        /// Its colour after the change, should a runtime send one: the
        /// protocol's `mutated` has none, and a reader is lenient (§10).
        #[serde(default)]
        color: Option<String>,
        /// Its keys after the change, when its place declares some.
        #[serde(default, deserialize_with = "keys")]
        keys: Option<BTreeMap<String, KeyValue>>,
        /// The new version of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_versions: BTreeMap<String, u64>,
        /// The new version of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_version: Option<u64>,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// Stands in for an `added`, `removed` or `mutated` about a token the
    /// connection's filter hides (§13.4): it moves the version, and says
    /// only where and what.
    Hidden {
        /// `"added"`, `"removed"` or `"mutated"`.
        #[serde(default)]
        kind: String,
        /// The place it happened in.
        place: String,
        /// The port of the subnet place `place` it happened in (§12.7).
        #[serde(default)]
        port: Option<String>,
        /// The new version of each subnet whose port places it changed,
        /// by subnet place (protocol §12.7); empty when it changed none.
        #[serde(default)]
        subnet_marking_versions: BTreeMap<String, u64>,
        /// The new version of the net around this one, a subnet, when it
        /// changed one of this net's port places (§12.7).
        #[serde(default)]
        outer_marking_version: Option<u64>,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// A switch changed.
    Toggled {
        /// The transition.
        transition: String,
        /// Its switch now.
        enabled: bool,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// `set_param` took effect.
    ParamChanged {
        /// The parameter's name.
        #[serde(default)]
        param: String,
        /// The version after it.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// The marking was replaced wholesale: refetch.
    Reloaded {
        /// The generation now.
        #[serde(default)]
        generation: u64,
        /// `"load"`, `"reset"` or `"resync"`.
        #[serde(default)]
        reason: String,
        /// The version now.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// The fireable set, when it changed.
    Fireable {
        /// Names.
        #[serde(default)]
        transitions: Vec<String>,
        /// The version now.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// A `"24/7"` net found nothing fireable.
    Idle {
        /// When the spell began.
        #[serde(default)]
        idle_since: Option<String>,
        /// The version now.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// The net stopped running on its own.
    ExecutionStopped {
        /// Why.
        #[serde(default)]
        reason: String,
        /// `"panic"` or `"error"`, for a failure.
        #[serde(default)]
        error_type: Option<String>,
        /// The failure's text.
        #[serde(default)]
        message: Option<String>,
        /// The version now.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// Periodic while loaded.
    Heartbeat {
        /// When the running body started.
        #[serde(default)]
        step_started_at: Option<String>,
        /// The transition whose body is running.
        #[serde(default)]
        executing_transition: Option<String>,
        /// The version now.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// Progress of a `load`.
    LoadProgress {
        /// The stage.
        #[serde(default)]
        step: Option<String>,
        /// Free text.
        #[serde(default)]
        message: Option<String>,
        /// The version now.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// An event inside an inner net (protocol §12.4): the notification
    /// that net would send on its own, wrapped once whatever the depth. Not
    /// a state notification of the outer net: `marking_version` is the
    /// outer net's, unchanged, and the inner net's is in `event`.
    Nested {
        /// The inner net's path as the marking stood when the event
        /// happened, a list of steps (§12.1); empty when unreadable.
        #[serde(default, deserialize_with = "path")]
        path: Vec<PathStep>,
        /// The inner net's nested id.
        nested_id: String,
        /// The inner notification, read as a line's is.
        #[serde(deserialize_with = "inner_event")]
        event: Box<Notification>,
        /// The outer net's version, which this does not move.
        #[serde(default)]
        marking_version: u64,
        /// Whether the net process is running.
        #[serde(default)]
        running: bool,
    },
    /// A relay lost part of what the net process said (protocol §9): refetch.
    /// Never sent by a net process; the HTTP transport writes it. It carries
    /// no version and says nothing of `running`.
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
    /// process; the HTTP transport passes it on. It carries no version and
    /// says nothing of `running`.
    Projection {
        /// The filters held, by address.
        #[serde(default)]
        filters: Vec<HeldFilter>,
    },
}

/// One filter a relay holds for a client (`projection`): on the inner net
/// `nested_id`, or on the loaded net without one.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct HeldFilter {
    /// The inner net the filter is on; none for the loaded net.
    #[serde(default)]
    pub(crate) nested_id: Option<String>,
    /// The filter as the relay writes it.
    pub(crate) filter: Value,
}

/// The reason a `stream_gap` that gives none reads as.
fn unknown() -> String {
    "unknown".to_string()
}

impl Notification {
    /// Every method this version reads; any other is skipped.
    pub(crate) const METHODS: [&'static str; 19] = [
        "fired",
        "launched",
        "distributed",
        "failed",
        "added",
        "removed",
        "mutated",
        "hidden",
        "toggled",
        "param_changed",
        "reloaded",
        "fireable",
        "idle",
        "execution_stopped",
        "heartbeat",
        "load_progress",
        "nested",
        "stream_gap",
        "projection",
    ];

    /// The version a state notification moves the marking to, or `None`
    /// for one that does not move it (protocol §7.2).
    pub(crate) fn state_version(&self) -> Option<u64> {
        match self {
            Notification::Fired {
                marking_version, ..
            }
            | Notification::Launched {
                marking_version, ..
            }
            | Notification::Distributed {
                marking_version, ..
            }
            | Notification::Failed {
                marking_version, ..
            }
            | Notification::Added {
                marking_version, ..
            }
            | Notification::Removed {
                marking_version, ..
            }
            | Notification::Mutated {
                marking_version, ..
            }
            | Notification::Hidden {
                marking_version, ..
            }
            | Notification::Toggled {
                marking_version, ..
            }
            | Notification::ParamChanged {
                marking_version, ..
            } => Some(*marking_version),
            _ => None,
        }
    }

    /// The new version of each subnet whose port places this changed, by
    /// subnet place (protocol §12.7): what the views of those subnets move
    /// to. `None` for a notification that changed none.
    pub(crate) fn subnet_versions(&self) -> Option<&BTreeMap<String, u64>> {
        match self {
            Notification::Fired {
                subnet_marking_versions,
                ..
            }
            | Notification::Launched {
                subnet_marking_versions,
                ..
            }
            | Notification::Distributed {
                subnet_marking_versions,
                ..
            }
            | Notification::Failed {
                subnet_marking_versions,
                ..
            }
            | Notification::Added {
                subnet_marking_versions,
                ..
            }
            | Notification::Removed {
                subnet_marking_versions,
                ..
            }
            | Notification::Mutated {
                subnet_marking_versions,
                ..
            }
            | Notification::Hidden {
                subnet_marking_versions,
                ..
            } => Some(subnet_marking_versions).filter(|versions| !versions.is_empty()),
            _ => None,
        }
    }

    /// The new version of the net around this one, a subnet, when this
    /// changed one of this net's port places (protocol §12.7): what the
    /// mirror of that net moves to.
    pub(crate) fn outer_version(&self) -> Option<u64> {
        match self {
            Notification::Fired {
                outer_marking_version,
                ..
            }
            | Notification::Launched {
                outer_marking_version,
                ..
            }
            | Notification::Distributed {
                outer_marking_version,
                ..
            }
            | Notification::Failed {
                outer_marking_version,
                ..
            }
            | Notification::Added {
                outer_marking_version,
                ..
            }
            | Notification::Removed {
                outer_marking_version,
                ..
            }
            | Notification::Mutated {
                outer_marking_version,
                ..
            }
            | Notification::Hidden {
                outer_marking_version,
                ..
            } => *outer_marking_version,
            _ => None,
        }
    }

    /// Whether this is a transition firing: what flashes the box of the
    /// subnet place whose subnet it fired in, at whatever depth.
    pub(crate) fn fires(&self) -> bool {
        matches!(
            self,
            Notification::Fired { .. }
                | Notification::Launched { .. }
                | Notification::Failed { .. }
        )
    }

    /// Whether the net process said it is running, or `None` for a
    /// relay's `stream_gap` or `projection`, which do not say.
    pub(crate) fn running(&self) -> Option<bool> {
        match self {
            Notification::Fired { running, .. }
            | Notification::Launched { running, .. }
            | Notification::Distributed { running, .. }
            | Notification::Failed { running, .. }
            | Notification::Added { running, .. }
            | Notification::Removed { running, .. }
            | Notification::Mutated { running, .. }
            | Notification::Hidden { running, .. }
            | Notification::Toggled { running, .. }
            | Notification::ParamChanged { running, .. }
            | Notification::Reloaded { running, .. }
            | Notification::Fireable { running, .. }
            | Notification::Idle { running, .. }
            | Notification::ExecutionStopped { running, .. }
            | Notification::Heartbeat { running, .. }
            | Notification::LoadProgress { running, .. }
            | Notification::Nested { running, .. } => Some(*running),
            Notification::StreamGap { .. } | Notification::Projection { .. } => None,
        }
    }

    /// The loaded net's marking version it was said at, which a
    /// notification that moves no version gives as the version now, or
    /// `None` for a relay's `stream_gap` or `projection`, which give none.
    pub(crate) fn said_version(&self) -> Option<u64> {
        match self {
            Notification::Fired {
                marking_version, ..
            }
            | Notification::Launched {
                marking_version, ..
            }
            | Notification::Distributed {
                marking_version, ..
            }
            | Notification::Failed {
                marking_version, ..
            }
            | Notification::Added {
                marking_version, ..
            }
            | Notification::Removed {
                marking_version, ..
            }
            | Notification::Mutated {
                marking_version, ..
            }
            | Notification::Hidden {
                marking_version, ..
            }
            | Notification::Toggled {
                marking_version, ..
            }
            | Notification::ParamChanged {
                marking_version, ..
            }
            | Notification::Reloaded {
                marking_version, ..
            }
            | Notification::Fireable {
                marking_version, ..
            }
            | Notification::Idle {
                marking_version, ..
            }
            | Notification::ExecutionStopped {
                marking_version, ..
            }
            | Notification::Heartbeat {
                marking_version, ..
            }
            | Notification::LoadProgress {
                marking_version, ..
            }
            | Notification::Nested {
                marking_version, ..
            } => Some(*marking_version),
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

    fn result(line: &str) -> Value {
        match parse_line(line) {
            Some(Line::Response {
                outcome: Ok(value), ..
            }) => value,
            other => panic!("not a result: {other:?}"),
        }
    }

    #[test]
    fn a_python_fired_with_four_element_produced_entries_is_read() {
        let n = notification(
            r##"{"method":"fired","params":{"transition":"Sort",
                "consumed":[["Receiving","1"]],
                "produced":[["Sorting","9","Parcel(id=1)","#d94f4f"],["Sorting","10","Parcel(id=2)"]],
                "duration_ms":3.5,"marking_version":7,"running":false}}"##,
        );
        let Notification::Fired {
            transition,
            consumed,
            produced,
            duration_ms,
            marking_version,
            ..
        } = n
        else {
            panic!("not fired");
        };
        assert_eq!(transition, "Sort");
        assert_eq!(
            consumed,
            [Consumed {
                place: PlaceName::own("Receiving"),
                id: "1".into()
            }]
        );
        assert_eq!(produced[0].color.as_deref(), Some("#d94f4f"));
        assert_eq!(produced[0].label, "Parcel(id=1)");
        assert_eq!(produced[1].color, None);
        assert_eq!((duration_ms, marking_version), (Some(3.5), 7));
    }

    #[test]
    fn a_short_produced_entry_is_refused() {
        let line = r#"{"method":"fired","params":{"transition":"Sort","produced":[["Sorting","9"]],"marking_version":1}}"#;
        assert_eq!(parse_line(line), None);
    }

    #[test]
    fn a_python_state_with_a_free_detail_hints_and_colours_is_read() {
        let value = result(
            r##"{"id":"3","result":{"protocol_version":2,"runtime":"python","net":"n",
                "generation":1,"marking_version":0,"running":false,"extra":{"a":1},
                "topology":{"places":[{"name":"A","type_name":"Parcel","serializable":true,"shiny":true}],
                  "transitions":[{"name":"T","detail":{"function_name":"t","signature":"(p: Parcel) -> Parcel","docstring":null}}],
                  "edges":[{"place":"A","transition":"T","direction":"in","kind":"take"}],
                  "hints":{"positions":{"A":{"x":0,"y":0}}}},
                "transitions":{"T":{"enabled":true,"fireable":true,"in_flight":false}},
                "marking":{"places":{"A":{"count":1,"tokens":[{"id":"1","label":"P","color":"#00ff00"}]}}},
                "progress":{"step_count":0,"last_fired":null,"fired_counts":{},"last_progress_at":null}}}"##,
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
        assert_eq!(token.color.as_deref(), Some("#00ff00"));
        assert_eq!(state.transitions["T"].priority, None);
    }

    #[test]
    fn a_rust_detail_is_read_as_a_free_value() {
        let value = json!({"name": "Sort", "detail": {"params": ["u32"], "detachable": true}});
        let transition: Transition = serde_json::from_value(value).expect("it reads");
        let detail = transition.detail.expect("a detail");
        assert_eq!(detail["detachable"], json!(true));
        assert_eq!(detail["params"], json!(["u32"]));
    }

    #[test]
    fn an_unknown_notification_is_skipped() {
        assert_eq!(
            parse_line(r#"{"method":"teleported","params":{"marking_version":3}}"#),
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
        assert_eq!((gap.state_version(), gap.running()), (None, None));
        let gap = notification(r#"{"method":"stream_gap","params":{}}"#);
        assert_eq!(
            gap,
            Notification::StreamGap {
                reason: "unknown".into()
            }
        );
    }

    #[test]
    fn a_relays_projection_lists_every_filter_held_on_the_net_or_none() {
        let held = notification(
            r#"{"method":"projection","params":{"net_id":"n-1","filters":[
                {"filter":{"clauses":[{"key":"class","values":["Mammal"]}]}},
                {"nested_id":"4","filter":{"clauses":[{"key":"class","values":["Bird"]}]}}]}}"#,
        );
        assert_eq!(
            held,
            Notification::Projection {
                filters: vec![
                    HeldFilter {
                        nested_id: None,
                        filter: json!({"clauses": [{"key": "class", "values": ["Mammal"]}]}),
                    },
                    HeldFilter {
                        nested_id: Some("4".into()),
                        filter: json!({"clauses": [{"key": "class", "values": ["Bird"]}]}),
                    },
                ],
            }
        );
        assert_eq!((held.state_version(), held.running()), (None, None));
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
                "event":{"method":"launched","params":{"transition":"Sit","consumed":[["Door","1"]],
                         "marking_version":4,"running":false}},
                "marking_version":42,"running":true}}"#,
        );
        let Notification::Nested {
            path,
            nested_id,
            event,
            marking_version,
            running,
        } = &n
        else {
            panic!("not nested: {n:?}");
        };
        assert_eq!(
            (&path[..], nested_id.as_str()),
            (&[PathStep::token("Depot", "17", "cabin")][..], "3")
        );
        assert_eq!((*marking_version, *running), (42, true));
        assert_eq!(
            event.state_version(),
            Some(4),
            "the inner version is inside"
        );
        assert!(
            matches!(**event, Notification::Launched { ref transition, .. } if transition == "Sit")
        );
        assert_eq!(
            n.state_version(),
            None,
            "not a state notification of the outer net"
        );
        assert_eq!(n.running(), Some(true));

        // One around a method this viewer does not know is skipped, quietly.
        assert_eq!(
            parse_line(
                r#"{"method":"nested","params":{"path":[{"place":"p"}],"nested_id":"3",
                    "event":{"method":"teleported","params":{}},"marking_version":1}}"#
            ),
            None
        );
        // One around a known method that does not read is skipped too.
        assert_eq!(
            parse_line(
                r#"{"method":"nested","params":{"path":[{"place":"p"}],"nested_id":"3",
                    "event":{"method":"added","params":{"place":7}},"marking_version":1}}"#
            ),
            None
        );
    }

    #[test]
    fn nets_nested_places_and_an_inner_state_are_read() {
        let value = json!({
            "net": "cabin", "generation": 1, "marking_version": 2,
            "path": [{"place": "Depot", "token": "1", "net": "cabin"}], "nested_id": "3",
            "template": "Cabin",
            "topology": {"places": [
                {"name": "Depot", "nested": true, "stepping": "passive"},
                {"name": "Door"},
            ]},
            "marking": {"places": {"Depot": {"count": 1, "tokens": [
                {"id": "1", "label": "Bus", "nets": [
                    {"name": "cabin", "nested_id": "3",
                     "path": [{"place": "Depot", "token": "1", "net": "cabin"}],
                     "template": "Cabin", "count": 2, "unknown": true}]},
                {"id": "2", "label": "Tram"},
            ]}}},
        });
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
                         "marking_version":3}},
                "marking_version":7}}"##,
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
                json!({"place": "Door", "count": 0, "tokens": [], "path": bad, "nested_id": "3"}),
            )
            .expect("the page reads");
            assert_eq!(page.path, None, "{bad}");
            assert_eq!(page.nested_id.as_deref(), Some("3"));
        }
        let state: State =
            decode("get_state", json!({"path": [], "net": "transit"})).expect("it reads");
        assert_eq!(state.path.as_deref(), Some(&[][..]), "the loaded net");
    }

    #[test]
    fn keys_ride_on_produced_entries_added_mutated_and_tokens_leniently() {
        let n = notification(
            r##"{"method":"distributed","params":{"transition":"Settle",
                "produced":[["Wetland","9","Robin",null,{"species":"Robin","legs":2,"weight":0.5}],
                            ["Sky","10","Kite","#ff0000"]],
                "marking_version":4}}"##,
        );
        let Notification::Distributed { produced, .. } = n else {
            panic!("not distributed");
        };
        assert_eq!(produced[0].color, None, "null is no colour");
        let keys = produced[0].keys.as_ref().expect("keys fifth");
        assert_eq!(keys["species"], KeyValue::from("Robin"));
        assert_eq!(keys["legs"], KeyValue::Int(2));
        assert!(!keys.contains_key("weight"), "a float is no key value");
        assert_eq!(
            (produced[1].color.as_deref(), &produced[1].keys),
            (Some("#ff0000"), &None)
        );

        let n = notification(
            r#"{"method":"mutated","params":{"place":"Forest","id":"1",
                "keys":{"class":"Bird","flies":true},"marking_version":5}}"#,
        );
        let Notification::Mutated { keys, label, .. } = n else {
            panic!("not mutated");
        };
        assert_eq!(label, None);
        assert_eq!(keys.expect("keys")["flies"], KeyValue::Bool(true));
        let n = notification(
            r#"{"method":"added","params":{"place":"Forest","id":"1","label":"x","keys":[1],
                "marking_version":6}}"#,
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
            r#"{"method":"hidden","params":{"kind":"added","place":"Forest","marking_version":7,"running":true}}"#,
        );
        assert_eq!(
            n,
            Notification::Hidden {
                kind: "added".into(),
                place: "Forest".into(),
                port: None,
                subnet_marking_versions: BTreeMap::new(),
                outer_marking_version: None,
                marking_version: 7,
                running: true,
            }
        );
        assert_eq!((n.state_version(), n.running()), (Some(7), Some(true)));
    }

    #[test]
    fn a_keyed_edge_carries_its_filter_and_a_place_its_key_names() {
        let edge: Edge = serde_json::from_value(json!({
            "place": "Forest", "transition": "Migrate", "direction": "in", "kind": "take_where",
            "filter": {"clauses": [{"key": "class", "values": ["Bird", 3, true, null]},
                                   {"key": "class", "param": "season"}, {"key": "odd"},
                                   {"key": "name", "input": {"place": "Orders", "key": "courier"}},
                                   {"key": "name",
                                    "input": {"place": "Yard", "port": "Bay", "key": "courier"}},
                                   {"key": "name", "input": {"place": 1, "key": "courier"}},
                                   {"key": "name", "input": "Orders"}],
                       "places": ["Forest"], "prefix": "Fo"},
        }))
        .expect("it reads");
        let filter = edge.filter.expect("a filter");
        assert_eq!(
            filter.clauses[0].values.as_deref(),
            Some(&["Bird".into(), KeyValue::Int(3), KeyValue::Bool(true)][..])
        );
        assert_eq!(filter.clauses[1].param.as_deref(), Some("season"));
        assert_eq!(
            (
                filter.clauses[2].values.as_ref(),
                filter.clauses[2].param.as_ref(),
                filter.clauses[2].input.as_ref()
            ),
            (None, None, None)
        );
        // A clause that chooses by another input, its source a place or a
        // port by its pair.
        let input = filter.clauses[3].input.as_ref().expect("an input");
        assert_eq!(
            (filter.clauses[3].key.as_str(), input.key.as_str()),
            ("name", "courier")
        );
        assert_eq!(input.place_name(), PlaceName::own("Orders"));
        let input = filter.clauses[4].input.as_ref().expect("an input");
        assert_eq!(input.place_name(), PlaceName::port("Yard", "Bay"));
        // A source by the core's id, or by a bare name, does not read: the
        // clause is dropped, and the rest of the filter reads.
        assert_eq!(filter.clauses.len(), 5);
        assert_eq!(
            filter.places.as_deref(),
            Some(&[PlaceName::own("Forest")][..])
        );
        assert_eq!(filter.prefix.as_deref(), Some("Fo"));

        let place: Place =
            serde_json::from_value(json!({"name": "Forest", "key_names": ["species", "class"]}))
                .unwrap();
        assert_eq!(place.key_names, ["species", "class"]);
        let bare: Place = serde_json::from_value(json!({"name": "Sky"})).unwrap();
        assert!(bare.key_names.is_empty());
    }

    /// Protocol §5.1: a topology carries `open: true` when the net's
    /// definition declares it open, and a net is closed unless it does,
    /// whether or not it marks a port. Absent, `null` or `false`, the net
    /// declares nothing; an odd value (a string, a number, an object, a
    /// list) declares nothing too, and the topology reads either way, its
    /// places and ports with it. A port listed in a subnet place's `ports`
    /// is the subnet's, and the net around marks no port by it.
    #[test]
    fn a_topology_reads_whether_its_net_is_open_leniently() {
        let topology = |ports: bool, open: Option<Value>| -> Topology {
            let mut value = json!({
                "places": [{"name": "Inbox", "port": ports}, {"name": "Ledger"}],
                "transitions": [],
                "edges": [],
            });
            if let Some(open) = open {
                value["open"] = open;
            }
            serde_json::from_value(value).expect("the topology reads")
        };
        // Present: the post declared open, its port or not.
        let open = topology(true, Some(json!(true)));
        assert!(open.open);
        assert!(!open.is_closed(), "open, though it marks a port");
        assert!(open.marks_port());
        assert!(topology(false, Some(json!(true))).open);
        assert!(!topology(false, Some(json!(true))).is_closed());
        // Absent, `null` or `false`: the net is closed, a port or none.
        for said in [None, Some(Value::Null), Some(json!(false))] {
            let with_port = topology(true, said.clone());
            assert!(!with_port.open, "{said:?}");
            assert!(with_port.is_closed(), "a port and no open: {said:?}");
            assert!(with_port.marks_port(), "{said:?}");
            let without = topology(false, said.clone());
            assert!(without.is_closed(), "no port and no open: {said:?}");
            assert!(!without.marks_port(), "{said:?}");
        }
        // Odd: nothing declared, and the rest read as ever.
        for odd in [
            json!("yes"),
            json!("true"),
            json!(1),
            json!({"open": true}),
            json!([true]),
        ] {
            let read = topology(true, Some(odd.clone()));
            assert!(!read.open, "{odd} declares nothing");
            assert!(read.is_closed(), "{odd}: closed, declaring nothing");
            assert_eq!(read.places.len(), 2, "{odd}");
            assert!(read.places[0].port, "{odd}");
        }

        // A subnet place's ports are the subnet's: the net around it marks
        // none of its own, and is closed as any net that declares nothing.
        let around: Topology = serde_json::from_value(json!({
            "places": [{"name": "Level 1", "subnet": true,
                        "ports": [{"name": "Lobby", "port": true}]}],
        }))
        .expect("a net with a subnet place reads");
        assert!(!around.marks_port());
        assert!(around.is_closed());
    }

    /// Protocol §5.1, since 2026-11-23: an input edge on a place of nets
    /// may carry `reaches`, the ports of its tokens' nets its body reaches,
    /// in the order written. Absent, it is empty; a value that is not a
    /// list of names is empty too, an entry that is not a name is dropped,
    /// and the edge reads either way, its kind and filter with it.
    #[test]
    fn an_edge_reads_the_ports_it_reaches_leniently() {
        let edge = |reaches: Option<Value>| -> Edge {
            let mut value = json!({"place": "Field", "transition": "Hand Over",
                                   "direction": "in", "kind": "mutate_where",
                                   "filter": {"clauses": [{"key": "size", "values": [0]}]}});
            if let Some(reaches) = reaches {
                value["reaches"] = reaches;
            }
            serde_json::from_value(value).expect("the edge reads")
        };
        let both = edge(Some(json!(["Shots Out", "Orders In"])));
        assert_eq!(
            both.reaches,
            ["Shots Out", "Orders In"],
            "in the order written"
        );
        assert_eq!(both.kind.as_deref(), Some("mutate_where"));
        assert!(both.filter.is_some());
        assert!(edge(None).reaches.is_empty(), "absent: none");
        assert!(edge(Some(Value::Null)).reaches.is_empty());
        for odd in [
            json!("Orders In"),
            json!({"port": "Orders In"}),
            json!(3),
            json!(true),
        ] {
            let read = edge(Some(odd.clone()));
            assert!(read.reaches.is_empty(), "{odd} is no names");
            assert_eq!(read.kind.as_deref(), Some("mutate_where"), "{odd}");
            assert!(read.filter.is_some(), "{odd}");
        }
        assert_eq!(
            edge(Some(
                json!(["Orders In", 3, null, {"port": "x"}, "Shots Out"])
            ))
            .reaches,
            ["Orders In", "Shots Out"],
            "an entry that is not a name dropped"
        );

        // In a topology, an odd value on one edge leaves every other edge,
        // and the places, as they are.
        let topology: Topology = serde_json::from_value(json!({
            "places": [{"name": "Orders"}, {"name": "Field", "nested": true}],
            "transitions": [{"name": "Hand Over"}, {"name": "Collect"}],
            "edges": [
                {"place": "Orders", "transition": "Hand Over", "direction": "in", "kind": "take"},
                {"place": "Field", "transition": "Hand Over", "direction": "in", "kind": "mutate",
                 "reaches": ["Orders In"]},
                {"place": "Field", "transition": "Collect", "direction": "in", "kind": "mutate",
                 "reaches": {"Shots Out": true}},
            ],
        }))
        .expect("a topology with an odd reaches still reads");
        let reaches: Vec<&[String]> = topology
            .edges
            .iter()
            .map(|edge| edge.reaches.as_slice())
            .collect();
        assert_eq!(reaches, [&[][..], &["Orders In".to_string()][..], &[][..]]);
        assert_eq!(topology.places.len(), 2);
    }

    /// Protocol §12.7: a port is named by its pair, the object `{place,
    /// port}` where an entry names a place by position, `port` beside
    /// `place` everywhere else; and the two version fields.
    #[test]
    fn a_port_is_read_by_its_pair_wherever_a_place_is_named() {
        let n = notification(
            r#"{"method":"fired","params":{"transition":"Climb",
                "consumed":[[{"place":"Level 1","port":"Exit Hall","extra":1},"4"]],
                "produced":[[{"place":"Level 2","port":"Lobby"},"1","Ada"],["Outside","2","Bram"]],
                "subnet_marking_versions":{"Level 1":8,"Level 2":1},
                "marking_version":6,"running":false}}"#,
        );
        let Notification::Fired {
            consumed, produced, ..
        } = &n
        else {
            panic!("not fired: {n:?}");
        };
        assert_eq!(consumed[0].place, PlaceName::port("Level 1", "Exit Hall"));
        assert_eq!(produced[0].place, PlaceName::port("Level 2", "Lobby"));
        assert_eq!(produced[1].place, PlaceName::own("Outside"));
        let versions = n.subnet_versions().expect("both levels moved");
        assert_eq!((versions["Level 1"], versions["Level 2"]), (8, 1));
        assert_eq!((n.outer_version(), n.state_version()), (None, Some(6)));

        let n = notification(
            r#"{"method":"nested","params":{"path":[{"place":"Level 1"}],"nested_id":"5",
                "event":{"method":"launched","params":{"transition":"Walk In",
                         "consumed":[["Lobby","4"]],"outer_marking_version":45,
                         "marking_version":9,"running":false}},
                "marking_version":45,"running":false}}"#,
        );
        let Notification::Nested { event, .. } = &n else {
            panic!("not nested: {n:?}");
        };
        assert_eq!(
            (event.outer_version(), event.subnet_versions()),
            (Some(45), None)
        );
        assert!(event.fires());

        let n = notification(
            r#"{"method":"added","params":{"place":"Level 1","port":"Lobby","id":"5",
                "label":"Bram","subnet_marking_versions":{"Level 1":9},"marking_version":8}}"#,
        );
        assert!(
            matches!(&n, Notification::Added { place, port: Some(port), .. }
                if place == "Level 1" && port == "Lobby")
        );
        // A first element that is neither a name nor a pair does not read.
        for bad in [r#"{"place":"Level 1"}"#, r#"{"port":"Lobby"}"#, "7"] {
            let line = format!(
                r#"{{"method":"launched","params":{{"transition":"T","consumed":[[{bad},"1"]],"marking_version":1}}}}"#
            );
            assert_eq!(parse_line(&line), None, "{bad}");
        }

        // The topology, the edges, the marking and a filter's places.
        let state: State = decode(
            "get_state",
            json!({
                "topology": {
                    "places": [{"name": "Level 1", "type_name": "Level", "subnet": true,
                                "stepping": "inner_first",
                                "ports": [{"name": "Lobby", "type_name": "Hero",
                                           "serializable": true}]}],
                    "edges": [{"place": "Level 1", "port": "Lobby", "transition": "Enter",
                               "direction": "out"}],
                },
                "marking": {"places": {"Level 1": {
                    "subnet": {"nested_id": "5", "path": [{"place": "Level 1"}],
                               "template": "Level", "count": 2},
                    "ports": {"Lobby": {"count": 1, "tokens": [{"id": "3", "label": "Bram"}]}},
                }}},
            }),
        )
        .expect("the state reads");
        let level = &state.topology.places[0];
        assert!(level.subnet && !level.port && !level.serializable);
        assert_eq!(level.ports[0].name, "Lobby");
        assert_eq!(state.topology.edges[0].port.as_deref(), Some("Lobby"));
        let entry = &state.marking.places["Level 1"];
        let subnet = entry.subnet.as_ref().expect("a subnet");
        assert_eq!((subnet.nested_id.as_str(), subnet.count), ("5", 2));
        assert_eq!(subnet.path, [PathStep::subnet("Level 1")]);
        assert_eq!(entry.ports["Lobby"].tokens[0].id, "3");
        let filter: Filter = serde_json::from_value(
            json!({"places": ["Door", {"place": "Level 1", "port": "Lobby"}, 3, {"place": "x"}]}),
        )
        .expect("a filter reads");
        assert_eq!(
            filter.places,
            Some(vec![
                PlaceName::own("Door"),
                PlaceName::port("Level 1", "Lobby")
            ]),
            "an entry of another shape dropped"
        );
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

    #[test]
    fn controls_and_a_place_style_are_read_one_by_one_and_leniently() {
        let topology: Topology = serde_json::from_value(json!({
            "places": [
                {"name": "Light", "style": {"fill": "token", "border": "thick"}},
                {"name": "Waiting", "style": "token"},
                {"name": "Passed"},
            ],
            "controls": [
                {"name": "car", "label": "+ Car", "kind": "text", "node": "Waiting",
                 "action": "inject", "config": {"placeholder": "name", "kind": "success"}},
                {"label": "no name", "kind": "button"},
                {"name": "change", "label": "Change", "kind": "button", "node": "Change",
                 "action": "fire"},
                {"name": "speed", "kind": "slider", "config": {"start": 0, "stop": 10,
                 "step": 0.5, "value": 2}},
                {"name": "mode", "kind": "select", "config": {"options": ["a", 3, "b"],
                 "value": "b"}, "extra": true},
                {"name": "dial", "kind": "dial", "config": null},
            ],
        }))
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

        let bare: Topology = serde_json::from_value(json!({"places": []})).unwrap();
        assert!(
            bare.controls.is_empty(),
            "absent when the net declares none"
        );

        let pressed: PressResult =
            serde_json::from_value(json!({"status": "pressed", "marking_version": 9})).unwrap();
        assert_eq!((pressed.status.as_str(), pressed.reason), ("pressed", None));
        let nothing: PressResult = serde_json::from_value(
            json!({"status": "nothing", "reason": "Change is not fireable", "marking_version": 9}),
        )
        .unwrap();
        assert_eq!(nothing.reason.as_deref(), Some("Change is not fireable"));
    }
}
