# 0006: Settings live in a JSONC file that only the daemon reads and writes

Status: accepted (2026-12-17; amended 2026-12-23 by ADR 0028: projects)

## Context

oneiric needs user settings. People expect to edit config by hand, keep it
in dotfiles and let agents change it with ordinary file tools. The app also
needs a settings screen, and the desktop and later iOS clients must agree on
the values. The daemon owns all state and behaviour (ADR 0001), and decisions
are pure and replayable (ADR 0003).

Zed and VS Code use a JSONC `settings.json` that is the source of truth,
with the settings screen writing to it. Codex's app-server owns its
`config.toml` and lets clients read and write it only through its protocol
(`config/read`, `config/value/write` with an expected version, per-key
origins). Conductor and Delta keep settings in the app only, with no file to
edit. Warp went the other way and moved to a file as the source of truth.

## Decision

- **One user file, JSONC.** `settings.json` allows comments and trailing
  commas. It lives in the per-user config directory (`dirs::config_dir()`:
  `%APPDATA%\oneiric\settings.json` on Windows, Roaming AppData as Zed and
  VS Code use), apart from the state database in Local AppData. Dev builds
  keep it under `.dev/`.
- **Only the daemon touches the file.** It watches the file. If the file stops
  parsing, it keeps the last good settings (at start, the defaults) and
  reports the error. A field with the wrong type is dropped on its own, and
  a key that is no setting is kept in the file and ignored, both as in Zed.
- **Clients change settings through the protocol.** A client that sends
  `watch_settings` gets a `settings` message at once and after every change.
  It holds the settings (the defaults with the file over them), the file's
  version, each setting's status and the problems with the whole file (it
  does not parse, cannot be read, or is not watched). A status says whether
  the file sets the setting, what could not be used for it, and what
  outranks the file: when `overridden_by` is set (`RUST_LOG` for
  `log.level`), the value in the settings is not the one in effect.
  `write_setting` takes a dotted key, a JSON value and an `expected_version`;
  `reset_setting` takes a key and an `expected_version` and removes the key,
  so it has its default. Both are refused with a `conflict` reply when the
  file is no longer at that version, so a concurrent hand edit is never
  overwritten. The version is a SHA-256 of the file's bytes, empty when
  there is no readable file, and clients treat it as opaque. A watching
  client gets the settings a write left before the write's reply. The daemon
  edits the file in place, keeping comments, and writes it atomically.
- **Typed in `oneiric-protocol`.** The `Settings` types live in a `settings`
  module there, so the protocol schema snapshot shows every settings change
  and Swift gets the same types. The JSON Schema for editors is generated from
  them with `schemars`. A new setting is an optional field with a default,
  which is an additive protocol change. Once there is a release, renaming a
  key needs a migration of the file that is never edited once shipped, and,
  since a renamed field is not an additive protocol change, a new
  `PROTOCOL_VERSION`. The schema also says which keys are settings
  (each property with an `x-oneiric-scope`) and what clients show for each:
  title, description, scope and choices (and, since ADR 0010, whether it
  names a program to pick: `x-oneiric-control: program`). Clients take
  these from it rather than writing them out again, and only arrange
  settings into sections.
- **Layers, lowest first:** built-in defaults, then the user file, then
  what that file overrides for a project (its `projects` key, ADR 0028),
  then overrides from outside the file (today only `RUST_LOG`, which
  outranks `log.level`). Clients see them through a setting's status,
  once for the user and once for each project: whether the file sets it,
  and what outranks the file. When settings from a repository (which need
  folder trust first), command-line overrides or an admin-managed layer
  arrive, the layers become an ordered list, each with a source and a
  read-only flag, and the status names the layer that set each setting.
- **Settings are not events.** When a decision first needs a setting, the
  core gets the few values its decisions use as its own small struct in
  `DecideContext`, filled by the engine, the same way it gets the time and
  IDs (none does yet). The events a decision produces record the
  resolved value, so replaying the log never depends on today's settings.
  Settings used only by side effects (binary paths, environment, timeouts)
  go to the code that runs them after commit, not to `decide`.
- **Every setting has a scope, `machine` or `user`** (`x-oneiric-scope` in
  the schema). A machine setting (a binary
  path, environment variables, limits) never leaves its daemon. A user
  setting is a personal preference that may later sync between daemons.
- **Client preferences stay on the client.** Window layout, per-device font
  size and appearance, and keybindings (a separate desktop `keymap.json`) are
  not daemon settings. The desktop app keeps its own in `desktop.json` in the
  per-user config directory that stays on the machine
  (`%LOCALAPPDATA%\oneiric` on Windows, which a roaming profile does not
  carry; `.dev` in a development build). Only the app reads and writes it.
  (Added 2026-12-18, when the theme became the first client preference;
  since 2026-12-23 what the title bar and the git panel show are too.)
- **No secrets in the file.** The daemon keeps credentials in the OS
  credential store.

## Considered options

- **App-only storage (rows in the store, edited only through the UI).**
  Rejected: no hand editing, version control or agent edits with file tools.
- **TOML** (Codex, with `toml_edit`). A sound fallback. Rejected because the
  protocol and its schema are already JSON and Zed, the UI reference, uses
  JSONC.
- **Settings as a JSON value plus schema on the wire, typed only in the
  daemon.** Rejected: it would let clients show new settings without code changes, but
  read values by key-path strings, hide settings changes from the protocol
  snapshot and need an exception to "only `oneiric-protocol` defines wire
  types".
- **Clients writing the file directly.** Rejected: two writers race, and the
  iOS client has no access to the file.
- **Resolving settings into commands in `oneiric-server`.** Rejected: it
  would keep
  them out of the core, but a rule that needs both state and a setting would
  then live outside `decide`.

## Consequences

- Syncing user settings across devices and daemons waits for accounts and
  sign-in, which get their own decision. The scope is what keeps machine
  settings out of any future sync.
- With a remote daemon, each daemon has its own file. Clients read and write
  settings per connection and show which daemon they are editing.
