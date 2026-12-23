# 0022: A thread starts from the default branch's latest, another branch, a pull request or an issue

Status: accepted (2026-12-20; amended 2026-12-23 by ADR 0031: where
`origin` cannot say its default branch, the user's fallback is it)

## Context

ADR 0014 made a thread's worktree on a new branch `oneiric/thread-<id>`
from the checkout's current commit, and left "branching from a fetched
`origin/<default>`" for later. The design canvas's Git & GitHub page,
board 1 ("New thread from a branch, pull request or issue"), has the
new-thread screen pick what the worktree starts from: a new branch from
`origin/main` "fetched from origin just now", an existing branch, a pull
request, or an issue, the issue's branch named after it
(`eng-418-csv-emoji`) and the issue put in the first message. ADR 0020
reaches GitHub through the user's own `gh`.

## Decision

- **Core records what the worktree starts from.** `StartFrom` is the
  current commit (ADR 0014's, and every worktree asked for before this),
  the default branch, another base branch by name, an existing branch by
  name, a pull request (its number and head branch) or an issue (its
  number, title, whether it goes in the first message, and its base branch
  if not the default). `CreateThreadInWorktree` carries it, `WorktreeRequested`
  records it, `Effect::CreateWorktree` takes it to the executor. Core
  names the branch: `oneiric/thread-<id>` for a new one, the branch
  itself for a branch or a pull request, and for an issue its number then
  its title's words, lower case, joined by `-`, cut at a word within 32
  characters (`418-csv-export-breaks-on-emoji`), `gh issue develop`'s
  form. A branch or pull request with no name is refused.
- **A base branch is not the branch itself.** `StartFrom::BaseBranch`
  makes the thread's own branch from another branch's latest: `origin`'s
  after a fetch, unless the local branch has commits of its own, which
  then is the base as it is. `StartFrom::Branch` checks the branch out.
- **The daemon does the git, in the worktree effect.** For a new branch
  or an issue it fetches `origin`, finds `origin`'s default branch
  (`refs/remotes/origin/HEAD`, else `git remote set-head origin --auto`)
  and runs `git worktree add --no-track -b <branch> <path> origin/<default>`:
  tracking nothing, so the first push goes under the branch's own name
  (git's default `push.default=simple` refuses a push to an upstream of
  another name). With no `origin`, or one nothing was pushed to yet, it
  branches from the current commit;
  if the fetch fails (offline), from what was last fetched, logged. For a
  pull request it fetches `origin`'s head branch and checks it out as a
  local branch of the same name tracking `origin/<branch>`, so a push
  updates the pull request; a branch is checked out the same way (fetched
  first if `origin` has it), or as it is if it is local. A local branch
  of that name is checked out as it is, never reset. Git refuses a branch
  checked out elsewhere, in its own words.
- **The issue goes with the first message, from the daemon.** For an
  issue asked to go in the first message, the effect reads it through
  `gh issue view` (title, address, description) and reports it once git
  made the worktree (`StartWorktreeCopy`'s `seed`), so a retry of the
  copies or the setup script (ADR 0021) keeps it. `FirstMessageSeeded`
  keeps it on the thread (`seed`, on the wire row too) and it goes before
  the first message the user sends (one queued meanwhile, say), then is
  gone. If `gh` cannot read it, the first message names the issue
  by number and title. The composer says "Sent with your first message:
  Issue #418: …". Putting it in the composer to edit was rejected: the
  composer is one line, and an issue's description is not.
- **An issue does not need a worktree.** `CreateThread` takes an `issue`
  too: the thread works in the project's own checkout, on the branch it is
  on, and `Effect::ReadIssue` reads the issue after the commit and reports
  `SeedFirstMessage`. A message sent sooner waits in the queue, as one
  does for a worktree. Interrupted, the first message names the issue.
- **The composer holds the choices, not a form.** The new-thread screen
  has no tabs or fields: the issue is a searchable list in the input box,
  beside the model; under the box, a menu chooses the current checkout or
  a new worktree, and for a worktree a searchable list at the row's end
  chooses the base branch (`origin`'s default until changed). An issue
  picked names the thread when no title is typed, and always goes in the
  first message. Starting on an existing branch or a pull request's head
  has no control here; the daemon takes both.
- **No git, nothing to choose.** A project whose folder is in no git
  repository has no worktree, base branch or issue to offer. The daemon
  says so (`start_points`' `no_repository`) when a draft asks where a new
  branch starts, and the client hides the three; it never works it out
  from an error's words.
- **Deleting a thread deletes only a branch it made.** An issue's branch
  that is there already is refused, not taken up, so it is never deleted;
  one git made before a checkout failed is deleted at once. The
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

- Schema 18: `worktree_requested`'s `start`, `create_worktree`'s `from`, the
  `first_message_seeded` and `issue_requested` events, the `read_issue`
  effect, `thread_model_set` and a turn's `model`, and a
  `remove_worktree` with no `branch`;
  a build at 17 refuses the log. What was stored before reads as the
  current commit.
- Protocol 1 gains `create_thread_in_worktree`'s `start` (left out: the
  current commit), `create_thread`'s `issue`, `find_start_points`,
  `start_points` (with `no_repository`) and the thread row's `seed`; and
  for a thread's own model both commands' `model`, `set_thread_model` and
  the row's `model`, all additively.
- The new-thread screen's worktree starts from the default branch's
  latest by default, not the checkout's current commit.
- Renaming a branch after the first message (the board's "Claude may
  rename it"), pull requests from forks, starting from
  the sidebar's issues and pull requests, and trackers other than GitHub
  come later.
