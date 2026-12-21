# Claude Code recordings

Golden transcripts of the real Claude Code CLI speaking stream-json and its
control protocol over stdin/stdout, as the future `oneiric-provider-claude`
adapter will. They are test data for that adapter and for
`oneiric-provider-replay`, which can feed the `out` lines and check the
`in` lines. One folder per CLI version, one file per scenario, and
`synthetic/` for hand-written stand-ins of scenarios not recorded yet (see
[Synthetic files](#synthetic-files)).

## Format

One JSON object per line, ordered by when the recorder received or sent it:
an `out` or `stderr` line is stamped when its reader thread received it and
an `in` line just before it was written, so output the CLI sent before the
recorder's next message comes before it even if the recorder read it later.
What that guarantees: the order within each pipe, and causal order (a reply
comes after the request it answers), for lines the reader threads had
received. Between stdout and stderr, read by two threads, the order is only
approximate, and a line the CLI had written but a reader had not yet
received when the recorder wrote can appear after the recorder's line.
Every record has `t_ms`, milliseconds since the scenario started.

| `dir` | Other field | Meaning |
|---|---|---|
| `spawn` | `args`, and `env` if any | A `claude` process started with these arguments (the binary's path left out) and, in `env`, the environment variables the scenario set on top of the ones every process gets (`usage-limit-resume`'s `CLAUDE_CODE_RESUME_INTERRUPTED_TURN`, `review-read-only`'s two). A file can hold several processes (`resume`, `fork`, `usage-limit-resume`, `review-read-only`). |
| `in` | `line` | A line the recorder wrote to stdin. |
| `out` | `line` (or `text` if not JSON) | A line from stdout, verbatim apart from scrubbing; key order is the CLI's. |
| `stderr` | `text` | A line from stderr (ordered by arrival like stdout; see above for between the two). |
| `note` | `text` | What the recorder did that is not a line, such as waiting or closing stdin, or why a scenario did not complete. |
| `exit` | `code` | The process's exit code (`null` if the recorder killed it, after a `note` saying why). |

## How they were recorded

`just record-claude` (the `record-claude` binary in `oneiric-automation`)
runs each scenario in a fresh temporary folder holding a two-file sample
project, never in the repository, with the user's own `claude` and login:

```
claude -p --input-format stream-json --output-format stream-json --verbose
  --include-partial-messages --permission-prompt-tool stdio
  --setting-sources project --strict-mcp-config --mcp-config {"mcpServers":{}}
  --model haiku [scenario flags]
```

with `CLAUDE_CODE_SDK_READS_SESSION_STATE=1` (as the Agent SDKs set it, for
`system/session_state_changed`), `DISABLE_AUTOUPDATER=1`, and every
inherited `CLAUDE*` variable removed except `CLAUDE_CONFIG_DIR` and
`CLAUDE_CODE_GIT_BASH_PATH`. `--setting-sources project` (the sample project
has no settings) and the empty strict MCP config keep the user's own
settings, hooks, plugins, skills and MCP servers out. Each process gets
`initialize` (no hooks; `host-tool`'s also names the server it serves)
first; the scenarios are in
`crates/oneiric-automation/src/claude_record/scenarios.rs`.

### Subagents, workflows and host tools

| Scenario | What it records |
|---|---|
| `subagent-approval` | A foreground subagent's Write, allowed. Its `can_use_tool` has `agent_id`, which is the `task_id` of the subagent's task events and the `agent_id` of its messages; the parent's Agent call is `tool_use_id` on `task_started`, not in the request. |
| `subagent-approval-background` | The same from a background subagent: it asks after the turn's `result`, with no turn running, and the session goes from `running` (never `idle`) to `requires_action`. |
| `stop-subagent` | `stop_task` on a background subagent while its turn runs a command of its own: `task_updated` (`killed`), `task_notification` (`stopped`), then the success reply; the turn goes on to its own end. |
| `stop-subagent-idle` | The same after the turn ended: `claude` then takes a turn by itself (`result.origin.kind` `task-notification`). |
| `stop-subagent-foreground` | `stop_task` on the subagent the turn waits for: the Agent call ends as an error, `[Request interrupted by user for tool use]`, and the turn goes on. |
| `stop-subagent-asking` | `stop_task` on a background subagent whose `can_use_tool` was not answered: `control_cancel_request` withdraws it first. |
| `stop-background-command` | `stop_task` on a background command after its turn ended: it is `stopped` like a subagent, but no turn follows. |
| `workflow` | `--settings {"enableWorkflows":true}` (a Pro plan has workflows off): a dynamic workflow of two agents. The Workflow call asks first. The run is one background task, `task_type` `local_workflow` with `workflow_name`; its agents have no task events or messages of their own, only entries in `task_progress`'s `workflow_progress` (not in `sdk.d.ts`). One of them asks to Write: that `agent_id` is its entry's `agentId`, not a `task_id`. |
| `host-tool` | One MCP tool the recorder serves itself: `sdkMcpServers` in `initialize`, then the handshake, `tools/list` and `tools/call` as `mcp_message` requests from `claude`, the first of them before it answers `initialize`. In the `default` mode the call raises a `can_use_tool` (with `mcp_server` `{name, source: "sdk"}`) before `tools/call`. |

### A review that cannot edit

`review-read-only` records `dontAsk`, a permission mode oneiric offers and
no other recording shows, on a review of a small change named by git object
ids (a sample project that is a git repository, with a `CLAUDE.md` and a
`.claude/settings.local.json`). oneiric's own reviews do not run this way,
so it is recorded only when named. Four processes, all with `--tools
Bash,Read,Glob,Grep` and `--setting-sources project,local`:

1. No turn: `list_permission_rules` has the local settings' deny rule, and
   `get_context_usage` lists `CLAUDE.md` and the `AGENTS.md` it imports.
   The local allow rules are ignored, as stderr says, since nobody trusted
   the folder.
2. The same with `--restricted`: neither the rule nor the `CLAUDE.md`.
3. With `--restricted --add-dir .` and
   `CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1`: the `CLAUDE.md` is
   back, the rule is not. `git diff <a> <b>` and `git show <tree>:<path>`
   run without asking; then `touch` and `git diff --output=<file>` are
   refused without asking (`system/permission_denied`, an error
   `tool_result`, and the `result`'s `permission_denials`).
4. The session resumed with the same flags.

### Plan usage and usage limits

| Scenario | What it records |
|---|---|
| `get-usage` | `initialize`, then the `get_usage` control request with `skip_behaviors: true` (what a usage meter asks), its response, and the exit. No prompt, so no model tokens. |
| `usage-limit-wait` | `--settings {"autoContinueAtUsageLimit":true}`: the CLI waits inside the turn for the limit to reset and then continues, reporting `system/api_retry` frames with `usage_limit {rate_limit_type, resets_at}` meanwhile. One prompt, watched up to 5 minutes; if the turn ends sooner it is finished as usual, else the recorder kills the process tree. |
| `usage-limit-resume` | A host restarting while a turn waits. Process one (setting on) runs until its first `api_retry` with `usage_limit` (up to 2 minutes), 5 s more, and is killed. Process two is `--resume <session id>` with `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1`, which re-runs the interrupted turn by itself (no new prompt); recorded until its `result` or 2 minutes. |
| `usage-limit-turn-off` | A host turning auto-resume off while a turn waits (what oneiric does, ADR 0012). With the setting on, the turn runs until its first `api_retry` with `usage_limit` (up to 2 minutes); then `apply_flag_settings` with `{"autoContinueAtUsageLimit":false}` and an `interrupt`, and the turn is recorded until its `result` or 2 minutes. |
| `usage-limit-stop` | `--settings {"autoContinueAtUsageLimit":false}`: the limit stops the turn, an `assistant` message with `error: "rate_limit"` and `is_api_error_message`, then an error `result` (`api_error_status` 429). Watched up to 5 minutes, since ordinary 429 retries come first. |

The `usage-limit-*` scenarios are useful only while the login really is at
its plan's usage limit (a limited request spends nothing), so a run of
every scenario leaves them out: name them to record them. Each fails,
saying so, if the limit did not show (no wait, or a turn that succeeded);
its file is still written, ending with a note.

`2.1.352/` was recorded on Windows 11 with Claude Code 2.1.352 on a
Claude Pro login, on 2026-12-18 and, from `subagent-approval` to
`review-read-only` above, on 2026-12-22. The model's text and some choices differ
from run to run (the Agent tool ran its subagent in the background in two of
three unprompted runs, hence `subagent` asks for the foreground and
`subagent-background` for the background).

Side effects outside the temporary folder: each run leaves its session
transcripts in the user's `~/.claude/projects/`, and in plan mode the model
writes its plan file to `~/.claude/plans/`.

## Scrubbing

The recorder scrubs each file before writing it, deterministically: the
sample project's path and the home folder, also as Git Bash writes them
(`<project>`, `<project-slug>`, `<home>`, `<home-slug>`), the OS username
and account name (`<user>`), the host and device names (`<host>`), the
user's names (`<real-name>`: the OS account's full name, which Windows
often leaves empty, and `git config user.name`, whole and each word of
three or more characters, plus each such word of `git config user.email`'s
local part; each also in lower and upper case and folded to ASCII, so
`Łęcka` is found as `Lecka`), anything given with `--hide <word>`
(`<hidden>`, repeatable), the account's email and organization
(`<account>`), the login's `credential_expires_at` (a fixed date), the
account's usage in `rate_limit_event`, in `api_retry`'s `usage_limit` and
in a `get_usage` response (`utilization`, `utilization_precise` and
`surpassedThreshold` 0;
`resetsAt`, `resets_at` and `overageResetsAt` a fixed time, 946684800 as
a number or `2000-01-01T00:00:00.000Z` as an ISO time; the extra usage's
`monthly_limit` and `used_credits` 0; a `get_usage` response's
`behaviors`, a scan of local transcripts naming the user's skills,
plugins and MCP servers, `null`); IANA time zone names such as
`Europe/Warsaw`, which a usage-limit message can give the reset time in
(`<timezone>`); what is left of the sample project's folder name where the
CLI cut a text short inside it (`sample-project`); and by shape, numbered per file in order of
first appearance so they still match where they recur, UUIDs (session ids,
message uuids, request ids: `00000000-0000-0000-0000-00000000000N`),
`toolu_`/`msg_`/`req_` ids, workflow run ids
(`wf_00000001-000`), hex tokens of 12 or more characters, and email
addresses other than public ones such as `noreply@anthropic.com`
(`user@example.com`).

Literals match ignoring ASCII case, at word boundaries, and never inside a
placeholder. Digits may follow one (`<user>2` for a folder named after the
user plus a number), but nothing else: a name glued to letters or `_`
(`max_tokens`, `ada_backup`) is left alone, since a common word as a
username would otherwise corrupt the CLI's own text. `--hide` covers forms
the rules miss.

A streamed content block (`input_json_delta`, `text_delta` and
`thinking_delta` deltas of one block) is scrubbed as one joined text, since
a path is often split across deltas (`"C:\\Us"`, `"ers\\..."`), then cut back
into the same number of deltas; a cut that would fall inside a placeholder
moves to its end, so a delta can be empty. Every field of a tool use's
joined `partial_json` matches the scrubbed `tool_use.input` (which can have
more: the CLI adds defaults such as Edit's `replace_all`, and ExitPlanMode
streams `{}`).

Before writing, the recorder checks the scrubbed file (and `--rescrub`
checks each file) on each line and each streamed block's joined text: no
literal it hid may be left, and none of the generic leaks below. If one is,
the file is not written and the error names the line and the placeholder.

`crates/oneiric-automation/tests/claude_fixtures.rs` checks every committed
file again, on each line and on each streamed block's joined text, with
generic rules that do not depend on who recorded it: no email address but a
public one, UUID, id, workflow run id, hex token, named user folder, `DESKTOP-`/`LAPTOP-`
host name, Windows SID, `sk-ant-` key, JWT, non-loopback IPv4 address,
IANA time zone name or recording temp folder survives; each streamed tool input matches the input
reported whole; every delta type is one scrubbed as a block or
`signature_delta`; and scrubbing a file again changes nothing. None of them
depends on who runs them: the recording machine's identity is checked by
the recorder, before it writes.

## Re-recording

```
just record-claude                 # every scenario but those only recorded when named
just record-claude plain-turn fork # only these
just record-claude get-usage       # plan usage, no model tokens
just record-claude usage-limit-wait usage-limit-resume usage-limit-stop usage-limit-turn-off  # only while limited
just record-claude review-read-only  # only when named: oneiric does not use it
just record-claude --hide Kraków plan-mode                 # hide one more word
just record-claude --rescrub fixtures/claude-code/2.1.352  # scrub again after adding a rule
just record-claude --joined fixtures/claude-code/2.1.352   # each streamed block joined, for grepping
```

It writes `fixtures/claude-code/<version>/`, the version taken from
`claude --version`; pass `--claude <path>` for another binary (a native
one; `.cmd` and `.bat` are refused) or `--out <dir>` to write elsewhere.
Each run spends a little of the login's usage. Model output differs run to
run, so read the diff before committing.

## Synthetic files

`synthetic/` holds hand-written stand-ins for scenarios no CLI version has
been recorded for yet, so the adapter and the replay provider have
something to test against: written by hand from the types in
`@anthropic-ai/claude-agent-sdk` 0.3.352's `sdk.d.ts` (which matches CLI
2.1.352), with the shapes of the frames every recording has (`initialize`,
`system/init`, streamed replies, `rate_limit_event`, `result`) copied from
`2.1.352/plain-turn.jsonl`. Each starts with the note
`synthetic: written by hand from @anthropic-ai/claude-agent-sdk 0.3.352
sdk.d.ts, not recorded; replace with a recording`, then the same records
as a recording, scrubbed the same way (the same placeholders and fixed
values), and `claude_fixtures.rs` checks them like the recordings.

| File | Stands in for |
|---|---|
| `get-usage.jsonl` | `get-usage` |
| `usage-limit-wait.jsonl` | `usage-limit-wait`, ending the way it would if the limit reset within the cap: a rejected `rate_limit_event`, an `api_retry` with `usage_limit`, a retry refused again, then an allowed `rate_limit_event`, the reply and a success `result` |
| `usage-limit-resume.jsonl` | `usage-limit-resume`, the limit reset by the time the second process re-runs the turn (`resume_reason: "interrupted_turn"` on its reply and `result`) |
| `usage-limit-stop.jsonl` | `usage-limit-stop` |
| `usage-limit-turn-off.jsonl` | `usage-limit-turn-off`: `usage-limit-wait.jsonl` up to its first `api_retry`, then the two requests answered with success, an `error_during_execution` `result` as `2.1.352/interrupt.jsonl` ends, and idle |
| `approval-exit.jsonl` | `approval-exit` (`claude` dying while a tool approval waits for its answer; the recorder kills the process tree at the `can_use_tool` request): `2.1.352/tool-allowed.jsonl` up to that request, then the kill's note and an `exit` with code `null` |
| `background-command.jsonl` | `background-command`: a Bash command run in the background, which ends after the turn's `result` and which `claude` then goes on with by itself: `2.1.352/subagent-background.jsonl` with the Agent call, its subagent's messages and its notification replaced by a Bash call with `run_in_background`, a `local_bash` task (`is_backgrounded: true`) and its `task_notification` (shaped as `2.1.352/interrupt.jsonl`'s, `completed`), and the replies reworded; its partial messages are left out |
| `steer.jsonl` | `steer`: a turn interrupted mid-tool, then the next message to the same process: `2.1.352/interrupt.jsonl`'s process up to its `idle`, then `2.1.352/two-turns.jsonl`'s second turn (its ids renumbered after the first part's), as steering a turn (interrupt, then send) would record it |
| `set-model-when-idle.jsonl` | `set-model-when-idle`: `2.1.352/set-model.jsonl` with the first turn's `idle` before `set_model`, as a host that waits for it (oneiric's daemon) sees them; nothing else changed |
| `set-model-refused.jsonl` | `set-model-refused`: the same up to `set_model`, naming a model there is not and answered with an error, then the exit |

What they cannot know and guess (`background-command.jsonl`: whether
`claude` stays in its turn while a background command runs, as it does for a
background subagent, or goes idle, and the wording of the Bash result and of
the notification's `output_file` and `summary`; and `steer.jsonl`: whether `claude` takes
the next message as promptly after an interrupt, and what it sends between
the two turns): the usage-limit message's wording after
the `You've hit your` prefix, `api_retry`'s `attempt`, `max_retries` and
`retry_delay_ms` during a usage-limit wait, whether a retry repeats the
`rate_limit_event`, which frames the resumed process sends before its
reply, whether `apply_flag_settings` is taken mid-wait and what an
interrupted wait's `result` says, and the exit codes. `set-model-refused.jsonl` guesses that `claude` refuses it, and in what words. A recording settles each. `approval-exit` guesses
nothing the recorder does not do itself, but has not been run.

A scenario's recording replaces its synthetic file: once
`<version>/<scenario>.jsonl` is committed, delete `synthetic/<scenario>.jsonl`
(`claude_fixtures.rs` fails until then).
