# 0007: Archiving hides a project or thread; deleting marks it gone

Status: accepted (2026-12-17)

## Context

ADR 0005 left removing and archiving projects and threads for later. How
other agent apps do it:

- **T3 Code** (`apps/server/src/orchestration-v2`): `thread.archive` and
  `thread.unarchive` set and clear `archivedAt` on the thread; repeating an
  archive keeps the first time. Archiving a thread also settles its runs
  (and revokes its tool credentials). A project has `archivedAt` too.
  `thread.delete` commits `thread.deleted`, a tombstone (`deletedAt`), and
  in the same commit cancels the thread's active runs and pending effects;
  clients get `thread.removed` at once. A `thread-content.purge` effect then
  removes the conversation from the projections (the tombstone keeps the
  title "Deleted thread"), and a background pass prunes events older than
  a day that the projections cover. `project.delete` refuses a project
  with threads unless forced; the client then sends the thread ids it
  showed and its snapshot sequence, and the server refuses if the project
  has threads since ("Review them and try again"), deletes the threads,
  then the project. The folder is never touched; worktrees of deleted
  threads are removed by a setting, keeping any with changes.
- **Zed** (`agent_ui/src/thread_metadata_store.rs`): archiving is a flag on
  the thread's metadata. When the last thread using a git worktree is
  archived, Zed saves the worktree's staged and unstaged changes as commits
  and deletes the folder, so unarchiving can put it back. Deleting a thread
  deletes its row from SQLite. There is no project entity to delete.
- **Orca**: "Archive frees disk space and keeps the workspace in the
  sidebar": an archived workspace loses its folder, not its row. Deleting a
  workspace removes its folder in the background, shown on the row
  ("Deleting…"), with failures kept on the row and a force delete. Removing
  a project only forgets it: "worktrees, and branches are left untouched",
  since Orca finds them again by scanning git.

## Decision

- Archiving is reversible and only hides. `ArchiveProject`,
  `UnarchiveProject`, `ArchiveThread` and `UnarchiveThread` set or clear
  an archived time on the row (`archived_at_ms`). Archiving what is
  archived, or unarchiving what is not, is accepted and commits nothing,
  so a second click or a retry is harmless, and the first time stays.
- An archived project hides its threads with it, without touching them:
  each thread keeps its own archived time, so unarchiving the project
  brings back exactly the threads it hid. No thread can be started in an
  archived project.
- A thread is listed only with its project, so `UnarchiveThread` on a
  thread in an archived project brings the project back with that thread
  alone: in the same commit, the project's other threads it hid are
  archived on their own (as of when the project was), so they stay
  hidden. Bringing back one thread never brings back others.
- Where archived rows are shown is the client's, as grouping is (ADR
  0005): the desktop sidebar leaves them out of its list and shows them
  in the projects' place while the clock in its footer is on, as Zed's
  sidebar shows its thread history. Opening a thread from there sends
  `UnarchiveThread`.
- Deleting is not reversible. `DeleteThread` and `DeleteProject` commit
  `ThreadDeleted` and `ProjectDeleted`, which take the row out of the
  projection; clients get `thread_removed` and `project_removed`, and a
  snapshot leaves the row out. Deleting what was deleted is accepted and
  commits nothing.
- An id is never used again: the projection keeps the newest id ever
  created and hands out the next. (Ids used to be the highest live id plus
  one, so deleting the newest thread would have given its id to the next
  one, and a resuming client would have taken the new thread for the old.)
- Deleting a project deletes its threads, archived ones too, in the same
  commit, each by its own event before the project's. The command names
  the threads the user was shown when they confirmed it, and `decide`
  refuses it if the project has any other, as T3 Code does, so nothing the
  user did not see is deleted. The project's folder is never touched.
  Moving the threads to no project (Orca's "forget") was rejected: a
  thread is the daemon's record of a conversation in that folder, not
  something found again by scanning it.
- (Added 2026-12-22, ADR 0024.) Deleting a thread deletes its reviews the
  same way: in the same commit, named by the command, refused if one was
  not shown. Archiving a thread leaves its reviews, and their findings in
  its queue, as they are.
- Delete marks first and cleans up after. The `ThreadDeleted` commit is
  what the user sees (the row goes at once); what has to be undone
  outside the log runs afterwards as effects of that commit, as ADR 0003
  says side effects do: stopping the thread's turn (`Effect::EndRun`),
  removing its worktree and branch (`Effect::RemoveWorktree`, ADR 0014),
  and purging its transcript, which does not exist yet. A worktree with
  uncommitted changes is removed too, as the user decided on 2026-12-20:
  the delete confirmation says the worktree, its branch and its
  uncommitted changes go, rather than the delete keeping a worktree the
  user can no longer see. A cleanup that fails never brings the row back;
  a failed removal is logged, as no row is left to report it on.
- When agent turns exist, archiving a thread will stop its running turn,
  as T3 Code settles its runs. (Amended 2026-12-19, as the user decided:
  archiving a thread, or its project, hides it at once and clears its
  queue; its running turn goes on, and it is fully archived when the
  turn ends. A turn that waits for an approval when it is hidden, or asks
  for one while it is, is stopped and the approval cancelled, since
  nobody can see it to answer. Deleting stops the thread's `claude`, as
  `Effect::EndRun`.) Nothing on disk changes when archiving:
  a thread's worktree is kept, unlike Zed's
  and Orca's, so unarchiving needs no restore.

## Consequences

- An archived row still takes renames and stays readable; only new
  threads in an archived project are refused.
- Freeing disk space is deleting's job, not archiving's.
- A deleted thread's title stays in the event log, in its
  `thread_created` and `thread_renamed` events, until the log is pruned.
  Pruning needs persisted projections (planned in ARCHITECTURE.md); until
  then nothing rewrites stored events, which keeps the rule that an event
  never changes once committed.
- A resume that spans the creation and the deletion of a project gets a
  snapshot (the project changed again after it was created), so a client
  never sees a project's removal without having seen the project.
