//! What a page's program needs to hold the viewer, the pieces the example
//! `browser` exports to a page's script (its contract is
//! `web/EMBEDDING.md`): the options a page starts the viewer with
//! ([`PageOptions`]), the words of its status, what it tells of itself
//! ([`PageFacts`]), and what a page asks of an app that runs ([`watch`],
//! [`stop`], [`set_theme`], [`set_read_only`]). In a browser, with the
//! `browser` feature on `wasm32`, the app itself (`app`), the check for
//! WebGL2 (`webgl2`), the canvas (`canvas`), the connection the options
//! ask for (`connect`), the status event (`announce`) and the console
//! (`console_error`).
//!
//! Nothing here keeps state of its own: what a page's functions must keep
//! between calls, the app's status and the orders waiting for its next
//! frame, is the program's.

use bevy::prelude::*;
use serde_json::{Value, json};

use crate::remote::{RemoteNet, Transport, TransportError};
use crate::run::{RunMode, Stepper, ViewMode};
use crate::selection::Selection;
use crate::theme::Theme;
use crate::view::ViewIndex;

/// The version of the functions the bundle exports to a page, moved on by
/// one whenever they change in a way a page written for the last version
/// would not expect.
pub const CONTRACT_VERSION: u32 = 1;

/// The status while no app runs on the page: before the first start, after
/// a shutdown, and after a start that failed.
pub const NO_APP: &str = "no app";

/// Why the canvas is empty after a page stops the viewer: the status says
/// `closed: the page stopped the viewer`.
pub const STOPPED: &str = "the page stopped the viewer";

/// The name of the event dispatched on the canvas whenever the status text
/// changes, a `CustomEvent` whose `detail.status` is the new text.
pub const STATUS_EVENT: &str = "petritype-status";

/// The status of a viewer that cannot run on the page, or stopped on an
/// error: `failed: ` and the sentence that says why.
pub fn failed(reason: &str) -> String {
    format!("failed: {reason}")
}

/// The options a page starts the viewer with, read from the plain object
/// it passes ([`from_json`](PageOptions::from_json)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageOptions {
    /// `canvas`: a CSS selector for the canvas to draw on.
    pub canvas: String,
    /// `apiOrigin`: the origin of the server's API, for example
    /// `https://api.petritype.example`.
    pub api_origin: String,
    /// `netId`: the net's id there.
    pub net_id: String,
    /// `theme`: `"light"` or `"dark"`, or `None` to keep the theme the page
    /// last set (dark at first).
    pub theme: Option<Theme>,
    /// `readOnly`: whether the view may change the net, or `None` to keep
    /// what the page last set (it may, at first).
    pub read_only: Option<bool>,
    /// `testStreamWhileHidden`, for tests only: the event stream stays open
    /// while the page is hidden (`BrowserTransport::streaming_while_hidden`).
    pub test_stream_while_hidden: bool,
    /// `testPanic`, for tests only: the viewer panics in its first frame, as
    /// a fault in it would.
    pub test_panic: bool,
}

/// The options a page may give, in the order the error for an unknown one
/// names them.
const OPTIONS: [&str; 7] = [
    "canvas",
    "apiOrigin",
    "netId",
    "theme",
    "readOnly",
    "testStreamWhileHidden",
    "testPanic",
];

