//! The one place domain types meet wire types: commands arrive as
//! [`WireCommand`], and what clients show leaves as [`WireProject`] and
//! [`WireThread`] rows, threads' transcripts, settings with their
//! problems, the plan usage and each provider's setup.
//! The protocol crate knows nothing of the domain, and the domain nothing
//! of the protocol.

use oneiric_core::{
    AlwaysAllow, Answer, ApprovalDecision, Asker, Command, Event, GitAction, GitRun, GitRunState,
    GitStep, IssueRef, PermissionMode, Project, ProjectId, ProjectRoot, RequestKind, SetupFailure,
    SetupStepKind, SetupStepState, StartFrom, Thread, ThreadId, ThreadStatus, Worktree,
    WorktreeState,
};
use oneiric_engine::{Change, CommittedEvent};
use oneiric_protocol::git::{WireGitAction, WireGitRun, WireGitRunState, WireGitStep};
use oneiric_protocol::providers::{
    WireFoundBy, WireMissing, WireModel, WireProgram, WireProviderStatus, WireSignIn, WireVersion,
};
use oneiric_protocol::settings::{ProjectSettings, SettingOverride, SettingStatus, Settings};
use oneiric_protocol::start::{WireIssueRef, WireStartFrom};
use oneiric_protocol::usage::{WireProvider, WireUsage, WireUsageStatus, WireUsageWindow};
use oneiric_protocol::{
    self as protocol, ServerMessage, WireAlwaysAllow, WireAnswer, WireApproval,
    WireApprovalDecision, WireAsker, WireCommand, WireContextUse, WireCreatedBy, WireMachine,
    WireNewThread, WirePermissionMode, WireProject, WireQuestion, WireQuestionOption,
    WireQueuedMessage, WireRequestKind, WireSetupStep, WireSetupStepKind, WireSetupStepState,
    WireThread, WireThreadStatus, WireWorktree, WireWorktreeStatus,
};
use oneiric_provider_claude::{
    FindError, FoundBy, PlanWindow, Program, SignIn, StatusReport, UsageReport, VersionError,
    VersionStatus, WindowStatus, platform_label,
};
use oneiric_settings::{Loaded, SettingState};

pub(crate) mod composer;
pub(crate) mod transcript;

/// `command` as the domain has it. The setup script a new worktree runs
/// (ADR 0021) is the one `settings` (its project's) give now, so a new thread in a worktree
/// and a retried setup carry it.
pub(crate) fn command(command: WireCommand, settings: &Settings) -> Command {
    match command {
        WireCommand::CreateProject { root, name } => Command::CreateProject { root, name },
        WireCommand::RenameProject { project_id, name } => Command::RenameProject {
            project_id: project_id_from_wire(project_id),
            name,
        },
        WireCommand::CreateThread {
            title,
            project_id,
            model,
            issue,
            setup,
        } => Command::CreateThread {
            title,
            project_id: project_id.map(project_id_from_wire),
            model,
            issue: issue.map(|WireIssueRef { number, title }| IssueRef { number, title }),
            setup: composer::setup_from_wire(setup),
        },
        WireCommand::CreateThreadInWorktree {
            title,
            project_id,
            start,
            model,
            setup,
        } => Command::CreateThreadInWorktree {
            title,
            project_id: project_id_from_wire(project_id),
            start: start.map_or(StartFrom::CurrentCommit, start_from_wire),
            setup_script: crate::setup::script(settings),
            model,
            setup: composer::setup_from_wire(setup),
        },
        WireCommand::RetryWorktreeSetup { thread_id } => Command::RetryWorktree {
            thread_id: thread_id_from_wire(thread_id),
            setup_script: crate::setup::script(settings),
        },
        WireCommand::SkipWorktreeSetup { thread_id } => Command::SkipWorktreeSetup {
            thread_id: thread_id_from_wire(thread_id),
        },
        WireCommand::CreateTerminalThread {
            title,
            project_id,
            worktree,
            start,
            command,
        } => Command::CreateTerminalThread {
            title,
            project_id: project_id.map(project_id_from_wire),
            worktree: worktree.then(|| start.map_or(StartFrom::CurrentCommit, start_from_wire)),
            setup_script: crate::setup::script(settings),
            command,
        },
        WireCommand::RenameThread { thread_id, title } => Command::RenameThread {
            thread_id: thread_id_from_wire(thread_id),
            title,
        },
        WireCommand::RunGitAction {
            thread_id,
            action,
            message,
            new_branch,
        } => Command::RunGitAction {
            thread_id: thread_id_from_wire(thread_id),
            action: git_action_from_wire(action),
            message,
            new_branch,
        },
        WireCommand::ArchiveProject { project_id } => Command::ArchiveProject {
            project_id: project_id_from_wire(project_id),
        },
        WireCommand::UnarchiveProject { project_id } => Command::UnarchiveProject {
            project_id: project_id_from_wire(project_id),
        },
        WireCommand::ArchiveThread { thread_id } => Command::ArchiveThread {
            thread_id: thread_id_from_wire(thread_id),
        },
        WireCommand::UnarchiveThread { thread_id } => Command::UnarchiveThread {
            thread_id: thread_id_from_wire(thread_id),
        },
        WireCommand::DeleteProject {
            project_id,
            thread_ids,
        } => Command::DeleteProject {
            project_id: project_id_from_wire(project_id),
            thread_ids: thread_ids.into_iter().map(thread_id_from_wire).collect(),
        },
        WireCommand::DeleteThread { thread_id } => Command::DeleteThread {
            thread_id: thread_id_from_wire(thread_id),
        },
        WireCommand::SendMessage {
            thread_id,
            text,
            attachments,
        } => Command::SendMessage {
            thread_id: thread_id_from_wire(thread_id),
            message: composer::message_from_wire(text, attachments),
        },
        WireCommand::ResolveApproval {
            thread_id,
            request_id,
            decision,
        } => Command::ResolveApproval {
            thread_id: thread_id_from_wire(thread_id),
            request_id,
            decision: decision_from_wire(decision),
        },
        WireCommand::RetryTurn { thread_id, turn } => Command::RetryTurn {
            thread_id: thread_id_from_wire(thread_id),
            turn,
        },
        WireCommand::StopTurn { thread_id } => Command::StopTurn {
            thread_id: thread_id_from_wire(thread_id),
        },
        WireCommand::StopTask { thread_id, task_id } => Command::StopTask {
            thread_id: thread_id_from_wire(thread_id),
            task_id,
        },
        WireCommand::EditQueuedMessage {
            thread_id,
            message_id,
            text,
        } => Command::EditQueuedMessage {
            thread_id: thread_id_from_wire(thread_id),
            message_id,
            text,
        },
        WireCommand::RemoveQueuedMessage {
            thread_id,
            message_id,
        } => Command::RemoveQueuedMessage {
            thread_id: thread_id_from_wire(thread_id),
            message_id,
        },
        WireCommand::SendQueuedMessageNow {
            thread_id,
            message_id,
        } => Command::SendQueuedMessageNow {
            thread_id: thread_id_from_wire(thread_id),
            message_id,
        },
        WireCommand::ClearQueue { thread_id } => Command::ClearQueue {
            thread_id: thread_id_from_wire(thread_id),
        },
        WireCommand::SetAutoResume {
            thread_id,
            auto_resume,
        } => Command::SetAutoResume {
            thread_id: thread_id_from_wire(thread_id),
            auto_resume,
        },
        WireCommand::SetThreadModel { thread_id, model } => Command::SetThreadModel {
            thread_id: thread_id_from_wire(thread_id),
            model,
        },
        WireCommand::SetThreadEffort { thread_id, effort } => Command::SetThreadEffort {
            thread_id: thread_id_from_wire(thread_id),
            effort,
        },
        WireCommand::SetPermissionMode { thread_id, mode } => Command::SetPermissionMode {
            thread_id: thread_id_from_wire(thread_id),
            mode: permission_mode_from_wire(mode),
        },
    }
}

