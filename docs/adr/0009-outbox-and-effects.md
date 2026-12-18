# 0009: Effects run from an outbox and report back as commands

Status: accepted (2026-12-18)

## Context

ADR 0003 says side effects "will run from an outbox after commit and report
back as commands". Running coding agents needs that now. In the first
caller, a provider for Claude Code, one agent process per active thread is
owned by an effect. Each message it writes comes back as a command (a
provider event observed). An approval is pending-request state that a later
effect answers by writing a reply to the process. That process dies with
the daemon (its Job Object is killed on close), so an effect can outlive
neither the daemon nor a crash, and the daemon must say so afterwards.
ADR 0007's clean-ups after a delete (stop the turn, remove the worktree,
purge the transcript) are effects of the same kind.

## Decision

- **Effects are data a decision returns.** `decide` returns a `Decision`:
  events and effects (`oneiric_core::Effect`). Core stays pure; an effect
  only says what should happen.
- **The outbox commits with the events.** `Store::commit` appends a
  decision's events and puts its effects in the `outbox` table in one
  transaction (schema 2), so an effect exists if and only if its events were
  committed. An effect's id is never used again (`AUTOINCREMENT`).
- **A result finishes its effect in the same transaction.** The engine
  starts each effect right after the commit that asked for it, through an
  executor (`oneiric_engine::Executor`, which real executors such as a
  provider supervisor implement). While it runs, an effect reports commands
  (`EffectContext::report`), decided and committed like any client's. Its
  future's output, a command or nothing, is its result: decided and
  committed in the transaction that deletes its outbox row. A result is
  therefore recorded exactly once, and finishing an effect twice is refused
  (`StoreError::EffectNotPending`). A result that `decide` rejects (its
  thread was deleted meanwhile) still finishes the effect, with nothing
  else committed. A result that cannot be committed leaves the effect
  pending. A finished row is deleted, not kept: the log already holds the
  decision that asked for the effect and the result.
- **After a restart, nothing is re-run blindly.** At start the engine
  decides `Effect::interrupted()` for every effect a previous run left
  pending, in commit order, and commits each as that effect's result.
  Effects own things that end with the daemon, and running one again could
  duplicate it (a second agent process, a reply written twice). Whether to
  ask for the effect again is up to `decide`, which sees the whole state,
  so a resume is a new effect from a decision, never a retry. Each effect
  is started at most once, and its result (or its interruption) is
  recorded exactly once. An effect whose task panics is reported
  interrupted in the same way.
- **Stopping is a signal, then a grace period.** `EngineHandle::shutdown`,
  or dropping the last handle, tells every effect it is stopping
  (`EffectContext::stopping`). The engine keeps committing what they report
  and return for up to 10 s (an agent gets 5 s to end its turn and 5 s to
  exit, as the Agent SDK allows), then drops the rest, which stay pending
  for the next start to report. So a long-lived effect says "interrupted by
  shutdown" by returning a command when it sees the signal, and one that
  cannot is reported at the next start.
- **Ordering.** Effects start in global commit order: the engine thread
  calls `Executor::run` for one effect at a time, so the executor sees them
  in the order they were committed. Once started, effects run concurrently
  as tasks on the daemon's runtime, with no order among them. One effect's
  reports are committed in the order it sends them. Effects are not
  serialized per thread: the agent process effect lasts as long as the
  thread is active, and the effect that answers one of its approvals must
  run during it. The executor that owns a thread's process orders what
  reaches that process.
- **No real effect exists yet.** In a release build `Effect` has no
  variants and `oneiricd` runs `NoExecutor`. `Command::Probe` and
  `Effect::Probe`, behind `oneiric-core`'s `test-support` feature (enabled
  only from `[dev-dependencies]`, through `oneiric-store`'s, which stores
  them), let the whole path be tested. They are temporary, a deliberate
  stretch of AGENTS.md's rule that test-support holds only test helpers,
  and go when the provider adds the first real effect.

## Alternatives rejected

- **A worker that polls the outbox table** on its own connection: added
  latency and a second writer. Starting effects from the engine right
  after the commit is as durable, because the row is the record and a
  restart reads the table.
- **Marking an effect done in a transaction of its own** after its result:
  a crash between the two would record the result twice.
- **Re-running unfinished effects at start** (at-least-once): duplicates
  side effects that cannot be undone; see above.
- **Serializing effects per thread**: deadlocks the agent and its approval
  replies; see above.
- **Effects writing events themselves**: every change goes through
  `decide`, so results are checked against the state like any command.
- **An engine generic over its executor**: `Arc<dyn Executor>` returning a
  boxed future keeps `EngineHandle` and `spawn` plain, at one allocation
  per effect.

## Consequences

- `Executor::run` runs on the engine thread and must not block; the work
  goes in the future it returns.
- `oneiricd` has no graceful shutdown yet: it runs until it is killed, so
  its effects are reported at the next start. A signal handler that calls
  `EngineHandle::shutdown` comes with the first effect that needs the
  grace period. The test daemon shuts its engine down when it restarts.
- Cancelling one running effect by a decision (stop this turn) is a new
  effect that the executor routes to the running one; there is no generic
  cancel by id.