impl PageOptions {
    /// Reads the options from the object a page passed, as JSON. Every key
    /// must be one of the options and of its type, and `canvas`, `apiOrigin`
    /// and `netId` must be there and not empty, so that a page's typo is
    /// found at once.
    ///
    /// # Errors
    ///
    /// The sentence that says what is wrong, naming the option.
    pub fn from_json(options: &Value) -> Result<PageOptions, String> {
        let Value::Object(map) = options else {
            return Err("the options must be one plain object".into());
        };
        if let Some(unknown) = map.keys().find(|key| !OPTIONS.contains(&key.as_str())) {
            return Err(format!(
                "`{unknown}` is not an option; the options are {}",
                OPTIONS.join(", ")
            ));
        }
        let text = |key: &str| -> Result<String, String> {
            match map.get(key) {
                Some(Value::String(text)) if !text.trim().is_empty() => Ok(text.clone()),
                Some(Value::String(_)) => Err(format!("`{key}` is empty")),
                Some(_) => Err(format!("`{key}` must be a string")),
                None => Err(format!("`{key}` is missing")),
            }
        };
        let flag = |key: &str| -> Result<Option<bool>, String> {
            match map.get(key) {
                None => Ok(None),
                Some(Value::Bool(on)) => Ok(Some(*on)),
                Some(_) => Err(format!("`{key}` must be true or false")),
            }
        };
        let theme = match map.get("theme") {
            None => None,
            Some(Value::String(name)) => Some(theme_named(name)?),
            Some(_) => return Err("`theme` must be \"light\" or \"dark\"".into()),
        };
        Ok(PageOptions {
            canvas: text("canvas")?,
            api_origin: text("apiOrigin")?,
            net_id: text("netId")?,
            theme,
            read_only: flag("readOnly")?,
            test_stream_while_hidden: flag("testStreamWhileHidden")?.unwrap_or(false),
            test_panic: flag("testPanic")?.unwrap_or(false),
        })
    }
}

/// The theme a page names, `"light"` or `"dark"`.
///
/// # Errors
///
/// For any other name.
pub fn theme_named(name: &str) -> Result<Theme, String> {
    match name {
        "light" => Ok(Theme::Light),
        "dark" => Ok(Theme::Dark),
        other => Err(format!("the theme is \"light\" or \"dark\", not {other:?}")),
    }
}

/// The name a page gives `theme`.
pub fn theme_name(theme: Theme) -> &'static str {
    match theme {
        Theme::Light => "light",
        Theme::Dark => "dark",
    }
}

/// What the viewer tells a page of itself, as the frame last left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFacts {
    /// The status text.
    pub status: String,
    /// The marking stamp of the net shown.
    pub marking_stamp: u64,
    /// Its generation, which a reset moves on.
    pub generation: u64,
    /// Whether it runs.
    pub running: bool,
    /// How many places are drawn.
    pub places: usize,
    /// How many frames the app has run since it started.
    pub frames: u64,
    /// The theme drawn.
    pub theme: Theme,
    /// Whether the view is read-only.
    pub read_only: bool,
}

impl PageFacts {
    /// The facts while no app runs.
    pub fn none(status: &str) -> PageFacts {
        PageFacts {
            status: status.to_string(),
            marking_stamp: 0,
            generation: 0,
            running: false,
            places: 0,
            frames: 0,
            theme: Theme::default(),
            read_only: false,
        }
    }

    /// The facts of an app's frame: its connection, its view, its theme and
    /// mode, and how many frames it has run.
    pub fn of(
        remote: &RemoteNet,
        index: &ViewIndex,
        theme: Theme,
        mode: ViewMode,
        frames: u64,
    ) -> PageFacts {
        PageFacts {
            status: remote.status(),
            marking_stamp: remote.marking_stamp(),
            generation: remote.generation(),
            running: remote.running(),
            places: index.places.len(),
            frames,
            theme,
            read_only: mode.is_read_only(),
        }
    }

    /// The facts as one line of JSON, the keys in `snake_case` as the
    /// page's contract names them (`web/EMBEDDING.md`): the marking stamp is
    /// its `marking_version`.
    pub fn to_json(&self) -> String {
        json!({
            "status": self.status,
            "marking_version": self.marking_stamp,
            "generation": self.generation,
            "running": self.running,
            "places": self.places,
            "frames": self.frames,
            "theme": theme_name(self.theme),
            "read_only": self.read_only,
        })
        .to_string()
    }
}

/// Watches the net `remote` connects to, in place of whatever the app
/// watched: the old connection is dropped at once, which ends its event
/// stream and its requests, and the run mode, the stepper and the
/// selection start afresh, so that nothing of the old connection is asked
/// of the new one.
pub fn watch(world: &mut World, remote: RemoteNet) {
    afresh(world);
    world.insert_resource(remote);
}

/// Stops watching: the connection is dropped as [`watch`] drops it, and in
/// its place is one closed from the start, so the canvas is empty and the
/// status says `closed: the page stopped the viewer`.
pub fn stop(world: &mut World) {
    afresh(world);
    world.insert_resource(stopped(STOPPED));
}

