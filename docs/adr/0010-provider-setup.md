# 0010: Each provider has its own settings group, and its setup is checked by the daemon

Status: accepted (2026-12-19)

## Context

People need to set up the coding agents oneiric drives from the app, not
only by hand in `settings.json`: Claude now, Codex, Antigravity and others
later. Each one is its own program, installed and signed in on its own
(ADR 0008: Claude's sign-in stays Anthropic's). What a user needs to see is
whether oneiric can run it: where the program is and how it was found,
whether its version is one the adapter was tested with, and whether it is
signed in. What a user needs to set, first, is where the program is when
it is not where oneiric looks.

How others do it:

- **Zed** has an "Agents" settings page: one row per agent server with
  its status, source and actions, and each agent's settings in
  `agent_servers.<name>` (`command`, `args`, `env`, `default_mode`,
  `default_model`) (`crates/settings_ui/src/pages/external_agents_page.rs`).
- **T3 Code** has "Settings → Providers": Claude's own sign-in started from
  the app, or "Do it in a terminal instead", and per instance
  `CLAUDE_CONFIG_DIR`, environment variables, launch arguments and custom
  models ([providers-claude.md](https://github.com/pingdotgg/t3code/blob/6da2eccc26c15a661ef1247c0630867f341a4308/docs/user/providers-claude.md)).
- **Orca** lists "Installed agents" (detected CLIs) under Settings →
  Agents, with "Per-agent launch defaults" whose Command field takes the
  full path of a CLI outside `PATH`, and keeps account switching apart, in
  "AI Provider Accounts" ([orca.dev/docs/settings](https://orca.dev/docs/settings)).

None of them lists agents it cannot run as placeholders.

## Decision

- **One settings group per provider, `providers.<id>`.** Claude's are
  `providers.claude.*`, camelCase within the group (as the planned
  `providers.claude.autoResume`). The first is `providers.claude.path`, a
  machine setting: the absolute path of the native `claude`; unset (or
  blank), the daemon looks on `PATH`, then in `~/.local/bin`. A provider
  added later gets its own group, with only the settings its adapter
  really uses; nothing is shared across providers until two need the same
  thing.
- **The daemon reads them where it starts a provider.** The settings for
  Claude reach the adapter as `ClaudeConfig` in a `tokio::sync::watch`
  channel, and whatever starts a `claude` (a thread's run, the usage probe,
  the status check) reads it at that moment, so a new path applies to the
  next start without a restart. They are used only by side effects, so
  they stay out of `decide` (ADR 0006).
- **The setup is checked by the daemon and sent as data.** The adapter's
  status check finds the program (and how: the setting, `PATH`, the
  installer's folder), reads its version against the tested range, and,
  for a version it runs, starts it with no prompt and sends `initialize`,
  whose `account` names the plan (`Claude Pro`) or the platform
  (`bedrock`). A client that sends `watch_providers` gets a `providers`
  message at once and on every change: the providers the daemon has, in
  the order to show them, each with its setup, as one list that replaces
  the last. `check_providers` checks again. The client only words it.
- **When it is checked.** When the first client watches and no check has
  run for the settings in effect, when the provider's settings change
  while someone watches, and when a client asks. Never on a timer: what it
  reports changes when the user installs, updates or signs in to the
  program, and they ask again then. Like plan usage, the status is one
  value per provider, replaced whole and checked again after a restart;
  it is not an event.
- **Sign-in is the program's.** The status says what the program reports
  and nothing else; oneiric reads no credentials or account files and
  offers no sign-in. A program that reports no plan is shown as such, with
  the advice to run it in a terminal to sign in.
- **The daemon says which providers it has.** The settings window lists
  exactly the providers in the daemon's last `providers` message, today
  Claude alone, and keeps no list of its own (AGENTS.md: behaviour
  belongs in the daemon). Its Providers section (first in the window)
  shows a card per provider: its status, Check again, then its settings.
  Without a list from the daemon on this connection it shows one muted
  line instead, as Zed draws an empty panel: not connected, connecting,
  or asking; and an empty list says the daemon has no providers. The path is chosen with the platform's file dialog, which is
  the daemon's machine while the daemon serves loopback only; the schema
  marks the setting `x-oneiric-control: program`, so the client takes
  that from it rather than from a list of its own.

## Considered options

- **Flat keys (`claudePath`) or one shared `agents.*` group.** Flat keys
  scatter a provider's settings; a shared group invents fields some
  providers lack. Per-provider groups match how each adapter declares only
  what its provider has.
- **Merging the status check into the usage probe.** Both start `claude`
  and send `initialize`, and one probe could feed both. Kept apart for
  now: the usage probe runs every five minutes while watched, the status
  check rarely, and their failures mean different things; one probe can
  feed both once the cadences are settled.
- **Checking on a timer.** It would notice a sign-in without the user
  asking, at the cost of starting `claude` again and again for something
  that rarely changes.
- **"Coming later" rows for Codex and Antigravity.** Rejected by the user:
  rows that do nothing, for adapters that do not exist.
- **A text field for the path.** Works with a remote daemon, but a typo
  away from a confusing error; the file dialog is enough while the daemon
  is local, and the status says what is wrong with a path set by hand.

## Consequences

- What `initialize` answers for a signed-out `claude` has not been
  recorded, so "no plan reported" is the best the status can say until a
  recording of it exists.
- A remote daemon will need its own way to pick a path (a daemon-side
  browser, or a text field), since the client's file dialog shows the
  client's machine.
- The default model and default permission mode came next (2026-12-19),
  on the merged executor and approvals; see below.

## Addendum: default model and permission mode (2026-12-19)

- **`providers.claude.model`** (user): the model a thread's `claude`
  starts with, passed as `--model`. Unset, `claude` picks its own default.
  The choices are the models `claude` offers, which the status check reads
  from `initialize` and sends with the provider's status (`models`); the
  schema marks the setting `x-oneiric-control: model` so the client takes
  them from there. Choosing Claude's own `default` unsets the setting.
- **`providers.claude.permissionMode`** (user): all six of Claude's modes
  by Claude's names (`default`, `acceptEdits`, `plan`, `auto`, `dontAsk`,
  `bypassPermissions`), each with a title and a description in the schema
  (a `oneOf`); bypass carries `x-oneiric-danger`, is titled "Bypass
  (dangerous)", and its description is shown in the warning tone when it
  is chosen.
- **Launch flags only for the mode chosen.** `--allow-dangerously-skip-permissions`
  (the Agent SDK's `allowDangerouslySkipPermissions`) is passed when, and
  only when, bypass is chosen; no other mode adds a flag.
- **No silent fallback.** The run sets the chosen mode with
  `set_permission_mode` before the first turn; a mode `claude` refuses
  fails the thread's start with `claude`'s reason, as any start failure
  does.
- **Read at each start.** The executor reads both settings as each
  `claude` starts. Threads do not record a mode of their own yet, so every
  start of a thread's `claude` (a new thread, or one resumed after it was
  idle) uses the setting; a later per-thread mode replaces that.
- Neither setting changes the status check, so changing them starts no
  check.
- A thread's own mode (2026-12-19, ADR 0013): a thread that approved a
  plan in a mode, or always allowed edits, keeps that mode, and every
  later start of its `claude` sets it instead of
  `providers.claude.permissionMode`.
- **A thread's own model** (2026-12-21): a thread may keep a model of its
  own, picked in its composer, over the setting. Either one, changed, now
  reaches a `claude` that is already running, before the thread's next
  message (`set_model`), so the composer always names the model that
  message runs on. If `claude` refuses, the turn fails.
