//! The desktop carrier against a petritype-server outside this repository,
//! headless: `HttpTransport` with a personal access token, driven through
//! `RemoteNet` with `MinimalPlugins` and `MirrorPlugin`, in real time, as
//! `tests/remote_http.rs` drives its fake. It reads what the browser's page
//! reads and sends what its controls send, compares the mirror with the
//! server's own answer to the same route, and says what came back.
//!
//! Every test skips, saying so, unless the environment names the server and
//! the token, so that `just check` and CI never run one by accident:
//!
//! - `PETRITYPE_OUTSIDE_API`, the API origin, `http://localhost:8010`;
//! - `PETRITYPE_OUTSIDE_TOKEN_FILE`, a file holding a personal access
//!   token of scope `operate`, read here and never printed;
//! - `PETRITYPE_OUTSIDE_NET`, a net loaded there and stopped, one with
//!   subnet places showing the most;
//! - `PETRITYPE_OUTSIDE_SLOW_NET`, optional, a net whose step outlasts the
//!   server's bound of 15 seconds;
//! - `PETRITYPE_OUTSIDE_SILENT_NET`, optional, a Rust net that answers
//!   nothing while a transition function runs within a call;
//! - `PETRITYPE_OUTSIDE_RICH_NET`, optional, a Rust net with keys, controls,
//!   a subnet place with ports and a place holding more tokens than a state
//!   lists, laid out as `controls-rust` is: `Parcels`, `Sort`, `Sorted`,
//!   `Ship`, and the subnet place `Depot` with ports `Dock` and `Shelf`;
//! - `PETRITYPE_OUTSIDE_INJECT`, optional, `1` to send one `inject` of a
//!   parcel into the rich net's `Parcels` straight to the server.
//!
//! Each test leaves its net reset and stopped. Run them one at a time:
//!
//! ```text
//! cargo test --features serde,http --test outside_server -- --test-threads=1 --nocapture
//! ```

#![cfg(feature = "http")]

mod common;

use std::time::Instant;

use common::*;
use petritype::{Filter, Query};
use petritype_bevy::{HttpTransport, InnerStatus, RunMode, Stepper, TokenFilter};

/// How long a wait may take before the test fails: above the server's own
/// bounds, 15 s for a step and 60 s for a reset.
const PATIENCE: Duration = Duration::from_secs(90);
/// The sleep between two updates.
const NAP: Duration = Duration::from_millis(10);

/// Where the server is and how to sign in, from the environment.
struct Outside {
    api: String,
    token: String,
    net: String,
    slow: Option<String>,
    silent: Option<String>,
    rich: Option<String>,
}

/// The server, the token read from its file, and the nets, or `None` with a
/// line saying the test skips.
fn outside(test: &str) -> Option<Outside> {
    let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let (Some(api), Some(file), Some(net)) = (
        var("PETRITYPE_OUTSIDE_API"),
        var("PETRITYPE_OUTSIDE_TOKEN_FILE"),
        var("PETRITYPE_OUTSIDE_NET"),
    ) else {
        eprintln!(
            "skipping {test}: set PETRITYPE_OUTSIDE_API, PETRITYPE_OUTSIDE_TOKEN_FILE and \
             PETRITYPE_OUTSIDE_NET to run it against a petritype-server"
        );
        return None;
    };
    let token = std::fs::read_to_string(&file)
        .unwrap_or_else(|error| panic!("the token file could not be read: {}", error.kind()))
        .trim()
        .to_string();
    assert!(!token.is_empty(), "the token file is empty");
    Some(Outside {
        api: api.trim_end_matches('/').to_string(),
        token,
        net: net.trim().to_string(),
        slow: var("PETRITYPE_OUTSIDE_SLOW_NET"),
        silent: var("PETRITYPE_OUTSIDE_SILENT_NET"),
        rich: var("PETRITYPE_OUTSIDE_RICH_NET"),
    })
}

// ----- what the app sent and received ------------------------------------------------

/// Every line the app sent to the transport and received from it.
#[derive(Clone, Default)]
struct Lines {
    sent: Arc<Mutex<Vec<String>>>,
    received: Arc<Mutex<Vec<String>>>,
}

impl Lines {
    /// The answer to the request `id`, once it is in: its `result` or its
    /// `error`.
    fn answer(&self, id: &str) -> Option<Result<Value, Value>> {
        let received = self.received.lock().expect("not poisoned");
        received
            .iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|line| line["id"] == id)
            .map(|line| match line.get("error") {
                Some(error) => Err(error.clone()),
                None => Ok(line["result"].clone()),
            })
    }

    /// The methods sent, in order.
    fn methods_sent(&self) -> Vec<String> {
        let sent = self.sent.lock().expect("not poisoned");
        sent.iter()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|line| line["method"].as_str().map(str::to_string))
            .collect()
    }

    /// The id of the last `method` sent.
    fn last_id(&self, method: &str) -> Option<String> {
        let sent = self.sent.lock().expect("not poisoned");
        sent.iter()
            .rev()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|line| line["method"] == method)
            .and_then(|line| line["id"].as_str().map(str::to_string))
    }
}

/// A transport that records every line through it.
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

    fn keeps_order(&self) -> bool {
        self.inner.keeps_order()
    }
}

// ----- the app and the server ---------------------------------------------------------

/// An app on `net`, in real time, recording its lines; not yet live.
fn app_on(outside: &Outside, net: &str, token: &str) -> (App, Lines) {
    let lines = Lines::default();
    let transport = HttpTransport::connect(&outside.api, net, token);
    let remote = RemoteNet::connect(
        Recording {
            inner: transport,
            lines: lines.clone(),
        },
        None,
        json!({}),
    );
    let mut app = headless(remote);
    app.insert_resource(TimeUpdateStrategy::Automatic);
    (app, lines)
}

/// Updates the app, napping between updates, until `done` holds; fails
/// after [`PATIENCE`], or as soon as the connection closes.
#[track_caller]
fn wait_for(app: &mut App, what: &str, mut done: impl FnMut(&mut App) -> bool) {
    let started = Instant::now();
    loop {
        update(app);
        if done(app) {
            return;
        }
        let closed = matches!(phase(app), Phase::Closed(_));
        assert!(
            !closed && started.elapsed() < PATIENCE,
            "{} waiting for {what}: phase {:?}, log {:?}",
            if closed { "closed" } else { "timed out" },
            phase(app),
            remote(app).log().collect::<Vec<_>>()
        );
        std::thread::sleep(NAP);
    }
}

/// An app gone live on `net`.
fn live(outside: &Outside, net: &str) -> (App, Lines) {
    let (mut app, lines) = app_on(outside, net, &outside.token);
    wait_for(&mut app, "the connection to go live", |app| {
        phase(app) == Phase::Live
    });
    (app, lines)
}

/// Sends a request through `RemoteNet` and waits for its answer.
#[track_caller]
fn ask(app: &mut App, lines: &Lines, method: &str, params: Value) -> Result<Value, Value> {
    let id = app
        .world_mut()
        .resource_mut::<RemoteNet>()
        .request(method, params)
        .expect("sent");
    let mut answer = None;
    wait_for(app, &format!("the answer to {method}"), |_| {
        answer = lines.answer(&id);
        answer.is_some()
    });
    answer.expect("answered")
}

/// An answer in a line: `ok` and the start of its result, or the error's
/// code and message.
fn said(answer: &Result<Value, Value>) -> String {
    match answer {
        Ok(result) => {
            let text = result.to_string();
            let short: String = text.chars().take(160).collect();
            format!(
                "ok {short}{}",
                if short.len() < text.len() { "..." } else { "" }
            )
        }
        Err(error) => format!(
            "error {}: {}",
            error["code"].as_str().unwrap_or("?"),
            error["message"].as_str().unwrap_or("?")
        ),
    }
}

/// The server's own answer to a read, with the token, as JSON.
fn server_read(outside: &Outside, net: &str, rest: &str) -> Value {
    let url = format!("{}/api/nets/{net}{rest}", outside.api);
    let mut answer = ureq::get(&url)
        .header("Authorization", &format!("Bearer {}", outside.token))
        .call()
        .unwrap_or_else(|error| panic!("GET {rest}: {error}"));
    let text = answer
        .body_mut()
        .read_to_string()
        .expect("an answer's body");
    serde_json::from_str(&text).expect("a JSON answer")
}