/// Draws in `theme` from the next frame.
pub fn set_theme(world: &mut World, theme: Theme) {
    world.insert_resource(theme);
}

/// Makes the view read-only or not from the next frame
/// ([`ViewMode`]): in a read-only view nothing that changes the net is
/// sent, whoever asks.
pub fn set_read_only(world: &mut World, read_only: bool) {
    let mode = if read_only {
        ViewMode::ReadOnly
    } else {
        ViewMode::Interactive
    };
    world.insert_resource(mode);
}

/// A connection closed from the start, for `why`: an empty canvas, and the
/// status saying `closed: ` and why. The viewer's plugins read a source
/// every frame, so this stands in for the connection a page has stopped.
pub fn stopped(why: &str) -> RemoteNet {
    RemoteNet::connect(Stopped(why.to_string()), None, json!({}))
}

/// The run mode, the stepper and the selection as they start: a run left on
/// would start the next net, and a step in the air would wait for an answer
/// that cannot come.
fn afresh(world: &mut World) {
    if let Some(mut mode) = world.get_resource_mut::<RunMode>() {
        *mode = RunMode::Idle;
    }
    if let Some(mut stepper) = world.get_resource_mut::<Stepper>() {
        *stepper = Stepper::default();
    }
    if let Some(mut selection) = world.get_resource_mut::<Selection>() {
        *selection = Selection::None;
    }
}

/// A transport that is closed from the start. It says so on `receive`,
/// whose reason the status shows as it is, and takes what is sent without
/// a word, since a refused send would be worded as a failed `get_state`.
struct Stopped(String);

impl Transport for Stopped {
    fn send(&mut self, _line: &str) -> Result<(), TransportError> {
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<String>, TransportError> {
        Err(TransportError(self.0.clone()))
    }

    fn skips_handshake(&self) -> bool {
        true
    }
}

/// The status after a panic: `failed: the viewer stopped on an error: ` and
/// the panic's message, where it was raised.
pub fn panic_status(message: &str, location: Option<&str>) -> String {
    let message = message.trim();
    let message = if message.is_empty() {
        "no message"
    } else {
        message
    };
    match location {
        Some(at) => failed(&format!(
            "the viewer stopped on an error: {message} (at {at})"
        )),
        None => failed(&format!("the viewer stopped on an error: {message}")),
    }
}

/// The message of a panic, from its payload.
pub fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_default()
}

#[cfg(all(feature = "browser", target_arch = "wasm32"))]
mod web;
#[cfg(all(feature = "browser", target_arch = "wasm32"))]
pub use web::{announce, app, canvas, connect, console_error, webgl2};

#[cfg(test)]
mod tests {
    use super::*;

    fn options(value: Value) -> Result<PageOptions, String> {
        PageOptions::from_json(&value)
    }

    #[test]
    fn the_three_needed_options_are_read_and_the_rest_keep_their_defaults() {
        let read = options(json!({
            "canvas": "#viewer",
            "apiOrigin": "https://api.example",
            "netId": "net-1",
        }))
        .expect("valid");
        assert_eq!(
            read,
            PageOptions {
                canvas: "#viewer".into(),
                api_origin: "https://api.example".into(),
                net_id: "net-1".into(),
                theme: None,
                read_only: None,
                test_stream_while_hidden: false,
                test_panic: false,
            }
        );
        let read = options(json!({
            "canvas": "#viewer",
            "apiOrigin": "https://api.example",
            "netId": "net-1",
            "theme": "light",
            "readOnly": true,
            "testStreamWhileHidden": true,
        }))
        .expect("valid");
        assert_eq!(read.theme, Some(Theme::Light));
        assert_eq!(read.read_only, Some(true));
        assert!(read.test_stream_while_hidden);
    }

    #[test]
    fn an_unknown_option_is_refused_by_name_so_that_a_typo_is_found() {
        let error = options(json!({
            "canvas": "#viewer",
            "apiOrign": "https://api.example",
            "netId": "net-1",
        }))
        .expect_err("a typo");
        assert!(error.starts_with("`apiOrign` is not an option"), "{error}");
        assert!(error.contains("apiOrigin"), "{error}");
    }