// The core's ids and the protocol's carry the same number. Both types are
// foreign here, so these are functions, not `From` impls.

pub(crate) fn project_id_from_wire(id: protocol::ProjectId) -> ProjectId {
    ProjectId::new(id.get())
}

fn project_id_to_wire(id: ProjectId) -> protocol::ProjectId {
    protocol::ProjectId::new(id.get())
}

pub(crate) fn thread_id_from_wire(id: protocol::ThreadId) -> ThreadId {
    ThreadId::new(id.get())
}

pub(crate) fn thread_from_wire(id: protocol::ThreadId) -> ThreadId {
    thread_id_from_wire(id)
}

pub(crate) fn thread_id_to_wire(id: ThreadId) -> protocol::ThreadId {
    protocol::ThreadId::new(id.get())
}

pub(crate) fn project(project: &Project) -> WireProject {
    WireProject {
        project_id: project_id_to_wire(project.id),
        name: project.name.clone(),
        root: project.root.as_str().to_owned(),
        created_at_ms: project.created_at.as_millis(),
        archived_at_ms: project.archived_at.map(|at| at.as_millis()),
        new_threads_in_worktree: project.new_threads_in_worktree,
    }
}

pub(crate) fn thread(thread: &Thread) -> WireThread {
    WireThread {
        thread_id: thread_id_to_wire(thread.id),
        project_id: thread.project_id.map(project_id_to_wire),
        title: thread.title.clone(),
        created_at_ms: thread.created_at.as_millis(),
        archived_at_ms: thread.archived_at.map(|at| at.as_millis()),
        status: match thread.status() {
            ThreadStatus::Idle => WireThreadStatus::Idle,
            ThreadStatus::Running => WireThreadStatus::Running,
            ThreadStatus::WaitingForUsageLimit { resets_at } => {
                WireThreadStatus::WaitingForUsageLimit {
                    resets_at_ms: resets_at.map(|at| at.as_millis()),
                }
            }
            ThreadStatus::Failed => WireThreadStatus::Failed,
            ThreadStatus::UsageLimited { resets_at } => WireThreadStatus::UsageLimited {
                resets_at_ms: resets_at.map(|at| at.as_millis()),
            },
            ThreadStatus::NeedsApproval => WireThreadStatus::NeedsApproval,
        },
        ended_turn: thread.ended_turn(),
        approvals: thread
            .turn
            .iter()
            .flat_map(|turn| &turn.approvals)
            .map(|pending| WireApproval {
                request_id: pending.request.request_id.clone(),
                tool: pending.request.tool.clone(),
                subject: pending.request.subject.clone(),
                description: pending.request.description.clone(),
                tool_call: pending.request.tool_call.clone(),
                kind: request_kind(&pending.request.kind),
                asked_by: pending.request.asked_by.as_ref().map(asker),
                always: pending.request.always.as_ref().map(wire_always),
                requested_at_ms: pending.requested_at.as_millis(),
            })
            .collect(),
        queue: thread
            .queue
            .iter()
            .map(|message| WireQueuedMessage {
                message_id: message.id,
                text: message.text.clone(),
                attachments: composer::attachments(&message.attachments),
                sending: message.sending,
            })
            .collect(),
        queue_paused: thread.queue_paused,
        created_by: thread.created_by.as_ref().map(|by| WireCreatedBy {
            thread_id: protocol::ThreadId::new(by.thread_id.get()),
            tool_call: by.tool_call.clone(),
        }),
        auto_resume: thread.auto_resume,
        model: thread.model.clone(),
        effort: thread.effort.clone(),
        context: thread.context.map(|context| WireContextUse {
            tokens: context.tokens,
            window: context.window,
        }),
        retry_turns: thread.retryable.keys().copied().collect(),
        permission_mode: thread.permission_mode.map(wire_permission_mode),
        worktree: thread
            .worktree
            .as_ref()
            .map(|w| Box::new(worktree(w, thread))),
        git: thread.git.as_ref().map(|run| Box::new(git_run(run))),
        seed: thread.seed.clone(),
        terminal: thread.terminal.clone(),
    }
}

