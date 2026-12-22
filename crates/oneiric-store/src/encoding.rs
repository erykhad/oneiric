//! The event log's format on disk. It belongs to the store, not to the
//! domain types: renaming a field in `oneiric_core::Event` must not change
//! what existing databases hold, so every event is mapped to and from this
//! format explicitly, and each variant's JSON is pinned by a test.
//!
//! Effects in the outbox are mapped the same way ([`encode_effect`],
//! [`decode_effect`]). Adding an `Effect` variant bumps `SCHEMA_VERSION`:
//! an older build cannot decode the new variant and would leave such a
//! pending effect unreported, so it must refuse the database
//! (`StoreError::NewerSchema`) and let the updater restore its snapshot.
//!
//! A change here is a migration: databases written by earlier builds must
//! still read (or the schema version is bumped and the update path
//! restores the snapshot instead of migrating down).

use oneiric_core::{
    AlwaysAllow, ApprovalRequest, Asker, ContextUse, CreatedBy, Effect, Event, IssueRef,
    PermissionMode, ProjectId, ProjectRoot, SetupFailure, ThreadId, Timestamp, TurnOutcome,
    TurnPoint, TurnUsage, UserMessage, WorkingFolder, WorktreeStart,
};
use serde::{Deserialize, Serialize};

mod approval;
mod git;
mod message;
mod start;
mod transcript;

use approval::{
    StoredAlways, StoredApprovalOutcome, StoredAsker, StoredDecision, StoredPermissionMode,
    StoredRequestKind,
};
use git::{StoredGitAction, StoredGitStep};
use message::{StoredAttachment, attachments_of, stored_attachments};
use start::{StoredStart, start_of, stored_start};
use transcript::StoredItem;

/// The agent that created a thread, in `thread_created` (schema 21).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredCreator {
    thread_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_call: Option<String>,
}

impl From<&CreatedBy> for StoredCreator {
    fn from(by: &CreatedBy) -> Self {
        Self {
            thread_id: by.thread_id.get(),
            tool_call: by.tool_call.clone(),
        }
    }
}

impl From<StoredCreator> for CreatedBy {
    fn from(by: StoredCreator) -> Self {
        Self {
            thread_id: ThreadId::new(by.thread_id),
            tool_call: by.tool_call,
        }
    }
}

/// An event as stored in the `payload` column.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Stored {
    ProjectCreated {
        project_id: u64,
        name: String,
        root: String,
        /// Milliseconds since the Unix epoch.
        created_at: u64,
    },
    ProjectRenamed {
        project_id: u64,
        name: String,
    },
    ThreadCreated {
        thread_id: u64,
        /// Absent for a thread in no project, and in every log written
        /// before projects existed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_id: Option<u64>,
        title: String,
        /// Milliseconds since the Unix epoch.
        created_at: u64,
        /// The agent that created it (schema 21); absent for one the user
        /// started.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_by: Option<StoredCreator>,
    },
    ThreadRenamed {
        thread_id: u64,
        title: String,
    },
    ProjectArchived {
        project_id: u64,
        /// Milliseconds since the Unix epoch.
        archived_at: u64,
    },
    ProjectUnarchived {
        project_id: u64,
    },
    ThreadArchived {
        thread_id: u64,
        /// Milliseconds since the Unix epoch.
        archived_at: u64,
    },
    ThreadUnarchived {
        thread_id: u64,
    },
    ProjectDeleted {
        project_id: u64,
    },
    ThreadDeleted {
        thread_id: u64,
    },
    TurnStarted {
        thread_id: u64,
        turn: u64,
        /// Absent when the provider began the turn itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// Schema 19; absent with none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<StoredAttachment>,
        /// Milliseconds since the Unix epoch.
        started_at: u64,
    },
    AutoResumeSet {
        thread_id: u64,
        /// `null`: the thread follows the user's setting.
        auto_resume: Option<bool>,
    },
    /// Schema 18.
    ThreadModelSet {
        thread_id: u64,
        /// `null`: the thread follows the user's setting.
        model: Option<String>,
    },
    /// Schema 19.
    ThreadEffortSet {
        thread_id: u64,
        /// `null`: as hard as the provider does by itself.
        effort: Option<String>,
    },
    /// Schema 18.
    IssueRequested {
        thread_id: u64,
        number: u64,
        title: String,
    },
    /// Schema 12.
    PermissionModeSet {
        thread_id: u64,
        mode: StoredPermissionMode,
    },
    ProviderSessionStarted {
        thread_id: u64,
        session_id: String,
    },
    UsageLimitWaitStarted {
        thread_id: u64,
        turn: u64,
        /// Milliseconds since the Unix epoch; absent when not known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at: Option<u64>,
    },
    UsageLimitWaitEnded {
        thread_id: u64,
        turn: u64,
    },
    ApprovalRequested {
        thread_id: u64,
        turn: u64,
        request_id: String,
        tool: String,
        subject: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// The tool call it asks about; absent if unknown, and before
        /// schema 10.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_call: Option<String>,
        /// Absent for a tool call, as in every request before schema 10.
        #[serde(default, skip_serializing_if = "StoredRequestKind::is_tool")]
        kind: StoredRequestKind,
        /// What allowing it always grants; absent when it offers nothing,
        /// as in every request before schema 12.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        always: Option<StoredAlways>,
        /// The subagent that asks; absent when the thread's own agent does
        /// (and in every request before schema 20).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asked_by: Option<StoredAsker>,
        /// Milliseconds since the Unix epoch.
        requested_at: u64,
    },
    ApprovalResolved {
        thread_id: u64,
        turn: u64,
        request_id: String,
        outcome: StoredApprovalOutcome,
    },
    ToolCallDenied {
        thread_id: u64,
        turn: u64,
        tool: String,
        reason: String,
    },
    TurnStopRequested {
        thread_id: u64,
        turn: u64,
    },
    TurnRetried {
        thread_id: u64,
        turn: u64,
    },
    MessageQueued {
        thread_id: u64,
        message_id: u64,
        text: String,
        /// Schema 19; absent with none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<StoredAttachment>,
    },
    QueuedMessageEdited {
        thread_id: u64,
        message_id: u64,
        text: String,
    },
    QueuedMessageRemoved {
        thread_id: u64,
        message_id: u64,
    },
    QueueCleared {
        thread_id: u64,
    },
    QueuedMessageSteered {
        thread_id: u64,
        message_id: u64,
    },
    QueuedMessageSent {
        thread_id: u64,
        message_id: u64,
    },
    /// Schema 8.
    TranscriptRecorded {
        thread_id: u64,
        turn: u64,
        item: StoredItem,
    },
    WorktreeRequested {
        thread_id: u64,
        branch: String,
        /// What it starts from; absent: the current commit (and in every
        /// row written before schema 18).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<StoredStart>,
        /// Schema 17: the setup script to run once it is made.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setup_script: Option<String>,
    },
    /// Schema 17.
    WorktreeCopyStarted {
        thread_id: u64,
        path: String,
    },
    /// Schema 17.
    WorktreeRetried {
        thread_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setup_script: Option<String>,
    },
    /// Schema 17.
    WorktreeSetupSkipped {
        thread_id: u64,
    },
    /// Schema 18.
    FirstMessageSeeded {
        thread_id: u64,
        text: String,
    },
    TerminalThreadStarted {
        thread_id: u64,
        command: String,
    },
    WorktreeCreated {
        thread_id: u64,
        path: String,
    },
    WorktreeFailed {
        thread_id: u64,
        message: String,
    },
    /// Schema 17.
    WorktreeSetupStarted {
        thread_id: u64,
        path: String,
        script: String,
    },
    /// Schema 17.
    WorktreeSetupEnded {
        thread_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<StoredSetupFailure>,
    },
    /// Schema 15.
    GitActionStarted {
        thread_id: u64,
        turn: u64,
        action: StoredGitAction,
        /// Milliseconds since the Unix epoch.
        started_at: u64,
    },
    /// Schema 15.
    GitStepDone {
        thread_id: u64,
        turn: u64,
        step: StoredGitStep,
    },
    /// Schema 15.
    GitActionEnded {
        thread_id: u64,
        turn: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<String>,
    },
    TurnEnded {
        thread_id: u64,
        turn: u64,
        outcome: StoredOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<StoredUsage>,
        /// The model that answered (schema 19), if the provider said.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Milliseconds since the Unix epoch.
        ended_at: u64,
    },
}

/// The step a retried `create_worktree` starts at (schema 17).
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
enum StoredWorktreeStart {
    Copy { path: String },
    Script { path: String },
}

/// Why a setup script failed, as stored in `worktree_setup_ended`.
#[derive(Debug, Serialize, Deserialize)]
struct StoredSetupFailure {
    message: String,
    output: String,
}

/// How a turn ended, as stored in `turn_ended`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredOutcome {
    Completed,
    Interrupted,
    UsageLimited {
        /// Milliseconds since the Unix epoch; absent when not known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at: Option<u64>,
    },
    Failed {
        message: String,
    },
}

/// What a turn used, as stored in `turn_ended`.
#[derive(Debug, Serialize, Deserialize)]
struct StoredUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cost_micro_usd: Option<u64>,
    /// How full the model's context was (schema 19), if the provider said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context: Option<StoredContext>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredContext {
    tokens: u64,
    window: u64,
}

impl From<&TurnOutcome> for StoredOutcome {
    fn from(outcome: &TurnOutcome) -> Self {
        match outcome {
            TurnOutcome::Completed => Self::Completed,
            TurnOutcome::Interrupted => Self::Interrupted,
            TurnOutcome::UsageLimited { resets_at } => Self::UsageLimited {
                resets_at: resets_at.map(Timestamp::as_millis),
            },
            TurnOutcome::Failed { message } => Self::Failed {
                message: message.clone(),
            },
        }
    }
}

impl From<StoredOutcome> for TurnOutcome {
    fn from(outcome: StoredOutcome) -> Self {
        match outcome {
            StoredOutcome::Completed => Self::Completed,
            StoredOutcome::Interrupted => Self::Interrupted,
            StoredOutcome::UsageLimited { resets_at } => Self::UsageLimited {
                resets_at: resets_at.map(Timestamp::from_millis),
            },
            StoredOutcome::Failed { message } => Self::Failed { message },
        }
    }
}

impl From<&TurnUsage> for StoredUsage {
    fn from(usage: &TurnUsage) -> Self {
        Self {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_creation_input_tokens: usage.cache_creation_input_tokens,
            cache_read_input_tokens: usage.cache_read_input_tokens,
            cost_micro_usd: usage.cost_micro_usd,
            context: usage.context.map(|context| StoredContext {
                tokens: context.tokens,
                window: context.window,
            }),
        }
    }
}

impl From<StoredUsage> for TurnUsage {
    fn from(usage: StoredUsage) -> Self {
        Self {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_creation_input_tokens: usage.cache_creation_input_tokens,
            cache_read_input_tokens: usage.cache_read_input_tokens,
            cost_micro_usd: usage.cost_micro_usd,
            context: usage.context.map(|context| ContextUse {
                tokens: context.tokens,
                window: context.window,
            }),
        }
    }
}

