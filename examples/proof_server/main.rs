//! A stand-in for petritype-server, for the proof page of the viewer in a
//! browser, on one machine.
//!
//! It listens on two origins on the loopback address: the page's, which
//! serves `web/proof` and the bundle `wasm-bindgen` made under the content
//! security policy the server session intends to send, and the API's, which
//! answers the server's routes and the worker's event stream with a session
//! cookie, the cross-origin headers and the refusal of a forged request.
//! Behind the routes the Rust runner holds `post-office`, or with `--net
//! traffic-light` a net that never runs dry. `stand_in/mod.rs` says where
//! it differs from the server.
//!
//! ```text
//! cargo run --example proof_server -- --page web/proof --bundle target/browser-bundle
//! cargo run --example proof_server -- --net traffic-light
//! ```
//!
//! `just proof-server` starts it with the page and the bundle. It prints
//! the address to open, and the bearer token for the desktop viewer:
//!
//! ```text
//! PETRITYPE_TOKEN=<token> cargo run --example remote --features http -- --server http://localhost:8771 --net <net id>
//! ```
//!
//! Not production code: it is for one person on one machine.

use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

mod stand_in;

use stand_in::{Config, Held, StandIn};

const USAGE: &str = "\
usage: cargo run --example proof_server -- [OPTIONS]

  --page DIR            the page's files (web/proof)
  --bundle DIR          the bundle wasm-bindgen made, served under /bundle/ (target/browser-bundle)
  --page-port PORT      the page's origin (8770)
  --api-port PORT       the API origin (8771)
  --net NAME            post-office (the default) or traffic-light, a net that never runs dry
  --net-id ID           the net's id on the stand-in
  --token TOKEN         the bearer token for the desktop viewer (made up and printed if not given)
  --api-host HOST       localhost (the default) or 127.0.0.1: the API origin the page's policy names
  --cross-site-cookie   the session cookie is SameSite=None; Secure instead of SameSite=Lax
  --pace-ms MS          the least time a body takes, so that a running net can be followed (200)
  --quiet               log the event streams only, not every request

Both origins listen on 127.0.0.1, and on ::1 too where the machine has it.";

/// Reads the command line, or says why it cannot: `Err(true)` for
/// `--help`, `Err(false)` for anything not understood.
fn parse(mut args: impl Iterator<Item = String>) -> Result<Config, bool> {
    let mut config = Config::default();
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(false);
        match arg.as_str() {
            "--help" | "-h" => return Err(true),
            "--page" => config.page_dir = PathBuf::from(value()?),
            "--bundle" => config.bundle_dir = PathBuf::from(value()?),
            "--page-port" => config.page_port = value()?.parse().map_err(|_| false)?,
            "--api-port" => config.api_port = value()?.parse().map_err(|_| false)?,
            "--net" => config.net = Held::named(&value()?).ok_or(false)?,
            "--net-id" => config.net_id = value()?,
            "--token" => config.token = Some(value()?),
            "--api-host" => {
                config.api_host = value()?;
                if !matches!(config.api_host.as_str(), "localhost" | "127.0.0.1") {
                    return Err(false);
                }
            }
            "--cross-site-cookie" => config.cross_site_cookie = true,
            "--pace-ms" => {
                config.pace = Duration::from_millis(value()?.parse().map_err(|_| false)?);
            }
            "--quiet" => config.log = false,
            _ => return Err(false),
        }
    }
    Ok(config)
}

fn main() -> ExitCode {
    let config = match parse(std::env::args().skip(1)) {
        Ok(config) => config,
        Err(help) => {
            eprintln!("{USAGE}");
            return ExitCode::from(if help { 0 } else { 2 });
        }
    };
    let (page_dir, bundle_dir, held) = (
        config.page_dir.clone(),
        config.bundle_dir.clone(),
        config.net,
    );
    let cookie = if config.cross_site_cookie {
        "SameSite=None; Secure"
    } else {
        "SameSite=Lax"
    };
    let stand_in = match StandIn::start(config) {
        Ok(stand_in) => stand_in,
        Err(error) => {
            eprintln!("the stand-in could not start: {error}");
            return ExitCode::from(1);
        }
    };
    let (page_port, api_port) = stand_in.ports();
    let v6 = if stand_in.on_v6() {
        "127.0.0.1 and ::1"
    } else {
        "127.0.0.1"
    };
    println!("The stand-in for petritype-server, on {v6} only:");
    println!(
        "  the page's origin, port {page_port}: {} and the bundle {} under /bundle/",
        page_dir.display(),
        bundle_dir.display()
    );
    println!(
        "  the API origin, port {api_port}: {}, the runner holding {} (net id {})",
        stand_in.api_origin(),
        held.name(),
        stand_in.net_id()
    );
    println!("  the session cookie: HttpOnly; {cookie}");
    println!();
    println!("Open this, then Sign in on the page:");
    println!("  {}", stand_in.page_url());
    println!("The desktop viewer, with the bearer token:");
    println!(
        "  PETRITYPE_TOKEN={} cargo run --example remote --features http -- --server {} --net {}",
        stand_in.token(),
        stand_in.api_origin(),
        stand_in.net_id()
    );
    println!(
        "The count of open event streams: {}/streams",
        stand_in.api_origin()
    );
    println!(
        "A busy net for the next three relayed routes: curl -X POST '{}/busy?answer=net_busy&count=3' (or answer=timeout)",
        stand_in.api_origin()
    );
    println!();
    if !bundle_dir.join("browser.js").is_file() {
        println!(
            "No bundle at {}: `just build-browser` makes it, with wasm-bindgen 0.2.128.",
            bundle_dir.display()
        );
    }
    loop {
        thread::park();
    }
}