fn git_action_from_wire(action: WireGitAction) -> GitAction {
    match action {
        WireGitAction::Commit => GitAction::Commit,
        WireGitAction::CommitAndPush => GitAction::CommitAndPush,
        WireGitAction::Push => GitAction::Push,
        WireGitAction::Pull => GitAction::Pull,
        WireGitAction::Fetch => GitAction::Fetch,
        WireGitAction::Uncommit => GitAction::Uncommit,
        WireGitAction::UndoTurn { turn } => GitAction::UndoTurn { turn },
    }
}

/// A git action as clients show it, on the thread's row and in its
/// transcript.
pub(crate) fn git_run(run: &GitRun) -> WireGitRun {
    WireGitRun {
        action: match run.action {
            GitAction::Commit => WireGitAction::Commit,
            GitAction::CommitAndPush => WireGitAction::CommitAndPush,
            GitAction::Push => WireGitAction::Push,
            GitAction::Pull => WireGitAction::Pull,
            GitAction::Fetch => WireGitAction::Fetch,
            GitAction::Uncommit => WireGitAction::Uncommit,
            GitAction::UndoTurn { turn } => WireGitAction::UndoTurn { turn },
        },
        started_at_ms: run.started_at.as_millis(),
        steps: run
            .steps
            .iter()
            .map(|step| match step {
                GitStep::BranchCreated { branch } => WireGitStep::BranchCreated {
                    branch: branch.clone(),
                },
                GitStep::Committed { sha, subject } => WireGitStep::Committed {
                    sha: sha.clone(),
                    subject: subject.clone(),
                },
                GitStep::Pushed { remote, branch } => WireGitStep::Pushed {
                    remote: remote.clone(),
                    branch: branch.clone(),
                },
                GitStep::Pulled { commits } => WireGitStep::Pulled { commits: *commits },
                GitStep::Fetched { remote } => WireGitStep::Fetched {
                    remote: remote.clone(),
                },
                GitStep::TurnUndone { files } => WireGitStep::TurnUndone { files: *files },
                GitStep::Uncommitted { sha, subject } => WireGitStep::Uncommitted {
                    sha: sha.clone(),
                    subject: subject.clone(),
                },
            })
            .collect(),
        outcome: match &run.state {
            GitRunState::Running => WireGitRunState::Running,
            GitRunState::Succeeded => WireGitRunState::Succeeded,
            GitRunState::Failed { message } => WireGitRunState::Failed {
                message: message.clone(),
            },
        },
    }
}

/// What a worktree starts from, as a client asked for it.
fn start_from_wire(start: WireStartFrom) -> StartFrom {
    match start {
        WireStartFrom::CurrentCommit => StartFrom::CurrentCommit,
        WireStartFrom::DefaultBranch => StartFrom::DefaultBranch,
        WireStartFrom::BaseBranch { name } => StartFrom::BaseBranch { name },
        WireStartFrom::Branch { name } => StartFrom::Branch { name },
        WireStartFrom::PullRequest { number, branch } => StartFrom::PullRequest { number, branch },
        WireStartFrom::Issue {
            number,
            title,
            seed,
            base,
        } => StartFrom::Issue {
            number,
            title,
            seed,
            base,
        },
    }
}

fn worktree(worktree: &Worktree, thread: &Thread) -> WireWorktree {
    WireWorktree {
        branch: worktree.branch.clone(),
        status: match &worktree.state {
            // Its files being copied in is still being made, to clients;
            // its steps say which part runs.
            WorktreeState::Creating | WorktreeState::Copying { .. } => WireWorktreeStatus::Creating,
            WorktreeState::SettingUp { path, script } => WireWorktreeStatus::SettingUp {
                path: path.clone(),
                script: script.clone(),
            },
            WorktreeState::Ready { path } => WireWorktreeStatus::Ready { path: path.clone() },
            WorktreeState::Failed { message, path } => WireWorktreeStatus::Failed {
                message: message.clone(),
                path: path.clone(),
            },
        },
        setup_failure: worktree.setup_failure.as_ref().map(setup_failure),
        setup: worktree_setup(worktree, thread),
    }
}

fn setup_failure(failure: &SetupFailure) -> protocol::WireSetupFailure {
    protocol::WireSetupFailure {
        message: failure.message.clone(),
        output: failure.output.clone(),
    }
}

/// `worktree`'s setup steps, while there are any to show (ADR 0021).
fn worktree_setup(worktree: &Worktree, thread: &Thread) -> Option<protocol::WireWorktreeSetup> {
    let steps = worktree.setup_steps();
    if steps.is_empty() {
        return None;
    }
    Some(protocol::WireWorktreeSetup {
        steps: steps
            .into_iter()
            .map(|step| {
                let (state, failure) = match &step.state {
                    SetupStepState::Pending => (WireSetupStepState::Pending, None),
                    SetupStepState::Running => (WireSetupStepState::Running, None),
                    SetupStepState::Done => (WireSetupStepState::Done, None),
                    SetupStepState::Failed(failure) => {
                        (WireSetupStepState::Failed, Some(setup_failure(failure)))
                    }
                };
                WireSetupStep {
                    step: match step.kind {
                        SetupStepKind::Create => WireSetupStepKind::CreateWorktree,
                        SetupStepKind::Copy => WireSetupStepKind::CopyFiles,
                        SetupStepKind::Script => WireSetupStepKind::RunScript,
                    },
                    state,
                    failure,
                }
            })
            .collect(),
        script: match &worktree.state {
            WorktreeState::SettingUp { script, .. } => Some(script.clone()),
            _ => worktree.setup_script.clone(),
        },
        can_retry: thread.can_retry_setup(),
        can_skip: worktree.can_skip(),
    })
}

