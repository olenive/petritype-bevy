//! A stand-in for petritype-server, for the test page of the viewer in a
//! browser, on one machine.
//!
//! It listens on two origins on the loopback address: the page's, which
//! serves `web/test-page` and the bundle `wasm-bindgen` made under the content
//! security policy the server session intends to send, and the API's, which
//! answers the server's routes and the worker's event stream with a session
//! cookie, the cross-origin headers and the refusal of a forged request.
//! Behind the routes the Rust runner holds `post-office`, with `--net
//! traffic-light` a net that never runs dry, or with `--net bakery` timed
//! transitions on a simulated clock. `stand_in/mod.rs` says where it
//! differs from the server.
//!
//! ```text
//! cargo run --example test_server -- --page web/test-page --bundle target/browser-bundle
//! cargo run --example test_server -- --net traffic-light
//! ```
//!
//! `just page-server` starts it with the page and the bundle. It prints
//! the address to open, and the bearer token for the desktop viewer:
//!
//! ```text
//! PETRITYPE_TOKEN=<token> cargo run --example remote --features http -- --server http://localhost:8771 --net <net id>
//! ```
//!
//! With `--outside-api ORIGIN` and `--net-id ID` it serves the page alone,
//! for a petritype-server at `ORIGIN`: the page's policy names that origin,
//! and neither the stand-in's API nor its runner starts.
//!
//! Not production code: it is for one person on one machine.

use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

mod stand_in;

use stand_in::{Config, Held, PageAlone, StandIn};

const USAGE: &str = "\
usage: cargo run --example test_server -- [OPTIONS]

  --page DIR            the page's files (web/test-page)
  --bundle DIR          the bundle wasm-bindgen made, served under /bundle/ (target/browser-bundle)
  --page-port PORT      the page's origin (8770)
  --api-port PORT       the API origin (8771)
  --net NAME            post-office (the default); traffic-light, a net that never runs dry; or
                        bakery, timed transitions on a simulated clock that stands still
  --net-id ID           the net's id on the stand-in
  --token TOKEN         the bearer token for the desktop viewer (made up and printed if not given)
  --api-host HOST       localhost (the default) or 127.0.0.1: the API origin the page's policy names
  --cross-site-cookie   the session cookie is SameSite=None; Secure instead of SameSite=Lax
  --pace-ms MS          the least time a transition function takes, so that a running net can be
                        followed (200)
  --quiet               log the event streams only, not every request
  --outside-api ORIGIN  the API origin of a petritype-server outside the stand-in, for example
                        http://localhost:8000: the page alone is served, its policy naming ORIGIN,
                        and the stand-in's API and runner do not start; needs --net-id, the net's
                        id on that server, and the flags of the stand-in's API and runner are unused

Both origins listen on 127.0.0.1, and on ::1 too where the machine has it.";

/// Why the command line is not run.
enum Refusal {
    /// `--help`.
    Help,
    /// Something not understood.
    Unread,
    /// Something missing, in these words.
    Needs(&'static str),
}

/// Reads the command line, or says why it cannot.
fn parse(mut args: impl Iterator<Item = String>) -> Result<Config, Refusal> {
    let mut config = Config::default();
    let mut net_id_given = false;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(Refusal::Unread);
        let unread = |_| Refusal::Unread;
        match arg.as_str() {
            "--help" | "-h" => return Err(Refusal::Help),
            "--page" => config.page_dir = PathBuf::from(value()?),
            "--bundle" => config.bundle_dir = PathBuf::from(value()?),
            "--page-port" => config.page_port = value()?.parse().map_err(unread)?,
            "--api-port" => config.api_port = value()?.parse().map_err(unread)?,
            "--net" => config.net = Held::named(&value()?).ok_or(Refusal::Unread)?,
            "--net-id" => {
                config.net_id = value()?;
                net_id_given = true;
            }
            "--token" => config.token = Some(value()?),
            "--api-host" => {
                config.api_host = value()?;
                if !matches!(config.api_host.as_str(), "localhost" | "127.0.0.1") {
                    return Err(Refusal::Unread);
                }
            }
            "--cross-site-cookie" => config.cross_site_cookie = true,
            "--pace-ms" => {
                config.pace = Duration::from_millis(value()?.parse().map_err(unread)?);
            }
            "--quiet" => config.log = false,
            "--outside-api" => {
                let origin = stand_in::outside_origin(&value()?).ok_or(Refusal::Needs(
                    "--outside-api takes an origin: http:// or https:// and a host, a port or none, \
                     with no path",
                ))?;
                config.outside_api = Some(origin);
            }
            _ => return Err(Refusal::Unread),
        }
    }
    if config.outside_api.is_some() && !net_id_given {
        return Err(Refusal::Needs(
            "--outside-api needs --net-id, the net's id on that server",
        ));
    }
    Ok(config)
}

fn main() -> ExitCode {
    let config = match parse(std::env::args().skip(1)) {
        Ok(config) => config,
        Err(refusal) => {
            if let Refusal::Needs(words) = refusal {
                eprintln!("{words}.\n");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(if matches!(refusal, Refusal::Help) {
                0
            } else {
                2
            });
        }
    };
    if let Some(api) = config.outside_api.clone() {
        return page_alone(&config, &api);
    }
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

/// Serves the page alone for the server at the API origin `api`, says what
/// to open, and listens until the process is ended.
fn page_alone(config: &Config, api: &str) -> ExitCode {
    let page = match PageAlone::start(config, api) {
        Ok(page) => page,
        Err(error) => {
            eprintln!("the page could not be served: {error}");
            return ExitCode::from(1);
        }
    };
    let v6 = if page.on_v6() {
        "127.0.0.1 and ::1"
    } else {
        "127.0.0.1"
    };
    println!("The test page for a petritype-server outside the stand-in, on {v6} only:");
    println!(
        "  the page's origin, port {}: {} and the bundle {} under /bundle/",
        page.port(),
        config.page_dir.display(),
        config.bundle_dir.display()
    );
    println!(
        "  its policy names the API origin {} in connect-src; the stand-in's own API and runner \
         are not started",
        page.api_origin()
    );
    println!();
    println!("Sign in on that server in this browser first, then open this:");
    println!("  {}", page.page_url());
    println!(
        "That server must answer this page's origin, {}, with Access-Control-Allow-Origin set to it \
         and Access-Control-Allow-Credentials: true (web/EMBEDDING.md, Fetches).",
        page.page_origin()
    );
    println!();
    if !config.bundle_dir.join("browser.js").is_file() {
        println!(
            "No bundle at {}: `just build-browser` makes it, with wasm-bindgen 0.2.128.",
            config.bundle_dir.display()
        );
    }
    loop {
        thread::park();
    }
}