/// One change sent straight to the server with the token, its body as
/// JSON: the status and the answer, whatever the status.
fn server_post(outside: &Outside, net: &str, rest: &str, body: &Value) -> (u16, Value) {
    let url = format!("{}/api/nets/{net}{rest}", outside.api);
    let mut answer = ureq::post(&url)
        .config()
        .http_status_as_error(false)
        .build()
        .header("Authorization", &format!("Bearer {}", outside.token))
        .header("Content-Type", "application/json")
        .send(body.to_string().as_str())
        .unwrap_or_else(|error| panic!("POST {rest}: {error}"));
    let status = answer.status().as_u16();
    let text = answer.body_mut().read_to_string().unwrap_or_default();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

/// The names of an answer's fields, in order, and its `reason` if it has one.
fn fields_of(answer: &Value) -> String {
    let names: Vec<&str> = answer
        .as_object()
        .map(|object| object.keys().map(String::as_str).collect())
        .unwrap_or_default();
    match answer["reason"].as_str() {
        Some(reason) => format!("{names:?}, reason {reason:?}"),
        None => format!("{names:?}"),
    }
}

/// Every place's tokens as the server's state lists them, by place name, a
/// port by `subnet place/port`.
fn server_tokens(state: &Value) -> Vec<(String, Vec<String>)> {
    let ids = |place: &Value| -> Vec<String> {
        place["tokens"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|token| token["id"].as_str().map(str::to_string))
            .collect()
    };
    let mut out = Vec::new();
    for (name, place) in state["marking"]["places"].as_object().expect("a marking") {
        match place.get("ports").and_then(Value::as_object) {
            Some(ports) => {
                for (port, inside) in ports {
                    out.push((format!("{name}/{port}"), ids(inside)));
                }
            }
            None => out.push((name.clone(), ids(place))),
        }
    }
    out.sort();
    out
}

/// Every place's tokens as the mirror of the net shown holds them, named
/// as [`server_tokens`] names them; subnet places, which hold no tokens of
/// their own, left out.
fn mirror_tokens(app: &mut App) -> Vec<(String, Vec<String>)> {
    use petritype_bevy::PlaceKind;
    let mut out = app
        .world_mut()
        .run_system_once(|net: NetReader| {
            let view = net.view();
            let places = view.places();
            places
                .iter()
                .filter(|place| !matches!(place.kind, PlaceKind::Subnet))
                .map(|place| {
                    let name = match place.kind {
                        PlaceKind::Port(subnet) => format!(
                            "{}/{}",
                            places
                                .iter()
                                .find(|other| other.id == subnet)
                                .map(|other| other.name.as_str())
                                .unwrap_or("?"),
                            place.name
                        ),
                        _ => place.name.clone(),
                    };
                    let tokens = view
                        .tokens(place.id)
                        .into_iter()
                        .map(|token| token.get().to_string())
                        .collect();
                    (name, tokens)
                })
                .collect::<Vec<_>>()
        })
        .expect("the reader runs");
    out.sort();
    out
}

/// The first place of the net shown that holds a token, and that token.
fn a_token(app: &mut App) -> Option<(PlaceId, TokenId)> {
    use petritype_bevy::PlaceKind;
    app.world_mut()
        .run_system_once(|net: NetReader| {
            let view = net.view();
            view.places()
                .into_iter()
                .filter(|place| !matches!(place.kind, PlaceKind::Subnet))
                .find_map(|place| {
                    view.tokens(place.id)
                        .first()
                        .map(|token| (place.id, *token))
                })
        })
        .expect("the reader runs")
}

/// Resets the net through the viewer, as its key does, and waits for the
/// new generation; failing, says what came back meanwhile.
#[track_caller]
fn reset(app: &mut App, lines: &Lines) {
    let generation = remote(app).generation();
    let from = lines.received.lock().expect("not poisoned").len();
    app.world_mut().write_message(petritype_bevy::ResetNet);
    let started = Instant::now();
    loop {
        update(app);
        if remote(app).generation() > generation && phase(app) == Phase::Live {
            return;
        }
        if started.elapsed() > PATIENCE {
            let received = lines.received.lock().expect("not poisoned");
            let came: Vec<String> = received[from..]
                .iter()
                .map(|line| line.chars().take(200).collect())
                .collect();
            panic!(
                "the viewer did not reach a new generation after the reset: generation {}, phase \
                 {:?}, sent {:?}, received since {came:#?}",
                remote(app).generation(),
                phase(app),
                lines.methods_sent()
            );
        }
        std::thread::sleep(NAP);
    }
}

// ----- the tests ------------------------------------------------------------------------

/// Goes live, and the mirror holds every token the server's state lists,
/// in every place and port; a step by the stepper moves both alike.
#[test]
fn the_mirror_holds_what_the_servers_state_lists_before_and_after_a_step() {
    let Some(outside) = outside("the_mirror_holds_what_the_servers_state_lists") else {
        return;
    };
    let net = outside.net.clone();
    let (mut app, lines) = live(&outside, &net);
    let state = server_read(&outside, &net, "/execution/state");
    eprintln!(
        "live: runtime {:?}, net {:?}, generation {}, version {}; sent {:?}",
        remote(&app).runtime(),
        remote(&app).net_name(),
        remote(&app).generation(),
        remote(&app).marking_version(),
        lines.methods_sent()
    );
    assert_eq!(remote(&app).marking_version(), state["marking_version"]);
    assert_eq!(remote(&app).generation(), state["generation"]);
    assert_eq!(mirror_tokens(&mut app), server_tokens(&state));

    app.world_mut().resource_mut::<Stepper>().request_fire();
    update(&mut app);
    wait_for(&mut app, "the step", |app| {
        FirePhase::of(app.world().resource::<Stepper>()) == FirePhase::Ready
    });
    let step = lines.last_id("step").expect("a step sent");
    eprintln!("step: {}", said(&lines.answer(&step).expect("answered")));
    // The events of the step may come after its answer: wait until the
    // mirror is at the server's version.
    let after = server_read(&outside, &net, "/execution/state");
    wait_for(&mut app, "the server's version", |app| {
        remote(app).marking_version() == after["marking_version"]
    });
    eprintln!(
        "stepped: version {} to {}, tokens {:?}",
        state["marking_version"],
        after["marking_version"],
        mirror_tokens(&mut app)
    );
    assert_eq!(mirror_tokens(&mut app), server_tokens(&after));
    reset(&mut app, &lines);
    let reset_state = server_read(&outside, &net, "/execution/state");
    assert_eq!(mirror_tokens(&mut app), server_tokens(&reset_state));
}

/// Every read the viewer makes, by the routes it uses: a token, a place's
/// page and a port's, the history, an inner net by its nested id and by its
/// path, the peek, a descent into a subnet and back, a token inside one,
/// `distinct`, `query` and the filter set and cleared. Each answer is said.
#[test]
fn every_read_the_viewer_makes_and_what_the_server_answers() {
    let Some(outside) = outside("every_read_the_viewer_makes") else {
        return;
    };
    let net = outside.net.clone();
    let (mut app, lines) = live(&outside, &net);
    let mut answers: Vec<(String, String)> = Vec::new();
    let mut note = |what: &str, answer: &Result<Value, Value>| {
        eprintln!("{what}: {}", said(answer));
        answers.push((what.to_string(), said(answer)));
    };

    // A token's value, as the inspector asks for the selected one.
    let (place, token) = a_token(&mut app).expect("a token in the net");
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .fetch_token(token);
    wait_for(&mut app, "the token's value", |app| {
        remote(app).token_value(token).is_some()
    });
    let id = lines.last_id("get_token").expect("asked");
    note("get_token", &lines.answer(&id).expect("answered"));

    // A place's page, and the history.
    let name = app
        .world_mut()
        .run_system_once(move |net: NetReader| net.view().place(place).map(|place| place.name))
        .expect("the reader runs")
        .expect("named");
    let answer = ask(
        &mut app,
        &lines,
        "get_place_tokens",
        json!({"place": name, "offset": 0, "limit": 10}),
    );
    note("get_place_tokens", &answer);
    let answer = ask(&mut app, &lines, "get_log", json!({"after": 0, "limit": 5}));
    note("get_log", &answer);

    // The inner nets, when the net has a subnet place.
    let subnet = app
        .world_mut()
        .run_system_once(|net: NetReader| {
            let view = net.view();
            view.places()
                .into_iter()
                .find(|place| matches!(place.kind, petritype_bevy::PlaceKind::Subnet))
                .map(|place| (place.id, place.name.clone(), view.ports(place.id)))
        })
        .expect("the reader runs");
    if let Some((subnet, subnet_name, ports)) = subnet {
        let port = ports.first().map(|&port| {
            app.world_mut()
                .run_system_once(move |net: NetReader| {
                    net.view().place(port).map(|place| place.name)
                })
                .expect("the reader runs")
                .expect("named")
        });
        if let Some(port) = port {
            let answer = ask(
                &mut app,
                &lines,
                "get_place_tokens",
                json!({"place": subnet_name, "port": port, "offset": 0, "limit": 10}),
            );
            note("get_place_tokens of a port", &answer);
        }
        // Its view, by nested id, and its state compared with the server's.
        let view = app
            .world_mut()
            .resource_mut::<RemoteNet>()
            .open_subnet(None, subnet)
            .expect("a view of the subnet");
        wait_for(&mut app, "the subnet's state", |app| {
            remote(app).inner_status(view) == Some(InnerStatus::Live)
        });
        let id = lines.last_id("get_state").expect("asked");
        note(
            "get_state of the subnet",
            &lines.answer(&id).expect("answered"),
        );
        let nested_id = remote(&app)
            .inner_address(view)
            .map(|address| address.nested_id.clone())
            .expect("a nested id");
        let inner = server_read(
            &outside,
            &net,
            &format!("/execution/state?nested_id={nested_id}"),
        );
        let inner_version = remote(&app)
            .inner_net_view(view)
            .map(|net| net.version())
            .expect("the view's net");
        assert_eq!(inner_version, inner["marking_version"]);
        // By path, as a request that names the net so.
        let answer = ask(
            &mut app,
            &lines,
            "get_state",
            json!({"path": [{"place": subnet_name}], "token_limit": 0}),
        );
        note("get_state by path", &answer);
        // The peek, as the inspector asks it.
        app.world_mut().resource_mut::<RemoteNet>().peek(&nested_id);
        wait_for(&mut app, "the peek", |app| {
            remote(app).peek_answer(&nested_id).is_some()
        });
        let id = lines.last_id("get_state").expect("asked");
        note("the peek", &lines.answer(&id).expect("answered"));
        // Down onto the canvas and back.
        assert!(
            app.world_mut()
                .resource_mut::<RemoteNet>()
                .descend_subnet(subnet)
        );
        wait_for(&mut app, "the subnet on the canvas", |app| {
            remote(app).address().is_some() && phase(app) == Phase::Live
        });
        eprintln!(
            "descended: {:?}, {} places",
            remote(&app).breadcrumb(),
            app.world_mut()
                .run_system_once(|net: NetReader| net.view().places().len())
                .expect("the reader runs")
        );
        assert!(app.world_mut().resource_mut::<RemoteNet>().ascend());
        wait_for(&mut app, "the loaded net on the canvas", |app| {
            remote(app).address().is_none() && phase(app) == Phase::Live
        });
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .close_inner(view);
    }

    // The filter's routes: the values of a key, a query, and a projection
    // set and cleared.
    let key = app
        .world_mut()
        .run_system_once(|net: NetReader| {
            net.view()
                .places()
                .into_iter()
                .find_map(|place| place.keys.first().map(|key| key.name.clone()))
        })
        .expect("the reader runs");
    let key = key.unwrap_or_else(|| "name".to_string());
    let answer = ask(&mut app, &lines, "distinct", json!({"key": key}));
    note(&format!("distinct of {key:?}"), &answer);
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .query(&Query::new(), 5);
    wait_for(&mut app, "the query's answer", |app| {
        remote(app).query_answer().is_some()
            || lines
                .last_id("query")
                .is_some_and(|id| lines.answer(&id).is_some())
    });
    let id = lines.last_id("query").expect("asked");
    note("query, everything", &lines.answer(&id).expect("answered"));
    // Projected by the token filter's switch, as the Project button sets it.
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.toggle(&key, "no such value".into());
        filter.projected = true;
    }
    wait_for(&mut app, "the filter's answer", |_| {
        lines
            .last_id("set_filter")
            .is_some_and(|id| lines.answer(&id).is_some())
    });
    let set = lines.last_id("set_filter").expect("asked");
    note("set_filter", &lines.answer(&set).expect("answered"));
    idle(&mut app, 50);
    eprintln!(
        "projected: {}, tokens shown {:?}",
        remote(&app).is_projected(),
        mirror_tokens(&mut app)
    );
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.clear();
        filter.projected = false;
    }
    wait_for(&mut app, "the clear's answer", |_| {
        lines
            .last_id("set_filter")
            .is_some_and(|id| id != set && lines.answer(&id).is_some())
    });
    let id = lines.last_id("set_filter").expect("asked");
    note("set_filter, cleared", &lines.answer(&id).expect("answered"));
    idle(&mut app, 50);
    assert_eq!(phase(&app), Phase::Live);
    // Every token shown again, as the server lists them.
    let state = server_read(&outside, &net, "/execution/state");
    wait_for(&mut app, "every token shown again", |app| {
        mirror_tokens(app) == server_tokens(&state)
    });
    eprintln!("sent, in order: {:?}", lines.methods_sent());
    let refused: Vec<_> = answers
        .iter()
        .filter(|(_, answer)| answer.starts_with("error"))
        .collect();
    eprintln!("refused: {refused:?}");
}

