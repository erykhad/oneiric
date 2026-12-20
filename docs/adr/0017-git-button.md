# 0017: The git button runs commit, push and pull as logged actions of a thread

Status: accepted (2026-12-20)

## Context

The design canvas's board 2 ("The git button") first gave a thread one button
at the bottom of its Changes tab whose label is the next useful step
(Commit & push, Push, Pull, Up to date), with every step in its menu, a
progress line while a step runs, and a guard before committing straight
to the default branch from the project's own checkout. The canvas also
shows what was done in the conversation ("Committed e7f0c21 …", "Pushed
origin/…").

Decided with the user before this slice (2026-12-20):

- one click commits with a message a small model drafts (ADR 0016); a
  message can be edited first (board 2's "Commit with message…", now
  the commit box);
- a commit holds every change (`git add -A`, ignored files left out):
  there is no staging yet;
- what the button does is recorded in the thread's history, not shown
  only on the button;
- this slice has Commit, Commit & push, Push, Pull and the guard; GitHub
  (pull requests, "Update branch", merging) comes later.

## Decision

- **A git action is a command, events and an effect**, as a turn is
  (ADR 0003, 0009). `run_git_action { thread_id, action, message?,
  new_branch }` is decided in the core: refused for a thread in no
  project, while its worktree is not ready, while a turn or another git
  action runs, or for an archived thread. It commits `GitActionStarted`
  and asks for `Effect::RunGitAction` in the thread's working folder.
  The executor reports each step done (`RecordGitStep` →
  `GitStepDone`: branch created, committed with its hash and subject,
  pushed to remote/branch, pulled N commits) and the end
  (`EndGitAction` → `GitActionEnded`, with git's words if it stopped).
  A daemon that stops mid-action ends it failed; it is not run again,
  since git keeps whatever step it finished.
- **One at a time, and never during a turn.** A git action and a turn
  would race over the same working tree and index. Messages sent while a
  git action runs wait in the queue, as while a worktree is made
  (ADR 0014), and the first goes when it ends.
- **Shown in the last turn.** The events carry the thread's last turn
  number, and the turn's fold (ADR 0011) adds one `Entry::Git` for the
  action, changed in place as steps come; so pages and the live fold
  agree, and a thread with no turn yet shows the action only on its row.
  The thread's row carries its running or last action (`git`), which the
  button and the progress line show.
- **The executor runs the user's git** (`oneiric-git`, ADR 0014):
  `git switch -c oneiric/thread-<id>` when the user moves the changes off
  the default branch; `git add -A`, nothing staged refused, `git commit
  --cleanup=strip -m <message>` with the user's hooks; `git push` to the
  upstream, or `git push -u` to `origin` (or the only remote) the first
  time; `git pull --ff-only`. The message is the user's, or drafted as
  ADR 0016 does. No prompt ever waits for input (`GIT_TERMINAL_PROMPT=0`).
- **The status says what the button needs**: the repository's default
  branch (`origin/HEAD`, else `main` or `master`), whether it has a
  remote, and the commit checked out (its hash and subject), so the
  client works out the buttons and the guard from data the daemon sends
  (ADR 0015's status, three fields more).
- **Laid out as the canvas's board 0 and Zed's git panel** (revised
  2026-12-20, before release): under the files, a branch row whose split
  button syncs the branch (Pull ↓N, Push ↑N, Publish, Up to date, with
  Push and Pull in its menu); then a commit box, whose field takes the
  message (blank: drafted, as ADR 0016), whose sparkle button fills the
  field with a draft to edit, and whose Commit split button offers
  Commit & push in its menu; then the commit checked out. Board 2's
  single "next step" button put committing and syncing behind one label,
  which board 0 separates, and its "Commit with message…" dialog became
  the inline field. No row opens a diff or folds. Sizes and spacing
  are Zed's git panel's, on the design system's type (file names at its
  13px UI size where Zed's are 14px, the rest at 12px), and its view
  options menu lays the files out: List or Tree, sorted by path or name,
  grouped as tracked and untracked or not; it lives in the client, for
  the session.

## Alternatives rejected

- **A query, like the draft (ADR 0016)**: a commit changes the
  repository, and the user asked for it in the thread's history, seen by
  every client and after a restart.
- **Commands without the core** (the server running git directly): the
  rules (no git during a turn, queueing messages) are domain rules, and
  only the core can apply them against the thread's state.
- **Re-running an interrupted action**: a commit that went through would
  be made again, or a push repeated without the user knowing.

## Consequences

- `SCHEMA_VERSION` 15: three events and an effect.
- Protocol 1 gains `run_git_action`, the row's `git`, the transcript's
  `git` entry and the status's `default_branch`, `has_remote` and
  `last_commit`, additively.
- The desktop app sends `draft_commit_message` for the commit box's
  sparkle button.
- Not yet: staging part of the changes (board 0's checkboxes, "Stage
  All", "Commit Tracked", Zed's "Staged & Unstaged" grouping), Fetch,
  keeping the view options across restarts, its "All changes" menu and filter, undoing the
  last commit and opening it, choosing the model that drafts, the
  canvas's GitHub states (pull requests, "Update branch", merging), a
  branch name drafted from the thread, and listing a thread's commits.