    #[test]
    fn a_missing_empty_or_mistyped_option_is_refused_with_its_name() {
        let base = || {
            json!({
                "canvas": "#viewer",
                "apiOrigin": "https://api.example",
                "netId": "net-1",
            })
        };
        let mut missing = base();
        missing.as_object_mut().expect("object").remove("netId");
        assert_eq!(options(missing), Err("`netId` is missing".into()));
        let mut empty = base();
        empty["canvas"] = json!(" ");
        assert_eq!(options(empty), Err("`canvas` is empty".into()));
        let mut number = base();
        number["apiOrigin"] = json!(8771);
        assert_eq!(options(number), Err("`apiOrigin` must be a string".into()));
        let mut flag = base();
        flag["readOnly"] = json!("yes");
        assert_eq!(
            options(flag),
            Err("`readOnly` must be true or false".into())
        );
        let mut theme = base();
        theme["theme"] = json!("blue");
        assert_eq!(
            options(theme),
            Err("the theme is \"light\" or \"dark\", not \"blue\"".into())
        );
        assert_eq!(
            options(json!(["#viewer"])),
            Err("the options must be one plain object".into())
        );
    }

    #[test]
    fn the_facts_are_one_line_of_json() {
        let facts = PageFacts::none(NO_APP);
        let read: Value = serde_json::from_str(&facts.to_json()).expect("JSON");
        assert_eq!(read["status"], "no app");
        assert_eq!(read["theme"], "dark");
        assert_eq!(read["read_only"], false);
    }

    #[test]
    fn a_panic_is_worded_as_a_failure_with_its_message() {
        assert_eq!(
            panic_status("index out of bounds", Some("src/view.rs:10:5")),
            "failed: the viewer stopped on an error: index out of bounds (at src/view.rs:10:5)"
        );
        assert_eq!(
            panic_status("", None),
            "failed: the viewer stopped on an error: no message"
        );
    }

    #[test]
    fn a_stopped_connection_says_the_page_stopped_it() {
        let mut remote = stopped(STOPPED);
        remote.pump();
        assert_eq!(remote.status(), "closed: the page stopped the viewer");
    }

    mod prop_tests {
        use proptest::prelude::*;
        use serde_json::Map;

        use super::*;

        fn theme_strategy() -> impl Strategy<Value = Theme> {
            prop_oneof![Just(Theme::Light), Just(Theme::Dark)]
        }

        fn non_blank_string() -> impl Strategy<Value = String> {
            (
                any::<String>(),
                prop::sample::select(vec!['a', 'Z', '0', '#', '/', '-', '_', 'é']),
                any::<String>(),
            )
                .prop_map(|(before, ch, after)| format!("{before}{ch}{after}"))
        }

        fn whitespace_string() -> impl Strategy<Value = String> {
            prop::collection::vec(prop::sample::select(vec![' ', '\t', '\n', '\r']), 0..=8)
                .prop_map(|chars| chars.into_iter().collect())
        }

        fn tricky_string() -> impl Strategy<Value = String> {
            let tricky_chars = prop::sample::select(vec![
                'a', ' ', '"', '\\', '\n', '\r', '\t', '\0', '\u{001f}', 'é', '—', '{', '}',
            ]);
            prop_oneof![
                any::<String>(),
                prop::collection::vec(tricky_chars, 0..=40)
                    .prop_map(|chars| chars.into_iter().collect()),
            ]
        }

        fn json_value_strategy() -> impl Strategy<Value = Value> {
            prop_oneof![
                Just(Value::Null),
                any::<bool>().prop_map(Value::Bool),
                any::<i64>().prop_map(|n| json!(n)),
                any::<String>().prop_map(Value::String),
                Just(json!([])),
                Just(json!({})),
            ]
        }

        fn base_options_map(canvas: &str, api_origin: &str, net_id: &str) -> Map<String, Value> {
            let mut map = Map::new();
            map.insert("canvas".into(), json!(canvas));
            map.insert("apiOrigin".into(), json!(api_origin));
            map.insert("netId".into(), json!(net_id));
            map
        }

