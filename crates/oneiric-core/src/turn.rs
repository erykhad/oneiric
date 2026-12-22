//! Turns: one message to a thread's provider and everything it produces
//! until it ends. A thread runs one turn at a time; what the log keeps of
//! each is the user's message, how it ended ([`TurnOutcome`]), the
//! provider's final reply and what it used ([`TurnUsage`]). What the
//! provider streams in between is not kept.

use crate::{PendingApproval, ProjectRoot, ThreadId, Timestamp};

/// Who a message is from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MessageOrigin {
    #[default]
    User,
    /// The daemon wrote it: what a review is asked.
    Brief,
    /// A review's findings. `title` is the review's when it reported, so
    /// the transcript still names it after a rename or a delete.
    Review { thread_id: ThreadId, title: String },
}

/// A message a turn was started with, to send again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent {
    pub text: String,
    pub origin: MessageOrigin,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    /// The provider finished it.
    Completed,
    /// It was stopped before it finished: the user stopped it, or the
    /// daemon stopped (or died) while it ran.
    Interrupted,
    /// A plan's usage limit stopped it; it can go on once the limit
    /// resets, at `resets_at` if the provider said when.
    UsageLimited { resets_at: Option<Timestamp> },
    /// It failed: the provider reported an error, or could not be started,
    /// or exited mid-turn. `message` says why, for people.
    Failed { message: String },
}

/// What a turn used, as the provider reported it at its end.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
    /// What the turn cost, in millionths of a US dollar, if the provider
    /// said (on a plan it is an estimate of what the API would charge).
    pub cost_micro_usd: Option<u64>,
}

/// What a thread is doing, worked out from its current turn, or, while
/// none runs, how its last one ended if that needs the user: until the
/// next turn starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadStatus {
    /// No turn is running, and the last one (if any) completed or was
    /// interrupted.
    Idle,
    /// A turn is running.
    Running,
    /// A turn is running and waiting for a plan's usage limit to reset,
    /// at `resets_at` if the provider said when; the provider goes on by
    /// itself then.
    WaitingForUsageLimit { resets_at: Option<Timestamp> },
    /// No turn is running, and the last one failed.
    Failed,
    /// No turn is running, and a plan's usage limit stopped the last one;
    /// the limit resets at `resets_at`, if the provider said when.
    UsageLimited { resets_at: Option<Timestamp> },
    /// A turn is running and waits for the user to answer an approval.
    /// It outranks a usage-limit wait: the user can act on it, and the
    /// wait ends by itself.
    NeedsApproval,
}

/// The turn a thread is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentTurn {
    /// Its number in the thread, from 1.
    pub turn: u64,
    /// The message it was sent, or `None` for a turn the provider began
    /// itself.
    pub text: Option<String>,
    /// Who the message is from ([`MessageOrigin::User`] with none).
    pub origin: MessageOrigin,
    pub started_at: Timestamp,
    /// While it waits for a usage limit: when the limit resets, if known.
    pub waiting: Option<Option<Timestamp>>,
    /// The user asked to stop it, and the provider was asked to interrupt
    /// it.
    pub stopping: bool,
    /// The approvals waiting for the user's answer, oldest first.
    pub approvals: Vec<PendingApproval>,
}

/// A message the user sent while a turn ran, waiting in the thread's
/// queue to be sent (as Zed's agent panel queues them): the next one goes
/// when a turn completes, unless the queue is paused (a turn that did not
/// complete, or a stop, pauses it; sending a message resumes it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedMessage {
    /// Its number in the thread's queue, from 1, never used again.
    pub id: u64,
    /// The message, as typed.
    pub text: String,
    pub origin: MessageOrigin,
    /// The user asked to send it now: the running turn is being
    /// interrupted, and it goes as soon as that turn ends.
    pub sending: bool,
}

/// Where a thread's provider runs: its project's root, its own worktree,
/// or the user's home folder for a thread in no project (ADR 0008). The
/// core names the home folder without knowing where it is; the executor
/// finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkingFolder {
    Project(ProjectRoot),
    /// The thread's git worktree, at this absolute path (ADR 0014).
    Worktree(String),
    Home,
}
