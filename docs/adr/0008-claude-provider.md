# 0008: Claude runs as the user's own `claude`, driven over stream-json from Rust

Status: accepted (2026-12-18)

## Context

oneiric's first provider is Claude. Everything that drives it ends at one
program, the `claude` binary, speaking newline-delimited JSON over stdin and
stdout ("stream-json"). The flags and the output messages are documented
([headless](https://code.claude.com/docs/en/headless),
[cli-reference](https://code.claude.com/docs/en/cli-reference)), and
Anthropic's pointer for languages other than Python and TypeScript is to "run
the CLI as a subprocess"
([agent-sdk/overview](https://code.claude.com/docs/en/agent-sdk/overview)).
The two-way control protocol on the same pipe (`control_request` /
`control_response`: `initialize`, `can_use_tool`, `interrupt`,
`set_permission_mode`, `set_model`, `mcp_message`, hook callbacks) is
documented only for `initialize` and `interrupt`; the rest is defined by the
SDKs' source
([query.py](https://github.com/anthropics/claude-agent-sdk-python/blob/1988d83c66b805b6cb46e9745731fe487549d2a5/src/claude_agent_sdk/_internal/query.py#L852),
and `sdk.d.ts` in `@anthropic-ai/claude-agent-sdk` 0.3.352). No schema is
published, and a request to make it a stable interface
([anthropics/claude-code#111046](https://github.com/anthropics/claude-code/issues/111046))
has no answer. How other apps drive it:

- **Zed** runs ACP through `claude-agent-acp`, a TypeScript adapter over the
  Agent SDK
  ([agent_registry_store.rs](https://github.com/zed-industries/zed/blob/6e9772bc26d42ba4b3192eaca1fbbb5bb20c7395/crates/project/src/agent_registry_store.rs#L445)).
  The ACP registry lists no Windows binary for it, so on Windows Zed runs it
  with `npx` and needs Node. Claude-specific data (rate limits, compaction,
  steering, tasks) travels only in the adapter's `_meta` extensions
  ([acp-agent.ts](https://github.com/agentclientprotocol/claude-agent-acp/blob/37be4f3713172c663ab048485f34e683e117bdc7/src/v1/acp-agent.ts#L1955)).
- **T3 Code** uses the Agent SDK from Node: one long-lived `claude` per
  session fed from a prompt queue, `canUseTool` "in every mode on purpose"
  ([ClaudeAdapter.ts](https://github.com/pingdotgg/t3code/blob/6da2eccc26c15a661ef1247c0630867f341a4308/apps/server/src/orchestration-v2/Adapters/ClaudeAdapter.ts#L1606)),
  and the user's own install and sign-in
  ([providers-claude.md](https://github.com/pingdotgg/t3code/blob/6da2eccc26c15a661ef1247c0630867f341a4308/docs/user/providers-claude.md)).
- **Vibe Kanban** (Rust) speaks stream-json and the control protocol itself
  in about 450 lines, but runs one process per turn, resuming with
  `--resume`, and starts in `bypassPermissions` with hooks that answer `ask`
  to reach `can_use_tool`
  ([claude.rs](https://github.com/BloopAI/vibe-kanban/blob/09576b3e6589abe3ee11d090fc1abd506bc39272/crates/executors/src/executors/claude.rs#L165)).
  Sculptor (Python) and Jean (Go) also speak the wire directly; opcode
  (Tauri) skips approvals with `--dangerously-skip-permissions`.
- **cmux** and **Emdash** run the interactive TUI in a terminal and
  learn its state from hooks or by tailing Claude's transcript files;
  approvals stay in the terminal
  ([agent-chat/README.md](https://github.com/manaflow-ai/cmux/blob/d83937d73ff0e9c7e57507fcc00d483e42b3b343/agent-chat/README.md)).

Where threads run differs too: Claude desktop, T3 Code and Zed default to
the project folder; Vibe Kanban, Superset, Jean and Emdash always use a git
worktree. Zed falls back to the home folder when a thread has no project
(`Project::default_path_list`,
[project.rs](https://github.com/zed-industries/zed/blob/6e9772bc26d42ba4b3192eaca1fbbb5bb20c7395/crates/project/src/project.rs#L2570)).

## Decision

- **A Rust adapter speaks to `claude` directly.** A new crate,
  `oneiric-provider-claude`, has `oneiricd` spawn the user's own native
  `claude` with `--input-format stream-json --output-format stream-json`
  and speak the control protocol from Rust. ACP stays planned
  (`oneiric-provider-acp`) for other agents.
- **One long-lived `claude` per active thread.** It is kept across turns
  (the prompt cache stays warm, and messages can be queued mid-turn),
  stopped when the thread has been idle for a while or the daemon shuts
  down, and reopened with `--resume <session id>`, Claude's provider
  session. Idle means Claude reports `session_state_changed: idle` and no
  background task is running: a `result` alone is not enough, because a
  background subagent that finishes later starts a turn of its own. Claude
  sends `session_state_changed` only when
  `CLAUDE_CODE_SDK_READS_SESSION_STATE=1` is set, so the adapter sets it,
  as the Agent SDKs do. A long-lived effect, run by the provider's
  executor, owns the process (ADR 0009). Each message from it becomes a
  command the engine decides and commits; an approval is committed as a
  pending request and answered by a later effect that writes the
  `control_response`.
- **The working folder is the thread's project root.** A thread in no
  project runs in the user's home folder, as Zed does. A worktree per
  thread will be a later opt-in field on the thread.
- **New threads start supervised.** That is Claude's `default` mode:
  edits, and any command Claude does not treat as read-only, need
  approval; reads and read-only commands do not. The user's own Claude
  settings can choose another starting mode (`defaultMode`), so the
  adapter sets the thread's mode at spawn (`set_permission_mode`, answered
  before the first turn) and reads `current_permission_mode` back.
  Permission modes map onto Claude's `default`, `acceptEdits`, `plan`,
  `auto`, `dontAsk` and `bypassPermissions`. Neither the `initialize`
  response nor `system/init` lists which modes are available, only the
  current one, and `auto` and `bypassPermissions` can be turned off; the
  only hint seen so far is `auto_mode_offered` on ExitPlanMode's approval
  request. How the adapter learns what to declare is left to the
  adapter's slice.
- **Sign-in stays Anthropic's.** oneiric never offers its own Claude
  sign-in, never reads or stores `~/.claude` credentials, `~/.claude.json`
  or keychain entries, and never modifies or redistributes the binary. The
  user signs in through the unmodified `claude auth login`. A missing or
  signed-out `claude` reaches clients as data. This follows
  [legal-and-compliance](https://code.claude.com/docs/en/legal-and-compliance#authentication-and-credential-use),
  which forbids third parties to "offer Claude.ai login into their own
  applications" or to "collect, store, or intermediate Claude.ai
  credentials or session tokens", and then says: "Nor does it prevent an
  end user from signing in to the unmodified Claude Code binary with their
  own Claude subscription, including where a platform hosts Claude Code as
  described under *Can customers offer Claude Code in their products?*
  above." "Claude Code" stays out of product and feature names, which the
  same page forbids ("you can't use the Claude Code or Anthropic names or
  logos as part of your own product, feature, or company name").
- **Drift is expected and contained.** The adapter accepts a tested version
  range, from the oldest to the newest version it has golden transcripts
  for: it refuses `claude` below it and warns above it. The first
  recordings are of 2.1.352, so that is the whole range for now; the
  native install updates itself, so users are rarely behind. It detects
  features from capability lists, not from version numbers: the
  `initialize` response's at spawn, plus each turn's `system/init` list,
  which differs (it alone has the interrupt receipt, idle and question
  entries) and arrives only after the first user message. It decodes
  tolerantly: an unknown message type or field is kept and never fails a
  turn. Golden transcripts recorded per CLI version in
  `fixtures/claude-code/<version>/` are replayed by
  `oneiric-provider-replay`, and re-recorded when the range moves.
- **Each `claude` is its own process tree.** On Windows it runs in its own
  Job Object (kill on close), on macOS in its own process group, both
  through `oneiric-process`. Shutdown is interrupt, close stdin, a grace
  period, then kill the tree (ADR 0009's grace period: 5 s to end the
  turn, 5 s to exit). A `.cmd` or `.bat` launcher is refused, since arguments
  cannot be escaped reliably for `cmd.exe` (`%VAR%` expands even inside
  quotes; CVE-2024-27980 "BatBadBut", and CVE-2024-24576 for Rust's std);
  the Python SDK refuses them too
  ([subprocess_cli.py](https://github.com/anthropics/claude-agent-sdk-python/blob/1988d83c66b805b6cb46e9745731fe487549d2a5/src/claude_agent_sdk/_internal/transport/subprocess_cli.py#L623)).
- **Capabilities are Claude's own.** The adapter declares: interrupt (with
  a receipt), approvals per tool call (with "always allow" suggestions),
  questions (`AskUserQuestion`), plan mode, the permission modes above,
  model switch mid-session, queueing and steering mid-turn, resume by id,
  fork (`--fork-session`), rewind (`--resume-session-at`, and
  `rewind_files` with file checkpointing enabled), images in prompts,
  host-served MCP tools (`mcp_message`), hook callbacks,
  subagents with nested transcripts, todo lists (where the model has them),
  compaction events, rate-limit and usage reports, a context-usage query
  and the thinking stream. Nothing else is emulated.

## Considered options

- **ACP through `claude-agent-acp`.** It would reuse the planned ACP
  adapter, but needs Node on Windows (or a second binary the registry does
  not list), adds a second process per thread, and carries what is
  specific to Claude only through `_meta`, which oneiric would have to
  special-case anyway.
- **A Node or Bun sidecar running the Agent SDK** (T3 Code, Nimbalyst).
  Typed and official, but it ships a second runtime, and the SDK docs warn
  that "Patch releases can include breaking changes"
  ([agent-sdk/hosting](https://code.claude.com/docs/en/agent-sdk/hosting)).
  The legal carve-out names the unmodified binary, not the SDK.
- **The TUI in a terminal.** Full parity at no protocol cost, but the
  daemon gets pixels, not data: approvals stay in the terminal, so the iOS
  app could not answer them, and history means parsing transcript files
  Claude calls internal. Opening a session in a terminal
  (`claude --resume <id>`) may come later as an extra.
- **One process per turn** (Vibe Kanban, opcode). Simpler to supervise, but
  it loses the prompt cache between turns and cannot take a message
  mid-turn.
- **A scratch folder, or asking for one, for a thread in no project** (ADR
  0005 left both open). The home folder is what Zed does and what a user
  running `claude` in a fresh terminal gets.
- **A worktree for every thread by default.** Isolation the user did not
  ask for, and disk and setup cost on every thread; it stays a later
  opt-in.
- **The `claude-codes` crate** for the wire types. A useful reference and
  source of captured lines, but one maintainer republishing daily; the
  adapter owns its types so it decodes tolerantly and maps straight to
  oneiric's provider events.

## Consequences

- Written confirmation from Anthropic that a local app driving the user's
  own `claude` and sign-in is permitted is wanted before a public release.
- The control protocol can change in any release. Moving the tested range
  means recording new transcripts and fixing what they show; the native
  install updates itself in the background, so the version is checked at
  every spawn, not once.
- Claude prunes its transcripts after 30 days by default
  ([sessions](https://code.claude.com/docs/en/sessions#where-transcripts-are-stored)),
  so resuming an old thread can fail; the thread's own history stays in
  oneiric's log, and what to do then is decided when resuming provider
  sessions is built.
- A pending request cannot outlive its process: if `claude` withdraws it
  (`control_cancel_request`) or exits, it ends unanswered.
- Without `--bare`, `claude` runs a project's hooks and `.mcp.json` servers
  "even in a folder you've never trusted"
  ([headless](https://code.claude.com/docs/en/headless#start-faster-with-bare-mode)).
  Until folder trust exists (ADR 0006), adding a project, or starting a
  thread in no project in the home folder, lets them run. That stays open
  until ADR 0006's folder trust is decided.
- Nothing needs Node: the native installer ships `claude.exe`, and the
  daemon spawns nothing else for Claude.
- Where the pieces landed with turns (2026-12-19): the provider's executor
  is in `oneiric-server` (`ClaudeExecutor`), since only it may depend on
  the engine, and maps the adapter's `RunEvent`s to commands; the adapter
  stays free of the engine and the core. One effect, `RunTurn`, both
  starts a thread's process and hands later messages to it. The replay of the recordings is behind
  `oneiric-provider-claude`'s `test-support` until a second provider
  needs `oneiric-provider-replay`.
- Approvals (2026-12-19) replaced the stopgap that denied every
  `can_use_tool`: the request is committed as a pending approval
  (`ApprovalRequested`, the thread `needs_approval`), the process holds
  it, and `resolve_approval` commits the answer with an
  `Effect::AnswerApproval` that the executor routes to that process,
  which only then writes the `control_response` (`allow` with the input
  as `updatedInput`, or `deny` with a message), as the decision above
  has it. The turn's end cancels what is still pending. "Always allow"
  waits for permission modes: 2.1.352's only session-scoped suggestion
  is `setMode acceptEdits`. Questions and plans to accept
  (`requires_user_interaction`) were still declined at once.
- Questions and plans (2026-12-19) are approvals of their own kinds:
  `AskUserQuestion`'s answers go back as `updatedInput.answers` (the
  Agent SDK's `AskUserQuestionInput`, keyed by each question's text, as
  the ask-user-question recording's host wrote them), and an approved
  `ExitPlanMode` is allowed and then `set_permission_mode` leaves plan
  mode (`default` or `acceptEdits`, the user's choice), as the plan-mode
  recording's host did, rather than through `updatedPermissions`, which
  no recording shows. Sent back with words, the plan is denied with them
  and Claude plans on; without, it is denied with `interrupt`, as Zed's
  adapter does for "No, keep planning". Zed also offers auto mode or
  bypass there when they are available (`auto_mode_offered`); oneiric
  offers the two the user chose.
- Turn control (2026-12-19): a stop is the `interrupt` control request,
  routed to the thread's process by `Effect::StopTurn` and sent once
  `claude` has begun the turn. Messages sent mid-turn are queued by the
  daemon, in the log, and sent when the turn ends (after Zed's queue, not
  `claude`'s own: its `interrupt` answer lists `still_queued` messages,
  which oneiric never has, since it hands `claude` a message only between
  turns); steering is interrupt, then send.
- Setting it up from the app (2026-12-19, ADR 0010): `providers.claude.path`
  chooses the `claude` to run instead of looking on `PATH` and in
  `~/.local/bin`, and the daemon reports where `claude` is, its version
  against the tested range and the plan or platform its `initialize`
  names, as data, without reading any account files.
- Always allow (2026-12-19, ADR 0013): a request whose
  `permission_suggestions` oneiric can word as one grant offers it, and
  the answer sends Claude its suggestions unchanged as
  `updatedPermissions`; accepting edits becomes the thread's own mode.
- Stopping one task (2026-12-22): a subagent, in the background or the
  foreground, or a background command is stopped alone with the
  `stop_task` control request (`Run::stop_task`), routed to the thread's
  process by `Effect::StopTask` as a stop is. The recordings
  (`stop-subagent`, `-idle`, `-foreground`, `-asking`,
  `stop-background-command`) show the same for each: `task_updated`
  (`killed`), `task_notification` (`stopped`), then the success answer.
  The task ends when Claude says so, not when it is asked: a refusal is
  logged and the task stays as it is, and with no process there is no task
  to stop. An approval the subagent waited for is withdrawn by Claude first
  (`control_cancel_request`). The turn goes on. After a background
  subagent stopped once the turn's `result` was in, Claude goes on by
  itself, without reporting idle in between, so that is still the same
  turn here; after a background command it does not go on. No recording
  stops a workflow.
- `perTaskStopAffordance` is not sent. It is how a host tells Claude that
  it offers a stop per task (`sdk.d.ts` 0.3.352; no recording has it), and
  Claude then leaves background subagents running when the turn is
  interrupted. Stop on a thread stops everything it runs, as the user
  decided, and `stop_task` works without it.
- A background subagent can ask for an approval after the turn's `result`
  (`subagent-approval-background`). Claude goes from `running` to
  `requires_action` without reporting idle, so the turn still runs, as it
  does for any background subagent, and the request waits in it like any
  other. That is one more reason a turn ends at idle and not at its
  `result`.