/// What the controls send: a token inside a subnet after a step, Start and
/// Stop by the run mode, a press of a control the net does not declare,
/// `switch_on` and `switch_off`, which a token of scope `operate` may or
/// may not be allowed, and Reset. Each answer is said.
#[test]
fn the_controls_and_what_the_operate_scope_is_answered() {
    let Some(outside) = outside("the_controls_and_what_the_operate_scope_is_answered") else {
        return;
    };
    let net = outside.net.clone();
    let (mut app, lines) = live(&outside, &net);
    let state = server_read(&outside, &net, "/execution/state");

    // A step, then a token inside the first subnet place, if the step put
    // one there.
    app.world_mut().resource_mut::<Stepper>().request_fire();
    update(&mut app);
    wait_for(&mut app, "the step", |app| {
        FirePhase::of(app.world().resource::<Stepper>()) == FirePhase::Ready
    });
    let subnet = app
        .world_mut()
        .run_system_once(|net: NetReader| {
            net.view()
                .places()
                .into_iter()
                .find(|place| matches!(place.kind, petritype_bevy::PlaceKind::Subnet))
                .map(|place| place.id)
        })
        .expect("the reader runs");
    if let Some(subnet) = subnet {
        let view = app
            .world_mut()
            .resource_mut::<RemoteNet>()
            .open_subnet(None, subnet)
            .expect("a view of the subnet");
        wait_for(&mut app, "the subnet's state", |app| {
            remote(app).inner_status(view) == Some(InnerStatus::Live)
        });
        let inside = remote(&app).inner_net_view(view).and_then(|net| {
            net.places()
                .into_iter()
                .find_map(|place| net.tokens(place.id).first().copied())
        });
        if let Some(token) = inside {
            app.world_mut()
                .resource_mut::<RemoteNet>()
                .fetch_inner_token(view, token);
            wait_for(&mut app, "the token inside's value", |_| {
                lines
                    .last_id("get_token")
                    .is_some_and(|id| lines.answer(&id).is_some())
            });
            let id = lines.last_id("get_token").expect("asked");
            eprintln!(
                "get_token inside the subnet: {}",
                said(&lines.answer(&id).expect("answered"))
            );
        } else {
            eprintln!("the step put no token inside the first subnet place");
        }
        app.world_mut()
            .resource_mut::<RemoteNet>()
            .close_inner(view);
    }

    // Start and Stop, by the run mode as the Activate button sets it.
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    wait_for(&mut app, "the answer to start", |_| {
        lines
            .last_id("start")
            .is_some_and(|id| lines.answer(&id).is_some())
    });
    let start = lines
        .answer(&lines.last_id("start").expect("sent"))
        .expect("answered");
    eprintln!("start: {}", said(&start));
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
    idle(&mut app, 30);
    match lines.last_id("stop") {
        Some(id) => {
            wait_for(&mut app, "the answer to stop", |_| {
                lines.answer(&id).is_some()
            });
            eprintln!("stop: {}", said(&lines.answer(&id).expect("answered")));
        }
        None => eprintln!("stop: not sent, the net had stopped running by itself"),
    }

    // A press of a control the net does not declare.
    let answer = ask(
        &mut app,
        &lines,
        "press",
        json!({"control": "a control no net declares"}),
    );
    eprintln!("press of an undeclared control: {}", said(&answer));

    // Switch on and off: the first transition, switched on already,
    // switched on again; and only if that is allowed, off and on again.
    let transition = state["topology"]["transitions"][0]["name"]
        .as_str()
        .expect("a transition")
        .to_string();
    let switch_on = ask(
        &mut app,
        &lines,
        "switch_on",
        json!({"transition": transition}),
    );
    eprintln!("switch_on {transition:?}: {}", said(&switch_on));
    if switch_on.is_ok() {
        let switch_off = ask(
            &mut app,
            &lines,
            "switch_off",
            json!({"transition": transition}),
        );
        eprintln!("switch_off {transition:?}: {}", said(&switch_off));
        let again = ask(
            &mut app,
            &lines,
            "switch_on",
            json!({"transition": transition}),
        );
        eprintln!("switch_on {transition:?} again: {}", said(&again));
    }
    assert_eq!(
        phase(&app),
        Phase::Live,
        "a refusal is that request's alone"
    );

    reset(&mut app, &lines);
    let after = server_read(&outside, &net, "/execution/state");
    eprintln!(
        "reset: generation {}, running {}, sent {:?}",
        after["generation"],
        after["running"],
        lines.methods_sent()
    );
    assert_eq!(after["running"], false);
    assert_eq!(mirror_tokens(&mut app), server_tokens(&after));
}

