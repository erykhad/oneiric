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
| `oneiric-process` | Spawning, waiting for and killing processes | Kill anything it did not spawn |
| `oneiric-update` | Release manifests, install layout, staging, apply; `oneiric-updater`, `oneiric-launcher` | Touch SQL (it calls `oneiric-store`) |
| `oneiric-install` | What the daemon shares with the updater: trial handshake files, atomic writes, the per-user state directory | Do network, archive or signature work |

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

## Updates

Design and trust model: `docs/adr/0004-self-built-updater.md`; releasing:
`docs/RELEASING.md`. A per-user install keeps each version side by side:

```
%LOCALAPPDATA%\Programs\oneiric\
  oneiric-launcher.exe   shortcuts start this; it runs the current version's app
  version.json           {"current": "0.2.0", "previous": "0.1.0"}
  versions\<version>\    oneiric.exe, oneiricd.exe, oneiric-updater.exe
  updates\               install id, update.lock, snapshots, pending/last update records

%LOCALAPPDATA%\oneiric\state\   an installed daemon's state (kept on uninstall)
  state.sqlite           the event log; state.sqlite.lock is held by the running daemon
  state.sqlite.updating  the update fence (update id, run token, install root): present from before an update's snapshot until its outcome is recorded
```

1. **Check**: fetch `manifest-<channel>.json` and its `.minisig` from the
   latest GitHub release; verify against the key compiled in from
   `ONEIRIC_UPDATE_PUBLIC_KEY`; refuse expired, downgrading, wrong-channel or
   too-old cases; apply the rollout fraction (`oneiric_update::check`).
2. **Stage**: download the zip, check size and SHA-256 from the signed
   manifest while streaming, unpack into a staging directory (capped in
   size), check it holds every program, then rename it to
   `versions\<new>\`. The running version, the previous one and the target
   of an update in flight are never touched.
3. **Apply** (`oneiric-updater apply`, out of process, holding
   `updates\update.lock`): record the pending update with a fresh run
   token, wait for the old daemon's PID to exit, take the database lock (the
   proof no daemon uses the state), fence the state for this run (refusing
   another update's pending fence, lifting one nobody owns), check free
   space, snapshot SQLite, start `oneiricd --trial-dir --update-id` with no
   inherited handles, which takes the lock, migrates, probes an append,
   loads the whole log into its engine, binds, writes `ready.json` (within
   60 s plus 1 s per MiB of database) and serves no one until the updater
   writes `commit` (holding the run token) after switching `version.json`.
   A failure before the snapshot exists aborts with nothing changed; a
   later one kills the trial, takes the lock, and, if the fence is still
   this run's, restores the snapshot, records the rollback as final, lifts
   the fence, and starts the old version (if the fence went away while it
   waited, it keeps the database and records the update as abandoned).
   Anything that cannot be finished stays pending, and `oneiric-updater
   recover` finishes it the same way (or, with `--abandon`, gives it up
   keeping the database); it also lifts a fence no update owns. A fence is
   owned while the install root that set it has its run pending, so two
   install roots on one state never lift each other's live fence.

Today each step is an `oneiric-updater` subcommand. The daemon deciding when
to update (after quiescing turns) and spawning the updater, and the protocol
events and UI that show it, come in a later slice.

## Not built yet

Pairing, per-install tokens and scoped auth (the daemon must stay on 127.0.0.1
until they exist),
the outbox and effect worker, persisted projections, provider turns, git,
terminals, and auto-starting the daemon from the desktop app.