/// The subagent a request comes from, as clients show it.
pub(crate) fn asker(asker: &Asker) -> WireAsker {
    WireAsker {
        agent_id: asker.agent_id.clone(),
        agent_type: asker.agent_type.clone(),
        description: asker.description.clone(),
        workflow: asker.workflow.clone(),
    }
}

/// What "always allow" grants, as clients show it.
fn wire_always(always: &AlwaysAllow) -> WireAlwaysAllow {
    match always {
        AlwaysAllow::AcceptEdits => WireAlwaysAllow::AcceptEdits,
        AlwaysAllow::Rules { label } => WireAlwaysAllow::Rules {
            label: label.clone(),
        },
    }
}

/// What kind of answer a request wants, on the wire.
pub(crate) fn request_kind(kind: &RequestKind) -> WireRequestKind {
    match kind {
        RequestKind::Tool => WireRequestKind::Tool,
        RequestKind::Question { questions } => WireRequestKind::Question {
            questions: questions
                .iter()
                .map(|question| WireQuestion {
                    header: question.header.clone(),
                    question: question.question.clone(),
                    options: question
                        .options
                        .iter()
                        .map(|option| WireQuestionOption {
                            label: option.label.clone(),
                            description: option.description.clone(),
                        })
                        .collect(),
                    multi_select: question.multi_select,
                })
                .collect(),
        },
        RequestKind::Plan { plan } => WireRequestKind::Plan { plan: plan.clone() },
        RequestKind::Threads(asked) => WireRequestKind::Threads {
            threads: asked
                .threads
                .iter()
                .map(|new| WireNewThread {
                    title: new.title.clone(),
                    task: new.task.clone(),
                    worktree: new.worktree,
                    model: new.model.clone(),
                })
                .collect(),
        },
    }
}

/// Answers to questions, on the wire.
pub(crate) fn wire_answers(answers: &[Answer]) -> Vec<WireAnswer> {
    answers
        .iter()
        .map(|answer| WireAnswer {
            chosen: answer.chosen.clone(),
            other: answer.other.clone(),
        })
        .collect()
}

pub(crate) fn wire_permission_mode(mode: PermissionMode) -> WirePermissionMode {
    match mode {
        PermissionMode::Default => WirePermissionMode::Default,
        PermissionMode::AcceptEdits => WirePermissionMode::AcceptEdits,
        PermissionMode::Plan => WirePermissionMode::Plan,
        PermissionMode::Auto => WirePermissionMode::Auto,
        PermissionMode::DontAsk => WirePermissionMode::DontAsk,
        PermissionMode::BypassPermissions => WirePermissionMode::BypassPermissions,
    }
}

fn permission_mode_from_wire(mode: WirePermissionMode) -> PermissionMode {
    match mode {
        WirePermissionMode::Default => PermissionMode::Default,
        WirePermissionMode::AcceptEdits => PermissionMode::AcceptEdits,
        WirePermissionMode::Plan => PermissionMode::Plan,
        WirePermissionMode::Auto => PermissionMode::Auto,
        WirePermissionMode::DontAsk => PermissionMode::DontAsk,
        WirePermissionMode::BypassPermissions => PermissionMode::BypassPermissions,
    }
}

/// A client's answer to a request, for `decide`.
fn decision_from_wire(decision: WireApprovalDecision) -> ApprovalDecision {
    match decision {
        WireApprovalDecision::Allow => ApprovalDecision::Allow,
        WireApprovalDecision::AllowAlways => ApprovalDecision::AllowAlways,
        WireApprovalDecision::Deny => ApprovalDecision::Deny,
        WireApprovalDecision::Answer { answers } => ApprovalDecision::Answer {
            answers: answers
                .into_iter()
                .map(|answer| Answer {
                    chosen: answer.chosen,
                    other: answer.other,
                })
                .collect(),
        },
        WireApprovalDecision::ApprovePlan { mode } => ApprovalDecision::ApprovePlan {
            mode: permission_mode_from_wire(mode),
        },
        WireApprovalDecision::KeepPlanning { feedback } => {
            ApprovalDecision::KeepPlanning { feedback }
        }
    }
}

/// The thread a command's `events` created, if any, for its reply. Threads an
/// agent creates, once the user allows it, are not.
pub(crate) fn created_thread(events: &[CommittedEvent]) -> Option<protocol::ThreadId> {
    events.iter().find_map(|committed| match committed.event {
        Event::ThreadCreated {
            thread_id,
            created_by: None,
            ..
        } => Some(thread_id_to_wire(thread_id)),
        _ => None,
    })
}

pub(crate) fn change(change: &Change) -> ServerMessage {
    match change {
        Change::Snapshot {
            seq,
            projects,
            threads,
        } => ServerMessage::Snapshot {
            seq: *seq,
            projects: projects.iter().map(project).collect(),
            threads: threads.iter().map(thread).collect(),
        },
        Change::ProjectUpserted { seq, project: row } => ServerMessage::ProjectUpserted {
            seq: *seq,
            project: project(row),
        },
        Change::ThreadUpserted { seq, thread: row } => ServerMessage::ThreadUpserted {
            seq: *seq,
            thread: Box::new(self::thread(row)),
        },
        Change::ProjectRemoved { seq, project_id } => ServerMessage::ProjectRemoved {
            seq: *seq,
            project_id: project_id_to_wire(*project_id),
        },
        Change::ThreadRemoved { seq, thread_id } => ServerMessage::ThreadRemoved {
            seq: *seq,
            thread_id: thread_id_to_wire(*thread_id),
        },
    }
}

