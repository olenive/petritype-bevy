//! The page's origin: the page's files and the bundle `wasm-bindgen` made,
//! each answer under the content security policy the server session
//! intends to send.
//!
//! `/bundle/...` is a file of the bundle's directory; any other path is a
//! file of the page's directory, `/` its `index.html`. Only `GET` and
//! `HEAD`. An answer says its content type (`application/wasm` among them)
//! and an entity tag, and a request that names the tag it holds is
//! answered `304`, so that a page opened again loads from the browser's
//! cache. Neither `Cross-Origin-Opener-Policy` nor
//! `Cross-Origin-Embedder-Policy` is sent, as production sends neither.

use std::fs;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use super::http::{Reply, base64, random_bytes};
use super::wire::{decode, read_request};

/// How long a connection may take to send its request.
const REQUEST_PATIENCE: Duration = Duration::from_secs(30);

/// What the page's origin serves, and the API origin its policy names.
#[derive(Debug, Clone)]
pub struct Site {
    pub page: PathBuf,
    pub bundle: PathBuf,
    /// The API origin, `http://host:port`.
    pub api: String,
    pub log: bool,
}

/// The policy header's text, the production text of 24 November 2026 with
/// `'wasm-unsafe-eval'` in `script-src`, with the API origin `api` (in its
/// `http://` and `ws://` forms) where the control plane's stands, and the
/// nonce `nonce`.
pub fn policy(api: &str, nonce: &str) -> String {
    let socket = match api.strip_prefix("http://") {
        Some(rest) => format!("ws://{rest}"),
        None => api.replacen("https://", "wss://", 1),
    };
    format!(
        "default-src 'self'; frame-src 'self' {api}; connect-src 'self' {api} {socket}; \
         font-src 'self' data:; img-src 'self' data: blob:; object-src 'none'; \
         script-src 'self' 'wasm-unsafe-eval' 'nonce-{nonce}'; style-src 'self' 'unsafe-inline'; \
         base-uri 'self'; form-action 'self'; frame-ancestors 'none'"
    )
}

/// Reads one request off `connection` and answers it.
pub fn serve(site: &Site, connection: &TcpStream) {
    let _ = connection.set_read_timeout(Some(REQUEST_PATIENCE));
    let Some(request) = read_request(connection) else {
        return;
    };
    let head_only = request.method == "HEAD";
    let reply = answer(
        site,
        &request.method,
        request.path(),
        request.header("if-none-match"),
    );
    // A fresh nonce on every answer, a refusal's too.
    let nonce = base64(&random_bytes(16));
    let reply = reply
        .header("Content-Security-Policy", &policy(&site.api, &nonce))
        .header("X-Content-Type-Options", "nosniff");
    if site.log {
        println!(
            "page {} {} {}",
            request.method,
            request.path(),
            reply.status
        );
    }
    reply.write(connection, head_only);
}

/// The answer to `method` on `path`, for a browser holding the entity tag
/// `held`, if any.
fn answer(site: &Site, method: &str, path: &str, held: Option<&str>) -> Reply {
    if method != "GET" && method != "HEAD" {
        return text(405, "Method Not Allowed").header("Allow", "GET, HEAD");
    }
    let Some(file) = resolve(site, path) else {
        return text(404, "Not Found");
    };
    let (Ok(meta), Ok(body)) = (fs::metadata(&file), fs::read(&file)) else {
        return text(404, "Not Found");
    };
    if !meta.is_file() {
        return text(404, "Not Found");
    }
    let modified = meta
        .modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    let tag = format!("\"{:x}-{modified:x}\"", meta.len());
    let fresh = held.is_some_and(|held| held.split(',').any(|one| one.trim() == tag));
    let reply = if fresh {
        Reply::empty(304)
    } else {
        Reply::bytes(200, content_type(&file), body)
    };
    reply
        .header("ETag", &tag)
        .header("Cache-Control", "no-cache")
}

/// A plain-text answer.
fn text(status: u16, words: &str) -> Reply {
    Reply::bytes(
        status,
        "text/plain; charset=utf-8",
        words.as_bytes().to_vec(),
    )
}

/// The file `path` names: `/` is the page's `index.html`, `/bundle/...` a
/// file of the bundle, anything else a file of the page. `None` for a path
/// that would leave its directory, or names a hidden file.
fn resolve(site: &Site, path: &str) -> Option<PathBuf> {
    let mut segments = Vec::new();
    for raw in path.split('/').filter(|segment| !segment.is_empty()) {
        let segment = decode(raw);
        let unsafe_name = segment.starts_with('.')
            || segment.contains(['/', '\\', '\0'])
            || Path::new(&segment).is_absolute();
        if unsafe_name {
            return None;
        }
        segments.push(segment);
    }
    let (root, rest) = match segments.split_first() {
        Some((first, rest)) if first == "bundle" => (&site.bundle, rest),
        _ => (&site.page, segments.as_slice()),
    };
    let mut file = root.clone();
    if rest.is_empty() {
        file.push("index.html");
    }
    file.extend(rest);
    Some(file)
}

/// The content type of a file, by its extension.
fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|extension| extension.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("txt" | "ts") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> Site {
        Site {
            page: PathBuf::from("/srv/page"),
            bundle: PathBuf::from("/srv/bundle"),
            api: "http://localhost:8771".into(),
            log: false,
        }
    }

    #[test]
    fn the_policy_names_the_api_in_both_forms_and_the_nonce() {
        assert_eq!(
            policy("http://localhost:8771", "abc="),
            "default-src 'self'; frame-src 'self' http://localhost:8771; connect-src 'self' \
             http://localhost:8771 ws://localhost:8771; font-src 'self' data:; img-src 'self' \
             data: blob:; object-src 'none'; script-src 'self' 'wasm-unsafe-eval' 'nonce-abc='; \
             style-src 'self' 'unsafe-inline'; base-uri 'self'; form-action 'self'; \
             frame-ancestors 'none'"
        );
    }

    #[test]
    fn a_path_names_a_file_of_the_page_or_the_bundle_and_never_leaves_them() {
        let site = site();
        assert_eq!(
            resolve(&site, "/"),
            Some(PathBuf::from("/srv/page/index.html"))
        );
        assert_eq!(
            resolve(&site, "/start.js"),
            Some(PathBuf::from("/srv/page/start.js"))
        );
        assert_eq!(
            resolve(&site, "/bundle/browser_bg.wasm"),
            Some(PathBuf::from("/srv/bundle/browser_bg.wasm"))
        );
        for path in [
            "/../secret",
            "/bundle/../../etc/passwd",
            "/%2e%2e/secret",
            "/a%2Fb",
            "/.git/config",
        ] {
            assert_eq!(resolve(&site, path), None, "{path}");
        }
        assert_eq!(
            content_type(Path::new("browser_bg.wasm")),
            "application/wasm"
        );
    }
}
