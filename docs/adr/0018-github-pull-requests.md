# 0018: Threads' pull requests come from one batched query through the user's `gh`, observed by one daemon-wide monitor

Status: accepted (2026-12-20)

## Context

The design canvas's Git & GitHub page shows each thread's pull request:
the sidebar row's meta ("#131", "CI failing", "Merged #126"), the Changes
tab's branch row ("#131 ✓" when it is ready to merge), and the git
button's label (board 2: "Commit & push" while a pull request is open,
"Push" after commits). Later slices open, review and merge pull requests;
this one only shows them.

Decided with the user before this slice (2026-12-20):

- GitHub is reached through the user's own `gh` login, run as a program;
  oneiric stores no token and makes no request of its own.
- Every thread's pull request comes from one GitHub GraphQL query, not
  one per thread: GraphQL gives a user 5,000 points an hour, shared with
  everything else they run through `gh` (their agents included), and one
  query per thread every 30 seconds runs out at about twenty threads (the
  canvas's research, board 0, "GitHub facts the screens rely on").
- It is read on a slow cadence and when asked, not every few seconds.

## Decision

- **`oneiric-github` speaks to `gh`.** It finds `gh` on `PATH` on every
  check (it may be installed or signed in while the daemon runs), reads
  `gh --version` and `gh auth status --hostname github.com --json hosts`
  (the active account's login; the token is never asked for), works out
  `owner/name` from a remote's URL (https, ssh and scp-like forms, for
  github.com only), and builds the query. Every call goes through
  `oneiric-process` with no prompt or colour and is killed after 30 s.
- **One query, values as variables.** A `repository` field per repository
  (`r0`, `r1`, …), in it a `pullRequests(headRefName:, first: 5, newest
  first)` field per branch (`h0`, `h1`, …), plus `rateLimit`; at most 50
  branches a query, more in further queries. Owners, names and branches
  go in as GraphQL variables (`gh api graphql -f h0_0=<branch>`), never
  into the query's text. A branch's pull request is its open one, else
  its newest; one from a fork using the same branch name is left out. A
  repository GitHub cannot resolve comes back null beside an error, and
  `gh` exits 1: the rest of the data still counts. The query costs one
  point (checked against GitHub when it was written).
- **The monitor lives in `oneiric-server`, one for the daemon.** It needs
  the engine (which threads are shown, and where each works) and
  `oneiric-git` (where each folder's branch is pushed), and only the
  server may hold both. One query covers every thread, so the monitor is
  daemon-wide rather than per connection as the git status is (ADR 0015).
  It runs only while some client watches (`watch_github`): a round when
  the first does, then every 60 s, and at once on `refresh_pull_requests`
  (the Changes panel's refresh) or `check_providers` (the settings
  window's Check again); never twice at once. A round asks the engine for
  the working folder of every thread neither archived nor in an archived
  project and in a project (`EngineHandle::project_folders`), reads each
  distinct folder's push target with two git calls (`rev-parse
  --abbrev-ref HEAD`, then every remote's URL and every branch's upstream
  from `git config --get-regexp`), keeps those on github.com, and asks
  for each distinct branch once.
- **`gh` is checked on the first round, when asked, and after a failed
  query**, not every round: its sign-in rarely changes, and a failed
  query may mean the user signed out.
- **Observed, not recorded** (ADR 0015): no event, no table. A client
  that sends `watch_github` gets `github` (the `gh` check, every thread's
  pull request, when they were read, and why the last read failed, if
  it did) at once and on every change; a round that finds what the last
  one found sends nothing. A failed read keeps the last pull requests,
  marked stale.
- **What clients show is worked out from that data.** The sidebar row of
  an idle thread shows its pull request (failing checks, then changes
  requested, then its number; merged; nothing once closed unmerged); the
  branch row shows its number with a check once approved with passing
  checks; the settings window's Providers section shows a GitHub card
  under the providers': `gh` found or not, signed in as whom, or what to
  run (`gh auth login`).

## Alternatives rejected

- **A query per thread, or per connection**: spends the shared points
  in proportion to threads and windows, the failure the research warns
  of.
- **A search for every open pull request** (`is:pr is:open author:@me`,
  the research's three points a round): it finds open ones only, so a
  merged or closed one would vanish from its thread, and its results map
  back to threads by branch all the same.
- **Storing a token, or calling the REST or GraphQL API ourselves**: the
  user's `gh` already holds their login, its scopes and their enterprise
  setup; a token of oneiric's own would be one more secret to keep.
- **Recording pull requests as events**: they change on GitHub, not by
  any decision of the daemon; replaying them to every client forever buys
  nothing (ADR 0015's reasoning).
- **Skipping folders on their repository's default branch**: telling
  them apart costs a git call a folder a round; asking costs nothing more
  (branches are deduplicated, and the query's cost does not change).

## Consequences

- No schema change: nothing new is stored.
- Protocol 1 gains `watch_github`, `refresh_pull_requests` and `github`,
  additively.
- A thread's pull request shows within a minute of being opened, merged
  or failing CI, or at once on refresh. The monitor does not yet refresh
  itself when a git action pushes; the button's next round or a refresh
  shows it.
- Threads that share a folder (a project's checkout) share its branch's
  pull request.
- GitHub Enterprise hosts, `url.<base>.insteadOf` rewrites of a remote's
  URL, and labels that need new actions (board 2's "Commit, push & open
  PR", "Update branch", "Squash and merge") come later.

The git button's GitHub steps, the monitor's refresh when they end, and
the labels this left for later: ADR 0019.
