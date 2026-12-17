# 0006: Settings live in a JSONC file that only the daemon reads and writes

Status: accepted (2026-12-17)

## Context

oneiric needs user settings. People expect to edit config by hand, keep it
in dotfiles and let agents change it with ordinary file tools. The app also
needs a settings screen, and the desktop and later iOS clients must agree on
the values. The daemon owns all state and behaviour (0001), and decisions are
pure and replayable (0003).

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
  parsing, it keeps the last good settings and reports the error. A field with
  the wrong type is dropped on its own, and a key that is no setting is kept
  in the file and ignored, both as in Zed. The daemon sends clients the
  effective settings and any errors.
- **Clients change settings through the protocol.** A client that sends
  `watch_settings` gets a `settings` message at once and after every change:
  the effective values, the file's version, and each setting's status
  (whether the file sets it, what could not be used for it, and what
  outranks the file, such as `RUST_LOG` for `log.level`). `write_setting`
  takes a dotted key, a JSON value and the version the client saw;
  `reset_setting` removes a key so it has its default. The version is
  required, so a concurrent hand edit is a `conflict` reply, never an
  overwrite. It is a SHA-256 of the file's bytes, empty when there is no
  file, and clients treat it as opaque. A watching client gets the settings
  a write left before the write's reply. The daemon edits the file in place,
  keeping comments, and writes it atomically.
- **Typed in `oneiric-protocol`.** The `Settings` types live in a `settings`
  module there, so the protocol schema snapshot shows every settings change
  and Swift gets the same types. The JSON Schema for editors is generated from
  them with `schemars`. A new setting is an optional field with a default,
  which is an additive protocol change. Renamed keys get a migration that is
  never edited once shipped. The schema also says which keys are settings
  (each property with an `x-oneiric-scope`) and what clients show for each:
  title, description, scope and choices. Clients take these from it rather
  than writing them out again, and only arrange settings into sections.
- **Layers are an ordered list**, each with a source and a read-only flag:
  built-in defaults, then the user file today. Project settings (which need
  folder trust first), command-line overrides and an admin-managed layer
  slot in later without a redesign. Clients see a setting's layers through
  its status: whether the file sets it, and what outranks the file.
- **Settings are not events.** The core gets the few values its decisions use
  as its own small struct in `DecideContext`, filled by the engine, the same
  way it gets the time and IDs. The events a decision produces record the
  resolved value, so replaying the log never depends on today's settings.
  Settings used only by side effects (binary paths, environment, timeouts)
  go to the code that runs them after commit, not to `decide`.
- **Every setting is tagged `machine` or `user`.** A machine setting (a binary
  path, environment variables, limits) never leaves its daemon. A user
  setting is a personal preference that may later sync between daemons.
- **Client preferences stay on the client.** Window layout, per-device font
  size and appearance, and keybindings (a separate desktop `keymap.json`) are
  not daemon settings.
- **No secrets in the file.** The daemon keeps credentials in the OS
  credential store.

## Considered options

- **App-only storage (rows in the store, edited only through the UI).**
  Rejected: no hand editing, version control or agent edits with file tools.
- **TOML** (Codex, with `toml_edit`). A sound fallback. Rejected because the
  protocol and its schema are already JSON and Zed, the UI reference, uses
  JSONC.
- **Settings as a JSON value plus schema on the wire, typed only in the
  daemon.** It would let clients show new settings without code changes, but
  read values by key-path strings, hide settings changes from the protocol
  snapshot and need an exception to "only `oneiric-protocol` defines wire
  types".
- **Clients writing the file directly.** Rejected: two writers race, and the
  iOS client has no access to the file.
- **Resolving settings into commands in `oneiric-server`.** It would keep
  them out of the core, but a rule that needs both state and a setting would
  then live outside `decide`.

## Consequences

- Syncing user settings across devices and daemons waits for accounts and
  sign-in, which get their own decision. The `machine`/`user` tag is what
  keeps machine settings out of any future sync.
- With a remote daemon, each daemon has its own file. Clients read and write
  settings per connection and show which daemon they are editing.
