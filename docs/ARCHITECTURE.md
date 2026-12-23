# Architecture

oneiric is a daemon with thin clients. `oneiricd` owns agents, git, terminals
and durable state and keeps running when windows close. Every client (the GPUI
desktop app, later an iOS app, and the test suite) speaks one versioned
WebSocket protocol to it. This is the shape T3 Code uses; see
`docs/adr/0001-daemon-and-clients.md`.

```
 desktop (GPUI)  ──┐
 iOS (later)     ──┼── WebSocket, JSON frames ──► oneiricd
 tests / CLI     ──┘                               │
                                   oneiric-server  (connections, handshake, frames)
                                         │
                                   oneiric-engine  (one thread: decide → commit → publish
                                                    → start effects; each client's
                                                    resume stream)
                                    │          │
                             oneiric-core   oneiric-store
                             (pure rules)   (SQLite, WAL)
```

## Crates

| Crate | Owns | Must not |
|---|---|---|
| `oneiric-core` | Domain types, `decide` (events and the effects to run after them), `State::apply` | Do IO, spawn, read the clock |
| `oneiric-protocol` | Wire messages, `PROTOCOL_VERSION`, JSON Schema | Contain behaviour or depend on the domain (`oneiric-core`) |
| `oneiric-store` | The SQLite event log and its outbox, their on-disk formats (pinned by tests) and every SQL statement, including snapshot and restore under the database lock | Know about the network or updates |
| `oneiric-engine` | The orchestrator thread; command ordering; publishing; the effect worker and the `Executor` interface real executors implement; each client's resume stream (where it starts, what it missed, live changes); threads' transcripts, a page of turns at a time and each change as it is committed; threads' tasks and subagents' conversations | Open sockets, depend on UI |
| `oneiric-server` | WebSocket protocol and handshake, the one mapping between domain and wire types; the Claude provider's executor (`ClaudeExecutor`: runs `Effect::RunTurn` and `Effect::ResumeTurn` on a thread's `claude`, the one mapping between adapter events and commands); the daemon's executor (`DaemonExecutor`: making threads' worktrees from their start point and removing them through `oneiric-git`, reading an issue for a first message through `oneiric-github`, git actions, the rest on `ClaudeExecutor`); drafting a thread's commit message (a query: its working folder from the engine, its changes through `oneiric-git`, the message from the adapter's `CommitDrafter`; ADR 0016); reading the followed thread's git status for each connection (`git_status`); fetching the repositories clients watch in the background, if the settings say so (`auto_fetch`, ADR 0031); every thread's terminals and scripts (`Terminals`, ADR 0027), kept in the state directory's `terminals`; the daemon-wide GitHub monitor (`github`: every shown thread's pull request in one query through `oneiric-github`, while clients watch, with `gh`'s setup and the user's `git` found and its version through `oneiric-git`; ADR 0020); the Pull requests panel's follower for each connection (`pull_requests`: the pull requests of the branches one thread works on, and one pull request in full, on demand) and what a client does to a pull request (ADR 0023); the follower of a project's open pull requests and issues, a page at a time (`open_items`, ADR 0032); the daemon's own updates (`updates`: when to check, what clients are told, handing over to the installed `oneiric-updater`, which it runs as a process; ADR 0030); the `oneiricd` binary and its graceful shutdown; `TestDaemon` (optionally on a fake `claude`) behind `test-support` | Decide anything itself |
| `oneiric-settings` | The daemon's `settings.json`: reading it as JSONC into `oneiric_protocol::settings::Settings`, a default for whatever it cannot use, and a problem for each; watching it and keeping the last good settings when a change leaves it unusable; writing one setting while keeping the rest of the file (ADR 0006); what the file overrides for a project, by its folder, laid over the user's settings (ADR 0028) | Know about the protocol's messages or the engine |
| `oneiric-loopback` | The local-only request policy (no `Origin`, loopback `Host`) for every HTTP surface | Know about the protocol or GPUI |
| `oneiric-client` | Rust protocol client used by the desktop app and tests | Depend on the engine |
| `oneiric-ui` | GPUI views, view-models | Talk to the daemon directly |
| `oneiric` | The shipped desktop binary and its library: `run`, the root view `AppView`, connection thread, logging, the app's client preferences (`desktop.json`) and the user's shortcuts (`keymap.json`, ADR 0029), starting itself again in the version an update made current (`relaunch`), posting the system's notifications (`notify`) and following the links they open (`link`, `handover`) | Hold logic a view-model could, or anything dev-only |
| `oneiric-automation` | Dev-only: input driver, MCP control surface, the `oneiric-dev`, `gallery` and `brand-icon` binaries; `record-claude`, which records the real Claude Code CLI's protocol into `fixtures/claude-code/` | Be depended on by anything that ships |
| `oneiric-provider-claude` | The Claude adapter (ADR 0008): finding the user's own `claude` (refusing `.cmd`/`.bat`), the tested version range (older refused, newer a warning), a session in a process tree speaking stream-json and the control protocol (`request_id` correlation with a timeout, `initialize`, `get_usage`, close stdin then kill after a grace period), tolerant decoding of its stdout, the plan-usage probe, the monitor that keeps the plan usage up to date while clients watch it, the status check (where `claude` is and how it was found, its version, the plan or platform `initialize` reports) and its monitor, the daemon's settings for Claude as what starts a `claude` reads them (`ClaudeConfig`), and a thread's run across turns (`Run`: the turn flags, the supervised permission mode, user messages, requests held until answered (tool calls, Claude's questions, its plan, which leaves plan mode with `set_permission_mode` once approved), auto-resume and auto-compact told at start and with `apply_flag_settings`, a turn re-run after a restart, and `RunEvent`s, its canonical events); drafting a commit message in one print-mode run with a small model and no tools (`CommitDrafter`, `UsersClaudeDrafter`; ADR 0016); behind `test-support`, a fake `claude` that plays the recordings (`testing::FakeClaude`) | Read or store Claude's credentials or config files, emulate a capability `claude` lacks, depend on the engine or the core, or be depended on by clients |
| `oneiric-git` | Git through the user's own `git` binary (ADR 0014): making a thread's worktree on a new branch or an existing one and copying in what `.worktreeinclude` names, removing it and its branch; reading a folder's status, its branch, upstream and changed files with line counts (ADR 0015), and its commit history, local commits apart from remote ones, with who made each (ADR 0019); what a commit of a working folder would hold (`Changes`: the stat, the diff against `HEAD` cut at a line, untracked names; ADR 0016); what the git button runs: moving the changes to a new branch, staging and unstaging files, committing what is staged (or every tracked change), pushing and pulling (ADR 0017); where a folder's branch is pushed (`push_target`, ADR 0020), and every branch a worktree has had checked out (`worktree_push_targets`, ADR 0023); fetching `origin`, its default branch, checking out an existing branch tracking `origin`'s, and listing branches with the commit each is at, for what a worktree starts from (ADR 0022); a repository's default branch, the user's fallback included, and fetching without ever asking anyone anything (ADR 0031); its own path and version (`git --version`), for the settings window; git's own message when it refuses | Spawn anything but through `oneiric-process`, or know about threads or the engine |
| `oneiric-github` | GitHub through the user's own `gh` (ADR 0020): finding it, its version and `gh auth status`; a repository's `owner/name` from a remote's URL; every branch's pull request (number, title, state, review decision, checks rollup, base branch, URL) in one batched GraphQL query, values as variables; a repository's open issues and pull requests, searched, and one issue's text, for what a worktree starts from (ADR 0022); its open pull requests and issues a page at a time, by GitHub's cursors (`open_items`, ADR 0032); for the Pull requests panel, the pull requests of a thread's branches, one pull request in full (people, labels, body, checks, commits, files, review threads, timeline, the stack it sits in, whether it can be merged), its diffs, what its details can be set to, and commenting on, editing, reviewing, merging and closing one (ADR 0023); behind `test-support`, a fake `gh` that answers as the real one does (`testing::FakeGh`) | Store or read a token, make a request of its own, spawn anything but through `oneiric-process`, or know about threads or the engine |
| `oneiric-pty` | Terminals without the network or a window (ADR 0027): a program on a pseudo-terminal (`Pty`), its screen and scrollback kept headless and turned into text that draws them (`Screen`), telling its commands apart by the marks the shells it knows are started with (`shell`), and the variables a terminal starts with (`environment`: `.env`, a Python virtual environment, the user's, oneiric's own) | Know about threads, settings or the protocol |
| `oneiric-process` | Spawning, waiting for and killing processes; agent processes as process trees (piped stdio, a Windows job object or a Unix process group, killed whole on stop or drop); resolving a program on `PATH`, refusing `.cmd`/`.bat`; on Windows, naming what a process it did not spawn runs (`Programs`, ADR 0027); the user's own command line run by the platform's shell in a tree, with a time limit and its output's end kept (`Script`, ADR 0021); a tool run to its end within a time limit (`Spawn::run_within`) | Kill anything it did not spawn |
| `oneiric-update` | Release manifests, install layout, staging, the update journal, apply and recover; `oneiric-updater`, `oneiric-launcher` | Touch SQL (it calls `oneiric-store`) |
| `oneiric-install` | What the daemon shares with the updater (and the desktop app, for its config directory): the database lock (`lock`), custody of the state (update fence, admission), how a daemon is launched (`launch`), how the daemon runs the updater and what that answers (`updater`), the trial handshake files, run tokens, atomic writes, the per-user state and config directories | Do network, archive or signature work, or read update records |

