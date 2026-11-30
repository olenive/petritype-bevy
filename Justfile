# Every gate to pass before a hand-over is `just check`. Each recipe also runs on its own.
# The build reads petritype and petritype-runner from ../petritype-rs by path.

# The runners tests/remote_process.rs spawns: these defaults, or the variables when set
rust_runner := env('PETRITYPE_RUNNER_BIN', '../petritype-rs/target/debug/examples/parcel_runner')
python_runner := env('PETRITYPE_PYTHON_RUNNER', 'uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution')
# Where `build-browser` puts the bundle the test page loads, which the stand-in serves under /bundle/
bundle_dir := 'target/browser-bundle'
# The version of the wasm-bindgen crate in Cargo.lock, which the wasm-bindgen command must match exactly
wasm_bindgen_version := `awk '$0 == "name = \"wasm-bindgen\"" { getline; gsub(/version = |"/, ""); print; exit }' Cargo.lock`
# The build machine's folders the bundle's paths are written without: the home folder, cargo's, this checkout and ../petritype-rs
home_dir := env('HOME')
cargo_dir := env('CARGO_HOME', home_dir / '.cargo')
rs_dir := parent_directory(justfile_directory()) / 'petritype-rs'
# rustc's remappings for the bundle alone, the most general first, since the last that matches a path is the one applied
remap_paths := '--remap-path-prefix=' + home_dir + '=~ --remap-path-prefix=' + cargo_dir + '=cargo --remap-path-prefix=' + rs_dir + '=petritype-rs --remap-path-prefix=' + justfile_directory() + '=petritype-bevy'

# List the recipes
default:
    @{{just_executable()}} --list

# Every gate before a hand-over, in order: test, lint
check: test lint

# The suite and examples with serde and http, under the Rust runner built in ../petritype-rs and the Python runner in ../petritype
test:
    @test -x '{{rust_runner}}' || { echo "No Rust runner at {{rust_runner}}. Build it with cargo build --manifest-path ../petritype-rs/Cargo.toml -p petritype-runner --example parcel_runner, or set PETRITYPE_RUNNER_BIN." >&2; exit 1; }
    @test -n "${PETRITYPE_PYTHON_RUNNER:-}" || { test -d ../petritype && command -v uv >/dev/null; } || { echo "No Python runner: it needs uv and a petritype checkout at ../petritype, or set PETRITYPE_PYTHON_RUNNER." >&2; exit 1; }
    PETRITYPE_RUNNER_BIN='{{rust_runner}}' PETRITYPE_PYTHON_RUNNER='{{python_runner}}' cargo test --features serde,http

# Clippy on every target with warnings denied, the same on the library and examples as built with no features, then the formatting check
lint:
    cargo clippy --all-targets --features serde,http -- -D warnings
    cargo clippy --lib --examples -- -D warnings
    cargo fmt --check

# Not part of check, since CI has no wasm32 target yet; it needs `rustup target add wasm32-unknown-unknown` once.
# The library and the browser example for a browser, wasm32-unknown-unknown with the browser feature, with and without serde: the check, then clippy with warnings denied
check-browser:
    cargo check --lib --target wasm32-unknown-unknown --features browser
    cargo check --lib --target wasm32-unknown-unknown --features browser,serde
    cargo check --example browser --target wasm32-unknown-unknown --features browser
    cargo clippy --lib --target wasm32-unknown-unknown --features browser -- -D warnings
    cargo clippy --lib --target wasm32-unknown-unknown --features browser,serde -- -D warnings
    cargo clippy --example browser --target wasm32-unknown-unknown --features browser -- -D warnings

