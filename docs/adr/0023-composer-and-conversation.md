# 0023: A message carries attachments, and the composer starts, steers and undoes the work

Status: accepted (2026-12-22)

## Context

The design canvas's Conversation boards draw a composer with more than
words in it: chips for files, images, issues and pull requests, `+`, `@`
and `/` buttons, a permission mode, a model with how hard it thinks, and a
ring for how full the context is. The conversation says what each call
found, asks for approval where the call is, and ends a turn with the files
it changed and what to do about them. Until now a message was text, a
draft's text was only the new thread's title, and only two of Claude's six
permission modes could be a thread's own.

With `claude` 2.1.x in stream-json, a message's `@path` and `@"path with
spaces"` are expanded as in its terminal, image content blocks are seen,
`/skill words` runs the skill, `initialize` lists the commands and skills,
and `apply_flag_settings` takes an `effortLevel` while it runs. All were
tried against the real program before this was written.

## Decision

- **An attachment is data on the message, read when it is sent.** A
  message (`UserMessage`) has words and attachments: a file, an image, an
  issue or a pull request, by path or number and title. The events, the
  queue and a retry keep them as the user sent them. The Claude executor
  turns them into what `claude` takes: a mention for a file, a content
  block for an image (a mention if it is over 3.5 MB), the text `gh` reads
  for an issue or pull request, or only its name if `gh` cannot. A message
  needs words or an attachment, not both.
- **A mention is words.** A file picked from the `@` list goes in the text
  as `@src/limit.rs`, shown as one piece in the field; the agent reads it.
  An issue or pull request picked there is attached too, since the agent
  has no `#418` of its own.
- **A draft's text is the first message.** `create_thread` and
  `create_thread_in_worktree` take a setup: the first message, a permission
  mode and an effort. With a blank title core names the thread after the
  message, else after the first attachment. The message waits, as any
  other, for the thread's worktree. An issue picked for the draft goes as
  an attachment of that message, so the conversation shows it; the client
  no longer asks for ADR 0022's seed, which the daemon still takes.
- **All six modes can be a thread's own.** `set_permission_mode` records it
  and `Effect::ApplyPermissionMode` tells a running `claude` at once.
  `claude` takes `bypassPermissions` only if it was started for it, so
  the next turn in that mode restarts one that was not, in the same
  session. The picker says that mode is dangerous and the button turns red.
  A `claude` that does not take a mode while a turn runs is stopped and the
  turn fails: it never goes on in a mode the user has left.
- **Effort is the thread's own, as its model is** (`set_thread_effort`),
  one of the levels the model lists; `--effort` at the start and
  `effortLevel` after.
- **What the composer offers are queries**, answered to the connection that
  asked and never logged: `find_files` (what git keeps in the folder, or
  all but hidden files where there is no repository), `list_slash_commands`
  (what `claude` lists there, asked again after five minutes) and
  `save_image` (a pasted image of at most 10 MB, written in the daemon's
  state folder, since a client may one day run on another machine; the
  desktop makes a PNG of a bitmap first, as Windows' clipboard may hold
  one).
- **Undoing a turn is a git action** (`undo_turn`), from the snapshots of
  ADR 0018: the files that changed while the turn ran go back to how they
  were at its start. The snapshots cannot say who changed a file, so the
  desktop asks first, with the files listed in the Changes tab. Nothing is
  touched, and it says why, if one of them was changed again since, if the
  turn changed a `.gitignore` or git ignores a file it seems to have added
  (a snapshot leaves out what git ignores, so that file may be the user's),
  or if one is a repository of its own; and it waits while another thread
  works in the same folder. An undo cut short (a file locked by another
  program) can be run again. The index, branches and history stay as they
  are, and the conversation keeps the turn, with a row saying it was
  undone.
- **"Open pull request" is a message.** It asks the agent, which words the
  pull request from what it did and asks before it pushes. oneiric opening
  one itself is for later (ADR 0020).
- **Approvals are where the call is.** The card is a row of the
  conversation; while nothing is typed or attached Enter allows and Esc
  denies the oldest one, unless the key is held down from sending. With
  words typed, both keys keep their own meaning. A card that is not in
  view (its turn has not come, or the user scrolled away) shows over the
  composer, so the keys never answer one unseen.
- **The daemon says what a call found** (`detail`: "64 lines", "4 matches in
  3 files", "exit code 1"), how a test run went (`tests`), when a call
  started, an edit's hunks with their line numbers, which model answered
  and how much context a turn used. The clients only word and draw them.

## Alternatives rejected

- **Sending a file's contents**: the mention lets the agent read what it
  needs, as its terminal does, and the log stays small.
- **Keeping a pasted image in the event log**: megabytes in every replay.
- **A rich-text composer**: the field's own inline tokens are enough, and
  what is sent is the plain text.
- **Restoring the snapshot as a whole**: it would undo work done since, by
  the user or another thread in the same checkout.

## Consequences

- Schema 19: `attachments` on `turn_started`, `message_queued` and
  `run_turn`, `thread_effort_set`, the four further permission modes,
  `apply_permission_mode` and `undo_turn`. A build at 18 refuses the log;
  what was stored before reads as it did.
- Pasted images are kept until the user deletes them; purging them comes
  with purging a deleted thread's transcript.
- Code in an edit's card is not highlighted by syntax yet.
- The new-thread screen's "Pick up from" (the canvas's board 1) is not
  built: the issue picker covers issues, and pull requests with review
  comments need a daemon that reads them.