Planned next, each arriving with the slice that needs it: `oneiric-provider`
(the provider trait and capabilities shared by several adapters; it comes
with the second provider. With one, the canonical events are
`oneiric-provider-claude`'s `RunEvent`s, and the executor lives in
`oneiric-server`, since only it may depend on the engine),
`oneiric-provider-replay` (a fake provider playing back golden
transcripts for every provider; until a second provider needs it, the
replay of Claude's per CLI version in `fixtures/claude-code/<version>/` is
`oneiric-provider-claude`'s, behind `test-support`),
`oneiric-provider-acp` (ACP
client adapter, for other agents).

## A command, end to end

1. A client sends `{"type":"command","request_id":1,"command":{...}}`.
2. `oneiric-server` converts it to a `oneiric_core::Command` and calls
   `EngineHandle::execute`.
3. The engine thread calls `decide(&state, &command, ctx)` with the current
   time and the next thread and project ids in `ctx`. It returns events and
   the effects to run once they are committed. A rejection commits nothing.
4. The store appends the events and puts the effects in its outbox in one
   transaction, and returns their `seq`s and effect ids.
5. The engine applies the events to its projection and broadcasts them,
   then starts each effect through its `Executor`, in commit order.
6. A running effect reports what it finds out as commands, which take this
   same path from step 3; its result is committed in the transaction that
   takes it out of the outbox. Effects a previous run left unfinished are
   reported interrupted when the engine starts (an outbox row this build
   cannot read stays pending, logged), and a stopping engine starts no
   more effects, tells running ones and commits what they return until
   they have all ended or a grace period has passed
   (`docs/adr/0009-outbox-and-effects.md`). `Executor::run` is called with
   the daemon's runtime entered; one that panics is reported interrupted.
   A release build has no effect yet: the first comes with the provider.
7. Every connection sends each changed project or thread as a row
   (`project_upserted`, `thread_upserted`, with the event's `seq`), or
   says it was deleted (`project_removed`, `thread_removed`); the requesting client also gets `accepted`,
   `rejected` or `failed`. A `create_thread`'s `accepted` names the thread
   (`created_thread`), usually before its row arrives, so the client that
   asked can open it. Clients render rows; they never interpret events.

## Projects and threads

A project is a folder on the daemon's machine, known by its absolute root
path; no two projects share a folder (compared with separators unified, and
case folded on Windows and macOS). A thread belongs to one project or to
none. Both are events in the one log and rows on the wire. Either can be archived:
hidden until unarchived, with nothing else changed; an archived project
hides its threads with it and takes no new ones. Either can be deleted:
gone from the projection and every client, its id never used again; a
project takes its threads with it, and its folder is never touched
(`docs/adr/0007-archiving-and-deleting.md`). Projects are
listed in creation order, threads most recently changed first; the
desktop sidebar groups threads under their project, threads in no project
last. Why, and what T3 Code, Zed and Orca do: `docs/adr/0005-projects-and-threads.md`.

A thread's provider will run in its working folder: its project's root, or
the user's home folder for a thread in no project, as in Zed
(`docs/adr/0008-claude-provider.md`).

A thread in a project may ask for a git worktree of its own
(`create_thread_in_worktree`): the decision commits the thread and the
request (its branch, `oneiric/thread-<id>`) and asks for
`Effect::CreateWorktree`, which the daemon's executor (`DaemonExecutor`)
runs through `oneiric-git`: `git worktree add` in the project's folder,
into the state directory's `worktrees/<project folder name>/thread-<id>`,
then a copy of what `.worktreeinclude` names. It reports the path or git's
refusal, and the thread's row shows the worktree being made, ready or
failed. Messages sent meanwhile wait in the queue; once it is ready every
turn runs there. The project row remembers whether its last new thread
asked for one (`docs/adr/0014-thread-worktrees.md`). The setup script
the settings give its project when the thread is made (`git.setupScript`) is recorded
with the request and carried by the effect; the executor reports each
step as it starts (`StartWorktreeCopy` once git made it, then
`StartWorktreeSetup` instead of `RecordWorktree` when there is a script),
runs the script there through `oneiric-process` (`Script`: the platform's
shell, a process tree, a 15-minute limit, the end of its output kept) and
reports `EndWorktreeSetup`; messages wait until then, and a failure
leaves the worktree ready with a warning and the queue paused. The core
turns the worktree's state into its setup steps, which the thread's row
carries for clients to list over the composer; `retry_worktree_setup`
asks for the effect again from the step that failed, with the script the
settings give then, and `skip_worktree_setup` goes on without a failed
script (`docs/adr/0021-worktree-setup-script.md`). Deleting the thread
(or its project) asks for `Effect::RemoveWorktree`, which the same
executor runs once any creation has ended: `git worktree remove --force`,
`git worktree prune` and `git branch -D`, only ever below its worktrees
folder; it reports nothing. Archiving keeps the worktree.

What the worktree starts from (`docs/adr/0022-worktree-start-points.md`)
is the thread's start point: the current commit, the latest of the
default branch or another base branch, an existing branch, an open pull
request or an issue. Core records it and names the branch; the executor
fetches `origin` and branches from the base, or fetches and checks out
the branch or pull request's head tracking `origin`, and for an issue
reads it through `gh` (`oneiric-github`) to go before the thread's first
message (its seed). A branch the thread checked out is not deleted with
it. A thread in the project's own checkout can start from an issue too:
`Effect::ReadIssue` reads it, and messages wait until it has. The
composer's pickers list issues and branches with `find_start_points`, a
query answered from git and `gh` as the user types, which also says when
the project's folder has no git repository, so they are not offered.
A branch comes with its last commit (who made it, when, its subject),
which its row shows under its name, as Zed's branch picker does.

A thread keeps its own model, picked in the composer (`create_thread`'s
`model`, `set_thread_model`), or follows `providers.claude.model`. Each
turn's effect carries it: a `claude` started for the turn gets `--model`,
and one already running on another model (the thread's own or the setting
changed) is switched with `set_model` before the turn's message. If `claude` refuses, the turn fails rather than run on another
model.

A message is words and attachments
(`docs/adr/0025-composer-and-conversation.md`): files, images, issues and
pull requests, recorded as the user sent them (`UserMessage`) and turned
into what `claude` takes as the turn starts (`oneiric_server::attachments`:
a mention, an image block, the text `gh` reads). A thread can be made with
its first message, its permission mode and its effort (`WireThreadSetup`);
with no title it is named after the message. What a composer offers comes
from queries answered to the client that asked (`oneiric_server::composer`):
`find_files`, `list_slash_commands` and `save_image`, which keeps a pasted
image in the state folder. `set_permission_mode` and `set_thread_effort`
change a thread's own choices; a mode reaches a running `claude` at once
(`Effect::ApplyPermissionMode`), except `bypassPermissions`, for which the
next turn restarts it in the same session.

A thread's git status is observed, not logged
(`docs/adr/0015-git-status.md`): a connection that follows a thread
(`watch_transcript`) gets the status of its working folder
(`EngineHandle::working_folder`: the worktree once ready, else the
project's root) as `git_status`, read by `oneiric-server`'s
`git_status` through `oneiric-git` (`git status --porcelain=v2`, line
counts from `git diff --numstat HEAD`). It is read when the thread is
followed, when its row changes while no turn runs (a turn ended, its
worktree became ready), as soon as its worktree is ready mid-turn, on
`refresh_git_status`, after `stage_files`, when a background fetch moved
a ref of its repository, and when the settings change the fallback for its
default branch; never on a timer. A thread in no project, a folder
in no repository and git failing each say so instead of listing files.
The status carries the commits `HEAD` reaches, at most 500, newest
first, the local ones (on no remote-tracking branch) apart from the
remote ones, each with who made it: Claude when a `Co-Authored-By`
trailer names Claude, else the user by `user.email`, else the author's
name (`docs/adr/0019-thread-commits.md`); the desktop's History tab
lists them as Zed's does; a click opens a commit's changes in the
Changes tab (its commit source).

With `git.autoFetch` on (`docs/adr/0031-git-auto-fetch.md`), one monitor
(`oneiric-server`'s `auto_fetch`) fetches the repositories of the statuses
clients watch: the default branch's remote and the checked-out branch's
upstream's, every `git.autoFetchInterval`, as each thread's project has
them. Worktrees of a repository count as one. It never prompts, a failure
is logged and backed off, and no event is recorded. The executor's git
actions and worktrees hold their repository (`Repositories`), so a fetch
never runs beside them.

A repository's default branch is what `origin/HEAD` names, else the first
there is of `git.fallbackBranchName`, `main` and `master`:
`Git::default_branch`, which the status, the change sources, the background
fetches and a worktree's start point all ask.

## Commit message drafts

A client asks for a thread's commit message with `draft_commit_message`
(ADR 0016). It is a query, like reading a transcript page: no command,
event or effect. The connection asks the engine for the thread's working
folder (its worktree once ready, else its project's root; a thread in no
project is refused), reads there through `oneiric-git` what a commit
would hold (`git diff HEAD`, cut at 100 KB after a whole line, its stat
always whole, the untracked files' names and the ten latest commit
subjects, for the repository's style), and has the user's own
`claude` draft the message: `claude -p --model haiku
--output-format json --tools "" --no-session-persistence
--strict-mcp-config --disable-slash-commands --system-prompt <rules>`,
the changes on stdin, killed after 90 s. The reply,
`commit_message_draft` (subject and body), `rejected` or `failed`, goes
to that connection alone, which keeps getting everything else meanwhile;
a connection that closes kills its drafts' `claude`.

## The git button

The Changes tab ends as Zed's git panel does (ADR 0017): the branch with
Zed's remote button (fetch, push, pull), a commit editor whose message
(or a drafted one) the Commit button commits with, Commit & push in its
menu, and the commit checked out, which Uncommit undoes. Its checkboxes send `stage_files`, which the server runs itself
(`git_status::stage`) once `EngineHandle::git_folder` (the core's
`git_folder` rule) allows it, then sends the status. A client sends `run_git_action { thread_id, action,
message?, new_branch }`; `decide` refuses it for a thread in no project,
while a turn or another git action runs, or while its worktree is not
ready, and otherwise commits `GitActionStarted` with
`Effect::RunGitAction`. `DaemonExecutor` runs it in the thread's working
folder through `oneiric-git` (`git_actions`): optionally `git switch -c
oneiric/thread-<id>`, then `git commit` of what is staged (`git add -u`
first when nothing is) with the given
message or one drafted as above, `git push` (`-u origin <branch>` the
first time), `git pull --ff-only`, `git fetch`, or `git reset HEAD^`
(Uncommit), reporting `RecordGitStep` for each
step and `EndGitAction` at the end. The thread's row carries its running
or last action (`git`); the events name its last turn, whose transcript
shows the action as one entry. Messages sent meanwhile wait in the queue.
The client works out the buttons and the "Commit straight to main?"
guard from the git status, which names the default branch, whether there
is a remote, and the last commit.

## Turn snapshots and change sources

At each turn's start and end the engine adds `Effect::SnapshotTurn`
(`oneiric_core::snapshot_effects`, ADR 0018) before the decision's own
effects; `DaemonExecutor` snapshots the working tree through a scratch
index into a tree pinned under `refs/oneiric/threads/<id>/turns/<n>/`
(`oneiric-git`'s `snapshots`), one at a time per thread, and drops a
deleted thread's (`Effect::DropSnapshots`). A client reads a branch's
changes since its base, a commit's or a turn's with `read_changes`, and
what to offer with `read_change_sources`; the server reads both off the
connection's loop (`git_status::changes`, `git_status::sources`).

## Terminals

The daemon owns every terminal (`docs/adr/0027-terminals.md`).
`oneiric-server`'s `Terminals` holds each thread's: a shell on a
pseudo-terminal, or a command (a script of the project's `oneiric.json`,
or one the agent ran, again), each with a headless screen
(`oneiric_pty::Screen`) that takes in what it writes, answers what it asks
the terminal, and remembers its commands by the marks its shell writes.
None of it is in the event log.

```
 key in a TerminalView → TerminalEvent::Input → WorkspaceEvent::Terminal
   → CommandSender → terminal_input → Terminals::input → Pty
 Pty output (a thread of its own) → Screen::feed → replies typed back
   → broadcast → each connection following the thread, outputs in a row
     joined → terminal_output → Update → TerminalView::write → grid
```

A client sends `watch_terminals { thread_id }` and gets the list
(`terminals`) and each one's screen (`terminal_screen`: text that draws it
on an empty emulator of its size, with its commands), then `terminal_output`
as they write and the list again when anything in it changes (a title, the
folder, a command starting or ending, a port). One that falls behind gets
the screens again. Watching opens what was kept from before a restart, and
a terminal thread's own terminal. `open_terminal`, `terminal_input`,
`resize_terminal`, `clear_terminal`, `restart_terminal` and
`close_terminals` act on them, `locate_file` finds a file their text names,
and `read_scripts` and `edit_scripts` are for the project's scripts. A
command that
ends in the followed thread's terminal, or a bell, reads its git status
again. `Terminals::follow` closes a deleted or archived thread's.

The desktop's panel (`views::terminals`, over `view_model::terminals`) is
under the conversation, toggled with
Ctrl+` or the status bar's button, open or not for each thread. It is
followed only while it can be seen. Its tabs are the terminals (those with
the same `tab` side by side) and, last, the commands the agent ran, drawn
from the transcript. `crate::terminal` draws one: `Emulator`
(`alacritty_terminal`'s grid, scrolling, selection, links and where each
command is), `TerminalElement` and `TerminalView` (keys, input methods,
the mouse). In a terminal the workspace's own shortcuts step aside. A click
at a command's mark selects it, with buttons that send its output along
with the next message, ask Claude to fix it, or copy it.

A thread made with `create_terminal_thread` runs a program in a terminal
instead of turns: the core keeps its command (`Thread::terminal`), refuses
it messages, and its terminal is the centre pane.

## Turns

A thread runs turns on its provider, Claude, one at a time (ADR 0008):

1. A client sends `send_message { thread_id, text }`. `decide` refuses it
   when it is only whitespace, and queues it while the thread runs a turn
   (see "The queue" below); otherwise it commits `TurnStarted` (turn number,
   the text as typed) and asks for `Effect::RunTurn`: the turn, its text,
   the working folder (the project's root, or the home folder for a thread
   in no project) and the provider session to resume, if the thread has
   one. The thread's row now says `status: running`.
2. The engine starts the effect through `oneiric_server::ClaudeExecutor`.
   If the thread's `claude` is running, the executor hands it the message
   and the effect ends at once. If not, the effect starts one
   (`oneiric_provider_claude::Run`, through a `Launcher`: the user's own
   `claude`, found and version-checked at every start) and owns it until
   it stops. Whether a process runs is the executor's to know, not the
   log's, so one effect covers both, and no decision can race the
   executor stopping an idle process.
3. The run spawns `claude` with the base flags plus
   `--include-partial-messages --permission-prompt-tool stdio`, one
   `--settings` JSON object holding `autoContinueAtUsageLimit` (auto-resume:
   the thread's own choice, else `providers.claude.autoResume`; see
   "Auto-resume" below), `--model <name>` for the
   thread's own model (`RunTurn`'s `model`), else the one the settings
   choose (`providers.claude.model`; none, or `default`, passes no flag),
   `--allow-dangerously-skip-permissions`
   only when the settings choose the bypass mode, and `--resume <session
   id>` when there is one, then sends `initialize` and
   `set_permission_mode` with the thread's own mode, if it keeps one
   (`RunTurn`'s `permission_mode`: an approved plan's, or accepting edits
   from "always allow"; ADR 0013), else the mode the settings choose
   (`providers.claude.permissionMode`; `default`, supervised, unless they
   choose another), before writing the message. The executor
   (`ClaudeExecutor::with_settings`) reads the settings, as the thread's
   project has them (ADR 0028), as each `claude` starts, so a change applies to the next start of every thread that
   keeps no mode of its own. A `claude` that cannot
   start fails the turn, with why; a mode it refuses (`auto` where it is
   not offered) fails the start with its reason and never falls back to
   another mode.
4. What `claude` writes becomes `RunEvent`s and then commands, reported
   through the effect: the provider session (`RecordProviderSession`), a
   usage-limit wait (`system/api_retry` with `usage_limit`:
   `WaitForUsageLimit`, the row's `status: waiting_for_usage_limit` with
   `resets_at_ms`, until the next reply clears it), a tool approval (see
   below; questions and plans are approvals of their own kinds), and the
   turn's end (`EndTurn`): completed, failed, interrupted, or
   usage-limited (an error `result` after an `assistant` message with
   `error: "rate_limit"` whose text starts with one of the Agent SDK's
   `USAGE_LIMIT_ERROR_PREFIXES`). A turn ends when `claude` reports
   `session_state_changed: idle` (it sends that only with
   `CLAUDE_CODE_SDK_READS_SESSION_STATE=1`, which the adapter sets), not at
   its first `result`: a background subagent can make `claude` go on after
   one. The log keeps the user's text, each finished piece of the turn
   (see "Transcripts" below), the outcome, the last result's text and the
   turn's usage (tokens, and its cost from
   `model_usage_since_last_result`); streamed deltas are not kept. A turn
   `claude` begins by itself (going on with a finished background task)
   is recorded as one with no text. A failed or usage-limited turn stays
   on the thread's row until its next turn starts (`status: failed`, or
   `usage_limited` with `resets_at_ms`); the core keeps the last outcome
   (`Thread::last_outcome`) and works the status out from it, so clients
   only show it. A completed or interrupted turn leaves the row idle.
5. When the turn has ended and no background task runs, `claude` is idle.
   After `IDLE_STOP_AFTER` (10 minutes) idle, the executor stops it
   (close stdin, a grace period, then the process tree is killed) and its
   effect ends; the next message starts a new one with `--resume`. A
   `claude` that exits mid-turn fails the turn.

**Stopping a turn.** `stop_turn { thread_id }` commits `TurnStopRequested`
(the turn is marked stopping) and asks for `Effect::StopTurn`; with no turn
running it changes nothing, and a second stop sends the request again with
no new event. The executor routes the effect to the effect that owns the
thread's `claude`, through the same inbox as later messages, and it ends at
once. The owner sends `claude` its `interrupt` control request once
`claude` has begun the turn (an interrupt before that would stop nothing,
and the next turn would be taken for interrupted), and the turn ends
`Interrupted` when `claude` says it has ended. The process stays for the
next message. With no process for the thread (none started, or one
stopping after it went idle), nothing can be running the turn, so the
effect's result ends it interrupted. Approvals still pending when it ends are
cancelled with it, as at any turn's end.

**Creating threads.** A thread's `claude` is given one tool of oneiric's own,
`create_threads` (ADR 0026), as an MCP server served over its pipe: the
session answers the handshake and the list of tools by itself
(`oneiric-provider-claude`'s `host`), since `claude` asks for them before it
answers `initialize`, and a call becomes `RunEvent::ThreadsAsked`. The owner
submits `CreateThreads` for it and answers `claude` from what that commits:
the threads, each with its first turn asked for, or why there are none. When
they are many (`oneiric_core::created` counts the family) it commits an
approval of the kind `Threads` instead; `claude` waits, and the threads are
created by the `ResolveApproval` that allows it, whose `AnswerApproval` then
answers `claude`; a call it gives up is withdrawn as any approval. Nothing links a created thread to its creator but
`created_by`, which clients use to link it under the call.

**Stopping one task.** A client's `stop_task` commits `Effect::StopTask` and no
event. It is routed the same way, and the owner sends `claude` `stop_task` for that task alone. Nothing is recorded
for the request: the task ends when `claude` reports it stopped, an
approval it waited for is withdrawn first, and the turn and the other tasks
go on. A refusal is logged and the task stays as it is; with no process for
the thread there is no task to stop.

**The queue** (after Zed's agent panel, `acp_thread::MessageQueue`). A
message sent while a turn runs is committed as `MessageQueued` and waits in
the thread's queue, which is core state built from the log (so it survives
restarts and every client sees the same one) and goes out on the thread's
row (`queue`, `queue_paused`). Sending a message resumes a paused queue.
When a turn ends, the decision that records it (`EndTurn`, or
`EndInterruptedTurn` after a restart) also starts the next turn if a
queued message is due, in the same commit (`QueuedMessageSent`, then
`TurnStarted` and `Effect::RunTurn`): the message the user asked to send
now, whatever the outcome, or else the queue's first, if the turn
completed and the queue is not paused. A turn that failed, was
usage-limited or was interrupted pauses the queue, and so does a stop
(`TurnStopRequested`, even if the turn then completes); a wait for a usage
limit is still the running turn, so the queue just waits. Each queued
message can be edited (`edit_queued_message`), removed
(`remove_queued_message`; one already gone is no error) or sent now
(`send_queued_message_now`, "steering"): with no turn running it goes at
once; otherwise it is marked `sending` (`QueuedMessageSteered`), the turn
is stopped as above, and it goes as soon as that turn ends, and nothing
else does (Zed's absorbed cancel); the queue resumes after it. Only one
message is sent now at a time. `clear_queue` empties the queue but for one
being sent now. A steered turn waiting for an approval is interrupted like
any other, and its end cancels the approval before the message goes.
Queued messages are oneiric's: `claude` is never handed a
message while it runs a turn.

**Deleting and archiving while a turn runs.** Deleting a thread that has
run a turn also asks for `Effect::EndRun` (for each such thread of a
deleted project too): the executor hands it to the effect that owns the
thread's `claude`, which shuts the process down and ends, reporting
nothing more (with no process running, it does nothing). Anything the
dying process still reports names a deleted thread and is refused, so it
changes nothing. Archiving a thread hides it at once (`ThreadArchived`)
and clears its queue, and so does archiving a project, for each of its
threads. A running turn goes on: the thread takes no messages meanwhile,
its turn's end sends nothing more, and it is fully archived then; Stop
still works, and unarchiving brings it back running. A hidden thread's
turn must not wait for an answer nobody can see: an approval pending when
it is hidden, or asked while it is hidden, is cancelled (`ApprovalResolved`
cancelled, and `Effect::AnswerApproval` tells `claude` no) and the turn is
stopped (`TurnStopRequested`, `Effect::StopTurn`). All of this is decided
in the core; the row keeps the turn's own status (`running`), and the
desktop archive words a thread whose turn still runs as "Finishing…".

**Approvals.** In the supervised mode Claude asks (`can_use_tool`) before
an edit or a command it does not treat as read-only. Other modes change
what it asks: `acceptEdits` stops asking for file edits, `auto` lets
Claude decide which calls to ask about, `dontAsk` denies
what Claude's own settings do not allow without asking, and
`bypassPermissions` asks for nothing; `plan` keeps Claude from changing
anything until its plan is approved (see "Questions and plans" below):

1. The adapter reports `RunEvent::ApprovalRequested` with what a person
   is shown: the tool (`display_name`), its subject (the input's
   `command`, `file_path`, `notebook_path`, `path`, `url`, `query` or
   `pattern`, else the input as JSON) and Claude's `description`, and,
   when a subagent asks, which (`asked_by`: its type and task, or a
   workflow's agent's label and the workflow's name; an id alone when
   Claude has not said who that is). The `Run` keeps the request's input
   and does not answer. A background subagent can ask after the turn's
   first `result`; the turn still runs then, so nothing differs.
2. The executor reports `RequestApproval`; `decide` commits
   `ApprovalRequested`, the request joins the turn's pending approvals,
   and the row says `status: needs_approval` and lists them in
   `approvals`. It outranks `waiting_for_usage_limit`: the user can act
   on it, and the wait ends by itself. A request the executor cannot
   record (no turn is recorded as running, or the commit fails) is
   denied at once, so Claude never waits for an answer nobody can give.
3. A client sends `resolve_approval { thread_id, request_id, decision }`
   (`allow`, `deny`, or `allow_always` when the request offers it, below).
   `decide` refuses a request the thread's running
   turn does not hold (unknown, answered, or its turn ended); otherwise
   it commits `ApprovalResolved` and asks for `Effect::AnswerApproval`.
4. The executor routes that effect to the thread's process, as it routes
   a later turn's message, and the effect ends at once. The process
   answers Claude only now: allowed, `behavior: allow` with the input as
   asked as `updatedInput`; denied, `behavior: deny` with "The user
   denied this tool call." (no `interrupt`, so Claude goes on and says
   what it would have done). If the process is gone, so is the request.
5. Nothing waits forever: when the turn ends (`EndTurn`, however it
   ended, or `EndInterruptedTurn` after a restart), `decide` cancels
   each approval still pending first (`ApprovalResolved`, cancelled), and
   the `Run` drops the requests it held. A request Claude withdraws
   (`control_cancel_request`) is cancelled the same way
   (`WithdrawApproval`). An `AnswerApproval` left pending by a previous
   run is reported interrupted at start, which ends its turn.

**Always allow** (ADR 0013). A request whose `permission_suggestions`
oneiric can word as one grant offers it (`ApprovalRequest::always`, the
row's `always`): every suggestion `setMode acceptEdits` for the session
(accepting edits), or every one `addRules` with `allow` for
`localSettings` (rules, worded as what they cover: `cargo test` for
`Bash(cargo test *)`). Anything else, or
a request with `suppress_always_allow_rule`, `auto_mode_unchecked` or
`matched_ask_rule`, offers nothing; the adapter keeps the suggestions with
the held request. `allow_always` commits `ApprovalResolved`
(`allowed_always`), and, for accepting edits, `PermissionModeSet`: the
thread keeps `accept_edits` as its own mode, which every later start of
its `claude` sets. The `Run` answers `allow` with the input, Claude's
suggestions unchanged as `updatedPermissions` and
`decisionClassification: "user_permanent"`, so Claude switches the live
process's mode or saves the rule where it suggests it (a command's in the
project's `.claude/settings.local.json`).

**Questions and plans.** A request that needs the user's input rather
than a yes or no (`requires_user_interaction`) goes the same way, with a
kind (`RequestKind`) and the tool call it is for (`tool_call`, Claude's
`tool_use_id`): `AskUserQuestion`'s questions (each a header, the
question, its options and whether several may be chosen) or
`ExitPlanMode`'s plan (Markdown). The row lists them in `approvals` with
their `kind`, and the transcript's approval entry carries them too
(`request`). `resolve_approval` takes the answer that fits the kind, and
`decide` refuses one that does not (`InvalidAnswer`): for questions,
`answer` with one answer per question, each the options chosen (from
those offered, at most one for a single choice) and what the user typed;
for a plan, `approve_plan` with the mode to leave plan mode in (`default`
or `accept_edits`) or `keep_planning` with what to change; `deny` fits
either. The `Run` writes what Claude expects, as the recordings show:
answers as the questions with `answers`, keyed by each question's text
(several choices, and typed words with them, joined with ", "; for one
choice, the option, with typed words as its note in `annotations`, or
the words alone; `[No preference]` for a skipped question, which the
Agent SDK says Claude reads as no answer); an approved plan as `allow`,
then `set_permission_mode` with the mode chosen, as the plan-mode
recording's host does; a plan sent back with words as `deny` with them,
and Claude plans on in the same turn. A plan sent back with nothing to
say stops the turn, as Zed's "No, keep planning" does: `decide` also
commits `TurnStopRequested` (the turn ends "Stopped by you", the queue
pauses), and the `Run` denies with `interrupt` and ends the turn
interrupted. An approved plan's mode becomes the thread's own
(`PermissionModeSet`, as accepting edits from "always allow" does), so a
`claude` started again after it was idle, or after a restart, starts in
it rather than in the settings' mode. Any other
request that needs the user is declined at once and recorded as
`ToolCallDenied`.

**Restarts.** A `claude` dies with the daemon, so a `RunTurn` effect a
previous run left pending is reported interrupted at start (ADR 0009),
and `decide` ends the thread's running turn as interrupted. The turn is
not run again by itself; the next message resumes the session, and the
turn offers Retry (below). A turn waiting for a usage limit is the
exception (see "Auto-resume" below).

**Auto-resume** (ADR 0012). When a usage limit stops a turn, Claude itself
waits for the reset and goes on (`autoContinueAtUsageLimit`); oneiric adds
no timer and no "continue" prompt. Whether it waits is the thread's own
choice (`set_auto_resume { thread_id, auto_resume }`: `true`, `false`, or
`null` to follow the setting; `AutoResumeSet`, the row's `auto_resume`),
else its project's setting `providers.claude.autoResume` (on by default).
The executor passes it at each start and, when either changes while the
thread's `claude` runs, sends `apply_flag_settings`
(`Effect::ApplyAutoResume`, or the settings feed). Turned off while a turn
waits, the run also interrupts the turn, which ends usage-limited, as it
would have without the wait; with it off, a limited turn ends usage-limited
and nothing is scheduled. A daemon that stops while a turn waits does not
interrupt it: it closes `claude` and reports `EndInterruptedTurn`. For a
turn that was waiting, `decide` asks for `Effect::ResumeTurn` (the session
reopened with `--resume` and `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1`, which
re-runs the turn; the turn stays running and waiting until its first
reply), if the reset is less than a day before `ctx.now`
(`RESUME_WITHIN_MS`), a reset and a session are known, the user was not
stopping it and the thread has not turned auto-resume off; otherwise the
turn ends usage-limited. A stop before the reopened `claude` has begun the
turn ends it there and closes that `claude` (interrupted; usage-limited,
keeping the wait's reset, if auto-resume went off instead). Whether `claude` honours all
this headless is not yet confirmed by a recording; the synthetic
`usage-limit-*` files stand in.

**Retry.** A turn that failed, or that the daemon's stop cut off (an
interruption the user did not ask for: not a stop, a steer or an
archive's), offers Retry while it has a message (a turn `claude` began by
itself has none). The core keeps those turns' messages
(`Thread::retryable`, set when the turn ends) and the thread's row lists
their numbers (`retry_turns`). `retry_turn { thread_id, turn }` names the
turn, not the text: `decide` refuses a turn the thread does not list,
else commits `TurnRetried` (the turn no longer offers it) and sends its
message as `send_message` would, in the same commit: a new turn, or,
while a turn runs, the queue. Each turn is retried at most once; the new
turn, if it fails too, offers its own Retry.

**Shutdown.** `oneiricd` stops on Ctrl+C, the console closing, a logoff
or a system shutdown (SIGTERM on Unix): it stops serving, then
`EngineHandle::shutdown` tells every running effect. The executor
interrupts a running turn (the `interrupt` control request) and gives it
5 s to end, records it interrupted if it did not, closes `claude`'s stdin
and gives it 5 s to exit before killing its tree, within the engine's
10 s grace period. Windows ends a process soon after the console closes,
so what does not finish then is reported interrupted at the next start.

## Transcripts

What a thread's turns showed is kept so clients can show the
conversation (`docs/adr/0011-transcripts.md`):

1. `oneiric_provider_claude::Run` works out, from what `claude` writes,
   each finished piece of a turn (`RunEvent::Transcript`: a reply's text,
   a thought, a tool call worded as a kind and a target, relative to the
   working folder, its result with its output shortened to 16 KiB, a task
   starting or ending; a subagent's pieces under its tool call) and the
   reply or thought in progress (`RunEvent::Streaming`). The adapter's
   transcript module does no IO, so the recordings test it line by line.
2. The executor records each piece (`RecordTranscript`, committed as
   `TranscriptRecorded` for the running turn, or the last one when none
   runs), with how long a thought streamed, and sends what streams, at
   most every 50 ms, on its `StreamingFeed` to the connections watching
   the thread. Nothing that streams is committed.
3. `oneiric_core::TurnTranscript` folds a turn's events into entries (a
   tool call with its result, an approval with its answer, a usage-limit
   wait); an entry's index never changes. The projection keeps no
   transcript.
4. The store indexes events by thread (schema 8), and the engine reads a
   page of whole turns, newest first (`EngineHandle::transcript`: up to 20
   turns, or 2,000 events once it has a whole turn; `earlier` is where the
   next page ends). As each event is committed it folds the change into
   the thread's latest turn and publishes the turn's fields with the one
   entry it touched (`EngineHandle::transcript_changes`).
5. A client sends `watch_transcript { thread_id }` (one thread per
   connection; `null` stops). The connection listens for the engine's
   changes and the executor's `StreamingFeed` first, then sends the
   newest page (`transcript_page`, with its `seq`), then each change to
   that thread newer than the page (`transcript_changed`: the turn's
   fields and the entry it touched, by index) and what streams
   (`transcript_streaming`). One that falls behind gets the page again.
   `read_transcript { thread_id, before }` sends the page before
   `before`. `oneiric-server`'s `wire::transcript` is the one mapping:
   an interrupted turn says whether the user stopped it, and a failure's
   first line comes apart from the lines under it (`claude`'s stderr).
6. A thread's tasks (its subagents, background commands and workflows) are folded
   per thread (`oneiric_core::ThreadTasks`): each with its state, worked
   out by the daemon (running; ended; or lost, shown as stopped, once its
   `claude` cannot be running: after a failed turn, one the daemon
   interrupted, or a restart), the tool call that started it, how many
   tool calls its subagent made and its latest one, and the model its
   subagent's pieces name. `decide` stamps a task's start and end with the time.
   The engine indexes every thread's tasks with the projection, with the
   `seq` each started at (`EngineHandle::tasks`), and reads a subagent's
   conversation forwards from there (`EngineHandle::subagent`,
   `Store::thread_events_after`, `oneiric_core::SubagentTranscript`). A
   client that watches a thread gets its tasks after its page (`tasks`),
   then each as it changes (`task_changed`); `watch_subagent { thread_id,
   task_id }` sends a subagent's prompt and conversation
   (`subagent_transcript`), then each entry it adds or changes
   (`subagent_changed`).

## The desktop app, end to end

```
 Send click or Enter in a draft's composer
   → WorkspaceView::submit            (oneiric-ui; reads the composer text)
   → WorkspaceModel::submit_create_thread    (view-model: a SubmissionId and
                                       the WireCommand for the draft's
                                       project, or "not sent" if not
                                       connected)
   → cx.emit(WorkspaceEvent::Submit)  (GPUI EventEmitter; the view clears the
                                       composer)
   → AppView::on_workspace_event      (oneiric::app, the root view; subscribed
                                       with cx.subscribe_in. CommandSender::send,
                                       a channel to the connection thread;
                                       NotSent if it stopped)
   → connection thread                (oneiric::connection; selects over
                                       daemon messages and outgoing commands)
   → Client::send_command(cmd, id)    (oneiric-client keeps the submission id
     → oneiricd                        as the key its reply comes back under;
                                       then the path above)
   ← Update::Outcome(id, accepted / rejected / failed / not sent / unknown)
       → WorkspaceView::command_outcome → WorkspaceModel::command_outcome
   ← Update::Connecting / Connected { reset } / Disconnected(reason)
       → WorkspaceView::set_status / connected
   ← Update::Snapshot / ProjectUpserted / ThreadUpserted (rows, as sent)
       → WorkspaceView::show_snapshot / upsert_project / upsert_thread
       → WorkspaceModel (regroups the sidebar's rows) → cx.notify → re-render
```

Views never talk to the daemon: they emit events (GPUI's `EventEmitter`), and
the root view `oneiric::AppView` subscribes and forwards them. It owns, as
Zed's `Workspace` does, the workspace entity, the command sender, the
subscription and the task that applies the connection's updates through
`WorkspaceView` methods (which notify); dropping it drops the subscription
and cancels the task, which drops the connection's ends and stops the
connection thread. `oneiric::run` builds the window as gpui-component's
`Root` around an `AppView`; `oneiric-dev` and the tests use the same
constructor. The UI
does not validate what was typed: it sends it as the thread's first message
and shows the daemon's `rejected` reason in the status banner. Rows appear only when the daemon's
event arrives, never optimistically. The composer is cleared once the
command is emitted, and the user's text is never lost: every
submission gets exactly one outcome, and unless it is `accepted` the text
and attachments go back into the composer (if the user has not typed since). Once it is
accepted, the new thread takes its draft's place as the selection, with
focus, when its row arrives (unless the user left the draft by then), as
Zed's sidebar turns a draft into its thread.

A selected thread shows its conversation over a composer of its own at
the foot of its pane (placeholder "Message", as the design has it).
Whatever selects a thread, `AppView` (observing the workspace) has the
connection thread follow its transcript (`watch_transcript`, sent again
after every reconnect); the pages and changes that come back go to
`view_model::transcript::TranscriptModel`, which keeps them in order and
lays them out as rows: the user's message with what was attached to it as
chips, the agent's header (when the turn ran, the model that answered and
how long it took, or "Working · 24s", "Needs approval", "Waiting for limit ·
2h 14m" while it runs), its text (Markdown), thoughts ("Thought for 8s";
one with text opens), tool rows (an icon for how the call went, a verb
from its kind and state: "Read", "Ran", "Running", "Denied", "Stopped";
its target; `+N −N` for an edit, or what came of it as the daemon says:
"64 lines", "6 passed", "exit code 1", how long it has run), a tool's
output or an edit's change under its row (open for a failed call, otherwise
on a click; a change shows its lines as they are numbered in the file, and
"Open in Changes"), a card for a call that waits for approval, the reply
streaming with a caret, and how the turn ended (the files it changed and
the last tests it ran once it completed, `TurnSummary`; "Stopped by you"
across the conversation; a notice for a restart, a usage limit, or a failure with
`claude`'s stderr lines under "Last lines claude wrote to stderr", and Retry on a turn the thread's row lists in
`retry_turns`, which sends `retry_turn` through
`WorkspaceModel::submit_retry` and waits while it is on its way), with a
line across the conversation where a turn starts on another local day
than the one before ("Today", "Yesterday", "Mon 14 Dec"; the view reads
the time zone, `clock::utc_offset_ms`, and hands the model its offset). The
view (`views::conversation`) lists the rows
in gpui's variable-height `list`, which follows the newest row while it
is scrolled to the end, and shows "Jump to latest" over its foot while
the user has scrolled away from it (which scrolls back and follows again);
the earliest row, "Loading earlier messages", asks for the page before
(`read_transcript`) as it comes near the view, and rows added above keep
the view where it was. A thread with no turns
shows Zed's empty panel ("Send a message to start Claude in acme-web").
Under the last turn, `TurnActions`: Review changes (the Changes tab on that
turn), Commit (as the commit box's button), Open pull request (a message
that asks the agent for one, while the repository has a remote and the
thread no pull request), Copy and Undo this turn (`undo_turn`, after a
question, with the files it puts back listed in the Changes tab). An answered
approval shows in its tool call's row, which says "Always allowed" after its target when
the user chose that (board 35). A wait for a usage limit's notice ends with
"Auto-resume ▾" (`TriggerFace::Picker`), whose menu, "After a usage
limit", offers the thread's auto-resume (ADR 0012): Follow setting (saying
whether the setting is on, which `AppView` hands the workspace with each
`settings` message), Resume at reset, Don't resume, each with what it means
and the thread's own checked (`view_model::auto_resume`); a choice sends
`set_auto_resume` (`WorkspaceModel::submit_auto_resume`), and the check
moves when the row's `auto_resume` does. A thread's context menu has the
same choices in an "Auto-resume" submenu, between Archive and Delete…,
while it is not archived, so they can be set before a limit hits.
The right pane shows one panel at a time, as Zed's dock does
(`RightPanel`): the review (Changes and History) or the subagents, each
with a button at the status bar's end that shows it, or hides the pane
while it shows it; the subagents' says how many run. The Changes tab
(`view_model::changes::ChangesModel`, `views::changes`) shows the selected
thread's `git_status` as Zed's git panel does: a header with Zed's mode
menu ("Uncommitted", or a branch's, a commit's or a turn's changes read
with `read_changes`, ADR 0018), the lines changed, its view options menu (list or
tree, by path or name, grouped as tracked and untracked or not; the same
client preferences as the settings window's, so `WorkspaceEvent::ChangeGitPanel`
asks the app for a change) and Stage All; the files
under their titles and counts, each with its kind's mark, its name, its
folder and its line counts, or under their folders in the tree, in a
virtualized list, the sections folding but no file or folder, each with
a checkbox that stages it; then the git foot (`view_model::git_bar`,
`views::git`): the branch, the commit editor, which hides as Zed's does
and leaves its buttons (`view_model::git_panel::CommitEditorLayout`), and
the last commit. "No changes" when
clean, and a line saying why when there is no repository. The subagents pane
(`view_model::subagents::SubagentsModel`, `views::subagents`) lists the
selected thread's tasks as the daemon sends them with its transcript:
running first, in the order they started (a subagent with its type, what
it is doing and how long it has run; a background command with how long; a
workflow with its name), then the finished ones, the latest first (how each ended, its tool uses or
"background", how long it took, or the day it ended if that is an earlier
one: "Yesterday"). A running task's row has a Stop button (`stop_task`),
shown while the row is pointed at or the button has focus, which Tab gives
it; so has an opened subagent's header. A task being stopped says
"Stopping…" until it has ended, or for 10 s
(`WorkspaceModel::submit_stop_task`, `stop_task_over`), as nothing says that
Claude refused. A subagent's row opens it: a back
chevron and its title, a line saying how it went (status, type, model, time,
tool uses, tokens), then what Claude asked it and its conversation, laid
out by the same rows as the thread's in a second `list`, ending
"Reported to Claude · 14:22" once it completed. The conversation's row of
the call that started a task (the task's `tool_call`) says how the task
stands too (`subagents::CallTasks`): how long it has run, or "2 tool uses ·
18s", "background · running 14s" for a subagent its call put in the
background, or "background · 4m 03s" for a command. Such a row has no output to
open: a subagent's opens it in the pane instead, showing the pane if it is
hidden (`WorkspaceModel::open_subagent`), and is highlighted while the
pane shows that subagent. A call that created threads says how many, with a
line under it per thread that opens it (`Row::Created`). `AppView` has the connection
follow the open subagent (`watch_subagent`, sent again after every
reconnect, and stopped when it closes or another thread is selected). A
background command does not open: it shows its status only. With no tasks
the pane says "No subagents in this thread yet".
Enter or its send button goes through `WorkspaceModel::submit_message`,
which sends `send_message` to that thread exactly as typed, by the same
path as above; the daemon decides whether it may be sent (not when empty;
while a turn runs it is queued), and a refusal shows in the notice and puts
the text back in that composer, if nothing was typed there since. While the
thread runs a turn the composer's placeholder says so ("Queue a message —
it's sent when Claude finishes…"). The thread's queue (`QueueList`) is
listed at the top of the composer's box: a title as Zed's ("2 Queued
Messages", "· Paused" while it waits), Clear all, and per message Edit
(as Zed's: it leaves the queue and its text goes into the composer), Send
now and Remove, or "Sending…" once it is on its way. Enter with nothing
typed sends the queue's first now, as Zed's empty editor fast-tracks it. The draft's
composer creates its thread with its text as the first message.

Both composers are one view (`views::composer`) over
`view_model::composer::ComposerModel`: a field of several lines (Enter
sends, Shift+Enter starts a line), chips for what is attached to that
thread or draft, and a toolbar: `+` picks files, `@` and `/` type the
character that opens a list over the box, the permission mode
(`view_model::mode_choice`), for a draft in a repository the issue it
starts from, and at the end how full the context is
(`view_model::context_meter`), what a draft runs (Claude, or a program in
a terminal), the model with its effort (`view_model::model_choice`,
`views::model_picker`: laid out as T3 Code's, the providers at the left,
their models under a search, the levels at the right) and Send. Files dropped on the centre pane or
pasted are attached; a pasted image once the daemon kept it, and its
message waits for that. The lists narrow as the user types, the arrow keys
move through them and Enter or Tab chooses; a command typed out whole is
sent by the first Enter. The view asks for their rows with
`WorkspaceEvent::FindFiles`, `FindStartPoints` and `ListCommands`, and the
model keeps only the latest question's answer. Each thread keeps what was
typed for it while another is shown. What a thread is
doing comes with its row (`WireThread::status`): its sidebar row's second
line says it after the age, in its tone (`RowStatus`): "Running" in the
accent, or "Waiting for limit · 2h 14m" in the warning tone, counting down
to the reset against the time the view hands the model, or "Needs
approval" in the warning tone ("Needs answer" when it waits for answers
to its questions); after a turn that failed, "Failed" in the
error tone, and after one a usage limit stopped, "Limited · 2h 14m" in
the warning tone ("Limited" with no reset ahead), until the next turn
starts; nothing while idle. In the archive, a thread whose turn still
runs (it was archived mid-turn) says "Finishing…" in the accent
(`RowStatus::in_archive`). While the thread's
agent waits for an answer, a card for each tool call it asks to run
(`components::Approval`, the canvas's "Approval" component and boards
12, 33 and 34: the tool and its subject in monospace with "Needs
approval", then what the agent says it does, Deny, the button that allows
it always when the agent offers that ("Always allow `pnpm add`", with
Claude's rule in code type, or "Allow all edits"; its tooltip says what
it does and where Claude keeps the rule), and Allow) stands in the
conversation where the call was made, or over the composer while that row
is not in view; one a subagent asks for starts with a line that says which
(`view_model::asker`, `components::Asker`: "Explore subagent · Audit
routes/reports", "blue · red-blue workflow", or "A subagent") and opens it
in the subagents pane if it is one of the thread's tasks; one that asks to
create many threads lists them, each opening to its task
(`ApprovalCard::threads`);
`WorkspaceModel::approvals` words them from the row's `approvals` and
`submit_approval` sends `resolve_approval`. A card's buttons wait while
its answer is on its way, and the card goes when the row no longer lists
it; a refusal shows in the notice. The oldest card shows its keys: while
nothing is typed or attached, Enter allows it and Esc denies it (not a key
held down from sending).
Questions and plans have cards in the conversation instead (canvas
boards 25–31, `view_model::cards`, drawn by `views::cards`). A question
shows one at a time: its header as a chip, where it is among the others
and what those were answered ("Question 2 of 2 · Storage: Redis"), its
options (numbered for one choice, ticked for several), then Back, Skip,
and Continue or, on the last, Send answers. A number typed into the
empty composer chooses that option, and what is typed there is the
question's answer in the user's words (placeholder "Or type your own
answer…"), taken by Continue or Enter. Where the user is in answering
is this window's own state (`TranscriptModel`'s `AskProgress`, by
request) until the answers go as one `resolve_approval`. Once answered
the card reads "Answered · 2 questions" with each header and answer, or
"Skipped". A plan shows as Markdown with Keep planning, Approve, ask
before edits and Approve, auto-accept edits (Enter, as is Enter in the
empty composer); Keep planning, or Enter with words typed, sends it back
with what the composer holds (placeholder "Or tell Claude what to change
— it keeps planning…"), and with nothing typed Keep planning stops the
turn. For one choice, typed words are the answer in its place; for
several, they are added to the ticks.
Once answered it reads "Plan approved · auto-accept edits" or "Plan sent
back" (with the user's words), the plan behind Show plan. The agent's
header says "Needs answer" or "Plan ready" meanwhile, and the card
stands for its tool call, which gets no row of its own. While the
selected thread runs a turn, Stop takes the send button's place (a filled button with a small
square, tooltip "Stop · Ctrl ."), and it or Ctrl+. (Cmd+. on macOS; the
`StopTurn` action) sends `stop_turn` through `WorkspaceModel::submit_stop`;
Enter still sends what is typed.

A project or thread is renamed in its sidebar row: Rename in the row's
context menu (gpui-component's `ContextMenuExt`, so Shift+F10 opens it too),
or F2 (the `Rename` action, in the `Workspace` key context) on what is
selected: the thread shown, or the project a draft is for. The name, selected,
is edited in place; Enter sends `rename_project` or `rename_thread`, and
Esc or leaving the field cancels (so a stray click never sends a half-typed
name), and a name left as it was sends nothing
(renaming a thread to its own title would still move it to the top). As with
new threads, the row keeps its name until the daemon sends it renamed, and a
rename that does not go through opens again with what was typed, unless
another rename is open by then. The same menu archives or unarchives the row;
archived projects (with their threads) and threads leave the sidebar's list,
and the clock in its footer shows them in the projects' place, under an
"Archived" header, until clicked again, a new thread is started or sent, or
nothing is left in it (as Zed's sidebar swaps its thread list for its
history); with everything archived, the list gives way to the first run's
placeholder. Clicking a thread in the archive unarchives it and shows the
projects with it selected, as Zed's history restores a thread it opens; one
in an archived project brings the project back with that thread alone (the
daemon archives the project's other threads in the same commit, ADR 0007).
Archiving or deleting the selected
thread (or archiving its project) selects its neighbour, as Zed's sidebar
does: the next thread in its project, else the one before, else the next or
previous anywhere, else a draft. A thread's row also shows rename and archive buttons on hover, or,
in the archive, a delete button. Zed's sidebar keys work too: Ctrl+G (Cmd+G)
shows or hides the archive, Shift+Backspace archives the selected thread,
and Ctrl+Backspace (Cmd+Shift+Backspace) deletes it, as Del does. The
menu's last item, or Del on the selected thread, deletes the row after a
dialog that says what goes and what stays (focus starts on Cancel, so Enter
never deletes); a project's delete names the threads the dialog counted, and
the daemon refuses it if the project has others by then.

Both windows draw their own title bars (`TitlebarOptions::appears_transparent`).
The main window's (`TitleBar`) runs across all three panes, as tall as
Zed's (32px on Windows): over the sidebar, and as wide as it (it follows
the sidebar's drag through the panel group's `ResizableState`), the
search box; then the app's menu, the title of what the centre shows (the
centre has no header of its own), after it the thread's worktree ("main"
in the project's own folder) and branch as Zed's title bar draws them, once
its git status is known (`WorkspaceModel::checkout`, `views::title_bar`),
then the account. The title is cut short before those are, and all of them
give way to the menus' names while they show. They are labels
with tooltips, not buttons: the bar's empty space, the title and they
included, moves the window (a double-click maximizes it) through
GPUI's window control areas; buttons stay outside the drag area, since
on Windows a drag area under a button would take its clicks.
On Windows it ends with the caption buttons (`WindowCaptions`, shared with
the settings window); on macOS it leaves room for the traffic lights.

The menus (File, Edit, View, Thread) are set once with `cx.set_menus`
(`views::app_menus`), as Zed does: the title bar draws them from
`cx.get_menus()` on Windows, and macOS's menu bar would show them. As in
Zed's title bar they hide behind a hamburger button, which opens File;
while a menu is open every menu's name shows, pointing at one opens it,
and once none is open the names fold back (`view_model::MenuBar`, with
gpui-component popovers whose open state the workspace controls). Every
item is an action: the workspace's (`NewThread`, `ToggleSidebar`, …,
handled on its root), the app's (`OpenSettings`, `Quit`), or a text
field's (Edit's Undo, Copy, …, sent to where focus was when the menu
opened). Git and Help are left out until there is something behind them.
The search box, or Ctrl+K, opens a command palette (gpui-component's
`Command` in a dialog) over the threads not archived and the same
commands; a command chosen there is dispatched from the workspace, as a
menu item is.

The account is an avatar with the initial of the user the daemon runs as,
or Zed's chevron if the user prefers it; its gpui-component dropdown menu names that user and the machine, as
`welcome.machine` says (`oneiricd` reads them from the system; it is not an
account), and its item dispatches `OpenSettings`, which `AppView` handles.
Under the centre and right panes, the status bar starts, while the sidebar
is collapsed, with the button that brings it back, repeats the problem the
centre's notice names, in its tone, and ends with the Claude usage meter
and the buttons that show or hide the terminals and, after a line, the
right pane's panels: Zed's default size (22px), as the sidebar's footer's
are, the icon of one that is on in the accent with nothing behind it. The
meter
(`components::UsageIndicator`, after Zed's status-bar
`ClaudeUsageIndicator`) draws Claude's mark, a 40px bar filled to the
headline limit's share and a label (`38%`, `Limited · 2h 14m`); its
tooltip names every limit, how many threads wait for a usage limit to
reset ("2 threads waiting for the limit", while any do), the plan and when
it was checked. The daemon
works out the usage (`oneiric_protocol::usage::WireUsage`: the limits,
their labels, order and status); `view_model::usage::UsageMeter` only words
it and picks the tone against the time the view hands the model every 30
seconds, so countdowns stay true. Nothing sends usage yet: the meter shows
whatever `WorkspaceModel::set_usage` was given, and is hidden without it.

The settings window is a second OS window (`oneiric_ui::views::settings`),
opened from the account menu or `Ctrl+,` (`Cmd+,` on macOS);
opening it again brings it forward. A bar over its page says "Applying
settings for ‹machine› / ‹project›" and chooses the project
(`view_model::settings::scope`, ADR 0028). The model keeps the choice, and
every row, write and Reset goes by it: with a project chosen, the values
and statuses the daemon sent for it. What no project can override, and the
client preferences, then only show, and the row or the page says that it
applies to every project. With all projects, a row some override names
them and goes there. It shows its title bar, a sidebar with search and the sections, and one row per
setting: title, scope, a dot and Reset when the file sets it, description,
key and control. A setting with choices has them in a menu. The page is on
base and the sidebar on mantle, as Zed's are. `log.level` is in
`settings.json` only (`view_model::settings::FILE_ONLY`); what is wrong with
it shows with the whole file's problems. Providers has a card per provider the daemon
says it has, which folds away with that provider's settings (a card alone starts
open, several start folded; `card::CardList::starts_open`). Today it is Claude (ADR 0010): the card says where it stands as the daemon checked it
(`Ready · Claude Pro`, `Not found`, `Too old`, `No plan reported`), the
version, where the program is and what to do, worded by
`view_model::settings::providers` from the daemon's `providers` list, with
Check again (`check_providers`), or, with no list from the daemon on this
connection, one muted line saying why (not connected, connecting,
asking); then Claude's path, shown in a well and
chosen with the platform's file dialog (Change…), or Reset to look for it
again; Claude's default model, chosen from the models `claude` offers as
the daemon's status sends them (Claude's own default unsets it); and the
default permission mode, Claude's six by their titles, with what the one
chosen means under the row (bypass's in the warning tone); and
auto-resume after a usage limit, a switch (gpui-component's), as every
boolean setting is; auto-compact, Claude's own `autoCompactEnabled`, is one
too. Providers are the coding agents only. Source Control
comes next: under "Worktrees" the setup
script, typed as a command (ADR 0021); under "Version control" a
card for the user's `git` (Available or Not found, its version and
place, and whether the git button asks before committing on the default
branch); and under "Source control providers" one for GitHub (the user's
`gh`: Authenticated as whom, or, muted, Not signed in and to run `gh auth
login`; its version and place). They are the provider cards' shape
(`view_model::settings::card::StatusCard`, drawn by one view), worded by
`view_model::settings::source_control` from the daemon's `github`
message, which carries the `git` check; their Check again is
`check_providers`, which checks `gh` and `git` too. The title,
description, scope, choices (each with its title, description and
`x-oneiric-danger`), the control a setting takes (`x-oneiric-control`:
`program`, `model`, `command`; a boolean is a switch, a string that is none
of a few a field) and the other setting it shows under, with the values of
that one it shows for (`x-oneiric-under`: a choice's name, or `true` for a
switch that is on), come from the settings schema (`oneiric_protocol::settings::definitions`); the window
only groups settings into sections. `AppView` owns the daemon's settings as an
`Entity<SettingsModel>`, so the window opens up to date; the view keeps
only its search text, its section and a shortcut being changed. The connection thread sends
`watch_settings` on every connection and forwards `Update::Settings`; a
choice is a `write_setting` and Reset a `reset_setting`, whose replies come
back as `Update::SettingOutcome`, numbered apart from commands. As with
rows, the selection moves only when the daemon's settings arrive, and one
write is in flight at a time. Closing the main window closes it too. The dev
automation surface records the main window's elements only, so it cannot
drive the settings window yet; nor does it see what gpui-component draws in
its dialog layer (the delete dialog's buttons), which it reaches with the
keyboard instead.

Nothing is queued while disconnected. If the view-model knows it is not
connected, it does not send and the composer keeps the text; the status line
says "command not sent: not connected to oneiricd". If the connection drops
between the hand-over and the socket (the connection thread is connecting,
waiting to retry, or the send fails), the outcome is `not sent`. If the
command was sent but the connection was lost before the reply (a half-dead
socket), the outcome is `unknown` and the status line says "command may not
have been sent". A daemon that accepts the connection but does not finish
the handshake within 5 s (`CONNECT_TIMEOUT`) counts as a failed attempt:
the status line says "Disconnected: oneiricd did not answer within 5 s"
and the connection thread retries as usual. Such a command is not retried;
the daemon's log is the source of truth: if it committed the command, its
row arrives when the connection resumes.

`crates/oneiric/tests/it/click_through.rs` drives exactly this path: a GPUI
test window with the real root view and connection thread against an
in-process daemon, clicking elements found by their debug selectors.

Logs: `oneiric::logging` installs a `tracing-subscriber` (env-filter,
`RUST_LOG`, default `info`; `oneiric-dev` also quiets rmcp's per-request
records) that also takes GPUI's `log` records, so errors
from `detach_and_log_err` are not lost. Debug builds log to stderr. Release
builds are Windows GUI-subsystem programs (no console window) and log to
`%LOCALAPPDATA%\oneiric\logs\oneiric.log` (macOS
`~/Library/Logs/oneiric/`, elsewhere `$XDG_STATE_HOME/oneiric/`), keeping
the previous run's log as `oneiric.old.log`.

## Test support

Test helpers that tests in several crates share live behind a feature named
`test-support`, enabled only from `[dev-dependencies]` (the Cargo and Zed
idiom; release builds never include them):
`oneiric_server::test_support::TestDaemon` runs the engine and server
in-process, wired as `oneiricd` wires them, and can restart or wipe its
log (shutting its engine down first); `oneiric_ui::test_support` puts a
workspace in a GPUI test window and records its events; `oneiric::test_support` opens the whole app against an
in-process daemon. A test that starts a daemon still belongs in a crate's
`tests/` (clippy's `disallowed-types` lists `TestDaemon` and
`oneiric::test_support::Daemon`). The outbox and the effect worker are
tested on the real effect (`Effect::RunTurn`) with a fake executor; the
temporary test-only probe effect that stood in for it is gone (ADR 0009).

## Resume

Every event log has a `log_id`, assigned when the database is created. A
client sends the `log_id` and the last `seq` it saw in `hello`. A client
that starts fresh (`resume_after: 0`) gets a snapshot of every project and
thread (`snapshot`, stamped with the latest `seq`). A client that resumes
gets each project and thread that changed after its `seq`, once, as it is
now, in the order of the event that last changed it (`project_upserted`,
`thread_upserted`, or `project_removed`, `thread_removed` for one deleted
since), or the snapshot when as many changed as there are, so a
resume never costs more than a fresh start. The snapshot also comes when a
project the client has never seen changed again after it was created: in
order of last change it would arrive after its threads or after newer
projects. Then each comes as it changes. Rows never go back in `seq`, so
a client that keeps the highest `seq` it received can always resume from
it. The engine subscribes to live changes before it catches a client up,
on its own thread so the catch-up matches the projection, and skips live
changes the catch-up covered; a lagging connection catches up the same
way. All of
this is the engine's resume stream (`EngineHandle::open_stream`); the
server only turns what it yields into frames. A server shut down with
`serve_until` (the test daemon's restart and wipe) closes every
connection, and clients reconnect and resume.

Threads are most recently changed first, and a client moves each upserted
thread to the top; projects keep creation order, and a new one goes last.
Catch-up sends rows oldest change first, so a resumed client ends with
exactly the order a fresh client gets, and a thread's project always
arrives before the thread. A client that asks for live changes only
(`resume_after: null`) gets no rows from before it connected, so a thread
may name a project it never got.

The server trusts a resume point only if it names its own log and does not run
past the end of it. Otherwise (the state directory was wiped, the last commits
were lost, or the client last talked to another daemon) `welcome.reset` is
true and a snapshot follows; the client discards what it had.
No `resume_after` means live changes only. `welcome` also names the
daemon's machine and user (`WireMachine`), so a client can say which daemon
it is connected to.

The snapshot has no cursor: a row is about 100 bytes, so even 10,000
threads are a 1 MB snapshot. Transcripts will be paged instead (see below).

## Settings

The daemon's settings live in `settings.json` (JSONC) in its config
directory (`--config-dir`: `%APPDATA%\oneiric` when installed, `.dev` in a
development build); see `docs/adr/0006-settings.md`. Only the daemon reads
it. `oneiric_settings::Watched` reads it at start and again after each
change; a file that does not parse keeps the last good settings, and a bad
value falls back to its default alone. A `settings.json` that is a
symbolic link (into a dotfiles repository) is followed: writes replace the
file it names, so the link stays a link, and that file's folder is watched
too. Each problem is logged, and the log
level (`log.level`, unless `RUST_LOG` is set) follows the file live; at
`debug` and `trace` the libraries oneiricd uses still log `info` at most.

The file's `projects` key holds what projects override, by folder
(`docs/adr/0028-project-settings.md`): settings whose schema carries
`x-oneiric-project`. `oneiric_settings` lays each entry over the user's
settings as it reads the file (`Loaded::settings_for`), and whatever runs
in a thread asks for those of the thread's project. Problems with an entry
are that project's, and logged (`overrides::report`) only if there is such
a project. The desktop's workspace likewise goes by the thread's project
(`view_model::workspace::settings`) for the pickers' defaults, the
auto-resume menu and the commit guard.

A client that sends `watch_settings` gets a `settings` message (the
settings, the file's `version`, every setting's `status`, the problems
about the whole file, and the settings and statuses of each project, already
put together) at once, after every change, and when a project is added or
removed; clients that do not ask get none. A setting's status says whether the file sets it, what could
not be used for it (the daemon decides which setting a problem concerns,
not the client), and what outranks the file for it: `oneiricd` reports
`RUST_LOG` as overriding `log.level` (`DaemonSettings::overridden`).
`reset_setting` removes one setting from the file (and a group it leaves
empty), so it has its default. With a `project_id`, it and `write_setting`
change the project's override instead. `write_setting` sets one setting by its
dotted key, if the file is still at the `version` the client names (a
SHA-256 of the file's bytes, empty when there is none; clients treat it
as opaque): the daemon edits the file through a concrete syntax tree, so
comments, order and formatting stay as they were, writes it atomically,
and replies `accepted`, `conflict` (the file is no longer at that
version), `rejected` (unknown key, a value the setting cannot take, a
file that must be fixed by hand) or `failed` (IO). A watching client gets
the settings a write left before its reply. Writes run one at a time
(`oneiric_settings::SettingsWriter`). Which keys are settings comes from
the schema: each property with an `x-oneiric-scope` is one, whatever its
value's shape, and any other is a group of them. The types live in
`oneiric_protocol::settings`. At start `oneiricd` writes their JSON Schema
to `settings.schema.json` next to `settings.json`, and a `settings.json`
the daemon creates begins with `"$schema": "./settings.schema.json"`, so
editors complete, check and explain the file. The schema, with each
setting's `x-oneiric-scope` (`machine` or `user`), is snapshot-tested like
the protocol's.

The desktop app's client preferences are not settings (ADR 0006:
appearance belongs to the client). One is the theme: the
settings window's Appearance section chooses one of the bundled themes (the
design canvas's palettes, all in `assets/themes/oneiric.json`), which
`oneiric_ui::theme::set_theme` applies to every window at once. The others
come in groups (`view_model::preferences::PreferenceGroup`): a struct with
its defaults, and a row per field that says how the settings window shows
it. They are the terminal's (`terminal.*`, ADR 0027), the title bar's
(`titleBar.*`) and the git panel's (`gitPanel.*`), both on the Window &
Layout page, and which notifications are shown (`notifications.*`), on the
General page. Views read a group in effect with
`oneiric_ui::preferences::preferences`, and `set_preferences` applies one to
every window. The app keeps what is not at its default in `desktop.json` in the per-user config directory that stays on
the machine (`oneiric_install::default_local_config_dir`:
`%LOCALAPPDATA%\oneiric` when installed, `.dev` in a development build),
not with `settings.json`, which may roam. Only the app reads and writes that
file; one that does not parse is left for the person to fix, never
overwritten. A save still running when the app
quits, or when its window closes first, is waited for.

Shortcuts are one too (ADR 0029). `view_model::keymap::COMMANDS` is the only
place they are written: each command's id (its GPUI action's name), title,
group, contexts and default keys. A `Keymap` is those defaults with the
user's changes over them; `oneiric_ui::keymap::set` puts one in effect in
every window, replacing the app's own bindings and leaving
gpui-component's, and `keymap::label` is what a key cap shows. The Keymap
section lists the commands by group (`views::settings::keymap`); a click on
a key cap takes the next keys pressed (`view_model::keymap::recording`,
which refuses some and asks about those in use), and the search finds a
command by its name or its keys. `AppView` keeps the changes in
`keymap.json` beside `desktop.json` (`oneiric::keymap_file`): Zed's format,
changed line by line so that hand edits and comments stay, not written when
someone else changed it, and read again when a window is activated.

## Notifications

The desktop app tells the user about threads with the system's own
notifications (`docs/adr/0033-notifications.md`). The daemon says what there
is to tell on each thread's row: `approvals`, and `ended_turn`, the number of
its last turn if that ended by itself (`Thread::ended_turn` in the core: not
one the user stopped, nor one a queued message follows).
`view_model::notifications` works out what of a row is new, whether to tell
it here (the user's preferences, and the thread they are looking at) and when
a notification is no longer true. `AppView` hands it every row and snapshot
after the workspace has them, and `oneiric::notify` does what it says, with
one notification per thread. On macOS, and in tests, that is through GPUI
(`show_system_notification`).

On Windows `notify::toasts` posts toasts itself, on a thread of its own, so
that they stay in the notification center, play their sound as Windows sees
fit, and can be clicked after the app has quit:

```
click → Windows opens oneiric://127.0.0.1:7878/thread/42
      → oneiric-launcher --open <link> → oneiric --open <link>
      → link::follow ─ an app runs on that daemon: handover (named pipe) → it opens the thread
                     └ none does: this one starts, and opens it once the daemon has sent its threads
```

An app takes the links from before it has a window (`handover::Links`), so
two clicks in a row start one app. `--open` is followed before the log is
opened, as each start begins a new log and the running app is writing its
own.

Windows shows them for the app's identity (`notify::APP_ID`), which the
installer's shortcut has too. The app registers it and its links at each
start; a development build has its own of both.

## Pull requests

Each thread's pull request shows on its sidebar row ("#131", "CI
failing", "#126" in the merged tone), and `gh`'s setup under the settings
window's Source Control section, as a source control provider (ADR 0020). It is
observed, like the git status, by one monitor for the whole daemon
(`oneiric-server`'s `github`), since one query covers every thread and
all of them share the user's 5,000 GraphQL points an hour.

- **Cadence.** Only while some client watches (`watch_github`): a round
  when the first does, then every minute, and at once on
  `refresh_pull_requests` (for a client's refresh; the desktop app sends
  none yet) or `check_providers` (Check again); never two at once.
- **A round.** `gh` is checked (found on `PATH`, `gh --version`, `gh auth
  status --json hosts`) on the first round, when asked, after a failed
  query, and every round while it is missing or not signed in. Signed in, the monitor asks the engine for the working
  folder of every shown thread in a project
  (`EngineHandle::project_folders`), reads each distinct folder's push
  target through `oneiric-git` (two git calls), keeps those on
  github.com, and asks `oneiric-github` for every distinct branch in one
  query (`gh api graphql`, a field per repository and branch, values as
  variables, at most 50 branches a query).
- **Git.** The user's `git` is checked whenever `gh` is (found on `PATH`
  through `oneiric-git`, `git --version`), for the same section.
- **Wire.** `github`: the `gh` check, the `git` check, each thread's pull request (number,
  title, URL, state, review decision, checks, base and head branch), when
  they were read, and why the last read failed (they are kept, stale).
  Sent at once and on every change; the desktop app's connection thread
  watches it on every connection and gives it to the workspace and the
  settings window. `TestDaemon::start_with_github` reads a `FakeGh`
  every 200 ms, so no test runs the real `gh` or calls GitHub.

### Open items

At the sidebar's foot, under a line that is dragged to resize it, are the
open pull requests and issues of the project shown (ADR 0032):

- **Which.** Those of the GitHub repository the project's `origin` points
  at: the selected thread's project, or a draft's. None, no list.
- **Pages.** `watch_open_items { project_id }` starts a follower on the
  connection (`oneiric-server`'s `open_items`), which reads the ten newest
  of each kind in one query and keeps GitHub's cursors; "Show more" sends
  `read_more_open_items { project_id, kind }`, which reads the next ten.
- **Refreshes.** Every minute, on `refresh_pull_requests` and after an
  action on a pull request: as many as are listed, at most a hundred of
  each; older ones stay as they were read. The connection keeps each
  project's, so going back to one goes on from there.
- **Wire.** `open_items { project_id, items }`: the whole list as far as it
  was read, how many are open in all, whether there are more and whether
  they are being read. `oneiric_ui::view_model::open_items` keeps it by
  project and lays it out as rows; a pull request opens in the Pull
  requests panel, an issue on its page.

### The Pull requests panel

The right pane's third panel lists the selected thread's pull requests,
those opened from the branches it works on, by state (open, closed,
merged), and opens one as GitHub's page shows it, with a comment box and
the merge button at its foot (ADR 0023). It is read on demand for the one
connection that shows it, not by the monitor:

- **Which.** For a thread with its own worktree, every branch that
  worktree has had checked out, from its own `HEAD` log
  (`oneiric-git`'s `worktree_push_targets`); for one in its project's
  folder, which others share, the branch checked out.
- **Following.** `watch_pull_requests { thread_id, number }` starts a
  follower task on the connection (`oneiric-server`'s `pull_requests`);
  another thread replaces it, a new `number` only adds that pull
  request's read, `null` stops it. The desktop app follows only while
  the panel shows (`WorkspaceModel::follow_pull_requests`). One opened
  from the sidebar's open items says `of_origin`: its number is of the
  repository `origin` points at, not of the one the branches go to.
- **Reads.** At once, every minute, on `refresh_pull_requests` and after
  an action: the thread's branches, then
  `oneiric_github::thread_pull_requests`, then, with a number,
  `pull_request_overview` (one point, and two), which also works out its
  stack and whether it can be merged. A failed read keeps what came
  before, with the reason.
- **Diffs.** With `changes` in `watch_pull_requests` (the Changes tab
  shows), also `pull_request_changes`, from the REST API: once, and again
  when its commits or its base branch's change or on
  `refresh_pull_requests`.
- **Acting.** `act_on_pull_request { request_id, thread_id, repository,
  number, action }` comments on it, edits it, reviews it, closes it, merges
  it or turns auto-merge on or off, through `gh` in a task that outlives the
  connection (files marked as viewed one after another, in order). Replied
  to as a command is; not logged.
  `read_pull_request_options` answers with what one of its details can be
  set to.
- **Wire.** `pull_requests { thread_id, list }` and `pull_request
  { thread_id, number, view }`, to that connection only.
  `oneiric_ui::view_model::pull_request_panel` words them and keeps what
  this window is doing to a pull request and what is being written; its
  `changes` lays out the diffs and the review, its `editing` what is written
  in place and the details' lists;
  the view draws the list virtualized and the overview, diffs included, in
  a GPUI `list`, laid out again only when the panel's revision changes,
  the description and comments through gpui-component's Markdown view.

## Plan usage

The status bar's usage meter shows how much of the Claude plan is used.
The daemon works all of it out and sends it as data (`WireUsage`): which
windows, their labels (`Session`, `Weekly`, `Weekly · Opus`, a model's
own name) and order (the headline first), each one's share and reset, and
the plan's name. The client only draws it and words the times against its
own clock.

- **Source.** `oneiric-provider-claude`'s `ClaudeUsage` finds `claude`
  again (it may be installed or updated while the daemon runs) and runs the
  usage probe in the home folder: a session with no prompt, `initialize`,
  `get_usage` (no model request is made), shut down. `PlanUsage::from_usage`
  turns the answer into what is shown. No `claude`, only a `.cmd` launcher,
  or one older than the tested range means no usage (`available: false`);
  a newer one is used, with a warning in the log.
- **Cadence.** `monitor_usage` reads it when the first client watches,
  then every five minutes (Zed's interval) while any client watches, never
  with none watching, and never twice at once. A client that comes back
  within five minutes of the last read gets that value and waits for the
  next.
- **Failure.** A read that fails keeps the last value, marked `stale`
  (with the time it was read); with no read ever succeeding it is
  `available: false`.
- **Not in the log.** Usage is one value per provider, replaced whole,
  read again after a restart, and no decision reads it, so it is not an
  event: like the settings, it is served to the clients that ask. The
  monitor holds it in a `tokio::sync::watch` channel
  (`oneiric_provider_claude::UsageFeed`), which `oneiric-server` maps onto
  the wire.
- **Wire.** A client sends `watch_usage` and gets a `usage` message at once
  (if it has been read) and on every change. The desktop app's connection
  thread watches it on every connection and forwards `Update::Usage` to the
  workspace; losing the connection drops it, so the meter hides until the
  next daemon sends its own. `TestDaemon` reads it from a `FakeUsage`
  (re-read every 50 ms), so no test runs the real `claude`.

Live `rate_limit_event`s from running turns will feed the same monitor
when turns arrive.

## Provider setup

Whether oneiric can run a provider is worked out by the daemon and sent
as data (ADR 0010), like the plan usage.

- **Settings.** Each provider has its own group, `providers.<id>`. Today
  there is `providers.claude.path` (machine): the native `claude` to run;
  unset, the daemon looks on `PATH`, then in `~/.local/bin`.
  `DaemonSettings::claude_config` follows the user's settings into a
  `tokio::sync::watch` of `oneiric_provider_claude::ClaudeConfig`, which
  the run's launcher (`UsersClaude`, for the path), the usage probe (`ClaudeUsage`) and
  the status check read at each start, so a new path applies to the next
  start.
- **Check.** `oneiric_provider_claude::check_claude` finds `claude` (and
  how: the setting, `PATH` or `~/.local/bin`; a `.cmd` launcher or a
  relative path is refused), reads its version against the tested range,
  and, for a version it runs, starts it in the home folder with the usage
  probe's flags (no hooks, no MCP servers, no transcript) and sends
  `initialize` alone: `account.apiProvider` other than `firstParty` is a
  platform (`bedrock` → "Amazon Bedrock"), else `subscriptionType` is the
  plan, else "no plan reported". No credentials or account files are read.
- **Cadence.** `monitor_status` checks when the first client watches and
  no check has run for the settings in effect, when the settings change
  while someone watches, and when a client sends `check_providers`; never
  on a timer and never twice at once. A check in progress is reported
  (`checking: true`) with the last result kept.
- **Wire.** A client sends `watch_providers` and gets a `providers`
  message at once and on every change: the providers the daemon has, in
  order, each a `WireProviderStatus` (the program, missing or found with
  its version, and the sign-in), as one list that replaces the last. The
  daemon decides which providers there are; clients keep no list of their
  own. The desktop app's connection thread watches it on every connection
  and forwards `Update::Providers` to the settings model; `TestDaemon` reads it
  from a `FakeStatus`, so no test runs the real `claude`.

## Local only, for now

`oneiricd` binds to 127.0.0.1, and that alone does not keep web pages out:
browsers let any site open a WebSocket to loopback, and DNS rebinding arrives
with a foreign `Host`. So the server refuses (403) every upgrade that carries
an `Origin` header or a non-loopback `Host`. Real clients (the desktop app,
tests) send neither. The rule lives in `oneiric-loopback` so every HTTP
surface (also the automation server below) applies the same one.

## Automation surface (dev builds only)

So a coding agent can see and drive the real app, the dev-only crate
`oneiric-automation` builds `oneiric-dev`: the same app as `oneiric` (both
call `oneiric::run`; the dev binary passes a hook that starts the server once
the window exists). `just dev` runs it; it serves an MCP server (official Rust SDK `rmcp`, streamable HTTP, stateless, JSON
responses) at `http://127.0.0.1:7879/mcp` (`--automation-port` overrides the
port). `.mcp.json` registers it for Claude Code; it exists only while the app
runs.

| Tool | Does |
|---|---|
| `screenshot` | `Window::render_to_image` of the live window after two fresh frames; saves `.dev/shots/<name>.png`, returns path, size (device pixels), `scale_factor` and image |
| `list_elements` | Redraws, then lists the tagged elements of that frame: selector, role (AccessKit's, in snake_case: `button`, `text_input`, `list_item`, `status`), label, visible bounds (logical px), `scale_factor` |
| `click` | Redraws, then mouse move, down and up at the centre of an element's visible part, by selector |
| `hover` | Redraws, then a mouse move to the centre of an element's visible part, left there so hover styles and tooltips show (a click hides a tooltip) |
| `type_text` | One keystroke per character into the focused element (newline = Enter); at most 1000 characters per call |
| `press_keys` | Keystrokes in GPUI notation (`enter`, `ctrl-a backspace`) |
| `state` | The workspace's view-model as JSON: connection, status line, projects, threads, selection, sidebar rows, the rename in progress, composer |

Input is real: `oneiric_automation::driver` calls `Window::dispatch_event` and
`Window::dispatch_keystroke`, the entry points platform input uses, so hit
testing, hover, focus and key bindings apply. Like platform input, each
event (every keystroke, and the move, down and up of a click) is its own App
update, so effects flush in between: typing `abc\ndef` submits `abc` and
then types `def` into the cleared composer.

Views give every actionable element a `Tag` (selector, AccessKit role,
label) with `oneiric_ui::elements::Accessible::tagged`, the one place that
applies it. The element itself gets GPUI's accessibility attributes: the
selector as accessibility id (UIA `AutomationId` on Windows), the role and
the label, so screen readers and UI Automation see what the driver sees. A
wrapper sets the debug selector (for tests) and, only if a layout observer
is installed (`elements::LayoutObserver`, at most one per process), reports
the tag and the visible bounds (layout bounds clipped to the content mask,
so a row half scrolled out of a list is clicked in its visible half) each
frame. The driver installs `oneiric_automation::registry`, the
`ElementRegistry` global, as that observer before the first frame it reads.
The shipped app installs none, so tagging and the root view's
`elements::frame_root` attach nothing there. The observer is needed because
GPUI exposes debug bounds only to test contexts and builds the
accessibility tree only while assistive technology is connected (reading
that tree over UI Automation was tried: it works, but its bounds are not
clipped and each platform needs its own client).

Coordinates: element bounds and click points are logical window pixels;
screenshots are device pixels. Both tools report `scale_factor`; at 125 %
a 960×640 window gives a 1200×800 screenshot, so a screenshot pixel is
`bounds * scale_factor`.

Layout is never stale: `click` and `list_elements` ask the window to redraw
and use the elements of that new frame. A minimised window draws no
frames, so they (and `screenshot`) fail at once with "the window is
minimised or hidden" instead of acting on the last painted layout; restore
the window and retry. `state`, `type_text` and `press_keys` do not depend on
layout and still work while minimised (keys go to the focused element).

Timeouts: tool calls cross to the GPUI main thread over a channel and are
handled one at a time; the server runs on its own thread. A call the window
does not take within 10 s fails with "the window is busy or not drawing, so
the action was not performed", and it is not performed later: the main
thread claims each request before acting and skips any its caller has given
up on. Once claimed, an action may run up to 60 s more (typing 1000
characters takes a few seconds in a debug build). Text over the limit is
refused at once, before it is queued.

Security rules:

- It lives in `oneiric-automation`, which nothing that ships depends on:
  `oneiric` cannot (Cargo rejects the dependency cycle, as
  `oneiric-automation` depends on `oneiric`), and `cargo deny` keeps `rmcp`
  inside it.
  In builds without debug assertions the crate is empty and `oneiric-dev`
  refuses to run.
- Binds 127.0.0.1 only, and refuses (403) any request with an `Origin`
  header or a non-loopback `Host` (`oneiric-loopback`, as `oneiricd`);
  rmcp's own Origin validation is enabled as well.
- No auth: anything local that can reach the port can drive the window and
  read what it shows. It is for dev builds against `.dev` state only.
- No auth the other way either: `.mcp.json` points agents at
  `127.0.0.1:7879` and trusts whatever answers there. When the app is not
  running, any local process can bind that port and feed made-up tool
  output (text and images) into the agent's context. Per-install tokens,
  planned with daemon pairing, will close this; until then treat the
  surface's output like any other untrusted local input.
- Screenshot names are restricted to `[A-Za-z0-9_-]{1,64}`, so files land
  only in `.dev/shots/`.
- It needs GPUI's `test-support` (for `render_to_image`), which this
  dev-only crate enables on its own `gpui` dependency; `oneiric-ui` has no
  capture feature, and a build of `oneiric` alone stays without it.

## Updates

Design and trust model: `docs/adr/0004-self-built-updater.md`; releasing:
`docs/RELEASING.md`. A per-user install keeps each version side by side:

```
%LOCALAPPDATA%\Programs\oneiric\
  oneiric-launcher.exe   shortcuts start this; it runs the current version's app
  version.json           {"current": "0.2.0", "previous": "0.1.0"}
  versions\<version>\    oneiric.exe, oneiricd.exe, oneiric-updater.exe
  updates\               install id, update.lock, download.lock, staged.json, snapshots, pending/last update records

%LOCALAPPDATA%\oneiric\state\   an installed daemon's state (kept on uninstall)
  state.sqlite           the event log; state.sqlite.lock is held by the running daemon
  state.sqlite.updating  the update fence (update id, run token, install root): present from before an update's snapshot until its outcome is recorded
```

1. **Check**: fetch `manifest-<channel>.json` and its `.minisig` from the
   latest GitHub release; verify against the key compiled in from
   `ONEIRIC_UPDATE_PUBLIC_KEY`; refuse expired, downgrading, wrong-channel or
   too-old cases; apply the rollout fraction (`oneiric_update::check`).
2. **Stage**: download the zip, check size and SHA-256 from the signed
   manifest while streaming, unpack into a staging directory (capped in
   size), check it holds every program, then rename it to
   `versions\<new>\`. The running version, the previous one and the target
   of an update in flight are never touched. Pruning, after `activate` or a
   commit, removes only versions older than the current one, other than the
   previous one and any the pending update names, so a staged version
   survives until it is applied. `staged.json` records the archive it came
   from, so the hourly check does not download it again.
3. **Apply** (`oneiric-updater apply`, out of process, holding
   `updates\update.lock`): record the pending update with a fresh run
   token, wait for the old daemon's PID to exit, take the database lock (the
   proof no daemon uses the state), fence the state for this run (refusing
   another update's pending fence, lifting one nobody owns), check free
   space, snapshot SQLite, start `oneiricd --trial-dir --update-id --run` with no
   inherited handles and out of the caller's job object (inside it, with a
   warning, if the job forbids breakaway), which takes the lock, migrates, probes an append,
   loads the whole log into its engine, binds, writes `ready.json` (within
   60 s plus 1 s per MiB of database) and serves no one until the updater
   writes `commit` (holding the run token) after switching `version.json`.
   A failure before the snapshot exists aborts with nothing changed; a
   later one kills the trial, takes the lock, and, if the fence is still
   this run's, restores the snapshot, records the rollback as final, lifts
   the fence, and starts the old version (if the fence went away while it
   waited, it keeps the database and records the update as abandoned).
   Anything that cannot be finished stays pending, and `oneiric-updater
   recover` finishes it the same way (or, with `--abandon`, gives it up
   keeping the database), first waiting for a trial still running for as
   long as one can live on that database (at least 15 minutes); it also
   lifts a fence no update owns. A fence is
   owned while the install root that set it has its run pending, so two
   install roots on one state never lift each other's live fence.

Each step is an `oneiric-updater` subcommand, which the daemon runs (ADR
0030; `oneiric_server::updates`):

```
oneiricd 0.1.0                          oneiric-updater
  10 s after start, every hour,   ──►   0.1.0: status, check, stage   (--json)
  or check_for_updates            ◄──   up to date / staged 0.2.0 / why not
  → clients: update { ready 0.2.0 }
  install_update { ask }
    threads working → update_would_interrupt { threads }
    else: installing              ──►   0.2.0: apply --wait-pid --report FILE
                                  ◄──   FILE: recorded (pending.json is durable)
  accepted; stops as for Ctrl+C         waits for the PID, snapshot, trial, ...
                                        commit → oneiricd 0.2.0 serves
                                        or roll back → oneiricd 0.1.0 serves
```

- **State.** One `WireUpdate` in a `tokio::sync::watch`, sent to clients that
  `watch_updates`; the last word before the daemon closes its connections is
  `installing`. After a rollback the daemon that comes back reads
  `last-update.json` through `status` and says `install_failed`.
- **The app** shows it on the settings' General page
  (`view_model::updates::card`), and in the main window follows an update the
  user started (`view_model::updates::UpdateNews`). While one is under way,
  `AppView` looks at the install's `version.json` whenever its connection
  changes and, once that names another version, starts the launcher and quits
  (`oneiric::relaunch`). What the user wrote and has not sent
  (`view_model::unsent::Unsent`) goes along in `unsent-<pid>.json`, which the
  next window puts back after its first snapshot (`oneiric::unsent`).
- **At start.** A daemon refused by a fence has the updater `recover`, then
  takes the state, or starts the version that turned out current in its place
  (`recover_at_start`).
- **Tests.** `TestDaemon` has no updates unless started with a `FakeUpdater`;
  `tests/it/self_update.rs` runs the real daemon and updater against a signed
  release on a local server.

## Not built yet

Pairing, per-install tokens and scoped auth (the daemon must stay on 127.0.0.1
until they exist),
seeing and removing the rules "always allow" had Claude save, purging a
deleted thread's transcript and the images pasted in it,
persisted projections, git beyond a thread's worktree, status, commit,
push and pull, showing its pull request and the Pull requests panel
(opening pull requests, staging by line, the working tree's diffs), and
auto-starting the daemon from the desktop app.
