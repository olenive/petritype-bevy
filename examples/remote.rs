//! A net in another process, on screen.
//!
//! The viewer spawns a net process, speaks the shared protocol to it over
//! its stdin and stdout, and draws what it reports: the same view as the
//! `parcel` example, for a net whose bodies may be Python or Rust. Which
//! runtime it is makes no difference to the viewer.
//!
//! `cargo run --example remote -- [--net NAME] [--param KEY=VALUE]... --
//! COMMAND [ARGS...]`. `--net` picks the net to load, the first one the
//! process describes by default; each `--param` is one load parameter, its
//! value read as JSON when it is JSON and as a string otherwise. The
//! conformance net under the Python runner:
//!
//! ```text
//! cargo run --example remote -- --net parcel-distribution -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution
//! ```
//!
//! and the same net, or a fleet of three trucks, under the Rust runner's
//! example binary (built first with `cargo build --manifest-path
//! ../petritype-rs/Cargo.toml -p petritype-runner --example parcel_runner`):
//!
//! ```text
//! cargo run --example remote -- --net parcel-distribution -- ../petritype-rs/target/debug/examples/parcel_runner
//! cargo run --example remote -- --net parcel-fleet --param trucks=3 -- ../petritype-rs/target/debug/examples/parcel_runner
//! ```
//!
//! The view is empty for the moment it takes the process to load the net;
//! the status line says how far it has got. Then the controls ask the
//! process to do what the `parcel` example does itself: **Step** and
//! **Repeat Step** send one `step` at a time and animate what it reports,
//! **Activate** has the process run on its own until it stops or the mode
//! is left, and **Reset** has it rebuild the net from its own factory. The
//! process's stderr goes to the log. Closing the window closes the
//! process's stdin, and it exits. The README has the detail.

use std::process::{Command, ExitCode};

use bevy::prelude::*;
use petritype_bevy::{PetritypePlugin, RemoteNet};
use serde_json::{Map, Value};

/// What the command line asks for.
struct Args {
    net: Option<String>,
    params: Map<String, Value>,
    command: Vec<String>,
}

/// What to print when the command line is not understood.
const USAGE: &str = "\
usage: cargo run --example remote -- [--net NAME] [--param KEY=VALUE]... -- COMMAND [ARGS...]

Spawns COMMAND as a net process, loads NAME (or the first net it describes)
with the given parameters, and shows it. A VALUE that is JSON is read as
JSON (trucks=3 is the number 3), anything else as a string.

The conformance net under the Python runner:
  cargo run --example remote -- --net parcel-distribution -- uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution

Under the Rust runner's example binary, built first with
  cargo build --manifest-path ../petritype-rs/Cargo.toml -p petritype-runner --example parcel_runner
then:
  cargo run --example remote -- --net parcel-distribution -- ../petritype-rs/target/debug/examples/parcel_runner
  cargo run --example remote -- --net parcel-fleet --param trucks=3 -- ../petritype-rs/target/debug/examples/parcel_runner";

/// Reads the command line, or says why it cannot: `Err(true)` for
/// `--help`, `Err(false)` for anything not understood.
fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, bool> {
    let mut parsed = Args {
        net: None,
        params: Map::new(),
        command: Vec::new(),
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Err(true),
            "--net" => parsed.net = Some(args.next().ok_or(false)?),
            "--param" => {
                let pair = args.next().ok_or(false)?;
                let (key, value) = pair.split_once('=').ok_or(false)?;
                // `trucks=3` is a number, `name=fleet` a string.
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
    if parsed.command.is_empty() {
        return Err(false);
    }
    Ok(parsed)
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(help) => {
            eprintln!("{USAGE}");
            return ExitCode::from(if help { 0 } else { 2 });
        }
    };
    let mut command = Command::new(&args.command[0]);
    command.args(&args.command[1..]);
    let remote = match RemoteNet::spawn(command, args.net.as_deref(), Value::Object(args.params)) {
        Ok(remote) => remote,
        Err(error) => {
            eprintln!("could not start the net process: {error}");
            return ExitCode::from(1);
        }
    };
    let title = format!(
        "petritype - remote: {}",
        args.net.as_deref().unwrap_or("first net")
    );
    App::new()
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window { title, ..default() }),
            ..default()
        }))
        .add_plugins(PetritypePlugin)
        // In place of a `NetRes`: the net lives in the process, and Reset
        // asks the process, so no `NetFactory` either.
        .insert_resource(remote)
        .run();
    ExitCode::SUCCESS
}
