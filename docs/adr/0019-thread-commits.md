# 0019: A thread's commit history is read with its git status, local commits apart from remote ones, and who made each is told from its trailer and author

Status: accepted (2026-12-20)

## Context

The design canvas's board 14 ("Commits: who made each one, its checks,
and what it changed") lists the commits of a thread's pull request,
newest first, under a divider for each day: each with its maker's mark
(Claude's spark, or the person's initial), its subject, who made it, how
long ago, its short hash, its checks and the lines it adds and removes.
It is a tab of the pull request's panel, which needs GitHub; the
commits themselves are local, and so is who made them. Their checks are
not. Zed's git panel has a History tab of its own: every commit of the
branch, newest first, each as its subject over its author, relative
time and short hash, with an arrow on the ones not pushed.

ADR 0015 made git status observed data: read per connection for the
thread it follows, at set moments, never logged. ADR 0017 made the git
button's commits logged actions of the thread.

## Decision

- **Read with the status, as part of it.** `oneiric-git`'s status read
  also lists the commits `HEAD` reaches, and `WireRepoStatus` carries
  them (`commits`), so they come at
  exactly ADR 0015's moments (following the thread, a turn or a git
  action ending, the worktree becoming ready, refresh) and cost nothing
  for a thread nobody looks at. A separate message would be read at the
  same moments from the same folder anyway.
- **Every commit, local apart from remote.** The list is the history
  `HEAD` reaches, as Zed's git panel's History tab lists it, in two
  groups. **Local**: `git log HEAD --not --remotes`, the commits no
  remote-tracking branch has, so never pushed anywhere (with no remote
  at all, every commit). **Remote**: the rest of the history. A commit
  on another remote branch (a colleague's, or `main` merged in) is
  remote too: it is pushed. With no commit yet there is no list
  (`commits` left out). The upstream's ahead count, which Zed's arrow
  follows, would call a new branch's commits pushed until it has an
  upstream; `--remotes` does not.
- **How it is read.** Three git processes: one `git config
  --get-regexp` for `user.name` and `user.email`; one `git log HEAD
  --not --remotes` for the local commits; one `git log HEAD` for the
  newest of the whole history, less the local ones, for the remote
  ones (the newest 501 hold every local one at most, so what is left
  still says whether more remote ones follow). Each log prints unit-
  and record-separated fields (full and short hash, committer time,
  author name and email, subject, the `Co-Authored-By` trailers'
  values) in a `--format` of its own, with `--no-color` and
  `--no-show-signature`, so configuration cannot change what is
  printed, and `--no-optional-locks`, so reading takes no lock. At
  most 500 commits are listed, local and remote together, newest
  first; past that the history is only said to go on (`more`), not
  counted, since counting a long history walks all of it. The time is
  the committer's: when the commit was last made or rewritten (a
  rebase updates it; a fast-forward or a merge does not). No line
  counts: Zed's rows show none, and `--numstat` would diff every commit
  on every read. If git fails to read them, the status still comes,
  with git's message (`commits_unavailable`) in place of the commits:
  the history must not cost the Changes tab and the git button.
- **Who made it, decided by the daemon.** Claude, when a
  `Co-Authored-By` trailer names Claude (Claude Code signs the commits
  it makes with `Co-Authored-By: Claude … <noreply@anthropic.com>` by
  default), or the author is Claude (that address, or "Claude" and a
  model's family: "Claude Opus 4.5"; a person called Claude is not
  taken for it). Otherwise the user, when the
  author's email is the repository's `user.email` (or, with none set,
  its name is `user.name`). Otherwise someone else, by name. Claude wins
  over the user, since Claude's commits carry the user's name as author.
  A commit the git button makes is the user's: the user asked for it,
  even when a small model drafted its message (ADR 0016), and it carries
  no trailer.
- **Shown as Zed's History tab.** The right pane's History tab lists
  them as Zed's git panel does: a virtualized list of two-line rows
  (the subject, with Zed's arrow on a local commit when there is a
  remote to push to; under it the maker's mark, who, Zed's relative
  time and the short hash), under a plain, muted "Local" and "Remote"
  title (no chevron or count: the groups do not fold), an empty group
  left out. Zed's avatar
  is Claude's spark or the person's initial. The design canvas's board
  14 (day dividers, line counts, checks) is set aside for Zed's look;
  checks come with GitHub. Zed's rows open the commit's diff on a click:
  here a click switches to the Changes tab with that commit as its
  source (ADR 0018), named by its short hash as the mode menu names
  commits, so the daemon reads it with `read_changes` like any other
  source. Zed's rows also carry the commit's tags; those are not read
  yet, so the tooltip shows the subject and hash.

## Alternatives rejected

- **The git button's log as the source of who made what**: it only knows
  the commits it made, not the agent's own `git commit` in a turn, the
  user's in a terminal, or a colleague's that a pull brought in. The
  trailer and author are on every commit, however it was made.
- **The commit's author alone**: Claude Code commits in the user's name;
  only the trailer tells them apart.
- **Only the commits not on the default branch**: hides the history a
  thread grows from, and on the default branch shows only what is not
  pushed. Zed lists the whole history; the groups still say what is
  the thread's own and not pushed.
- **Grouping by local day**: Zed's History tab has no day dividers;
  its relative time already says when.
- **One list with the arrow alone**: what is local is easier to see as
  a group, and a long pushed history no longer buries it.

## Consequences

- No schema change: nothing new is stored.
- Protocol 1 gains `WireRepoStatus::commits` (`WireBranchCommits`,
  `WireHistoryCommit`, `WireCommitAuthor`) and `commits_unavailable`,
  additively.
- A status read runs three more git processes (`config`, and `log`
  twice, the second skipped when the local commits alone pass the
  cap); with ADR 0015's moments that is a few per turn.
- `%(trailers:key=…,valueonly,separator=…)` needs git 2.22 or later
  (2019).
- Next: a commit's checks, and the Commits tab in the pull request's
  panel, once GitHub is there.