/// A net whose step outlasts the server's bound: the step is answered
/// `timeout`, is not sent again, the status says the net is busy from then
/// until the firing lands, whatever heartbeats the worker sends while the
/// transition function runs, and the firing lands later. A read five
/// seconds into the firing, before the bound, is answered at once by a
/// Python net. Every notification is said with its time, so that what ends
/// the busy words is seen. Skips without `PETRITYPE_OUTSIDE_SLOW_NET`.
#[test]
fn a_step_that_outlasts_the_servers_bound() {
    let Some(outside) = outside("a_step_that_outlasts_the_servers_bound") else {
        return;
    };
    let Some(net) = outside.slow.clone() else {
        eprintln!(
            "skipping a_step_that_outlasts_the_servers_bound: set PETRITYPE_OUTSIDE_SLOW_NET"
        );
        return;
    };
    let (mut app, lines) = live(&outside, &net);
    // From its start, so that its transition is enabled.
    reset(&mut app, &lines);
    let version = remote(&app).marking_version();
    let started = Instant::now();
    let from = lines.received.lock().expect("not poisoned").len();
    app.world_mut().resource_mut::<Stepper>().request_fire();
    let mut changes: Vec<String> = Vec::new();
    let mut came: Vec<String> = Vec::new();
    let mut last = String::new();
    let mut seen = from;
    let mut read_in_the_firing = None;
    // When the busy words came and went, and when the firing landed, in
    // seconds since the step.
    let (mut busy_from, mut busy_to, mut landed) = (None, None, None);
    loop {
        update(&mut app);
        let at = started.elapsed().as_secs_f64();
        let busy = remote(&app).busy().is_some();
        if busy && busy_from.is_none() {
            busy_from = Some(at);
        }
        if !busy && busy_from.is_some() && busy_to.is_none() {
            busy_to = Some(at);
        }
        if remote(&app).marking_version() > version + 1 && landed.is_none() {
            landed = Some(at);
        }
        let now = format!(
            "{} | stepper {:?} | version {}",
            remote(&app).status(),
            FirePhase::of(app.world().resource::<Stepper>()),
            remote(&app).marking_version()
        );
        if now != last {
            changes.push(format!("{:5.1} s  {now}", started.elapsed().as_secs_f64()));
            last = now;
        }
        {
            let received = lines.received.lock().expect("not poisoned");
            for line in &received[seen..] {
                let line: Value = serde_json::from_str(line).expect("a JSON line");
                let what = match line["method"].as_str() {
                    Some(method) => format!("{method} {}", line["params"]["marking_version"]),
                    None => format!("the answer to {}", line["id"]),
                };
                came.push(format!("{:5.1} s  {what}", started.elapsed().as_secs_f64()));
            }
            seen = received.len();
        }
        // A read five seconds into the firing.
        if started.elapsed() > Duration::from_secs(5) && read_in_the_firing.is_none() {
            let asked_at = Instant::now();
            let answer = ask(&mut app, &lines, "get_state", json!({"token_limit": 0}));
            read_in_the_firing = Some(format!(
                "{} after {} ms",
                said(&answer),
                asked_at.elapsed().as_millis()
            ));
        }
        if remote(&app).marking_version() > version + 1 && remote(&app).busy().is_none() {
            break;
        }
        assert!(
            started.elapsed() < PATIENCE && !matches!(phase(&app), Phase::Closed(_)),
            "the firing did not land: {changes:#?}"
        );
        std::thread::sleep(NAP);
    }
    let steps = lines
        .methods_sent()
        .iter()
        .filter(|method| *method == "step")
        .count();
    let step = lines.last_id("step").expect("sent");
    eprintln!(
        "step answered: {}",
        said(&lines.answer(&step).expect("answered"))
    );
    eprintln!("steps sent: {steps}");
    eprintln!("a read five seconds into the firing: {read_in_the_firing:?}");
    eprintln!("the status, as it changed:\n  {}", changes.join("\n  "));
    eprintln!("what came, as it came:\n  {}", came.join("\n  "));
    eprintln!(
        "the busy words: from {busy_from:?} s to {busy_to:?} s; the firing landed at {landed:?} s"
    );
    assert_eq!(steps, 1, "the step is sent once");
    assert_eq!(remote(&app).status(), "live");
    // The words came with the `timeout`, and went with the landing, not
    // with a heartbeat in the firing.
    let (Some(_), Some(to), Some(landed)) = (busy_from, busy_to, landed) else {
        panic!("the busy words or the landing were not seen: {changes:#?}");
    };
    assert!(
        to >= landed - 1.0,
        "the words went before the landing: {changes:#?}"
    );
    reset(&mut app, &lines);
}

/// A net the server does not hold, and a token it refuses: the connection
/// closes, in these words.
#[test]
fn a_net_the_server_does_not_hold_and_a_token_it_refuses() {
    let Some(outside) = outside("a_net_the_server_does_not_hold_and_a_token_it_refuses") else {
        return;
    };
    let until_closed = |mut app: App| -> String {
        let started = Instant::now();
        loop {
            update(&mut app);
            if let Phase::Closed(reason) = phase(&app) {
                return reason;
            }
            assert!(started.elapsed() < PATIENCE, "never closed");
            std::thread::sleep(NAP);
        }
    };
    let (app, _) = app_on(
        &outside,
        "00000000-0000-4000-8000-000000000000",
        &outside.token,
    );
    eprintln!(
        "a net the server does not hold: closed: {}",
        until_closed(app)
    );
    let (app, _) = app_on(&outside, &outside.net, "petri_pat_not_a_token_of_anyone");
    eprintln!("a token the server refuses: closed: {}", until_closed(app));
}

