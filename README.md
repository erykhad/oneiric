# oneiric

A native, local-first GUI for coding agents. A Rust daemon (`oneiricd`) owns
agents, git, terminals and state; a GPUI desktop app and, later, an iOS app
connect to it as clients.

Status: scaffold. The daemon, protocol (with resume), event store and a thread
list in the desktop app work end to end; providers, git and terminals do not
exist yet.

## Quick start (Windows 11)

Prerequisites: Rust via rustup (the pinned toolchain installs itself from
`rust-toolchain.toml`), Visual Studio Build Tools, Git for Windows, and
`cargo install just cargo-nextest cargo-deny cargo-insta`.

```
just check            # fmt, clippy, tests
just dev              # daemon + desktop app against .dev/state
just gallery          # render the thread list to .dev/shots/thread-list.png
just deny             # licenses, advisories, crate-boundary bans
```

## Where things are

- `crates/`: the Cargo workspace; see `docs/ARCHITECTURE.md` for what each crate owns.
- `docs/adr/`: decisions that are expensive to undo.
- `AGENTS.md`: instructions for coding agents (`CLAUDE.md` imports it).
- `.claude/`: Claude Code hooks (format on edit, clippy before stopping) and project skills.
