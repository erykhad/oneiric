# 0021: A new worktree runs the user's setup script before the thread's first turn

Status: accepted (2026-12-20; amended the same day: setup steps, retry)

## Context

A thread's worktree (ADR 0014) is a fresh checkout: no `node_modules`, no
build, only the untracked files `.worktreeinclude` names. The design
canvas's Git & GitHub page asks for a setup script: board 15 (settings)
has "Setup script: Runs in each new worktree, after the files listed in
.worktreeinclude are copied in" (`pnpm i`), and board 1 (the new-thread
screen) shows "Run the setup script when the worktree is ready". Conductor,
Orca and Superset run such a script; the agent otherwise spends its first
turn installing dependencies, or fails on their absence.

## Decision

- **One user setting, `git.setupScript`** (ADR 0006, scope `user`), as
  board 15 has it: a command line, blank or unset for none. It is read
  when the thread is made (the daemon puts it into
  `CreateThreadInWorktree`, and `WorktreeRequested` records it), so the
  steps to come are known at once, and again when the user retries (the
  failure may have been the script's own).
  A per-project script waits for project settings (ADR 0006's layers);
  board 1's per-thread "run it" checkbox waits for the new-thread screen
  that has it.
- **It runs inside `Effect::CreateWorktree`**, which carries the script.
  After `git worktree add` the executor reports `StartWorktreeCopy`
  (event `WorktreeCopyStarted`, the path), copies the `.worktreeinclude`
  files, then reports `StartWorktreeSetup` (event `WorktreeSetupStarted`,
  with the path and script) instead of `RecordWorktree`, runs the script,
  and ends the effect with `EndWorktreeSetup` (event `WorktreeSetupEnded`,
  with the failure if any). No script: `RecordWorktree` as before.
- **Its steps are data the daemon sends.** The core turns the worktree's
  state into steps (`Worktree::setup_steps`): making it, copying files
  in, and the script when there is one, each pending, running, done or
  failed with its message (and the script's output). The thread's row
  carries them (`WireWorktree.setup`: the steps, the script, `can_retry`,
  `can_skip`) until the worktree is ready with no failure; the desktop
  app lists them over the composer and draws nothing it works out
  itself. The composer's worktree hint shows only once the steps are
  gone, and the sidebar row keeps its short status, named after the
  running step ("Making worktree…", "Copying files…", "Setting up…"),
  or "Setup failed", "Worktree failed".
- **A failed step can be retried** (`RetryWorktree`, wire
  `retry_worktree_setup`), from where it failed: `git worktree add` again
  if git could not make it (taking up what an interrupted attempt left:
  a worktree git made is kept, a folder git does not know is deleted, a
  branch git made is checked out rather than made again), the copies again (in the worktree git made)
  if they failed, the script again (as the settings give it now, without
  copying over files the user may have changed) if it failed. The retry
  is an event (`WorktreeRetried`, with the script) and asks for
  `CreateWorktree` again with a `start` (`Add`, `Copy`, `Script`), so it
  survives a restart like the first attempt. A script retried with no
  script set any more is gone past, as by "Continue without setup".
  Retrying a failed script resumes the queue its failure paused: once it
  succeeds, what waited goes.
- **"Continue without setup"** (`SkipWorktreeSetup`, wire
  `skip_worktree_setup`, event `WorktreeSetupSkipped`) clears a failed
  script's warning, resumes the queue and sends what waited. Sending a
  message still does the same.
- **Through `oneiric-process`'s `Script`**: `cmd.exe /d /s /c` (from the
  system folder) on Windows, `/bin/sh -c` elsewhere, the line passed as
  typed; in a process tree (job object or process group), with no input,
  for at most 15 minutes, `ONEIRIC_ROOT_PATH` set to the project's
  folder. Stdout and stderr are kept together; the last 8 KiB go into the
  failure. Whatever the script leaves running when the shell exits is
  stopped: a setup script prepares, it does not start servers.
- **Its end is an event.** It changes what the thread can do (messages
  wait for it, the queue may pause), clients must see it after a restart,
  and the output explains a failure the user may only look at later.
- **Messages wait for it**, as for the worktree (ADR 0014): a worktree
  being set up queues messages, refuses "send now" and git actions
  (`WorktreeNotReady`), and is not yet the thread's working folder. On
  success the first queued message goes, unless the queue is paused or
  the thread hidden.
- **A failure warns; it does not block.** A failed script (non-zero exit,
  timeout, could not start) leaves the worktree ready with a
  `setup_failure` (its message and output) and pauses the queue, so what
  waited does not run on a half-prepared checkout unasked. The row says
  "Setup failed"; the failed step over the composer shows the message,
  the output's last lines, Retry and "Continue without setup". Sending a
  message resumes the queue; the failure is cleared when the thread's
  next turn starts. A worktree that could not be made at all still
  refuses messages (ADR 0014) until a retry makes it. Blocking the thread was rejected: the user, or the agent, can
  often fix what failed (a missing tool, a lockfile) from inside it.
- **Deleting the thread stops it.** The removal (ADR 0014's
  `RemoveWorktree`) sets the thread's cancel flag the moment it starts,
  in commit order; the setup holds the thread's worktree lock while it
  runs, so the removal waits for the tree to be killed, then removes the
  folder and branch. The script's end is then not reported: the thread is
  gone.
- **A stopping daemon stops it too**, and reports the setup failed ("The
  daemon stopped before the setup script finished.") within the engine's
  grace period. If it cannot, the effect's interruption at the next start
  (`FailWorktree`) fails the setup, not the worktree, which is there. It
  is not run again blindly (ADR 0009).

## What others do (read 2026-12-20, from source)

- **T3 Code** (`pingdotgg/t3code`): per-project scripts flagged
  `runOnWorktreeCreate`, run in a terminal the user can open, blocking
  unless `async`. The server tracks stages in memory (check project,
  fetch, checkout, submodules, setup script, agent; pending, running,
  done, skipped, warning, failed, with an output tail) and streams them;
  the web card shows them under the first message with a 4-line tail and
  Cancel. A blocking script's failure fails the run's workspace
  preparation, which `prepared-run.retry` runs again; an async one only
  marks its stage failed.
- **Orca** (`stablyai/orca`, orca.dev): `orca.yaml` `scripts.setup`
  and/or a local hook, with run and approval policies, in a "Setup"
  terminal (`set -e`; `.cmd` on Windows). The agent starts at once by
  default (`setupAgentStartupPolicy: start-immediately`) or waits for a
  successful setup. The creation panel lists prepare, fetch, create,
  setup and start-agent steps, and a failed creation shows its error
  with Retry and Cancel.
- Kept from the first version: the user's own script (not the
  repository's), a failure that warns rather than blocks (as T3 Code's
  async scripts and Orca's default), the end in the log. Taken from
  them: steps the user can follow, and Retry. Not yet: Cancel (deleting
  the thread stops it), a live output tail (the output is kept, not
  streamed), timings, the agent as a step.

## Alternatives rejected

- **A separate effect for the script**: the worktree lock and the
  cancellation would span two effects, and a restart between them would
  leave a made worktree with no setup and nothing to report it.
- **A script file in the repository** (`.oneiric/setup`, Conductor's
  `conductor.json`): a repository could then run code on the user's
  machine as soon as a thread is made in it. Repository-defined scripts
  need folder trust first.
- **Running it without a shell**: `pnpm install && cp …` is what people
  write; the shell is the point, and the line is the user's own.
- **Progress kept in memory only** (as T3 Code's tracker): a client that
  connects after a restart would see no steps, and a retry would have no
  event to start from. Two small events (`worktree_copy_started`,
  `worktree_retried`) cost little.
- **Steps worked out by the client** from the worktree's status: the
  client would need to know which step failed and what may be retried;
  the daemon knows.
- **Retrying from the beginning every time**: a made worktree's branch
  and folder would stop `git worktree add`, and a retried script would
  copy the include files over the user's changes.
- **No time limit**: a script waiting for input that never comes (it has
  none) or a server started by mistake would hold the thread's messages
  forever.

## Consequences

- `SCHEMA_VERSION` 17 (unreleased, so the steps and retry add to it):
  the `worktree_setup_started`, `worktree_setup_ended`,
  `worktree_copy_started`, `worktree_retried` and `worktree_setup_skipped`
  events, and `create_worktree`'s optional `setup_script` and `start`
  (and `worktree_requested`'s `setup_script`); a build at 16 refuses the
  log.
- Protocol 1 gains, additively, the worktree's `setting_up` state, its
  `setup_failure` and `setup` (steps, script, `can_retry`, `can_skip`;
  Retry is not offered for a script while a git action runs), a failed
  worktree's `path` when git made it (so deleting the thread says its
  folder and branch go),
  the `retry_worktree_setup` and `skip_worktree_setup` commands, and the
  `git` settings group (`setupScript`, `confirmDefaultBranchCommit`).
- The settings window's Source Control section lists, under
  "Repositories", the setup script, and whether
  the git button asks before committing on the default branch (board 15's
  Safety switch; the guard is ADR 0017's). Board 15's other settings
  (branch from, branch names, pull requests, what happens on GitHub) wait
  for the behaviour they configure.
- Not yet: running the script again on a worktree that is ready, a
  per-project script, a timeout setting, cancelling a setup without
  deleting the thread, and its output as it runs.