# The bundle a page loads: the browser example for wasm32 in the browser profile, its paths remapped (that build alone), then wasm-bindgen --target web into the bundle directory, a check that no path of this machine is left, and manifest.json; needs wasm-bindgen at the lockfile's version
build-browser:
    @command -v wasm-bindgen >/dev/null 2>&1 || { echo "wasm-bindgen is not installed. The bundle needs wasm-bindgen {{wasm_bindgen_version}} exactly, the version of the wasm-bindgen crate in Cargo.lock (cargo install wasm-bindgen-cli --version {{wasm_bindgen_version}} --locked)." >&2; exit 1; }
    @found="$(wasm-bindgen --version 2>/dev/null)"; test "$found" = "wasm-bindgen {{wasm_bindgen_version}}" || { echo "This is ${found:-a wasm-bindgen that does not say its version}, and the bundle needs wasm-bindgen {{wasm_bindgen_version}} exactly, the version of the wasm-bindgen crate in Cargo.lock (cargo install wasm-bindgen-cli --version {{wasm_bindgen_version}} --locked)." >&2; exit 1; }
    RUSTFLAGS='{{remap_paths}}' cargo build --example browser --target wasm32-unknown-unknown --features browser --profile browser
    wasm-bindgen --target web --no-typescript --out-dir {{bundle_dir}} --out-name browser target/wasm32-unknown-unknown/browser/examples/browser.wasm
    @for file in browser_bg.wasm browser.js; do if LC_ALL=C grep -q -a -F '{{home_dir}}' {{bundle_dir}}/$file; then echo "{{bundle_dir}}/$file still holds the path of the home folder, {{home_dir}}." >&2; exit 1; fi; done
    @{{just_executable()}} _manifest
    @ls -l {{bundle_dir}}

# manifest.json beside the bundle: the contract version, the viewer's commit and whether its tracked files had changes, the protocol version, and each file's name, size in bytes and SHA-256
_manifest:
    #!/bin/sh
    set -eu
    contract=$(sed -n 's/^pub const CONTRACT_VERSION: u32 = \([0-9][0-9]*\);$/\1/p' src/page.rs)
    protocol=$(sed -n 's/^const PROTOCOL_VERSION: u64 = \([0-9][0-9]*\);$/\1/p' src/remote/mod.rs)
    test -n "$contract" -a -n "$protocol" || { echo "The contract or protocol version could not be read from src/." >&2; exit 1; }
    commit=$(git rev-parse HEAD)
    if test -n "$(git status --porcelain --untracked-files=no)"; then dirty=true; else dirty=false; fi
    digest() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }
    entry() { printf '    {"name": "%s", "bytes": %s, "sha256": "%s"}' "$1" "$(wc -c < "{{bundle_dir}}/$1" | tr -d ' ')" "$(digest "{{bundle_dir}}/$1")"; }
    {
      printf '{\n'
      printf '  "contract_version": %s,\n' "$contract"
      printf '  "protocol_version": %s,\n' "$protocol"
      printf '  "viewer_commit": "%s",\n' "$commit"
      printf '  "viewer_tree_dirty": %s,\n' "$dirty"
      printf '  "files": [\n'
      entry browser.js; printf ',\n'
      entry browser_bg.wasm; printf '\n'
      printf '  ]\n'
      printf '}\n'
    } > {{bundle_dir}}/manifest.json
    cat {{bundle_dir}}/manifest.json

# The stand-in for petritype-server with the test page and its bundle, on the loopback address; arguments go to it, for example --net traffic-light
page-server *args:
    cargo run --example test_server -- --page web/test-page --bundle {{bundle_dir}} {{args}}

# Not part of check, since CI has neither the wasm32 target nor the browsers.
# The test page's Playwright tests, headless, each against a stand-in of its own on free loopback ports; arguments go to Playwright, for example a file under web/test-page-tests/tests. Needs the bundle and `npm ci` once in web/test-page-tests
page-test *args: _page-ready
    cd web/test-page-tests && PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npx playwright test {{args}}

# The measurements for the report (time to the first net, memory, processor use, a long hidden spell), into web/test-page-tests/measurements; slow
page-measure *args: _page-ready
    cd web/test-page-tests && PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 PAGE_MEASURE=1 npx playwright test {{args}}

# Not part of check: it needs a petritype-server, an account on it and nets loaded there.
# The test page against that server, served alone on port 8770 (an origin the server must allow), by the tests in web/test-page-tests/tests-outside, in the three engines; arguments go to Playwright. The environment names the server: PETRITYPE_OUTSIDE_API (its API origin), PETRITYPE_OUTSIDE_LOGIN (its sign-in page), PETRITYPE_OUTSIDE_ACCOUNT (a file holding the account's email and password), PETRITYPE_OUTSIDE_NET (a net loaded there, stopped); and, each for the tests that need it, PETRITYPE_OUTSIDE_SLOW_NET (a net whose step outlasts the server's bound), PETRITYPE_OUTSIDE_SILENT_NET (a Rust net silent while a body runs inline) and PETRITYPE_OUTSIDE_RICH_NET (a Rust net with keys, controls, a subnet place and a crowded place). Refuses to run unless the first four are set and the server answers
page-outside *args: _page-ready
    @for name in PETRITYPE_OUTSIDE_API PETRITYPE_OUTSIDE_LOGIN PETRITYPE_OUTSIDE_ACCOUNT PETRITYPE_OUTSIDE_NET; do eval "test -n \"\${$name:-}\"" || { echo "page-outside needs $name: see \`just --list\`." >&2; exit 1; }; done
    cd web/test-page-tests && PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npx playwright test --config playwright.outside.config.js {{args}}

