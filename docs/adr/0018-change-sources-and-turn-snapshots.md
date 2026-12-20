# 0018: The Changes tab lists a branch's, a commit's or a turn's changes, and turns are snapshotted in the repository

Status: accepted (2026-12-20)

## Context

The Changes tab (ADR 0015, 0017) listed only the working tree against
the last commit. The user asked for Zed's mode menu ("Uncommitted",
"Compare Against Base ›" with a branch picker, shown as "Since main"),
and besides it the changes of one commit on the current branch and of
one turn of the thread.

Git knows a branch's and a commit's changes. It does not know a turn's.
How other agent apps track a turn (researched with the user, 2026-12-20):

- Claude Code (`/rewind`), Cursor and Zed (its agent's action log) track
  the files their own edit tools touched: a file only a shell command
  changed is missed.
- Cline and Roo Code snapshot the project into a shadow git repository
  of their own (Cline after every tool use, commands included).
- T3 Code snapshots the working tree into the user's repository as
  hidden refs (`refs/t3/checkpoints/<thread>/turn/<n>`), through a
  scratch index, and diffs turn N's checkpoints. Its tracker shows refs
  piling up with no cleanup, and a recreated worktree losing its base.
- Orca has no per-turn snapshots ("worktree checkpoints" are status
  comments).

The user chose T3 Code's approach, without its two flaws.

## Decision

- **A turn is snapshotted at both ends.** At each `TurnStarted` and
  `TurnEnded`, wherever a turn starts (a message, the queue, the provider
  going on by itself) or ends, the core asks for
  `Effect::SnapshotTurn { thread_id, turn, folder, point }`
  (`oneiric_core::snapshot_effects`, which the engine adds before every
  decision's own effects, so the start snapshot is asked for before the
  provider runs; `decide` itself is unchanged). A thread in no project
  has none.
- **The snapshot is a tree in the user's repository, under a ref of the
  thread's own**: the user's index copied to a scratch index in the git
  folder (so git's stat cache keeps it fast), `git add -A --ignore-errors
  -- .` into it (untracked files too, ignored ones not, and only under the
  thread's folder, so a project inside a larger repository, a home
  folder's say, never puts the rest into it), `git write-tree`, and the
  tree pinned as `refs/oneiric/threads/<id>/turns/<n>/{start,end}`. A file
  another process holds open is skipped (git exits 1); anything else git
  refuses (128) fails the snapshot rather than keep the index as it was. A
  scratch index left by a snapshot that never finished is removed by a
  later one once an hour old. The user's
  index, branches and history are untouched. A worktree's refs live in
  the shared repository, so recreating the worktree loses nothing.
- **A turn's changes are its start snapshot against its end one**, so a
  stopped or failed turn still has its own, and edits made between turns
  belong to none.
- **Deleting a thread deletes its snapshots** (`Effect::DropSnapshots`,
  from the same function, in one `git update-ref --stdin`). A thread's
  snapshots and its drop run one at a time, in the order asked, under the
  executor's per-thread lock, which stays while an effect waits for it. A snapshot or a drop that fails is logged and
  leaves only that turn without its changes; neither is run again.
- **Reads, not events**: `read_changes { thread_id, source }` answers
  `changes` with the files of `base { branch }` (from the merge base of
  the branch and `HEAD` up to the working tree, untracked files too, as
  Zed's branch mode; read with `git diff` and `git ls-files`, writing
  nothing), `commit { sha }` (against its parent; a merge against its
  first parent) or `turn { turn }`; each reply names its `request_id`, and
  the client keeps only the latest. `read_change_sources` answers
  `change_sources` with the branches (the default first, here or only on
  the remote, then the most recently committed to, at most 100, not the
  one checked out), the checked-out branch's own commits (or the default
  branch's latest, at most 50), and the turns with both snapshots.
- **The client** keeps the source chosen for the thread shown (back to
  Uncommitted for another thread), lists another source's files in one
  read-only list (no checkboxes, no Stage All), asks for the sources
  again after each status (a turn or commit may have come), and a
  branch's files too (they reach the working tree), and refills its open
  mode menu when the sources come, since a turn's end snapshot may land
  after the status. The tab's count follows the list shown.

## Alternatives rejected

- **Tracking the agent's own edits** (Claude Code, Cursor, Zed): misses
  every file a command changed.
- **A shadow repository** (Cline): nothing written into the user's
  repository, but a second copy of the project's objects per project.
- **One snapshot per turn, turn N against N−1** (T3 Code's first
  layout): a stopped turn without its checkpoint broke the diff, and
  edits made between turns were counted as the next turn's.

## Consequences

- `SCHEMA_VERSION` 16: the `snapshot_turn` and `drop_snapshots` effects.
- Protocol 1 gains `read_changes`, `read_change_sources`, `changes` and
  `change_sources`, additively.
- Turns run before this have no snapshots and are not offered.
- The start snapshot runs alongside the provider's start; an edit the
  agent makes in the first moments of a turn, before the snapshot is
  written, would count as the previous state. Where a queued message
  starts the next turn in the same decision, the ended turn's end
  snapshot runs alongside that turn's start too.
- Needs git 2.31 or newer (`--path-format=absolute`,
  `--diff-merges=first-parent`).
- Not yet: opening a file's diff from any source, a turn's or commit's
  changes for a thread in no project, and pruning old snapshots of a
  thread that lives on.
