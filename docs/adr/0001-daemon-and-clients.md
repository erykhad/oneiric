# 0001: A daemon owns everything; every UI is a protocol client

Status: accepted (2026-12-15)

## Context

oneiric must keep agents running when a window closes or crashes, support
remote control from a phone or another machine, and later serve an iOS app.
Rust was chosen for performance, which rules out Electron, Tauri and other
webview shells.

## Decision

`oneiricd` owns agents, git, terminals and state. The desktop app connects to
it over the same versioned WebSocket protocol as every other client, on
loopback by default. Remote access will add one-time pairing and scoped
sessions before the daemon listens beyond loopback.

## Consequences

- The protocol is designed first and tested at its boundary on every run.
- The desktop app can be rebuilt or restarted without stopping agent work.
- A second client (iOS, Swift) reuses the daemon unchanged; its protocol types
  come from the JSON Schema in `oneiric-protocol`.
- Loopback serialization costs little next to agent latency; terminal output
  will need flow control and may use binary frames.
