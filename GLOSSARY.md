# Glossary

- **Daemon (`oneiricd`)**: the process that owns all execution and state.
- **Client**: anything that speaks the protocol to the daemon (desktop app, iOS
  app, tests). Clients render data; they do not decide.
- **Project**: a folder on the daemon's machine that threads work in,
  known by its absolute root path; one project per folder.
- **Thread**: one conversation with a coding agent, with its own history. It
  belongs to one project or to none. The user starts it, or an agent
  creates it.
- **Created thread**: a thread an agent created (`create_threads`, ADR
  0026), with a task as its first message. It is a thread like any other:
  its creator is told that it was created, and nothing more.
- **Family (of threads)**: a thread the user started and every thread
  created from it, directly or not: what is counted to ask the user when
  agents create many.
- **Archived**: a project or thread hidden until it is unarchived; nothing
  else about it changes. An archived project hides its threads with it.
  Archiving a thread (or its project) hides it at once and clears its
  queue; a running turn goes on (**finishing**, as the archive says) and
  the thread is fully archived when it ends, unless the turn needs an
  approval nobody can see: then it is stopped.
- **Archive**: the desktop sidebar's list of what is archived, shown in
  place of the projects while the clock in its footer is on.
- **Deleted**: a project or thread that is gone for good: no client shows
  it and its id is never used again. Deleting a project deletes its threads;
  its folder stays. A deleted thread's transcript stays in the event log,
  where no client can reach it, until ADR 0007's purge exists (decided,
  ADR 0011).
- **Terminal**: a program on a pseudo-terminal in a thread's folder, with
  its screen and scrollback, owned by the daemon and drawn by clients (ADR
  0027): a shell, or a command that stays to be read once it ends. Not in
  the event log; kept in the state directory to show again after a
  restart.
- **Block (terminal)**: a command run at a terminal's prompt and what it
  printed, told apart by the marks its shell writes, with its exit code.
- **Terminal thread**: a thread that runs a program (a CLI agent) in a
  terminal instead of turns on a provider. It takes no messages.
- **Script**: a command a project names in its `oneiric.json`, run from the
  terminal panel in a terminal of its own.
- **Excerpt**: a block's output, or a selection, that goes along with the
  next message to the agent.
- **Turn**: one prompt to a provider and everything it produces until it
  ends. A thread runs one at a time, numbered from 1; a message starts
  one, and the provider can start one itself (going on with a background
  task). The log keeps the message, each finished piece of what it showed
  (its transcript), the outcome, the final reply and the usage; what
  streams while a piece is unfinished is not kept.
- **Transcript**: what a thread's turns showed, kept for clients to show
  the conversation (ADR 0011). Read a page of whole turns at a time,
  newest first, and followed live while a client watches the thread.
- **Transcript item**: one finished piece of a turn, as the executor
  records it (`TranscriptRecorded`): a reply's text, a thought, a tool
  call, its result, a task starting or ending. A subagent's items belong
  to its tool call (`parent`), apart from the thread's own conversation.
- **Entry**: one thing a turn's transcript shows, folded from its events
  (`TurnTranscript`): a tool call with its result, an approval with its
  answer, a usage-limit wait, a reply's text. Its index in its turn never
  changes, so a live change names the one entry it touched.
- **Streaming (transcript)**: the reply or thought an agent is writing, as
  far as it has got; sent to watching clients and never kept, since the
  finished piece replaces it.
- **Task**: work an agent runs apart from its turn's own steps: a subagent,
  a workflow, or a command run in the background. A background task can end
  after its turn, and the provider may go on with what it found in a turn
  of its own. One can be stopped alone (`Effect::StopTask`): it ends once
  the provider says so (until then the desktop says **stopping**), and the
  turn goes on. The daemon works out how each stands: running, ended
  (completed, stopped, failed), or **lost** when its provider process cannot
  be running any more (shown as stopped).