pub(crate) fn encode(event: &Event) -> Result<String, serde_json::Error> {
    let stored = match event {
        Event::ProjectCreated {
            project_id,
            name,
            root,
            created_at,
        } => Stored::ProjectCreated {
            project_id: project_id.get(),
            name: name.clone(),
            root: root.as_str().to_owned(),
            created_at: created_at.as_millis(),
        },
        Event::ProjectRenamed { project_id, name } => Stored::ProjectRenamed {
            project_id: project_id.get(),
            name: name.clone(),
        },
        Event::ThreadCreated {
            thread_id,
            project_id,
            title,
            created_at,
            created_by,
        } => Stored::ThreadCreated {
            thread_id: thread_id.get(),
            project_id: project_id.map(ProjectId::get),
            title: title.clone(),
            created_at: created_at.as_millis(),
            created_by: created_by.as_ref().map(StoredCreator::from),
        },
        Event::ThreadRenamed { thread_id, title } => Stored::ThreadRenamed {
            thread_id: thread_id.get(),
            title: title.clone(),
        },
        Event::ProjectArchived {
            project_id,
            archived_at,
        } => Stored::ProjectArchived {
            project_id: project_id.get(),
            archived_at: archived_at.as_millis(),
        },
        Event::ProjectUnarchived { project_id } => Stored::ProjectUnarchived {
            project_id: project_id.get(),
        },
        Event::ThreadArchived {
            thread_id,
            archived_at,
        } => Stored::ThreadArchived {
            thread_id: thread_id.get(),
            archived_at: archived_at.as_millis(),
        },
        Event::ThreadUnarchived { thread_id } => Stored::ThreadUnarchived {
            thread_id: thread_id.get(),
        },
        Event::ProjectDeleted { project_id } => Stored::ProjectDeleted {
            project_id: project_id.get(),
        },
        Event::ThreadDeleted { thread_id } => Stored::ThreadDeleted {
            thread_id: thread_id.get(),
        },
        Event::TurnStarted {
            thread_id,
            turn,
            text,
            attachments,
            started_at,
        } => Stored::TurnStarted {
            thread_id: thread_id.get(),
            turn: *turn,
            text: text.clone(),
            attachments: stored_attachments(attachments),
            started_at: started_at.as_millis(),
        },
        Event::ThreadModelSet { thread_id, model } => Stored::ThreadModelSet {
            thread_id: thread_id.get(),
            model: model.clone(),
        },
        Event::ThreadEffortSet { thread_id, effort } => Stored::ThreadEffortSet {
            thread_id: thread_id.get(),
            effort: effort.clone(),
        },
        Event::IssueRequested { thread_id, issue } => Stored::IssueRequested {
            thread_id: thread_id.get(),
            number: issue.number,
            title: issue.title.clone(),
        },
        Event::AutoResumeSet {
            thread_id,
            auto_resume,
        } => Stored::AutoResumeSet {
            thread_id: thread_id.get(),
            auto_resume: *auto_resume,
        },
        Event::PermissionModeSet { thread_id, mode } => Stored::PermissionModeSet {
            thread_id: thread_id.get(),
            mode: (*mode).into(),
        },
        Event::ProviderSessionStarted {
            thread_id,
            session_id,
        } => Stored::ProviderSessionStarted {
            thread_id: thread_id.get(),
            session_id: session_id.clone(),
        },
        Event::UsageLimitWaitStarted {
            thread_id,
            turn,
            resets_at,
        } => Stored::UsageLimitWaitStarted {
            thread_id: thread_id.get(),
            turn: *turn,
            resets_at: resets_at.map(Timestamp::as_millis),
        },
        Event::UsageLimitWaitEnded { thread_id, turn } => Stored::UsageLimitWaitEnded {
            thread_id: thread_id.get(),
            turn: *turn,
        },
        Event::ApprovalRequested {
            thread_id,
            turn,
            request,
            requested_at,
        } => Stored::ApprovalRequested {
            thread_id: thread_id.get(),
            turn: *turn,
            request_id: request.request_id.clone(),
            tool: request.tool.clone(),
            subject: request.subject.clone(),
            description: request.description.clone(),
            tool_call: request.tool_call.clone(),
            kind: (&request.kind).into(),
            always: request.always.as_ref().map(StoredAlways::from),
            asked_by: request.asked_by.as_ref().map(StoredAsker::from),
            requested_at: requested_at.as_millis(),
        },
        Event::ApprovalResolved {
            thread_id,
            turn,
            request_id,
            outcome,
        } => Stored::ApprovalResolved {
            thread_id: thread_id.get(),
            turn: *turn,
            request_id: request_id.clone(),
            outcome: outcome.into(),
        },
        Event::ToolCallDenied {
            thread_id,
            turn,
            tool,
            reason,
        } => Stored::ToolCallDenied {
            thread_id: thread_id.get(),
            turn: *turn,
            tool: tool.clone(),
            reason: reason.clone(),
        },
        Event::TurnStopRequested { thread_id, turn } => Stored::TurnStopRequested {
            thread_id: thread_id.get(),
            turn: *turn,
        },
        Event::TurnRetried { thread_id, turn } => Stored::TurnRetried {
            thread_id: thread_id.get(),
            turn: *turn,
        },
        Event::MessageQueued {
            thread_id,
            message_id,
            text,
            attachments,
        } => Stored::MessageQueued {
            thread_id: thread_id.get(),
            message_id: *message_id,
            text: text.clone(),
            attachments: stored_attachments(attachments),
        },
        Event::QueuedMessageEdited {
            thread_id,
            message_id,
            text,
        } => Stored::QueuedMessageEdited {
            thread_id: thread_id.get(),
            message_id: *message_id,
            text: text.clone(),
        },
        Event::QueuedMessageRemoved {
            thread_id,
            message_id,
        } => Stored::QueuedMessageRemoved {
            thread_id: thread_id.get(),
            message_id: *message_id,
        },
        Event::QueueCleared { thread_id } => Stored::QueueCleared {
            thread_id: thread_id.get(),
        },
        Event::QueuedMessageSteered {
            thread_id,
            message_id,
        } => Stored::QueuedMessageSteered {
            thread_id: thread_id.get(),
            message_id: *message_id,
        },
        Event::QueuedMessageSent {
            thread_id,
            message_id,
        } => Stored::QueuedMessageSent {
            thread_id: thread_id.get(),
            message_id: *message_id,
        },
        Event::TranscriptRecorded {
            thread_id,
            turn,
            item,
        } => Stored::TranscriptRecorded {
            thread_id: thread_id.get(),
            turn: *turn,
            item: item.into(),
        },
        Event::WorktreeRequested {
            thread_id,
            branch,
            start,
            setup_script,
        } => Stored::WorktreeRequested {
            thread_id: thread_id.get(),
            branch: branch.clone(),
            start: stored_start(start),
            setup_script: setup_script.clone(),
        },
        Event::WorktreeCopyStarted { thread_id, path } => Stored::WorktreeCopyStarted {
            thread_id: thread_id.get(),
            path: path.clone(),
        },
        Event::WorktreeRetried {
            thread_id,
            setup_script,
        } => Stored::WorktreeRetried {
            thread_id: thread_id.get(),
            setup_script: setup_script.clone(),
        },
        Event::WorktreeSetupSkipped { thread_id } => Stored::WorktreeSetupSkipped {
            thread_id: thread_id.get(),
        },
        Event::FirstMessageSeeded { thread_id, text } => Stored::FirstMessageSeeded {
            thread_id: thread_id.get(),
            text: text.clone(),
        },
        Event::TerminalThreadStarted { thread_id, command } => Stored::TerminalThreadStarted {
            thread_id: thread_id.get(),
            command: command.clone(),
        },
        Event::WorktreeCreated { thread_id, path } => Stored::WorktreeCreated {
            thread_id: thread_id.get(),
            path: path.clone(),
        },
        Event::WorktreeSetupStarted {
            thread_id,
            path,
            script,
        } => Stored::WorktreeSetupStarted {
            thread_id: thread_id.get(),
            path: path.clone(),
            script: script.clone(),
        },
        Event::WorktreeSetupEnded { thread_id, failure } => Stored::WorktreeSetupEnded {
            thread_id: thread_id.get(),
            failure: failure.as_ref().map(|failure| StoredSetupFailure {
                message: failure.message.clone(),
                output: failure.output.clone(),
            }),
        },
        Event::WorktreeFailed { thread_id, message } => Stored::WorktreeFailed {
            thread_id: thread_id.get(),
            message: message.clone(),
        },
        Event::GitActionStarted {
            thread_id,
            turn,
            action,
            started_at,
        } => Stored::GitActionStarted {
            thread_id: thread_id.get(),
            turn: *turn,
            action: (*action).into(),
            started_at: started_at.as_millis(),
        },
        Event::GitStepDone {
            thread_id,
            turn,
            step,
        } => Stored::GitStepDone {
            thread_id: thread_id.get(),
            turn: *turn,
            step: step.into(),
        },
        Event::GitActionEnded {
            thread_id,
            turn,
            failure,
        } => Stored::GitActionEnded {
            thread_id: thread_id.get(),
            turn: *turn,
            failure: failure.clone(),
        },
        Event::TurnEnded {
            thread_id,
            turn,
            outcome,
            reply,
            usage,
            model,
            ended_at,
        } => Stored::TurnEnded {
            thread_id: thread_id.get(),
            turn: *turn,
            outcome: outcome.into(),
            reply: reply.clone(),
            usage: usage.as_ref().map(StoredUsage::from),
            model: model.clone(),
            ended_at: ended_at.as_millis(),
        },
    };
    serde_json::to_string(&stored)
}

