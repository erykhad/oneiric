# oneiric

A native, local-first GUI for coding agents. A Rust daemon (`oneiricd`) owns
agents, git, terminals and state; a GPUI desktop app and, later, an iOS app
connect to it as clients.

> [!WARNING]
> **oneiric is not released yet.** There are no installers, downloads or
> updates, and nothing here is ready for real use. The protocol and on-disk
> state may change incompatibly at any time.

Status: early scaffold. The daemon, the protocol (with resume) and the event
store work, and the desktop app shows the threads the daemon streams and
creates new ones, runs them on the user's own Claude Code, shows their git
changes, and has a terminal panel per thread.

## Building from source (Windows 11)

Prerequisites: Rust via rustup (the pinned toolchain installs itself from
`rust-toolchain.toml`), Visual Studio Build Tools, Git for Windows, and
`cargo install just cargo-nextest cargo-deny cargo-insta`.

```
just check            # fmt, clippy, tests
just dev              # daemon + oneiric-dev (desktop app + dev-only MCP server) against .dev/state
just gallery          # render the workspace to .dev/shots/workspace.png
just deny             # licenses, advisories, crate-boundary bans
```

While `just dev` runs (and only then), `oneiric-dev` (the desktop app built
with the dev-only `oneiric-automation` crate) serves an MCP
server at `http://127.0.0.1:7879/mcp` that lets a coding agent screenshot,
inspect, click and type into the window. `.mcp.json` registers it for Claude
Code. The shipped `oneiric` binary cannot contain it (a dependency cycle); see
`docs/ARCHITECTURE.md`.

## Releases and updates

Not released yet. The release pipeline (per-user Inno Setup installer,
minisign-signed update manifest on GitHub Releases, side-by-side versions
with rollback) is described in `docs/RELEASING.md` and
`docs/adr/0004-self-built-updater.md`. `just installer` builds the installer
locally.

## Where things are

- `crates/`: the Cargo workspace; see `docs/ARCHITECTURE.md` for what each crate owns.
- `docs/adr/`: decisions that are expensive to undo.
- `AGENTS.md`: instructions for coding agents (`CLAUDE.md` imports it).
- `.claude/`: Claude Code hooks (format on edit, clippy before stopping) and project skills.