/// The place of the net shown named `name`, a port by `subnet place/port`.
fn place_named(app: &mut App, name: &str) -> Option<PlaceId> {
    let name = name.to_string();
    app.world_mut()
        .run_system_once(move |net: NetReader| {
            let view = net.view();
            let places = view.places();
            places
                .iter()
                .find(|place| {
                    let full = match place.kind {
                        petritype_bevy::PlaceKind::Port(subnet) => format!(
                            "{}/{}",
                            places
                                .iter()
                                .find(|other| other.id == subnet)
                                .map(|other| other.name.as_str())
                                .unwrap_or("?"),
                            place.name
                        ),
                        _ => place.name.clone(),
                    };
                    full == name
                })
                .map(|place| place.id)
        })
        .expect("the reader runs")
}

/// A place's count and the ids the mirror lists in it.
fn count_and_ids(app: &mut App, place: PlaceId) -> (usize, Vec<String>) {
    app.world_mut()
        .run_system_once(move |net: NetReader| {
            let view = net.view();
            (
                view.count(place),
                view.tokens(place)
                    .into_iter()
                    .map(|token| token.get().to_string())
                    .collect(),
            )
        })
        .expect("the reader runs")
}

/// A count as the server's state gives it, a port by `subnet place/port`.
fn server_count(state: &Value, name: &str) -> u64 {
    let place = match name.split_once('/') {
        Some((subnet, port)) => &state["marking"]["places"][subnet]["ports"][port],
        None => &state["marking"]["places"][name],
    };
    place["count"].as_u64().expect("a count")
}

/// Steps once through the stepper, as `Right` does, and waits until the
/// step is answered and the mirror is at the server's version.
#[track_caller]
fn step_once(app: &mut App, lines: &Lines, outside: &Outside, net: &str) -> String {
    let before = lines.last_id("step");
    app.world_mut().resource_mut::<Stepper>().request_fire();
    let mut answer = None;
    wait_for(app, "the step's answer", |_| {
        let id = lines.last_id("step");
        if id != before
            && let Some(id) = id
        {
            answer = lines.answer(&id);
        }
        answer.is_some()
    });
    let state = server_read(outside, net, "/execution/state?token_limit=0");
    wait_for(app, "the mirror at the server's version", |app| {
        remote(app).marking_version() == state["marking_version"]
            && FirePhase::of(app.world().resource::<Stepper>()) == FirePhase::Ready
    });
    said(&answer.expect("answered"))
}

/// A Rust net that answers nothing while a transition function runs within
/// a call (`PETRITYPE_OUTSIDE_SILENT_NET`): the step is answered `timeout`
/// at the server's bound of 15 s and never sent again; the busy words hold
/// from then until the landing, whatever heartbeat comes in the firing; a
/// read asked by hand three seconds in goes at once and waits out the
/// bound; and the viewer asks nothing of its own while busy but what it
/// owes, each no sooner than five seconds after its refusal. Every line
/// sent and heard is said with its time. Then a reset through the viewer:
/// whether the marking version starts over, and that the viewer follows the
/// new generation.
#[test]
fn a_silent_net_while_its_transition_function_runs() {
    let Some(outside) = outside("a_silent_net_while_its_body_runs") else {
        return;
    };
    let Some(net) = outside.silent.clone() else {
        eprintln!("skipping a_silent_net_while_its_body_runs: set PETRITYPE_OUTSIDE_SILENT_NET");
        return;
    };
    let opened = Instant::now();
    let (mut app, lines) = live(&outside, &net);
    // From its start, whatever a test before left.
    reset(&mut app, &lines);
    eprintln!("live in {} ms", opened.elapsed().as_millis());
    let version = remote(&app).marking_version();
    let started = Instant::now();
    let mut seen_sent = lines.sent.lock().expect("not poisoned").len();
    let mut seen_received = lines.received.lock().expect("not poisoned").len();
    app.world_mut().resource_mut::<Stepper>().request_fire();
    let mut changes: Vec<String> = Vec::new();
    let mut traffic: Vec<String> = Vec::new();
    let mut heartbeats: Vec<String> = Vec::new();
    // Every request sent: when, its method and its id.
    let mut sent: Vec<(f64, String, String)> = Vec::new();
    let mut last = String::new();
    let (mut busy_from, mut busy_to, mut landed) = (None, None, None);
    let mut by_hand: Option<String> = None;
    // When each refusal of a busy net came.
    let mut refusals: Vec<f64> = Vec::new();
    loop {
        update(&mut app);
        let at = started.elapsed().as_secs_f64();
        let busy = remote(&app).busy().is_some();
        if busy && busy_from.is_none() {
            busy_from = Some(at);
        }
        if !busy && busy_from.is_some() && busy_to.is_none() {
            busy_to = Some(at);
        }
        if remote(&app).marking_version() > version && landed.is_none() {
            landed = Some(at);
        }
        let now = format!(
            "{} | stepper {:?} | running {} | version {}",
            remote(&app).status(),
            FirePhase::of(app.world().resource::<Stepper>()),
            remote(&app).running(),
            remote(&app).marking_version()
        );
        if now != last {
            changes.push(format!("{at:5.1} s  {now}"));
            last = now;
        }
        {
            let lines_sent = lines.sent.lock().expect("not poisoned");
            for line in &lines_sent[seen_sent..] {
                let line: Value = serde_json::from_str(line).expect("a JSON line");
                let method = line["method"].as_str().unwrap_or("?").to_string();
                let id = line["id"].as_str().unwrap_or("?").to_string();
                traffic.push(format!("{at:5.1} s  sent {method} ({id})"));
                sent.push((at, method, id));
            }
            seen_sent = lines_sent.len();
        }
        {
            let received = lines.received.lock().expect("not poisoned");
            for line in &received[seen_received..] {
                let line: Value = serde_json::from_str(line).expect("a JSON line");
                match line["method"].as_str() {
                    Some("heartbeat") => heartbeats.push(format!(
                        "{at:5.1} s  heartbeat: step_started_at {}, executing_transition {}, \
                         running {}, version {}; the busy words {}",
                        if line["params"]["step_started_at"].is_null() {
                            "absent"
                        } else {
                            "present"
                        },
                        line["params"]["executing_transition"],
                        line["params"]["running"],
                        line["params"]["marking_version"],
                        if busy { "held" } else { "not shown" }
                    )),
                    Some(method) => traffic.push(format!(
                        "{at:5.1} s  heard {method} {}",
                        line["params"]["marking_version"]
                    )),
                    None => {
                        let answer = match line.get("error") {
                            Some(error) => Err(error.clone()),
                            None => Ok(line["result"].clone()),
                        };
                        if let Err(error) = &answer
                            && matches!(error["code"].as_str(), Some("timeout" | "net_busy"))
                        {
                            refusals.push(at);
                        }
                        traffic.push(format!(
                            "{at:5.1} s  answer to {}: {}",
                            line["id"],
                            said(&answer)
                        ));
                    }
                }
            }
            seen_received = received.len();
        }
        // A read asked by hand three seconds into the firing.
        if at > 3.0 && by_hand.is_none() {
            by_hand = Some(
                app.world_mut()
                    .resource_mut::<RemoteNet>()
                    .request("get_state", json!({"token_limit": 0}))
                    .expect("sent"),
            );
        }
        let hand_answered = by_hand
            .as_ref()
            .is_some_and(|id| lines.answer(id).is_some());
        if landed.is_some() && !busy && hand_answered {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120)
                && !matches!(phase(&app), Phase::Closed(_)),
            "the firing did not land: {changes:#?}"
        );
        std::thread::sleep(NAP);
    }
    let steps = sent
        .iter()
        .filter(|(_, method, _)| method == "step")
        .count();
    let step = lines.last_id("step").expect("sent");
    let step_answer = said(&lines.answer(&step).expect("answered"));
    let hand = by_hand.expect("asked");
    let hand_sent = sent
        .iter()
        .find(|(_, _, id)| *id == hand)
        .map(|(at, _, _)| *at);
    // The reads the viewer made of its own while the words said busy.
    let reads = [
        "get_state",
        "get_token",
        "get_place_tokens",
        "distinct",
        "query",
        "get_log",
    ];
    let (from, to) = (busy_from.unwrap_or(f64::MAX), busy_to.unwrap_or(f64::MAX));
    let own: Vec<&(f64, String, String)> = sent
        .iter()
        .filter(|(at, method, id)| {
            *at >= from && *at < to && reads.contains(&method.as_str()) && *id != hand
        })
        .collect();
    eprintln!("step answered: {step_answer}; steps sent: {steps}");
    eprintln!(
        "a read by hand, sent at {hand_sent:?} s: {}",
        said(&lines.answer(&hand).expect("answered"))
    );
    eprintln!("the status, as it changed:\n  {}", changes.join("\n  "));
    eprintln!(
        "what was sent and heard, as it came:\n  {}",
        traffic.join("\n  ")
    );
    eprintln!("heartbeats:\n  {}", heartbeats.join("\n  "));
    eprintln!(
        "the busy words: from {busy_from:?} s to {busy_to:?} s; the firing landed at {landed:?} s"
    );
    // Each, and the wait since the last refusal before it: what the viewer
    // owes is asked again no sooner than five seconds after its refusal.
    let waits: Vec<(f64, &str, f64)> = own
        .iter()
        .map(|(at, method, _)| {
            let last = refusals
                .iter()
                .copied()
                .filter(|refused| refused < at)
                .fold(f64::NEG_INFINITY, f64::max);
            (*at, method.as_str(), at - last)
        })
        .collect();
    eprintln!(
        "reads of the viewer's own while busy, with the wait since the last refusal: {waits:?}"
    );
    assert_eq!(steps, 1, "the step is sent once");
    assert!(
        step_answer.starts_with("error timeout"),
        "the step: {step_answer}"
    );
    for (at, method, waited) in &waits {
        assert!(
            *waited >= 4.9,
            "{method} at {at:.1} s, only {waited:.1} s after a refusal: no read of its own while \
             busy but what it owes, five seconds after its refusal"
        );
    }
    let (Some(_), Some(to), Some(landed)) = (busy_from, busy_to, landed) else {
        panic!("the busy words or the landing were not seen: {changes:#?}");
    };
    assert!(
        to >= landed - 1.0,
        "the words went before the landing: {changes:#?}"
    );
    let state = server_read(&outside, &net, "/execution/state");
    assert_eq!(remote(&app).marking_version(), state["marking_version"]);
    assert_eq!(mirror_tokens(&mut app), server_tokens(&state));

    // A reset through the viewer.
    let (generation, version) = (remote(&app).generation(), remote(&app).marking_version());
    reset(&mut app, &lines);
    let after = server_read(&outside, &net, "/execution/state");
    eprintln!(
        "reset: generation {generation} to {}, marking version {version} to {} (the server's: \
         generation {}, version {})",
        remote(&app).generation(),
        remote(&app).marking_version(),
        after["generation"],
        after["marking_version"]
    );
    assert_eq!(remote(&app).generation(), after["generation"]);
    assert_eq!(remote(&app).marking_version(), after["marking_version"]);
    assert_eq!(mirror_tokens(&mut app), server_tokens(&after));
}

