# 0018: A thread in its own worktree merges its branch into the default branch locally

Status: accepted (2026-12-20)

## Context

The design canvas's page "Git & GitHub", board 4 ("Merge into main
locally, without a pull request, in the panel"), lets a thread that works
in a worktree of its own (ADR 0014) put its branch into the repository's
default branch with no pull request. Before it runs, it shows:

- the branch, the default branch and how many commits go in;
- a commit message "from the N commits" (drafted);
- "Run tests first" and "Then remove the worktree", both on;
- a note: "main is checked out in your folder with no local changes, so
  it is fast-forwarded in place. No pull request, no review.";
- a "Push main after" switch, off;
- the button "Squash into main", with a menu: Squash into one commit,
  Rebase (keep the N commits), Merge commit, and "Open a pull request
  instead".

The default branch is normally checked out in the project's own folder,
where the user works too; the thread's branch is checked out in its
worktree. Git refuses to check out one branch in two worktrees, so the
merge cannot happen by switching the worktree to the default branch.

## Decision

- **Another git action** (ADR 0017): `GitAction::Merge` with its
  options (`strategy`, `push`, `remove_worktree`). It is logged with the
  same events, one at a time and never during a turn, and shows as one
  entry in the last turn ("Squashed into main · e7f0c21 · pushed to
  origin/main · worktree removed"). New steps: `Merged { into, sha,
  commits }` and `WorktreeRemoved`; a push after reuses `Pushed`.
- **Only from a thread's own worktree.** `decide` refuses a merge for a
  thread in its project's folder (`NotInWorktree`): it works on the
  default branch already, or on a branch the user made by hand.
- **The result is made in the thread's worktree; the default branch only
  fast-forwards.** Squash and merge commit are computed with `git
  merge-tree --write-tree` (no working tree or index touched) and made
  with `git commit-tree`; a rebase runs `git rebase <default>` in the
  worktree. The default branch then moves to the new commit: where it is
  checked out (the project's folder, as a rule) with `git merge
  --ff-only`, which needs no local changes to tracked files there (else
  refused: "main has uncommitted changes in …; commit or stash them
  first."); where it is checked out nowhere, with `git update-ref`,
  guarded by its old value. So the user's folder is only ever
  fast-forwarded, and a default branch that moved meanwhile makes the
  fast-forward fail rather than lose work.
- **Squash by default**, as the board's button; rebase and merge commit
  from its menu. A squash's message is the user's, else drafted by the
  small model (ADR 0016) from what the branch brings (`git diff
  <default>...HEAD`) and its own commit subjects. A merge commit's is the
  user's, else git's "Merge branch '…'". A rebase takes none.
- **Refused before anything changes**: uncommitted changes in the
  worktree ("only commits are merged"), a branch with nothing the
  default branch lacks, and the default branch's checkout with local
  changes (checked before a rebase starts).
- **A conflict aborts and reports.** `merge-tree` leaves nothing to undo;
  a rebase is aborted (`git rebase --abort`), so the branch is as it was.
  The action fails with "It conflicts with the default branch in a.rs,
  b.rs. Nothing was merged." Resolving conflicts is board 9, a later
  slice.
- **After the merge**: push the default branch if asked (to the remote it
  tracks, else `origin` or the only remote), then remove the worktree if
  asked, keeping the branch (`oneiric/thread-<id>` still holds the
  original commits, which a squash does not). Removing it ends the
  thread's provider process first (`Effect::EndRun`, asked with the
  action), as it holds the folder open. The worktree's state becomes
  `Removed { path }`: the thread takes no message (`WorktreeRemoved`),
  messages queued meanwhile are cleared (`QueueCleared`, with the
  step), since they could never be sent, it has no git button, and its
  composer says "<branch> · merged, worktree removed". Deleting the
  thread later still deletes the branch.
- **In a dialog, not the panel.** The board draws it in a right-hand
  pull request panel, which does not exist yet (the GitHub slice); the
  menu's "Merge locally…" opens the same choices in a dialog over the
  workspace.

## Alternatives rejected

- **`git merge` in the project's folder** (or `git merge --squash` there):
  a conflict would leave the user's own folder mid-merge, and a squash
  would stage into their index. Building the result in the worktree and
  fast-forwarding keeps the user's folder out of it.
- **Switching the worktree to the default branch**: git refuses while the
  project's folder has it checked out.
- **Moving the default branch's ref while it is checked out**: its
  working tree would no longer match it, and look changed.
- **Keeping the thread going in the project's folder after removing its
  worktree**: its provider session belongs to the worktree's folder, and
  the thread would start working on the default branch unasked.

## Consequences

- `SCHEMA_VERSION` 16: the `merge` action and the `merged` and
  `worktree_removed` steps; a build at 15 refuses the log.
- Protocol 1 gains, additively, `run_git_action`'s `merge` action
  (`{"merge": {"strategy", "push"?, "remove_worktree"?}}`), the two
  steps, the worktree's `removed` state and the status's
  `ahead_of_default` (what the merge would bring, which also enables the
  menu entry).
- Squash and merge commit need git 2.38 or newer (`merge-tree
  --write-tree`); an older git refuses with its own words. `commit-tree`
  runs no commit hooks.
- Not yet: "Run tests first" (it needs the project's test command, from
  Git settings), "Open a pull request instead" (GitHub), resolving
  conflicts (board 9), and a drafted message shown before merging (the
  box is empty, and drafted if left so).
