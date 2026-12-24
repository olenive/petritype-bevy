//! A net in another process, on screen.
//!
//! The viewer spawns a net process, speaks the shared protocol to it over
//! its stdin and stdout, and draws what it reports: the same view as the
//! `parcel` example, for a net whose transition functions may be Python or
//! Rust. Which runtime it is makes no difference to the viewer.
//!
//! `cargo run --example remote -- [--net NAME] [--param KEY=VALUE]...
//! [--open-groups] -- COMMAND [ARGS...]`. `--net` picks the net to load,
//! the first one the process describes by default; each `--param` is one
//! load parameter, its value read as JSON when it is JSON and as a string
//! otherwise; `--open-groups` starts every group of every view open,
//! where by default each starts closed. The conformance net under the
//! Python runner:
//!
//! ```text
//! cargo run --example remote -- --net parcel-distribution -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution
//! ```
//!
//! and the same net, or the city with every vehicle bound for the harbour,
//! under the Rust runner's example binary (built first with `cargo build
//! --manifest-path ../petritype-rs/Cargo.toml -p petritype-runner --example
//! parcel_runner`):
//!
//! ```text
//! cargo run --example remote -- --net parcel-distribution -- ../petritype-rs/target/debug/examples/parcel_runner
//! cargo run --example remote -- --net transit -- ../petritype-rs/target/debug/examples/parcel_runner
//! cargo run --example remote -- --net transit --param destination=Harbour -- ../petritype-rs/target/debug/examples/parcel_runner
//! ```
//!
//! The city's vehicles carry cabins, nets of their own: a token that holds
//! nets has a ring round it and, hovered or selected, shows the number of
//! tokens inside; with one selected, `Enter`, a double-click or the
//! Descend button shows its cabin in place of the city
//! and `Backspace` (or Up) goes back; `P` (or the Panel button) shows it in
//! a side panel beside the city instead, the Window button in a window of
//! its own, and the inspector peeks inside.
//!
//! A world whose two levels are subnet places, each a net of its own that
//! the world reaches through its ports, is the conformance net `levels`,
//! under either runner:
//!
//! ```text
//! cargo run --example remote -- --net levels -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.levels
//! cargo run --example remote -- --net levels -- ../petritype-rs/target/debug/examples/parcel_runner
//! ```
//!
//! Each level is drawn as a box with a circle per port, and with the box
//! selected `Enter`, a double-click, Descend, Panel or Window show the
//! level's own net, its ports drawn dotted; a hero the world
//! puts into a lobby shows inside at once.
//!
//! A net's groups, named sets of its places and transitions that only
//! drawings read, come with the net and are drawn in every view, with no
//! flag to ask for them. Each starts closed, one box with a dotted outline,
//! its name and the count of the tokens in its places; `--open-groups`
//! starts each open instead, in a frame with a dotted outline. A click on a
//! box or on a frame's title selects the group, `O` or a double-click opens
//! or closes it, `[` closes every group of the view and `]` opens every one.
//! The conformance net `groups` has two, and a box whose net has one of its
//! own, under either runner:
//!
//! ```text
//! cargo run --example remote -- --net groups -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.groups
//! cargo run --example remote -- --net groups -- ../petritype-rs/target/debug/examples/parcel_runner
//! cargo run --example remote -- --net groups --open-groups -- ../petritype-rs/target/debug/examples/parcel_runner
//! ```
//!
//! The view is empty for the moment it takes the process to load the net;
//! the status line says how far it has got. Then the controls ask the
//! process to do what the `parcel` example does itself: **Fire** and
//! **Repeat Fire** send one `fire` at a time, **Step** a `step`, and
//! animate what each reports,
//! **Activate** has the process run on its own until it stops or the mode
//! is left, and **Reset** has it rebuild the net from its own factory. The
//! process's stderr goes to the log. Closing the window closes the
//! process's stdin, and it exits. The README has the detail.
//!
//! The second form, built with the `http` feature, shows a net already
//! loaded on a petritype-server worker instead of spawning one:
//!
//! ```text
//! PETRITYPE_TOKEN=petri_pat_... cargo run --example remote --features http -- --server https://petritype.example --net NET_ID
//! ```
//!
//! `NET_ID` is the net's id on the server, and the personal access token
//! comes from `PETRITYPE_TOKEN`, never from the command line, which a shell
//! keeps in its history. A token of scope `read` is enough to watch; the
//! controls need `operate`. There is no command and no `--param`: the net
//! is loaded, with its parameters, on the server's page.
//!
//! The third form attaches to a program that is already running and hosts
//! its own net (a game, a simulation) with `petritype_runner::HostServer`:
//!
//! ```text
//! cargo run --example remote -- --attach 127.0.0.1:7878
//! ```
//!
//! The program fires its net itself, so the view is read-only: there is no
//! Step, Activate or Reset, and the rest, inner views included, works as
//! above. Closing the window leaves the program running.