pub(crate) fn decode(payload: &str) -> Result<Event, serde_json::Error> {
    Ok(match serde_json::from_str(payload)? {
        Stored::ProjectCreated {
            project_id,
            name,
            root,
            created_at,
        } => Event::ProjectCreated {
            project_id: ProjectId::new(project_id),
            name,
            root: ProjectRoot::from_stored(root),
            created_at: Timestamp::from_millis(created_at),
        },
        Stored::ProjectRenamed { project_id, name } => Event::ProjectRenamed {
            project_id: ProjectId::new(project_id),
            name,
        },
        Stored::ThreadCreated {
            thread_id,
            project_id,
            title,
            created_at,
            created_by,
        } => Event::ThreadCreated {
            thread_id: ThreadId::new(thread_id),
            project_id: project_id.map(ProjectId::new),
            title,
            created_at: Timestamp::from_millis(created_at),
            created_by: created_by.map(CreatedBy::from),
        },
        Stored::ThreadRenamed { thread_id, title } => Event::ThreadRenamed {
            thread_id: ThreadId::new(thread_id),
            title,
        },
        Stored::ProjectArchived {
            project_id,
            archived_at,
        } => Event::ProjectArchived {
            project_id: ProjectId::new(project_id),
            archived_at: Timestamp::from_millis(archived_at),
        },
        Stored::ProjectUnarchived { project_id } => Event::ProjectUnarchived {
            project_id: ProjectId::new(project_id),
        },
        Stored::ThreadArchived {
            thread_id,
            archived_at,
        } => Event::ThreadArchived {
            thread_id: ThreadId::new(thread_id),
            archived_at: Timestamp::from_millis(archived_at),
        },
        Stored::ThreadUnarchived { thread_id } => Event::ThreadUnarchived {
            thread_id: ThreadId::new(thread_id),
        },
        Stored::ProjectDeleted { project_id } => Event::ProjectDeleted {
            project_id: ProjectId::new(project_id),
        },
        Stored::ThreadDeleted { thread_id } => Event::ThreadDeleted {
            thread_id: ThreadId::new(thread_id),
        },
        Stored::TurnStarted {
            thread_id,
            turn,
            text,
            attachments,
            started_at,
        } => Event::TurnStarted {
            thread_id: ThreadId::new(thread_id),
            turn,
            text,
            attachments: attachments_of(attachments),
            started_at: Timestamp::from_millis(started_at),
        },
        Stored::ThreadModelSet { thread_id, model } => Event::ThreadModelSet {
            thread_id: ThreadId::new(thread_id),
            model,
        },
        Stored::ThreadEffortSet { thread_id, effort } => Event::ThreadEffortSet {
            thread_id: ThreadId::new(thread_id),
            effort,
        },
        Stored::IssueRequested {
            thread_id,
            number,
            title,
        } => Event::IssueRequested {
            thread_id: ThreadId::new(thread_id),
            issue: IssueRef { number, title },
        },
        Stored::AutoResumeSet {
            thread_id,
            auto_resume,
        } => Event::AutoResumeSet {
            thread_id: ThreadId::new(thread_id),
            auto_resume,
        },
        Stored::PermissionModeSet { thread_id, mode } => Event::PermissionModeSet {
            thread_id: ThreadId::new(thread_id),
            mode: mode.into(),
        },
        Stored::ProviderSessionStarted {
            thread_id,
            session_id,
        } => Event::ProviderSessionStarted {
            thread_id: ThreadId::new(thread_id),
            session_id,
        },
        Stored::UsageLimitWaitStarted {
            thread_id,
            turn,
            resets_at,
        } => Event::UsageLimitWaitStarted {
            thread_id: ThreadId::new(thread_id),
            turn,
            resets_at: resets_at.map(Timestamp::from_millis),
        },
        Stored::UsageLimitWaitEnded { thread_id, turn } => Event::UsageLimitWaitEnded {
            thread_id: ThreadId::new(thread_id),
            turn,
        },
        Stored::ApprovalRequested {
            thread_id,
            turn,
            request_id,
            tool,
            subject,
            description,
            tool_call,
            kind,
            always,
            asked_by,
            requested_at,
        } => Event::ApprovalRequested {
            thread_id: ThreadId::new(thread_id),
            turn,
            request: ApprovalRequest {
                request_id,
                tool,
                subject,
                description,
                tool_call,
                kind: kind.into(),
                always: always.map(AlwaysAllow::from),
                asked_by: asked_by.map(Asker::from),
            },
            requested_at: Timestamp::from_millis(requested_at),
        },
        Stored::ApprovalResolved {
            thread_id,
            turn,
            request_id,
            outcome,
        } => Event::ApprovalResolved {
            thread_id: ThreadId::new(thread_id),
            turn,
            request_id,
            outcome: outcome.into(),
        },
        Stored::ToolCallDenied {
            thread_id,
            turn,
            tool,
            reason,
        } => Event::ToolCallDenied {
            thread_id: ThreadId::new(thread_id),
            turn,
            tool,
            reason,
        },
        Stored::TurnStopRequested { thread_id, turn } => Event::TurnStopRequested {
            thread_id: ThreadId::new(thread_id),
            turn,
        },
        Stored::TurnRetried { thread_id, turn } => Event::TurnRetried {
            thread_id: ThreadId::new(thread_id),
            turn,
        },
        Stored::MessageQueued {
            thread_id,
            message_id,
            text,
            attachments,
        } => Event::MessageQueued {
            thread_id: ThreadId::new(thread_id),
            message_id,
            text,
            attachments: attachments_of(attachments),
        },
        Stored::QueuedMessageEdited {
            thread_id,
            message_id,
            text,
        } => Event::QueuedMessageEdited {
            thread_id: ThreadId::new(thread_id),
            message_id,
            text,
        },
        Stored::QueuedMessageRemoved {
            thread_id,
            message_id,
        } => Event::QueuedMessageRemoved {
            thread_id: ThreadId::new(thread_id),
            message_id,
        },
        Stored::QueueCleared { thread_id } => Event::QueueCleared {
            thread_id: ThreadId::new(thread_id),
        },
        Stored::QueuedMessageSteered {
            thread_id,
            message_id,
        } => Event::QueuedMessageSteered {
            thread_id: ThreadId::new(thread_id),
            message_id,
        },
        Stored::QueuedMessageSent {
            thread_id,
            message_id,
        } => Event::QueuedMessageSent {
            thread_id: ThreadId::new(thread_id),
            message_id,
        },
        Stored::TranscriptRecorded {
            thread_id,
            turn,
            item,
        } => Event::TranscriptRecorded {
            thread_id: ThreadId::new(thread_id),
            turn,
            item: item.into(),
        },
        Stored::WorktreeRequested {
            thread_id,
            branch,
            start,
            setup_script,
        } => Event::WorktreeRequested {
            thread_id: ThreadId::new(thread_id),
            branch,
            start: start_of(start),
            setup_script,
        },
        Stored::WorktreeCopyStarted { thread_id, path } => Event::WorktreeCopyStarted {
            thread_id: ThreadId::new(thread_id),
            path,
        },
        Stored::WorktreeRetried {
            thread_id,
            setup_script,
        } => Event::WorktreeRetried {
            thread_id: ThreadId::new(thread_id),
            setup_script,
        },
        Stored::WorktreeSetupSkipped { thread_id } => Event::WorktreeSetupSkipped {
            thread_id: ThreadId::new(thread_id),
        },
        Stored::FirstMessageSeeded { thread_id, text } => Event::FirstMessageSeeded {
            thread_id: ThreadId::new(thread_id),
            text,
        },
        Stored::TerminalThreadStarted { thread_id, command } => Event::TerminalThreadStarted {
            thread_id: ThreadId::new(thread_id),
            command,
        },
        Stored::WorktreeCreated { thread_id, path } => Event::WorktreeCreated {
            thread_id: ThreadId::new(thread_id),
            path,
        },
        Stored::WorktreeSetupStarted {
            thread_id,
            path,
            script,
        } => Event::WorktreeSetupStarted {
            thread_id: ThreadId::new(thread_id),
            path,
            script,
        },
        Stored::WorktreeSetupEnded { thread_id, failure } => Event::WorktreeSetupEnded {
            thread_id: ThreadId::new(thread_id),
            failure: failure.map(|failure| SetupFailure {
                message: failure.message,
                output: failure.output,
            }),
        },
        Stored::WorktreeFailed { thread_id, message } => Event::WorktreeFailed {
            thread_id: ThreadId::new(thread_id),
            message,
        },
        Stored::GitActionStarted {
            thread_id,
            turn,
            action,
            started_at,
        } => Event::GitActionStarted {
            thread_id: ThreadId::new(thread_id),
            turn,
            action: action.into(),
            started_at: Timestamp::from_millis(started_at),
        },
        Stored::GitStepDone {
            thread_id,
            turn,
            step,
        } => Event::GitStepDone {
            thread_id: ThreadId::new(thread_id),
            turn,
            step: step.into(),
        },
        Stored::GitActionEnded {
            thread_id,
            turn,
            failure,
        } => Event::GitActionEnded {
            thread_id: ThreadId::new(thread_id),
            turn,
            failure,
        },
        Stored::TurnEnded {
            thread_id,
            turn,
            outcome,
            reply,
            usage,
            model,
            ended_at,
        } => Event::TurnEnded {
            thread_id: ThreadId::new(thread_id),
            turn,
            outcome: outcome.into(),
            reply,
            usage: usage.map(TurnUsage::from),
            model,
            ended_at: Timestamp::from_millis(ended_at),
        },
    })
}

