# The one command surface for humans and agents. Run `just` to list recipes.
# Scope work to one crate with -p, e.g. `just check -p oneiric-core`.

set windows-shell := ["powershell.exe", "-NoLogo", "-NoProfile", "-Command"]

default:
    @just --list

# Format check, clippy (warnings are errors) and tests. Pass -p <crate> to scope.
check *args:
    cargo fmt --all --check
    cargo clippy --all-targets {{ if args == "" { "--workspace" } else { args } }} -- -D warnings
    cargo nextest run --no-tests=warn {{ if args == "" { "--workspace" } else { args } }}

# Clippy and tests for the dev-only features (`automation`, `capture`), as CI runs them.
check-features:
    cargo clippy -p oneiric --all-targets --features automation -- -D warnings
    cargo clippy -p oneiric-ui --all-targets --features capture -- -D warnings
    cargo nextest run --no-tests=warn -p oneiric --features automation

# Run tests through nextest, e.g. `just test -p oneiric-core decide`.
test *args:
    cargo nextest run --no-tests=warn {{ args }}

# Format everything.
fmt:
    cargo fmt --all

# Apply clippy's machine-applicable fixes, then format.
fix:
    cargo clippy --fix --allow-dirty --allow-staged --workspace --all-targets
    cargo fmt --all

# List pending insta snapshots (needs cargo-insta); review each before accepting.
snapshots:
    cargo insta pending-snapshots

# Render one UI component to .dev/shots/<component>.png. Read the image afterwards.
gallery component="thread-list":
    cargo run -p oneiric-ui --bin gallery --features capture -- {{ component }} --out .dev/shots/{{ component }}.png

# Run the daemon in the foreground against .dev/state.
daemon:
    cargo run -p oneiric-server --bin oneiricd -- --state-dir .dev/state

# Run the desktop app against a running daemon.
app:
    cargo run -p oneiric

# Daemon in the background plus the desktop app; the daemon stops when the app exits.
# The app serves the dev-only automation MCP server on http://127.0.0.1:7879/mcp.
[windows]
dev:
    cargo build -p oneiric-server -p oneiric --features oneiric/automation
    $daemon = Start-Process -PassThru -NoNewWindow -FilePath target/debug/oneiricd.exe -ArgumentList '--state-dir','.dev/state'; try { ./target/debug/oneiric.exe } finally { Stop-Process -Id $daemon.Id }

[unix]
dev:
    cargo build -p oneiric-server -p oneiric --features oneiric/automation
    ./target/debug/oneiricd --state-dir .dev/state & daemon=$!; trap "kill $daemon" EXIT; ./target/debug/oneiric

# Supply-chain checks: licenses, advisories, bans (crate boundaries), sources.
deny:
    cargo deny check
