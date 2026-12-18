# Claude Code recordings

Golden transcripts of the real Claude Code CLI speaking stream-json and its
control protocol over stdin/stdout, as the future `oneiric-provider-claude`
adapter will. They are test data for that adapter and for
`oneiric-provider-replay`, which can feed the `out` lines and check the
`in` lines. One folder per CLI version, one file per scenario.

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
| `spawn` | `args` | A `claude` process started with these arguments (the binary's path left out). A file can hold several processes (`resume`, `fork`). |
| `in` | `line` | A line the recorder wrote to stdin. |
| `out` | `line` (or `text` if not JSON) | A line from stdout, verbatim apart from scrubbing; key order is the CLI's. |
| `stderr` | `text` | A line from stderr (ordered by arrival like stdout; see above for between the two). |
| `note` | `text` | What the recorder did that is not a line, such as waiting or closing stdin, or why a scenario did not complete. |
| `exit` | `code` | The process's exit code (`null` if the recorder had to kill it). |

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
`initialize` (no hooks) first; the scenarios are in
`crates/oneiric-automation/src/claude_record/scenarios.rs`.

`2.1.352/` was recorded on Windows 11 with Claude Code 2.1.352 on a
Claude Pro login, on 2026-12-18. The model's text and some choices differ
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
(`<account>`), the login's `credential_expires_at` (a fixed date) and the
account's usage in `rate_limit_event` (`utilization` 0, `resetsAt` and
`resets_at` a fixed time); and by shape, numbered per file in order of
first appearance so they still match where they recur, UUIDs (session ids,
message uuids, request ids: `00000000-0000-0000-0000-00000000000N`),
`toolu_`/`msg_`/`req_` ids, hex tokens of 12 or more characters, and email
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
public one, UUID, id, hex token, named user folder, `DESKTOP-`/`LAPTOP-`
host name, Windows SID, `sk-ant-` key, JWT, non-loopback IPv4 address or
recording temp folder survives; each streamed tool input matches the input
reported whole; every delta type is one scrubbed as a block or
`signature_delta`; and scrubbing a file again changes nothing. None of them
depends on who runs them: the recording machine's identity is checked by
the recorder, before it writes.

## Re-recording

```
just record-claude                 # every scenario
just record-claude plain-turn fork # only these
just record-claude --hide Kraków plan-mode                 # hide one more word
just record-claude --rescrub fixtures/claude-code/2.1.352  # scrub again after adding a rule
just record-claude --joined fixtures/claude-code/2.1.352   # each streamed block joined, for grepping
```

It writes `fixtures/claude-code/<version>/`, the version taken from
`claude --version`; pass `--claude <path>` for another binary (a native
one; `.cmd` and `.bat` are refused) or `--out <dir>` to write elsewhere.
Each run spends a little of the login's usage. Model output differs run to
run, so read the diff before committing.
