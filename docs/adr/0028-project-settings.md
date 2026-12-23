# 0028: A project overrides settings in the user's own settings file

Status: accepted (2026-12-23)

## Context

Some settings are right for one repository and wrong for the next: the
setup script a worktree runs, the model, a terminal's variables. ADR 0006
left project settings for later because it expected them in a file in the
repository. Such a file comes with a clone, and a setup script or a shell
in it would run what a stranger wrote, so it needs folder trust first
(issue #78, still open).

T3 Code keeps a project's overrides with the user's own settings instead,
and its settings screen has a selector at the top: "Applying settings for
‹environment› / ‹project›".

## Decision

- **The overrides are in the user's own `settings.json`**, under
  `projects`, by project folder. No file in a repository is read, so
  nothing asks for trust.

  ```jsonc
  { "git": { "setupScript": "npm ci" },
    "projects": { "C:\\code\\acme": { "git": { "setupScript": "pnpm i" } } } }
  ```

- **Order: the project's override, then the user's setting, then the
  default.** An override replaces the setting whole. `terminal.env` alone
  is merged by variable name: the project's are added to the user's and
  win. `null` where a setting allows it says "none", for a project that
  goes without what the user has.
- **The schema says which settings can be overridden**:
  `x-oneiric-project: true`, `SettingDefinition::per_project`. A new
  setting joins by adding the attribute. Left out are those of the machine
  or the whole daemon (`providers.claude.path`, `log.level`) and those
  about keeping terminals (`terminal.maxScrollHistoryLines`,
  `terminal.restore`). One of them under a project is reported and ignored.
  The JSON Schema for editors has `projects` too, derived from the same
  attribute.
- **Folders are compared as the core compares projects' roots**: slashes
  either way, with or without one at the end, and in any case on Windows
  and macOS. Of two entries for one folder the first by name counts, and
  the other is reported. An entry for a folder that is no project is kept
  and ignored silently: the project may come back.
- **A bad override costs only itself.** The project has the user's setting
  there, and the problem is the project's: it is in its statuses (or, about
  the whole entry, its `problems`), not in the user's.
- **The daemon resolves; nobody else merges.** What runs in a thread asks
  for the settings of the thread's project (`Loaded::settings_for`), the
  user's for a thread in none: the setup script, Claude's model, mode and
  auto-resume, the variables Claude and terminals get, terminals' shell and
  folder. An effect learns its thread's project from the engine
  (`EffectContext::project_root_of`), not from the settings of the moment
  it was asked for, so a change reaches a running `claude` as the user's
  own does. The `settings` message carries, for every project, the
  resolved settings, every setting's status, and which variables are the
  project's own. It is sent again when a project is added or removed.
- **`write_setting` and `reset_setting` take an optional `project_id`.**
  The version, conflicts, comments and formatting are as ADR 0006 has them.
  A write goes into the entry the file has for the folder, however that is
  written, or makes one. Removing a project's last override removes its
  empty objects, unless a comment is in one.
- **The settings window has the selector** over the page. The machine is a
  label while the app connects to one daemon. With a project chosen, a dot
  and Reset mark what the project overrides, and what no project can
  override, client preferences included, only shows. With all projects, a
  row names the projects that override it, and goes to them.

## Considered options

- **A file in the repository** (`.oneiric/settings.json`, as Zed and Claude
  Code have). Shareable with a team, but it needs folder trust. It can
  still come as one more layer.
- **Overrides in the store, on the project's row.** Rejected: no hand
  editing or dotfiles, and two places to look for a setting (ADR 0006).
- **A file per project in the config directory.** Rejected: more files to
  watch and to name after folders, for nothing the one file does not do.
- **By project id.** Rejected: people write the file, and an id means
  nothing to them, nor to another machine.
- **Sending the layers and having clients merge.** Rejected: behaviour
  belongs in the daemon, and every client would repeat it.
- **The project's folder in `Effect::RunTurn`.** Rejected: effects are
  stored, and what a thread's project is does not change.

## Consequences

- A project that moves to another folder loses its overrides until the
  entry's key is changed by hand.
- Folders are a machine's own, so a file shared between machines needs an
  entry for each one's folder.
- The `settings` message grows with the number of projects: every status is
  repeated for each.
