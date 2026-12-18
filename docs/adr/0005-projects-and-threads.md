# 0005: Projects are daemon entities; a thread may belong to one

Status: accepted (2026-12-17)

## Context

Agents work in a folder, and users think of their threads per repository.
How other agent and editor apps model this:

- **T3 Code** (`packages/contracts`, and its SQLite projections): a project
  is a stored entity (`id`, `title`, `workspace_root`, scripts, pinned and
  archived times) changed by `project.create`, `project.update` and
  `project.delete`. Every thread has a required `projectId`, plus its
  branch and worktree path. Clients get one shell stream: a `snapshot` of
  projects and threads, then `project.updated` / `project.removed` /
  `thread.updated` / `thread.removed`, each with a sequence number.
- **Zed** (`crates/agent_ui/src/thread_metadata_store.rs`,
  `crates/sidebar`): there is no project entity. Each thread stores its
  folder paths; the sidebar derives project groups by keying threads on
  their main-worktree paths (so git worktrees group under their repository)
  and flattens them into one virtualized list of project headers and
  threads. Which groups are collapsed is the client's state.
- **Orca** (stablyai/orca): a repository is registered (`repoId`, a base
  ref); each task is a git worktree of it, nested in the sidebar by a parent
  worktree, with agent sessions in its terminals.

## Decision

- A project is an entity in the daemon's event log (`ProjectCreated`,
  `ProjectRenamed`), identified by an engine-allocated id and known by its
  absolute root path. One project per folder: roots are compared with
  separators unified and, on Windows and macOS, case folded, as T3 Code
  keys worktree paths. The name defaults to the folder's name. Whether the
  folder exists is not checked: `decide` does no IO.
- A thread belongs to one project or to none (the user's choice, so a quick
  question needs no folder). Threads stored before projects existed read as
  threads in no project; their stored format is unchanged.
- Clients get rows, never events: a `snapshot` (projects in creation order,
  threads most recently changed first), then `project_upserted` and
  `thread_upserted`, all on the existing resume stream. Projects keep
  creation order, which is stable while agents run; T3 Code's "latest
  activity" order was considered and rejected for moving rows on their own.
- Grouping threads under projects, collapsing groups and what is selected
  are the desktop view-model's (as in Zed's sidebar), computed from the
  rows. This is decided against AGENTS.md's "behaviour belongs in the
  daemon" on purpose: grouping is a filter on the `project_id` every
  thread row already carries, collapsing and selection are one window's
  state that the daemon must not know, and a phone may lay the same rows
  out differently (one project per screen). Anything a client could get
  wrong about the data itself, such as order and which project a thread
  is in, stays the daemon's and arrives as data.

## Consequences

- A thread's working folder is its project's root; a thread in no project
  will need a working directory decided when agents run (a scratch folder,
  or asking for one). ADR 0008 decides it: the user's home folder.
- Removing or archiving projects and threads, worktrees per thread (T3
  Code's `worktree_path`, Orca's tasks) and per-project settings come as
  new events and row fields, additively.
- The desktop app picks a project's folder with the platform's dialog, so
  the folder is on the client's machine. That is the daemon's machine while
  the daemon serves loopback only; remote clients will need the daemon to
  offer its own folders.
