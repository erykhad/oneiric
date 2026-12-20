# 0021: A new worktree runs the user's setup script before the thread's first turn

Status: accepted (2026-12-20)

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
  when a worktree has just been made, so the script a thread ran is the
  one the settings gave then, and that script is recorded in the event.
  A per-project script waits for project settings (ADR 0006's layers);
  board 1's per-thread "run it" checkbox waits for the new-thread screen
  that has it.
- **It runs inside `Effect::CreateWorktree`.** After `git worktree add`
  and the `.worktreeinclude` copies, the executor reports
  `StartWorktreeSetup` (event `WorktreeSetupStarted`, with the path and
  script) instead of `RecordWorktree`, runs the script, and ends the
  effect with `EndWorktreeSetup` (event `WorktreeSetupEnded`, with the
  failure if any). No script: `RecordWorktree` as before.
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
  "Setup failed", the composer's hint shows the output's last lines and
  "Sending a message goes on without it." Sending a message resumes the
  queue; the failure is cleared when the thread's next turn starts. A
  worktree that could not be made at all still refuses messages (ADR
  0014). Blocking the thread was rejected: the user, or the agent, can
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
- **No time limit**: a script waiting for input that never comes (it has
  none) or a server started by mistake would hold the thread's messages
  forever.

## Consequences

- `SCHEMA_VERSION` 16: two events; a build at 15 refuses the log.
- Protocol 1 gains, additively, the worktree's `setting_up` state and
  its `setup_failure`, and the `git` settings group (`setupScript`,
  `confirmDefaultBranchCommit`).
- The settings window's Source Control section lists, under
  "Repositories", the setup script, and whether
  the git button asks before committing on the default branch (board 15's
  Safety switch; the guard is ADR 0017's). Board 15's other settings
  (branch from, branch names, pull requests, what happens on GitHub) wait
  for the behaviour they configure.
- Not yet: running the script again on a ready worktree, a per-project
  script, and a timeout setting.