- **Subagent**: an agent the thread's agent starts to do part of a turn,
  which reports back to it (a **created thread** does not)
  (Claude's Agent tool), in the foreground or the background. Its own
  replies and tool calls are its **conversation**, kept apart from the
  thread's (ADR 0011).
- **Workflow (Claude's)**: a task that runs a script which starts agents of
  its own, in the background, with a name. Its agents are no tasks and have
  no conversation here; one that asks for an approval is named by its label.
- **Background task**: a task that runs in the background, so its turn
  may end first; here mostly a **background command** (Bash with
  `run_in_background`), which shows only its status.
- **Subagents pane**: the desktop's right pane while its status bar button
  shows it, or a subagent's row in the conversation opens it there: the
  selected thread's tasks, running first, and a subagent opened to its
  conversation.
- **Turn outcome**: how a turn ended: completed, interrupted (the user
  stopped it, or the daemon stopped or died while it ran), usage-limited (a plan's limit stopped it)
  or failed (the provider reported an error, could not start, or exited).
- **Retry**: sending a turn's message again, as a new turn (or queued,
  while a turn runs), named by the turn's number; the daemon looks the
  message up. A turn that failed, or that the daemon's stop cut off,
  offers it once, while it has a message.
- **Queue**: a thread's messages sent while a turn ran, waiting to be
  sent: the first goes when a turn completes. Kept by the daemon, in the
  log. **Paused**: a queue that waits for the user, after a turn that did
  not complete or a stop; sending a message resumes it.
- **Send now (steering)**: sending a queued message at once: the running
  turn is stopped, and that message goes as soon as it has ended.
- **Thread status**: what a thread is doing, from its current turn: idle,
  running, or waiting for a usage limit (a turn the provider holds until
  the plan's limit resets, then goes on with). While no turn runs, it says
  how the last one ended if that needs the user, until the next turn
  starts: failed, or usage-limited (with when the limit resets). A
  running turn needing approval (an approval waits for the user's answer)
  outranks waiting for a usage limit, which ends by itself.
- **Usage wait**: a running turn the provider holds until the plan's
  usage limit resets, then goes on with (Claude's own wait, while
  auto-resume is on); the thread's status is waiting for a usage limit,
  with when it resets. The first reply after it ends it. A daemon that
  stops during one leaves the turn running, and the next start takes it
  up again (ADR 0012).
- **Auto-resume**: whether a turn a usage limit stops waits for the reset
  and goes on by itself (a usage wait) or ends usage-limited: the
  thread's own choice (on, off) or, while it has none, its project's setting
  `providers.claude.autoResume`, on by default. After a restart, a usage
  wait is taken up again only within a day of its reset.
- **Provider**: a coding agent backend (Claude Code, Codex, an ACP agent).
- **Adapter**: code that maps one provider's protocol onto canonical provider events.
- **Capability**: something a provider can really do (interrupt, approvals,
  resume). Declared, never emulated.
- **Provider session**: the provider's own record of a conversation, known
  by the provider's id for it (Claude's `session_id`). A thread continues
  one provider session at a time; it is not the thread.
- **Working folder**: the folder a thread's provider runs in: its project's
  root, its own worktree, or the user's home folder for a thread in no project.
- **Worktree (thread's)**: a git worktree of a thread's project, made by
  the daemon outside the repository when the thread asks for one (ADR
  0014), on a branch of its own (`oneiric/thread-<id>`, or named after an
  issue) or on an existing branch it checks out (ADR 0022). Being made,
  ready (its working folder from then on) or failed. Opt-in per thread;
  the project remembers its last thread's choice. Deleting the thread
  removes it, uncommitted changes included, and the branch if the thread
  made it; archiving keeps it.
- **Start point**: what a thread's worktree starts from (ADR 0022): the
  current commit, the latest of the default branch or another base branch
  (fetched from `origin`), an existing branch, an open pull request's
  head, or an issue.
- **Default branch**: what `origin/HEAD` names in a repository, else the
  first there is of the fallback (`git.fallbackBranchName`), `main` and
  `master` (ADR 0031).
- **Base branch**: the branch a worktree's new branch starts from; the
  thread never works on it.
- **Seed (thread's)**: what goes before the first message the user sends
  a thread: the issue it started from, read through `gh` (ADR 0022).
- **Attachment**: what goes with a message besides its words: a file or
  folder, an image, or an issue or pull request of the project's repository
  (ADR 0025). Recorded as the user sent it, and read when the message goes
  to the provider.
- **Mention**: a file named in a message's words (`@src/limit.rs`), which
  the agent reads itself.
- **Effort (thread's)**: how hard a thread's model thinks, one of the levels
  the model lists; a thread with none of its own runs the provider's
  default.
- **Model (thread's)**: the model a thread's provider runs, picked in its
  composer by the name the provider lists it under; a thread with none of
  its own follows its project's setting. It changes with the next turn.
- **Git status (thread's)**: what git says of a thread's working folder
  now: its branch, how far it is from its upstream, and each file that
  differs from the last commit (modified, added, deleted, renamed,
  untracked, conflicted) with its line counts. Observed by the daemon and
  sent to the client following the thread, never logged (ADR 0015).
- **Auto fetch** (`git.autoFetch`): the daemon fetching, by itself and
  asking nobody anything, the remotes the git status of a thread depends
  on while a client watches it (ADR 0031). Not a git action.
- **Thread's commits**: the commits a thread's `HEAD` reaches, newest
  first, in two groups: **local** ones no remote-tracking branch has
  (never pushed) and **remote** ones a remote has. Each says who made
  it: Claude (a `Co-Authored-By` trailer names Claude), the user (their
  `user.email`), or someone else. Read with the git status (ADR 0019);
  the desktop app's History tab lists them as Zed's does, and a click
  opens a commit's changes in the Changes tab.
- **`.worktreeinclude`**: a file at a repository's root naming, in
  `.gitignore` syntax, the untracked files a new worktree gets a copy of.
- **Setup script**: the user's command (`git.setupScript`, such as
  `pnpm install`) that the daemon runs in each new worktree once its
  `.worktreeinclude` files are copied in, through the platform's shell,
  before the thread's first turn (ADR 0021). A worktree is then being set
  up; a script that fails leaves it ready with a warning, the setup
  failure, until the thread's next turn, a retry or "Continue without
  setup".
- **Setup steps**: a new worktree's setup as the daemon lists it over the
  thread's composer: making it, copying its `.worktreeinclude` files in,
  and the setup script if there is one, each pending, running, done or
  failed (ADR 0021). A failed step can be retried
  (`retry_worktree_setup`), which runs it again from there.
- **Commit message draft**: a subject and body a small model writes,
  through the user's own `claude`, for everything a thread has changed in
  its working folder (`draft_commit_message`, ADR 0016). A query: it
  commits nothing, and the user edits it before committing.
- **Git button**: the Changes tab's split buttons, as Zed's (ADR 0017):
  the remote button by the branch (Fetch, ↑N Push, ↓N Pull, Publish),
  and Commit ("Commit Tracked" with nothing staged) with Commit & push
  in its menu; and Uncommit on the last commit.
- **Git panel**: in settings and Zed's terms, the review pane's Changes
  and History tabs (`gitPanel.*`).
- **Change source**: whose changes the Changes tab lists, from its mode
  menu (ADR 0018): uncommitted (the working tree), a branch since its
  base ("Since main"), one commit, or one turn.
- **Turn snapshot**: the thread's working tree as a git tree, taken at a
  turn's start and end and kept under the thread's own ref; a turn's
  changes are the difference between them.
- **Staging**: what the Changes tab's checkboxes do, as Zed's: put a
  file's change in git's index, or take it out, for the next commit.
  Observed, not recorded; refused while a turn or git action runs.
- **Git action**: what the git button runs in a thread's working folder:
  commit (what is staged, or every tracked change), commit and push,
  push, pull, fetch, or uncommit (undo the last commit, keeping its
  changes). Logged as
  events, one at a time and never during a turn; shown on the thread's
  row and as one entry in its last turn.
- **Pull request (thread's)**: the open (else newest) pull request of
  the branch a thread's working folder pushes to, as GitHub says through
  the user's own `gh`: number, title, state (open, draft, merged,
  closed), review decision, checks rollup, base branch. Read for every
  shown thread in one batched query by one daemon-wide monitor while
  clients watch, never logged (ADR 0020).
- **Stack**: pull requests based on one another, each merging into the
  branch of the one under it, down to the repository's default branch.
  The open pull request's header shows the one it sits in; the one under
  it merges first (ADR 0023).
- **Pull requests panel**: the right pane's panel listing the selected
  thread's pull requests, those opened from the branches it works on
  (every branch its own worktree has had checked out, else the branch
  checked out in its project's folder), and opening one as GitHub's page
  shows it, to comment on, edit, review, merge or close; read on demand for
  the connection that shows it (ADR 0023).
- **Open items**: the open pull requests and issues of a project's
  repository on GitHub, listed at the foot of the sidebar for the project
  shown. Read a page at a time by GitHub's cursors, for the connection that
  follows the project, never logged (ADR 0032).
- **Review thread**: comments on lines of a pull request's diff, answered
  and resolved as one. **Pending review**: the user's review not yet
  submitted, its comments seen only by them; it lives on GitHub (ADR 0023).
- **Pending request**: something a provider asked during a turn that waits
  for the user's answer: an approval, a question, or a plan to accept. It
  ends when answered, withdrawn by the provider, or when its turn ends
  (the provider finished, failed or exited, or the daemon stopped), which
  cancels it.
- **Approval**: a pending request to allow one tool call (an edit, a
  command), answered allow (this once), deny, or always allow when the
  provider offers it. The thread's row lists
  each with the tool, what it acts on (its subject: a command, a file)
  and what the provider says it does; the desktop shows each as a card
  in the conversation, where the call was made. A request's kind says which answer it takes
  (`RequestKind`): allow or deny, answers, or a plan's approval. Asking to
  create many threads is one too, allowed or denied for all of them.
- **Asker**: the subagent an approval comes from, or a workflow's agent
  (`Asker`), named when the provider said who it is; one it did not say is
  only "a subagent". The thread's own agent asking has none.
- **Question (request)**: a pending request with the provider's
  questions (Claude's `AskUserQuestion`), each with options (one to
  choose, or several to tick) and room for an answer in the user's own
  words. Answered with one answer per question (a skipped one has none);
  the desktop shows it as a card in the conversation, one question at a
  time, and the composer takes an answer of one's own.
- **Plan to accept**: a pending request with the provider's plan
  (Claude's `ExitPlanMode`), shown as a card in the conversation.
  Approved, leaving plan mode in the permission mode chosen (supervised,
  or edits accepted), or sent back: with words, the provider plans on
  with them; without, its turn stops.
- **Always allow**: an approval's answer that allows the call and grants
  what the provider suggests, so the same kind of call stops asking
  (ADR 0013): Claude's rule, which Claude saves in the project's
  `.claude/settings.local.json` (`cargo test` commands), or accepting
  edits, which becomes the thread's own permission mode. Offered only
  when the provider suggests a grant oneiric can word and lets it be
  kept.
- **Permission mode**: a thread's rule for which tool calls need an
  approval. Threads start in the mode the settings choose
  (`providers.claude.permissionMode`), supervised by default (edits and
  commands that are not read-only ask); each provider declares the modes
  it has. **Thread's own mode**: the mode a thread keeps once the user
  picks one in its composer, approves a plan in a mode or always allows
  edits; every later start of its provider sets it instead of the
  setting's.
- **Tested range**: from the oldest to the newest provider version an adapter
  has golden transcripts for. Below it the provider is refused; above it, it
  runs with a warning.
- **Plan usage**: how much of a provider's subscription limits (Claude's
  session and weekly windows) is used and when each resets, as the daemon
  last read it. One value per provider, replaced whole and read again after
  a restart; not an event. Clients that watch it get it over the protocol.
- **Provider setup**: whether oneiric can run a provider, as the daemon
  last checked it: where its program is and how it was found, its version
  against the tested range, and the plan or platform the program reports.
  Checked when first watched, when the provider's settings change, and on
  Check again; one value per provider, not an event.
- **Providers section**: the settings window's section with a card per
  provider the daemon says it has, with its setup and Check again (or,
  without the daemon's list, why there is none), then that provider's
  settings (`providers.<id>.*`). Coding agents only: GitHub is a source
  control provider, shown under Source Control.
- **Source control provider**: a service that hosts repositories and
  their pull requests, reached through the user's own program for it:
  today GitHub, through `gh` (ADR 0020). Not a provider: a provider runs
  agents' turns.
- **Source Control section**: the settings window's section for the
  repositories threads work in (the `git.*` settings), the version control
  the daemon drives (the user's `git`, found and its version) and the
  source control providers (GitHub: `gh` found, its version, signed in as
  whom), each as the daemon last checked it.
- **Command**: a request to change state; may be rejected.
- **Query (request)**: a request a connection answers without changing
  state (reading a transcript page, drafting a commit message); no event,
  no effect, and its answer goes only to the client that asked.
- **Event**: a committed fact; never rejected once stored.
- **Decide**: the pure function from state and command to events.
- **Decision**: what `decide` returns for an accepted command: its events
  and its effects, committed together or not at all.
- **Effect**: a side effect a decision asks for (running an agent, writing
  it a reply), committed with the decision's events and run after the
  commit. What it finds out comes back as commands.
- **Outbox**: the store's table of effects committed and not yet finished.
  An effect leaves it in the transaction that commits its result.
- **Executor**: what runs effects for the engine (`oneiric_engine::Executor`);
  the daemon's is the Claude provider's (`oneiric_server::ClaudeExecutor`),
  plugged in when the engine starts.
- **Run**: a thread's provider process across turns
  (`oneiric_provider_claude::Run`), owned by the effect that started it;
  stopped when idle for a while and reopened with `--resume` on the next
  message.
- **Idle (provider)**: a provider process with no turn and no background
  task running; after `IDLE_STOP_AFTER` it is stopped.
- **Interrupted (effect)**: an effect that ended without its result, because
  the daemon stopped or died while it ran; the engine decides
  `Effect::interrupted()` for it, at the latest when it next starts.
- **Projection**: state derived by applying events in order.
- **Seq**: an event's position in the log, starting at 1.
- **Log id**: identity of one event log, fixed when its database is created. A
  seq means something only together with its log id.
- **Resume**: reconnecting with the log id and last seq seen so the daemon
  sends each project and thread that changed since, once.
- **Reset**: the daemon's answer to a resume point outside its log; the client
  discards its state and receives a snapshot again.
- **Snapshot (protocol) / row**: what the daemon sends clients to show:
  every project and thread (`snapshot`), then each one as it changes
  (`project_upserted`, `thread_upserted`). Clients render rows; they never
  fold events. Not a database snapshot.
- **Replay provider**: a fake provider that plays back a golden transcript;
  for Claude, `oneiric_provider_claude::testing::FakeClaude`, which plays
  the recordings leniently (it answers requests they lack).
- **Golden transcript**: a recorded exchange kept as a test fixture: between
  the daemon and a client, which every client's tests replay, or between a
  provider and its adapter (per provider version), which the replay
  provider plays back.
- **Workspace**: the desktop window's three panes (`WorkspaceView` over
  `WorkspaceModel`): the sidebar of projects and threads, the centre, and
  the right pane, which shows one panel at a time (the review, or the
  subagents).
- **Group**: a project's threads in the sidebar, or the threads in no
  project; it collapses as one.
- **Draft**: a new thread being written in the centre pane for a group,
  not yet sent; what is typed in its composer is the first message.
- **Workspace event**: what the workspace view emits (`WorkspaceEvent`,
  GPUI's `EventEmitter`) instead of talking to the daemon; the root view
  subscribes and forwards `Submit` to its connection thread.
- **Root view (`AppView`)**: the desktop window's top view; owns the
  workspace, the connection's command sender, the subscription and the
  update task.
- **Selector**: the stable name of an element a user can act on
  (`new-thread-button`); tests and the automation surface find elements by
  it, and it is the element's accessibility id (UIA `AutomationId`).
- **Tag**: an element's selector, AccessKit role and label, applied in one
  place (`Accessible::tagged`) to the accessibility tree, the debug selector
  and, when the automation surface has installed it, the element registry.
- **Layout observer**: the one runtime hook a dev tool installs to learn
  where tagged elements were laid out (`oneiric_ui::elements::LayoutObserver`);
  the automation surface's element registry is it, and the shipped app has
  none.
- **Gallery**: the binary that renders one UI component from fixtures, optionally to a PNG.
- **Manifest**: the signed JSON document a release publishes per channel;
  it pins each download by size and SHA-256.
- **Install root**: the per-user folder holding the launcher, `version.json`
  and side-by-side `versions\<version>\` directories.
- **Pointer**: `version.json`, naming the current and previous versions.
- **Staged version**: a verified version unpacked next to the running one,
  not yet current. `updates\staged.json` names it and the archive it came
  from. Clients are told it is **ready**.
- **Hand-over**: the daemon starting the staged version's updater and exiting
  once that has durably recorded the update (`apply --report`; ADR 0030).
- **Trial**: a new daemon started by the updater that reports ready and
  serves no one until the update is committed.
- **Rollback**: restoring the pre-update database snapshot and starting the
  previous version again after a failed trial.
- **Database snapshot**: the copy of the database an update takes before
  its trial, valid only while that update is pending. Not the protocol's
  `snapshot` message.
- **Database lock**: the OS file lock on `state.sqlite.lock`, held by every
  running daemon and by the updater while it snapshots or restores. Holding
  it proves no daemon uses the state.
- **Update fence**: `state.sqlite.updating`, naming an update, its run
  token and the install root that set it, from just before its snapshot
  until its final phase is recorded; only that update's trial may start on
  the state while it exists. It is owned while that root has the run
  pending; a fence nobody owns (or one naming no update, e.g. torn) is
  stale, and `recover`, `activate` and `apply` lift it under the database
  lock.
- **Run token**: a random token each run of an update records; its fence
  and its commit file hold it, so neither the trial (`oneiricd --run`) nor
  `recover` trusts a fence or a commit an earlier run of the same id left
  behind.
- **Abandoned update**: one given up without restoring its snapshot
  (`recover --abandon`, or a state that was no longer fenced for its run
  when the rollback had the database); the database is kept as it was.
- **Custody**: the database lock and the update fence taken together: who
  uses the state now, and who may use it next
  (`oneiric_install::custody`).
- **Admission**: the rule, by role, for whether a process may take custody
  (`custody::admit`): a normal daemon is refused while any fence is up; a
  trial only on a state fenced for its update; the updater waits for the
  lock and checks the fence itself.
- **Download lock**: `updates\download.lock`, held while a release is
  downloaded, so two updaters never write one download. The updater lock is
  taken only to unpack it.
- **Updater lock**: `updates\update.lock`, held by `apply`, `recover`,
  staging and `activate`, so one of them runs at a time per install root.
- **Journal**: an install root's update records (`pending.json`,
  `last-update.json`) and its version pointer, reached for a decision only
  through the updater lock (`oneiric_update::journal::Journal`). It also
  answers whose an update fence is.
- **Settings**: the daemon's configuration: built-in defaults with
  `settings.json` over them. Clients read and change them only through the
  protocol.
- **Layer**: one source of settings, lowest first: built-in defaults, the
  user file, the project's overrides, then overrides from outside the file
  (`RUST_LOG`); later a repository's file, command-line or managed. A higher layer outranks a lower one key
  by key.
- **Effective settings**: what all layers add up to; what the daemon acts
  on. Clients get the settings (defaults and file) and, per setting, what
  outranks the file.
- **Scope**: where a setting belongs, `machine` or `user`
  (`x-oneiric-scope` in the settings schema).
- **Override (project's)**: a value `settings.json` gives a setting for one
  project, under `projects` by the project's folder (ADR 0028). It wins over
  the user's setting in that project's threads. Only settings marked
  `x-oneiric-project` have one; `terminal.env` alone is merged with the
  user's, by variable.
- **Project's settings**: what applies in a project's threads: the user's
  settings with the project's overrides. The daemon puts them together and
  sends them.
- **Settings scope (window's)**: whom the settings window shows and changes
  settings for: all projects (the user's own settings) or one project.
- **Machine setting**: a setting whose scope is `machine`: it belongs to
  one daemon's machine (a binary path, environment variables) and never
  leaves it.
- **User setting**: a setting whose scope is `user`: a personal preference
  that may later sync between daemons.
- **Client preference**: a per-device choice a client keeps itself (the
  theme, what the title bar and the git panel show, font size,
  keybindings, notifications); not a setting. The desktop
  app keeps its own in `desktop.json`, in the per-user config directory
  that stays on the machine, and the keybindings in `keymap.json` there.
- **Notification**: the operating system's own, which a client shows when a
  thread needs the user or a turn **ended by itself**: it finished, failed or
  met a usage limit, and nobody stopped it nor does a queued message go next.
  A thread has at most one, only while it is true (ADR 0033).
- **Command (keymap)**: something the desktop app does that a key can be
  bound to, named by its GPUI action (`workspace::CommandPalette`); all are
  in one table (`COMMANDS`, ADR 0029). Not a command sent to the daemon.
- **Keymap**: which keys do which commands, and where: the default
  shortcuts with the user's changes (`keymap.json`) over them.
- **Context (keymap)**: where a shortcut works: a part of the app that can
  have the keyboard (the main window, a terminal, the settings window).
