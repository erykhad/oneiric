# 0007: Archiving hides a project or thread; nothing else changes

Status: accepted (2026-12-17)

## Context

ADR 0005 left removing and archiving projects and threads for later. How
other agent apps do it:

- **T3 Code** (`apps/server/src/orchestration-v2`): `thread.archive` and
  `thread.unarchive` set and clear `archivedAt` on the thread; repeating an
  archive keeps the first time. Archiving a thread also settles its runs
  (and revokes its tool credentials). A project has `archivedAt` too.
- **Zed** (`agent_ui/src/thread_metadata_store.rs`): archiving is a flag on
  the thread's metadata. When the last thread using a git worktree is
  archived, Zed saves the worktree's staged and unstaged changes as commits
  and deletes the folder, so unarchiving can put it back.
- **Orca**: "Archive frees disk space and keeps the workspace in the
  sidebar": an archived workspace loses its folder, not its row.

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
- Where archived rows are shown is the client's, as grouping is (ADR
  0005): the desktop sidebar lists them under one "Archived" group at the
  bottom, closed until opened.
- When agent turns exist, archiving a thread will stop its running turn,
  as T3 Code settles its runs. Nothing on disk changes when archiving:
  a thread's worktree (when threads get worktrees) is kept, unlike Zed's
  and Orca's, so unarchiving needs no restore.

## Consequences

- An archived row still takes renames and stays readable; only new
  threads in an archived project are refused.
- Freeing disk space is deleting's job, not archiving's.
