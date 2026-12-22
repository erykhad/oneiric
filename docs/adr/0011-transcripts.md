# 0011: Transcripts are events, folded per turn and paged by turns

Status: accepted (2026-12-19)

## Context

A thread's pane must show its conversation: the user's messages,
Claude's replies and thoughts, its tool calls and their results,
approvals, waits for a usage limit, and how each turn ended. Until now the
log kept only the message, the outcome, the final reply and the usage of
each turn; what `claude` streams in between was dropped.

What `claude` writes (the 2.1.352 recordings): partial messages
(`stream_event`: text, thinking and tool-input deltas), each finished
`assistant` message (one content block: text, thinking, often empty on a
plan login, or a tool use with its input), `user` messages carrying tool
results (with `tool_result_meta`, which says when a call was denied or
stopped), `system/task_*` messages for subagents and background commands,
whose own messages come whole and carry `parent_tool_use_id`, and the
turn's `result`.

How others keep it:

- **Zed** (`agent_ui/src/conversation_view/thread_view.rs`) holds the
  thread's entries in memory and lists them with gpui's variable-height
  `list`; history comes back from the agent (ACP `session/load`) or not at
  all ("This agent does not support viewing previous messages").
- **T3 Code** projects provider events into SQLite tables per thread and
  serves them to its web client.
- **Claude Code** writes its own JSONL transcript per session under
  `~/.claude/projects/`, which it calls internal and prunes after 30 days
  (ADR 0008).

## Decision

- **Finished pieces are events.** The executor reports each finished piece
  of a turn as `RecordTranscript`, which `decide` commits as
  `TranscriptRecorded { thread_id, turn, item }`: a reply's text, a
  thought (with how long it streamed, timed by the executor), a tool call
  (the adapter words it: a kind such as read, edit or command, its
  target, relative to the working folder, and for an edit what it
  replaces and with what), its result (succeeded, failed, denied or
  stopped, with its output), and a task starting or ending. A subagent's
  pieces are kept the same way under its tool call (`parent`), apart from
  the thread's own conversation. An item must name the running turn; one
  that comes while no turn runs (a background task ending) belongs to the
  thread's last turn. So every item of turn N lies in the log between turn
  N's start and turn N+1's.
- **What streams is not kept.** The adapter also reports the reply or
  thought in progress as far as it has got (`RunEvent::Streaming`); the
  executor sends it, at most every 50 ms, to the connections watching the
  thread (`StreamingFeed`), and it is replaced by the finished piece.
- **Outputs are shortened.** A tool's output and an edit's texts keep at
  most 16 KiB each: the first quarter and the last three quarters (a
  command's last lines matter most), with how many lines were left out.
  The projection folds every event at start, so this bounds what a long
  history costs until persisted projections exist.
- **A turn is folded in the core.** `oneiric_core::TurnTranscript` folds
  one turn's events into the entries a client shows: a tool call and its
  result are one entry, an approval and its answer one, a usage-limit wait
  and its end one; a task that ends in a turn that did not start it (a
  background task) adds an entry there. Which entries a turn has depends
  on that turn's events alone, so a page and the live fold agree on every
  index; only a task's name depends on what else the fold has read. Entries are only added or changed in place, so an entry's
  index never changes. A turn logged before transcripts existed shows its
  final reply.
- **The store reads a thread on its own.** Schema 8 gives every event row
  its thread (`thread_id`, indexed with `seq`; filled in for existing rows
  when an older database opens), so a page reads only that thread's
  events, newest first.
- **Pages are whole turns, newest first.** A page holds up to 20 turns, or
  stops after 2,000 events once it has a whole turn; its cursor
  (`earlier`) is the `seq` of its oldest turn's start, or none when that
  is turn 1. A page is folded from the store when it is asked for; the
  projection keeps no transcript.
- **Live changes are per entry.** As each event is committed, the engine
  folds it into the thread's latest turn (kept for threads whose turns
  changed since it started, read from the store for one that began
  before) and publishes the turn's own fields with the one entry it added
  or changed, and the `seq`. A client ignores a change no newer than the
  page it has.