/// The settings message: the settings, each setting's status (with what
/// outranks the file, from `overrides`), the problems about the whole
/// file, and the same for each of `projects`.
pub(crate) fn settings(
    loaded: &Loaded,
    overrides: &[(String, SettingOverride)],
    projects: &[(ProjectId, ProjectRoot)],
) -> ServerMessage {
    let status = |states: Vec<SettingState>| -> Vec<SettingStatus> {
        states
            .into_iter()
            .map(|state| SettingStatus {
                overridden_by: overrides
                    .iter()
                    .find(|(key, _)| *key == state.key)
                    .map(|(_, by)| by.clone()),
                problems: state.problems.iter().map(ToString::to_string).collect(),
                set_in_file: state.set_in_file,
                key: state.key,
            })
            .collect()
    };
    let project = |(id, root): &(ProjectId, ProjectRoot)| {
        let entry = loaded.overrides_for(root.as_str());
        ProjectSettings {
            project_id: project_id_to_wire(*id),
            settings: loaded.settings_for(Some(root.as_str())).clone(),
            status: status(loaded.project_states(root.as_str())),
            own_variables: entry.map(|entry| entry.own_variables()).unwrap_or_default(),
            problems: entry
                .into_iter()
                .flat_map(|entry| entry.entry_problems())
                .map(ToString::to_string)
                .collect(),
        }
    };
    ServerMessage::Settings {
        settings: Box::new(loaded.settings.clone()),
        version: loaded.version.clone(),
        status: status(loaded.setting_states()),
        problems: loaded
            .file_problems()
            .iter()
            .map(ToString::to_string)
            .collect(),
        projects: projects.iter().map(project).collect(),
    }
}

/// Claude's plan usage as last read, as it is: the provider worked out the
/// windows, their names, order and status.
pub(crate) fn usage(report: &UsageReport) -> ServerMessage {
    let window = |window: &PlanWindow| WireUsageWindow {
        id: window.id.clone(),
        label: window.label.clone(),
        used_percent: window.used_percent,
        resets_at_ms: window.resets_at_ms,
        status: match window.status {
            WindowStatus::Allowed => WireUsageStatus::Allowed,
            WindowStatus::Limited => WireUsageStatus::Limited,
        },
    };
    ServerMessage::Usage(WireUsage {
        provider: WireProvider::Claude,
        available: report.usage.available,
        plan: report.usage.plan.clone(),
        windows: report.usage.windows.iter().map(window).collect(),
        checked_at_ms: report.checked_at_ms,
        stale: report.stale,
    })
}

/// The providers this daemon has (today Claude alone), each with its setup
/// as its status monitor last checked it.
pub(crate) fn providers(claude: &StatusReport) -> ServerMessage {
    ServerMessage::Providers {
        providers: vec![provider_status(claude)],
    }
}

/// Claude's setup, as the status monitor last checked it.
fn provider_status(report: &StatusReport) -> WireProviderStatus {
    let (program, sign_in) = match &report.status {
        None => (WireProgram::Unchecked, WireSignIn::Unknown),
        Some(status) => (program(&status.program), sign_in(&status.sign_in)),
    };
    WireProviderStatus {
        provider: WireProvider::Claude,
        checking: report.checking,
        checked_at_ms: report.checked_at_ms,
        program,
        sign_in,
        models: report
            .status
            .iter()
            .flat_map(|status| &status.models)
            .map(|model| WireModel {
                value: model.value.clone(),
                label: model.display_name.clone(),
                description: model.description.clone(),
                efforts: model.efforts.clone(),
                default: model.default,
            })
            .collect(),
    }
}

fn program(program: &Program) -> WireProgram {
    let path = |path: &std::path::Path| path.display().to_string();
    match program {
        Program::Missing { error, explicit } => {
            let (reason, at) = match error {
                FindError::NotInstalled => match explicit {
                    Some(explicit) => (WireMissing::NotAtPath, Some(path(explicit))),
                    None => (WireMissing::NotInstalled, None),
                },
                FindError::RefusedWrapper(wrapper) => (WireMissing::Launcher, Some(path(wrapper))),
                FindError::RelativePath(relative) => {
                    (WireMissing::RelativePath, Some(path(relative)))
                }
            };
            WireProgram::Missing { reason, path: at }
        }
        Program::Found {
            path: found,
            found_by,
            version,
        } => WireProgram::Found {
            path: path(found),
            found_by: match found_by {
                FoundBy::Explicit => WireFoundBy::Setting,
                FoundBy::Path => WireFoundBy::Path,
                FoundBy::InstallFolder => WireFoundBy::InstallFolder,
            },
            version: match version {
                Ok(VersionStatus::Tested(version)) => WireVersion::Tested {
                    version: version.to_string(),
                },
                Ok(VersionStatus::Newer {
                    version,
                    newest_tested,
                }) => WireVersion::Newer {
                    version: version.to_string(),
                    newest_tested: newest_tested.to_string(),
                },
                Err(VersionError::TooOld {
                    version,
                    oldest_tested,
                }) => WireVersion::TooOld {
                    version: version.to_string(),
                    oldest_tested: oldest_tested.to_string(),
                },
                Err(err) => WireVersion::Unknown {
                    reason: err.to_string(),
                },
            },
        },
    }
}

