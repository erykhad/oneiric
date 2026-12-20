# 0019: A thread's worktree starts from the default branch's latest, a branch, a pull request or an issue

Status: accepted (2026-12-20)

## Context

ADR 0014 made a thread's worktree on a new branch `oneiric/thread-<id>`
from the checkout's current commit, and left "branching from a fetched
`origin/<default>`" for later. The design canvas's Git & GitHub page,
board 1 ("New thread from a branch, pull request or issue"), has the
new-thread screen pick what the worktree starts from: a new branch from
`origin/main` "fetched from origin just now", an existing branch, a pull
request, or an issue, the issue's branch named after it
(`eng-418-csv-emoji`) and the issue put in the first message. ADR 0018
reaches GitHub through the user's own `gh`.

## Decision

- **Core records what the worktree starts from.** `StartFrom` is the
  current commit (ADR 0014's, and every worktree asked for before this),
  the default branch, a branch by name, a pull request (its number and
  head branch) or an issue (its number, title and whether it goes in the
  first message). `CreateThreadInWorktree` carries it, `WorktreeRequested`
  records it, `Effect::CreateWorktree` takes it to the executor. Core
  names the branch: `oneiric/thread-<id>` for a new one, the branch
  itself for a branch or a pull request, and for an issue its number then
  its title's words, lower case, joined by `-`, cut at a word within 32
  characters (`418-csv-export-breaks-on-emoji`), `gh issue develop`'s
  form. A branch or pull request with no name is refused.
- **The daemon does the git, in the worktree effect.** For a new branch
  or an issue it fetches `origin`, finds `origin`'s default branch
  (`refs/remotes/origin/HEAD`, else `git remote set-head origin --auto`)
  and runs `git worktree add --no-track -b <branch> <path> origin/<default>`:
  tracking nothing, so the first push goes under the branch's own name
  (git's default `push.default=simple` refuses a push to an upstream of
  another name). With no `origin`, it branches from the current commit;
  if the fetch fails (offline), from what was last fetched, logged. For a
  pull request it fetches `origin`'s head branch and checks it out as a
  local branch of the same name tracking `origin/<branch>`, so a push
  updates the pull request; a branch is checked out the same way (fetched
  first if `origin` has it), or as it is if it is local. A local branch
  of that name is checked out as it is, never reset. Git refuses a branch
  checked out elsewhere, in its own words.
- **The issue goes with the first message, from the daemon.** For an
  issue asked to go in the first message, the effect reads it through
  `gh issue view` (title, address, description) and reports it with the
  worktree (`RecordWorktree`'s `seed`). If a message was queued while the
  worktree was made, the issue goes before it in that first turn;
  otherwise `FirstMessageSeeded` keeps it on the thread (`seed`, on the
  wire row too) and it goes before the first message the user sends,
  then is gone. If `gh` cannot read it, the first message names the issue
  by number and title. The composer says "Sent with your first message:
  Issue #418: …". Putting it in the composer to edit was rejected: the
  composer is one line, and an issue's description is not.
- **Deleting a thread deletes only a branch it made.** The
  `remove_worktree` effect's `branch` is absent for a branch or pull
  request the thread checked out: it was there before the thread.
- **Listing what to start from is a query.** `find_start_points` (a
  project, a kind, a search) is answered to the connection that asked,
  never logged: branches from git (local ones, then `origin`'s that have
  no local branch, most recently committed first), or open pull requests
  or issues of the GitHub repository `origin` points at, through `gh pr
  list` and `gh issue list` (`--repo owner/name --state open --search
  <query> --limit 20`). The reply names each issue's branch (core's rule)
  and where a new branch starts (`origin/main`) when known without the
  network. The client waits for typing to pause (300 ms) before it asks,
  and keeps only the latest answer. `origin`'s URL is read as configured
  (`git config remote.origin.url`), not rewritten by `insteadOf`.
- **Only GitHub issues for now.** The board's `ENG-418` comes from an
  issue tracker (Linear). It maps onto the same `StartFrom::Issue` shape
  with a string key in place of the number, and the branch rule's prefix
  would be the key (`eng-418-csv-emoji`); a tracker needs its own way in
  (an API token, which oneiric does not keep yet), so it is left for
  later.

## Alternatives rejected

- **`gh pr checkout` in the worktree**: it sets up a fork's remote, but
  runs git through `gh`, with its own branch naming, in a folder git has
  just made; and a fork's head pushed through a remote oneiric added
  would be a surprise. Pull requests from forks are listed and cannot be
  picked yet.
- **Resetting a local branch to the pull request's head**: it would throw
  away the user's own commits on it.
- **Fetching in the client, or before the command**: the daemon owns git,
  and the fetch belongs with the worktree it is for (an interrupted one
  fails as ADR 0014 says).
- **One GraphQL query for issues and pull requests**: `gh issue list` and
  `gh pr list` already search, one call per pause in typing.

## Consequences

- Schema 16: `worktree_requested`'s and `create_worktree`'s `start`, the
  `first_message_seeded` event and a `remove_worktree` with no `branch`;
  a build at 15 refuses the log. What was stored before reads as the
  current commit.
- Protocol 1 gains `create_thread_in_worktree`'s `start` (left out: the
  current commit), `find_start_points`, `start_points` and the thread
  row's `seed`, additively.
- The new-thread screen's worktree starts from the default branch's
  latest by default, not the checkout's current commit.
- Renaming a branch after the first message (the board's "Claude may
  rename it"), the setup script, pull requests from forks, starting from
  the sidebar's issues and pull requests, and trackers other than GitHub
  come later.
