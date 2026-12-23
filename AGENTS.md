# oneiric

Native, local-first app that drives coding agents. The `oneiricd` daemon owns
all execution and state; the GPUI desktop app (Windows first, macOS later) and
a later iOS app are thin clients of its WebSocket protocol.

## Commands

- `just check -p <crate>`: fmt check, clippy (warnings are errors) and tests for
  one crate. Before saying you are done, run it for each crate you changed, and
  for the crates that use it if you changed a shared one. Show the summary lines.
- `just test -p <crate> <filter>`: run specific tests. Never run bare `cargo test`.
- `just gallery <component>`: render a UI component to `.dev/shots/<component>.png`.
  Read the image before claiming a UI change works.
- `just dev`: daemon and `oneiric-dev` (the desktop app plus the dev-only
  automation MCP server on 127.0.0.1:7879; see the run-app skill) against
  `.dev/state` with no real data.
- `just deny`: licenses, advisories and crate-boundary bans.
- `just installer`: release zip and per-user installer into `target/dist`
  (needs Inno Setup 6; see `docs/RELEASING.md`).

## Invariants

- `oneiric-core` does no IO, spawns nothing and never reads the clock; time and
  IDs arrive in `DecideContext`.
- Decisions never do IO. Side effects run after commit, never inside `decide`
  or a store transaction.
- Only `oneiric-store` touches SQL. Only `oneiric-protocol` defines wire types.
  Only `oneiric-ui`, `oneiric` and `oneiric-automation` depend on gpui
  (enforced by `just deny`).
- Dev-only tooling lives in `oneiric-automation` (driver, MCP server,
  `oneiric-dev`). Nothing that ships depends on it (for `oneiric` Cargo
  forbids it: a dependency cycle; `just deny` keeps `rmcp` inside it), and the
  shipped crates carry no dev-only features or `cfg` branches, except test
  helpers behind a feature named exactly `test-support`, enabled only from
  `[dev-dependencies]`. A dev tool that needs to watch a shipped crate does
  it through a runtime hook it installs (e.g. `oneiric-ui`'s
  `LayoutObserver`), which the shipped app leaves empty.
- Clients talk to the daemon only through the protocol. Nothing but
  `oneiric-server` depends on `oneiric-engine`.
- Behaviour belongs in the daemon. If a client would need logic the daemon
  could compute, compute it in the daemon and send the result as data.
- Protocol changes are additive within a `PROTOCOL_VERSION`; anything else bumps
  it. Until the first release, `PROTOCOL_VERSION` stays 1 and changes in place.
  The schema snapshot in `oneiric-protocol` shows every change; review it.
- Tests go where their subject is. One module (private items included) is
  tested next to it in `#[cfg(test)] mod tests`, even with real local
  resources that module touches (temp files, SQLite, a loopback socket, a GPUI
  test window, child processes it starts). A crate as others see it (public
  API only), a real daemon (`TestDaemon`, a clippy error outside `tests/`) or
  a built binary (`CARGO_BIN_EXE_*`, which Cargo sets only there) goes in the
  crate's `tests/it/`, as a module of its `main.rs`: a file directly in
  `tests/` is one more program to link on every build. A binary's tests live
  in the package that owns it; if they assert another crate's behaviour, the
  file header says so. Never add `#[doc(hidden)] pub` items just so `tests/`
  can reach internals.
- UI logic lives in `oneiric_ui::view_model` with plain unit tests. Views stay
  thin. Long lists are always virtualized (`uniform_list` or gpui-component lists).
- Provider adapters declare only capabilities the provider really has and never
  emulate a missing one.

## Never

- Kill a process by name. Kill only a PID you captured when you spawned it.
- Edit or delete a failing test to make it pass.
- Hand-edit dependency versions. Use `cargo add -p <crate>` and say why.
- Use `unwrap`/`expect` outside tests, or `std::process::Command` outside
  `oneiric-process` (clippy enforces both).
- Run a dev build against real user data or bind the daemon beyond 127.0.0.1;
  pairing and auth do not exist yet.
- Commit plans, research notes or scratch files. Use `.scratch/` (ignored).

## Windows

- Hooks run in Git Bash. `just` recipes run in PowerShell.
- A running `oneiric.exe`/`oneiricd.exe` locks its file; stop it before rebuilding.
- The first GPUI build takes about five minutes; later builds are incremental.

## Read first

`docs/ARCHITECTURE.md` (crate map and data flow), `docs/adr/`, `GLOSSARY.md`.
