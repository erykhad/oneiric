# 0022: The Pull requests panel reads one thread's pull requests on demand, for one connection

Status: accepted (2026-12-20)

## Context

The design canvas's Git & GitHub page shows a Pull requests panel in the
right pane: the selected thread's pull requests, a stack (pull requests
based on one another) as a tree (board 5), and one pull request opened
from its row as GitHub's own page shows it: state, people, labels,
description, checks and activity (board 6). This slice only reads; it
takes no action on GitHub.

ADR 0020 reads every thread's pull request in one batched query, every
minute while a client watches. That summary (state, review decision,
rolled-up checks) is too thin for the panel, and the panel's data (the
stack, a description, a hundred timeline items) is too heavy to read for
every thread every minute when one thread's panel is open at a time.

## Decision

- **Read on demand, for the panel shown.** A client follows one thread's
  panel with `watch_pull_requests { thread_id, number }`, a message of
  its own (not a `WireCommand`): no decision, no event. The connection
  starts a follower (`oneiric-server`'s `pull_requests`) in a task of its
  own, as a draft's (ADR 0016), so its other messages keep flowing. The
  follower reads at once, then every minute (`GithubServices::interval`,
  the cadence ADR 0020 set), and at once on `refresh_pull_requests`; it
  stops when the client follows another thread, sends `null`, or
  disconnects. Its reads go to that connection only: `pull_requests
  { thread_id, list }` and `pull_request { thread_id, number, view }`.
  A new `number` for the same thread reads only that pull request, not
  the list again. The desktop app follows only while the panel shows, so
  a hidden panel asks GitHub nothing.
- **Two queries, values as variables.** Through the user's `gh`, as ADR
  0018: the thread's working folder gives its GitHub branch (as the
  monitor reads it: `oneiric-git`'s push target, then the remote's
  `owner/name`). Then:
  - **The list** (`oneiric_github::branch_pull_requests`, two points): the
    branch's ten newest pull requests by `headRefName`, and the
    repository's hundred newest open ones. From those, `oneiric-github`
    builds the stack: the open pull requests under the branch's own (the
    one whose head is its base, down to the default branch) and those
    built on it (whose base is its head, recursively), as a tree in
    depth-first order with each one's depth. Pull requests from forks
    are left out, as in ADR 0020. The branch's merged and closed ones
    come as `earlier`. The daemon also names the thread whose branch
    another stacked pull request is (from the monitor's last report),
    for "from “Redis client”".
  - **One pull request** (`oneiric_github::pull_request_overview`, one
    point): by number (`-F number=`, typed as GraphQL's `Int`; the
    owner and name go in with `-f`). It reads state, author, sizes,
    branches, mergeability, review decision, reviewers (each one's latest
    verdict, then pending requests), assignees, labels with their colours,
    milestone, closing issues, the body, the head commit's checks (each
    with its link), and the newest hundred timeline items: comments,
    reviews, commits, review requests, ready for review, merged, closed,
    reopened. Older items are only marked (`earlier_activity`).
  Both costs were checked against GitHub when the queries were written.
  An open panel and pull request cost about three points a minute, on
  top of ADR 0020's one.
- **Behaviour in the daemon, words in the client.** The daemon sends the
  stack already laid out (depths, which one is the thread's own) and
  every timestamp in milliseconds; `oneiric_ui::view_model::pull_request_panel`
  only words it ("you · 2h", "1 failing", "main ← #129 ← #131 ← #134"),
  groups a run of one author's commits, and parses label colours.
- **Observed, not recorded** (ADR 0015, 0018). A failed read keeps what
  was read before, with the reason in `problem`.

## Alternatives rejected

- **Folding the panel's data into ADR 0020's batched query**: every
  thread's description, checks and timeline every minute, for a panel
  that shows one.
- **A client-paced query** (`read_pull_request` answered once, the client
  asking again each minute): the cadence that keeps within the rate
  limit is daemon behaviour, and every client would have to repeat it.
- **Walking the stack with a query per level**: a stack of four would cost
  four round trips a minute. The hundred newest open pull requests give
  the whole stack in one. A stack that reaches past them ends there,
  which is rare.
- **A subscription per pull request** (several open at once): the panel
  shows one.

## Consequences

- Protocol 1 gains `watch_pull_requests`, `pull_requests` and
  `pull_request`, and `refresh_pull_requests` also refreshes a followed
  panel, all additively. `oneiric_client::Client::watch_pull_requests`
  carries it.
- The right pane gains a third panel, with a status bar button between
  the subagents' and the review's.
- Actions are later slices, with their places marked in the view: the
  header's "New" (open a pull request), the Merge box's buttons, the
  description's Edit, and the activity's comment box, replies and
  resolving. The Commits and Changes tabs of board 6 are left out until
  a diff view exists.
- A repository with more than a hundred open pull requests may show a
  stack cut short. More than ten pull requests from one branch show only
  the newest ten.