- **The protocol.** A client sends `watch_transcript { thread_id }` (one
  thread per connection; `null` stops) and gets the newest page
  (`transcript_page`), then `transcript_changed` and
  `transcript_streaming` for that thread; `read_transcript { thread_id,
  before }` gets an earlier page. The wire carries entries as data: each
  entry's kind, target, status and counts, and a turn's outcome with
  whether the user stopped it (an interruption the user did not ask for
  was the daemon stopping) and a failure's message apart from the lines
  under it (`claude`'s last stderr lines).
- **The client only lays it out.** `oneiric_ui::view_model::transcript`
  turns the turns into rows (the user's message, the agent's header, text,
  a thought, a tool row with its output, a notice) and the view lists them
  virtualized. A tool's output is collapsed unless the tool failed or is
  running; a thought with no text shows only how long it took. Pending
  approvals keep their card over the composer (ADR 0008's approvals); once
  answered, the tool call's row says how it went (run, or denied).

## Considered options

- **A transcript table outside the event log**, written by the executor
  directly. Startup would not fold it, but an effect would write state
  without `decide`, and its order against the turn's own events (start,
  approvals, end) would need a second sequence.
- **Reading Claude's own transcript files.** They are internal, pruned
  after 30 days, and would tie the daemon to one provider's files.
- **Sending a whole turn on every change.** Simple for clients, but a turn
  with a hundred tool calls would resend all of them for each one.
- **Pages of a fixed number of entries.** An entry can change after it is
  first shown (a result, an answer), so a page that splits a turn would
  need changes to cross pages; whole turns keep each turn's changes in
  one place.
- **Keeping every delta.** Hundreds of events per reply, none of which a
  later reader needs once the reply is whole.

## Consequences

- The log grows with every tool call. Startup folds it whole until
  persisted projections and pruning exist (ADR 0003); the 16 KiB cap and
  keeping subagents' pieces short bound the cost meanwhile.
- A subagents pane can be folded from the same events (`parent`), without
  a new store. It was (2026-12-19; see "The subagents pane" below).
- A turn that the daemon interrupted keeps what it showed up to then.
- A deleted thread's transcript stays in the event log until ADR 0007's
  purge exists, as the user decided (2026-12-19): no client can reach it
  (the thread is gone from the projection, and a page of a thread that
  is not there has no turns), and nothing
  rewrites stored events meanwhile. Purging it comes with persisted
  projections and pruning, as the deleted thread's title does.

## The subagents pane (2026-12-19)

The desktop's right pane lists a thread's subagents and background
commands, and opens a subagent to its own conversation (the canvas's
conversation boards 22 to 24). What `claude` 2.1.352 sends for them: a
`system/task_started` (`task_type` `local_agent` or `local_bash`,
`is_backgrounded`, the `tool_use_id` that started it, a subagent's
`subagent_type` and `prompt`), `task_progress` while it runs, and a
`task_notification` when it ends (`status`, `summary`, and `usage` with
`total_tokens` and `duration_ms` for a subagent, `duration_ms` beside it
for a command); a subagent's own messages carry its tool call as
`parent_tool_use_id`, and a foreground subagent's last reply may not be
sent at all (`subagent.jsonl`: its summary carries it). A command run in
the foreground is a task too, but its tool call already shows it.

- **The same events, with a little more.** A task's start keeps the
  subagent's type and prompt (shortened like an output), its end what it
  used (tokens, how long it ran); `decide` stamps both with the time it
  commits them, so the executor stays clockless about it. The fields are
  optional in the store's JSON, which earlier builds ignore, so they need
  no schema bump.
- **Tasks are folded per thread** (`oneiric_core::ThreadTasks`): each
  task's kind, description, turn, times, state, how many tool calls its
  subagent made and its latest one. The daemon works out each task's
  state, not the client: running, ended (completed, stopped, failed), or
  lost, when its provider process cannot be running any more (a turn that
  failed, one the daemon interrupted, or any start of the daemon, since no
  `claude` outlives it), which a client is told as stopped. A later end
  for a lost task still says how it went.
- **The engine indexes every thread's tasks** as it folds the log at
  start and as it commits, with the `seq` each task started at.
  `EngineHandle::tasks` reads a thread's list from the index;
  `EngineHandle::subagent` folds a subagent's conversation
  (`oneiric_core::SubagentTranscript`: the items under its tool call, as
  a turn's are folded, then its summary if its items did not end with it)
  from the store, reading the thread's events forwards from its start
  (`Store::thread_events_after`) to its end. A running subagent's
  conversation is kept folded, so each change names its entry
  (`EngineHandle::task_changes`); it is dropped when the task ends.
- **The protocol extends the transcript watch; a subagent has a watch of
  its own.** After a thread's page, a watching client gets its tasks
  (`tasks`), then each task as it changes (`task_changed`). A client
  sends `watch_subagent { thread_id, task_id }` (one at a time; `null`
  stops) and gets that subagent's prompt and conversation
  (`subagent_transcript`), then each entry it adds or changes
  (`subagent_changed`, by index). A subagent's conversation is not paged:
  it is one task's, and its outputs are shortened like the thread's.
  Nothing of a subagent streams, as before.
- **A background command shows its status only.** It has no
  conversation: `subagent_transcript` for it has no entries, and the
  desktop does not open it.
- **A task names the tool call that started it** (`tool_call`, which the
  log already kept), so the conversation's row for that call says how the
  task stands without the daemon sending the call's entry again each time
  the task changes. A subagent's row opens its conversation in the pane;
  it no longer opens the call's output, which is the report that
  conversation ends with, wrapped in notes for the model. A background command's row opens nothing either: its call's
  output only says that it started. A call whose task is not known still
  opens its output (2026-12-22).

Considered: a request that pages a subagent's conversation like the
thread's (a subagent rarely runs to a page's size, and an entry's index
already never changes); tasks in the thread's row (every client would get
every thread's tasks in its snapshot); finding a subagent's items by
reading the thread backwards (an old subagent in a long thread would read
everything after it).

## Workflows, who asks, and a subagent's model (2026-12-22)

What the 2.1.352 recordings of 2026-12-22 show, and what is made of it:

- **A workflow is a task of its own kind** (`TaskKind::Workflow`): its
  `task_started` has `task_type` `local_workflow` and `workflow_name`, and
  no `is_backgrounded`, so it had been dropped as a foreground command's
  is. It counts as a background task unless Claude says otherwise. It
  shows its name, how it stands, how long it ran and its closing summary;
  its `prompt` is its script, which is not kept as one. Its agents have no
  task events and no messages, so they are not listed and it has no
  conversation. oneiric never turns workflows on (`enableWorkflows`): they
  are the user's own Claude's.
- **An approval says which subagent asks** (`ApprovalRequest::asked_by`).
  Claude's `can_use_tool` has only an `agent_id`; the adapter resolves it
  as it is asked (`Askers`), and the name is kept with the request, so rows
  and old transcripts need no lookup. A subagent's `agent_id` is its
  `task_id`: its type and description come from `task_started`. A
  workflow's agent's is an `agentId` in the workflow's
  `task_progress.workflow_progress`: its `label` and the workflow's name.
  That field is in no published type, so it is read leniently: an entry of
  another shape names nobody, and nothing else depends on it. An id nothing
  named is kept alone: a subagent asks, and which one is never guessed.
  With no `agent_id` the thread's own agent asks, and nothing is added.
  The desktop says it in a line over the approval's card, which opens the
  subagent in the pane.
- **A client stops one task and learns of it from the task.** `stop_task` is
  accepted once it is committed, and the daemon does not say when Claude
  refuses it. So the desktop's Stop button (on a running task's row, and in
  an opened subagent's header) says "Stopping…" until `task_changed` says the
  task ended, and is offered again after 10 s, twice what the daemon gives
  Claude to take the request.
- **A subagent's model** is on its own messages (`message.model`), never on
  its `task_started`, so each piece of them carries it
  (`TranscriptItem::model`) and the first tells the task's. The thread's
  own pieces do not, nor does `<synthetic>`, which Claude puts on what it
  writes itself.
- **A stopped subagent's last call ends with it.** Claude sends that
  call's result after the task's end (`stop_kind` `user-rejected`), but a
  subagent's conversation is read up to its task's end, where the call
  would seem to run for ever. The adapter reports it stopped just before
  the end, and does not report it again. The Agent call of a stopped
  foreground subagent (`non_execution_kind` `interrupted`) is stopped too,
  not failed.
- **A stopped task has no summary**: the one Claude sends is the task's own
  description, which would show as what its subagent reported. It gives no
  token count either, and a duration for a command only.
