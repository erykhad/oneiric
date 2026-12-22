//! Durable event log in a single SQLite file (WAL mode, one writer).
//!
//! The store keeps the event log (projects and threads alike), which the
//! engine folds into the projection on open, and the outbox: the effects
//! decisions asked for and nobody has finished yet, committed in the same
//! transaction as the events they came with and taken out in the one that
//! commits their result (ADR 0009). Persisted projections and command
//! receipts join them in the same transaction as they are needed.
//!
//! Modules: `event_log` is the event log and the outbox ([`Store`]),
//! `file` the database file's lifecycle under the database lock
//! (snapshot, restore, remove), and `encoding` the on-disk format of
//! events and effects, pinned by a test.

mod encoding;
mod error;
mod event_log;
mod file;

pub use error::StoreError;
pub use event_log::{Committed, EffectId, PendingEffect, Store, StoredEvent};
pub use file::{footprint, remove, restore, snapshot};

/// The schema this build writes, kept in SQLite's `user_version`. Bump it with
/// every migration. A database from a newer build is refused rather than
/// misread; the updater restores a snapshot instead of migrating down.
///
/// 2 added the outbox. Every table is created if missing on open, so a
/// database at 1 migrates by gaining an empty outbox. 3 added the first
/// effect, `run_turn` (and turns' events): nothing changes on disk, but a
/// build at 2 could not read such an outbox row, so it must refuse the
/// database (see `encoding`). 4 added approvals: the `answer_approval`
/// effect and the `approval_requested` and `approval_resolved` events,
/// none of which a build at 3 can read; nothing else changes on disk. 5
/// added stopping a turn: the `stop_turn` effect and the
/// `turn_stop_requested` event, which a build at 4 cannot read. 6 added the queue's
/// events (`message_queued` and the rest), which a build at 5 cannot read.
/// 7 added the `end_run` effect that stops a deleted thread's process.
/// 8 added transcripts (ADR 0011): the `transcript_recorded` event, which a
/// build at 7 cannot read, and the events' `thread_id` column with its
/// index, filled in for existing rows when a database at 7 or older opens.
/// 9 added auto-resume after a usage limit: the `auto_resume_set` event and
/// the `resume_turn` and `apply_auto_resume` effects, which a build at 8
/// cannot read (`run_turn` rows gain an optional `auto_resume`, which a
/// build at 8 ignores). 10 added retrying a turn: the `turn_retried`
/// event, which a build at 9 cannot read. 11 added
/// questions and plans to accept: requests with a `kind` and `tool_call`,
/// answers with data (`answered`, `plan_approved`, `plan_sent_back`;
/// `answer`, `approve_plan`, `keep_planning` in the `answer_approval`
/// effect), which a build at 10 cannot read; what was stored before reads
/// as it did. 12 added "always allow" and a thread's own permission mode:
/// requests with `always`, the `allowed_always` outcome and the
/// `allow_always` decision, the `permission_mode_set` event and the turn
/// effects' optional `permission_mode`, which a build at 11 cannot read
/// (or would ignore); what was stored before reads as it did. 13 added a
/// thread's own worktree: the `worktree_requested`, `worktree_created` and
/// `worktree_failed` events, the `create_worktree` effect and the turn
/// effects' optional `worktree`, which a build at 12 cannot read (or would
/// ignore, running the turn in the project's root); what was stored before
/// reads as it did. 14 added removing a deleted thread's worktree: the
/// `remove_worktree` effect, which a build at 13 cannot read. 15 added the
/// git button's actions: the `git_action_started`, `git_step_done` and
/// `git_action_ended` events and the `run_git_action` effect, which a
/// build at 14 cannot read. 16 added turn snapshots: the `snapshot_turn`
/// and `drop_snapshots` effects, which a build at 15 cannot read. 17 added a
/// worktree's setup script and its steps: the `worktree_setup_started`,
/// `worktree_setup_ended`, `worktree_copy_started`, `worktree_retried` and
/// `worktree_setup_skipped` events, `worktree_requested`'s and
/// `create_worktree`'s optional `setup_script`, and `create_worktree`'s
/// optional `start`, which a build at 16 cannot read (or would ignore). 18
/// added what a worktree starts from (ADR 0022): `worktree_requested`'s
/// optional `start`, `create_worktree`'s optional `from`, the
/// `first_message_seeded` event, and a `remove_worktree` effect with no
/// `branch` (a branch the thread checked out, which stays); a thread's own
/// model: `thread_model_set` and `run_turn`'s and `resume_turn`'s optional
/// `model`; and an issue for a thread in its project's own checkout:
/// `issue_requested` and the `read_issue` effect; which a build at 17 cannot read (or would misread, branching from the current
/// commit); what was stored before reads as it did. 19 added what the
/// composer sends (ADR 0025): `attachments` in `turn_started`,
/// `message_queued` and `run_turn`; how hard a thread's model thinks
/// (`thread_effort_set`, and `effort` in the turn effects); every
/// permission mode for a thread, and the `apply_permission_mode` effect;
/// the `undo_turn` git action; and what a turn's end and a tool's result
/// say besides; which a build at 18 cannot read (or would ignore, sending a
/// message without what was attached). 20 added clearer subagents, as
/// optional fields a build at 19 would ignore (showing a workflow as a
/// command): a workflow's name in a task's start, and the model that wrote a
/// subagent's piece, in `transcript_recorded`, and the subagent that asks
/// (`asked_by`) in `approval_requested`; and stopping one task, the
/// `stop_task` effect, which a build at 19 cannot read. 21 added threads
/// an agent creates (ADR 0026): `created_by` in `thread_created`, which a
/// build at 20 would ignore (and stop counting them), a request for the
/// user to allow many, and the kind of tool call that creates them, which
/// it cannot read; what was stored before reads as it did. 22 added
/// terminal threads (ADR 0027): the `terminal_thread_started` event, which a
/// build at 21 cannot read.
pub const SCHEMA_VERSION: u32 = 22;

#[cfg(feature = "test-support")]
pub use event_log::testing;
