# 0017: The git button runs commit, push and pull as logged actions of a thread

Status: accepted (2026-12-20; amended 2026-12-23 by ADR 0031: the default
branch has a fallback the user names)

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
  the commit editor);
- a commit held every change (`git add -A`) while there was no staging;
  with staging (revised 2026-12-20, below) it holds what is staged, or
  every tracked change when nothing is, as Zed's does;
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
  button and the conversation show.
- **The executor runs the user's git** (`oneiric-git`, ADR 0014):
  `git switch -c oneiric/thread-<id>` when the user moves the changes off
  the default branch; `git add -u` when nothing is staged, nothing to
  commit refused, `git commit --cleanup=strip -m <message>` with the
  user's hooks; `git push` to the
  upstream, or `git push -u` to `origin` (or the only remote) the first
  time; `git pull --ff-only`. The message is the user's, or drafted as
  ADR 0016 does. No prompt ever waits for input (`GIT_TERMINAL_PROMPT=0`).
- **The status says what the button needs**: the repository's default
  branch (`origin/HEAD`, else `main` or `master`), whether it has a
  remote, and the commit checked out (its hash and subject), so the
  client works out the buttons and the guard from data the daemon sends
  (ADR 0015's status, three fields more).
- **Laid out as Zed's git panel** (revised 2026-12-20, before release,
  from the canvas's board 0): a header with Zed's mode menu
  ("Uncommitted"), the lines changed, its view options menu (List or
  Tree, by path or name, grouped as tracked and untracked or not, for
  the session) and Stage All (Unstage All in its menu); the sections,
  which fold, each with its count and a checkbox; the files, each with a
  checkbox, none opening a diff or folding; the branch with Zed's remote
  button (Fetch while level, ↑N Push, ↓N Pull, Publish, Republish; Fetch,
  Pull and Push in its menu); the commit editor, whose field takes the
  message (blank: drafted, as ADR 0016), whose sparkle button fills it
  with a draft to edit, and whose split button is Commit (or Commit
  Tracked with nothing staged), with Commit & push in its menu; then the
  commit checked out, with Zed's Uncommit (`git reset --soft HEAD^`,
  its changes left staged; not for a first commit). Fetch and
  Uncommit are git actions like the others. How an action went is shown
  in the conversation, not the panel. Board 2's single "next step"
  button and its "Commit with message…" dialog are gone. Sizes and
  spacing are Zed's, on the design system's type (file names at its 13px
  UI size where Zed's are 14px, the rest at 12px).
- **Staging, as Zed's checkboxes**: the status says how much of each
  file is staged (`staging`), and `stage_files { thread_id, paths,
  staged }` stages (`git add -A`) or unstages (`git restore --staged`,
  `git rm --cached` before the first commit) them, then sends the status.
  The index is observed, like the status, so staging records nothing and
  is no decision; the daemon asks the core's rule first
  (`oneiric_core::git_folder`, which a git action asks too): a
  repository's folder, not archived, no turn or git action running.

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
  `git` entry, the status's `default_branch`, `has_remote`,
  `last_commit` and each file's `staging`, and `stage_files`,
  additively.
- The desktop app sends `draft_commit_message` for the commit editor's
  sparkle button.
- Not yet: staging part of a file (hunks), Zed's "Staged & Unstaged"
  grouping, its branch mode ("Branch" against the base), View Diff,
  keeping the view options and folded sections across restarts, a
  drafted message that sees only what is staged, Zed's warning before
  uncommitting a pushed commit and its putting the undone message back
  in the editor, opening a commit, choosing the model that drafts, the
  canvas's GitHub states (pull requests, "Update branch", merging), a
  branch name drafted from the thread, and listing a thread's commits.