        proptest! {
            #![proptest_config(crate::prop::config(256))]

            #[test]
            fn theme_named_and_theme_name_form_a_bijection(
                theme in theme_strategy(),
                arbitrary in any::<String>(),
                near in prop::sample::select(vec![
                    "light", "dark", "Light", "Dark", "LIGHT", "DARK", " light", "dark ", "",
                    "blue",
                ]),
            ) {
                prop_assert_eq!(theme_named(theme_name(theme)), Ok(theme));

                for candidate in [arbitrary.as_str(), near] {
                    let parsed = theme_named(candidate);
                    match candidate {
                        "light" => prop_assert_eq!(parsed.as_ref().ok().copied(), Some(Theme::Light)),
                        "dark" => prop_assert_eq!(parsed.as_ref().ok().copied(), Some(Theme::Dark)),
                        _ => prop_assert!(parsed.is_err()),
                    }
                    if let Ok(found) = parsed {
                        prop_assert_eq!(theme_name(found), candidate);
                    }
                }
            }

            #[test]
            fn page_options_round_trips_valid_objects(
                canvas in non_blank_string(),
                api_origin in non_blank_string(),
                net_id in non_blank_string(),
                theme in prop::option::of(theme_strategy()),
                read_only in prop::option::of(any::<bool>()),
                test_stream_while_hidden in prop::option::of(any::<bool>()),
                test_panic in prop::option::of(any::<bool>()),
            ) {
                let mut map = base_options_map(&canvas, &api_origin, &net_id);
                if let Some(theme) = theme {
                    map.insert("theme".into(), json!(theme_name(theme)));
                }
                if let Some(flag) = read_only {
                    map.insert("readOnly".into(), json!(flag));
                }
                if let Some(flag) = test_stream_while_hidden {
                    map.insert("testStreamWhileHidden".into(), json!(flag));
                }
                if let Some(flag) = test_panic {
                    map.insert("testPanic".into(), json!(flag));
                }
                let expected = PageOptions {
                    canvas,
                    api_origin,
                    net_id,
                    theme,
                    read_only,
                    test_stream_while_hidden: test_stream_while_hidden.unwrap_or(false),
                    test_panic: test_panic.unwrap_or(false),
                };
                prop_assert_eq!(PageOptions::from_json(&Value::Object(map)), Ok(expected));
            }

            #[test]
            fn page_options_enforces_closed_world_and_types(
                canvas in non_blank_string(),
                api_origin in non_blank_string(),
                net_id in non_blank_string(),
                unknown_key in any::<String>()
                    .prop_filter("not a known option", |k| !OPTIONS.contains(&k.as_str())),
                extra_val in json_value_strategy(),
                blank in whitespace_string(),
            ) {
                // Any non-object value is rejected cleanly.
                if !extra_val.is_object() {
                    prop_assert_eq!(
                        PageOptions::from_json(&extra_val),
                        Err("the options must be one plain object".into())
                    );
                }

                // Any unknown key is rejected by name.
                let mut with_unknown = base_options_map(&canvas, &api_origin, &net_id);
                with_unknown.insert(unknown_key.clone(), extra_val);
                let err = PageOptions::from_json(&Value::Object(with_unknown))
                    .expect_err("unknown key must fail");
                let expected_prefix = format!("`{unknown_key}` is not an option");
                prop_assert!(err.starts_with(&expected_prefix), "unexpected error: {err}");

                // Missing, blank, or non-string required keys are rejected.
                for key in ["canvas", "apiOrigin", "netId"] {
                    let mut missing = base_options_map(&canvas, &api_origin, &net_id);
                    missing.remove(key);
                    prop_assert_eq!(
                        PageOptions::from_json(&Value::Object(missing)),
                        Err(format!("`{key}` is missing"))
                    );

                    let mut empty = base_options_map(&canvas, &api_origin, &net_id);
                    empty.insert(key.into(), json!(blank));
                    prop_assert_eq!(
                        PageOptions::from_json(&Value::Object(empty)),
                        Err(format!("`{key}` is empty"))
                    );

                    for bad in [Value::Null, json!(true), json!(7), json!([]), json!({})] {
                        let mut mistyped = base_options_map(&canvas, &api_origin, &net_id);
                        mistyped.insert(key.into(), bad);
                        prop_assert_eq!(
                            PageOptions::from_json(&Value::Object(mistyped)),
                            Err(format!("`{key}` must be a string"))
                        );
                    }
                }

                // Mistyped boolean options are rejected.
                for key in ["readOnly", "testStreamWhileHidden", "testPanic"] {
                    for bad in [Value::Null, json!("true"), json!(1), json!([]), json!({})] {
                        let mut mistyped = base_options_map(&canvas, &api_origin, &net_id);
                        mistyped.insert(key.into(), bad);
                        prop_assert_eq!(
                            PageOptions::from_json(&Value::Object(mistyped)),
                            Err(format!("`{key}` must be true or false"))
                        );
                    }
                }

                // Mistyped or invalid theme values are rejected.
                for bad in [Value::Null, json!(true), json!(0), json!([]), json!({})] {
                    let mut mistyped = base_options_map(&canvas, &api_origin, &net_id);
                    mistyped.insert("theme".into(), bad);
                    prop_assert!(PageOptions::from_json(&Value::Object(mistyped)).is_err());
                }
                if unknown_key != "light" && unknown_key != "dark" {
                    let mut bad_theme = base_options_map(&canvas, &api_origin, &net_id);
                    bad_theme.insert("theme".into(), json!(unknown_key));
                    prop_assert!(PageOptions::from_json(&Value::Object(bad_theme)).is_err());
                }
            }

            #[test]
            fn page_facts_to_json_is_single_line_with_exact_eight_keys(
                status in tricky_string(),
                (marking_stamp, generation, frames) in (any::<u64>(), any::<u64>(), any::<u64>()),
                places in 0usize..=1_000_000,
                (running, read_only) in (any::<bool>(), any::<bool>()),
                theme in theme_strategy(),
            ) {
                let facts = PageFacts {
                    status: status.clone(),
                    marking_stamp,
                    generation,
                    running,
                    places,
                    frames,
                    theme,
                    read_only,
                };
                let line = facts.to_json();
                prop_assert!(!line.contains('\n') && !line.contains('\r'));

                let parsed: Value = serde_json::from_str(&line).expect("valid JSON");
                let obj = parsed.as_object().expect("JSON object");
                prop_assert_eq!(obj.len(), 8);
                prop_assert_eq!(obj.get("status").and_then(Value::as_str), Some(status.as_str()));
                prop_assert_eq!(
                    obj.get("marking_version").and_then(Value::as_u64),
                    Some(marking_stamp)
                );
                prop_assert_eq!(
                    obj.get("generation").and_then(Value::as_u64),
                    Some(generation)
                );
                prop_assert_eq!(obj.get("running").and_then(Value::as_bool), Some(running));
                prop_assert_eq!(
                    obj.get("places").and_then(Value::as_u64),
                    Some(places as u64)
                );
                prop_assert_eq!(obj.get("frames").and_then(Value::as_u64), Some(frames));
                prop_assert_eq!(
                    obj.get("theme").and_then(Value::as_str),
                    Some(theme_name(theme))
                );
                prop_assert_eq!(
                    obj.get("read_only").and_then(Value::as_bool),
                    Some(read_only)
                );
            }

            #[test]
            fn panic_status_normalizes_messages_and_serializes_cleanly(
                message in tricky_string(),
                blank in whitespace_string(),
                location in prop::option::of(tricky_string()),
            ) {
                let prefix = "failed: the viewer stopped on an error: ";

                let blank_status = panic_status(&blank, location.as_deref());
                prop_assert!(blank_status.starts_with(prefix));
                let expected_blank = match &location {
                    Some(at) => format!("{prefix}no message (at {at})"),
                    None => format!("{prefix}no message"),
                };
                prop_assert_eq!(blank_status, expected_blank);

                let status = panic_status(&message, location.as_deref());
                prop_assert!(status.starts_with(prefix));
                let trimmed = message.trim();
                let body = if trimmed.is_empty() {
                    "no message"
                } else {
                    trimmed
                };
                let expected = match &location {
                    Some(at) => format!("{prefix}{body} (at {at})"),
                    None => format!("{prefix}{body}"),
                };
                prop_assert_eq!(&status, &expected);

                let line = PageFacts::none(&status).to_json();
                prop_assert!(!line.contains('\n') && !line.contains('\r'));
                let parsed: Value = serde_json::from_str(&line).expect("valid JSON");
                prop_assert_eq!(parsed["status"].as_str(), Some(status.as_str()));
            }
        }
    }
}