/// The same silent net started by the run mode, as Activate does, and
/// stopped early in its second firing: the `start` is answered only at the
/// first landing; the `stop`, sent further than the server's bound from the
/// next landing, is answered `timeout` and takes at that landing. Every line
/// heard, heartbeats among them, is said with its time, and when the viewer
/// came to say the net stopped. Skips without `PETRITYPE_OUTSIDE_SILENT_NET`.
#[test]
fn a_silent_net_started_and_stopped() {
    let Some(outside) = outside("a_silent_net_started_and_stopped") else {
        return;
    };
    let Some(net) = outside.silent.clone() else {
        eprintln!("skipping a_silent_net_started_and_stopped: set PETRITYPE_OUTSIDE_SILENT_NET");
        return;
    };
    let (mut app, lines) = live(&outside, &net);
    // From its start, whatever a test before left.
    reset(&mut app, &lines);
    let started = Instant::now();
    let mut seen_received = lines.received.lock().expect("not poisoned").len();
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    let mut heard: Vec<String> = Vec::new();
    let mut changes: Vec<String> = Vec::new();
    let mut last = String::new();
    let (mut start_answered, mut stop_sent, mut stop_answered, mut landed, mut stopped) =
        (None, None, None, None, None);
    let mut version = None;
    loop {
        update(&mut app);
        let at = started.elapsed().as_secs_f64();
        {
            let received = lines.received.lock().expect("not poisoned");
            for line in &received[seen_received..] {
                let line: Value = serde_json::from_str(line).expect("a JSON line");
                let params = &line["params"];
                heard.push(match line["method"].as_str() {
                    Some(method) => format!(
                        "{at:5.1} s  {method}: running {}, version {}{}",
                        params["running"],
                        params["marking_version"],
                        match params["executing_transition"].as_str() {
                            Some(name) => format!(", executing {name}"),
                            None => String::new(),
                        }
                    ),
                    None => {
                        let answer = match line.get("error") {
                            Some(error) => Err(error.clone()),
                            None => Ok(line["result"].clone()),
                        };
                        format!(
                            "{at:5.1} s  the answer to {}: {}",
                            line["id"],
                            said(&answer)
                        )
                    }
                });
            }
            seen_received = received.len();
        }
        let now = format!(
            "{} | running {} | version {}",
            remote(&app).status(),
            remote(&app).running(),
            remote(&app).marking_version()
        );
        if now != last {
            changes.push(format!("{at:5.1} s  {now}"));
            last = now;
        }
        if start_answered.is_none()
            && lines
                .last_id("start")
                .is_some_and(|id| lines.answer(&id).is_some())
        {
            start_answered = Some(at);
            version = Some(remote(&app).marking_version());
        }
        // Stop, three seconds into the second firing.
        if let Some(answered) = start_answered
            && stop_sent.is_none()
            && at > answered + 3.0
        {
            *app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
            stop_sent = Some(at);
        }
        if stop_answered.is_none()
            && lines
                .last_id("stop")
                .is_some_and(|id| lines.answer(&id).is_some())
        {
            stop_answered = Some(at);
        }
        if let Some(version) = version
            && landed.is_none()
            && stop_sent.is_some()
            && remote(&app).marking_version() > version
        {
            landed = Some(at);
        }
        if landed.is_some() && stopped.is_none() && !remote(&app).running() {
            stopped = Some(at);
        }
        if stopped.is_some() && stop_answered.is_some() {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(170)
                && !matches!(phase(&app), Phase::Closed(_)),
            "the net did not come to a stop in the viewer: {changes:#?}\n{heard:#?}"
        );
        std::thread::sleep(NAP);
    }
    let answer = |method: &str| {
        lines
            .last_id(method)
            .and_then(|id| lines.answer(&id))
            .map(|answer| said(&answer))
    };
    eprintln!(
        "start answered at {start_answered:?} s: {:?}",
        answer("start")
    );
    eprintln!(
        "stop sent at {stop_sent:?} s, answered at {stop_answered:?} s: {:?}",
        answer("stop")
    );
    eprintln!("the next firing landed at {landed:?} s; the viewer said stopped at {stopped:?} s");
    eprintln!("the status, as it changed:\n  {}", changes.join("\n  "));
    eprintln!("heard, as it came:\n  {}", heard.join("\n  "));
    let methods = lines.methods_sent();
    assert_eq!(
        methods.iter().filter(|method| *method == "start").count(),
        1
    );
    assert_eq!(methods.iter().filter(|method| *method == "stop").count(), 1);
    let state = server_read(&outside, &net, "/execution/state");
    assert_eq!(state["running"], false);
    assert_eq!(remote(&app).marking_version(), state["marking_version"]);
    reset(&mut app, &lines);
}

/// The rows of tokens the inspector lists for a place, the rest counted
/// (`inspector.rs`).
const INSPECTOR_ROWS: usize = 50;