fn sign_in(sign_in: &SignIn) -> WireSignIn {
    match sign_in {
        SignIn::Unknown => WireSignIn::Unknown,
        SignIn::Plan(plan) => WireSignIn::Plan { plan: plan.clone() },
        SignIn::Platform(id) => WireSignIn::Platform {
            id: id.clone(),
            label: platform_label(id),
        },
        SignIn::NoPlan => WireSignIn::NoPlan,
        SignIn::Failed(reason) => WireSignIn::Failed {
            reason: reason.clone(),
        },
    }
}

/// The machine this daemon runs on and its user, as `welcome` names them.
/// Read once: neither changes while the daemon runs.
pub(crate) fn machine() -> WireMachine {
    static MACHINE: std::sync::OnceLock<WireMachine> = std::sync::OnceLock::new();
    MACHINE
        .get_or_init(|| WireMachine {
            user: first_named([whoami::realname(), whoami::username()]),
            host: first_named([whoami::devicename(), whoami::hostname()]),
        })
        .clone()
}

/// The first of `names` the system could tell and that is not blank.
fn first_named<E, const N: usize>(names: [Result<String, E>; N]) -> String {
    names
        .into_iter()
        .filter_map(Result::ok)
        .map(|name| name.trim().to_owned())
        .find(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

#[cfg(test)]
mod tests {
    use oneiric_core::{ProjectRoot, Timestamp};
    use oneiric_provider_claude::PlanUsage;

    use super::*;

    /// `wire` as the domain has it, with no settings.
    fn to_domain(wire: WireCommand) -> Command {
        command(wire, &Settings::default())
    }

    #[test]
    fn usage_goes_out_as_the_provider_worked_it_out() {
        let window = |id: &str, percent: f32, status| PlanWindow {
            id: id.into(),
            label: format!("{id} label"),
            used_percent: percent,
            resets_at_ms: Some(5),
            status,
        };
        let report = UsageReport {
            usage: PlanUsage {
                available: true,
                plan: Some("Claude Max".into()),
                windows: vec![
                    window("seven_day", 100., WindowStatus::Limited),
                    window("Fable", 3., WindowStatus::Allowed),
                ],
            },
            checked_at_ms: 9,
            stale: true,
        };
        let wire_window = |id: &str, percent: f32, status| WireUsageWindow {
            id: id.into(),
            label: format!("{id} label"),
            used_percent: percent,
            resets_at_ms: Some(5),
            status,
        };
        assert_eq!(
            usage(&report),
            ServerMessage::Usage(WireUsage {
                provider: WireProvider::Claude,
                available: true,
                plan: Some("Claude Max".into()),
                windows: vec![
                    wire_window("seven_day", 100., WireUsageStatus::Limited),
                    wire_window("Fable", 3., WireUsageStatus::Allowed),
                ],
                checked_at_ms: 9,
                stale: true,
            })
        );
    }

    #[test]
    fn a_machine_is_named_by_the_first_name_the_system_tells() {
        let denied = || Err(std::io::Error::other("denied"));
        assert_eq!(
            first_named([Ok::<_, std::io::Error>("  ".into()), Ok("eryk".into())]),
            "eryk"
        );
        assert_eq!(first_named([denied(), Ok("Eryk H".into())]), "Eryk H");
        assert_eq!(first_named([denied(), denied()]), "unknown");
        let machine = machine();
        assert!(!machine.user.is_empty() && !machine.host.is_empty());
    }

    #[test]
    fn a_thread_leaves_as_its_row() {
        let row = Thread {
            created_by: None,
            family: ThreadId::new(1),
            unprompted: false,
            sending_queued: false,
            context: None,
            effort: None,
            model: None,
            reading_issue: false,
            id: ThreadId::new(2),
            project_id: Some(ProjectId::new(4)),
            title: "t".into(),
            created_at: Timestamp::from_millis(5),
            archived_at: Some(Timestamp::from_millis(7)),
            turns: 0,
            turn: None,
            last_outcome: None,
            ended: None,
            queue: Vec::new(),
            queued: 0,
            queue_paused: false,
            auto_resume: Some(false),
            provider_session: None,
            retryable: Default::default(),
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        };
        assert_eq!(
            change(&Change::ThreadUpserted {
                seq: 9,
                thread: Box::new(row)
            }),
            ServerMessage::ThreadUpserted {
                seq: 9,
                thread: Box::new(WireThread {
                    ended_turn: None,
                    created_by: None,
                    context: None,
                    effort: None,
                    model: None,
                    thread_id: protocol::ThreadId::new(2),
                    project_id: Some(protocol::ProjectId::new(4)),
                    title: "t".into(),
                    created_at_ms: 5,
                    archived_at_ms: Some(7),
                    status: WireThreadStatus::Idle,
                    approvals: Vec::new(),
                    queue: Vec::new(),
                    queue_paused: false,
                    auto_resume: Some(false),
                    retry_turns: Vec::new(),
                    permission_mode: None,
                    worktree: None,
                    git: None,
                    seed: None,
                    terminal: None,
                }),
            }
        );
    }

    #[test]
    fn a_threads_status_leaves_on_its_row() {
        let waiting = Thread {
            created_by: None,
            family: ThreadId::new(1),
            unprompted: false,
            sending_queued: false,
            context: None,
            effort: None,
            model: None,
            reading_issue: false,
            id: ThreadId::new(2),
            project_id: None,
            title: "t".into(),
            created_at: Timestamp::from_millis(5),
            archived_at: None,
            turns: 1,
            turn: Some(oneiric_core::CurrentTurn {
                attachments: Vec::new(),
                turn: 1,
                text: Some("hi".into()),
                started_at: Timestamp::from_millis(6),
                waiting: Some(Some(Timestamp::from_millis(9_000))),
                approvals: Vec::new(),
                stopping: false,
            }),
            last_outcome: None,
            ended: None,
            queue: Vec::new(),
            queued: 0,
            queue_paused: false,
            auto_resume: None,
            provider_session: Some("s".into()),
            retryable: Default::default(),
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        };
        assert_eq!(
            thread(&waiting).status,
            WireThreadStatus::WaitingForUsageLimit {
                resets_at_ms: Some(9_000)
            }
        );
        let running = Thread {
            turn: Some(oneiric_core::CurrentTurn {
                attachments: Vec::new(),
                turn: 1,
                text: Some("hi".into()),
                started_at: Timestamp::from_millis(6),
                waiting: None,
                approvals: Vec::new(),
                stopping: false,
            }),
            ..waiting.clone()
        };
        assert_eq!(thread(&running).status, WireThreadStatus::Running);
        let asking = Thread {
            turn: Some(oneiric_core::CurrentTurn {
                attachments: Vec::new(),
                turn: 1,
                text: Some("hi".into()),
                started_at: Timestamp::from_millis(6),
                waiting: None,
                approvals: vec![oneiric_core::PendingApproval {
                    request: oneiric_core::ApprovalRequest {
                        asked_by: Some(oneiric_core::Asker {
                            agent_id: "a1".into(),
                            agent_type: Some("general-purpose".into()),
                            description: None,
                            workflow: None,
                        }),
                        request_id: "r1".into(),
                        tool: "Edit".into(),
                        subject: "src/lib.rs".into(),
                        description: Some("lib.rs".into()),
                        tool_call: None,
                        kind: oneiric_core::RequestKind::Tool,
                        always: None,
                    },
                    requested_at: Timestamp::from_millis(8),
                }],
                stopping: false,
            }),
            ..waiting
        };
        let limited = Thread {
            turn: None,
            last_outcome: Some(oneiric_core::TurnOutcome::UsageLimited {
                resets_at: Some(Timestamp::from_millis(9_000)),
            }),
            ..running
        };
        assert_eq!(
            thread(&limited).status,
            WireThreadStatus::UsageLimited {
                resets_at_ms: Some(9_000)
            }
        );
        let failed = Thread {
            last_outcome: Some(oneiric_core::TurnOutcome::Failed {
                message: "x".into(),
            }),
            ..limited
        };
        assert_eq!(thread(&failed).status, WireThreadStatus::Failed);
        assert_eq!(thread(&failed).ended_turn, None);
        let told = Thread {
            ended: Some(1),
            ..failed
        };
        assert_eq!(thread(&told).ended_turn, Some(1));
        let row = thread(&asking);
        assert_eq!(row.status, WireThreadStatus::NeedsApproval);
        assert_eq!(
            row.approvals,
            [WireApproval {
                asked_by: Some(WireAsker {
                    agent_id: "a1".into(),
                    agent_type: Some("general-purpose".into()),
                    description: None,
                    workflow: None,
                }),
                request_id: "r1".into(),
                tool: "Edit".into(),
                subject: "src/lib.rs".into(),
                description: Some("lib.rs".into()),
                tool_call: None,
                kind: WireRequestKind::Tool,
                requested_at_ms: 8,
                always: None,
            }]
        );
    }

    #[test]
    fn an_answer_to_an_approval_arrives_as_the_users_decision() {
        assert_eq!(
            to_domain(WireCommand::ResolveApproval {
                thread_id: protocol::ThreadId::new(4),
                request_id: "r1".into(),
                decision: WireApprovalDecision::Allow,
            }),
            Command::ResolveApproval {
                thread_id: ThreadId::new(4),
                request_id: "r1".into(),
                decision: ApprovalDecision::Allow,
            }
        );
    }

    #[test]
    fn a_message_arrives_as_typed() {
        assert_eq!(
            to_domain(WireCommand::SendMessage {
                attachments: Vec::new(),
                thread_id: protocol::ThreadId::new(4),
                text: " hi ".into(),
            }),
            Command::SendMessage {
                thread_id: ThreadId::new(4),
                message: " hi ".into(),
            }
        );
    }

    #[test]
    fn stopping_a_task_names_it_and_its_thread() {
        assert_eq!(
            to_domain(WireCommand::StopTask {
                thread_id: protocol::ThreadId::new(4),
                task_id: "a1".into(),
            }),
            Command::StopTask {
                thread_id: ThreadId::new(4),
                task_id: "a1".into(),
            }
        );
    }

    #[test]
    fn a_stop_names_its_thread() {
        assert_eq!(
            to_domain(WireCommand::StopTurn {
                thread_id: protocol::ThreadId::new(4),
            }),
            Command::StopTurn {
                thread_id: ThreadId::new(4),
            }
        );
    }

    #[test]
    fn a_project_leaves_as_its_row() {
        let row = Project {
            id: ProjectId::new(4),
            name: "oneiric".into(),
            root: ProjectRoot::from_stored("/work/oneiric".into()),
            created_at: Timestamp::from_millis(5),
            archived_at: None,
            new_threads_in_worktree: false,
        };
        assert_eq!(
            change(&Change::ProjectUpserted {
                seq: 3,
                project: row
            }),
            ServerMessage::ProjectUpserted {
                seq: 3,
                project: WireProject {
                    project_id: protocol::ProjectId::new(4),
                    name: "oneiric".into(),
                    root: "/work/oneiric".into(),
                    created_at_ms: 5,
                    archived_at_ms: None,
                    new_threads_in_worktree: false,
                },
            }
        );
    }

    #[test]
    fn commands_arrive_as_domain_commands() {
        assert_eq!(
            to_domain(WireCommand::RenameThread {
                thread_id: protocol::ThreadId::new(3),
                title: "x".into()
            }),
            Command::RenameThread {
                thread_id: ThreadId::new(3),
                title: "x".into()
            }
        );
        assert_eq!(
            to_domain(WireCommand::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "x".into(),
                project_id: Some(protocol::ProjectId::new(2)),
            }),
            Command::CreateThread {
                setup: Default::default(),
                issue: None,
                model: None,
                title: "x".into(),
                project_id: Some(ProjectId::new(2)),
            }
        );
    }

    #[test]
    fn every_setting_gets_a_status_and_the_file_its_problems() {
        let loaded = oneiric_settings::parse(r#"{ "log": { "level": "loud" } }"#);
        let rust_log = SettingOverride {
            source: "RUST_LOG".into(),
            value: "debug".into(),
        };
        let ServerMessage::Settings {
            status, problems, ..
        } = settings(&loaded, &[("log.level".into(), rust_log.clone())], &[])
        else {
            panic!("not settings");
        };
        assert_eq!(problems, Vec::<String>::new());
        let level = status
            .iter()
            .find(|s| s.key == "log.level")
            .unwrap_or_else(|| panic!("{status:?}"));
        let keys: Vec<&str> = status.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, oneiric_settings::setting_keys());
        for other in status.iter().filter(|s| s.key != "log.level") {
            assert!(!other.set_in_file && other.problems.is_empty(), "{other:?}");
            assert_eq!(other.overridden_by, None);
        }
        assert_eq!(level.key, "log.level");
        assert!(!level.set_in_file);
        assert_eq!(level.overridden_by, Some(rust_log));
        assert!(level.problems[0].contains("loud"), "{:?}", level.problems);

        let broken = oneiric_settings::parse(r#"{ "log": "#);
        let ServerMessage::Settings {
            status, problems, ..
        } = settings(&broken, &[], &[])
        else {
            panic!("not settings");
        };
        assert!(problems[0].contains("line 1"), "{problems:?}");
        assert_eq!(status[0].problems, Vec::<String>::new());
        assert_eq!(status[0].overridden_by, None);
    }

    /// The daemon's one provider, Claude, as the providers message has it.
    fn status_of(report: StatusReport) -> WireProviderStatus {
        match providers(&report) {
            ServerMessage::Providers { providers } => match &providers[..] {
                [claude] => claude.clone(),
                other => panic!("expected Claude alone: {other:?}"),
            },
            other => panic!("not the providers: {other:?}"),
        }
    }

    #[test]
    fn an_unchecked_claude_says_nothing_yet() {
        let status = status_of(StatusReport {
            status: None,
            checking: true,
            checked_at_ms: None,
        });
        assert!(status.checking);
        assert_eq!(status.program, WireProgram::Unchecked);
        assert_eq!(status.sign_in, WireSignIn::Unknown);
    }

    #[test]
    fn a_found_claude_goes_out_with_its_version_and_plan() {
        let status = status_of(StatusReport {
            status: Some(oneiric_provider_claude::ClaudeStatus {
                program: Program::Found {
                    path: "C:/bin/claude.exe".into(),
                    found_by: FoundBy::InstallFolder,
                    version: Ok(VersionStatus::Newer {
                        version: oneiric_provider_claude::Version::new(2, 2, 0),
                        newest_tested: oneiric_provider_claude::NEWEST_TESTED,
                    }),
                },
                sign_in: SignIn::Platform("bedrock".into()),
                models: Vec::new(),
            }),
            checking: false,
            checked_at_ms: Some(4),
        });
        assert_eq!(status.checked_at_ms, Some(4));
        assert_eq!(
            status.program,
            WireProgram::Found {
                path: "C:/bin/claude.exe".into(),
                found_by: WireFoundBy::InstallFolder,
                version: WireVersion::Newer {
                    version: "2.2.0".into(),
                    newest_tested: oneiric_provider_claude::NEWEST_TESTED.to_string(),
                },
            }
        );
        assert_eq!(
            status.sign_in,
            WireSignIn::Platform {
                id: "bedrock".into(),
                label: "Amazon Bedrock".into(),
            }
        );
    }

    #[test]
    fn a_claude_not_at_the_set_path_names_that_path() {
        let missing = |error, explicit: Option<&str>| {
            program(&Program::Missing {
                error,
                explicit: explicit.map(std::path::PathBuf::from),
            })
        };
        assert_eq!(
            missing(FindError::NotInstalled, None),
            WireProgram::Missing {
                reason: WireMissing::NotInstalled,
                path: None,
            }
        );
        assert_eq!(
            missing(FindError::NotInstalled, Some("D:/claude.exe")),
            WireProgram::Missing {
                reason: WireMissing::NotAtPath,
                path: Some("D:/claude.exe".into()),
            }
        );
        assert_eq!(
            missing(FindError::RefusedWrapper("C:/npm/claude.cmd".into()), None),
            WireProgram::Missing {
                reason: WireMissing::Launcher,
                path: Some("C:/npm/claude.cmd".into()),
            }
        );
    }

    #[test]
    fn a_claude_too_old_says_which_version_is_needed() {
        let found = program(&Program::Found {
            path: "C:/bin/claude.exe".into(),
            found_by: FoundBy::Explicit,
            version: Err(VersionError::TooOld {
                version: oneiric_provider_claude::Version::new(2, 0, 1),
                oldest_tested: oneiric_provider_claude::OLDEST_TESTED,
            }),
        });
        assert_eq!(
            found,
            WireProgram::Found {
                path: "C:/bin/claude.exe".into(),
                found_by: WireFoundBy::Setting,
                version: WireVersion::TooOld {
                    version: "2.0.1".into(),
                    oldest_tested: oneiric_provider_claude::OLDEST_TESTED.to_string(),
                },
            }
        );
    }
}