use std::process::{Command, ExitCode};

use bevy::prelude::*;
use petritype_bevy::{GroupsAtStart, PetritypePlugin, RemoteNet, ViewMode};
use serde_json::{Map, Value};

/// What the command line asks for. Crate-visible, with [`parse`], so that
/// `tests/groups.rs` can include this file and read a command line.
pub(crate) struct Args {
    net: Option<String>,
    params: Map<String, Value>,
    command: Vec<String>,
    /// A petritype-server's base URL, for the second form.
    server: Option<String>,
    /// The address a program hosting its own net listens on, for the third.
    attach: Option<String>,
    /// Whether every group starts open, in every form.
    pub(crate) open_groups: bool,
}

/// What to print when the command line is not understood.
const USAGE: &str = "\
usage: cargo run --example remote -- [--net NAME] [--param KEY=VALUE]... [--open-groups] -- COMMAND [ARGS...]
       cargo run --example remote --features http -- --server URL --net NET_ID [--open-groups]
       cargo run --example remote -- --attach ADDRESS [--open-groups]

Spawns COMMAND as a net process, loads NAME (or the first net it describes)
with the given parameters, and shows it. A VALUE that is JSON is read as
JSON (trucks=3 is the number 3), anything else as a string.

With --server, shows the net NET_ID already loaded on that petritype-server
instead, with the personal access token in the PETRITYPE_TOKEN environment
variable (scope read to watch, operate to drive it). It takes no COMMAND and
no --param, and needs the http feature.

With --attach, shows the net a running program hosts at ADDRESS (for example
127.0.0.1:7878), read-only: the program fires it, the view watches. It takes
nothing else but --open-groups.

A net's groups start closed, each one box with its name and the tokens inside;
with --open-groups, in every form, each starts open in its frame.

The conformance net under the Python runner, its world of two levels, and
its net of groups:
  cargo run --example remote -- --net parcel-distribution -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution
  cargo run --example remote -- --net levels -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.levels
  cargo run --example remote -- --net groups -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.groups

Under the Rust runner's example binary, built first with
  cargo build --manifest-path ../petritype-rs/Cargo.toml -p petritype-runner --example parcel_runner
then:
  cargo run --example remote -- --net parcel-distribution -- ../petritype-rs/target/debug/examples/parcel_runner
  cargo run --example remote -- --net transit -- ../petritype-rs/target/debug/examples/parcel_runner
  cargo run --example remote -- --net transit --param destination=Harbour -- ../petritype-rs/target/debug/examples/parcel_runner
  cargo run --example remote -- --net levels -- ../petritype-rs/target/debug/examples/parcel_runner
  cargo run --example remote -- --net groups -- ../petritype-rs/target/debug/examples/parcel_runner

