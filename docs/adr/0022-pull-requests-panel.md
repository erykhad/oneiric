# 0022: The Pull requests panel shows a thread's own pull requests, read on demand, and acts on one through `gh`

Status: accepted (2026-12-20; which pull requests, and the actions,
2026-12-21; editing, diffs and reviews, 2026-12-22)

## Context

The design canvas's Git & GitHub page shows a Pull requests panel in the
right pane: the selected thread's pull requests (board 5), and one pull
request opened from its row as GitHub's own page shows it: state, stack,
people, labels, description, checks, activity, a comment box and a merge
button (board 6), its review threads (board 8), and its diffs, to comment
on and review (boards 12 and 13).

ADR 0020 reads every thread's pull request in one batched query, every
minute while a client watches. That summary (state, review decision,
rolled-up checks) is too thin for the panel, and the panel's data (a
description, a hundred timeline items) is too heavy to read for every
thread every minute when one thread's panel is open at a time.

A thread often makes more than one pull request: its agent stacks a second
branch on the first, or renames the branch it started on. Other apps tie
pull requests to the unit that owns the work: Orca to the worktree (the
pull request of the branch checked out, or one the user links), T3 Code to
the thread (a list the thread keeps, filled from its branch, by its agent
or by hand), open ones first. Neither lists a stack's other pull requests
unless they are the thread's too.

## Decision

