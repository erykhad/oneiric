# 0018: A thread's commits are read with its git status, and who made each is told from its trailer and author

Status: accepted (2026-12-20)

## Context

The design canvas's board 14 ("Commits: who made each one, its checks,
and what it changed") lists the commits of a thread's pull request,
newest first, under a divider for each day: each with its maker's mark
(Claude's spark, or the person's initial), its subject, who made it, how
long ago, its short hash, its checks and the lines it adds and removes.
It is a tab of the pull request's panel, which needs GitHub; the
commits themselves are local, and so is who made them. Their checks are
not.

ADR 0015 made git status observed data: read per connection for the
thread it follows, at set moments, never logged. ADR 0017 made the git
button's commits logged actions of the thread.

## Decision

- **Read with the status, as part of it.** `oneiric-git`'s status read
  also lists the commits on the checked-out branch that are not on its
  base, and `WireRepoStatus` carries them (`commits`), so they come at
  exactly ADR 0015's moments (following the thread, a turn or a git
  action ending, the worktree becoming ready, refresh) and cost nothing
  for a thread nobody looks at. A separate message would be read at the
  same moments from the same folder anyway.
- **The base.** On any branch but the default one (detached HEAD
  included), the default branch (ADR 0017's `default_branch`) as both
  the local branch and the remote's know it: `git log HEAD --not
  refs/heads/<default> refs/remotes/<remote>/<default>`, whichever
  exist, so a commit on either (pushed, or not yet) is left out, and so
  is what a merge of the default branch brought in. On the default
  branch itself, its upstream: the list is then what is not pushed. With
  no default branch known, or on it with no upstream, or no commit yet,
  there is no list (`commits` left out), and the client says so.
  Stacked branches (a pull request based on another) need GitHub to know
  their base; they come with it.
- **How it is read.** `git rev-list --count` for how many there are, and
  one `git log --numstat --max-count=200` with a format of unit- and
  record-separated fields (full and short hash, committer time, author
  name and email, subject, the `Co-Authored-By` trailers' values), with
  `--no-optional-locks`, `--no-show-signature` and `--no-ext-diff` so no
  configuration can change what is printed. At most 200 commits are
  listed, newest first; the rest are only counted (`omitted`). A
  commit's lines are summed from `--numstat` against its first parent; a
  binary file counts none, a merge commit shows none. The time is the
  committer's: when it landed on this branch, which a rebase updates.
- **Who made it, decided by the daemon.** Claude, when a
  `Co-Authored-By` trailer names Claude (Claude Code signs the commits
  it makes with `Co-Authored-By: Claude … <noreply@anthropic.com>` by
  default), or the author is Claude (that address, or a name that is
  "Claude" or starts with "Claude "). Otherwise the user, when the
  author's email is the repository's `user.email` (or, with none set,
  its name is `user.name`). Otherwise someone else, by name. Claude wins
  over the user, since Claude's commits carry the user's name as author.
  A commit the git button makes is the user's: the user asked for it,
  even when a small model drafted its message (ADR 0016), and it carries
  no trailer.
- **Shown in the History tab, for now.** The board's spot is the pull
  request panel's Commits tab, which needs GitHub; until it exists the
  right pane's History tab lists them, grouped by the viewer's local
  day (the view gives the model the time and the zone, as the
  conversation's day dividers have it), in a virtualized list. The row
  keeps the board's slot for a commit's checks empty.

## Alternatives rejected

- **The git button's log as the source of who made what**: it only knows
  the commits it made, not the agent's own `git commit` in a turn, the
  user's in a terminal, or a colleague's that a pull brought in. The
  trailer and author are on every commit, however it was made.
- **The commit's author alone**: Claude Code commits in the user's name;
  only the trailer tells them apart.
- **A day grouping by the daemon**: the day depends on the viewer's time
  zone, and on what "today" is where the viewer is; the client already
  groups the conversation by local day the same way.
- **The merge base with the default branch (`main...HEAD`)**: the same
  commits, but it needs one ref, and misses that the local default
  branch may be ahead of the remote's or behind it.

## Consequences

- No schema change: nothing new is stored.
- Protocol 1 gains `WireRepoStatus::commits` (`WireBranchCommits`,
  `WireCommit`, `WireCommitAuthor`), additively.
- A status read runs two or three more git processes (`for-each-ref`,
  `rev-list --count`, `log`); with ADR 0015's moments that is a few per
  turn.
- `%(trailers:key=…,valueonly,separator=…)` needs git 2.22 or later
  (2019).
- Next: a commit's checks, and the Commits tab in the pull request's
  panel, once GitHub is there.