Keys: Right fires, S steps, Space toggles Repeat Fire, R resets, T switches the theme,
F frames the net, I shows the inspector, Escape clears the selection. A token
that holds nets (transit's vehicles) has a ring round it, and hovered or
selected shows the tokens inside: select it and press Enter to show its
inner net, Backspace to go back up, over a pipe or --server alike. A subnet
place (levels' levels) is a box: select it and press Enter to show its
subnet. A net's groups start closed, each a dotted box: click one, or a
frame's title, and press O (or double-click it) to open or close it;
[ closes every group, ] opens every one.

A net on a server:
  PETRITYPE_TOKEN=petri_pat_... cargo run --example remote --features http -- --server https://petritype.example --net NET_ID";

/// Reads the command line, or says why it cannot: `Err(true)` for
/// `--help`, `Err(false)` for anything not understood.
pub(crate) fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, bool> {
    let mut parsed = Args {
        net: None,
        params: Map::new(),
        command: Vec::new(),
        server: None,
        attach: None,
        open_groups: false,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Err(true),
            "--net" => parsed.net = Some(args.next().ok_or(false)?),
            "--server" => parsed.server = Some(args.next().ok_or(false)?),
            "--attach" => parsed.attach = Some(args.next().ok_or(false)?),
            "--open-groups" => parsed.open_groups = true,
            "--param" => {
                let pair = args.next().ok_or(false)?;
                let (key, value) = pair.split_once('=').ok_or(false)?;
                // `delay_s=0.5` is a number, `destination=Harbour` a string.
                let value = serde_json::from_str(value)
                    .unwrap_or_else(|_| Value::String(value.to_string()));
                parsed.params.insert(key.to_string(), value);
            }
            "--" => {
                parsed.command = args.collect();
                break;
            }
            _ => return Err(false),
        }
    }
    let understood = match (&parsed.server, &parsed.attach) {
        // The program holds its one net already.
        (None, Some(_)) => {
            parsed.command.is_empty() && parsed.params.is_empty() && parsed.net.is_none()
        }
        // The net is loaded on the server, with its parameters.
        (Some(_), None) => {
            parsed.command.is_empty() && parsed.params.is_empty() && parsed.net.is_some()
        }
        (None, None) => !parsed.command.is_empty(),
        (Some(_), Some(_)) => false,
    };
    if !understood {
        return Err(false);
    }
    Ok(parsed)
}

/// The net `net_id` on `server`, with the token from `PETRITYPE_TOKEN`.
#[cfg(feature = "http")]
fn on_server(server: &str, net_id: &str) -> Result<RemoteNet, ExitCode> {
    match std::env::var("PETRITYPE_TOKEN") {
        Ok(token) if !token.is_empty() => Ok(RemoteNet::connect_http(server, net_id, &token)),
        _ => {
            eprintln!(
                "set PETRITYPE_TOKEN to a personal access token (petri_pat_...) of scope read \
                 or operate; it is read from the environment so that it stays out of the \
                 shell's history"
            );
            Err(ExitCode::from(2))
        }
    }
}

/// Without the `http` feature there is no HTTP client to reach a server.
#[cfg(not(feature = "http"))]
fn on_server(_server: &str, _net_id: &str) -> Result<RemoteNet, ExitCode> {
    eprintln!(
        "--server needs the http feature: cargo run --example remote --features http -- \
         --server URL --net NET_ID"
    );
    Err(ExitCode::from(2))
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(help) => {
            eprintln!("{USAGE}");
            return ExitCode::from(if help { 0 } else { 2 });
        }
    };
    let view_mode = match args.attach {
        // The program fires its own net: the view only watches.
        Some(_) => ViewMode::ReadOnly,
        None => ViewMode::Interactive,
    };
    let (remote, title) = match (&args.server, &args.attach) {
        (_, Some(address)) => match RemoteNet::attach(address.as_str()) {
            Ok(remote) => (remote, format!("petritype - attached: {address}")),
            Err(error) => {
                eprintln!("could not attach to a program at {address}: {error}");
                return ExitCode::from(1);
            }
        },
        (Some(server), None) => {
            let net_id = args.net.as_deref().unwrap_or_default();
            match on_server(server, net_id) {
                Ok(remote) => (remote, format!("petritype - server: {net_id}")),
                Err(code) => return code,
            }
        }
        (None, None) => {
            let mut command = Command::new(&args.command[0]);
            command.args(&args.command[1..]);
            let params = Value::Object(args.params);
            match RemoteNet::spawn(command, args.net.as_deref(), params) {
                Ok(remote) => (
                    remote,
                    format!(
                        "petritype - remote: {}",
                        args.net.as_deref().unwrap_or("first net")
                    ),
                ),
                Err(error) => {
                    eprintln!("could not start the net process: {error}");
                    return ExitCode::from(1);
                }
            }
        }
    };
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window { title, ..default() }),
            ..default()
        }))
        .add_plugins(PetritypePlugin)
        .insert_resource(view_mode)
        .insert_resource(if args.open_groups {
            GroupsAtStart::Open
        } else {
            GroupsAtStart::Closed
        })
        // In place of a `NetRes`: the net lives in the process (or on the
        // server), and Reset asks it, so no `NetFactory` either.
        .insert_resource(remote)
        .run();
    ExitCode::SUCCESS
}
