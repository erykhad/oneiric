# 0012: Claude waits out a usage limit itself, and a restart takes the wait up again

Status: accepted (2026-12-19)

## Context

A Claude plan has a five-hour and a weekly usage window. When a turn hits
one, the user wants the thread to go on by itself once the window resets,
not to come back hours later and type "continue".

What `claude` 2.1.352 has for this (`sdk.d.ts` in
`@anthropic-ai/claude-agent-sdk` 0.3.352, which matches it):

- **`autoContinueAtUsageLimit`**, a setting: "When a claude.ai usage limit
  stops your session, wait for the limit to reset and continue the task
  automatically." It can be given at start in the `--settings` object and
  changed later with the `apply_flag_settings` control request, which
  "merges the provided settings into the flag settings layer".
- While it waits, the turn stays open and `claude` reports
  `system/api_retry` with `usage_limit { rate_limit_type, resets_at }`.
  "One wait lasts at most six hours, so a retry can come before
  `resets_at` and be refused again."
- **`CLAUDE_CODE_RESUME_INTERRUPTED_TURN`**: a `claude` started with it on
  `--resume` re-runs the session's interrupted turn by itself, its frames
  marked `resume_reason: "interrupted_turn"`.

The adapter already maps the wait (`RunEvent::WaitingForUsageLimit`, the
thread's `waiting_for_usage_limit` status, ADR 0011's wait entry) and a turn
the limit stops (`usage_limited`). Zed shows plan limits
(`crates/claude_limits`, `crates/claude_usage`) but does not go on by
itself. T3 Code's recovery was not available to read for this decision.

A `claude` dies with the daemon (ADR 0008, 0009), so a wait does too.

## Decision

- **Claude does the waiting.** oneiric adds no timer, no "continue"
  prompt and no retry counter. A thread's `claude` starts with
  `autoContinueAtUsageLimit` in the one `--settings` object it already
  gets. Its value is the thread's own choice, else the user's setting.
- **On by default, per thread.** `providers.claude.autoResume` (user
  scope, `true` by default) is the setting. A thread can choose on, off,
  or follow the setting (`set_auto_resume`, the thread's
  `AutoResumeSet` event, its row's `auto_resume`). When either changes
  while the thread's `claude` runs, the executor sends
  `apply_flag_settings` with `{"autoContinueAtUsageLimit": v}`
  (`Effect::ApplyAutoResume` for the thread's choice; the settings feed
  for the setting).
- **Turning it off while a turn waits ends the turn usage-limited.** The
  run also interrupts that turn, and the adapter ends it
  `UsageLimited { resets_at }`, as it would have ended had `claude` not
  waited. With auto-resume off, a limited turn ends usage-limited as
  before ("Limited · 2h 14m"), and nothing is scheduled.
- **A restart takes the wait up again.** A daemon that stops while a turn
  waits does not interrupt the turn: it closes `claude` and reports the
  effect's end as `EndInterruptedTurn`, as a crash would at the next start
  (ADR 0009's `interrupted()`). For a turn that was waiting, `decide`
  asks for `Effect::ResumeTurn`: the session reopened with `--resume` and
  `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1`, which re-runs the turn. The turn
  stays running and waiting meanwhile, and its first reply ends the wait.
  `decide` does this only if the reset is less than 24 hours before
  `ctx.now` (`RESUME_WITHIN_MS`; the core never reads the clock), a reset
  and a provider session are known, the user was not stopping the turn,
  and the thread has not turned auto-resume off. Otherwise the turn ends
  usage-limited (interrupted, if the user was stopping it), and the user
  goes on by hand. That the turn was waiting at all says auto-resume was
  on for it, so the setting itself, which the core does not know, is not
  needed. A `ResumeTurn` for a thread whose process already runs (the
  interruption decided twice) changes nothing.
- **Stop and turning it off still work on a reopened turn.** If the user
  stops the turn before the reopened `claude` has begun it, the executor
  ends the turn interrupted and closes that `claude`, since no recording
  shows whether it always begins; if auto-resume goes off then, it ends the
  turn usage-limited the same way. A usage-limited end that names no reset
  keeps the one its wait named (`decide`), and a daemon that stops while
  the reopened `claude` is still starting leaves the turn for the next
  start, as it does a waiting one.
- **Schema 9.** The `auto_resume_set` event and the `resume_turn` and
  `apply_auto_resume` effects are new; `run_turn` rows gain an optional
  `auto_resume`.

## Considered options

- **A daemon timer that sends "continue" at the reset** (what users do by
  hand). It needs a clock in the daemon's decisions, a prompt that changes
  the conversation, and a guess of when the limit really lifts. Claude's
  own wait keeps the turn whole and retries on the server's word.
- **Interrupting a waiting turn at every daemon stop**, as other turns
  are. Then every update or quit would lose the wait, and the turn would
  need the user again.
- **Always taking a wait up again after a restart, however old.** A turn
  that waited for a weekly limit and finds the daemon back a week later is
  likely stale; 24 hours past the reset is long enough for an overnight
  shutdown and short enough not to wake old work.
- **No per-thread choice.** One setting cannot keep a long refactor going
  overnight while leaving an exploratory thread alone.

## Consequences

- None of this has been seen with a live limit hit; the synthetic files in
  `fixtures/claude-code/synthetic/` (`usage-limit-wait`,
  `usage-limit-resume`, `usage-limit-turn-off`) stand in for recordings. A
  live run must confirm:
  - that headless stream-json honours `autoContinueAtUsageLimit` (the SDK
    describes it for the interactive limit dialog);
  - what `claude` does after repeated refusals (a wait lasts at most six
    hours; whether it then ends the turn, and how);
  - whether `apply_flag_settings` takes effect mid-wait, and what `claude`
    sends after the interrupt that follows turning it off;
  - what `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` does for a turn that was
    waiting (whether it re-runs it at once, waits again, or does nothing).
- The recorder has the `usage-limit-turn-off` scenario for the third
  point; the others are `usage-limit-wait` and `usage-limit-resume`.
- An inherited `CLAUDE_CODE_RESUME_INTERRUPTED_TURN` or
  `CLAUDE_CODE_RESUME_REASON` is removed from every `claude`'s environment,
  so only a reopened turn sets it.
- The setting turned off while the daemon is down does not stop a turn
  that was waiting from being reopened: the reopened `claude` starts with
  the setting off and ends the turn as `claude` does with it off.