/// Whether the mirror agrees with a state of the server's, as DESIGN §4.3
/// has it hold a crowded place: the oldest tokens known, those produced
/// since known at the back, and those between unknown until a page. So for
/// every place: the same count; the same first tokens, as many as the
/// inspector lists and both hold; and every token both list in the same
/// order.
fn mirror_agrees(app: &mut App, state: &Value) -> Result<(), String> {
    let mirror = mirror_tokens(app);
    for (name, ids) in server_tokens(state) {
        let Some((_, held)) = mirror.iter().find(|(other, _)| *other == name) else {
            return Err(format!("{name} is not in the mirror"));
        };
        let rows = INSPECTOR_ROWS.min(ids.len()).min(held.len());
        if held[..rows] != ids[..rows] {
            return Err(format!(
                "{name}: the mirror's first {rows} from {:?}, the server's from {:?}",
                held.first(),
                ids.first()
            ));
        }
        let shared_held: Vec<&String> = held.iter().filter(|id| ids.contains(id)).collect();
        let shared_listed: Vec<&String> = ids.iter().filter(|id| held.contains(id)).collect();
        if shared_held != shared_listed {
            return Err(format!("{name}: the tokens both list are in another order"));
        }
        let place = place_named(app, &name).ok_or_else(|| format!("no place {name}"))?;
        let (count, _) = count_and_ids(app, place);
        if count as u64 != server_count(state, &name) {
            return Err(format!(
                "{name}: the mirror counts {count}, the server {}",
                server_count(state, &name)
            ));
        }
    }
    Ok(())
}

/// A Rust net with a place holding more tokens than a state lists
/// (`PETRITYPE_OUTSIDE_RICH_NET`): the mirror holds the front of `Parcels`
/// and its whole count; its pages through the viewer, from the front to past
/// the end, with `has_more`; the values of both keys, a query, and a
/// projection set and cleared; both controls pressed; and, with
/// `PETRITYPE_OUTSIDE_INJECT` set to `1`, one `inject` sent straight to the
/// server, with its status and the names of its answer's fields, the viewer
/// following it. Then a reset, and the marking version before and after it.
#[test]
fn a_rich_net_paged_to_its_ends_its_keys_controls_and_one_inject() {
    let Some(outside) = outside("a_rich_net_paged_to_its_ends") else {
        return;
    };
    let Some(net) = outside.rich.clone() else {
        eprintln!("skipping a_rich_net_paged_to_its_ends: set PETRITYPE_OUTSIDE_RICH_NET");
        return;
    };
    let opened = Instant::now();
    let (mut app, lines) = live(&outside, &net);
    // From its start, whatever a test before left.
    reset(&mut app, &lines);
    eprintln!("live in {} ms", opened.elapsed().as_millis());
    let state = server_read(&outside, &net, "/execution/state");
    assert_eq!(mirror_agrees(&mut app, &state), Ok(()));
    let parcels = place_named(&mut app, "Parcels").expect("a place Parcels");
    let (count, listed) = count_and_ids(&mut app, parcels);
    eprintln!(
        "Parcels: count {count}, {} listed, from {:?} to {:?}; the server's count {}",
        listed.len(),
        listed.first(),
        listed.last(),
        server_count(&state, "Parcels")
    );
    assert_eq!(count as u64, server_count(&state, "Parcels"));
    assert!(
        listed.len() < count,
        "the state lists fewer than the place holds"
    );

    // Its pages through the viewer, to past the end.
    let mut all: Vec<String> = Vec::new();
    for offset in [0, 200, 400, count] {
        let answer = ask(
            &mut app,
            &lines,
            "get_place_tokens",
            json!({"place": "Parcels", "offset": offset, "limit": 200}),
        )
        .unwrap_or_else(|error| panic!("a page at {offset}: {error}"));
        let ids: Vec<String> = answer["tokens"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|token| token["id"].as_str().map(str::to_string))
            .collect();
        eprintln!(
            "page at {offset}: fields {}, {} tokens, from {:?} to {:?}, has_more {}, count {}",
            fields_of(&answer),
            ids.len(),
            ids.first(),
            ids.last(),
            answer["has_more"],
            answer["count"]
        );
        let expected = count.saturating_sub(offset).min(200);
        assert_eq!(ids.len(), expected, "the page at {offset}");
        assert_eq!(
            answer["has_more"],
            offset + ids.len() < count,
            "has_more at {offset}"
        );
        if offset == 0 {
            assert_eq!(ids, listed, "the first page is what the mirror lists");
        }
        all.extend(ids);
    }
    let distinct: std::collections::BTreeSet<&String> = all.iter().collect();
    assert_eq!(
        (all.len(), distinct.len()),
        (count, count),
        "every token once"
    );
    let port = ask(
        &mut app,
        &lines,
        "get_place_tokens",
        json!({"place": "Depot", "port": "Shelf", "offset": 0, "limit": 200}),
    );
    eprintln!("a port's page: {}", said(&port));

    // The keys: the values of each, a query, a projection set and cleared.
    for key in ["region", "size"] {
        let answer = ask(&mut app, &lines, "distinct", json!({"key": key}));
        eprintln!("distinct {key}: {}", said(&answer));
    }
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .query(&Query::from(Filter::equal("region", "north")), 3);
    wait_for(&mut app, "the query's answer", |_| {
        lines
            .last_id("query")
            .is_some_and(|id| lines.answer(&id).is_some())
    });
    let id = lines.last_id("query").expect("asked");
    eprintln!(
        "query region north: {}",
        said(&lines.answer(&id).expect("answered"))
    );
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.toggle("region", "north".into());
        filter.projected = true;
    }
    wait_for(&mut app, "the filter's answer", |_| {
        lines
            .last_id("set_filter")
            .is_some_and(|id| lines.answer(&id).is_some())
    });
    let set = lines.last_id("set_filter").expect("asked");
    let params = lines
        .sent
        .lock()
        .expect("not poisoned")
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|line| line["id"] == set.as_str())
        .map(|line| line["params"].to_string());
    eprintln!(
        "set_filter {params:?}: {}",
        said(&lines.answer(&set).expect("answered"))
    );
    wait_for(&mut app, "the projected count", |app| {
        app.world_mut()
            .run_system_once(move |net: NetReader| net.view().projected_matching(parcels))
            .expect("the reader runs")
            .is_some()
    });
    let projected = app
        .world_mut()
        .run_system_once(move |net: NetReader| net.view().projected_matching(parcels))
        .expect("the reader runs");
    eprintln!("projected: Parcels {projected:?} of {count} match");
    {
        let mut filter = app.world_mut().resource_mut::<TokenFilter>();
        filter.clear();
        filter.projected = false;
    }
    wait_for(&mut app, "the clear's answer", |_| {
        lines
            .last_id("set_filter")
            .is_some_and(|id| id != set && lines.answer(&id).is_some())
    });
    let state = server_read(&outside, &net, "/execution/state");
    wait_for(&mut app, "every token shown again", |app| {
        mirror_agrees(app, &state).is_ok()
    });

    // Both controls pressed, the viewer following each.
    for control in ["add-parcel", "sort-one"] {
        let answer = ask(&mut app, &lines, "press", json!({"control": control}));
        let state = server_read(&outside, &net, "/execution/state");
        wait_for(&mut app, "the mirror after the press", |app| {
            remote(app).marking_version() == state["marking_version"]
                && mirror_agrees(app, &state).is_ok()
        });
        eprintln!(
            "press {control}: {}; Parcels {}, Sorted {}",
            said(&answer),
            server_count(&state, "Parcels"),
            server_count(&state, "Sorted")
        );
    }

    // One inject, straight to the server, of a parcel shaped as the
    // server's own value of the oldest in `Parcels`, only when
    // `PETRITYPE_OUTSIDE_INJECT` is `1`: a server's owner allows it or not.
    if std::env::var("PETRITYPE_OUTSIDE_INJECT").is_ok_and(|value| value == "1") {
        let state = server_read(&outside, &net, "/execution/state");
        let oldest = state["marking"]["places"]["Parcels"]["tokens"][0]["id"]
            .as_str()
            .expect("a parcel")
            .to_string();
        let mut parcel = server_read(&outside, &net, &format!("/tokens/{oldest}"))["value"].clone();
        parcel["id"] = json!(9000);
        let before = server_count(&state, "Parcels");
        let (status, answer) = server_post(
            &outside,
            &net,
            "/inject",
            &json!({"place": "Parcels", "token": parcel}),
        );
        eprintln!(
            "inject, straight to the server: status {status}, fields {}, the answer {}",
            fields_of(&answer),
            answer.to_string().chars().take(300).collect::<String>()
        );
        let state = server_read(&outside, &net, "/execution/state");
        wait_for(&mut app, "the mirror after the inject", |app| {
            remote(app).marking_version() == state["marking_version"]
        });
        let (count, _) = count_and_ids(&mut app, parcels);
        eprintln!(
            "after the inject: Parcels {before} to {} on the server, {count} in the mirror",
            server_count(&state, "Parcels")
        );
        assert_eq!(count as u64, server_count(&state, "Parcels"));
    } else {
        eprintln!("inject: not sent; set PETRITYPE_OUTSIDE_INJECT=1 to send one");
    }

    // A reset through the viewer.
    let (generation, version) = (remote(&app).generation(), remote(&app).marking_version());
    reset(&mut app, &lines);
    let after = server_read(&outside, &net, "/execution/state");
    eprintln!(
        "reset: generation {generation} to {}, marking version {version} to {} (the server's: \
         generation {}, version {})",
        remote(&app).generation(),
        remote(&app).marking_version(),
        after["generation"],
        after["marking_version"]
    );
    assert_eq!(remote(&app).marking_version(), after["marking_version"]);
    assert_eq!(mirror_agrees(&mut app, &after), Ok(()));
    let refused: Vec<String> = lines
        .received
        .lock()
        .expect("not poisoned")
        .iter()
        .filter(|line| line.contains("\"error\""))
        .map(|line| line.chars().take(200).collect())
        .collect();
    eprintln!("refused: {refused:?}");
}