# Not part of check: the desktop carrier against the same server, tests/outside_server.rs, one test at a time; with PETRITYPE_OUTSIDE_API, PETRITYPE_OUTSIDE_TOKEN_FILE (a file holding a personal access token of scope operate) and PETRITYPE_OUTSIDE_NET, and PETRITYPE_OUTSIDE_SLOW_NET, PETRITYPE_OUTSIDE_SILENT_NET and PETRITYPE_OUTSIDE_RICH_NET if set, and PETRITYPE_OUTSIDE_INJECT=1 to send one inject straight to the rich net. Each test skips, saying so, without them
desktop-outside *args:
    cargo test --features serde,http --test outside_server -- --test-threads=1 --nocapture {{args}}

# What page-test, page-measure and page-outside need: a bundle that is the code's, Playwright in web/test-page-tests, and the stand-in built
_page-ready: _bundle-fresh
    @test -d web/test-page-tests/node_modules/@playwright/test || { echo "No Playwright in web/test-page-tests: run npm ci there once, and npx playwright install webkit firefox for those two engines; Chromium is the installed Google Chrome." >&2; exit 1; }
    cargo build --example test_server

# The bundle is the code's: built at the viewer's commit, with no file it is built from, here or in ../petritype-rs, changed since. With `committed`, also built from a tree with nothing uncommitted or untracked, as the tree still is
_bundle-fresh need='':
    #!/bin/sh
    set -eu
    manifest='{{bundle_dir}}/manifest.json'
    for file in browser.js browser_bg.wasm manifest.json; do
      test -f "{{bundle_dir}}/$file" || { echo "No bundle at {{bundle_dir}} ($file is missing): run just build-browser." >&2; exit 1; }
    done
    built=$(sed -n 's/^  "viewer_commit": "\([0-9a-f]*\)",$/\1/p' "$manifest")
    head=$(git rev-parse HEAD)
    test "$built" = "$head" || { echo "The bundle at {{bundle_dir}} was built at viewer commit ${built:-(none recorded)}, and the viewer is at $head: run just build-browser." >&2; exit 1; }
    changed=$({ find src examples Cargo.toml Cargo.lock -type f -newer "$manifest"; find '{{rs_dir}}' -name target -prune -o -type f \( -name '*.rs' -o -name Cargo.toml \) -newer "$manifest" -print; } | head -5)
    test -z "$changed" || { printf 'The bundle at {{bundle_dir}} is older than files it is built from, the first of them below: run just build-browser.\n%s\n' "$changed" >&2; exit 1; }
    test '{{need}}' = committed || exit 0
    grep -q '^  "viewer_tree_dirty": false,$' "$manifest" || { echo "The bundle at {{bundle_dir}} was built from a tree with uncommitted changes: commit them, then run just build-browser." >&2; exit 1; }
    test -z "$(git status --porcelain)" || { echo "The tree has uncommitted or untracked files, so the bundle is not this commit's alone: commit or remove them." >&2; exit 1; }

# Nothing uncommitted or untracked, so that what is tested and bundled is the commit
_committed:
    @test -z "$(git status --porcelain)" || { echo "just handover is for a commit, and these files are uncommitted or untracked:" >&2; git status --short >&2; exit 1; }

# A change handed over, run after its commit: the gates, the browser checks, the bundle built at that commit, and the page's tests against it. Not part of check, since CI has neither the wasm32 target nor the browsers
handover: _committed check check-browser build-browser (_bundle-fresh 'committed') page-test

# Format this crate in place, leaving its path dependencies in ../petritype-rs alone
fmt:
    cargo fmt

# Report on free space, build output and dependencies; deletes nothing
housekeeping *FLAGS:
    @python3 scripts/housekeeping.py check --free-limit-gb 50 --cargo-limit-gb 60 --stale-limit-gb 5 {{FLAGS}}

# List the build output this Rust can never use again; --yes deletes it
housekeeping-clean *FLAGS:
    @python3 scripts/housekeeping.py clean {{FLAGS}}
