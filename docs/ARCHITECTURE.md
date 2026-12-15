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
| `oneiric-loopback` | The local-only request policy (no `Origin`, loopback `Host`) for every HTTP surface | Know about the protocol or GPUI |
| `oneiric-client` | Rust protocol client used by the desktop app and tests | Depend on the engine |
| `oneiric-test-support` | In-process daemon, fixed clock, fixtures | Be a normal dependency |
| `oneiric-ui` | GPUI views, view-models, the `gallery` binary | Talk to the daemon directly |
| `oneiric` | The desktop binary and its library: window wiring, connection thread, input driver, dev-only automation server | Hold logic a view-model could |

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

## The desktop app, end to end

```
 "New thread" click or Enter
   → ThreadListView::submit           (oneiric-ui; reads the composer text)
   → ThreadListModel::submit_create_thread   (view-model: WireCommand, or
                                       "not sent" if not connected)
   → CommandSink::send                (trait in oneiric-ui; the desktop app's
                                       sink is a channel to the connection thread)
   → connection thread                (oneiric::connection; selects over
                                       daemon messages and outgoing commands)
   → Client::send_command → oneiricd  (the path above)
   ← accepted/rejected and thread_created events
   ← Update::Message → ThreadListModel::apply → re-render
```

Views never talk to the daemon; they hold an injected `CommandSink`. The UI
does not validate titles: it sends what was typed and shows the daemon's
`rejected` reason in the status line. Rows appear only when the daemon's
event arrives, never optimistically; the composer is cleared once the
command is handed to the sink.

Nothing is queued while disconnected. If the view-model knows it is not
connected, it does not send and the composer keeps the text; the status line
says "command not sent: not connected to oneiricd". If the connection drops
between the hand-over and the socket (the connection thread is connecting,
waiting to retry, or the send fails), the thread answers `Update::NotSent` and
the status line says so. A command that was sent but whose reply was lost is
not retried; if the daemon committed it, its event arrives with the resume
replay.

`crates/oneiric/tests/click_through.rs` drives exactly this path: a GPUI
test window with the real view and connection thread against an in-process
daemon, clicking elements found by their debug selectors.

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
tests) send neither. The rule lives in `oneiric-loopback` so every HTTP
surface (also the automation server below) applies the same one.

## Automation surface (dev builds only)

So a coding agent can see and drive the real app, the desktop binary has an
off-by-default `automation` feature. `just dev` enables it; it then serves an
MCP server (official Rust SDK `rmcp`, streamable HTTP, stateless, JSON
responses) at `http://127.0.0.1:7879/mcp` (`--automation-port` overrides the
port). `.mcp.json` registers it for Claude Code; it exists only while the app
runs.

| Tool | Does |
|---|---|
| `screenshot` | `Window::render_to_image` of the live window; saves `.dev/shots/<name>.png`, returns path and image |
| `list_elements` | Tagged elements of the last frame: selector, role, label, bounds (logical px) |
| `click` | Mouse move, down and up at an element's centre, by selector |
| `type_text` | One keystroke per character into the focused element |
| `press_keys` | Keystrokes in GPUI notation (`enter`, `ctrl-a backspace`) |
| `state` | The thread list's view-model as JSON |

Input is real: `oneiric::driver` calls `Window::dispatch_event` and
`Window::dispatch_keystroke`, the entry points platform input uses, so hit
testing, hover, focus and key bindings apply. GPUI exposes debug-selector
bounds only to test contexts, so views tag actionable elements with
`oneiric_ui::elements::tagged`, which sets the debug selector (for tests)
and records selector, role, label and painted bounds in the
`ElementRegistry` global each frame (for the driver). Tool calls cross to
the GPUI main thread over a channel; the server runs on its own thread.

Security rules:

- Off by default, and `oneiric` refuses to compile with `automation` and
  without debug assertions, so a release build cannot contain it.
- Binds 127.0.0.1 only, and refuses (403) any request with an `Origin`
  header or a non-loopback `Host` (`oneiric-loopback`, as `oneiricd`);
  rmcp's own Origin validation is enabled as well.
- No auth: anything local that can reach the port can drive the window and
  read what it shows. It is for dev builds against `.dev` state only.
- Screenshot names are restricted to `[A-Za-z0-9_-]{1,64}`, so files land
  only in `.dev/shots/`.
- It needs GPUI's `test-support` (for `render_to_image`), which the feature
  enables through `oneiric-ui/capture`; normal builds stay without it.

## Not built yet

Pairing, per-install tokens and scoped auth (the daemon must stay on 127.0.0.1
until they exist),
the outbox and effect worker, persisted projections, provider turns, git,
terminals, and auto-starting the daemon from the desktop app.
