# Architecture

oneiric is a daemon with thin clients. `oneiricd` owns agents, git, terminals
and durable state and keeps running when windows close. Every client (the GPUI
desktop app, later an iOS app, and the test suite) speaks one versioned
WebSocket protocol to it. This is the shape T3 Code uses; see
`docs/adr/0001-daemon-and-clients.md`.

```
 desktop (GPUI)  ──┐
 iOS (later)     ──┼── WebSocket, JSON frames ──► oneiricd
 tests / CLI     ──┘                               │
                                   oneiric-server  (connections, handshake, resume)
                                         │
                                   oneiric-engine  (one thread: decide → commit → publish)
                                    │          │
                             oneiric-core   oneiric-store
                             (pure rules)   (SQLite, WAL)
```

## Crates

| Crate | Owns | Must not |
|---|---|---|
| `oneiric-core` | Domain types, `decide`, `State::apply` | Do IO, spawn, read the clock |
| `oneiric-protocol` | Wire messages, `PROTOCOL_VERSION`, JSON Schema | Contain behaviour |
| `oneiric-store` | The SQLite event log and every SQL statement | Know about the network |
| `oneiric-provider` | Provider trait, canonical provider events, capabilities | Name a specific provider |
| `oneiric-provider-replay` | Replaying recorded transcripts as a fake provider | Be used in release paths |
| `oneiric-engine` | The orchestrator thread; command ordering; publishing | Open sockets, depend on UI |
| `oneiric-server` | WebSocket protocol, handshake, resume; the `oneiricd` binary | Decide anything itself |
| `oneiric-client` | Rust protocol client used by the desktop app and tests | Depend on the engine |
| `oneiric-test-support` | In-process daemon, fixed clock, fixtures | Be a normal dependency |
| `oneiric-ui` | GPUI views, view-models, the `gallery` binary | Talk to the daemon directly |
| `oneiric` | The desktop binary: window plus connection thread | Hold logic a view-model could |

Planned next, each arriving with the slice that needs it: `oneiric-provider-acp`
(ACP client adapter), `oneiric-git` (git CLI, worktrees, hidden-ref
checkpoints), `oneiric-pty` (PTY, Job Objects, scrollback), `oneiric-term`
(`alacritty_terminal` grid and its GPUI element).

## A command, end to end

1. A client sends `{"type":"command","request_id":1,"command":{...}}`.
2. `oneiric-server` converts it to a `oneiric_core::Command` and calls
   `EngineHandle::execute`.
3. The engine thread calls `decide(&state, &command, ctx)` with the current
   time and the next thread id in `ctx`. A rejection commits nothing.
4. The store appends the events in one transaction and returns their `seq`s.
5. The engine applies them to its projection and broadcasts them.
6. Every connection forwards events with `seq` greater than the last one it
   sent; the requesting client also gets `accepted` or `rejected`.

## Resume

Every event log has a `log_id`, assigned when the database is created. A
client sends the `log_id` and the last `seq` it saw in `hello`. The server
subscribes to live events first, then replays the log after that `seq` in
batches, then streams live events, skipping anything already sent. A lagging
connection catches up from the store the same way.

The server trusts a resume point only if it names its own log and does not run
past the end of it. Otherwise (the state directory was wiped, the last commits
were lost, or the client last talked to another daemon) `welcome.reset` is
true and the whole log is replayed; the client discards what it had.
`resume_after: 0` asks for the whole log; no `resume_after` means live only.

## Local only, for now

`oneiricd` binds to 127.0.0.1, and that alone does not keep web pages out:
browsers let any site open a WebSocket to loopback, and DNS rebinding arrives
with a foreign `Host`. So the server refuses (403) every upgrade that carries
an `Origin` header or a non-loopback `Host`. Real clients (the desktop app,
tests) send neither.

## Not built yet

Pairing, per-install tokens and scoped auth (the daemon must stay on 127.0.0.1
until they exist),
the outbox and effect worker, persisted projections, provider turns, git,
terminals, and auto-starting the daemon from the desktop app.
