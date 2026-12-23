# 0015: A thread's git status is observed by the daemon and pushed to the client that follows it, never logged

Status: accepted (2026-12-19; amended 2026-12-23 by ADR 0031: read again
after a background fetch moved a ref)

## Context

The Changes panel shows, for the selected thread, the branch its working
folder is on, how far that branch is from its upstream, and each file that
differs from the last commit with the lines it adds and removes. ADR 0014
made the working folder a thread's worktree once ready, else its
project's root; a thread in no project works in the home folder.

Git status is not something the daemon decides: it is what the folder
looks like right now, changed by the agent, by the user's editor and by
any other tool. The event log records what the daemon decided (ADR 0003),
and every client resumes from it, so whatever goes in the log is kept
forever and replayed to every client. Other agent apps (the research
behind ADR 0014) read status with `git status` when a view needs it, and
after the agent finishes a turn; none keeps it in a history.

## Decision

- **Observed, not recorded.** Status is in no event, no projection and no
  table. `oneiric-core` only says where a thread works
  (`State::working_folder`, which `decide` uses for turns too); the
  engine answers it (`EngineHandle::working_folder`); `oneiric-server`
  reads the status through `oneiric-git` and sends it as data
  (`git_status { thread_id, status }`), with no `seq`. A client renders
  it; it never runs git.
- **Per followed thread.** A connection reads the status of the thread it
  follows (`watch_transcript`), so a thread nobody looks at costs nothing.
  Each connection reads on its own; two windows on one thread read it
  twice, which is cheap and keeps no shared state to invalidate.
- **When it is read.** When a client starts following a thread; when the
  thread's row changes while no turn runs (a turn ended, the queue or
  title changed, its worktree became ready); as soon as its worktree is
  ready even mid-turn, if the status was last read elsewhere; and when the
  client sends `refresh_git_status` (the panel's refresh button). Never on
  a timer, and not during a turn: what the agent is in the middle of
  shows once its turn ends. At most one read runs per connection; a read
  asked for meanwhile runs once it ends, so a burst of changes reads at
  most twice.
- **How it is read.** `git --no-optional-locks status --porcelain=v2 -z
  --branch --untracked-files=all` (made for scripts, stable across git
  versions, paths unquoted), then `git diff --numstat -z HEAD` for the
  line counts of tracked files; an untracked file's lines are counted by
  reading it, if under 1 MiB and not binary. `--no-optional-locks` keeps
  a status read from taking the index lock an agent's own git command
  may need. A file's kind is relative to the last commit, staged or not:
  modified, added, deleted, renamed, untracked or conflicted. At most
  2,000 files are listed, sorted by path; the rest are only counted.
- **No repository is not an error.** The status says `no_project` for a
  thread in no project, `not_a_repository` when git says so, and
  `unavailable` with git's message when git cannot run there (not
  installed, the folder gone, a repository it does not trust).

## Alternatives rejected

- **An event per status** (`GitStatusObserved`): every change in the
  folder would become permanent history replayed to every client on
  resume, and a status recorded before a restart would be stale anyway.
- **A daemon-wide status cache with a file watcher**: watchers on large
  repositories (and on Windows) are their own project, and a cache needs
  invalidating from changes the daemon does not see. Reading on the
  moments above is cheap and always current. A watcher can come later,
  feeding the same message.
- **Polling on a timer**: costs every followed thread a git process every
  few seconds for changes that mostly happen in turns, which already end
  with a read.
- **libgit2 or gitoxide for reads**: ADR 0014's reasons; the CLI honours
  the user's configuration (`safe.directory`, `core.autocrlf`, attributes).

## Consequences

- No schema change: nothing new is stored.
- Protocol 1 gains `refresh_git_status` and `git_status`, additively.
- A change made outside a turn (the user editing a file) shows on the next
  read: when a turn ends, the thread is opened again, or refresh is
  pressed.
- Commit and push (the next slice) read the same working folder and send
  the status again after they run.