- **A thread's pull requests are those opened from the branches it works
  on.** For a thread in a worktree of its own, every branch that worktree
  has had checked out: git keeps a `HEAD` log per worktree, so
  `oneiric-git` reads them from there (`worktree_push_targets`: each
  branch switched to or from, and each name one had before a rename; the
  newest twenty), and nothing new is recorded. For a thread in its
  project's folder, whose log every thread and the user share, only the
  branch checked out now. A branch being rebased counts as checked out,
  though the head is detached meanwhile, and a branch goes where its
  upstream says unless that is only what it was started from (`git switch
  -c topic origin/main`; its own log says so). Pull requests from forks, from branches pushed to
  another repository than the newest one's, and from the default branch
  (which every branch's log starts at) while it is not checked out are left
  out. The client groups them by state: open, closed, merged. Others in a
  stack show where they matter: in the opened pull request's own header.
- **Read on demand, for the panel shown.** A client follows one thread's
  panel with `watch_pull_requests { thread_id, number }`, a message of
  its own (not a `WireCommand`): no decision, no event. The connection
  starts a follower (`oneiric-server`'s `pull_requests`) in a task of its
  own, as a draft's (ADR 0016), so its other messages keep flowing. The
  follower reads at once, then every minute (`GithubServices::interval`,
  the cadence ADR 0020 set), and at once on `refresh_pull_requests` and
  after an action; it stops when the client follows another thread, sends
  `null`, or disconnects. Its reads go to that connection only:
  `pull_requests { thread_id, list }` and `pull_request { thread_id,
  number, view }`. A new `number` for the same thread reads only that pull
  request, not the list again. The desktop app follows only while the
  panel shows, so a hidden panel asks GitHub nothing. GitHub works out
  whether a pull request merges only once asked, so while it has not, the
  open one is read again after a few seconds, at most three times.
- **Two queries, values as variables.** Through the user's `gh`, as ADR
  0020, one point for the first and two for the second (checked against
  GitHub when they were written):
  - **The list** (`oneiric_github::thread_pull_requests`): the ten newest
    pull requests of each branch, by `headRefName`.
  - **One pull request** (`oneiric_github::pull_request_overview`), by
    number (`-F number=`, typed as GraphQL's `Int`): state, author, sizes,
    branches, reviewers (each one's latest verdict, then pending requests),
    assignees, labels, milestone, closing issues, the body, the head
    commit's checks (each with its link), its commits and files (a hundred
    each), its review threads (thirty comments each, with the lines each is about),
    which files the user has viewed, whether they have a review started, and
    the newest hundred timeline items; with
    the repository's merge settings and its hundred newest open pull
    requests, from which `oneiric-github` works out the stack it sits in:
    down to the default branch, and up through the oldest built on each.
- **Diffs are read when they show.** GraphQL has no patches, so a pull
  request's are the REST API's (`pull_request_changes`), at most three
  hundred files and twenty thousand lines. `watch_pull_requests` with
  `changes`, which the desktop app sets while the Changes tab shows, has
  the follower read them once, and again only when the head commit, the
  base branch or its newest commit changes or the user refreshes. The
  daemon parses them into numbered lines; the client draws only those in
  sight. Lines being commented on are found again in newer diffs by their
  numbers and text, or let go of; what was written is kept. A thread none
  of the lines shown is on (about a whole file, on lines gone since, in a
  file too large) is listed under its file.
- **Viewed files.** The overview says which of the first hundred files the
  user has viewed; past those, it comes with the diffs. Marks reach GitHub
  one after another, in the order they were made.
- **Whether it can be merged is the daemon's to say** (`merging`): not once
  merged or closed, not without write access, as a draft, before the pull request it is based
  on, with conflicts, behind its base where the repository minds, or with
  its rules unmet; `mergeStateStatus` says the last three. A failing check
  the repository does not require does not block it, as on GitHub. GitHub
  itself would merge one before the one it is based on, into that one's
  branch; that is right when the branch is a long-lived one (a release's),
  so the merge button's menu offers it, naming the branch.
- **Actions run `gh`, unlogged.** `act_on_pull_request { request_id,
  thread_id, repository, number, action }` comments (the text on standard
  input), closes (then comments, so trying again never comments twice),
  merges by a method the repository allows, or turns GitHub's auto-merge on or
  off ("Merge when ready"), with `gh pr`; and edits and reviews it with
  GraphQL mutations, their values as JSON on standard input: the description
  (refused if it is no longer the one the client showed, since an agent may
  have rewritten it), the details, replies, resolving threads, line
  comments, a review started, submitted or thrown away, and files marked as
  viewed. It names the repository the client saw, so
  a number is never acted on in another one the folder has moved to, and a
  merge names the commit (`--match-head-commit`), so one pushed since is
  not merged unseen. A read begun before an action ends is not sent on. The reply is `accepted`, or `rejected` or `failed` with `gh`'s
  own words. GitHub is the record, as for what is read: no event, no table,
  no retry. An action goes on if its client goes away, whose next read
  shows what became of it.
- **A detail is picked from what GitHub offers now.**
  `read_pull_request_options` answers with what a field can be set to and
  what is set, read when its list opens; closing the list sends only what
  changed (`set_details`). GitHub links an issue to a pull request by a
  closing keyword in its description and has no call to link one otherwise,
  so an issue added is a "Closes #12" line there, and one removed is its
  keyword taken out (the line too, if that is all it said). It does so only
  for a pull request based on the default branch, which a stacked one is
  not until those under it merge; so the panel also lists what an open one's
  description says it closes, with the branch it waits for. While the
  description is being written here the issues cannot be changed, as that
  would change it on GitHub. Reviewers are added with GraphQL and taken out
  with the REST API: GraphQL can only replace them all, those the user
  cannot see too.
- **A review is GitHub's own pending review.** Comments added to it are on
  GitHub at once, seen only by the user until submitted, so they outlive
  the app and show on GitHub's page too; nothing of it is kept here. GitHub
  allows one at a time, so while one is started a line comment joins it.
- **Behaviour in the daemon, words in the client.** The daemon sends the
  stack in order, why a merge is blocked and every timestamp in
  milliseconds; `oneiric_ui::view_model::pull_request_panel` words them
  ("you · 2h", "1 failing", "#129 merges first"), groups a run of one
  author's commits, and picks a theme tone for each label's colour.
- **Observed, not recorded** (ADR 0015, 0020). A failed read keeps what
  was read before, with the reason in `problem`.

## Alternatives rejected

- **Listing the whole stack a thread's pull request sits in** (as this
  panel first did): most of it is other threads' or other people's work,
  under a title that says "this thread".
- **Recording each thread's branches or pull requests as events**: the
  worktree's `HEAD` log already has the branches, also those the agent
  made in its own shell, which the daemon never sees made.
- **Merging and commenting as logged commands with effects**, as the git
  button's (ADR 0017): their outcome lives on GitHub, not in the thread; an
  effect re-run after a restart could comment or merge twice.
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

## Consequences

- Protocol 1 gains `watch_pull_requests`, `act_on_pull_request`,
  `read_pull_request_options`, `pull_requests`, `pull_request`,
  `pull_request_changes` and `pull_request_options`, and
  `refresh_pull_requests` also refreshes a followed panel, all additively.
- An open panel and pull request cost about three points a minute, on top
  of ADR 0020's one.
- The right pane gains a third panel, with a status bar button between
  the subagents' and the review's.
- Later slices: the header's "New" (open a pull request), editing the
  title, merging a whole stack in one step (board 10), and handing any of it
  to Claude. A comment that has no thread is answered by quoting it in the
  comment box, as GitHub has nothing else for it.
- A list offers the first hundred people, labels, milestones and open issues
  of a repository, and people only, not teams, to ask for a review.
- A branch an agent only looked at in its worktree counts as the thread's.
  A repository with no `HEAD` logs (`core.logAllRefUpdates` off) shows the
  branch checked out only.
- A repository with more than a hundred open pull requests may show a
  stack cut short. More than ten pull requests from one branch show only
  the newest ten.
