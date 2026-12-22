//! Domain model for oneiric.
//!
//! This crate is the functional core: [`decide`] turns a command into events
//! and [`State::apply`] folds events into state. Nothing here performs IO,
//! spawns tasks or reads the clock; time and fresh IDs arrive through
//! [`DecideContext`].
//!
//! Two kinds of thing live here. A [`Project`] is a folder the user works
//! in, known by its root path; no two projects share a folder. A [`Thread`]
//! is one conversation with a coding agent, and may belong to a project.
//!
//! Modules follow the event-sourcing loop (ADR 0003): [`Command`]s go into
//! [`decide`], which yields [`Event`]s, which [`State::apply`] folds into the
//! projection. A decision may also ask for [`Effect`]s, side effects the
//! engine runs after it commits; what they find out comes back as commands.
//! Ids, timestamps and project roots are value types of their own.
//!
//! A thread runs turns on its provider one at a time: a message starts
//! one, with an [`Effect::RunTurn`], and what the provider's executor finds
//! out while it runs comes back as commands that move the thread's status
//! ([`ThreadStatus`]) and end the turn ([`TurnOutcome`]). A provider may
//! ask, mid-turn, to run a tool call: the request waits as a
//! [`PendingApproval`] until the user answers it ([`ApprovalDecision`]),
//! and an [`Effect::AnswerApproval`] takes the answer to the provider. A
//! message sent while a turn runs waits in the thread's queue
//! ([`QueuedMessage`]) and is sent when the turn completes. A review of a
//! thread's changes is a thread of its own that names its [`Parent`]; what
//! it finds goes to the parent as a message that says whose it is
//! ([`MessageOrigin`]). What a turn
//! shows (its replies, thoughts and tool calls) is recorded piece by
//! piece ([`TranscriptItem`]) and folded per turn into what a client
//! shows ([`TurnTranscript`]); the subagents, background commands and
//! workflows its turns start are folded into the thread's tasks ([`ThreadTasks`]), and
//! a subagent's own items into its conversation ([`SubagentTranscript`]).

mod approval;
mod command;
mod decide;
mod effect;
mod event;
mod git;
mod ids;
mod review;
mod root;
mod start;
mod state;
mod tasks;
mod transcript;
mod turn;
mod worktree;

pub use approval::{
    AlwaysAllow, Answer, ApprovalDecision, ApprovalOutcome, ApprovalRequest, Asker,
    PendingApproval, PermissionMode, Question, QuestionOption, RequestKind,
};
pub use command::Command;
pub use decide::{
    DecideContext, DecideError, Decision, RESUME_WITHIN_MS, decide, git_folder, snapshot_effects,
};
pub use effect::Effect;
pub use event::{Event, Subject};
pub use git::{ChangesSource, GitAction, GitRun, GitRunState, GitStep, TurnPoint, thread_branch};
pub use ids::{ProjectId, ThreadId, Timestamp};
pub use review::{ChildRole, Parent, ReviewState, Reviewable, reviewable};
pub use root::ProjectRoot;
pub use start::{IssueRef, StartFrom, issue_branch};
pub use state::{Project, SetupFailure, State, Thread, Worktree, WorktreeState};
pub use tasks::{Task, TaskState, ThreadTasks, ToolUse};
pub use transcript::{
    Changed, Entry, FileChange, ItemKind, KnownTask, SubagentTranscript, TaskEnded, TaskKind,
    TaskNames, TaskStarted, TaskStatus, ToolCall, ToolKind, ToolStatus, TranscriptItem, TurnEnding,
    TurnTranscript, fold_turns, turn_of,
};
pub use turn::{
    CurrentTurn, MessageOrigin, QueuedMessage, Sent, ThreadStatus, TurnOutcome, TurnUsage,
    WorkingFolder,
};
pub use worktree::{SetupStep, SetupStepKind, SetupStepState, WorktreeStart};