/// An effect as stored in the outbox's `payload` column.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StoredEffect {
    RunTurn {
        thread_id: u64,
        turn: u64,
        text: String,
        /// Schema 19; absent with none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<StoredAttachment>,
        /// The project root it runs in; absent for the home folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_root: Option<String>,
        /// The thread's worktree it runs in, in place of `project_root`
        /// (schema 13).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<String>,
        /// The thread's own auto-resume; absent: it follows the setting
        /// (and in every row written before auto-resume existed).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_resume: Option<bool>,
        /// The thread's own permission mode; absent: the setting's (and
        /// in every row written before schema 12).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<StoredPermissionMode>,
        /// The thread's own model (schema 18); absent: it follows the
        /// setting (and in every row written before threads had one).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Schema 19: how hard the thread's model thinks; absent: as the
        /// provider does by itself.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    ResumeTurn {
        thread_id: u64,
        turn: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_root: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_resume: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        permission_mode: Option<StoredPermissionMode>,
        /// The thread's own model (schema 18); absent: it follows the
        /// setting (and in every row written before threads had one).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Schema 19, as `run_turn`'s.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
    },
    /// Schema 19.
    ApplyPermissionMode {
        thread_id: u64,
        mode: StoredPermissionMode,
    },
    /// Schema 18.
    ReadIssue {
        thread_id: u64,
        repo: String,
        number: u64,
        title: String,
    },
    ApplyAutoResume {
        thread_id: u64,
        /// `null`: the thread follows the user's setting.
        auto_resume: Option<bool>,
    },
    AnswerApproval {
        thread_id: u64,
        turn: u64,
        request_id: String,
        decision: StoredDecision,
    },
    StopTurn {
        thread_id: u64,
        turn: u64,
    },
    /// Schema 19.
    StopTask {
        thread_id: u64,
        task_id: String,
    },
    EndRun {
        thread_id: u64,
    },
    CreateWorktree {
        thread_id: u64,
        repo: String,
        branch: String,
        /// What it starts from; absent: the current commit (and in every
        /// row written before schema 18).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<StoredStart>,
        /// Schema 17: the setup script to run once it is made.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        setup_script: Option<String>,
        /// Schema 17: the step a retry starts at; absent from the start.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<StoredWorktreeStart>,
    },
    /// Schema 14.
    RemoveWorktree {
        thread_id: u64,
        repo: String,
        /// Where it was recorded; absent if it never was.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// The branch to delete; absent: the thread checked out a branch
        /// that was there before it, which stays (schema 18).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
    },
    /// Schema 15.
    RunGitAction {
        thread_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_root: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
        action: StoredGitAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        new_branch: Option<String>,
    },
    /// Schema 16.
    SnapshotTurn {
        thread_id: u64,
        turn: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_root: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worktree: Option<String>,
        point: StoredTurnPoint,
    },
    /// Schema 16.
    DropSnapshots {
        thread_id: u64,
        repo: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredTurnPoint {
    Start,
    End,
}

pub(crate) fn encode_effect(effect: &Effect) -> Result<String, serde_json::Error> {
    let stored = match effect {
        Effect::RunTurn {
            thread_id,
            turn,
            message,
            folder,
            resume,
            auto_resume,
            permission_mode,
            model,
            effort,
        } => StoredEffect::RunTurn {
            thread_id: thread_id.get(),
            turn: *turn,
            text: message.text.clone(),
            attachments: stored_attachments(&message.attachments),
            project_root: stored_root(folder),
            worktree: stored_worktree(folder),
            resume: resume.clone(),
            auto_resume: *auto_resume,
            permission_mode: permission_mode.map(StoredPermissionMode::from),
            model: model.clone(),
            effort: effort.clone(),
        },
        Effect::ApplyPermissionMode { thread_id, mode } => StoredEffect::ApplyPermissionMode {
            thread_id: thread_id.get(),
            mode: (*mode).into(),
        },
        Effect::ResumeTurn {
            thread_id,
            turn,
            folder,
            session,
            auto_resume,
            permission_mode,
            model,
            effort,
        } => StoredEffect::ResumeTurn {
            thread_id: thread_id.get(),
            turn: *turn,
            project_root: stored_root(folder),
            worktree: stored_worktree(folder),
            session: session.clone(),
            auto_resume: *auto_resume,
            permission_mode: permission_mode.map(StoredPermissionMode::from),
            model: model.clone(),
            effort: effort.clone(),
        },
        Effect::ReadIssue {
            thread_id,
            repo,
            issue,
        } => StoredEffect::ReadIssue {
            thread_id: thread_id.get(),
            repo: repo.as_str().to_owned(),
            number: issue.number,
            title: issue.title.clone(),
        },
        Effect::ApplyAutoResume {
            thread_id,
            auto_resume,
        } => StoredEffect::ApplyAutoResume {
            thread_id: thread_id.get(),
            auto_resume: *auto_resume,
        },
        Effect::AnswerApproval {
            thread_id,
            turn,
            request_id,
            decision,
        } => StoredEffect::AnswerApproval {
            thread_id: thread_id.get(),
            turn: *turn,
            request_id: request_id.clone(),
            decision: decision.into(),
        },
        Effect::StopTurn { thread_id, turn } => StoredEffect::StopTurn {
            thread_id: thread_id.get(),
            turn: *turn,
        },
        Effect::StopTask { thread_id, task_id } => StoredEffect::StopTask {
            thread_id: thread_id.get(),
            task_id: task_id.clone(),
        },
        Effect::EndRun { thread_id } => StoredEffect::EndRun {
            thread_id: thread_id.get(),
        },
        Effect::CreateWorktree {
            thread_id,
            repo,
            branch,
            from,
            setup_script,
            start,
        } => StoredEffect::CreateWorktree {
            thread_id: thread_id.get(),
            repo: repo.as_str().to_owned(),
            branch: branch.clone(),
            from: stored_start(from),
            setup_script: setup_script.clone(),
            start: match start {
                WorktreeStart::Add => None,
                WorktreeStart::Copy { path } => {
                    Some(StoredWorktreeStart::Copy { path: path.clone() })
                }
                WorktreeStart::Script { path } => {
                    Some(StoredWorktreeStart::Script { path: path.clone() })
                }
            },
        },
        Effect::RemoveWorktree {
            thread_id,
            repo,
            path,
            branch,
        } => StoredEffect::RemoveWorktree {
            thread_id: thread_id.get(),
            repo: repo.as_str().to_owned(),
            path: path.clone(),
            branch: branch.clone(),
        },
        Effect::RunGitAction {
            thread_id,
            folder,
            action,
            message,
            new_branch,
        } => StoredEffect::RunGitAction {
            thread_id: thread_id.get(),
            project_root: stored_root(folder),
            worktree: stored_worktree(folder),
            action: (*action).into(),
            message: message.clone(),
            new_branch: new_branch.clone(),
        },
        Effect::SnapshotTurn {
            thread_id,
            turn,
            folder,
            point,
        } => StoredEffect::SnapshotTurn {
            thread_id: thread_id.get(),
            turn: *turn,
            project_root: stored_root(folder),
            worktree: stored_worktree(folder),
            point: match point {
                TurnPoint::Start => StoredTurnPoint::Start,
                TurnPoint::End => StoredTurnPoint::End,
            },
        },
        Effect::DropSnapshots { thread_id, repo } => StoredEffect::DropSnapshots {
            thread_id: thread_id.get(),
            repo: repo.as_str().to_owned(),
        },
    };
    serde_json::to_string(&stored)
}

pub(crate) fn decode_effect(payload: &str) -> Result<Effect, serde_json::Error> {
    Ok(match serde_json::from_str(payload)? {
        StoredEffect::RunTurn {
            thread_id,
            turn,
            text,
            attachments,
            project_root,
            worktree,
            resume,
            auto_resume,
            permission_mode,
            model,
            effort,
        } => Effect::RunTurn {
            thread_id: ThreadId::new(thread_id),
            turn,
            message: UserMessage {
                text,
                attachments: attachments_of(attachments),
            },
            folder: folder_of(project_root, worktree),
            resume,
            auto_resume,
            permission_mode: permission_mode.map(PermissionMode::from),
            model,
            effort,
        },
        StoredEffect::ApplyPermissionMode { thread_id, mode } => Effect::ApplyPermissionMode {
            thread_id: ThreadId::new(thread_id),
            mode: mode.into(),
        },
        StoredEffect::ResumeTurn {
            thread_id,
            turn,
            project_root,
            worktree,
            session,
            auto_resume,
            permission_mode,
            model,
            effort,
        } => Effect::ResumeTurn {
            thread_id: ThreadId::new(thread_id),
            turn,
            folder: folder_of(project_root, worktree),
            session,
            auto_resume,
            permission_mode: permission_mode.map(PermissionMode::from),
            model,
            effort,
        },
        StoredEffect::ReadIssue {
            thread_id,
            repo,
            number,
            title,
        } => Effect::ReadIssue {
            thread_id: ThreadId::new(thread_id),
            repo: ProjectRoot::from_stored(repo),
            issue: IssueRef { number, title },
        },
        StoredEffect::ApplyAutoResume {
            thread_id,
            auto_resume,
        } => Effect::ApplyAutoResume {
            thread_id: ThreadId::new(thread_id),
            auto_resume,
        },
        StoredEffect::AnswerApproval {
            thread_id,
            turn,
            request_id,
            decision,
        } => Effect::AnswerApproval {
            thread_id: ThreadId::new(thread_id),
            turn,
            request_id,
            decision: decision.into(),
        },
        StoredEffect::StopTurn { thread_id, turn } => Effect::StopTurn {
            thread_id: ThreadId::new(thread_id),
            turn,
        },
        StoredEffect::StopTask { thread_id, task_id } => Effect::StopTask {
            thread_id: ThreadId::new(thread_id),
            task_id,
        },
        StoredEffect::EndRun { thread_id } => Effect::EndRun {
            thread_id: ThreadId::new(thread_id),
        },
        StoredEffect::CreateWorktree {
            thread_id,
            repo,
            branch,
            from,
            setup_script,
            start,
        } => Effect::CreateWorktree {
            thread_id: ThreadId::new(thread_id),
            repo: ProjectRoot::from_stored(repo),
            branch,
            from: start_of(from),
            setup_script,
            start: match start {
                None => WorktreeStart::Add,
                Some(StoredWorktreeStart::Copy { path }) => WorktreeStart::Copy { path },
                Some(StoredWorktreeStart::Script { path }) => WorktreeStart::Script { path },
            },
        },
        StoredEffect::RemoveWorktree {
            thread_id,
            repo,
            path,
            branch,
        } => Effect::RemoveWorktree {
            thread_id: ThreadId::new(thread_id),
            repo: ProjectRoot::from_stored(repo),
            path,
            branch,
        },
        StoredEffect::RunGitAction {
            thread_id,
            project_root,
            worktree,
            action,
            message,
            new_branch,
        } => Effect::RunGitAction {
            thread_id: ThreadId::new(thread_id),
            folder: folder_of(project_root, worktree),
            action: action.into(),
            message,
            new_branch,
        },
        StoredEffect::SnapshotTurn {
            thread_id,
            turn,
            project_root,
            worktree,
            point,
        } => Effect::SnapshotTurn {
            thread_id: ThreadId::new(thread_id),
            turn,
            folder: folder_of(project_root, worktree),
            point: match point {
                StoredTurnPoint::Start => TurnPoint::Start,
                StoredTurnPoint::End => TurnPoint::End,
            },
        },
        StoredEffect::DropSnapshots { thread_id, repo } => Effect::DropSnapshots {
            thread_id: ThreadId::new(thread_id),
            repo: ProjectRoot::from_stored(repo),
        },
    })
}

/// A working folder as an effect stores it: the project's root, or the
/// thread's worktree (in [`stored_worktree`]), or neither for the home
/// folder.
fn stored_root(folder: &WorkingFolder) -> Option<String> {
    match folder {
        WorkingFolder::Project(root) => Some(root.as_str().to_owned()),
        WorkingFolder::Worktree(_) | WorkingFolder::Home => None,
    }
}

fn stored_worktree(folder: &WorkingFolder) -> Option<String> {
    match folder {
        WorkingFolder::Worktree(path) => Some(path.clone()),
        WorkingFolder::Project(_) | WorkingFolder::Home => None,
    }
}

fn folder_of(project_root: Option<String>, worktree: Option<String>) -> WorkingFolder {
    match (worktree, project_root) {
        (Some(path), _) => WorkingFolder::Worktree(path),
        (None, Some(root)) => WorkingFolder::Project(ProjectRoot::from_stored(root)),
        (None, None) => WorkingFolder::Home,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneiric_core::{
        AlwaysAllow, Answer, ApprovalDecision, ApprovalOutcome, Attachment, DiffHunk, FileChange,
        GitAction, GitStep, ItemKind, NewThread, NewThreads, PermissionMode, Question,
        QuestionOption, RequestKind, StartFrom, TaskEnded, TaskKind, TaskStarted, TaskStatus,
        TestRun, ToolCall, ToolKind, ToolResult, ToolStatus, TranscriptItem,
    };

    /// One of each kind of attachment.
    fn attached() -> Vec<Attachment> {
        vec![
            Attachment::File {
                path: "src/lib.rs".into(),
            },
            Attachment::Image {
                path: r"C:\shots\1.png".into(),
            },
            Attachment::Issue(IssueRef {
                number: 418,
                title: "CSV emoji".into(),
            }),
            Attachment::PullRequest(IssueRef {
                number: 131,
                title: "Stream it".into(),
            }),
        ]
    }

    /// Every event variant and exactly the JSON it is stored as. A failure
    /// here means existing databases would no longer read.
    fn pinned() -> Vec<(Event, &'static str)> {
        vec![
            (
                Event::ProjectCreated {
                    project_id: ProjectId::new(2),
                    name: "oneiric".into(),
                    root: ProjectRoot::from_stored("C:\\work\\oneiric".into()),
                    created_at: Timestamp::from_millis(1_000),
                },
                r#"{"type":"project_created","project_id":2,"name":"oneiric","root":"C:\\work\\oneiric","created_at":1000}"#,
            ),
            (
                Event::ProjectRenamed {
                    project_id: ProjectId::new(2),
                    name: "app".into(),
                },
                r#"{"type":"project_renamed","project_id":2,"name":"app"}"#,
            ),
            (
                Event::ThreadCreated {
                    thread_id: ThreadId::new(1),
                    project_id: None,
                    title: "Fix login".into(),
                    created_at: Timestamp::from_millis(1_000),
                    created_by: None,
                },
                r#"{"type":"thread_created","thread_id":1,"title":"Fix login","created_at":1000}"#,
            ),
            (
                Event::ThreadCreated {
                    thread_id: ThreadId::new(4),
                    project_id: Some(ProjectId::new(2)),
                    title: "Fix login".into(),
                    created_at: Timestamp::from_millis(1_000),
                    created_by: None,
                },
                r#"{"type":"thread_created","thread_id":4,"project_id":2,"title":"Fix login","created_at":1000}"#,
            ),
            (
                Event::ThreadCreated {
                    thread_id: ThreadId::new(5),
                    project_id: Some(ProjectId::new(2)),
                    title: "Add tests".into(),
                    created_at: Timestamp::from_millis(1_000),
                    created_by: Some(CreatedBy {
                        thread_id: ThreadId::new(4),
                        tool_call: Some("toolu_1".into()),
                    }),
                },
                r#"{"type":"thread_created","thread_id":5,"project_id":2,"title":"Add tests","created_at":1000,"created_by":{"thread_id":4,"tool_call":"toolu_1"}}"#,
            ),
            (
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(5),
                    branch: "oneiric/thread-5".into(),
                    start: StartFrom::Commit {
                        id: "abc123".into(),
                    },
                    setup_script: None,
                },
                r#"{"type":"worktree_requested","thread_id":5,"branch":"oneiric/thread-5","start":{"from":"commit","id":"abc123"}}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        asked_by: None,
                        request_id: "t-1".into(),
                        tool: "create_threads".into(),
                        subject: "a, b".into(),
                        description: None,
                        tool_call: Some("toolu_1".into()),
                        kind: RequestKind::Threads(NewThreads {
                            threads: vec![
                                NewThread {
                                    title: "a".into(),
                                    task: "Do a".into(),
                                    worktree: None,
                                    model: None,
                                },
                                NewThread {
                                    title: "b".into(),
                                    task: "Do b".into(),
                                    worktree: Some(true),
                                    model: Some("haiku".into()),
                                },
                            ],
                            setup_script: Some("pnpm i".into()),
                            commit: Some("abc123".into()),
                            permission_mode: Some(PermissionMode::Default),
                        }),
                        always: None,
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"t-1","tool":"create_threads","subject":"a, b","tool_call":"toolu_1","kind":{"type":"threads","threads":[{"title":"a","task":"Do a"},{"title":"b","task":"Do b","worktree":true,"model":"haiku"}],"setup_script":"pnpm i","commit":"abc123","permission_mode":"default"},"requested_at":2500}"#,
            ),
            (
                Event::ThreadRenamed {
                    thread_id: ThreadId::new(3),
                    title: "t".into(),
                },
                r#"{"type":"thread_renamed","thread_id":3,"title":"t"}"#,
            ),
            (
                Event::ProjectArchived {
                    project_id: ProjectId::new(2),
                    archived_at: Timestamp::from_millis(2_000),
                },
                r#"{"type":"project_archived","project_id":2,"archived_at":2000}"#,
            ),
            (
                Event::ProjectUnarchived {
                    project_id: ProjectId::new(2),
                },
                r#"{"type":"project_unarchived","project_id":2}"#,
            ),
            (
                Event::ThreadArchived {
                    thread_id: ThreadId::new(3),
                    archived_at: Timestamp::from_millis(2_000),
                },
                r#"{"type":"thread_archived","thread_id":3,"archived_at":2000}"#,
            ),
            (
                Event::ThreadUnarchived {
                    thread_id: ThreadId::new(3),
                },
                r#"{"type":"thread_unarchived","thread_id":3}"#,
            ),
            (
                Event::ProjectDeleted {
                    project_id: ProjectId::new(2),
                },
                r#"{"type":"project_deleted","project_id":2}"#,
            ),
            (
                Event::ThreadDeleted {
                    thread_id: ThreadId::new(3),
                },
                r#"{"type":"thread_deleted","thread_id":3}"#,
            ),
            (
                Event::TurnStarted {
                    attachments: Vec::new(),
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    text: Some("Reply with: hello".into()),
                    started_at: Timestamp::from_millis(2_000),
                },
                r#"{"type":"turn_started","thread_id":3,"turn":1,"text":"Reply with: hello","started_at":2000}"#,
            ),
            (
                Event::TurnStarted {
                    attachments: Vec::new(),
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    text: None,
                    started_at: Timestamp::from_millis(2_000),
                },
                r#"{"type":"turn_started","thread_id":3,"turn":2,"started_at":2000}"#,
            ),
            (
                Event::ProviderSessionStarted {
                    thread_id: ThreadId::new(3),
                    session_id: "0f8c".into(),
                },
                r#"{"type":"provider_session_started","thread_id":3,"session_id":"0f8c"}"#,
            ),
            (
                Event::ThreadModelSet {
                    thread_id: ThreadId::new(3),
                    model: Some("opus".into()),
                },
                r#"{"type":"thread_model_set","thread_id":3,"model":"opus"}"#,
            ),
            (
                Event::ThreadModelSet {
                    thread_id: ThreadId::new(3),
                    model: None,
                },
                r#"{"type":"thread_model_set","thread_id":3,"model":null}"#,
            ),
            (
                Event::ThreadEffortSet {
                    thread_id: ThreadId::new(3),
                    effort: Some("high".into()),
                },
                r#"{"type":"thread_effort_set","thread_id":3,"effort":"high"}"#,
            ),
            (
                Event::PermissionModeSet {
                    thread_id: ThreadId::new(3),
                    mode: PermissionMode::BypassPermissions,
                },
                r#"{"type":"permission_mode_set","thread_id":3,"mode":"bypass_permissions"}"#,
            ),
            (
                Event::TurnStarted {
                    thread_id: ThreadId::new(3),
                    turn: 4,
                    text: Some("see these".into()),
                    attachments: attached(),
                    started_at: Timestamp::from_millis(5),
                },
                r#"{"type":"turn_started","thread_id":3,"turn":4,"text":"see these","attachments":[{"kind":"file","path":"src/lib.rs"},{"kind":"image","path":"C:\\shots\\1.png"},{"kind":"issue","number":418,"title":"CSV emoji"},{"kind":"pull_request","number":131,"title":"Stream it"}],"started_at":5}"#,
            ),
            (
                Event::MessageQueued {
                    thread_id: ThreadId::new(3),
                    message_id: 2,
                    text: String::new(),
                    attachments: attached()[..1].to_vec(),
                },
                r#"{"type":"message_queued","thread_id":3,"message_id":2,"text":"","attachments":[{"kind":"file","path":"src/lib.rs"}]}"#,
            ),
            (
                Event::TurnEnded {
                    thread_id: ThreadId::new(3),
                    turn: 4,
                    outcome: TurnOutcome::Completed,
                    reply: None,
                    usage: Some(TurnUsage {
                        context: Some(ContextUse {
                            tokens: 37_152,
                            window: 1_000_000,
                        }),
                        ..TurnUsage::default()
                    }),
                    model: Some("claude-opus-5-5".into()),
                    ended_at: Timestamp::from_millis(9),
                },
                r#"{"type":"turn_ended","thread_id":3,"turn":4,"outcome":{"kind":"completed"},"usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"context":{"tokens":37152,"window":1000000}},"model":"claude-opus-5-5","ended_at":9}"#,
            ),
            (
                Event::GitActionStarted {
                    thread_id: ThreadId::new(3),
                    turn: 4,
                    action: GitAction::UndoTurn { turn: 4 },
                    started_at: Timestamp::from_millis(9),
                },
                r#"{"type":"git_action_started","thread_id":3,"turn":4,"action":{"undo_turn":{"turn":4}},"started_at":9}"#,
            ),
            (
                Event::GitStepDone {
                    thread_id: ThreadId::new(3),
                    turn: 4,
                    step: GitStep::TurnUndone { files: 2 },
                },
                r#"{"type":"git_step_done","thread_id":3,"turn":4,"step":{"type":"turn_undone","files":2}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 4,
                    item: TranscriptItem::main(ItemKind::ToolResult(ToolResult {
                        id: "t9".into(),
                        status: ToolStatus::Succeeded,
                        output: None,
                        detail: Some("6 passed".into()),
                        tests: Some(TestRun {
                            passed: 6,
                            failed: 0,
                        }),
                        hunks: vec![DiffHunk {
                            old_start: 1,
                            new_start: 1,
                            lines: vec!["-a".into(), "+b".into()],
                        }],
                    })),
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":4,"item":{"kind":"tool_result","id":"t9","status":"succeeded","detail":"6 passed","tests":{"passed":6,"failed":0},"hunks":[{"old_start":1,"new_start":1,"lines":["-a","+b"]}]}}"#,
            ),
            (
                Event::IssueRequested {
                    thread_id: ThreadId::new(3),
                    issue: IssueRef {
                        number: 418,
                        title: "CSV emoji".into(),
                    },
                },
                r#"{"type":"issue_requested","thread_id":3,"number":418,"title":"CSV emoji"}"#,
            ),
            (
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(3),
                    branch: "oneiric/thread-3".into(),
                    start: StartFrom::BaseBranch {
                        name: "release/2".into(),
                    },
                    setup_script: None,
                },
                r#"{"type":"worktree_requested","thread_id":3,"branch":"oneiric/thread-3","start":{"from":"base_branch","name":"release/2"}}"#,
            ),
            (
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(3),
                    branch: "418-csv-emoji".into(),
                    start: StartFrom::Issue {
                        number: 418,
                        title: "CSV emoji".into(),
                        seed: true,
                        base: Some("release/2".into()),
                    },
                    setup_script: None,
                },
                r#"{"type":"worktree_requested","thread_id":3,"branch":"418-csv-emoji","start":{"from":"issue","number":418,"title":"CSV emoji","seed":true,"base":"release/2"}}"#,
            ),
            (
                Event::AutoResumeSet {
                    thread_id: ThreadId::new(3),
                    auto_resume: Some(false),
                },
                r#"{"type":"auto_resume_set","thread_id":3,"auto_resume":false}"#,
            ),
            (
                Event::AutoResumeSet {
                    thread_id: ThreadId::new(3),
                    auto_resume: None,
                },
                r#"{"type":"auto_resume_set","thread_id":3,"auto_resume":null}"#,
            ),
            (
                Event::PermissionModeSet {
                    thread_id: ThreadId::new(3),
                    mode: PermissionMode::AcceptEdits,
                },
                r#"{"type":"permission_mode_set","thread_id":3,"mode":"accept_edits"}"#,
            ),
            (
                Event::PermissionModeSet {
                    thread_id: ThreadId::new(3),
                    mode: PermissionMode::Default,
                },
                r#"{"type":"permission_mode_set","thread_id":3,"mode":"default"}"#,
            ),
            (
                Event::UsageLimitWaitStarted {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    resets_at: Some(Timestamp::from_millis(946_684_800_000)),
                },
                r#"{"type":"usage_limit_wait_started","thread_id":3,"turn":1,"resets_at":946684800000}"#,
            ),
            (
                Event::UsageLimitWaitStarted {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    resets_at: None,
                },
                r#"{"type":"usage_limit_wait_started","thread_id":3,"turn":1}"#,
            ),
            (
                Event::UsageLimitWaitEnded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                },
                r#"{"type":"usage_limit_wait_ended","thread_id":3,"turn":1}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        asked_by: None,
                        request_id: "r-7".into(),
                        tool: "Bash".into(),
                        subject: "cargo test".into(),
                        description: Some("Run the tests".into()),
                        tool_call: None,
                        kind: RequestKind::Tool,
                        always: None,
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"r-7","tool":"Bash","subject":"cargo test","description":"Run the tests","requested_at":2500}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        asked_by: None,
                        request_id: "r-8".into(),
                        tool: "Write".into(),
                        subject: "C:\\work\\a.txt".into(),
                        description: None,
                        tool_call: None,
                        kind: RequestKind::Tool,
                        always: None,
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"r-8","tool":"Write","subject":"C:\\work\\a.txt","requested_at":2500}"#,
            ),
            (
                Event::ApprovalResolved {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "r-7".into(),
                    outcome: ApprovalOutcome::Allowed,
                },
                r#"{"type":"approval_resolved","thread_id":3,"turn":1,"request_id":"r-7","outcome":"allowed"}"#,
            ),
            (
                Event::ApprovalResolved {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "r-7".into(),
                    outcome: ApprovalOutcome::Denied,
                },
                r#"{"type":"approval_resolved","thread_id":3,"turn":1,"request_id":"r-7","outcome":"denied"}"#,
            ),
            (
                Event::ApprovalResolved {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "r-8".into(),
                    outcome: ApprovalOutcome::Cancelled,
                },
                r#"{"type":"approval_resolved","thread_id":3,"turn":1,"request_id":"r-8","outcome":"cancelled"}"#,
            ),
            (
                Event::ApprovalResolved {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "r-9".into(),
                    outcome: ApprovalOutcome::AllowedAlways,
                },
                r#"{"type":"approval_resolved","thread_id":3,"turn":1,"request_id":"r-9","outcome":"allowed_always"}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        asked_by: None,
                        request_id: "r-9".into(),
                        tool: "Bash".into(),
                        subject: "cargo test -p api".into(),
                        description: None,
                        tool_call: Some("toolu_3".into()),
                        kind: RequestKind::Tool,
                        always: Some(AlwaysAllow::Rules {
                            label: "cargo test".into(),
                        }),
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"r-9","tool":"Bash","subject":"cargo test -p api","tool_call":"toolu_3","always":{"rules":{"label":"cargo test"}},"requested_at":2500}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        asked_by: None,
                        request_id: "r-10".into(),
                        tool: "Edit".into(),
                        subject: "src/lib.rs".into(),
                        description: Some("lib.rs".into()),
                        tool_call: None,
                        kind: RequestKind::Tool,
                        always: Some(AlwaysAllow::AcceptEdits),
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"r-10","tool":"Edit","subject":"src/lib.rs","description":"lib.rs","always":"accept_edits","requested_at":2500}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        asked_by: None,
                        request_id: "q-1".into(),
                        tool: "AskUserQuestion".into(),
                        subject: "Where should the counts live?".into(),
                        description: None,
                        tool_call: Some("toolu_2".into()),
                        kind: RequestKind::Question {
                            questions: vec![Question {
                                header: "Storage".into(),
                                question: "Where should the counts live?".into(),
                                options: vec![
                                    QuestionOption {
                                        label: "Redis".into(),
                                        description: "Shared".into(),
                                    },
                                    QuestionOption {
                                        label: "Memory".into(),
                                        description: String::new(),
                                    },
                                ],
                                multi_select: true,
                            }],
                        },
                        always: None,
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"q-1","tool":"AskUserQuestion","subject":"Where should the counts live?","tool_call":"toolu_2","kind":{"type":"question","questions":[{"header":"Storage","question":"Where should the counts live?","options":[{"label":"Redis","description":"Shared"},{"label":"Memory"}],"multi_select":true}]},"requested_at":2500}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        asked_by: None,
                        request_id: "p-1".into(),
                        tool: "ExitPlanMode".into(),
                        subject: "Plan".into(),
                        description: None,
                        tool_call: None,
                        kind: RequestKind::Plan {
                            plan: "1. Add it".into(),
                        },
                        always: None,
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"p-1","tool":"ExitPlanMode","subject":"Plan","kind":{"type":"plan","plan":"1. Add it"},"requested_at":2500}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        request_id: "r-11".into(),
                        tool: "Write".into(),
                        subject: "hello.txt".into(),
                        description: None,
                        tool_call: None,
                        asked_by: Some(Asker {
                            agent_id: "a1".into(),
                            agent_type: Some("general-purpose".into()),
                            description: Some("Audit routes".into()),
                            workflow: None,
                        }),
                        kind: RequestKind::Tool,
                        always: None,
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"r-11","tool":"Write","subject":"hello.txt","asked_by":{"agent_id":"a1","agent_type":"general-purpose","description":"Audit routes"},"requested_at":2500}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        request_id: "r-12".into(),
                        tool: "Write".into(),
                        subject: "hello.txt".into(),
                        description: None,
                        tool_call: None,
                        asked_by: Some(Asker {
                            agent_id: "a2".into(),
                            agent_type: None,
                            description: Some("blue".into()),
                            workflow: Some("red-blue".into()),
                        }),
                        kind: RequestKind::Tool,
                        always: None,
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"r-12","tool":"Write","subject":"hello.txt","asked_by":{"agent_id":"a2","description":"blue","workflow":"red-blue"},"requested_at":2500}"#,
            ),
            (
                Event::ApprovalRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request: ApprovalRequest {
                        request_id: "r-13".into(),
                        tool: "Write".into(),
                        subject: "hello.txt".into(),
                        description: None,
                        tool_call: None,
                        asked_by: Some(Asker {
                            agent_id: "a3".into(),
                            agent_type: None,
                            description: None,
                            workflow: None,
                        }),
                        kind: RequestKind::Tool,
                        always: None,
                    },
                    requested_at: Timestamp::from_millis(2_500),
                },
                r#"{"type":"approval_requested","thread_id":3,"turn":1,"request_id":"r-13","tool":"Write","subject":"hello.txt","asked_by":{"agent_id":"a3"},"requested_at":2500}"#,
            ),
            (
                Event::ApprovalResolved {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "q-1".into(),
                    outcome: ApprovalOutcome::Answered {
                        answers: vec![
                            Answer {
                                chosen: vec!["Redis".into()],
                                other: Some("and Memcached".into()),
                            },
                            Answer::default(),
                        ],
                    },
                },
                r#"{"type":"approval_resolved","thread_id":3,"turn":1,"request_id":"q-1","outcome":{"answered":{"answers":[{"chosen":["Redis"],"other":"and Memcached"},{}]}}}"#,
            ),
            (
                Event::ApprovalResolved {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "p-1".into(),
                    outcome: ApprovalOutcome::PlanApproved {
                        mode: PermissionMode::AcceptEdits,
                    },
                },
                r#"{"type":"approval_resolved","thread_id":3,"turn":1,"request_id":"p-1","outcome":{"plan_approved":{"mode":"accept_edits"}}}"#,
            ),
            (
                Event::ApprovalResolved {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "p-1".into(),
                    outcome: ApprovalOutcome::PlanSentBack {
                        feedback: Some("No Redis.".into()),
                    },
                },
                r#"{"type":"approval_resolved","thread_id":3,"turn":1,"request_id":"p-1","outcome":{"plan_sent_back":{"feedback":"No Redis."}}}"#,
            ),
            (
                Event::ApprovalResolved {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "p-1".into(),
                    outcome: ApprovalOutcome::PlanSentBack { feedback: None },
                },
                r#"{"type":"approval_resolved","thread_id":3,"turn":1,"request_id":"p-1","outcome":{"plan_sent_back":{}}}"#,
            ),
            (
                Event::ToolCallDenied {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    tool: "Edit".into(),
                    reason: "no approvals yet".into(),
                },
                r#"{"type":"tool_call_denied","thread_id":3,"turn":1,"tool":"Edit","reason":"no approvals yet"}"#,
            ),
            (
                Event::TurnStopRequested {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                },
                r#"{"type":"turn_stop_requested","thread_id":3,"turn":1}"#,
            ),
            (
                Event::TurnRetried {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                },
                r#"{"type":"turn_retried","thread_id":3,"turn":2}"#,
            ),
            (
                Event::MessageQueued {
                    attachments: Vec::new(),
                    thread_id: ThreadId::new(3),
                    message_id: 3,
                    text: "Also add a test".into(),
                },
                r#"{"type":"message_queued","thread_id":3,"message_id":3,"text":"Also add a test"}"#,
            ),
            (
                Event::QueuedMessageEdited {
                    thread_id: ThreadId::new(3),
                    message_id: 3,
                    text: "Also add a test".into(),
                },
                r#"{"type":"queued_message_edited","thread_id":3,"message_id":3,"text":"Also add a test"}"#,
            ),
            (
                Event::QueuedMessageRemoved {
                    thread_id: ThreadId::new(3),
                    message_id: 3,
                },
                r#"{"type":"queued_message_removed","thread_id":3,"message_id":3}"#,
            ),
            (
                Event::QueueCleared {
                    thread_id: ThreadId::new(3),
                },
                r#"{"type":"queue_cleared","thread_id":3}"#,
            ),
            (
                Event::QueuedMessageSteered {
                    thread_id: ThreadId::new(3),
                    message_id: 3,
                },
                r#"{"type":"queued_message_steered","thread_id":3,"message_id":3}"#,
            ),
            (
                Event::QueuedMessageSent {
                    thread_id: ThreadId::new(3),
                    message_id: 3,
                },
                r#"{"type":"queued_message_sent","thread_id":3,"message_id":3}"#,
            ),
            (
                Event::TurnEnded {
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    outcome: TurnOutcome::Completed,
                    reply: Some("hello".into()),
                    usage: Some(TurnUsage {
                        context: None,
                        input_tokens: 2,
                        output_tokens: 4,
                        cache_creation_input_tokens: 19_223,
                        cache_read_input_tokens: 7,
                        cost_micro_usd: Some(3_847),
                    }),
                    ended_at: Timestamp::from_millis(3_000),
                },
                r#"{"type":"turn_ended","thread_id":3,"turn":1,"outcome":{"kind":"completed"},"reply":"hello","usage":{"input_tokens":2,"output_tokens":4,"cache_creation_input_tokens":19223,"cache_read_input_tokens":7,"cost_micro_usd":3847},"ended_at":3000}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem {
                        model: None,
                        parent: None,
                        kind: ItemKind::Text {
                            text: "Done.".into(),
                        },
                    },
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"text","text":"Done."}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem {
                        model: None,
                        parent: None,
                        kind: ItemKind::Thinking {
                            text: None,
                            duration_ms: Some(8_000),
                        },
                    },
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"thinking","duration_ms":8000}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem {
                        model: None,
                        parent: None,
                        kind: ItemKind::ToolCall(ToolCall {
                            started_at: None,
                            id: "toolu_1".into(),
                            tool: "Edit".into(),
                            kind: ToolKind::Edit,
                            target: "src/lib.rs".into(),
                            change: Some(FileChange {
                                hunks: Vec::new(),
                                removed: "a".into(),
                                added: "b\nc".into(),
                                lines_removed: 1,
                                lines_added: 2,
                            }),
                        }),
                    },
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"tool_call","id":"toolu_1","tool":"Edit","tool_kind":"edit","target":"src/lib.rs","change":{"removed":"a","added":"b\nc","lines_removed":1,"lines_added":2}}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem::main(ItemKind::ToolCall(ToolCall {
                        id: "toolu_2".into(),
                        tool: "Bash".into(),
                        kind: ToolKind::Command,
                        target: "ls".into(),
                        change: None,
                        started_at: Some(Timestamp::from_millis(2_000)),
                    })),
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"tool_call","id":"toolu_2","tool":"Bash","tool_kind":"command","target":"ls","started_at":2000}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem {
                        model: None,
                        parent: Some("toolu_0".into()),
                        kind: ItemKind::ToolResult(ToolResult {
                            detail: None,
                            hunks: Vec::new(),
                            tests: None,
                            id: "toolu_1".into(),
                            status: ToolStatus::Denied,
                            output: Some("declined".into()),
                        }),
                    },
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"parent":"toolu_0","kind":"tool_result","id":"toolu_1","status":"denied","output":"declined"}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem {
                        model: None,
                        parent: None,
                        kind: ItemKind::TaskStarted(TaskStarted {
                            task_id: "k1".into(),
                            tool_id: Some("toolu_0".into()),
                            description: "Count files".into(),
                            kind: TaskKind::Subagent,
                            background: true,
                            agent_type: None,
                            prompt: None,
                            started_at: None,
                        }),
                    },
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"task_started","task_id":"k1","tool_id":"toolu_0","description":"Count files","agent":true,"background":true}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem {
                        model: None,
                        parent: None,
                        kind: ItemKind::TaskEnded(TaskEnded {
                            task_id: "k1".into(),
                            status: TaskStatus::Stopped,
                            summary: None,
                            tokens: None,
                            duration_ms: None,
                            ended_at: None,
                        }),
                    },
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"task_ended","task_id":"k1","status":"stopped"}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem {
                        model: None,
                        parent: None,
                        kind: ItemKind::TaskStarted(TaskStarted {
                            task_id: "k2".into(),
                            tool_id: Some("toolu_2".into()),
                            description: "Audit routes".into(),
                            kind: TaskKind::Subagent,
                            background: false,
                            agent_type: Some("general-purpose".into()),
                            prompt: Some("Check each route".into()),
                            started_at: Some(Timestamp::from_millis(2_000)),
                        }),
                    },
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"task_started","task_id":"k2","tool_id":"toolu_2","description":"Audit routes","agent":true,"background":false,"agent_type":"general-purpose","prompt":"Check each route","started_at":2000}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem::main(ItemKind::TaskStarted(TaskStarted {
                        task_id: "w1".into(),
                        tool_id: Some("toolu_3".into()),
                        description: "Run two agents".into(),
                        kind: TaskKind::Workflow {
                            name: Some("red-blue".into()),
                        },
                        background: true,
                        agent_type: None,
                        prompt: None,
                        started_at: None,
                    })),
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"task_started","task_id":"w1","tool_id":"toolu_3","description":"Run two agents","agent":false,"workflow":{"name":"red-blue"},"background":true}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem::main(ItemKind::TaskStarted(TaskStarted {
                        task_id: "w2".into(),
                        tool_id: None,
                        description: "Run".into(),
                        kind: TaskKind::Workflow { name: None },
                        background: true,
                        agent_type: None,
                        prompt: None,
                        started_at: None,
                    })),
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"task_started","task_id":"w2","description":"Run","agent":false,"workflow":{},"background":true}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem::main(ItemKind::TaskStarted(TaskStarted {
                        task_id: "c1".into(),
                        tool_id: None,
                        description: "pnpm dev".into(),
                        kind: TaskKind::Command,
                        background: true,
                        agent_type: None,
                        prompt: None,
                        started_at: None,
                    })),
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"task_started","task_id":"c1","description":"pnpm dev","agent":false,"background":true}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem {
                        parent: Some("toolu_0".into()),
                        model: Some("claude-haiku-5-5".into()),
                        kind: ItemKind::Text { text: "2".into() },
                    },
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"parent":"toolu_0","model":"claude-haiku-5-5","kind":"text","text":"2"}}"#,
            ),
            (
                Event::TranscriptRecorded {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    item: TranscriptItem {
                        model: None,
                        parent: None,
                        kind: ItemKind::TaskEnded(TaskEnded {
                            task_id: "k2".into(),
                            status: TaskStatus::Completed,
                            summary: Some("2 of 3 limited".into()),
                            tokens: Some(14_100),
                            duration_ms: Some(18_000),
                            ended_at: Some(Timestamp::from_millis(20_000)),
                        }),
                    },
                },
                r#"{"type":"transcript_recorded","thread_id":3,"turn":1,"item":{"kind":"task_ended","task_id":"k2","status":"completed","summary":"2 of 3 limited","tokens":14100,"duration_ms":18000,"ended_at":20000}}"#,
            ),
            (
                Event::TurnEnded {
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    outcome: TurnOutcome::Interrupted,
                    reply: None,
                    usage: None,
                    ended_at: Timestamp::from_millis(3_000),
                },
                r#"{"type":"turn_ended","thread_id":3,"turn":2,"outcome":{"kind":"interrupted"},"ended_at":3000}"#,
            ),
            (
                Event::TurnEnded {
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 3,
                    outcome: TurnOutcome::UsageLimited {
                        resets_at: Some(Timestamp::from_millis(946_684_800_000)),
                    },
                    reply: Some("You've hit your session limit".into()),
                    usage: Some(TurnUsage::default()),
                    ended_at: Timestamp::from_millis(3_000),
                },
                r#"{"type":"turn_ended","thread_id":3,"turn":3,"outcome":{"kind":"usage_limited","resets_at":946684800000},"reply":"You've hit your session limit","usage":{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0},"ended_at":3000}"#,
            ),
            (
                Event::TurnEnded {
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 4,
                    outcome: TurnOutcome::Failed {
                        message: "claude exited".into(),
                    },
                    reply: None,
                    usage: None,
                    ended_at: Timestamp::from_millis(3_000),
                },
                r#"{"type":"turn_ended","thread_id":3,"turn":4,"outcome":{"kind":"failed","message":"claude exited"},"ended_at":3000}"#,
            ),
            (
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(3),
                    branch: "oneiric/thread-3".into(),
                    start: StartFrom::CurrentCommit,
                    setup_script: None,
                },
                r#"{"type":"worktree_requested","thread_id":3,"branch":"oneiric/thread-3"}"#,
            ),
            (
                Event::TerminalThreadStarted {
                    thread_id: ThreadId::new(3),
                    command: "codex".into(),
                },
                r#"{"type":"terminal_thread_started","thread_id":3,"command":"codex"}"#,
            ),
            (
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(3),
                    branch: "oneiric/thread-3".into(),
                    start: StartFrom::CurrentCommit,
                    setup_script: Some("pnpm i".into()),
                },
                r#"{"type":"worktree_requested","thread_id":3,"branch":"oneiric/thread-3","setup_script":"pnpm i"}"#,
            ),
            (
                Event::WorktreeCopyStarted {
                    thread_id: ThreadId::new(3),
                    path: "C:\\wt\\app\\thread-3".into(),
                },
                r#"{"type":"worktree_copy_started","thread_id":3,"path":"C:\\wt\\app\\thread-3"}"#,
            ),
            (
                Event::WorktreeRetried {
                    thread_id: ThreadId::new(3),
                    setup_script: Some("pnpm i".into()),
                },
                r#"{"type":"worktree_retried","thread_id":3,"setup_script":"pnpm i"}"#,
            ),
            (
                Event::WorktreeRetried {
                    thread_id: ThreadId::new(3),
                    setup_script: None,
                },
                r#"{"type":"worktree_retried","thread_id":3}"#,
            ),
            (
                Event::WorktreeSetupSkipped {
                    thread_id: ThreadId::new(3),
                },
                r#"{"type":"worktree_setup_skipped","thread_id":3}"#,
            ),
            (
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(3),
                    branch: "oneiric/thread-3".into(),
                    start: StartFrom::DefaultBranch,
                    setup_script: None,
                },
                r#"{"type":"worktree_requested","thread_id":3,"branch":"oneiric/thread-3","start":{"from":"default_branch"}}"#,
            ),
            (
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(3),
                    branch: "feature/x".into(),
                    start: StartFrom::Branch {
                        name: "feature/x".into(),
                    },
                    setup_script: None,
                },
                r#"{"type":"worktree_requested","thread_id":3,"branch":"feature/x","start":{"from":"branch","name":"feature/x"}}"#,
            ),
            (
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(3),
                    branch: "fix-csv".into(),
                    start: StartFrom::PullRequest {
                        number: 131,
                        branch: "fix-csv".into(),
                    },
                    setup_script: None,
                },
                r#"{"type":"worktree_requested","thread_id":3,"branch":"fix-csv","start":{"from":"pull_request","number":131,"branch":"fix-csv"}}"#,
            ),
            (
                Event::WorktreeRequested {
                    thread_id: ThreadId::new(3),
                    branch: "418-csv-emoji".into(),
                    start: StartFrom::Issue {
                        base: None,
                        number: 418,
                        title: "CSV emoji".into(),
                        seed: true,
                    },
                    setup_script: None,
                },
                r#"{"type":"worktree_requested","thread_id":3,"branch":"418-csv-emoji","start":{"from":"issue","number":418,"title":"CSV emoji","seed":true}}"#,
            ),
            (
                Event::FirstMessageSeeded {
                    thread_id: ThreadId::new(3),
                    text: "Issue #418".into(),
                },
                r#"{"type":"first_message_seeded","thread_id":3,"text":"Issue #418"}"#,
            ),
            (
                Event::WorktreeCreated {
                    thread_id: ThreadId::new(3),
                    path: "C:\\wt\\app\\thread-3".into(),
                },
                r#"{"type":"worktree_created","thread_id":3,"path":"C:\\wt\\app\\thread-3"}"#,
            ),
            (
                Event::WorktreeSetupStarted {
                    thread_id: ThreadId::new(3),
                    path: "C:\\wt\\app\\thread-3".into(),
                    script: "pnpm i".into(),
                },
                r#"{"type":"worktree_setup_started","thread_id":3,"path":"C:\\wt\\app\\thread-3","script":"pnpm i"}"#,
            ),
            (
                Event::WorktreeSetupEnded {
                    thread_id: ThreadId::new(3),
                    failure: None,
                },
                r#"{"type":"worktree_setup_ended","thread_id":3}"#,
            ),
            (
                Event::WorktreeSetupEnded {
                    thread_id: ThreadId::new(3),
                    failure: Some(SetupFailure {
                        message: "exited with code 1".into(),
                        output: "npm ERR!".into(),
                    }),
                },
                r#"{"type":"worktree_setup_ended","thread_id":3,"failure":{"message":"exited with code 1","output":"npm ERR!"}}"#,
            ),
            (
                Event::WorktreeFailed {
                    thread_id: ThreadId::new(3),
                    message: "not a git repository".into(),
                },
                r#"{"type":"worktree_failed","thread_id":3,"message":"not a git repository"}"#,
            ),
            (
                Event::GitActionStarted {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    action: GitAction::CommitAndPush,
                    started_at: Timestamp::from_millis(1_700_000_000_000),
                },
                r#"{"type":"git_action_started","thread_id":3,"turn":2,"action":"commit_and_push","started_at":1700000000000}"#,
            ),
            (
                Event::GitActionStarted {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    action: GitAction::Uncommit,
                    started_at: Timestamp::from_millis(1_700_000_000_000),
                },
                r#"{"type":"git_action_started","thread_id":3,"turn":2,"action":"uncommit","started_at":1700000000000}"#,
            ),
            (
                Event::GitActionStarted {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    action: GitAction::Fetch,
                    started_at: Timestamp::from_millis(1_700_000_000_000),
                },
                r#"{"type":"git_action_started","thread_id":3,"turn":2,"action":"fetch","started_at":1700000000000}"#,
            ),
            (
                Event::GitStepDone {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    step: GitStep::BranchCreated {
                        branch: "oneiric/thread-3".into(),
                    },
                },
                r#"{"type":"git_step_done","thread_id":3,"turn":2,"step":{"type":"branch_created","branch":"oneiric/thread-3"}}"#,
            ),
            (
                Event::GitStepDone {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    step: GitStep::Committed {
                        sha: "abc1234".into(),
                        subject: "Add x".into(),
                    },
                },
                r#"{"type":"git_step_done","thread_id":3,"turn":2,"step":{"type":"committed","sha":"abc1234","subject":"Add x"}}"#,
            ),
            (
                Event::GitStepDone {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    step: GitStep::Pushed {
                        remote: "origin".into(),
                        branch: "main".into(),
                    },
                },
                r#"{"type":"git_step_done","thread_id":3,"turn":2,"step":{"type":"pushed","remote":"origin","branch":"main"}}"#,
            ),
            (
                Event::GitStepDone {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    step: GitStep::Pulled { commits: 4 },
                },
                r#"{"type":"git_step_done","thread_id":3,"turn":2,"step":{"type":"pulled","commits":4}}"#,
            ),
            (
                Event::GitStepDone {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    step: GitStep::Fetched {
                        remote: "origin".into(),
                    },
                },
                r#"{"type":"git_step_done","thread_id":3,"turn":2,"step":{"type":"fetched","remote":"origin"}}"#,
            ),
            (
                Event::GitStepDone {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    step: GitStep::Uncommitted {
                        sha: "e52aa13".into(),
                        subject: "Add x".into(),
                    },
                },
                r#"{"type":"git_step_done","thread_id":3,"turn":2,"step":{"type":"uncommitted","sha":"e52aa13","subject":"Add x"}}"#,
            ),
            (
                Event::GitActionEnded {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    failure: None,
                },
                r#"{"type":"git_action_ended","thread_id":3,"turn":2}"#,
            ),
            (
                Event::GitActionEnded {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    failure: Some("rejected".into()),
                },
                r#"{"type":"git_action_ended","thread_id":3,"turn":2,"failure":"rejected"}"#,
            ),
        ]
    }

    #[test]
    fn every_event_is_stored_as_pinned() {
        for (event, json) in pinned() {
            assert_eq!(encode(&event).unwrap(), json);
            assert_eq!(decode(json).unwrap(), event);
        }
    }

    /// Keeps `pinned` complete: adding an event variant fails to compile
    /// here until it gets a pinned row.
    #[test]
    fn every_variant_is_pinned() {
        for (event, _) in pinned() {
            match event {
                Event::ProjectCreated { .. }
                | Event::ProjectRenamed { .. }
                | Event::ThreadCreated { .. }
                | Event::ThreadRenamed { .. }
                | Event::ProjectArchived { .. }
                | Event::ProjectUnarchived { .. }
                | Event::ThreadArchived { .. }
                | Event::ThreadUnarchived { .. }
                | Event::ProjectDeleted { .. }
                | Event::ThreadDeleted { .. }
                | Event::TurnStarted { .. }
                | Event::ProviderSessionStarted { .. }
                | Event::AutoResumeSet { .. }
                | Event::ThreadModelSet { .. }
                | Event::ThreadEffortSet { .. }
                | Event::IssueRequested { .. }
                | Event::PermissionModeSet { .. }
                | Event::UsageLimitWaitStarted { .. }
                | Event::UsageLimitWaitEnded { .. }
                | Event::ApprovalRequested { .. }
                | Event::ApprovalResolved { .. }
                | Event::ToolCallDenied { .. }
                | Event::TurnStopRequested { .. }
                | Event::TurnRetried { .. }
                | Event::MessageQueued { .. }
                | Event::QueuedMessageEdited { .. }
                | Event::QueuedMessageRemoved { .. }
                | Event::QueueCleared { .. }
                | Event::QueuedMessageSteered { .. }
                | Event::QueuedMessageSent { .. }
                | Event::TranscriptRecorded { .. }
                | Event::WorktreeRequested { .. }
                | Event::WorktreeCopyStarted { .. }
                | Event::WorktreeRetried { .. }
                | Event::WorktreeSetupSkipped { .. }
                | Event::TerminalThreadStarted { .. }
                | Event::WorktreeCreated { .. }
                | Event::WorktreeSetupStarted { .. }
                | Event::WorktreeSetupEnded { .. }
                | Event::FirstMessageSeeded { .. }
                | Event::WorktreeFailed { .. }
                | Event::GitActionStarted { .. }
                | Event::GitStepDone { .. }
                | Event::GitActionEnded { .. }
                | Event::TurnEnded { .. } => {}
            }
        }
        assert_eq!(pinned().len(), 108);
    }

    /// Every effect variant and exactly the JSON it is stored as, as
    /// [`pinned`] is for events. A failure here means pending effects in
    /// existing databases would no longer read.
    #[test]
    fn every_effect_is_stored_as_pinned() {
        let pinned = [
            (
                Effect::RunTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    message: "Reply with: hello".into(),
                    folder: WorkingFolder::Project(ProjectRoot::from_stored(
                        "C:\\work\\app".into(),
                    )),
                    resume: Some("0f8c".into()),
                    auto_resume: None,
                    permission_mode: None,
                },
                r#"{"type":"run_turn","thread_id":3,"turn":2,"text":"Reply with: hello","project_root":"C:\\work\\app","resume":"0f8c"}"#,
            ),
            (
                Effect::RunTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    message: "hi".into(),
                    folder: WorkingFolder::Home,
                    resume: None,
                    auto_resume: None,
                    permission_mode: None,
                },
                r#"{"type":"run_turn","thread_id":3,"turn":1,"text":"hi"}"#,
            ),
            (
                Effect::RunTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    message: "hi".into(),
                    folder: WorkingFolder::Home,
                    resume: None,
                    auto_resume: Some(false),
                    permission_mode: None,
                },
                r#"{"type":"run_turn","thread_id":3,"turn":1,"text":"hi","auto_resume":false}"#,
            ),
            (
                Effect::RunTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    message: "hi".into(),
                    folder: WorkingFolder::Home,
                    resume: None,
                    auto_resume: None,
                    permission_mode: Some(PermissionMode::AcceptEdits),
                },
                r#"{"type":"run_turn","thread_id":3,"turn":1,"text":"hi","permission_mode":"accept_edits"}"#,
            ),
            (
                Effect::ResumeTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    folder: WorkingFolder::Project(ProjectRoot::from_stored(
                        "C:\\work\\app".into(),
                    )),
                    session: "0f8c".into(),
                    auto_resume: Some(true),
                    permission_mode: None,
                },
                r#"{"type":"resume_turn","thread_id":3,"turn":2,"project_root":"C:\\work\\app","session":"0f8c","auto_resume":true}"#,
            ),
            (
                Effect::ResumeTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    folder: WorkingFolder::Home,
                    session: "0f8c".into(),
                    auto_resume: None,
                    permission_mode: None,
                },
                r#"{"type":"resume_turn","thread_id":3,"turn":2,"session":"0f8c"}"#,
            ),
            (
                Effect::ResumeTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    folder: WorkingFolder::Home,
                    session: "0f8c".into(),
                    auto_resume: None,
                    permission_mode: Some(PermissionMode::Default),
                },
                r#"{"type":"resume_turn","thread_id":3,"turn":2,"session":"0f8c","permission_mode":"default"}"#,
            ),
            (
                Effect::ApplyAutoResume {
                    thread_id: ThreadId::new(3),
                    auto_resume: None,
                },
                r#"{"type":"apply_auto_resume","thread_id":3,"auto_resume":null}"#,
            ),
            (
                Effect::RunTurn {
                    effort: None,
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    message: "hi".into(),
                    folder: WorkingFolder::Home,
                    resume: None,
                    auto_resume: None,
                    permission_mode: None,
                    model: Some("opus".into()),
                },
                r#"{"type":"run_turn","thread_id":3,"turn":1,"text":"hi","model":"opus"}"#,
            ),
            (
                Effect::ReadIssue {
                    thread_id: ThreadId::new(3),
                    repo: ProjectRoot::from_stored("C:\\work\\app".into()),
                    issue: IssueRef {
                        number: 418,
                        title: "CSV emoji".into(),
                    },
                },
                r#"{"type":"read_issue","thread_id":3,"repo":"C:\\work\\app","number":418,"title":"CSV emoji"}"#,
            ),
            (
                Effect::ApplyPermissionMode {
                    thread_id: ThreadId::new(3),
                    mode: PermissionMode::Plan,
                },
                r#"{"type":"apply_permission_mode","thread_id":3,"mode":"plan"}"#,
            ),
            (
                Effect::RunTurn {
                    thread_id: ThreadId::new(3),
                    turn: 4,
                    message: UserMessage {
                        text: "see this".into(),
                        attachments: attached()[..1].to_vec(),
                    },
                    folder: WorkingFolder::Home,
                    resume: None,
                    auto_resume: None,
                    permission_mode: Some(PermissionMode::Auto),
                    model: None,
                    effort: Some("max".into()),
                },
                r#"{"type":"run_turn","thread_id":3,"turn":4,"text":"see this","attachments":[{"kind":"file","path":"src/lib.rs"}],"permission_mode":"auto","effort":"max"}"#,
            ),
            (
                Effect::ApplyAutoResume {
                    thread_id: ThreadId::new(3),
                    auto_resume: Some(false),
                },
                r#"{"type":"apply_auto_resume","thread_id":3,"auto_resume":false}"#,
            ),
            (
                Effect::AnswerApproval {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "r-7".into(),
                    decision: ApprovalDecision::Allow,
                },
                r#"{"type":"answer_approval","thread_id":3,"turn":1,"request_id":"r-7","decision":"allow"}"#,
            ),
            (
                Effect::AnswerApproval {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "r-9".into(),
                    decision: ApprovalDecision::AllowAlways,
                },
                r#"{"type":"answer_approval","thread_id":3,"turn":1,"request_id":"r-9","decision":"allow_always"}"#,
            ),
            (
                Effect::AnswerApproval {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "r-7".into(),
                    decision: ApprovalDecision::Deny,
                },
                r#"{"type":"answer_approval","thread_id":3,"turn":1,"request_id":"r-7","decision":"deny"}"#,
            ),
            (
                Effect::AnswerApproval {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "q-1".into(),
                    decision: ApprovalDecision::Answer {
                        answers: vec![Answer {
                            chosen: vec!["A".into(), "B".into()],
                            other: None,
                        }],
                    },
                },
                r#"{"type":"answer_approval","thread_id":3,"turn":1,"request_id":"q-1","decision":{"answer":{"answers":[{"chosen":["A","B"]}]}}}"#,
            ),
            (
                Effect::AnswerApproval {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "p-1".into(),
                    decision: ApprovalDecision::ApprovePlan {
                        mode: PermissionMode::Default,
                    },
                },
                r#"{"type":"answer_approval","thread_id":3,"turn":1,"request_id":"p-1","decision":{"approve_plan":{"mode":"default"}}}"#,
            ),
            (
                Effect::AnswerApproval {
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    request_id: "p-1".into(),
                    decision: ApprovalDecision::KeepPlanning {
                        feedback: Some("Smaller.".into()),
                    },
                },
                r#"{"type":"answer_approval","thread_id":3,"turn":1,"request_id":"p-1","decision":{"keep_planning":{"feedback":"Smaller."}}}"#,
            ),
            (
                Effect::StopTask {
                    thread_id: ThreadId::new(3),
                    task_id: "k1".into(),
                },
                r#"{"type":"stop_task","thread_id":3,"task_id":"k1"}"#,
            ),
            (
                Effect::StopTurn {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                },
                r#"{"type":"stop_turn","thread_id":3,"turn":2}"#,
            ),
            (
                Effect::EndRun {
                    thread_id: ThreadId::new(3),
                },
                r#"{"type":"end_run","thread_id":3}"#,
            ),
            (
                Effect::RunTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 1,
                    message: "hi".into(),
                    folder: WorkingFolder::Worktree("C:\\wt\\app\\thread-3".into()),
                    resume: None,
                    auto_resume: None,
                    permission_mode: None,
                },
                r#"{"type":"run_turn","thread_id":3,"turn":1,"text":"hi","worktree":"C:\\wt\\app\\thread-3"}"#,
            ),
            (
                Effect::ResumeTurn {
                    effort: None,
                    model: None,
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    folder: WorkingFolder::Worktree("C:\\wt\\app\\thread-3".into()),
                    session: "0f8c".into(),
                    auto_resume: None,
                    permission_mode: None,
                },
                r#"{"type":"resume_turn","thread_id":3,"turn":2,"worktree":"C:\\wt\\app\\thread-3","session":"0f8c"}"#,
            ),
            (
                Effect::CreateWorktree {
                    thread_id: ThreadId::new(3),
                    repo: ProjectRoot::from_stored("C:\\work\\app".into()),
                    branch: "oneiric/thread-3".into(),
                    from: StartFrom::CurrentCommit,
                    setup_script: None,
                    start: WorktreeStart::Add,
                },
                r#"{"type":"create_worktree","thread_id":3,"repo":"C:\\work\\app","branch":"oneiric/thread-3"}"#,
            ),
            (
                Effect::CreateWorktree {
                    thread_id: ThreadId::new(3),
                    repo: ProjectRoot::from_stored("C:\\work\\app".into()),
                    branch: "oneiric/thread-3".into(),
                    from: StartFrom::CurrentCommit,
                    setup_script: Some("pnpm i".into()),
                    start: WorktreeStart::Copy {
                        path: "C:\\wt\\app\\thread-3".into(),
                    },
                },
                r#"{"type":"create_worktree","thread_id":3,"repo":"C:\\work\\app","branch":"oneiric/thread-3","setup_script":"pnpm i","start":{"step":"copy","path":"C:\\wt\\app\\thread-3"}}"#,
            ),
            (
                Effect::CreateWorktree {
                    thread_id: ThreadId::new(3),
                    repo: ProjectRoot::from_stored("C:\\work\\app".into()),
                    branch: "oneiric/thread-3".into(),
                    from: StartFrom::CurrentCommit,
                    setup_script: Some("pnpm i".into()),
                    start: WorktreeStart::Script {
                        path: "C:\\wt\\app\\thread-3".into(),
                    },
                },
                r#"{"type":"create_worktree","thread_id":3,"repo":"C:\\work\\app","branch":"oneiric/thread-3","setup_script":"pnpm i","start":{"step":"script","path":"C:\\wt\\app\\thread-3"}}"#,
            ),
            (
                Effect::CreateWorktree {
                    thread_id: ThreadId::new(3),
                    repo: ProjectRoot::from_stored("C:\\work\\app".into()),
                    branch: "fix-csv".into(),
                    from: StartFrom::PullRequest {
                        number: 131,
                        branch: "fix-csv".into(),
                    },
                    setup_script: None,
                    start: WorktreeStart::Add,
                },
                r#"{"type":"create_worktree","thread_id":3,"repo":"C:\\work\\app","branch":"fix-csv","from":{"from":"pull_request","number":131,"branch":"fix-csv"}}"#,
            ),
            (
                Effect::RemoveWorktree {
                    thread_id: ThreadId::new(3),
                    repo: ProjectRoot::from_stored("C:\\work\\app".into()),
                    path: Some("C:\\wt\\app\\thread-3".into()),
                    branch: Some("oneiric/thread-3".into()),
                },
                r#"{"type":"remove_worktree","thread_id":3,"repo":"C:\\work\\app","path":"C:\\wt\\app\\thread-3","branch":"oneiric/thread-3"}"#,
            ),
            (
                Effect::RemoveWorktree {
                    thread_id: ThreadId::new(3),
                    repo: ProjectRoot::from_stored("C:\\work\\app".into()),
                    path: None,
                    branch: Some("oneiric/thread-3".into()),
                },
                r#"{"type":"remove_worktree","thread_id":3,"repo":"C:\\work\\app","branch":"oneiric/thread-3"}"#,
            ),
            (
                Effect::RemoveWorktree {
                    thread_id: ThreadId::new(3),
                    repo: ProjectRoot::from_stored("C:\\work\\app".into()),
                    path: Some("C:\\wt\\app\\thread-3".into()),
                    branch: None,
                },
                r#"{"type":"remove_worktree","thread_id":3,"repo":"C:\\work\\app","path":"C:\\wt\\app\\thread-3"}"#,
            ),
            (
                Effect::RunGitAction {
                    thread_id: ThreadId::new(3),
                    folder: WorkingFolder::Project(ProjectRoot::from_stored(
                        "C:\\work\\app".into(),
                    )),
                    action: GitAction::Commit,
                    message: Some("Fix it".into()),
                    new_branch: Some("oneiric/thread-3".into()),
                },
                r#"{"type":"run_git_action","thread_id":3,"project_root":"C:\\work\\app","action":"commit","message":"Fix it","new_branch":"oneiric/thread-3"}"#,
            ),
            (
                Effect::RunGitAction {
                    thread_id: ThreadId::new(3),
                    folder: WorkingFolder::Worktree("C:\\wt\\app\\thread-3".into()),
                    action: GitAction::Pull,
                    message: None,
                    new_branch: None,
                },
                r#"{"type":"run_git_action","thread_id":3,"worktree":"C:\\wt\\app\\thread-3","action":"pull"}"#,
            ),
            (
                Effect::SnapshotTurn {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    folder: WorkingFolder::Project(ProjectRoot::from_stored(
                        "C:\\work\\app".into(),
                    )),
                    point: TurnPoint::Start,
                },
                r#"{"type":"snapshot_turn","thread_id":3,"turn":2,"project_root":"C:\\work\\app","point":"start"}"#,
            ),
            (
                Effect::SnapshotTurn {
                    thread_id: ThreadId::new(3),
                    turn: 2,
                    folder: WorkingFolder::Worktree("C:\\wt\\app\\thread-3".into()),
                    point: TurnPoint::End,
                },
                r#"{"type":"snapshot_turn","thread_id":3,"turn":2,"worktree":"C:\\wt\\app\\thread-3","point":"end"}"#,
            ),
            (
                Effect::DropSnapshots {
                    thread_id: ThreadId::new(3),
                    repo: ProjectRoot::from_stored("C:\\work\\app".into()),
                },
                r#"{"type":"drop_snapshots","thread_id":3,"repo":"C:\\work\\app"}"#,
            ),
        ];
        for (effect, json) in pinned {
            // A new variant fails to compile here: pin its format, and bump
            // SCHEMA_VERSION so older builds refuse a log that holds it.
            match effect {
                Effect::RunTurn { .. }
                | Effect::ResumeTurn { .. }
                | Effect::ApplyAutoResume { .. }
                | Effect::ApplyPermissionMode { .. }
                | Effect::ReadIssue { .. }
                | Effect::AnswerApproval { .. }
                | Effect::StopTurn { .. }
                | Effect::StopTask { .. }
                | Effect::EndRun { .. }
                | Effect::CreateWorktree { .. }
                | Effect::RemoveWorktree { .. }
                | Effect::RunGitAction { .. }
                | Effect::SnapshotTurn { .. }
                | Effect::DropSnapshots { .. } => {}
            }
            assert_eq!(encode_effect(&effect).unwrap(), json);
            assert_eq!(decode_effect(json).unwrap(), effect);
        }
    }

    /// The probe effect of schema 2's test builds never reached a real
    /// database; a row like it is unreadable, not misread.
    #[test]
    fn an_unknown_effect_does_not_decode() {
        assert!(decode_effect(r#"{"type":"probe","thread_id":3}"#).is_err());
    }
}
