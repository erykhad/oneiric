# 0016: A commit message is drafted by a small model through the user's own claude, as a query

Status: accepted (2026-12-19)

## Context

The git button (ADR 0014's next steps) commits a thread's work, and the
user wants a message written for them that they can edit. Decided with
the user before this slice: the message (and later a pull request's
text) comes from a separate, cheap model call, not from the thread's own
agent, whose conversation it would interrupt and whose context it would
fill; and it goes through the user's own `claude` with its existing
login, so oneiric stores no API key and sends the user's code nowhere
else.

What `claude` 2.1.352 offers for a one-shot call (`claude --help`, tried
by hand): print mode with `--output-format json` prints one `result`
object (`result` is the reply; `is_error`, with `api_error` naming the
cause: `no_credential` and the text "Not logged in · Please run /login"
when it has no login); `--model haiku`, the alias for the latest Haiku
(it ran as `claude-haiku-5-5` on 2026-12-20); `--tools ""` for no
tools at all; `--no-session-persistence`; `--strict-mcp-config` with no
`--mcp-config` for no MCP servers; `--disable-slash-commands`;
`--system-prompt` to replace Claude Code's own. `--bare` would skip more,
but reads only `ANTHROPIC_API_KEY` or an `apiKeyHelper`, never the OAuth
login most users have, so it is not used.

Every request so far either changes state (a command: decided, committed
as events, maybe with effects run after the commit, ADR 0003 and 0009) or
reads it without changing anything (`read_transcript`, the watches,
`write_setting`, which changes a file but no event). A draft changes
nothing: it reads git and asks a model.

## Decision

- **A query, answered by the connection.** `draft_commit_message
  { request_id, thread_id }` is a `ClientMessage` of its own, not a
  `WireCommand`: no decision, no event, no outbox row. The connection
  asks the engine for the thread's working folder
  (`EngineHandle::working_folder`, from the projection through
  `State::working_folder`: the worktree once ready, else the project's
  root, the same rule turns run by), and runs the draft in a task of its
  own, so its other messages keep flowing for the tens of seconds it may
  take. The reply goes to that connection only:
  `commit_message_draft { request_id, subject, body }`, `rejected` (no
  such thread, a thread in no project, nothing to commit) or `failed`
  (git or `claude` could not: the error's own words, such as "claude is
  not signed in …; run claude in a terminal and sign in with /login").
  A closed connection drops its drafts, and their `claude` is killed with
  its process tree.
- **What is described.** `oneiric-git` reads the working folder:
  `git diff HEAD` (staged and unstaged changes to tracked files; with no
  commit yet, what is staged and what changed since), its `--stat`, and
  `git ls-files --others --exclude-standard` (untracked names, not their
  contents). The diff is cut after the last whole line within 100 KB
  (about 25,000 tokens, a fraction of a cent on Haiku) with a note in the
  prompt; the stat is always whole, so every file is named.
- **How it is asked.** One run of the user's `claude`, found and
  version-checked as for a turn (ADR 0008), in the working folder (so the
  project's `CLAUDE.md`, and any commit conventions in it, apply), with
  the flags above and the changes on stdin (no command-line length
  limit). The system prompt asks for git's conventional shape: an
  imperative subject of at most 72 characters, a blank line, a short
  body saying why; plain text, no trailers, no mention of AI. The reply
  is split into subject and body after taking off a code fence or a
  `Co-Authored-By:`/`Signed-off-by:`/"Generated with Claude" line the
  model may write anyway. Killed after 90 s.
- **Behind a trait.** `oneiric-provider-claude`'s `CommitDrafter`: the
  user's own `claude` (`UsersClaudeDrafter`) in `oneiricd`, the fake
  (`testing::FakeClaude`, printing what a draft's `claude` prints) in
  tests. No test calls a real model.

## Alternatives rejected

- **A command with an effect** (`DraftCommitMessage` decided, an
  `Effect::DraftCommitMessage` in the outbox, the result as an event):
  the log would keep drafts nobody committed, the outbox would re-run or
  report interrupted a call nobody waits for after a restart, and every
  client would get a reply meant for one. Nothing about a draft needs to
  survive the connection that asked.
- **Asking the thread's own agent**: it may be mid-turn, the message
  would land in its transcript and context, and it runs a large model.
- **The Messages API directly**: needs an API key oneiric would have to
  store, and bypasses the login and settings (Bedrock, Vertex, a proxy)
  the user's `claude` already has.
- **`--bare`**: see the context; it would refuse the OAuth login.

## Consequences

- The protocol gains `draft_commit_message` and `commit_message_draft`,
  additive within version 1; `oneiric_client::Client::draft_commit_message`
  and `Reply::CommitMessageDraft` carry them. The commit button (a later
  slice) calls it; the desktop app sends none yet.
- `serve`/`serve_until` take the services the daemon asks of `claude`
  besides turns as one `ClaudeServices` (usage, setup, drafter).
- The model is the CLI's `haiku` alias (`DRAFT_MODEL`), so a new Haiku
  is used without a release of ours; a setting for it, and drafting a
  pull request's text the same way, can come later.
- The model is shown the repository's ten latest commit subjects
  (`git log --format=%s`) before the changes and told to follow their
  conventions, so a repository that uses prefixes such as `feat:` gets
  them; a project's `CLAUDE.md` applies too, as `claude` runs in the
  working folder.
- A huge diff is read whole from git before it is cut; a cap on what is
  read can come if that shows up.
