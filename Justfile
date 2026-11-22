# Every gate to pass before a hand-over is `just check`. Each recipe also runs on its own.
# The build reads petritype and petritype-runner from ../petritype-rs by path.

# The runners tests/remote_process.rs spawns: these defaults, or the variables when set
rust_runner := env('PETRITYPE_RUNNER_BIN', '../petritype-rs/target/debug/examples/parcel_runner')
python_runner := env('PETRITYPE_PYTHON_RUNNER', 'uv run --directory ../petritype python -m petritype.runner --module tests.protocol_nets.parcel_distribution')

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

# Format this crate in place, leaving its path dependencies in ../petritype-rs alone
fmt:
    cargo fmt