/// The same Rust net run to its end, the viewer paging what it was not
/// listed and agreeing with the server; then a parcel added, sorted, and
/// shipped into the subnet place through its dock, the inner net read by
/// its nested id and by its path, `Stack` stepped inside, and a token
/// inside read by its nested id. Then a reset.
#[test]
fn a_rich_net_run_to_its_end_and_a_parcel_into_its_subnet() {
    let Some(outside) = outside("a_rich_net_run_to_its_end") else {
        return;
    };
    let Some(net) = outside.rich.clone() else {
        eprintln!("skipping a_rich_net_run_to_its_end: set PETRITYPE_OUTSIDE_RICH_NET");
        return;
    };
    let (mut app, lines) = live(&outside, &net);
    // From its start, whatever a test before left.
    reset(&mut app, &lines);
    let from = lines.sent.lock().expect("not poisoned").len();
    let started = Instant::now();
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Activate;
    let mut ran = false;
    wait_for(&mut app, "the run to its end", |app| {
        ran |= remote(app).running();
        let state = server_read(&outside, &net, "/execution/state?token_limit=0");
        state["running"] == false
            && server_count(&state, "Parcels") == 0
            && server_count(&state, "Sorted") == 0
            && lines
                .last_id("start")
                .is_some_and(|id| lines.answer(&id).is_some())
            && remote(app).marking_version() == state["marking_version"]
            && !remote(app).running()
    });
    *app.world_mut().resource_mut::<RunMode>() = RunMode::Idle;
    idle(&mut app, 30);
    let pages: Vec<String> = lines.sent.lock().expect("not poisoned")[from..]
        .iter()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["method"] != "heartbeat")
        .map(|line| {
            format!(
                "{} {}",
                line["method"].as_str().unwrap_or("?"),
                line["params"]
            )
        })
        .collect();
    let state = server_read(&outside, &net, "/execution/state");
    eprintln!(
        "the run: {} ms to the end, running seen {ran}; sent meanwhile {pages:#?}",
        started.elapsed().as_millis()
    );
    let shelf = place_named(&mut app, "Depot/Shelf").expect("the port Shelf");
    let (count, listed) = count_and_ids(&mut app, shelf);
    eprintln!(
        "Depot/Shelf: count {count}, {} listed, from {:?} to {:?}",
        listed.len(),
        listed.first(),
        listed.last()
    );
    assert_eq!(mirror_agrees(&mut app, &state), Ok(()));
    assert_eq!(count as u64, server_count(&state, "Depot/Shelf"));

    // A parcel added, sorted, and shipped into the depot through its dock.
    let answer = ask(&mut app, &lines, "press", json!({"control": "add-parcel"}));
    eprintln!("press add-parcel: {}", said(&answer));
    let state = server_read(&outside, &net, "/execution/state?token_limit=0");
    wait_for(&mut app, "the mirror after the press", |app| {
        remote(app).marking_version() == state["marking_version"]
    });
    for what in ["Sort", "Ship"] {
        let answer = step_once(&mut app, &lines, &outside, &net);
        eprintln!("a step, for {what}: {answer}");
    }
    let state = server_read(&outside, &net, "/execution/state");
    eprintln!(
        "Parcels {}, Sorted {}, Depot/Dock {}, Depot/Shelf {}",
        server_count(&state, "Parcels"),
        server_count(&state, "Sorted"),
        server_count(&state, "Depot/Dock"),
        server_count(&state, "Depot/Shelf")
    );
    assert_eq!(
        server_count(&state, "Depot/Dock"),
        1,
        "Ship put the parcel in the dock"
    );
    assert_eq!(mirror_agrees(&mut app, &state), Ok(()));

    // The inner net, by its nested id and by its path.
    let depot = place_named(&mut app, "Depot").expect("the subnet place Depot");
    let view = app
        .world_mut()
        .resource_mut::<RemoteNet>()
        .open_subnet(None, depot)
        .expect("a view of the depot");
    wait_for(&mut app, "the depot's state", |app| {
        remote(app).inner_status(view) == Some(InnerStatus::Live)
    });
    let nested_id = remote(&app)
        .inner_address(view)
        .map(|address| address.nested_id.clone())
        .expect("a nested id");
    let inner = server_read(
        &outside,
        &net,
        &format!("/execution/state?nested_id={nested_id}"),
    );
    let inner_version = remote(&app)
        .inner_net_view(view)
        .map(|net| net.version())
        .expect("the view's net");
    eprintln!(
        "the depot by nested id {nested_id}: version {inner_version}, the server's {}; places {:?}",
        inner["marking_version"],
        server_tokens(&inner)
            .iter()
            .map(|(name, ids)| format!("{name} {}", ids.len()))
            .collect::<Vec<_>>()
    );
    assert_eq!(inner_version, inner["marking_version"]);
    let by_path = ask(
        &mut app,
        &lines,
        "get_state",
        json!({"path": [{"place": "Depot"}], "token_limit": 0}),
    );
    eprintln!("the depot by path: {}", said(&by_path));
    assert!(by_path.is_ok());

    // Stack, inside, by a step of the whole net: the inner net steps first.
    let answer = step_once(&mut app, &lines, &outside, &net);
    let state = server_read(&outside, &net, "/execution/state");
    eprintln!(
        "a step, for Stack: {answer}; Depot/Dock {}, Depot/Shelf {}",
        server_count(&state, "Depot/Dock"),
        server_count(&state, "Depot/Shelf")
    );
    assert_eq!(
        server_count(&state, "Depot/Dock"),
        0,
        "Stack took the parcel from the dock"
    );
    let inner = server_read(
        &outside,
        &net,
        &format!("/execution/state?nested_id={nested_id}"),
    );
    wait_for(
        &mut app,
        "the depot's view at the server's version",
        |app| {
            remote(app)
                .inner_net_view(view)
                .is_some_and(|net| net.version() == inner["marking_version"])
        },
    );
    // A token inside, by its nested id.
    let token = inner["marking"]["places"]
        .as_object()
        .into_iter()
        .flatten()
        .find_map(|(_, place)| place["tokens"][0]["id"].as_str().map(str::to_string))
        .expect("a token inside");
    let answer = ask(
        &mut app,
        &lines,
        "get_token",
        json!({"id": token, "nested_id": nested_id}),
    );
    eprintln!("a token inside by its nested id: {}", said(&answer));
    assert!(answer.is_ok());
    app.world_mut()
        .resource_mut::<RemoteNet>()
        .close_inner(view);

    reset(&mut app, &lines);
    let after = server_read(&outside, &net, "/execution/state");
    assert_eq!(after["running"], false);
    assert_eq!(mirror_agrees(&mut app, &after), Ok(()));
}

/// Some frames, napping between them.
fn idle(app: &mut App, frames: usize) {
    for _ in 0..frames {
        update(app);
        std::thread::sleep(NAP);
    }
}
