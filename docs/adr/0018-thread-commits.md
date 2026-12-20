# 0018: A thread's commit history is read with its git status, local commits apart from remote ones, and who made each is told from its trailer and author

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
  at all, every commit). **Remote**: the rest, read from where the
  local ones grow from (`git rev-list --boundary`'s boundary commits),
  or from `HEAD` when nothing is local, since every pushed commit
  `HEAD` reaches is one of those or behind one. A commit on another
  remote branch (a colleague's, or `main` merged in) is remote too: it
  is pushed. With no commit yet there is no list (`commits` left out).
  The upstream's ahead count, which Zed's arrow follows, would call a
  new branch's commits pushed until it has an upstream; `--remotes`
  does not.
- **How it is read.** One `git log` per group, with a format of unit-
  and record-separated fields (full and short hash, committer time,
  author name and email, subject, the `Co-Authored-By` trailers'
  values), with `--no-optional-locks` and `--no-show-signature` so no
  configuration can change what is printed. At most 500 commits are
  listed, local and remote together, newest first; past that the
  history is only said to go on (`more`), not counted, since counting
  a long history walks all of it. The time is the committer's: when it
  landed on this branch, which a rebase updates. No line counts: Zed's
  rows show none, and `--numstat` would diff every commit on every read.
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
- **Shown as Zed's History tab.** The right pane's History tab lists
  them as Zed's git panel does: a virtualized list of two-line rows
  (the subject, with Zed's arrow on a local commit when there is a
  remote to push to; under it the maker's mark, who, Zed's relative
  time and the short hash), under a "Local" and a "Remote" header drawn
  as the Changes tab's sections, an empty group left out. Zed's avatar
  is Claude's spark or the person's initial. The design canvas's board
  14 (day dividers, line counts, checks) is set aside for Zed's look;
  checks come with GitHub.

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
  `WireCommit`, `WireCommitAuthor`), additively.
- A status read runs three to five more git processes (`config` twice,
  `log` once or twice, `rev-list --boundary` when something is local);
  with ADR 0015's moments that is a few per turn.
- `%(trailers:key=…,valueonly,separator=…)` needs git 2.22 or later
  (2019).
- Next: a commit's checks, and the Commits tab in the pull request's
  panel, once GitHub is there.
