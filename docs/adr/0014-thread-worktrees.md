# 0014: A thread may work in its own git worktree, made by the daemon outside the repository

Status: accepted (2026-12-19)

## Context

ADR 0008 left "a worktree per thread" as a later opt-in. Git and GitHub
integration starts with it: every later step (status, the git button,
pull requests) works on a thread's branch. What other agent apps do, from
their own docs and source (read 2026-12-19; the full notes are the
research behind the canvas's Git & GitHub page, board 0):

- **Where worktrees go.** Most keep them outside the repository, in a
  folder of their own: Orca `~/orca/workspaces`, T3 Code
  `~/.t3/worktrees`, Conductor `~/conductor/workspaces/<repo>/<name>`,
  Codex `$CODEX_HOME/worktrees`, Sculptor `~/.sculptor/workspaces/`. A few
  keep them beside or inside it (Claude Code `.claude/worktrees/`, Crystal
  `<project>/worktrees/`, Zed `../worktrees`). Every one makes it a
  setting.
- **Copying ignored files.** A `.worktreeinclude` at the repository's
  root, in `.gitignore` syntax, names the untracked files (`.env`, say) a
  new worktree gets a copy of: Orca, Conductor, Codex and Claude Code all
  read it.
- **Branches.** Named at once and renamed after the first message (T3
  Code, Orca, Paradev, Conductor), named once from the task (Vibe Kanban,
  Sculptor), or none until asked (Codex and Zed start detached).
- **Git itself.** Every product whose mechanism could be read runs the
  `git` binary. Vibe Kanban kept libgit2 for reads only and wrote why:
  the CLI "refuses to clobber uncommitted tracked changes", and "we
  observed libgit2 corrupt repositories shared between WSL and Windows"
  (`BloopAI/vibe-kanban` `crates/git/src/cli.rs`).
- **By default or not.** Conductor, Vibe Kanban, Superset and Emdash
  always use one; T3 Code and Claude Code offer it per thread.

## Decision

- **Opt-in per thread, remembered per project.** `CreateThreadInWorktree`
  (wire: `create_thread_in_worktree`) starts a thread in a project that
  works in a worktree of its own; `CreateThread` stays as it was (ADR
  0008's default). The project row's `new_threads_in_worktree` says
  whether its last new thread asked for one, so the new-thread screen
  starts with that choice. It is derived from `ThreadCreated` and
  `WorktreeRequested`, so it needs no event of its own. A separate
  command, not a flag, so a worktree without a project cannot be asked
  for.
- **The daemon makes it, after the commit.** The decision commits
  `ThreadCreated` and `WorktreeRequested` (the branch) and asks for
  `Effect::CreateWorktree`. The executor (`DaemonExecutor` in
  `oneiric-server`) runs `git worktree add -b <branch> <path> HEAD` in
  the project's folder through `oneiric-git` and reports
  `RecordWorktree` (the path) or `FailWorktree` (git's own words).
  Interrupted by a restart, it fails ("The daemon stopped before the
  worktree was ready."): it may be half made, and is not made again
  blindly (ADR 0009).
- **Outside every repository.** The path is the daemon's worktrees folder
  (`worktrees` in its state directory), then `<project folder
  name>/thread-<id>`. Thread ids are never used twice, so projects whose
  folders share a name never collide. The state directory is per user in
  an installed build and `.dev/state` in a development one, so a dev
  daemon never writes worktrees among the user's real data.
- **The branch is `oneiric/thread-<id>`, from the checkout's current
  commit.** Renaming it after the first message and branching from a
  fetched `origin/<default>` (the canvas's new-thread screen) come later.
- **`.worktreeinclude` is copied in.** After `worktree add`, the untracked
  files and folders of the repository that its `.worktreeinclude` names
  (`git ls-files --others --ignored --directory --exclude-from`) are
  copied at the same paths. No file, nothing copied.
- **Messages wait for it.** While the worktree is being made, a message
  goes into the thread's queue (as during a turn) and "send now" is
  refused; when it is recorded, the queue's first message starts the
  first turn there, unless the queue is paused or the thread hidden.
  Once it failed, the thread takes no message: it has nowhere to run.
  Every turn of the thread then runs in it (`WorkingFolder::Worktree`).
- **The CLI, through `oneiric-process`.** `oneiric-git` resolves `git` on
  `PATH`, runs it without a console window, with no terminal prompt or
  editor, and returns git's message when it refuses.

## Alternatives rejected

- **A worktree for every thread by default**: still ADR 0008's reason:
  disk and setup cost the user did not ask for. The remembered choice
  makes it one click for those who want it everywhere.
- **`~/.oneiric/worktrees`**: visible in the home
  folder, as T3 Code's and Conductor's are, but a development daemon would
  write there too. A setting for the folder can come later.
- **Inside the repository** (`.oneiric/` in the project): every tool in
  the repository (watchers, test runners, search) would see a copy of it,
  and it needs an ignore rule.
- **libgit2 or gitoxide**: see the context; the CLI is what the user's own
  configuration, hooks and credentials already work with.
- **A flag on `create_thread`**: the wire-to-domain mapping cannot refuse,
  so a worktree with no project would have to be dropped silently.

## Consequences

- Schema 13: three events, the effect and the turn effects' optional
  `worktree` are new; a build at 12 refuses the log.
- Deleting or archiving a thread leaves its worktree and branch on disk
  for now. ADR 0007's clean-up (remove it, keeping one with changes)
  becomes an effect of `ThreadDeleted` in a later slice.
- Git status, commit and push work on the thread's working folder: its
  worktree, or the project's checkout.
