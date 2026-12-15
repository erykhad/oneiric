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

# Prove the shipped binaries (oneiric, oneiricd) contain no dev-only tooling.
[windows]
ship-check:
    $found = cargo tree -p oneiric -p oneiric-server -e normal,build --prefix none | Select-String -Pattern '^(oneiric-automation|rmcp) '; if ($found) { $found; throw 'a shipped binary depends on dev-only tooling' } else { 'ship-check ok: no oneiric-automation or rmcp in oneiric/oneiricd' }

[unix]
ship-check:
    if cargo tree -p oneiric -p oneiric-server -e normal,build --prefix none | grep -E '^(oneiric-automation|rmcp) '; then echo 'a shipped binary depends on dev-only tooling'; exit 1; else echo 'ship-check ok: no oneiric-automation or rmcp in oneiric/oneiricd'; fi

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
    cargo build -p oneiric-server -p oneiric-automation
    $daemon = Start-Process -PassThru -NoNewWindow -FilePath target/debug/oneiricd.exe -ArgumentList '--state-dir','.dev/state'; try { ./target/debug/oneiric-dev.exe } finally { Stop-Process -Id $daemon.Id }

[unix]
dev:
    cargo build -p oneiric-server -p oneiric-automation
    ./target/debug/oneiricd --state-dir .dev/state & daemon=$!; trap "kill $daemon" EXIT; ./target/debug/oneiric-dev

# Supply-chain checks: licenses, advisories, bans (crate boundaries), sources.
deny:
    cargo deny check
