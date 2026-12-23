# 0031: The daemon fetches by itself, if asked to, the repositories clients watch; a default branch has one fallback everywhere

Status: accepted (2026-12-23)

## Context

How far a branch is ahead of and behind its upstream, and which commits
are "remote", are as true as the last fetch. Until now that was the
Fetch button's, a pull's or a new worktree's. Zed has `git.auto_fetch`:
off by default, every 60 seconds and no more often than every 15, it
fetches the default branch's remote and the checked-out branch's
upstream's.

A thread's git status, the guard before committing to the default branch,
what a branch is compared with and what a worktree starts from all need
the repository's default branch. It was what `origin/HEAD` names, else
`main`, else `master`; a repository whose `origin/HEAD` is not set and
whose default is `develop` was read wrong, and new worktrees knew only
`origin/HEAD`.

## Decision

### Auto fetch

- **`git.autoFetch`, off by default, and `git.autoFetchInterval`**, 60
  seconds, at least 15: less in the file is read as 15. A project can have
  both otherwise (ADR 0028). They sit in the settings window with the git
  panel they serve.
- **One monitor for the daemon** (`oneiric-server`'s `auto_fetch`).
  Threads' worktrees share a repository, so it goes by the folder git keeps
  what they share in (`--git-common-dir`). A connection registers the
  folder of the git status it shows (ADR 0015) and leaves with it: with
  nobody watching, nothing is fetched. Of several threads in one
  repository, those whose settings say so count, at the shortest of their
  intervals, and the remotes of all are fetched, each once.
- **At once when someone starts to watch, then an interval after each
  fetch ended.** Zed waits an interval first; here a client goes from
  thread to thread, and the one it opens should be true. A repository
  fetched less than an interval ago is not fetched again for being opened.
- **It never asks anyone anything.** The terminal prompt is off as in
  every git oneiric runs; besides, `GIT_ASKPASS` is set to nothing (which
  also puts `core.askPass` and `SSH_ASKPASS` out of use), Git Credential
  Manager is told never to open a window, and the user's own ssh runs with
  `BatchMode=yes` (plink with `-batch`). Credentials that are stored work.
- **It leaves no trace but the refs.** `--no-write-fetch-head`, so an
  agent's `git merge FETCH_HEAD` merges what the agent fetched, and
  `--no-auto-maintenance`: the git the user runs tidies up.
- **Never while oneiric works in the repository.** The executor holds a
  repository (`Repositories`) for a git action and for making or removing a
  worktree, up to its setup script. A fetch that is due then tries again
  five seconds later. The other way round they wait for the fetch, which
  is killed after a minute, so a server that does not answer cannot hold a
  push up for longer. Git actions of several threads still run side by side.
- **A failure is logged, and waited out**: twice the interval after the
  first, twice that after the next, up to 15 minutes (or the interval, if
  longer). A remote that fails beside one that does not is only logged.
  Nothing is shown: the Fetch button says what is wrong when pressed.
- **It is no git action** (ADR 0017): no event, no progress on the
  button, nothing in the conversation. If a ref moved, every connection
  that watches the repository reads its status again and sends it, during a
  turn too, as its refresh button does.
- **The settings apply as they change**, on or off or how often.

### The default branch

- **`git.fallbackBranchName`**, `main` by default: a repository's default
  branch is what `origin/HEAD` names, else the first there is, here or on
  `origin`, of this name, `main` and `master`. A project can have its own.
- **One function decides** (`oneiric-git`'s `Git::default_branch`), and
  takes the fallback as an argument, so nothing that needs a default
  branch can leave it out: the status and with it the commit guard, the
  branches offered to compare with and the commits counted from them, the
  remotes above, and where a new branch starts, as shown and as done.
- **A new worktree still asks `origin` first** when `origin/HEAD` names
  none (ADR 0022). `origin`'s answer is kept as `origin/HEAD`, so from
  then on it is everyone's. Only if it cannot say does the worktree start
  from the fallback, where it used to fail. With no `origin` it starts
  from the current commit, as before.
- **The status is sent again when the setting changes** the fallback of
  the thread a client follows.

## Considered options

- **A fetch per connection, beside its status reads.** Rejected: two
  windows, or two threads' worktrees, would fetch one repository at once.
- **Not during a turn**, as git actions. Rejected: an agent can work for
  an hour, which is when others push. Git locks each ref as it moves it.
- **Stopping a running fetch when the user asks for something.** Rejected:
  git killed while it writes refs can leave a lock file behind that breaks
  the next command.
- **A mutex between a repository's git actions as well.** Rejected: that
  would make one thread's commit wait for another's hooks.
- **Reporting failures in the panel.** Rejected: being offline is no
  news, and nobody asked for the fetch.

## Consequences

- With it on, each repository watched costs one fetch an interval and a
  few short git processes; a server may ask for less.
- A git action can wait up to a minute per remote, shown as running, when
  a fetch hangs just then.
- An agent's own `git fetch` in the same moment can fail on a ref's lock;
  git says so and it can run it again.
- A background fetch passes `--no-write-fetch-head`, so it needs git 2.29.
- Not covered: remotes no watched branch depends on, and folders nobody
  has open.
