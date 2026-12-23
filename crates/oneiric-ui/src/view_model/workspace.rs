//! [`WorkspaceModel`]: what the window shows, as plain data.
//!
//! The daemon sends rows: projects in creation order and threads most
//! recently changed first. The model keeps them as sent and works out what
//! the panels show from them:
//!
//! - the left sidebar's [`SidebarEntry`]s, a flat list (so it can be
//!   virtualized) of each project's header followed by its threads, then
//!   the threads in no project under a header of their own (Zed's sidebar
//!   flattens its project groups the same way), or, while the archive is
//!   open, what is archived in their place (as Zed's sidebar swaps its
//!   thread list for its history);
//! - the centre pane ([`Center`]): the selected thread, whose composer
//!   sends it a message (`send_message`) and whose approval cards
//!   ([`ApprovalCard`]) answer what its agent asks (`resolve_approval`),
//!   or a draft of a new thread in a project, whose composer sends
//!   `create_thread`;
//! - a rename of a project or thread, edited in its sidebar row, which
//!   sends `rename_project` or `rename_thread`, and archiving or
//!   unarchiving one, or deleting it once its [`DeletePrompt`] is
//!   confirmed;
//! - the status banner over the centre pane, while the daemon is out of
//!   reach or the last command did not go through;
//! - the status bar's usage meter ([`UsageMeter`]), from the plan usage
//!   the daemon last sent.
//!
//! Which groups are collapsed, whether the sidebar is, and what is
//! selected are this window's own state, never sent to the daemon.
//!
//! The model keeps the state and answers for it; how the sidebar is laid
//! out (`sidebar`), how the status line and banner word things (`status`),
//! what the approval cards say (`approvals`) and which submissions are in flight (`submissions`) are worked out in
//! modules of their own. Fixtures for the gallery and tests are in
//! `fixtures`.

use std::collections::{HashMap, HashSet};

use oneiric_protocol::composer::{WireAttachment, WirePlace, WireThreadSetup, WireUserMessage};
use oneiric_protocol::git::{WireChangesSource, WireGitAction, WireGitRun, WireGitStatus};
use oneiric_protocol::github::{WireGithub, WirePullRequest};
use oneiric_protocol::open_items::{WireOpenItemKind, WireOpenItems};
use oneiric_protocol::providers::WireProviderStatus;
use oneiric_protocol::usage::WireUsage;
use oneiric_protocol::{
    ProjectId, ThreadId, WireApproval, WireApprovalDecision, WireCommand, WireContextUse,
    WireCreatedBy, WireMachine, WirePermissionMode, WireProject, WireQueuedMessage, WireThread,
    WireThreadStatus, WireWorktree, WireWorktreeStatus,
};

pub use self::git::{CommitBoxState, CommitDraft, GitClick, GitGuard, GuardAnswer};
use self::submissions::{Pending, Submissions};
use super::auto_resume::{self, AutoResumeChoice, AutoResumeOption};
use super::cards::PendingAsk;
use super::changes::{ChangesModel, ChangesRequest};
use super::commits;
use super::composer::{Chosen, ComposerList, ComposerModel, MentionSearch, Suggestions};
use super::context_meter::ContextMeter;
use super::git_panel::DateFormat;
use super::mode_choice::{self, ModeChoice};
use super::model_choice::{self, ModelChoice, ProviderModels};
use super::open_items::{OpenItemRow, OpenItemsModel, OpenedItem};
use super::pull_request_panel::{Followed, PullRequestPanel};
use super::start_from::{
    NoStartPoints, StartList, StartPick, StartPicker, StartPoints, StartSearch,
};
use super::subagents::SubagentsModel;
use super::terminals::{Excerpt, TerminalsModel, message_with};
use super::transcript::{Actions, CreatedThread, Row as TranscriptRow, TranscriptModel};
use super::updates::UpdateNews;
use super::usage::UsageMeter;
use super::{CommandOutcome, ConnectionStatus, NOT_CONNECTED, SubmissionId, composer_ready};

/// The draft's composer's placeholder: what is typed is the new thread's
/// first message.
pub const TASK_PLACEHOLDER: &str = "Describe a task, paste an error, or drop a file…";
/// The same for a draft whose thread runs a program in a terminal.
const TERMINAL_PLACEHOLDER: &str = "A command to run, like codex, or nothing for a shell…";
/// A composer's placeholder while there is no daemon to send to.
pub const OFFLINE_PLACEHOLDER: &str = "Can’t send while disconnected";
/// What "Open pull request" sends the thread's agent.
const OPEN_PULL_REQUEST: &str = "Open a pull request for these changes.";
/// The selected thread's composer's placeholder, as the design labels it.
pub const MESSAGE_PLACEHOLDER: &str = "Message";

mod approvals;
mod fixtures;
mod git;
pub use self::fixtures::{
    CHANGES_FIXTURES, CONVERSATION_FIXTURES, GITHUB_FIXTURES, HISTORY_FIXTURES,
    PULL_REQUESTS_FIXTURES, SUBAGENTS_FIXTURES, TERMINAL_FIXTURES, TerminalFixture,
};
mod queue;
mod settings;
mod setup;
mod sidebar;
mod status;
mod submissions;
mod tasks;
mod title_bar;
mod unsent;

pub(super) use self::approvals::one_line;
pub use self::approvals::{ALLOW_ALL_EDITS_LABEL, ALWAYS_ALLOW_LABEL, AlwaysButton, ApprovalCard};
pub use self::queue::{QUEUE_PLACEHOLDER, QueueEntry, QueueList};
use self::settings::ThreadSettings;
pub use self::setup::{
    RETRY_SETUP_LABEL, SKIP_SETUP_LABEL, SetupStepRow, SetupSteps, StepError, StepState,
};
pub use self::sidebar::{RowStatus, SidebarEntry};
pub use self::status::Banner;

/// What a terminal thread that runs the shell alone is called at first.
const TERMINAL_THREAD_TITLE: &str = "Terminal";

/// The label of the group of threads that belong to no project.
pub const NO_PROJECT: &str = "No project";

/// A project as the daemon sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub id: ProjectId,
    pub name: String,
    /// Its folder, an absolute path on the daemon's machine.
    pub root: String,
    /// Archived: listed in the archive with all its threads.
    pub archived: bool,
    /// Whether its last new thread asked for a worktree: a draft in it
    /// starts with the same choice.
    pub new_threads_in_worktree: bool,
}

/// A thread as the daemon sent it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRow {
    pub id: ThreadId,
    pub project_id: Option<ProjectId>,
    pub title: String,
    /// When the daemon created it, in milliseconds since the Unix epoch.
    pub created_at_ms: u64,
    /// Archived: listed in the archive.
    pub archived: bool,
    /// What it is doing, as the daemon says.
    pub status: WireThreadStatus,
    /// The tool calls its agent waits for an answer to, oldest first.
    pub approvals: Vec<WireApproval>,
    /// Messages waiting to be sent, in the order they go.
    pub queue: Vec<WireQueuedMessage>,
    /// Whether the queue waits for the user.
    pub queue_paused: bool,
    /// Its own choice of auto-resume after a usage limit; `None` follows
    /// the setting.
    pub auto_resume: Option<bool>,
    /// The turns that offer Retry, oldest first (the row's `retry_turns`).
    pub retry_turns: Vec<u64>,
    /// The permission mode it keeps as its own; `None` follows the
    /// setting.
    pub permission_mode: Option<WirePermissionMode>,
    /// Its own git worktree, if it was started in one.
    pub worktree: Option<WireWorktree>,
    /// The git action it runs, or ran last.
    pub git: Option<WireGitRun>,
    /// The model it keeps as its own.
    pub model: Option<String>,
    /// How hard its model thinks: its own choice.
    pub effort: Option<String>,
    /// How much of its model's context its conversation takes.
    pub context: Option<WireContextUse>,
    /// What goes before the first message sent to it (an issue it
    /// started from), until its first turn.
    pub seed: Option<String>,
    /// The agent that created it, if one did.
    pub created_by: Option<WireCreatedBy>,
    /// The command it runs in a terminal in place of a conversation, if it
    /// does; empty for a shell alone.
    pub terminal: Option<String>,
}

/// What a thread's composer says about its ready worktree, at the end of
/// its hint line (the design's "eng-412 · worktree").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeHint {
    pub text: String,
    /// The worktree's folder.
    pub tooltip: String,
}

impl ThreadRow {
    /// The sidebar group the thread is listed in.
    pub fn group(&self) -> Group {
        Group::of(self.project_id)
    }
}

/// A group of threads in the sidebar: one project's, or those in none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    Project(ProjectId),
    NoProject,
}

impl Group {
    /// The group of a thread whose `project_id` this is.
    pub fn of(project_id: Option<ProjectId>) -> Self {
        project_id.map_or(Group::NoProject, Group::Project)
    }

    /// The `project_id` a thread created in this group is sent with.
    pub fn project_id(self) -> Option<ProjectId> {
        match self {
            Group::Project(id) => Some(id),
            Group::NoProject => None,
        }
    }
}

/// A project or thread that a rename or an archive acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    Project(ProjectId),
    Thread(ThreadId),
}

/// Text to put back where the user typed it, after a command that did not
/// go through (or may not have): see [`WorkspaceModel::command_outcome`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restore {
    /// A new thread's first message, into the draft's composer.
    Composer(String),
    /// A message, into that thread's composer.
    Message(ThreadId, String),
    /// A name, into the rename that opened again.
    Rename(String),
}

/// A thread this window created ([`CommandOutcome::Created`]) and the
/// group of the draft it was written in: it takes the draft's place when
/// its row arrives, if that draft is still the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Opening {
    thread: ThreadId,
    draft: Group,
}

/// What deleting a project or thread asks before it is sent: what goes
/// and what stays, and what the button that deletes says. A project's
/// prompt keeps the threads it named, so the daemon can refuse the delete
/// if the project has others by the time it arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletePrompt {
    pub target: Target,
    pub title: String,
    pub body: String,
    pub confirm: String,
    /// The project's threads, archived ones too; empty for a thread.
    pub thread_ids: Vec<ThreadId>,
}

/// What the centre pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Selection {
    /// A thread.
    Thread(ThreadId),
    /// A new thread, not yet sent, in a group: the composer creates it.
    Draft(Group),
}

/// What the centre pane shows, ready to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Center {
    /// The selected thread: its title, and its project's name (or
    /// [`NO_PROJECT`]).
    Thread { title: String, project: String },
    /// The selected thread, whose agent runs in a terminal: the terminal
    /// takes the conversation's place. `waiting` says why it is not there
    /// yet, or cannot be.
    Terminal {
        title: String,
        waiting: Option<String>,
    },
    /// A new thread in `project` (its name), to be run in `root` (`None`
    /// for no project). The composer is shown. `worktree` is whether it is
    /// to work in a git worktree of its own; `None` for no project, or one
    /// with no git repository to make one of.
    Draft {
        project: String,
        root: Option<String>,
        worktree: Option<bool>,
    },
}

/// What the right pane shows, as Zed's dock shows one panel at a time:
/// the review (Changes and History), the subagents, or the pull requests.
/// Each has a button at the status bar's end that shows it, or hides the
/// pane while it is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RightPanel {
    Review,
    Subagents,
    PullRequests,
}

/// The right pane's tabs: a thread's changes, and its history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RightTab {
    Changes,
    History,
}

impl RightTab {
    pub const ALL: [RightTab; 2] = [RightTab::Changes, RightTab::History];

    /// The tab's name.
    pub fn label(self) -> &'static str {
        match self {
            RightTab::Changes => "Changes",
            RightTab::History => "History",
        }
    }

    /// What the tab shows while it has nothing to show, worded as Zed
    /// words its own empty panels.
    pub fn placeholder(self) -> &'static str {
        match self {
            RightTab::Changes => "No changes yet",
            RightTab::History => "No history yet",
        }
    }
}

/// The item that deletes a thread (it asks first): in a thread's menu
/// and the Thread menu.
pub const DELETE_THREAD_LABEL: &str = "Delete thread…";
/// A thread being written, as the title bar names it, and the item and
/// button that start one.
pub const NEW_THREAD_LABEL: &str = "New thread";

/// What the right pane's full-screen button does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullScreenToggle {
    /// Let the pane fill the window.
    Enter,
    /// Put it back in its place.
    Exit,
}

impl FullScreenToggle {
    /// The button's name.
    pub fn label(self) -> &'static str {
        match self {
            FullScreenToggle::Enter => "Full screen",
            FullScreenToggle::Exit => "Exit full screen",
        }
    }
}

/// What fills the sidebar over its footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarBody {
    /// Connected, with no project or thread to list: a placeholder that
    /// adds a project. It is the first run, or everything is archived (the
    /// footer's clock still shows that).
    Placeholder,
    /// Nothing to list: the daemon has not sent anything (it is out of
    /// reach).
    Empty,
    /// The projects and threads, or what is archived
    /// ([`WorkspaceModel::entries`]).
    List,
}

/// A project's or thread's context menu: Rename, then Archive (or
/// Unarchive for what is archived), then Delete…, which asks first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowMenu {
    pub target: Target,
    /// The row is the selection, the one F2 and Del act on.
    pub selected: bool,
    pub archived: bool,
}

impl RowMenu {
    /// The item that archives the row, or unarchives it.
    pub fn archive_label(self) -> &'static str {
        if self.archived {
            "Unarchive"
        } else {
            "Archive"
        }
    }

    /// The item that deletes it, naming what goes (it asks first).
    pub fn delete_label(self) -> &'static str {
        match self.target {
            Target::Project(_) => "Delete project…",
            Target::Thread(_) => DELETE_THREAD_LABEL,
        }
    }

    /// Whether Rename shows F2: only on the selection, which F2 renames.
    pub fn shows_rename_key(self) -> bool {
        self.selected
    }

    /// Whether Delete… shows Del: only on a selected thread, the one thing
    /// Del deletes.
    pub fn shows_delete_key(self) -> bool {
        self.selected && matches!(self.target, Target::Thread(_))
    }
}

/// The account the title bar's avatar stands for: who the daemon runs as
/// and where, as an avatar's initial, a name and a machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// One letter for the avatar; empty before the daemon has said who.
    pub initial: String,
    pub name: String,
    /// The daemon's machine, once known.
    pub host: Option<String>,
}

impl Account {
    /// What assistive technology announces for the avatar: `name | host`.
    pub fn label(&self) -> String {
        self.joined(" | ")
    }

    /// The account menu's heading: `name · host`.
    pub fn heading(&self) -> String {
        self.joined(" · ")
    }

    fn joined(&self, separator: &str) -> String {
        match &self.host {
            Some(host) => format!("{}{separator}{host}", self.name),
            None => self.name.clone(),
        }
    }
}

/// A thread the command palette searches: its title, with its project's
/// name to search by too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteThread {
    pub id: ThreadId,
    pub title: String,
    pub project: String,
}

/// State of the window: the connection's status, the rows the daemon
/// sends, what is selected and collapsed, and what became of this UI's
/// commands.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceModel {
    /// In creation order.
    projects: Vec<ProjectRow>,
    /// Most recently changed first.
    threads: Vec<ThreadRow>,
    collapsed: HashSet<Group>,
    /// Whether the sidebar shows the archive instead of the projects; it
    /// starts closed.
    archived_open: bool,
    selection: Selection,
    /// The draft's choice of a worktree, once the user made one; until
    /// then it is its project's last choice.
    draft_worktree: Option<bool>,
    /// What the draft starts from: an issue, and its worktree's base
    /// branch (ADR 0022).
    start: StartPicker,
    /// Whether each project's folder has a git repository, as the daemon
    /// last said when a draft in it asked.
    repositories: HashMap<ProjectId, bool>,
    /// The draft's choice of a model, once the user made one.
    draft_model: Option<String>,
    /// The draft's choice of how hard its model thinks, and of its
    /// permission mode, once the user made them.
    draft_effort: Option<String>,
    draft_mode: Option<WirePermissionMode>,
    /// What the composers hold besides their words, and offer (ADR 0025).
    composer: ComposerModel,
    /// The draft shown last, whose words the drafts' field holds.
    last_draft: Option<Selection>,
    /// The models the provider's program offers, as the daemon last sent
    /// them.
    models: Vec<ProviderModels>,
    /// What the daemon's settings say for threads with no choice of their
    /// own, by project.
    settings: ThreadSettings,
    /// The row whose name is being edited, if any: one at a time.
    renaming: Option<Target>,
    /// A thread this window created, to select when its row arrives (the
    /// daemon names the thread before its row comes).
    opening: Option<Opening>,
    /// That thread, once it has been selected, until the view takes it
    /// ([`Self::take_opened`]) to give it focus.
    opened: Option<ThreadId>,
    sidebar_open: bool,
    /// The sidebar's width when last laid out with any, in logical pixels.
    sidebar_width: Option<f32>,
    /// Whether the right pane is shown.
    right_panel_open: bool,
    /// What the right pane shows.
    right_panel: RightPanel,
    /// The right pane's open tab.
    right_tab: RightTab,
    /// The right pane fills the window, the sidebar and centre hidden.
    right_panel_full_screen: bool,
    /// The sidebar's rows, rebuilt whenever what they show changes.
    entries: Vec<SidebarEntry>,
    status: ConnectionStatus,
    notice: Option<CommandOutcome>,
    /// Oneiric's own updates: what the account menu offers, and how one
    /// the user started goes.
    updates: UpdateNews,
    submissions: Submissions,
    /// Where the daemon runs, as it last said.
    machine: Option<WireMachine>,
    /// The plan usage the daemon last sent, for the usage meter.
    usage: Option<WireUsage>,
    /// Each thread's pull request, as the daemon last read it through the
    /// user's `gh` (ADR 0020).
    pull_requests: HashMap<ThreadId, WirePullRequest>,
    /// The time the sidebar's and the History tab's ages are worked out
    /// at, in milliseconds since the Unix epoch, as the view last said
    /// ([`Self::set_now`]).
    now_ms: u64,
    /// How far local time is ahead of UTC, in milliseconds, as the view
    /// last said ([`Self::set_utc_offset`]).
    utc_offset_ms: i64,
    /// What is open on the cards that ask to create threads.
    asked_opened: approvals::Opened,
    /// The conversation of the thread the daemon is asked to follow.
    transcript: TranscriptModel,
    /// That thread's subagents and background commands.
    subagents: SubagentsModel,
    /// That thread's git status.
    changes: ChangesModel,
    /// The git button's question, while it waits for an answer.
    git_guard: Option<GitGuard>,
    /// The commit message the daemon is asked to draft, or why it could
    /// not.
    commit_draft: Option<CommitDraft>,
    /// The commit box: whose message it holds, and the commit a message
    /// was sent over.
    commit_box: CommitBoxState,
    /// The subagent the daemon was last asked to follow.
    subagent_followed: Option<(ThreadId, String)>,
    /// That thread's pull requests, for the Pull requests panel.
    pull_request_panel: PullRequestPanel,
    /// The thread and pull request the daemon was last asked to follow
    /// for the panel.
    pull_requests_followed: Followed,
    /// Counts what may have changed in the panel, so its rows are laid out
    /// only then.
    pull_request_revision: u64,
    /// The open pull requests and issues at the sidebar's foot.
    open_items: OpenItemsModel,
    /// The selected thread's terminals, and each thread's panel.
    terminals: TerminalsModel,
    /// The draft's thread is to run a program in a terminal.
    draft_in_terminal: bool,
}

impl Default for WorkspaceModel {
    fn default() -> Self {
        Self {
            projects: Vec::new(),
            threads: Vec::new(),
            collapsed: HashSet::new(),
            archived_open: false,
            selection: Selection::Draft(Group::NoProject),
            draft_worktree: None,
            start: StartPicker::default(),
            repositories: HashMap::new(),
            draft_model: None,
            draft_effort: None,
            draft_mode: None,
            composer: ComposerModel::default(),
            last_draft: Some(Selection::Draft(Group::NoProject)),
            models: Vec::new(),
            settings: ThreadSettings::default(),
            renaming: None,
            opening: None,
            opened: None,
            sidebar_open: true,
            sidebar_width: None,
            right_panel_open: true,
            right_panel: RightPanel::Review,
            right_tab: RightTab::Changes,
            right_panel_full_screen: false,
            entries: Vec::new(),
            status: ConnectionStatus::Connecting,
            notice: None,
            updates: UpdateNews::default(),
            submissions: Submissions::default(),
            machine: None,
            usage: None,
            pull_requests: HashMap::new(),
            now_ms: 0,
            utc_offset_ms: 0,
            asked_opened: approvals::Opened::default(),
            transcript: TranscriptModel::default(),
            subagents: SubagentsModel::default(),
            changes: ChangesModel::default(),
            git_guard: None,
            commit_draft: None,
            commit_box: CommitBoxState::default(),
            subagent_followed: None,
            pull_request_panel: PullRequestPanel::default(),
            pull_requests_followed: Followed::default(),
            pull_request_revision: 0,
            open_items: OpenItemsModel::default(),
            terminals: TerminalsModel::default(),
            draft_in_terminal: false,
        }
    }
}

impl WorkspaceModel {
    pub fn projects(&self) -> &[ProjectRow] {
        &self.projects
    }

    /// Every thread, most recently changed first.
    pub fn threads(&self) -> &[ThreadRow] {
        &self.threads
    }

    /// The left sidebar's rows, top to bottom.
    pub fn entries(&self) -> &[SidebarEntry] {
        &self.entries
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// The selected thread; `None` while a new thread is being written.
    /// Thread › Rename and Delete act on it alone.
    pub fn selected_thread(&self) -> Option<ThreadId> {
        match self.selection {
            Selection::Thread(id) => Some(id),
            Selection::Draft(_) => None,
        }
    }

    /// The selected thread's conversation.
    pub fn transcript(&self) -> &TranscriptModel {
        &self.transcript
    }

    pub fn transcript_mut(&mut self) -> &mut TranscriptModel {
        &mut self.transcript
    }

    /// Follow the selected thread's conversation, if it is not followed
    /// yet: what was shown goes, and the thread to ask the daemon to
    /// follow (`None`: none) is returned. `None` when nothing changed.
    pub fn follow_selected(&mut self) -> Option<Option<ThreadId>> {
        let selected = self.selected_thread();
        if self.transcript.thread_id() == selected {
            return None;
        }
        self.transcript.show(selected);
        self.subagents.show(selected);
        self.changes.show(selected);
        self.pull_request_panel_mut().show(selected);
        Some(selected)
    }

    pub fn terminals(&self) -> &TerminalsModel {
        &self.terminals
    }

    pub fn terminals_mut(&mut self) -> &mut TerminalsModel {
        &mut self.terminals
    }

    /// Follow the selected thread's terminals while they can be seen; see
    /// [`TerminalsModel::follow`].
    pub fn follow_terminals(&mut self) -> Option<Option<ThreadId>> {
        let selected = self.selected_thread();
        let is_terminal = selected
            .and_then(|id| self.thread(id))
            .is_some_and(|thread| thread.terminal.is_some());
        self.terminals.follow(selected, is_terminal)
    }

    /// The conversation changed: list the commands in it for the terminal
    /// panel. Whether that changed anything.
    pub fn sync_agent_commands(&mut self) -> bool {
        // Only the panel shows them.
        let shown = self
            .selected_thread()
            .is_some_and(|id| self.terminals.is_open(id));
        let turns = if shown { self.transcript.turns() } else { &[] };
        self.terminals.agent_ran(turns)
    }

    /// Whether thread `id` takes messages: its agent is no program in a
    /// terminal.
    pub fn can_message(&self, id: ThreadId) -> bool {
        self.thread(id)
            .is_some_and(|thread| thread.terminal.is_none())
    }

    /// The name of thread `id`'s project, if it is in one.
    pub fn project_of(&self, id: ThreadId) -> Option<String> {
        let project = self.project(self.thread(id)?.project_id?)?;
        Some(project.name.clone())
    }

    /// The folder the selected thread works in: its worktree once ready,
    /// or its project's; none for one in no project.
    pub fn working_folder(&self) -> Option<std::path::PathBuf> {
        let thread = self.thread(self.selected_thread()?)?;
        let worktree = thread.worktree.as_ref().map(|worktree| &worktree.status);
        if let Some(WireWorktreeStatus::Ready { path }) = worktree {
            return Some(path.into());
        }
        Some(self.project(thread.project_id?)?.root.clone().into())
    }

    /// `at_ms` as the user's clock shows it: "14:23".
    pub fn clock(&self, at_ms: u64) -> String {
        let local = i64::try_from(at_ms).unwrap_or(0) + self.utc_offset_ms;
        let minutes = local.div_euclid(60_000).rem_euclid(24 * 60);
        format!("{:02}:{:02}", minutes / 60, minutes % 60)
    }

    /// The selected thread's git status, for the Changes tab.
    pub fn changes(&self) -> &ChangesModel {
        &self.changes
    }

    pub fn changes_mut(&mut self) -> &mut ChangesModel {
        &mut self.changes
    }

    /// What the History tab shows: the commits the selected thread's
    /// `HEAD` reaches, local apart from remote (ADR 0019), or why there
    /// are none.
    pub fn commits_body(&self) -> commits::CommitsBody {
        commits::body(self.changes.status())
    }

    /// The History tab's rows, local commits then remote ones, dates in
    /// `format`, ages as of [`Self::now_ms`].
    pub fn commit_rows(&self, format: DateFormat) -> Vec<commits::CommitRow> {
        commits::rows(
            self.changes.status(),
            self.now_ms,
            self.utc_offset_ms,
            format,
        )
    }

    /// Show the changes of the History tab's commit `short_sha` in the
    /// Changes tab, as Zed's row opens the commit's diff: what to read
    /// for it, unless it is already shown. The hash is git's abbreviation,
    /// as the mode menu's commits name theirs.
    pub fn open_commit(&mut self, short_sha: &str) -> Option<ChangesRequest> {
        self.right_tab = RightTab::Changes;
        self.changes.choose_source(WireChangesSource::Commit {
            sha: short_sha.to_owned(),
        })
    }

    /// Show `source`'s changes in the Changes tab, the right pane opened if
    /// it is hidden: what to read for it, unless it is already shown.
    pub fn open_changes(&mut self, source: WireChangesSource) -> Option<ChangesRequest> {
        self.right_panel_open = true;
        self.right_panel = RightPanel::Review;
        self.right_tab = RightTab::Changes;
        self.changes.choose_source(source)
    }

    /// What the conversation says while the selected thread has no turns
    /// yet: "Send a message to start Claude in acme-web".
    pub fn empty_label(&self) -> String {
        let project = self
            .selected_project()
            .and_then(|project| self.project(project));
        match project {
            Some(project) => format!("Send a message to start Claude in {}", project.name),
            None => "Send a message to start Claude".to_owned(),
        }
    }

    /// The selected thread's subagents and background commands.
    pub fn subagents(&self) -> &SubagentsModel {
        &self.subagents
    }

    pub fn subagents_mut(&mut self) -> &mut SubagentsModel {
        &mut self.subagents
    }

    /// Open subagent `task_id` in the subagents pane, showing the pane if
    /// it is not shown: what its row in the conversation does.
    pub fn open_subagent(&mut self, task_id: &str) {
        self.subagents.open(task_id);
        if !self.shows_panel(RightPanel::Subagents) {
            self.toggle_panel(RightPanel::Subagents);
        }
    }

    /// Follow the subagent open in the subagents pane, if it is not
    /// followed yet: the thread and task to ask the daemon to follow
    /// (`None`: none) is returned. `None` when nothing changed.
    pub fn follow_subagent(&mut self) -> Option<Option<(ThreadId, String)>> {
        let open = self.subagents.opened();
        if open == self.subagent_followed {
            return None;
        }
        self.subagent_followed.clone_from(&open);
        Some(open)
    }

    /// The selected thread's pull requests, for the Pull requests panel.
    pub fn pull_request_panel(&self) -> &PullRequestPanel {
        &self.pull_request_panel
    }

    /// The same, to change what it shows: it is laid out again.
    pub fn pull_request_panel_mut(&mut self) -> &mut PullRequestPanel {
        self.pull_request_revision += 1;
        &mut self.pull_request_panel
    }

    /// The same, to keep its text fields in step or ask it something once,
    /// which changes nothing it shows.
    pub fn pull_request_boxes(&mut self) -> &mut PullRequestPanel {
        &mut self.pull_request_panel
    }

    /// Changes whenever what the panel shows may have.
    pub fn pull_request_revision(&self) -> u64 {
        self.pull_request_revision
    }

    /// The project whose open pull requests and issues the sidebar's foot
    /// lists: the selected thread's, or the one a draft is for.
    pub fn open_items_project(&self) -> Option<ProjectId> {
        self.current_group().project_id()
    }

    /// The project whose open items the daemon should follow, if that
    /// changed since it was last asked: none while the sidebar is hidden,
    /// so GitHub is asked nothing for a list nobody sees.
    pub fn follow_open_items(&mut self) -> Option<Option<ProjectId>> {
        let wanted = self.open_items_project().filter(|_| self.sidebar_shown());
        self.open_items.follow(wanted)
    }

    /// `project_id`'s open items came.
    pub fn set_open_items(&mut self, project_id: ProjectId, items: WireOpenItems) {
        self.open_items.set(project_id, items);
    }

    /// The rows at the sidebar's foot; `None` when there is no list: no
    /// project, or its repository is not on GitHub.
    pub fn open_item_rows(&self) -> Option<Vec<OpenItemRow>> {
        let project = self.open_items_project()?;
        self.open_items
            .is_listed(project)
            .then(|| self.open_items.rows(project))
    }

    /// Whether the repository of the project shown is known to be on
    /// GitHub.
    pub fn on_github(&self) -> bool {
        self.open_items_project()
            .is_some_and(|project| self.open_items.is_listed(project))
    }

    /// The user asked for the next page of `kind`: whose to ask the daemon
    /// for. It shows as being read at once.
    pub fn read_more_open_items(&mut self, kind: WireOpenItemKind) -> Option<ProjectId> {
        let project = self.open_items_project()?;
        self.open_items.reading_more(project, kind);
        Some(project)
    }

    /// Hide the open items of a kind, or show them again.
    pub fn toggle_open_items(&mut self, kind: WireOpenItemKind) {
        self.open_items.toggle(kind);
    }

    /// Show open item `number`: a pull request in the Pull requests panel,
    /// which shows it for a thread, so while one is selected; anything
    /// else on its page, `url`.
    pub fn open_item(&mut self, kind: WireOpenItemKind, number: u64, url: &str) -> OpenedItem {
        if kind != WireOpenItemKind::PullRequest || self.selected_thread().is_none() {
            return OpenedItem::Page(url.to_owned());
        }
        self.pull_request_panel_mut().open_of_origin(number);
        if !self.shows_panel(RightPanel::PullRequests) {
            self.toggle_panel(RightPanel::PullRequests);
        }
        OpenedItem::Panel
    }

    /// What the daemon should follow for the Pull requests panel, if that
    /// changed since it was last asked: the selected thread, the pull
    /// request open and whether its diffs show, while the panel shows, nothing while it does not (so
    /// GitHub is asked nothing for a panel nobody sees). `None` when
    /// nothing changed.
    pub fn follow_pull_requests(&mut self) -> Option<Followed> {
        let wanted = if self.shows_panel(RightPanel::PullRequests) {
            self.pull_request_panel.follow()
        } else {
            Followed::default()
        };
        if wanted == self.pull_requests_followed {
            return None;
        }
        self.pull_requests_followed = wanted;
        Some(wanted)
    }

    /// The threads the selected thread's agents created, for the links
    /// under the calls that did; oldest first.
    pub fn created_threads(&self) -> Vec<CreatedThread> {
        let selected = self.selected_thread();
        let mut created: Vec<CreatedThread> = self
            .threads
            .iter()
            .filter_map(|thread| {
                let by = thread.created_by.as_ref()?;
                (Some(by.thread_id) == selected).then(|| CreatedThread {
                    tool_call: by.tool_call.clone().unwrap_or_default(),
                    thread_id: thread.id,
                    title: thread.title.clone(),
                })
            })
            .collect();
        created.sort_by_key(|created| created.thread_id.get());
        created
    }

    /// The open subagent's conversation, as rows.
    pub fn subagent_rows(&self) -> Vec<TranscriptRow> {
        self.subagents
            .subagent_rows(self.now_ms, &self.created_threads())
    }

    /// The selected thread's conversation, as rows, as of the time the
    /// view last gave ([`Self::set_now`]).
    pub fn transcript_rows(&self) -> Vec<TranscriptRow> {
        let waiting = self
            .selected_thread()
            .and_then(|id| self.thread(id))
            .filter(|thread| {
                matches!(
                    thread.status,
                    WireThreadStatus::NeedsApproval | WireThreadStatus::WaitingForUsageLimit { .. }
                )
            })
            .and_then(|thread| RowStatus::of(thread.status, self.now_ms));
        let asking = self.pending_ask();
        let selected = self.selected_thread();
        let retry_turns = selected
            .and_then(|id| self.thread(id))
            .map_or(&[][..], |thread| thread.retry_turns.as_slice());
        let retrying = selected.map_or_else(Vec::new, |id| self.submissions.retrying(id));
        let answering = selected.map_or_else(Vec::new, |id| self.submissions.answered(id));
        let header = waiting.as_ref().map(|status| {
            (
                asking
                    .as_ref()
                    .map_or(status.label.as_str(), |ask| ask.waiting_label()),
                status.tone,
            )
        });
        self.transcript.rows(
            self.now_ms,
            header,
            &Actions {
                retry_turns,
                retrying: &retrying,
                answering: &answering,
                approvals: &self.approvals(),
                created: &self.created_threads(),
                tasks: self
                    .subagents
                    .call_tasks(self.shows_panel(RightPanel::Subagents)),
                open_pull_request: self.offers_pull_request(),
                repository: matches!(self.changes.status(), Some(WireGitStatus::Repository(_))),
                git_running: self.git_bar().is_some_and(|bar| bar.busy.is_some()),
            },
        )
    }

    /// Whether the selected thread's changes can be asked to become a pull
    /// request: its repository has a remote, and it has none yet.
    fn offers_pull_request(&self) -> bool {
        let remote = matches!(
            self.changes.status(),
            Some(WireGitStatus::Repository(repo)) if repo.has_remote
        );
        remote
            && self
                .selected_thread()
                .is_some_and(|id| !self.pull_requests.contains_key(&id))
    }

    /// The command that asks the selected thread's agent to open a pull
    /// request ("Open pull request" under its last turn): a message, so
    /// the agent words it from what it did, and asks before it pushes.
    pub fn submit_open_pull_request(&mut self) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.selected_thread()?;
        self.submit(
            Pending::Message {
                thread_id,
                text: OPEN_PULL_REQUEST.to_owned(),
                attachments: Vec::new(),
            },
            WireCommand::SendMessage {
                thread_id,
                text: OPEN_PULL_REQUEST.to_owned(),
                attachments: Vec::new(),
            },
        )
    }

    /// The command that puts the files turn `turn` of the selected thread
    /// changed back as they were before it.
    pub fn submit_undo_turn(&mut self, turn: u64) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.selected_thread()?;
        self.submit(
            Pending::Git,
            WireCommand::RunGitAction {
                thread_id,
                action: WireGitAction::UndoTurn { turn },
                message: None,
                new_branch: false,
            },
        )
    }

    pub fn status(&self) -> &ConnectionStatus {
        &self.status
    }

    /// The connection's state. Once it is lost the plan usage is dropped
    /// (the meter hides): it can no longer be kept up to date, and the
    /// next daemon sends its own.
    pub fn set_status(&mut self, status: ConnectionStatus) {
        if status != ConnectionStatus::Connected {
            self.updates.disconnected();
            self.usage = None;
            if !self.pull_requests.is_empty() {
                self.pull_requests.clear();
                self.rebuild();
            }
        }
        // What Claude offers may be another daemon's to say next time.
        self.composer.forget_commands();
        self.status = status;
    }

    /// Text for the status line.
    pub fn status_label(&self) -> String {
        match self.updates.updating() {
            Some(updating) => updating.title,
            None => status::status_label(&self.status, self.notice.as_ref(), self.threads.len()),
        }
    }

    /// What the status line says about the last command, until the next
    /// submission: never [`CommandOutcome::Accepted`].
    pub fn notice(&self) -> Option<&CommandOutcome> {
        self.notice.as_ref()
    }

    /// The banner over the centre pane, if there is anything to say: the
    /// daemon is out of reach, or the last command did not go through.
    /// While connected with nothing to report there is none.
    pub fn banner(&self) -> Option<Banner> {
        self.updates
            .updating()
            .or_else(|| status::banner(&self.status, self.notice.as_ref()))
            .or_else(|| self.updates.failure())
    }

    /// Oneiric's own updates, as this window follows them.
    pub fn updates(&self) -> &UpdateNews {
        &self.updates
    }

    pub fn updates_mut(&mut self) -> &mut UpdateNews {
        &mut self.updates
    }

    /// What the sidebar shows: the list, or, with nothing in it, the
    /// placeholder that adds a project once connected, and a line saying
    /// there is nothing before. The archive is never open empty
    /// ([`Self::archived_open`]).
    pub fn sidebar_body(&self) -> SidebarBody {
        if !self.entries.is_empty() {
            SidebarBody::List
        } else if self.status == ConnectionStatus::Connected {
            SidebarBody::Placeholder
        } else {
            SidebarBody::Empty
        }
    }

    /// Whether the sidebar is drawn: open, and not given up to the right
    /// pane in full screen.
    pub fn sidebar_shown(&self) -> bool {
        self.sidebar_open && !self.right_panel_full_screen()
    }

    /// The width, in logical pixels, of the title bar's part over the
    /// sidebar while the sidebar is shown ([`Self::sidebar_shown`]):
    /// `measured`, the sidebar's width as last laid out. That is zero on
    /// the frame the sidebar comes back on (a hidden panel has none), so
    /// then the width it had when last measured, or `default` if it never
    /// was.
    pub fn sidebar_width(&mut self, measured: f32, default: f32) -> Option<f32> {
        if !self.sidebar_shown() {
            return None;
        }
        if measured > 0. {
            self.sidebar_width = Some(measured);
        }
        Some(self.sidebar_width.unwrap_or(default))
    }

    /// Whether the left sidebar is open; full screen hides it even so
    /// ([`Self::sidebar_shown`]).
    pub fn sidebar_open(&self) -> bool {
        self.sidebar_open
    }

    /// Collapse the left sidebar, or expand it again.
    pub fn toggle_sidebar(&mut self) {
        self.sidebar_open = !self.sidebar_open;
    }

    /// Whether the right pane is shown.
    pub fn right_panel_open(&self) -> bool {
        self.right_panel_open
    }

    /// What the right pane shows, while it is shown.
    pub fn right_panel(&self) -> RightPanel {
        self.right_panel
    }

    /// Whether the right pane shows `panel` now.
    pub fn shows_panel(&self, panel: RightPanel) -> bool {
        self.right_panel_open && self.right_panel == panel
    }

    /// Show `panel` in the right pane, or hide the pane if it shows it
    /// already, as a Zed dock's status bar button does. Another panel
    /// opens in the pane's place, not in full screen.
    pub fn toggle_panel(&mut self, panel: RightPanel) {
        if self.shows_panel(panel) {
            self.right_panel_open = false;
        } else {
            if self.right_panel != panel {
                self.right_panel_full_screen = false;
            }
            self.right_panel = panel;
            self.right_panel_open = true;
        }
    }

    /// Hide the right pane, or show it again. A pane hidden in full screen
    /// comes back in its place.
    pub fn toggle_right_panel(&mut self) {
        self.right_panel_open = !self.right_panel_open;
        self.right_panel_full_screen = false;
    }

    /// Whether the right pane fills the window (the sidebar and centre
    /// hidden); only while it is shown.
    pub fn right_panel_full_screen(&self) -> bool {
        self.right_panel_open && self.right_panel_full_screen
    }

    /// What the full-screen button does next.
    pub fn full_screen_toggle(&self) -> FullScreenToggle {
        if self.right_panel_full_screen() {
            FullScreenToggle::Exit
        } else {
            FullScreenToggle::Enter
        }
    }

    /// Let the right pane fill the window, or put it back in its place.
    pub fn toggle_right_panel_full_screen(&mut self) {
        self.right_panel_full_screen = !self.right_panel_full_screen();
        self.right_panel_open = true;
    }

    /// The right pane's open tab; it starts on Changes.
    pub fn right_tab(&self) -> RightTab {
        self.right_tab
    }

    /// Show the review pane open on `tab`.
    pub fn show_right_tab(&mut self, tab: RightTab) {
        self.right_panel_open = true;
        self.right_panel = RightPanel::Review;
        self.right_tab = tab;
    }

    pub fn select_right_tab(&mut self, tab: RightTab) {
        self.right_tab = tab;
    }

    /// What the title bar calls what the centre shows: the selected
    /// thread's title, or [`NEW_THREAD_LABEL`] while one is being written.
    pub fn title(&self) -> String {
        match self.center() {
            Center::Thread { title, .. } | Center::Terminal { title, .. } => title,
            Center::Draft { .. } => NEW_THREAD_LABEL.to_owned(),
        }
    }

    /// What the centre pane shows.
    pub fn center(&self) -> Center {
        match self.selection {
            Selection::Thread(id) => {
                let thread = self.thread(id);
                if let Some(thread) = thread.filter(|thread| thread.terminal.is_some()) {
                    return Center::Terminal {
                        title: thread.title.clone(),
                        waiting: self.terminal_waits(thread),
                    };
                }
                Center::Thread {
                    title: thread.map(|t| t.title.clone()).unwrap_or_default(),
                    project: self.group_name(thread.map_or(Group::NoProject, ThreadRow::group)),
                }
            }
            Selection::Draft(group) => {
                let project = group.project_id().and_then(|id| self.project(id));
                Center::Draft {
                    project: self.group_name(group),
                    root: project.map(|project| project.root.clone()),
                    worktree: project
                        .filter(|project| self.repositories.get(&project.id) != Some(&false))
                        .map(|project| {
                            self.draft_worktree
                                .unwrap_or(project.new_threads_in_worktree)
                        }),
                }
            }
        }
    }

    /// Why `thread`'s terminal does not show, if it does not.
    fn terminal_waits(&self, thread: &ThreadRow) -> Option<String> {
        if self.terminals.agent_terminal().is_some() {
            return None;
        }
        let worktree = thread.worktree.as_ref();
        let failed = worktree.is_some_and(|worktree| worktree.setup_failure.is_some());
        Some(match worktree.map(|worktree| &worktree.status) {
            Some(WireWorktreeStatus::Failed { message, .. }) => {
                format!("The worktree could not be made: {message}")
            }
            Some(WireWorktreeStatus::Creating) => "Making the worktree…".to_owned(),
            Some(WireWorktreeStatus::SettingUp { .. }) => "Setting up the worktree…".to_owned(),
            _ if failed => "It starts once its setup script ran, or was skipped".to_owned(),
            _ if self.status != ConnectionStatus::Connected => NOT_CONNECTED.to_owned(),
            _ if self.terminals.listed() => "Its terminal is closed".to_owned(),
            _ => "Opening the terminal…".to_owned(),
        })
    }

    /// Open thread `id`, as a click on its row or the palette does: one in
    /// the archive is unarchived (the daemon brings its project back with
    /// it alone, if the project is archived), and the sidebar shows the
    /// projects with it selected, as Zed's history restores a thread it
    /// opens. Returns the command that unarchives it, if it is in the
    /// archive; its row moves when the daemon sends it unarchived.
    ///
    /// While not connected, one in the archive is left as it is (the
    /// status line says why).
    pub fn open_thread(&mut self, id: ThreadId) -> Option<(SubmissionId, WireCommand)> {
        let restored = if self.in_archive(id) {
            Some(self.submit_unarchive(Target::Thread(id))?)
        } else {
            None
        };
        self.archived_open = false;
        self.select_thread(id);
        restored
    }

    /// The thread this window created that has just taken its draft's
    /// place as the selection, once: the view focuses it.
    pub fn take_opened(&mut self) -> Option<ThreadId> {
        self.opened.take()
    }

    /// The thread the user can see: the selected one, unless the right pane
    /// covers it.
    pub fn thread_on_screen(&self) -> Option<ThreadId> {
        self.selected_thread()
            .filter(|_| !self.right_panel_full_screen())
    }

    /// Show thread `id` where the user can see it: a right pane that covers
    /// it goes back in its place. One in the archive, unlike in
    /// [`Self::open_thread`], stays there and nothing happens: a link got
    /// the user here, and anyone can make one, so it must change nothing.
    pub fn bring_up_thread(&mut self, id: ThreadId) {
        if self.thread(id).is_none() || self.in_archive(id) {
            return;
        }
        self.right_panel_full_screen = false;
        self.archived_open = false;
        self.select_thread(id);
    }

    /// Show `thread` in the centre pane.
    pub fn select_thread(&mut self, id: ThreadId) {
        if self.threads.iter().any(|thread| thread.id == id) {
            self.selection = Selection::Thread(id);
            self.rebuild();
        }
    }

    /// Where a new thread started from a menu or the palette goes: the
    /// group being drafted in, or the selected thread's, unless that
    /// project is archived (it takes no new threads); then no project.
    pub fn current_group(&self) -> Group {
        let group = match self.selection {
            Selection::Draft(group) => group,
            Selection::Thread(id) => self
                .threads
                .iter()
                .find(|thread| thread.id == id)
                .map_or(Group::NoProject, ThreadRow::group),
        };
        let archived = group.project_id().is_some_and(|id| {
            self.projects
                .iter()
                .any(|project| project.id == id && project.archived)
        });
        if archived { Group::NoProject } else { group }
    }

    /// The threads the command palette searches, most recently changed
    /// first (the order they are kept in): each one not in the archive,
    /// with its project's name.
    pub fn palette_threads(&self) -> Vec<PaletteThread> {
        self.threads
            .iter()
            .filter(|thread| !self.thread_in_archive(thread))
            .map(|thread| PaletteThread {
                id: thread.id,
                title: thread.title.clone(),
                project: group_name(&self.projects, thread.group()),
            })
            .collect()
    }

    /// The time it is, in milliseconds since the Unix epoch: the sidebar's
    /// ages and the usage meter's countdowns are worked out against it.
    /// The model never reads the clock; the view tells it now and then.
    pub fn set_now(&mut self, now_ms: u64) {
        self.now_ms = now_ms;
        self.rebuild();
    }

    /// The time the view last gave ([`Self::set_now`]).
    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// How far local time is ahead of UTC, as the view last said
    /// ([`Self::set_utc_offset`]).
    pub fn utc_offset_ms(&self) -> i64 {
        self.utc_offset_ms
    }

    /// How far local time is ahead of UTC, in milliseconds: the view reads
    /// the time zone, so the conversation's day dividers, and the History
    /// tab's "Yesterday", fall at local midnight.
    pub fn set_utc_offset(&mut self, offset_ms: i64) {
        self.utc_offset_ms = offset_ms;
        self.transcript.set_utc_offset(offset_ms);
        self.subagents.set_utc_offset(offset_ms);
    }

    /// Start writing a new thread in `group`: the centre pane shows the
    /// composer, and what is sent goes to that group's project. The
    /// sidebar goes back from the archive to the projects, where the new
    /// thread will be.
    pub fn start_draft(&mut self, group: Group) {
        self.show_draft(group);
        self.archived_open = false;
        self.rebuild();
    }

    /// Whether the draft's thread is to run a program in a terminal: its
    /// composer takes the command instead of a title.
    pub fn draft_in_terminal(&self) -> bool {
        self.draft_in_terminal
    }

    pub fn set_draft_in_terminal(&mut self, in_terminal: bool) {
        self.draft_in_terminal = in_terminal;
        // An issue goes with a first message, and a program gets none.
        if in_terminal {
            self.start.pick(StartPick::NoIssue);
        }
    }

    /// Show a new draft in `group`, with nothing chosen: every way to a
    /// draft goes through here, so none keeps what was picked for another
    /// one, whose project may be another.
    fn show_draft(&mut self, group: Group) {
        let draft = Selection::Draft(group);
        // The words typed in the last draft are this one's: there is one
        // field for all of them.
        if let Some(last) = self.last_draft.replace(draft)
            && last != draft
        {
            self.composer.carry(last, draft);
        }
        self.selection = draft;
        self.draft_worktree = None;
        self.start.reset();
        self.draft_model = None;
        self.draft_effort = None;
        self.draft_mode = None;
        self.draft_in_terminal = false;
    }

    /// What the composers hold besides their words, and offer.
    pub fn composer(&self) -> &ComposerModel {
        &self.composer
    }

    pub fn composer_mut(&mut self) -> &mut ComposerModel {
        &mut self.composer
    }

    /// Whose folder the shown composer's files and commands are from.
    pub fn place(&self) -> WirePlace {
        match self.selection {
            Selection::Thread(thread_id) => WirePlace::Thread { thread_id },
            Selection::Draft(group) => match group.project_id() {
                Some(project_id) => WirePlace::Project { project_id },
                None => WirePlace::Home,
            },
        }
    }

    /// The project the shown composer's thread is, or will be, in.
    fn selected_project(&self) -> Option<ProjectId> {
        match self.selection {
            Selection::Thread(id) => self.thread(id)?.project_id,
            Selection::Draft(group) => group.project_id(),
        }
    }

    /// Search for `query` to mention in the shown composer: what to ask
    /// the daemon, and the project whose issues and pull requests to look
    /// in, when it is not known to have no repository.
    pub fn search_mentions(&mut self, query: &str) -> (Vec<MentionSearch>, Option<ProjectId>) {
        let project = self
            .selected_project()
            .filter(|project| self.repositories.get(project) != Some(&false));
        (self.composer.search(query, project.is_some()), project)
    }

    /// The shown composer now holds `text`, its cursor at `cursor`: the
    /// list whose rows to ask the daemon for now, if one is open
    /// ([`Self::search_mentions`], [`Self::open_commands`]).
    pub fn composer_typed(&mut self, text: &str, cursor: usize) -> Option<ComposerList> {
        // A command may well hold an `@` or start with a `/`.
        if self.draft_in_terminal && matches!(self.selection, Selection::Draft(_)) {
            return None;
        }
        let place = self.place();
        self.composer.typed(self.selection, place, text, cursor)
    }

    /// The command list opened: the question to send the daemon, unless
    /// it has answered it for this folder or is about to.
    pub fn open_commands(&mut self) -> Option<(u64, WirePlace)> {
        let place = self.place();
        Some((self.composer.open_commands(place)?, place))
    }

    /// The list open over the shown composer.
    pub fn suggestions(&self) -> Option<Suggestions> {
        self.composer.suggestions(self.selection)
    }

    /// Highlight the open list's next row, or the one before; `false` if
    /// there is none to choose from.
    pub fn highlight_next(&mut self, forward: bool) -> bool {
        self.composer.highlight_next(self.selection, forward)
    }

    /// Where the daemon keeps the image pasted as `id`, or why it does
    /// not: then its chip goes, and the banner says so if it was still
    /// wanted.
    pub fn image_saved(&mut self, id: u64, saved: Result<String, String>) {
        let (path, problem) = match saved {
            Ok(path) => (Some(path), None),
            Err(problem) => (None, Some(problem)),
        };
        if self.composer.image_saved(id, path)
            && let Some(problem) = problem
        {
            self.notice = Some(CommandOutcome::Failed(format!(
                "the image was not attached: {problem}"
            )));
        }
    }

    /// Whether anything is attached to the shown composer, an image still on
    /// its way too.
    pub fn has_attachments(&self) -> bool {
        self.composer.has_attachments(self.selection)
    }

    /// Whether what is typed after an `@` has no answer yet, so Enter has
    /// nothing to choose: it waits, rather than send half a name.
    pub fn mentions_pending(&self) -> bool {
        self.composer.mentions_pending(self.selection)
    }

    /// Whether a command is typed out to its end: Enter then sends it.
    pub fn command_typed_out(&self) -> bool {
        self.composer.command_typed_out(self.selection)
    }

    /// Choose row `row` of the open list, or the highlighted one.
    pub fn choose_suggestion(&mut self, row: Option<usize>) -> Option<Chosen> {
        self.composer.choose(self.selection, row)
    }

    /// Whether the shown composer can send `text`: something typed or
    /// attached (a terminal's output too), and no image still on its way.
    pub fn composer_can_send(&self, text: &str) -> bool {
        let of = self.selection;
        let output = self
            .selected_thread()
            .is_some_and(|id| !self.terminals.attached(id).is_empty());
        !self.composer.saving(of)
            && (composer_ready(text) || output || self.composer.has_attachments(of))
    }

    /// Whether what is shown takes attachments: an agent's composer, not a
    /// program in a terminal.
    pub fn takes_attachments(&self) -> bool {
        match self.selection {
            Selection::Thread(id) => self.can_message(id),
            Selection::Draft(_) => !self.draft_in_terminal,
        }
    }

    /// Choose whether the draft's thread works in a worktree of its own
    /// (a draft in no project has none to choose).
    pub fn set_draft_worktree(&mut self, worktree: bool) {
        self.draft_worktree = Some(worktree);
    }

    /// What the draft starts from, and what is offered.
    pub fn start_picker(&self) -> &StartPicker {
        &self.start
    }

    /// The project the draft is in, if it is in one.
    fn draft_project(&self) -> Option<ProjectId> {
        match self.selection {
            Selection::Draft(group) => group.project_id(),
            Selection::Thread(_) => None,
        }
    }

    /// Whether the draft is to work in a worktree of its own.
    fn draft_in_worktree(&self) -> bool {
        matches!(
            self.center(),
            Center::Draft {
                worktree: Some(true),
                ..
            }
        )
    }

    /// Whether the draft offers what a git repository gives: a new
    /// worktree, its base branch and an issue. Only once the daemon said
    /// its project has one (this time, or for an earlier draft).
    pub fn draft_has_repository(&self) -> bool {
        self.draft_project()
            .is_some_and(|project| self.repositories.get(&project) == Some(&true))
    }

    /// The search that says whether a new draft's project has a git
    /// repository and where a new branch starts in it, once
    /// (`find_start_points` for its project); not while there is no
    /// connection to ask it on.
    pub fn first_start_search(&mut self) -> Option<(ProjectId, StartSearch)> {
        if self.status != ConnectionStatus::Connected {
            return None;
        }
        let project = self.draft_project()?;
        Some((project, self.start.first_search()?))
    }

    /// The draft's picker `list` opens: the search to send at once.
    pub fn open_start_list(&mut self, list: StartList) -> Option<(ProjectId, StartSearch)> {
        let project = self.draft_project()?;
        Some((project, self.start.open(list)))
    }

    /// The search in `list` is now `query`: returns its id, to send with
    /// [`Self::start_search_for`] once typing pauses.
    pub fn set_start_query(&mut self, list: StartList, query: &str) -> u64 {
        self.start.set_query(list, query)
    }

    /// The search to send for id `search`, unless typing in `list` has
    /// gone on since.
    pub fn start_search_for(
        &self,
        list: StartList,
        search: u64,
    ) -> Option<(ProjectId, StartSearch)> {
        let project = self.draft_project()?;
        Some((project, self.start.search_for(list, search)?))
    }

    /// What the daemon found for the picker's search `search`.
    pub fn start_points(&mut self, search: u64, found: Result<StartPoints, NoStartPoints>) {
        let points = match &found {
            Ok(found) => Ok(found.points.clone()),
            Err(NoStartPoints::Refused(why) | NoStartPoints::Unanswered(why)) => Err(why.clone()),
        };
        if self.composer.points_found(search, points) {
            return;
        }
        let answered = found.is_ok();
        let repository = match &found {
            Ok(found) => Some(!found.no_repository),
            // Not known: they are offered, and their lists say why.
            Err(NoStartPoints::Refused(_)) => Some(true),
            Err(NoStartPoints::Unanswered(_)) => None,
        };
        if self.start.found(search, found)
            && let (Some(project), Some(repository)) = (self.draft_project(), repository)
        {
            if answered {
                self.repositories.insert(project, repository);
            } else {
                self.repositories.entry(project).or_insert(repository);
            }
        }
    }

    /// Pick what a row of the draft's pickers stands for.
    pub fn pick_start(&mut self, pick: StartPick) {
        self.start.pick(pick);
    }

    /// Whether the draft's composer can send `text`: something typed, or
    /// a picked issue to name the thread after, or a terminal to open.
    pub fn draft_ready(&self, text: &str) -> bool {
        // A shell needs no command.
        self.draft_in_terminal
            || self.composer_can_send(text)
            || (self.start.issue().is_some() && !self.composer.saving(self.selection))
    }

    /// What the draft's composer says while empty: the issue Claude starts
    /// on if nothing is typed, or what to type.
    pub fn draft_placeholder(&self) -> &str {
        if self.offline() {
            return OFFLINE_PLACEHOLDER;
        }
        if self.draft_in_terminal {
            return TERMINAL_PLACEHOLDER;
        }
        self.start
            .issue()
            .map_or(TASK_PLACEHOLDER, |issue| issue.title.as_str())
    }

    /// Whether there is no daemon to send to: it was lost, or never
    /// reached (not while it is being reached for the first time).
    fn offline(&self) -> bool {
        matches!(self.status, ConnectionStatus::Disconnected { .. })
    }

    /// The models to choose from, as the daemon last sent them with its
    /// providers.
    pub fn set_providers(&mut self, providers: &[WireProviderStatus]) {
        self.models = providers
            .iter()
            .map(|status| ProviderModels {
                provider: status.provider,
                models: status.models.clone(),
            })
            .collect();
    }

    /// The composer's model picker, for the selected thread or the draft;
    /// `None` while no models are known.
    pub fn model_choice(&self) -> Option<ModelChoice> {
        let (own, effort) = match self.selection {
            Selection::Draft(_) => (self.draft_model.as_deref(), self.draft_effort.as_deref()),
            Selection::Thread(id) => {
                let thread = self.thread(id)?;
                (thread.model.as_deref(), thread.effort.as_deref())
            }
        };
        let setting = self.selected_settings().model.as_deref();
        model_choice::choice(&self.models, own, setting, effort)
    }

    /// Choose how hard the model thinks (`None`: as Claude has it by
    /// itself), as [`Self::choose_model`] chooses the model.
    pub fn choose_effort(&mut self, effort: Option<&str>) -> Option<(SubmissionId, WireCommand)> {
        match self.selection {
            Selection::Draft(_) => {
                self.draft_effort = effort.map(str::to_owned);
                None
            }
            Selection::Thread(thread_id) => {
                if self.thread(thread_id)?.effort.as_deref() == effort {
                    return None;
                }
                let effort = effort.map(str::to_owned);
                self.submit(
                    Pending::Model,
                    WireCommand::SetThreadEffort { thread_id, effort },
                )
            }
        }
    }

    /// The composer's permission mode picker, for the selected thread or
    /// the draft.
    pub fn mode_choice(&self) -> ModeChoice {
        let own = match self.selection {
            Selection::Draft(_) => self.draft_mode,
            Selection::Thread(id) => self.thread(id).and_then(|thread| thread.permission_mode),
        };
        mode_choice::choice(own, self.selected_settings().mode)
    }

    /// Choose permission mode `mode`: the draft keeps it for its thread;
    /// for the selected thread, the command that says so (its running
    /// Claude is switched at once).
    pub fn choose_mode(&mut self, mode: WirePermissionMode) -> Option<(SubmissionId, WireCommand)> {
        match self.selection {
            Selection::Draft(_) => {
                self.draft_mode = Some(mode);
                None
            }
            Selection::Thread(thread_id) => {
                if self.thread(thread_id)?.permission_mode == Some(mode) {
                    return None;
                }
                self.submit(
                    Pending::Mode,
                    WireCommand::SetPermissionMode { thread_id, mode },
                )
            }
        }
    }

    /// How full the selected thread's context is, for the ring beside its
    /// send button; `None` until a turn has said.
    pub fn context_meter(&self) -> Option<ContextMeter> {
        ContextMeter::of(self.thread(self.selected_thread()?)?.context?)
    }

    /// Choose the model named `value`: the draft keeps it for its thread;
    /// for the selected thread, the command that says so (its next turn
    /// runs on it). `None` if there is nothing to send.
    pub fn choose_model(&mut self, value: &str) -> Option<(SubmissionId, WireCommand)> {
        match self.selection {
            Selection::Draft(_) => {
                self.draft_model = Some(value.to_owned());
                None
            }
            Selection::Thread(thread_id) => {
                if self.thread(thread_id)?.model.as_deref() == Some(value) {
                    return None;
                }
                self.submit(
                    Pending::Model,
                    WireCommand::SetThreadModel {
                        thread_id,
                        model: Some(value.to_owned()),
                    },
                )
            }
        }
    }

    /// What the selected thread's composer says goes with the first
    /// message: the first line of its seed (the issue it started from),
    /// until its first turn.
    pub fn seed_note(&self) -> Option<String> {
        let seed = self.thread(self.selected_thread()?)?.seed.as_deref()?;
        let first = seed.lines().next().unwrap_or_default().trim();
        Some(format!("Sent with your first message: {first}"))
    }

    /// Hide or show `group`'s threads.
    pub fn toggle_group(&mut self, group: Group) {
        if !self.collapsed.remove(&group) {
            self.collapsed.insert(group);
        }
        self.rebuild();
    }

    /// The command for the composer's text: a new thread in the drafted
    /// group, with the id its outcome will be reported under. `None` if it
    /// must not be sent: no draft is open, or there is no connection.
    ///
    /// The title is sent exactly as typed: whether it is valid is the
    /// daemon's decision, and a rejection comes back as
    /// [`CommandOutcome::Rejected`]. Nothing is added to the rows here; the
    /// row appears when the daemon sends it. While disconnected nothing is
    /// queued: the status line says the command was not sent.
    ///
    /// Once sent, the sidebar goes back from the archive to the projects,
    /// where the new thread will be.
    pub fn submit_create_thread(&mut self, text: &str) -> Option<(SubmissionId, WireCommand)> {
        let Selection::Draft(group) = self.selection else {
            return None;
        };
        if self.draft_in_terminal {
            return self.submit_terminal_draft(group, text);
        }
        if self.composer.saving(self.selection) {
            return None;
        }
        let attachments = self.composer.take(self.selection);
        let issue = self.start.issue().cloned();
        // The issue goes with the first message, so Claude reads it and the
        // conversation shows it; it alone is enough to start on. The thread
        // is named after it unless something was typed.
        let title = match &issue {
            Some(issue) if !composer_ready(text) => issue.title.clone(),
            _ => String::new(),
        };
        let sent: Vec<WireAttachment> = issue
            .iter()
            .map(|issue| WireAttachment::Issue {
                number: issue.number,
                title: issue.title.clone(),
            })
            .chain(attachments.iter().cloned())
            .collect();
        let message = (composer_ready(text) || !sent.is_empty()).then(|| WireUserMessage {
            text: text.to_owned(),
            attachments: sent,
        });
        let setup = WireThreadSetup {
            message,
            permission_mode: self.draft_mode,
            effort: self.draft_effort.clone(),
        };
        let model = self.draft_model.clone();
        let command = match group.project_id() {
            Some(project_id) if self.draft_in_worktree() => WireCommand::CreateThreadInWorktree {
                title,
                project_id,
                start: Some(self.start.worktree_start()),
                model,
                setup,
            },
            project_id => WireCommand::CreateThread {
                title,
                project_id,
                model,
                issue: None,
                setup,
            },
        };
        let pending = Pending::Thread {
            text: text.to_owned(),
            attachments: attachments.clone(),
            draft: group,
            issue,
        };
        let submitted = self.submit(pending, command);
        // It goes with the text, so a second Enter starts no second thread
        // from it.
        if submitted.is_some() {
            self.start.pick(StartPick::NoIssue);
        } else {
            self.composer.put_back(self.selection, attachments);
        }
        if submitted.is_some() && self.archived_open {
            self.archived_open = false;
            self.rebuild();
        }
        submitted
    }

    /// The command for a draft whose thread runs `text` in a terminal.
    fn submit_terminal_draft(
        &mut self,
        group: Group,
        text: &str,
    ) -> Option<(SubmissionId, WireCommand)> {
        let command = text.trim();
        let project_id = group.project_id();
        let worktree = project_id.is_some() && self.draft_in_worktree();
        let command = WireCommand::CreateTerminalThread {
            // Named after what it runs until the user names it.
            title: match command.lines().next() {
                Some(first) => first.to_owned(),
                None => TERMINAL_THREAD_TITLE.to_owned(),
            },
            project_id,
            worktree,
            start: worktree.then(|| self.start.worktree_start()),
            command: command.to_owned(),
        };
        // What was attached before it was to run in a terminal has nowhere
        // to go; it comes back if the thread does not start.
        let attachments = self.composer.take(self.selection);
        let pending = Pending::Thread {
            text: text.to_owned(),
            attachments: attachments.clone(),
            draft: group,
            issue: None,
        };
        let submitted = self.submit(pending, command);
        if submitted.is_none() {
            self.composer.put_back(self.selection, attachments);
        }
        if submitted.is_some() && self.archived_open {
            self.archived_open = false;
            self.rebuild();
        }
        submitted
    }

    /// The command for the selected thread's composer: `text`, sent as
    /// typed, to the thread, with the id its outcome will be reported
    /// under (while a turn runs, the daemon queues it). `None` if no
    /// thread is selected or there is no connection (the status line says
    /// so). Whether it may be sent (it is empty, say) is the daemon's
    /// decision; a refusal comes back as [`CommandOutcome::Rejected`] and
    /// the text with it.
    ///
    /// With nothing typed and a message queued, it sends the queue's first
    /// now instead, as Enter in Zed's empty message editor fast-tracks it.
    pub fn submit_message(&mut self, text: &str) -> Option<(SubmissionId, WireCommand)> {
        let Selection::Thread(thread_id) = self.selection else {
            return None;
        };
        if self.composer.saving(self.selection) {
            return None;
        }
        let excerpts = self.terminals.attached(thread_id);
        let text = &if excerpts.is_empty() {
            text.to_owned()
        } else {
            message_with(text, excerpts)
        };
        if !composer_ready(text)
            && !self.composer.has_attachments(self.selection)
            && let Some(first) = self
                .thread(thread_id)
                .and_then(|thread| thread.queue.first())
                .filter(|first| !first.sending)
        {
            return self.submit_send_queued_now(first.message_id);
        }
        let attachments = self.composer.take(self.selection);
        let command = WireCommand::SendMessage {
            thread_id,
            text: text.to_owned(),
            attachments: attachments.clone(),
        };
        let pending = Pending::Message {
            thread_id,
            text: text.to_owned(),
            attachments: attachments.clone(),
        };
        let submitted = self.submit(pending, command);
        if submitted.is_none() {
            self.composer.put_back(self.selection, attachments);
        } else {
            // They are in the message now, which comes back whole if it is
            // refused.
            self.terminals.detach_all(thread_id);
        }
        submitted
    }

    /// Ask the selected thread's agent to fix what `excerpt` shows going
    /// wrong: a message of its own, whatever is typed or attached.
    pub fn submit_fix(&mut self, excerpt: &Excerpt) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.selected_thread()?;
        let text = excerpt.fix_request();
        let pending = Pending::Message {
            thread_id,
            text: text.clone(),
            attachments: Vec::new(),
        };
        let command = WireCommand::SendMessage {
            thread_id,
            text,
            attachments: Vec::new(),
        };
        self.submit(pending, command)
    }

    /// What the selected thread's composer says about its worktree once
    /// it is ready; `None` if it has none, for a draft, and while its
    /// setup shows over the composer ([`Self::setup_steps`]), which says
    /// more.
    pub fn worktree_hint(&self) -> Option<WorktreeHint> {
        let worktree = self.thread(self.selected_thread()?)?.worktree.as_ref()?;
        match &worktree.status {
            WireWorktreeStatus::Ready { path } if worktree.setup.is_none() => Some(WorktreeHint {
                text: format!("{} · worktree", worktree.branch),
                tooltip: path.clone(),
            }),
            _ => None,
        }
    }

    /// The selected thread's worktree setup, over its composer, while the
    /// daemon lists its steps (ADR 0021); `None` once it is ready with no
    /// failed setup script.
    pub fn setup_steps(&self) -> Option<SetupSteps> {
        let thread_id = self.selected_thread()?;
        let worktree = self.thread(thread_id)?.worktree.as_ref()?;
        SetupSteps::of(worktree, self.submissions.setting_up(thread_id))
    }

    /// The command that retries the failed step of the selected thread's
    /// worktree setup; `None` if none failed, or one is on its way.
    pub fn submit_retry_setup(&mut self) -> Option<(SubmissionId, WireCommand)> {
        let steps = self.setup_steps()?;
        if !steps.can_retry || steps.waiting {
            return None;
        }
        let thread_id = self.selected_thread()?;
        self.submit(
            Pending::Setup { thread_id },
            WireCommand::RetryWorktreeSetup { thread_id },
        )
    }

    /// The command that goes on without the selected thread's failed
    /// setup script; `None` if it did not fail, or one is on its way.
    pub fn submit_skip_setup(&mut self) -> Option<(SubmissionId, WireCommand)> {
        let steps = self.setup_steps()?;
        if !steps.can_skip || steps.waiting {
            return None;
        }
        let thread_id = self.selected_thread()?;
        self.submit(
            Pending::Setup { thread_id },
            WireCommand::SkipWorktreeSetup { thread_id },
        )
    }

    /// Whether the selected thread is running a turn (waiting for a usage
    /// limit counts): its composer's send button is then Stop, as the
    /// design has it ("Stop replaces Send").
    pub fn selected_running(&self) -> bool {
        self.selected_thread()
            .and_then(|id| self.thread(id))
            .is_some_and(|thread| runs_turn(thread.status))
    }

    /// Whether something shown counts up by the second: the selected
    /// thread's turn, or a subagent or command it runs.
    pub fn counts_seconds(&self) -> bool {
        self.selected_running()
            || self
                .subagents
                .all()
                .iter()
                .any(|task| task.status.is_none())
    }

    /// The command that stops the selected thread's turn (the Stop button,
    /// Ctrl+.). `None` if no selected thread is running one, or there is
    /// no connection (the status line says so). The turn may end before
    /// the command arrives; the daemon then changes nothing.
    pub fn submit_stop(&mut self) -> Option<(SubmissionId, WireCommand)> {
        if !self.selected_running() {
            return None;
        }
        let thread_id = self.selected_thread()?;
        self.submit(Pending::Stop, WireCommand::StopTurn { thread_id })
    }

    /// The question or plan the selected thread's agent waits for, if
    /// any: the composer answers it meanwhile.
    pub fn pending_ask(&self) -> Option<PendingAsk> {
        PendingAsk::of(&self.thread(self.selected_thread()?)?.approvals)
    }

    /// Whether an answer to the selected thread's request `request_id` is
    /// on its way.
    pub fn answering(&self, request_id: &str) -> bool {
        self.selected_thread()
            .is_some_and(|id| self.submissions.answering(id, request_id))
    }

    /// Choose option `number` (from 1) of the question request
    /// `request_id` shows (a click, or its number typed into an empty
    /// composer).
    pub fn choose(&mut self, request_id: &str, number: usize) {
        self.transcript.choose(request_id, number);
    }

    /// Go on from the question request `request_id` shows, with `typed`
    /// (the composer's text) as its answer in the user's words; after
    /// the last question, the command that sends every answer. `None`
    /// while those answers are on their way.
    pub fn submit_ask_next(
        &mut self,
        request_id: &str,
        typed: &str,
    ) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.selected_thread()?;
        if self.submissions.answering(thread_id, request_id) {
            return None;
        }
        let answers = self.transcript.ask_next(request_id, typed)?;
        self.submit_approval(request_id, WireApprovalDecision::Answer { answers })
    }

    /// Skip the question request `request_id` shows; after the last, the
    /// command that sends every answer.
    pub fn submit_ask_skip(&mut self, request_id: &str) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.selected_thread()?;
        if self.submissions.answering(thread_id, request_id) {
            return None;
        }
        let answers = self.transcript.ask_skip(request_id)?;
        self.submit_approval(request_id, WireApprovalDecision::Answer { answers })
    }

    /// Back to the question before; what was typed for it, for the
    /// composer.
    pub fn ask_back(&mut self, request_id: &str) -> Option<String> {
        self.transcript.ask_back(request_id)
    }

    /// The command that retries the selected thread's turn `turn` (its
    /// Retry button): the daemon sends that turn's message again. `None`
    /// while that retry is already on its way.
    pub fn submit_retry(&mut self, turn: u64) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.selected_thread()?;
        if self.submissions.retrying(thread_id).contains(&turn) {
            return None;
        }
        self.submit(
            Pending::Retry { thread_id, turn },
            WireCommand::RetryTurn { thread_id, turn },
        )
    }

    /// The selected thread's queue, as the composer lists it over its
    /// field; `None` while it is empty or no thread is selected.
    pub fn selected_queue(&self) -> Option<QueueList> {
        let thread = self.thread(self.selected_thread()?)?;
        QueueList::of(&thread.queue, thread.queue_paused)
    }

    /// What the selected thread's composer says while empty: while a turn
    /// runs, that what is typed is queued (as the design has it), unless
    /// the thread is archived and finishing its turn (it takes no
    /// messages then).
    pub fn message_placeholder(&self) -> &'static str {
        if let Some(asking) = self.pending_ask() {
            return asking.placeholder();
        }
        if self.offline() {
            return OFFLINE_PLACEHOLDER;
        }
        let archived = self.selected_thread().is_some_and(|id| self.in_archive(id));
        if self.selected_running() && !archived {
            QUEUE_PLACEHOLDER
        } else {
            MESSAGE_PLACEHOLDER
        }
    }

    /// The command that sends the selected thread's queued message `id`
    /// now (its Send Now): the daemon stops a running turn first.
    pub fn submit_send_queued_now(&mut self, id: u64) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.selected_thread()?;
        let command = WireCommand::SendQueuedMessageNow {
            thread_id,
            message_id: id,
        };
        self.submit(Pending::Queue, command)
    }

    /// The command that takes the selected thread's queued message `id`
    /// out unsent.
    pub fn submit_remove_queued(&mut self, id: u64) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.selected_thread()?;
        let command = WireCommand::RemoveQueuedMessage {
            thread_id,
            message_id: id,
        };
        self.submit(Pending::Queue, command)
    }

    /// Edit the selected thread's queued message `id`, as Zed's Edit on a
    /// queued message does: it leaves the queue, and its text goes into
    /// the composer (after what is there) to be sent again. Returns the
    /// command that takes it out and the composer's new text; `None` if it
    /// is not queued (or is on its way) or there is no connection.
    pub fn submit_edit_queued(
        &mut self,
        id: u64,
        composer: &str,
    ) -> Option<(SubmissionId, WireCommand, String)> {
        let thread = self.thread(self.selected_thread()?)?;
        let message = thread
            .queue
            .iter()
            .find(|message| message.message_id == id && !message.sending)?
            .clone();
        let (submission, command) = self.submit_remove_queued(id)?;
        self.composer.put_back(self.selection, message.attachments);
        let text = message.text;
        let text = if composer.is_empty() || text.is_empty() {
            format!("{composer}{text}")
        } else {
            format!("{composer}\n{text}")
        };
        Some((submission, command, text))
    }

    /// The command that takes every message out of the selected thread's
    /// queue (Zed's Clear All).
    pub fn submit_clear_queue(&mut self) -> Option<(SubmissionId, WireCommand)> {
        let thread_id = self.selected_thread()?;
        self.submit(Pending::Queue, WireCommand::ClearQueue { thread_id })
    }

    /// The approval cards over the selected thread's composer: what its
    /// agent waits for an answer to, oldest first. None for a draft.
    pub fn approvals(&self) -> Vec<ApprovalCard> {
        let Selection::Thread(id) = self.selection else {
            return Vec::new();
        };
        self.thread(id).map_or_else(Vec::new, |thread| {
            let project = thread
                .project_id
                .and_then(|project| self.project(project))
                .map(|project| project.name.as_str());
            let tasks = self.subagents.call_tasks(false);
            approvals::cards(
                &thread.approvals,
                project,
                |asker| tasks.asker(asker),
                |request_id| self.submissions.answering(id, request_id),
                &self.asked_opened,
            )
        })
    }

    /// Open or close the task of thread `index` on the card that asks, as
    /// request `request_id`, to create threads; `None` lists them all.
    pub fn toggle_asked_thread(&mut self, request_id: &str, index: Option<usize>) {
        self.asked_opened.toggle(request_id, index);
    }

    /// The approval Enter allows and Esc denies while nothing is typed: the
    /// oldest one not answered.
    pub fn approval_by_key(&self) -> Option<String> {
        self.approvals()
            .into_iter()
            .find(|card| card.keys)
            .map(|card| card.request_id)
    }

    /// The command that answers the selected thread's approval
    /// `request_id` with `decision`, with the id its outcome will be
    /// reported under. `None` if no thread is selected, an answer to it is
    /// already on its way, or there is no connection (the status line says
    /// so). Whether it is still waiting is the daemon's to say: a refusal
    /// shows in the notice, and its card goes when the row says so.
    pub fn submit_approval(
        &mut self,
        request_id: &str,
        decision: WireApprovalDecision,
    ) -> Option<(SubmissionId, WireCommand)> {
        let Selection::Thread(thread_id) = self.selection else {
            return None;
        };
        if self.submissions.answering(thread_id, request_id) {
            return None;
        }
        let command = WireCommand::ResolveApproval {
            thread_id,
            request_id: request_id.to_owned(),
            decision,
        };
        self.submit(
            Pending::Approval {
                thread_id,
                request_id: request_id.to_owned(),
            },
            command,
        )
    }

    /// The thread submission `id`, still in flight, is a message to, if it
    /// is one: its outcome is weighed against that thread's composer, not
    /// the draft's.
    pub fn message_thread(&self, id: SubmissionId) -> Option<ThreadId> {
        self.submissions.message_thread(id)
    }

    /// What is selected, as a project or thread a command can act on (F2
    /// renames it): the selected thread, or the project a draft is for.
    /// `None` for a draft in no project, which has no name to change.
    pub fn selected_target(&self) -> Option<Target> {
        match self.selection {
            Selection::Thread(id) => Some(Target::Thread(id)),
            Selection::Draft(group) => group.project_id().map(Target::Project),
        }
    }

    /// The row whose name is being edited, if any.
    pub fn renaming(&self) -> Option<Target> {
        self.renaming
    }

    /// Start editing `target`'s name in its row, ending any other rename.
    /// Returns the name to edit, or `None` (and starts nothing) if the
    /// daemon has sent no such row.
    pub fn start_rename(&mut self, target: Target) -> Option<String> {
        let name = self.name_of(target)?.to_owned();
        self.renaming = Some(target);
        self.rebuild();
        Some(name)
    }

    /// Stop editing the name; nothing is sent.
    pub fn cancel_rename(&mut self) {
        self.renaming = None;
        self.rebuild();
    }

    /// The command that renames what is being renamed to `name`, sent as
    /// typed (whether it is valid is the daemon's decision), with the id
    /// its outcome will be reported under. The rename ends, and the row
    /// keeps its name until the daemon sends it renamed.
    ///
    /// `None` if nothing is being renamed, or `name` is the name it has
    /// (the rename ends: renaming a thread to its own title would still
    /// move it to the top), or there is no connection (the rename stays
    /// open with what was typed, and the status line says so).
    pub fn submit_rename(&mut self, name: &str) -> Option<(SubmissionId, WireCommand)> {
        let target = self.renaming?;
        if self.name_of(target) == Some(name) {
            self.cancel_rename();
            return None;
        }
        let command = match target {
            Target::Project(project_id) => WireCommand::RenameProject {
                project_id,
                name: name.to_owned(),
            },
            Target::Thread(thread_id) => WireCommand::RenameThread {
                thread_id,
                title: name.to_owned(),
            },
        };
        let submitted = self.submit(
            Pending::Rename {
                target,
                name: name.to_owned(),
            },
            command,
        );
        if submitted.is_some() {
            self.cancel_rename();
        }
        submitted
    }

    /// Whether anything is archived, for the archive to list.
    pub fn has_archived(&self) -> bool {
        self.projects.iter().any(|project| project.archived)
            || self.threads.iter().any(|thread| thread.archived)
    }

    /// Whether the sidebar shows the archive instead of the projects. It
    /// starts showing the projects, and goes back to them when a new
    /// thread is started or sent, or the archive's last row leaves it (as Zed's
    /// sidebar leaves its history for a new thread); with nothing archived
    /// it stays on them.
    pub fn archived_open(&self) -> bool {
        self.archived_open
    }

    /// Show the archive in the sidebar, or the projects again.
    pub fn toggle_archived(&mut self) {
        self.archived_open = !self.archived_open;
        self.rebuild();
    }

    /// The command that archives `target`, with the id its outcome will be
    /// reported under. Nothing moves here: the row moves when the daemon
    /// sends it archived. `None` while not connected.
    pub fn submit_archive(&mut self, target: Target) -> Option<(SubmissionId, WireCommand)> {
        let command = match target {
            Target::Project(project_id) => WireCommand::ArchiveProject { project_id },
            Target::Thread(thread_id) => WireCommand::ArchiveThread { thread_id },
        };
        self.submit(Pending::Archive, command)
    }

    /// The command that archives the selected thread, as
    /// [`Self::submit_archive`]; `None` while a draft is selected or the
    /// thread is in the archive already.
    pub fn submit_archive_selected(&mut self) -> Option<(SubmissionId, WireCommand)> {
        let id = self.selected_thread().filter(|&id| self.listed(id))?;
        self.submit_archive(Target::Thread(id))
    }

    /// The command that unarchives `target`, as [`Self::submit_archive`].
    pub fn submit_unarchive(&mut self, target: Target) -> Option<(SubmissionId, WireCommand)> {
        let command = match target {
            Target::Project(project_id) => WireCommand::UnarchiveProject { project_id },
            Target::Thread(thread_id) => WireCommand::UnarchiveThread { thread_id },
        };
        self.submit(Pending::Archive, command)
    }

    /// What deleting `target` asks first, or `None` if the daemon has sent
    /// no such row. Nothing is sent until it is confirmed
    /// ([`Self::submit_delete`]).
    pub fn delete_prompt(&self, target: Target) -> Option<DeletePrompt> {
        const FINAL: &str = "This cannot be undone.";
        const UNCOMMITTED: &str = "uncommitted changes included";
        match target {
            Target::Thread(id) => {
                let thread = self.thread(id)?;
                // What stays: the project it is in, if any.
                let stays = thread
                    .project_id
                    .and_then(|project| self.project(project))
                    .map(|project| format!("; the project \u{201c}{}\u{201d} stays", project.name))
                    .unwrap_or_default();
                // What goes with it: its worktree, if it has one to lose.
                let worktree = thread
                    .worktree
                    .as_ref()
                    .filter(|_| has_worktree(thread))
                    .map(|worktree| {
                        format!(
                            " Its worktree and branch {} go too, {UNCOMMITTED}.",
                            worktree.branch
                        )
                    })
                    .unwrap_or_default();
                Some(DeletePrompt {
                    target,
                    title: "Delete this thread?".into(),
                    body: format!(
                        "\u{201c}{}\u{201d} and its history will be deleted{stays}.{worktree} \
                         {FINAL}",
                        thread.title
                    ),
                    confirm: "Delete thread".into(),
                    thread_ids: Vec::new(),
                })
            }
            Target::Project(id) => {
                let project = self.project(id)?;
                let thread_ids: Vec<ThreadId> = self
                    .threads
                    .iter()
                    .filter(|thread| thread.project_id == Some(id))
                    .map(|thread| thread.id)
                    .collect();
                let threads = match thread_ids.len() {
                    0 => "has no threads; it".to_owned(),
                    1 => "and its thread".to_owned(),
                    n => format!("and its {n} threads"),
                };
                let in_worktrees = self
                    .threads
                    .iter()
                    .filter(|thread| thread.project_id == Some(id) && has_worktree(thread))
                    .count();
                let worktrees = match (thread_ids.len(), in_worktrees) {
                    (_, 0) => String::new(),
                    (1, _) => format!(" Its worktree and branch go too, {UNCOMMITTED}."),
                    (_, 1) => {
                        format!(" One thread\u{2019}s worktree and branch go too, {UNCOMMITTED}.")
                    }
                    (_, n) => format!(
                        " {n} threads\u{2019} worktrees and branches go too, {UNCOMMITTED}."
                    ),
                };
                Some(DeletePrompt {
                    target,
                    title: "Delete this project?".into(),
                    body: format!(
                        "\u{201c}{}\u{201d} {threads} will be deleted.{worktrees} The folder {} \
                         stays as it is. {FINAL}",
                        project.name, project.root
                    ),
                    confirm: "Delete project".into(),
                    thread_ids,
                })
            }
        }
    }

    /// The command that deletes what `prompt` asked about, once confirmed,
    /// with the id its outcome will be reported under. Rows go when the
    /// daemon sends them removed. `None` while not connected.
    pub fn submit_delete(&mut self, prompt: &DeletePrompt) -> Option<(SubmissionId, WireCommand)> {
        let command = match prompt.target {
            Target::Project(project_id) => WireCommand::DeleteProject {
                project_id,
                thread_ids: prompt.thread_ids.clone(),
            },
            Target::Thread(thread_id) => WireCommand::DeleteThread { thread_id },
        };
        self.submit(Pending::Delete, command)
    }

    /// The command that adds the folder `root` as a project, named by the
    /// daemon after the folder. `None` while not connected.
    pub fn submit_create_project(&mut self, root: &str) -> Option<(SubmissionId, WireCommand)> {
        let command = WireCommand::CreateProject {
            root: root.to_owned(),
            name: None,
        };
        self.submit(Pending::Project, command)
    }

    fn submit(
        &mut self,
        pending: Pending,
        command: WireCommand,
    ) -> Option<(SubmissionId, WireCommand)> {
        if self.status != ConnectionStatus::Connected {
            self.notice = Some(CommandOutcome::NotSent(NOT_CONNECTED.to_owned()));
            return None;
        }
        self.notice = None;
        self.updates.dismiss();
        Some((self.submissions.start(pending), command))
    }

    /// Record what became of submission `id`, given what the composer it
    /// came from holds now. When it did not go through (or may not have),
    /// returns what to put back so the user's text is never lost, unless
    /// something typed since would be overwritten:
    ///
    /// - a new thread's title, into the composer, if it is empty;
    /// - a message, into the thread's composer, if it is empty;
    /// - a name, into its row's rename, which opens again, unless another
    ///   rename is open or the row is gone.
    ///
    /// A new thread that went through ([`CommandOutcome::Created`]) is
    /// selected in place of its draft once its row is here, as Zed's
    /// sidebar turns a draft into its thread; if the draft was left by
    /// then, nothing changes.
    pub fn command_outcome(
        &mut self,
        id: SubmissionId,
        outcome: CommandOutcome,
        composer: &str,
    ) -> Option<Restore> {
        let pending = self.submissions.finish(id);
        if pending == Some(Pending::StopTask) && outcome != CommandOutcome::Accepted {
            self.subagents.stop_over(id);
        }
        match outcome {
            CommandOutcome::Accepted => {
                self.notice = None;
                return None;
            }
            CommandOutcome::Created(thread) => {
                self.notice = None;
                if let Some(Pending::Thread { draft, .. }) = pending {
                    self.opening = Some(Opening { thread, draft });
                    self.rebuild();
                }
                return None;
            }
            _ => {}
        }
        self.notice = Some(outcome);
        match pending? {
            Pending::Thread {
                text,
                attachments,
                draft,
                issue,
            } => {
                // With the words, wherever a draft now is; or, if others
                // were typed since, in the draft they are from.
                let of = Selection::Draft(draft);
                self.composer.put_back(of, attachments);
                if composer.is_empty()
                    && let Some(last) = self.last_draft.filter(|last| *last != of)
                {
                    self.composer.carry(of, last);
                }
                if self.selection == Selection::Draft(draft)
                    && self.start.issue().is_none()
                    && let Some(issue) = issue
                {
                    self.start.pick(StartPick::Issue(issue));
                }
                (composer.is_empty() && !text.is_empty()).then_some(Restore::Composer(text))
            }
            Pending::Message {
                thread_id,
                text,
                attachments,
            } => {
                self.composer
                    .put_back(Selection::Thread(thread_id), attachments);
                (composer.is_empty() && !text.is_empty())
                    .then_some(Restore::Message(thread_id, text))
            }
            Pending::Rename { target, name } if self.renaming.is_none() => {
                self.start_rename(target)?;
                Some(Restore::Rename(name))
            }
            _ => None,
        }
    }

    /// Where the daemon says it runs (its `welcome`).
    /// The plan usage the daemon sent; `None` when there is none to show.
    pub fn set_usage(&mut self, usage: Option<WireUsage>) {
        self.usage = usage;
    }

    /// GitHub as the daemon last read it: each thread's pull request, for
    /// its sidebar row.
    pub fn set_github(&mut self, github: &WireGithub) {
        let login = match &github.cli {
            oneiric_protocol::github::WireGhCli::Found {
                sign_in: oneiric_protocol::github::WireGhSignIn::SignedIn { login },
                ..
            } => Some(login.clone()),
            _ => None,
        };
        self.pull_request_panel_mut().set_login(login);
        self.pull_requests = github
            .pull_requests
            .iter()
            .map(|pull| (pull.thread_id, pull.pull_request.clone()))
            .collect();
        self.rebuild();
    }

    pub fn usage(&self) -> Option<&WireUsage> {
        self.usage.as_ref()
    }

    /// The status bar's usage meter as of now ([`Self::set_now`]), or
    /// `None` to hide it.
    pub fn usage_meter(&self) -> Option<UsageMeter> {
        let waiting = self
            .threads
            .iter()
            .filter(|thread| matches!(thread.status, WireThreadStatus::WaitingForUsageLimit { .. }))
            .count();
        UsageMeter::new(self.usage.as_ref(), self.now_ms)
            .map(|meter| meter.with_waiting_threads(waiting))
    }

    /// Thread `thread_id`'s auto-resume choices, its own checked; none for
    /// a thread the daemon has not sent.
    pub fn auto_resume_options(&self, thread_id: ThreadId) -> Vec<AutoResumeOption> {
        self.thread(thread_id).map_or_else(Vec::new, |thread| {
            let setting = self.settings.of(thread.project_id).auto_resume;
            auto_resume::options(thread.auto_resume, setting)
        })
    }

    /// Choose `choice` for thread `thread_id`: `set_auto_resume`, unless
    /// it already has it. The menus change when its row says so.
    pub fn submit_auto_resume(
        &mut self,
        thread_id: ThreadId,
        choice: AutoResumeChoice,
    ) -> Option<(SubmissionId, WireCommand)> {
        let thread = self.thread(thread_id)?;
        if AutoResumeChoice::of(thread.auto_resume) == choice {
            return None;
        }
        self.submit(
            Pending::AutoResume,
            WireCommand::SetAutoResume {
                thread_id,
                auto_resume: choice.wire(),
            },
        )
    }

    pub fn set_machine(&mut self, machine: WireMachine) {
        self.machine = Some(machine);
    }

    /// The account the title bar shows: the daemon's user and machine, kept
    /// while the connection is down (the next daemon may say otherwise);
    /// before any daemon has said, the connection's state.
    pub fn account(&self) -> Account {
        match &self.machine {
            Some(machine) => Account {
                initial: machine
                    .user
                    .chars()
                    .find(|c| c.is_alphanumeric())
                    .map(|c| c.to_uppercase().collect())
                    .unwrap_or_default(),
                name: machine.user.clone(),
                host: Some(machine.host.clone()),
            },
            None => Account {
                initial: String::new(),
                name: match self.status {
                    ConnectionStatus::Disconnected(_) => "Not connected".to_owned(),
                    _ => "Connecting…".to_owned(),
                },
                host: None,
            },
        }
    }

    /// The connection is up. With `reset` the daemon could not resume from
    /// where these rows came from (a log it no longer has): they are
    /// dropped, and a snapshot follows.
    pub fn connected(&mut self, reset: bool) {
        if reset {
            self.projects.clear();
            self.threads.clear();
            self.open_items.clear();
            self.notice = None;
            self.rebuild();
        }
        self.status = ConnectionStatus::Connected;
    }

    /// Show `projects` and `threads`, in the daemon's order, replacing
    /// every row.
    pub fn show_snapshot(&mut self, projects: &[WireProject], threads: &[WireThread]) {
        self.change_rows(|model| {
            model.projects = projects.iter().map(project_row).collect();
            model.threads = threads.iter().map(thread_row).collect();
        });
    }

    /// `project` changed: a known one keeps its place, a new one goes last.
    pub fn upsert_project(&mut self, project: &WireProject) {
        let row = project_row(project);
        self.change_rows(|model| {
            match model.projects.iter_mut().find(|known| known.id == row.id) {
                Some(known) => *known = row,
                None => model.projects.push(row),
            }
        });
    }

    /// `thread` just changed: its row, new or not, moves to the top. If it
    /// was selected and is now archived, its neighbour is selected
    /// ([`Self::change_rows`]).
    pub fn upsert_thread(&mut self, thread: &WireThread) {
        self.change_rows(|model| {
            model.threads.retain(|known| known.id != thread.thread_id);
            model.threads.insert(0, thread_row(thread));
        });
    }

    /// The daemon deleted the project `id`: its row goes (its threads were
    /// removed before it).
    pub fn remove_project(&mut self, id: ProjectId) {
        self.change_rows(|model| model.projects.retain(|project| project.id != id));
    }

    /// The daemon deleted the thread `id`: its row goes. If it was
    /// selected, its neighbour is selected ([`Self::change_rows`]).
    pub fn remove_thread(&mut self, id: ThreadId) {
        self.change_rows(|model| model.threads.retain(|thread| thread.id != id));
        self.terminals.forget(id);
    }

    /// Whether thread `id` is listed in the archive: archived itself, or
    /// in an archived project.
    pub fn in_archive(&self, id: ThreadId) -> bool {
        self.thread(id)
            .is_some_and(|thread| self.thread_in_archive(thread))
    }

    fn thread_in_archive(&self, thread: &ThreadRow) -> bool {
        thread.archived || sidebar::in_archived_project(&self.projects, thread)
    }

    /// Apply `change` to the rows the daemon sent, then rebuild. If it took
    /// the selected thread out of the projects (it, or its project, was
    /// archived, or it was deleted), the selection moves to its neighbour,
    /// as Zed's sidebar does when it archives or deletes the active thread
    /// ([`sidebar::neighbour`]), among the threads shown (none in a
    /// collapsed group); with none left, to a draft in its group (in no
    /// project, if that project is gone or archived).
    ///
    /// The neighbour is counted in the rows as they were. Those are
    /// [`Self::entries`] themselves until the rebuild at the end, so they
    /// are worked out again only when the sidebar does not show the thread
    /// (the archive is open, or its group is collapsed).
    fn change_rows(&mut self, change: impl FnOnce(&mut Self)) {
        let leaving =
            self.selected_thread()
                .filter(|&id| self.listed(id))
                .and_then(|id| {
                    let group = self.thread(id)?.group();
                    let shown = self.entries.iter().any(
                        |entry| matches!(entry, SidebarEntry::Thread { id: at, .. } if *at == id),
                    );
                    Some((id, group, (!shown).then(|| self.listed_entries(group))))
                });
        change(self);
        if let Some((id, group, listed)) = leaving
            && !self.listed(id)
        {
            let shown = |other: ThreadId| {
                self.thread(other).is_some_and(|thread| {
                    !self.thread_in_archive(thread) && !self.collapsed.contains(&thread.group())
                })
            };
            let before = listed.as_deref().unwrap_or(&self.entries);
            let next = sidebar::neighbour(before, id, shown);
            match next {
                Some(thread) => self.selection = Selection::Thread(thread),
                None => self.show_draft(group),
            }
        }
        self.rebuild();
    }

    /// Whether thread `id` is listed in the projects: it exists and is not
    /// in the archive.
    fn listed(&self, id: ThreadId) -> bool {
        self.thread(id)
            .is_some_and(|thread| !self.thread_in_archive(thread))
    }

    /// The projects' rows as listed now, for [`sidebar::neighbour`], with
    /// `open` listed even if it is collapsed, so the selected thread in it
    /// has a place to count from.
    fn listed_entries(&self, open: Group) -> Vec<SidebarEntry> {
        let mut collapsed = self.collapsed.clone();
        collapsed.remove(&open);
        sidebar::entries(
            &self.projects,
            &self.threads,
            &sidebar::Shown {
                now_ms: self.now_ms,
                collapsed: &collapsed,
                selection: self.selection,
                renaming: self.renaming,
                pull_requests: &self.pull_requests,
            },
        )
    }

    fn project(&self, id: ProjectId) -> Option<&ProjectRow> {
        self.projects.iter().find(|project| project.id == id)
    }

    fn thread(&self, id: ThreadId) -> Option<&ThreadRow> {
        self.threads.iter().find(|thread| thread.id == id)
    }

    /// The name `target` has now, if the daemon has sent its row.
    fn name_of(&self, target: Target) -> Option<&str> {
        match target {
            Target::Project(id) => self.project(id).map(|project| project.name.as_str()),
            Target::Thread(id) => self.thread(id).map(|thread| thread.title.as_str()),
        }
    }

    fn group_name(&self, group: Group) -> String {
        group_name(&self.projects, group)
    }

    /// Recompute the sidebar's rows: select a thread this window created
    /// once its row is here ([`Self::command_outcome`]), and let go of a
    /// selection or a rename whose thread or project is gone, of a draft in
    /// a project that is archived (it takes no new threads), and of the
    /// archive once nothing is in it.
    fn rebuild(&mut self) {
        if !self.has_archived() {
            self.archived_open = false;
        }
        // The draft turns into the thread it created, once its row is
        // here; a draft left by then stays left.
        if let Some(Opening { thread, draft }) = self.opening
            && (self.selection != Selection::Draft(draft) || self.thread(thread).is_some())
        {
            if self.selection == Selection::Draft(draft) {
                self.selection = Selection::Thread(thread);
                self.opened = Some(thread);
            }
            self.opening = None;
        }
        let selection_exists = match self.selection {
            Selection::Thread(id) => self.threads.iter().any(|thread| thread.id == id),
            Selection::Draft(group) => group
                .project_id()
                .is_none_or(|id| self.project(id).is_some_and(|project| !project.archived)),
        };
        if !selection_exists {
            self.show_draft(Group::NoProject);
        }
        if let Some(target) = self.renaming
            && self.name_of(target).is_none()
        {
            self.renaming = None;
        }

        let shown = sidebar::Shown {
            now_ms: self.now_ms,
            collapsed: &self.collapsed,
            selection: self.selection,
            renaming: self.renaming,
            pull_requests: &self.pull_requests,
        };
        self.entries = if self.archived_open {
            sidebar::archived_entries(&self.projects, &self.threads, &shown)
        } else {
            sidebar::entries(&self.projects, &self.threads, &shown)
        };
    }
}

/// What `group` is called: its project's name, or [`NO_PROJECT`].
fn group_name(projects: &[ProjectRow], group: Group) -> String {
    match group.project_id() {
        Some(id) => projects
            .iter()
            .find(|project| project.id == id)
            .map(|project| project.name.clone())
            .unwrap_or_default(),
        None => NO_PROJECT.to_owned(),
    }
}

/// Whether a thread whose row says `status` is running a turn.
fn runs_turn(status: WireThreadStatus) -> bool {
    match status {
        WireThreadStatus::Running
        | WireThreadStatus::NeedsApproval
        | WireThreadStatus::WaitingForUsageLimit { .. } => true,
        WireThreadStatus::Idle
        | WireThreadStatus::Failed
        | WireThreadStatus::UsageLimited { .. } => false,
    }
}

fn project_row(project: &WireProject) -> ProjectRow {
    ProjectRow {
        id: project.project_id,
        name: project.name.clone(),
        root: project.root.clone(),
        archived: project.archived_at_ms.is_some(),
        new_threads_in_worktree: project.new_threads_in_worktree,
    }
}

fn thread_row(thread: &WireThread) -> ThreadRow {
    ThreadRow {
        id: thread.thread_id,
        project_id: thread.project_id,
        title: thread.title.clone(),
        created_at_ms: thread.created_at_ms,
        archived: thread.archived_at_ms.is_some(),
        created_by: thread.created_by.clone(),
        status: thread.status,
        approvals: thread.approvals.clone(),
        queue: thread.queue.clone(),
        queue_paused: thread.queue_paused,
        auto_resume: thread.auto_resume,
        retry_turns: thread.retry_turns.clone(),
        permission_mode: thread.permission_mode,
        worktree: thread.worktree.as_deref().cloned(),
        git: thread.git.as_deref().cloned(),
        seed: thread.seed.clone(),
        model: thread.model.clone(),
        effort: thread.effort.clone(),
        context: thread.context,
        terminal: thread.terminal.clone(),
    }
}

/// Whether deleting `thread` removes a worktree of its own: one ready or
/// still being made, or one git made before copying files into it
/// failed. One git could not make left nothing to lose.
fn has_worktree(thread: &ThreadRow) -> bool {
    thread.worktree.as_ref().is_some_and(|worktree| {
        !matches!(
            worktree.status,
            WireWorktreeStatus::Failed { path: None, .. }
        )
    })
}
#[cfg(test)]
mod tests {
    use oneiric_protocol::settings::{ClaudePermissionMode, Settings};
    use oneiric_protocol::{
        WireSetupFailure, WireSetupStep, WireSetupStepKind, WireSetupStepState, WireWorktreeSetup,
    };

    use super::*;
    use crate::view_model::Tone;
    use oneiric_protocol::providers::{WireModel, WireProgram, WireSignIn};
    use oneiric_protocol::start::{WireStartFrom, WireStartKind, WireStartPoint};
    use oneiric_protocol::usage::WireProvider;

    #[test]
    fn the_account_is_the_daemons_user_and_machine() {
        let mut model = WorkspaceModel::default();
        assert_eq!(
            model.account(),
            Account {
                initial: String::new(),
                name: "Connecting…".into(),
                host: None,
            }
        );
        model.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert_eq!(model.account().name, "Not connected");
        model.set_machine(WireMachine {
            user: "eryk hadała".into(),
            host: "DESKTOP-1".into(),
        });
        assert_eq!(
            model.account(),
            Account {
                initial: "E".into(),
                name: "eryk hadała".into(),
                host: Some("DESKTOP-1".into()),
            }
        );
        // Kept while the connection is down.
        model.set_status(ConnectionStatus::Disconnected("lost".into()));
        assert_eq!(model.account().host.as_deref(), Some("DESKTOP-1"));
    }

    #[test]
    fn an_avatar_starts_with_a_letter_or_digit() {
        let mut model = WorkspaceModel::default();
        model.set_machine(WireMachine {
            user: " _łukasz".into(),
            host: "h".into(),
        });
        assert_eq!(model.account().initial, "Ł");
        model.set_machine(WireMachine {
            user: "--".into(),
            host: "h".into(),
        });
        assert_eq!(model.account().initial, "");
    }

    fn thread(id: u64, project_id: Option<u64>, title: &str) -> WireThread {
        WireThread {
            ended_turn: None,
            created_by: None,
            context: None,
            effort: None,
            model: None,
            thread_id: ThreadId::new(id),
            project_id: project_id.map(ProjectId::new),
            title: title.into(),
            created_at_ms: 0,
            archived_at_ms: None,
            status: Default::default(),
            approvals: Vec::new(),
            queue: Vec::new(),
            queue_paused: false,
            auto_resume: None,
            retry_turns: Vec::new(),
            permission_mode: None,
            worktree: None,
            git: None,
            seed: None,
            terminal: None,
        }
    }

    fn project(id: u64, name: &str) -> WireProject {
        WireProject {
            project_id: ProjectId::new(id),
            name: name.into(),
            root: format!("C:\\work\\{name}"),
            created_at_ms: 0,
            archived_at_ms: None,
            new_threads_in_worktree: false,
        }
    }

    fn archived<T>(mut row: T, set: impl FnOnce(&mut T)) -> T {
        set(&mut row);
        row
    }

    fn archived_thread(id: u64, project_id: Option<u64>, title: &str) -> WireThread {
        archived(thread(id, project_id, title), |t| {
            t.archived_at_ms = Some(5)
        })
    }

    fn archived_project(id: u64, name: &str) -> WireProject {
        archived(project(id, name), |p| p.archived_at_ms = Some(5))
    }

    fn titles(model: &WorkspaceModel) -> Vec<&str> {
        model.threads().iter().map(|r| r.title.as_str()).collect()
    }

    /// The sidebar as text: `# group (threads)`, `- thread`, `> collapsed
    /// group`, a `*` after a selected thread or the group being drafted in.
    fn sidebar(model: &WorkspaceModel) -> Vec<String> {
        model
            .entries()
            .iter()
            .map(|entry| match entry {
                SidebarEntry::Group {
                    name,
                    thread_count,
                    collapsed,
                    drafting,
                    renaming,
                    ..
                } => format!(
                    "{} {}{name}{} ({thread_count}){}",
                    if *collapsed { ">" } else { "#" },
                    if *renaming { "[" } else { "" },
                    if *renaming { "]" } else { "" },
                    if *drafting { " *" } else { "" }
                ),
                SidebarEntry::NoThreads { .. } => "- (no threads)".to_owned(),
                SidebarEntry::Thread {
                    title,
                    selected,
                    renaming,
                    meta,
                    ..
                } => {
                    let title = if *renaming {
                        format!("[{title}]")
                    } else {
                        title.clone()
                    };
                    let meta = meta.as_ref().map(|m| format!(" · {m}")).unwrap_or_default();
                    format!("- {title}{meta}{}", if *selected { " *" } else { "" })
                }
            })
            .collect()
    }

    /// The list is most recently changed first: an upserted row, known or
    /// new, moves to the top, and appears once.
    #[test]
    fn an_upserted_thread_moves_to_the_top() {
        let mut model = WorkspaceModel::default();
        model.show_snapshot(&[], &[thread(2, None, "t2"), thread(1, None, "t1")]);
        model.upsert_thread(&thread(1, None, "renamed"));
        assert_eq!(titles(&model), ["renamed", "t2"]);
        model.upsert_thread(&thread(3, None, "t3"));
        assert_eq!(titles(&model), ["t3", "renamed", "t2"]);
    }

    /// Each project heads its threads, in the daemon's order: projects as
    /// created, threads most recent first. Threads in no project come
    /// last, under a header of their own.
    #[test]
    fn the_sidebar_groups_threads_under_their_project() {
        let model = WorkspaceModel::fixture_with_projects();
        assert_eq!(
            sidebar(&model),
            [
                "# oneiric (2)",
                "- Projects and threads in the sidebar",
                "- Refactor the session state machine",
                "# the-zed (1)",
                "- Read how the sidebar groups threads",
                "# No project (1) *",
                "- Draft release notes",
            ]
        );
    }

    /// An open project without threads says so under its header, as Zed's
    /// threads sidebar does; collapsed, it is a header alone. "No project"
    /// is listed only with threads.
    #[test]
    fn a_project_without_threads_says_so_and_no_project_needs_threads() {
        let mut model = WorkspaceModel::default();
        model.show_snapshot(&[project(1, "empty")], &[]);
        assert_eq!(sidebar(&model), ["# empty (0)", "- (no threads)"]);
        model.toggle_group(Group::Project(ProjectId::new(1)));
        assert_eq!(sidebar(&model), ["> empty (0)"]);
    }

    /// A renamed project keeps its place; a new one goes last.
    #[test]
    fn an_upserted_project_keeps_its_place() {
        let mut model = WorkspaceModel::default();
        model.show_snapshot(&[project(1, "a"), project(2, "b")], &[]);
        model.upsert_project(&project(1, "renamed"));
        model.upsert_project(&project(3, "c"));
        assert_eq!(
            sidebar(&model),
            [
                "# renamed (0)",
                "- (no threads)",
                "# b (0)",
                "- (no threads)",
                "# c (0)",
                "- (no threads)",
            ]
        );
    }

    #[test]
    fn a_thread_moving_to_the_top_stays_in_its_group() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.upsert_thread(&thread(1, Some(1), "Refactor, again"));
        assert_eq!(
            sidebar(&model)[..3],
            [
                "# oneiric (2)",
                "- Refactor, again",
                "- Projects and threads in the sidebar"
            ]
        );
    }

    #[test]
    fn a_collapsed_group_hides_its_threads_until_expanded() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.toggle_group(Group::Project(ProjectId::new(1)));
        assert_eq!(sidebar(&model)[..2], ["> oneiric (2)", "# the-zed (1)"]);
        // Collapsing survives new rows.
        model.upsert_thread(&thread(9, Some(1), "new"));
        assert_eq!(sidebar(&model)[0], "> oneiric (3)");
        model.toggle_group(Group::Project(ProjectId::new(1)));
        assert_eq!(sidebar(&model)[..2], ["# oneiric (3)", "- new"]);
    }

    /// The sidebar is drawn while open, except in full screen.
    #[test]
    fn the_sidebar_is_shown_unless_closed_or_in_full_screen() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert!(model.sidebar_shown());
        model.toggle_right_panel_full_screen();
        assert!(!model.sidebar_shown());
        model.toggle_right_panel_full_screen();
        model.toggle_sidebar();
        assert!(!model.sidebar_shown());
    }

    /// The title bar's part over the sidebar follows the sidebar's width,
    /// and keeps the last one on the frame the sidebar comes back on, when
    /// the hidden panel still measures zero.
    #[test]
    fn the_sidebar_width_survives_hiding_the_sidebar() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert_eq!(model.sidebar_width(0., 264.), Some(264.));
        assert_eq!(model.sidebar_width(320., 264.), Some(320.));
        model.toggle_sidebar();
        assert_eq!(model.sidebar_width(0., 264.), None);
        model.toggle_sidebar();
        assert_eq!(model.sidebar_width(0., 264.), Some(320.));
        assert_eq!(model.sidebar_width(400., 264.), Some(400.));
    }

    /// The title bar names the thread shown, or a new one being written.
    #[test]
    fn the_title_names_what_the_centre_shows() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert_eq!(model.title(), "New thread");
        model.select_thread(ThreadId::new(2));
        assert_eq!(model.title(), "Read how the sidebar groups threads");
    }

    #[test]
    fn selecting_a_thread_shows_it_in_the_centre() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(2));
        assert_eq!(
            model.center(),
            Center::Thread {
                title: "Read how the sidebar groups threads".into(),
                project: "the-zed".into(),
            }
        );
        assert!(sidebar(&model).contains(&"- Read how the sidebar groups threads *".to_owned()));
        // Unknown threads cannot be selected.
        model.select_thread(ThreadId::new(99));
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(2)));
    }

    /// A draft in a project shows where the thread will run, and its
    /// composer sends `create_thread` for that project.
    #[test]
    fn a_draft_creates_its_thread_in_its_project() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::Project(ProjectId::new(2)));
        assert_eq!(
            model.center(),
            Center::Draft {
                project: "the-zed".into(),
                root: Some("C:\\work\\the-zed".into()),
                worktree: Some(false),
            }
        );
        assert!(sidebar(&model).contains(&"# the-zed (1) *".to_owned()));
        let (_, command) = model.submit_create_thread("Fix login").unwrap();
        assert_eq!(
            command,
            WireCommand::CreateThread {
                setup: first_message("Fix login"),
                issue: None,
                model: None,
                title: String::new(),
                project_id: Some(ProjectId::new(2)),
            }
        );
    }

    /// A draft in a project offers its own worktree, starting as the
    /// project's last thread did; chosen, the thread is created in one. A
    /// draft in no project has no repository to make one of.
    #[test]
    fn a_draft_in_a_project_can_ask_for_a_worktree() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.upsert_project(&archived(project(2, "the-zed"), |p| {
            p.new_threads_in_worktree = true;
        }));
        model.start_draft(Group::Project(ProjectId::new(2)));
        assert!(matches!(
            model.center(),
            Center::Draft {
                worktree: Some(true),
                ..
            }
        ));
        model.set_draft_worktree(false);
        assert!(matches!(
            model.center(),
            Center::Draft {
                worktree: Some(false),
                ..
            }
        ));
        model.set_draft_worktree(true);
        let (_, command) = model.submit_create_thread("Fix login").unwrap();
        assert_eq!(
            command,
            WireCommand::CreateThreadInWorktree {
                setup: first_message("Fix login"),
                model: None,
                title: String::new(),
                project_id: ProjectId::new(2),
                start: Some(WireStartFrom::DefaultBranch),
            }
        );
        // A new draft starts from the project's choice again.
        model.start_draft(Group::NoProject);
        assert!(matches!(
            model.center(),
            Center::Draft { worktree: None, .. }
        ));
        model.set_draft_worktree(true);
        let (_, command) = model.submit_create_thread("loose").unwrap();
        assert!(matches!(
            command,
            WireCommand::CreateThread {
                project_id: None,
                ..
            }
        ));
    }

    /// What a new thread starts with when only `text` was typed.
    fn first_message(text: &str) -> WireThreadSetup {
        WireThreadSetup {
            message: Some(WireUserMessage {
                text: text.into(),
                attachments: Vec::new(),
            }),
            ..WireThreadSetup::default()
        }
    }

    /// The same, with [`issue_418`] picked: it goes with the message.
    fn with_issue_418(text: &str) -> WireThreadSetup {
        WireThreadSetup {
            message: Some(WireUserMessage {
                text: text.into(),
                attachments: vec![WireAttachment::Issue {
                    number: 418,
                    title: "CSV export breaks on emoji".into(),
                }],
            }),
            ..WireThreadSetup::default()
        }
    }

    fn issue_418() -> WireStartPoint {
        WireStartPoint::Issue {
            number: 418,
            title: "CSV export breaks on emoji".into(),
            branch: "418-csv-export-breaks-on-emoji".into(),
        }
    }

    fn repository() -> Result<StartPoints, NoStartPoints> {
        Ok(StartPoints {
            base: Some("origin/main".into()),
            ..StartPoints::default()
        })
    }

    /// A project with no git offers no worktree, base branch or issue, and
    /// its thread works in its folder, though its last one asked for a
    /// worktree.
    #[test]
    fn a_draft_in_a_project_with_no_git_offers_no_worktree() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let project = Group::Project(ProjectId::new(1));
        model.start_draft(project);
        model.set_draft_worktree(true);
        assert!(!model.draft_has_repository(), "not until the daemon said");
        let (_, first) = model.first_start_search().unwrap();
        model.start_points(
            first.id,
            Ok(StartPoints {
                no_repository: true,
                ..StartPoints::default()
            }),
        );
        assert!(!model.draft_has_repository());
        assert!(matches!(
            model.center(),
            Center::Draft { worktree: None, .. }
        ));
        let (_, command) = model.submit_create_thread("t").unwrap();
        assert!(
            matches!(command, WireCommand::CreateThread { .. }),
            "{command:?}"
        );
        // `git init` meanwhile: the next draft asks again.
        model.start_draft(project);
        let (_, again) = model.first_start_search().unwrap();
        model.start_points(again.id, repository());
        assert!(model.draft_has_repository());
        model.start_draft(project);
        assert!(model.draft_has_repository(), "known for the next draft");
        // Asked and not answered, they are offered, and say why.
        model.start_draft(Group::Project(ProjectId::new(2)));
        let (_, asked) = model.first_start_search().unwrap();
        model.start_points(
            asked.id,
            Err(NoStartPoints::Refused("the folder is gone".into())),
        );
        assert!(model.draft_has_repository());
    }

    /// Open the issue picker, answer its search with issue 418 and pick
    /// it.
    fn pick_issue_418(model: &mut WorkspaceModel) {
        let (project, search) = model.open_start_list(StartList::Issues).unwrap();
        assert_eq!(project, ProjectId::new(1));
        assert_eq!(search.kind, WireStartKind::Issue);
        model.start_points(
            search.id,
            Ok(StartPoints {
                points: vec![issue_418()],
                ..StartPoints::default()
            }),
        );
        let row = model.start_picker().rows(StartList::Issues).remove(0);
        model.pick_start(row.pick);
    }

    /// A draft's worktree starts a new branch from the base branch picked,
    /// named after the issue picked, which also names the thread when
    /// nothing is typed (ADR 0022).
    #[test]
    fn a_drafts_worktree_starts_from_the_issue_and_base_picked() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::Project(ProjectId::new(1)));
        model.set_draft_worktree(true);
        let (project, first) = model.first_start_search().unwrap();
        assert_eq!(project, ProjectId::new(1));
        assert_eq!(model.first_start_search(), None, "once");
        model.start_points(first.id, repository());
        assert!(!model.draft_ready(""));
        pick_issue_418(&mut model);
        assert!(model.draft_ready(""), "the issue names the thread");
        assert_eq!(model.draft_placeholder(), "CSV export breaks on emoji");
        model.pick_start(StartPick::Base("release/2".into()));
        let (_, command) = model.submit_create_thread("").unwrap();
        assert_eq!(
            command,
            WireCommand::CreateThreadInWorktree {
                setup: with_issue_418(""),
                title: "CSV export breaks on emoji".into(),
                project_id: ProjectId::new(1),
                start: Some(WireStartFrom::Issue {
                    number: 418,
                    title: "CSV export breaks on emoji".into(),
                    // It goes with the first message instead.
                    seed: false,
                    base: Some("release/2".into()),
                }),
                model: None,
            }
        );
    }

    /// In the current checkout the issue goes with the thread too, and the
    /// base branch plays no part. A draft in no project has neither.
    #[test]
    fn an_issue_can_be_picked_for_the_current_checkout() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::Project(ProjectId::new(1)));
        pick_issue_418(&mut model);
        model.pick_start(StartPick::Base("release/2".into()));
        let (_, command) = model.submit_create_thread("Fix the export").unwrap();
        assert_eq!(
            command,
            WireCommand::CreateThread {
                setup: with_issue_418("Fix the export"),
                title: String::new(),
                project_id: Some(ProjectId::new(1)),
                model: None,
                issue: None,
            }
        );
        model.start_draft(Group::NoProject);
        assert_eq!(model.open_start_list(StartList::Issues), None);
        assert!(
            !model.draft_ready(""),
            "the last draft's issue went with it"
        );
    }

    /// Sent once, the issue leaves the draft as its text does, so a second
    /// Enter starts no second thread from it; refused, it comes back.
    #[test]
    fn a_sent_issue_leaves_the_draft_and_comes_back_if_it_failed() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::Project(ProjectId::new(1)));
        pick_issue_418(&mut model);
        let (id, _) = model.submit_create_thread("").unwrap();
        assert!(!model.draft_ready(""));
        model.command_outcome(id, CommandOutcome::Rejected("no".into()), "");
        assert_eq!(model.start_picker().issue().unwrap().number, 418);
    }

    /// A draft the window falls back to (its last thread was archived, its
    /// project deleted) keeps nothing picked for the draft before it.
    #[test]
    fn a_draft_fallen_back_to_keeps_no_pick_of_another() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.set_providers(&[claude_with_models()]);
        model.start_draft(Group::Project(ProjectId::new(1)));
        model.set_draft_worktree(true);
        model.choose_model("opus");
        pick_issue_418(&mut model);
        model.remove_project(ProjectId::new(1));
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
        assert_eq!(model.start_picker().issue(), None);
        assert_eq!(model.model_choice().unwrap().label, "Default");

        // The only thread there is, archived: a draft in its place, with
        // what was picked before the thread was shown gone.
        let mut model = WorkspaceModel::default();
        model.set_status(ConnectionStatus::Connected);
        let mut only = thread(9, None, "only");
        model.show_snapshot(&[], std::slice::from_ref(&only));
        model.start_draft(Group::NoProject);
        model.pick_start(StartPick::Base("release/2".into()));
        model.select_thread(ThreadId::new(9));
        only.archived_at_ms = Some(1);
        model.upsert_thread(&only);
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
        assert_eq!(
            model.start_picker().worktree_start(),
            WireStartFrom::DefaultBranch
        );
    }

    /// While the daemon is away a draft asks nothing, and asks once it is
    /// back: a question lost with the connection says nothing of git.
    #[test]
    fn a_draft_asks_for_its_repository_once_connected() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::Project(ProjectId::new(1)));
        let (_, lost) = model.first_start_search().unwrap();
        model.set_status(ConnectionStatus::Disconnected("gone".into()));
        model.start_points(lost.id, Err(NoStartPoints::Unanswered("gone".into())));
        assert!(!model.draft_has_repository());
        assert_eq!(model.first_start_search(), None);
        model.set_status(ConnectionStatus::Connected);
        assert!(model.first_start_search().is_some());
    }

    fn claude_with_models() -> WireProviderStatus {
        let models = [("default", "Default (recommended)"), ("opus", "Opus")];
        WireProviderStatus {
            provider: WireProvider::Claude,
            checking: false,
            checked_at_ms: None,
            program: WireProgram::Unchecked,
            sign_in: WireSignIn::Unknown,
            models: models
                .map(|(value, label)| WireModel {
                    efforts: Vec::new(),
                    value: value.into(),
                    label: label.into(),
                    description: None,
                    default: value == "default",
                })
                .into(),
        }
    }

    /// The model picked in a draft goes with its thread; one picked in a
    /// thread is sent, and shows once the daemon's row has it.
    #[test]
    fn the_model_picked_is_the_drafts_or_the_threads() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::NoProject);
        assert_eq!(model.model_choice(), None, "no models known yet");
        model.set_providers(&[claude_with_models()]);
        assert_eq!(model.model_choice().unwrap().label, "Default");
        let mut settings = Settings::default();
        settings.providers.claude.model = Some("opus".into());
        model.set_settings(&settings, &[]);
        assert_eq!(model.model_choice().unwrap().label, "Opus");
        assert_eq!(model.choose_model("default"), None, "kept for the thread");
        assert_eq!(model.model_choice().unwrap().label, "Default");
        let (_, command) = model.submit_create_thread("t").unwrap();
        assert!(
            matches!(&command, WireCommand::CreateThread { model: Some(m), .. } if m == "default"),
            "{command:?}"
        );

        model.select_thread(ThreadId::new(1));
        assert_eq!(model.model_choice().unwrap().label, "Opus", "the setting");
        let (_, command) = model.choose_model("default").unwrap();
        assert_eq!(
            command,
            WireCommand::SetThreadModel {
                thread_id: ThreadId::new(1),
                model: Some("default".into()),
            }
        );
        let mut row = thread(1, Some(1), "t");
        row.model = Some("default".into());
        model.upsert_thread(&row);
        assert_eq!(model.model_choice().unwrap().label, "Default");
        assert_eq!(model.choose_model("default"), None, "chosen already");
    }

    /// A thread's seed (an issue it started from) goes with its first
    /// message: its composer says so, by the issue's first line.
    #[test]
    fn a_threads_seed_is_named_on_its_composer() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let mut row = thread(9, Some(1), "CSV export breaks on emoji");
        row.seed = Some("Issue #12345: CSV export breaks on emoji\nhttps://x\n\nBody".into());
        model.upsert_thread(&row);
        model.select_thread(ThreadId::new(9));
        assert_eq!(
            model.seed_note().as_deref(),
            Some("Sent with your first message: Issue #12345: CSV export breaks on emoji")
        );
        row.seed = None;
        model.upsert_thread(&row);
        assert_eq!(model.seed_note(), None);
    }

    /// The selected thread's composer says which branch its ready
    /// worktree is on; while the worktree is made or set up, or a step
    /// failed, its steps over the composer say it instead.
    #[test]
    fn the_composer_says_which_worktree_the_thread_works_in() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(1));
        assert_eq!(model.worktree_hint(), None);
        let with = |status, setup| {
            archived(thread(1, Some(1), "t"), |t| {
                t.worktree = Some(Box::new(WireWorktree {
                    branch: "oneiric/thread-1".into(),
                    status,
                    setup_failure: None,
                    setup,
                }));
            })
        };
        let creating = WireWorktreeSetup {
            steps: vec![WireSetupStep {
                step: WireSetupStepKind::CreateWorktree,
                state: WireSetupStepState::Running,
                failure: None,
            }],
            script: None,
            can_retry: false,
            can_skip: false,
        };
        model.upsert_thread(&with(WireWorktreeStatus::Creating, Some(creating)));
        assert_eq!(model.worktree_hint(), None);
        assert_eq!(model.setup_steps().unwrap().title, "Setting up worktree");
        model.upsert_thread(&with(
            WireWorktreeStatus::Ready {
                path: "C:\\wt\\app\\thread-1".into(),
            },
            None,
        ));
        assert_eq!(
            model.worktree_hint(),
            Some(WorktreeHint {
                text: "oneiric/thread-1 · worktree".into(),
                tooltip: "C:\\wt\\app\\thread-1".into(),
            })
        );
        assert_eq!(model.setup_steps(), None, "gone once ready");
    }

    /// A failed step's Retry, and a failed script's "Continue without
    /// setup", send their commands once; the buttons wait meanwhile, and
    /// neither is offered when the daemon does not offer it.
    #[test]
    fn a_failed_setup_step_is_retried_or_gone_past_once() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(1));
        let with = |can_skip| {
            archived(thread(1, Some(1), "t"), |t| {
                t.worktree = Some(Box::new(WireWorktree {
                    branch: "oneiric/thread-1".into(),
                    status: WireWorktreeStatus::Ready { path: "p".into() },
                    setup_failure: None,
                    setup: Some(WireWorktreeSetup {
                        steps: vec![WireSetupStep {
                            step: WireSetupStepKind::RunScript,
                            state: WireSetupStepState::Failed,
                            failure: Some(WireSetupFailure {
                                message: "exited with code 1".into(),
                                output: String::new(),
                            }),
                        }],
                        script: Some("pnpm i".into()),
                        can_retry: true,
                        can_skip,
                    }),
                }));
            })
        };
        model.upsert_thread(&with(false));
        assert_eq!(model.submit_skip_setup(), None, "not offered");
        model.upsert_thread(&with(true));
        let thread_id = ThreadId::new(1);
        let (_, retry) = model.submit_retry_setup().unwrap();
        assert_eq!(retry, WireCommand::RetryWorktreeSetup { thread_id });
        assert!(model.setup_steps().unwrap().waiting);
        assert_eq!(model.submit_retry_setup(), None, "on its way");
        assert_eq!(model.submit_skip_setup(), None, "on its way");

        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(1));
        model.upsert_thread(&with(true));
        let (_, skip) = model.submit_skip_setup().unwrap();
        assert_eq!(skip, WireCommand::SkipWorktreeSetup { thread_id });
    }

    /// A thread's row says its worktree is being made or set up, or that
    /// it or its setup failed, while no turn says more.
    #[test]
    fn a_thread_row_says_how_its_worktree_stands() {
        let row_for = |status, setup_failure| {
            let mut model = WorkspaceModel::fixture(0);
            let mut row = thread(1, None, "t");
            row.worktree = Some(Box::new(WireWorktree {
                branch: "b".into(),
                status,
                setup_failure,
                setup: None,
            }));
            model.show_snapshot(&[], &[row]);
            row_status(&model)
        };
        let ready = || WireWorktreeStatus::Ready { path: "p".into() };
        assert_eq!(row_for(ready(), None), None);
        assert_eq!(
            row_for(WireWorktreeStatus::Creating, None),
            Some(RowStatus {
                label: "Making worktree…".into(),
                tone: Tone::Accent,
            })
        );
        assert_eq!(
            row_for(
                WireWorktreeStatus::SettingUp {
                    path: "p".into(),
                    script: "s".into(),
                },
                None
            ),
            Some(RowStatus {
                label: "Setting up…".into(),
                tone: Tone::Accent,
            })
        );
        assert_eq!(
            row_for(
                ready(),
                Some(WireSetupFailure {
                    message: "m".into(),
                    output: String::new(),
                })
            ),
            Some(RowStatus {
                label: "Setup failed".into(),
                tone: Tone::Warning,
            })
        );
        assert_eq!(
            row_for(
                WireWorktreeStatus::Failed {
                    message: "m".into(),
                    path: None,
                },
                None
            ),
            Some(RowStatus {
                label: "Worktree failed".into(),
                tone: Tone::Error,
            })
        );
        // While its files are copied in, the row says so, as its step does.
        let copying = WireWorktree {
            branch: "b".into(),
            status: WireWorktreeStatus::Creating,
            setup_failure: None,
            setup: Some(WireWorktreeSetup {
                steps: vec![
                    WireSetupStep {
                        step: WireSetupStepKind::CreateWorktree,
                        state: WireSetupStepState::Done,
                        failure: None,
                    },
                    WireSetupStep {
                        step: WireSetupStepKind::CopyFiles,
                        state: WireSetupStepState::Running,
                        failure: None,
                    },
                ],
                script: None,
                can_retry: false,
                can_skip: false,
            }),
        };
        assert_eq!(
            RowStatus::of_worktree(&copying),
            Some(RowStatus {
                label: "Copying files…".into(),
                tone: Tone::Accent,
            })
        );
    }

    #[test]
    fn with_a_thread_selected_the_composer_sends_nothing() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(1));
        assert_eq!(model.submit_create_thread("x"), None);
        assert_eq!(model.notice(), None);
    }

    /// A selection whose thread or project the daemon no longer sends falls
    /// back to a draft in no project.
    #[test]
    fn a_selection_that_is_gone_falls_back_to_a_draft() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(4));
        model.connected(true);
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
        assert!(model.entries().is_empty());

        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::Project(ProjectId::new(1)));
        model.show_snapshot(&[], &[]);
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
    }

    #[test]
    fn adding_a_project_sends_its_folder_for_the_daemon_to_name() {
        let mut model = WorkspaceModel::fixture(0);
        let (_, command) = model.submit_create_project("C:\\work\\oneiric").unwrap();
        assert_eq!(
            command,
            WireCommand::CreateProject {
                root: "C:\\work\\oneiric".into(),
                name: None,
            }
        );
    }

    /// A refused project says why in the status line; it never touches the
    /// composer.
    #[test]
    fn a_rejected_project_is_shown_and_restores_nothing() {
        let mut model = WorkspaceModel::fixture(0);
        let (id, _) = model.submit_create_project("C:\\work").unwrap();
        let rejected = CommandOutcome::Rejected("C:\\work is already the project \"work\"".into());
        assert_eq!(model.command_outcome(id, rejected, ""), None);
        assert_eq!(
            model.status_label(),
            "0 threads · command rejected: C:\\work is already the project \"work\""
        );
    }

    #[test]
    fn a_snapshot_replaces_every_row() {
        let mut model = WorkspaceModel::fixture(3);
        model.show_snapshot(&[], &[thread(7, None, "only")]);
        assert_eq!(titles(&model), ["only"]);
    }

    #[test]
    fn a_reset_discards_all_rows() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.connected(false);
        assert_eq!(model.threads().len(), 4, "a resume keeps the rows");
        model.connected(true);
        assert!(model.threads().is_empty() && model.projects().is_empty());
        assert_eq!(model.status(), &ConnectionStatus::Connected);
    }

    #[test]
    fn status_label_tracks_connection_and_rejections() {
        let mut model = WorkspaceModel::fixture(2);
        assert_eq!(model.status_label(), "2 threads");
        let (id, _) = model.submit_create_thread(" ").unwrap();
        model.command_outcome(id, CommandOutcome::Rejected("empty title".into()), "");
        assert_eq!(
            model.status_label(),
            "2 threads · command rejected: empty title"
        );
        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        assert!(
            model
                .status_label()
                .starts_with("Disconnected: connection refused")
        );
    }

    /// A failed command was not committed: the title goes back, and the
    /// status line says it failed rather than that it was refused.
    #[test]
    fn a_failed_command_says_so_and_keeps_the_title() {
        let mut model = WorkspaceModel::fixture(0);
        let (id, _) = model.submit_create_thread("Fix login").unwrap();
        let restored = model.command_outcome(id, CommandOutcome::Failed("disk full".into()), "");
        assert_eq!(restored, Some(Restore::Composer("Fix login".into())));
        assert_eq!(
            model.status_label(),
            "0 threads · command failed: disk full"
        );
    }

    #[test]
    fn submitting_while_connected_yields_create_thread_without_judging_the_title() {
        let mut model = WorkspaceModel::fixture(0);
        // The daemon names a thread after its message, and refuses one with
        // neither; the UI sends what was typed.
        for (text, setup) in [
            ("Fix login", first_message("Fix login")),
            ("", WireThreadSetup::default()),
            ("   ", WireThreadSetup::default()),
        ] {
            let (_, command) = model.submit_create_thread(text).unwrap();
            assert_eq!(
                command,
                WireCommand::CreateThread {
                    setup,
                    issue: None,
                    model: None,
                    title: String::new(),
                    project_id: None,
                }
            );
        }
        // Nothing is shown optimistically: rows come only from the daemon.
        assert!(model.threads().is_empty());
    }

    #[test]
    fn submitting_while_disconnected_is_refused_and_shown() {
        let mut model = WorkspaceModel::default();
        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        assert_eq!(model.submit_create_thread("Fix login"), None);
        assert_eq!(model.submit_create_project("C:\\work"), None);
        assert_eq!(
            model.status_label(),
            "Disconnected: connection refused · command not sent: not connected to oneiricd"
        );
        // Still connecting counts as not connected.
        let mut model = WorkspaceModel::default();
        assert_eq!(model.submit_create_thread("Fix login"), None);
        assert!(
            model
                .status_label()
                .ends_with("command not sent: not connected to oneiricd")
        );
    }

    #[test]
    fn a_command_the_connection_could_not_send_is_shown_until_the_next_reply() {
        let mut model = WorkspaceModel::fixture(1);
        let (first, _) = model.submit_create_thread("a").unwrap();
        model.command_outcome(first, CommandOutcome::NotSent("connection lost".into()), "");
        assert_eq!(
            model.status_label(),
            "1 threads · command not sent: connection lost"
        );
        let (second, _) = model.submit_create_thread("b").unwrap();
        model.command_outcome(second, CommandOutcome::Accepted, "");
        assert_eq!(model.status_label(), "1 threads");
    }

    #[test]
    fn submissions_get_distinct_ids() {
        let mut model = WorkspaceModel::fixture(0);
        let (a, _) = model.submit_create_thread("a").unwrap();
        let (b, _) = model.submit_create_project("C:\\b").unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn the_title_comes_back_when_the_command_did_not_go_through() {
        for (outcome, label) in [
            (
                CommandOutcome::NotSent(NOT_CONNECTED.into()),
                "0 threads · command not sent: not connected to oneiricd",
            ),
            (
                CommandOutcome::Unknown("connection reset".into()),
                "0 threads · command may not have been sent: connection reset",
            ),
            (
                CommandOutcome::Rejected("title too long".into()),
                "0 threads · command rejected: title too long",
            ),
        ] {
            let mut model = WorkspaceModel::fixture(0);
            let (id, _) = model.submit_create_thread("Fix login").unwrap();
            // The view cleared the composer when it handed the command over.
            assert_eq!(
                model.command_outcome(id, outcome.clone(), ""),
                Some(Restore::Composer("Fix login".into())),
                "{outcome:?}"
            );
            assert_eq!(model.status_label(), label);
        }
    }

    #[test]
    fn an_accepted_title_does_not_come_back() {
        let mut model = WorkspaceModel::fixture(0);
        let (id, _) = model.submit_create_thread("Fix login").unwrap();
        assert_eq!(
            model.command_outcome(id, CommandOutcome::Accepted, ""),
            None
        );
        assert_eq!(model.status_label(), "0 threads");
    }

    #[test]
    fn text_typed_since_is_not_overwritten() {
        let mut model = WorkspaceModel::fixture(0);
        let (id, _) = model.submit_create_thread("abc").unwrap();
        let outcome = CommandOutcome::NotSent(NOT_CONNECTED.into());
        assert_eq!(model.command_outcome(id, outcome, "def"), None);
        // The notice still says what happened.
        assert!(
            model
                .status_label()
                .ends_with("command not sent: not connected to oneiricd")
        );
    }

    #[test]
    fn an_outcome_is_used_once() {
        let mut model = WorkspaceModel::fixture(0);
        let (id, _) = model.submit_create_thread("abc").unwrap();
        let outcome = CommandOutcome::Unknown("connection reset".into());
        assert!(model.command_outcome(id, outcome.clone(), "").is_some());
        assert_eq!(model.command_outcome(id, outcome, ""), None);
    }

    #[test]
    fn a_new_submission_clears_the_previous_notice() {
        let mut model = WorkspaceModel::fixture(1);
        let (id, _) = model.submit_create_thread(" ").unwrap();
        model.command_outcome(id, CommandOutcome::Rejected("empty title".into()), "");
        assert!(model.submit_create_thread("ok").is_some());
        assert_eq!(model.status_label(), "1 threads");
    }

    // Messages and thread status.

    /// Thread 1, in no project, with `status`, selected.
    fn selected_thread_with(status: WireThreadStatus) -> WorkspaceModel {
        let mut model = WorkspaceModel::fixture(0);
        model.show_snapshot(
            &[],
            &[WireThread {
                status,
                ..thread(1, None, "t")
            }],
        );
        model.select_thread(ThreadId::new(1));
        model
    }

    #[test]
    fn the_composer_of_a_selected_thread_sends_it_the_message_as_typed() {
        let mut model = selected_thread_with(WireThreadStatus::Idle);
        let (_, command) = model.submit_message(" fix it\n").unwrap();
        assert_eq!(
            command,
            WireCommand::SendMessage {
                attachments: Vec::new(),
                thread_id: ThreadId::new(1),
                text: " fix it\n".into(),
            }
        );
        // Whether it may be sent (empty, a turn running) is the daemon's
        // call; nothing changes until its row says so.
        assert!(model.submit_message("").is_some());
        assert_eq!(model.threads()[0].status, WireThreadStatus::Idle);
    }

    #[test]
    fn a_message_needs_a_selected_thread_and_a_connection() {
        let mut model = WorkspaceModel::fixture(0);
        model.start_draft(Group::NoProject);
        assert_eq!(model.submit_message("hi"), None);
        let mut model = selected_thread_with(WireThreadStatus::Idle);
        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        assert_eq!(model.submit_message("hi"), None);
        assert!(
            model
                .status_label()
                .ends_with("command not sent: not connected to oneiricd")
        );
    }

    #[test]
    fn a_message_that_did_not_go_through_comes_back_unless_something_was_typed() {
        let mut model = selected_thread_with(WireThreadStatus::Running);
        let (id, _) = model.submit_message("again").unwrap();
        let rejected = CommandOutcome::Rejected("thread-1 is still running a turn".into());
        assert_eq!(
            model.command_outcome(id, rejected.clone(), ""),
            Some(Restore::Message(ThreadId::new(1), "again".into()))
        );
        assert_eq!(
            model.status_label(),
            "1 threads · command rejected: thread-1 is still running a turn"
        );
        let (id, _) = model.submit_message("again").unwrap();
        assert_eq!(model.command_outcome(id, rejected, "typed since"), None);
        let (id, _) = model.submit_message("ok").unwrap();
        assert_eq!(
            model.command_outcome(id, CommandOutcome::Accepted, ""),
            None
        );
    }

    /// A thread that keeps a permission mode of its own shows it on its
    /// composer (board 35); one that follows the setting shows that.
    #[test]
    fn a_threads_own_mode_shows_on_its_composer() {
        let mut model = selected_thread_with(WireThreadStatus::Idle);
        assert_eq!(model.mode_choice().label, "Supervised");
        let mut settings = Settings::default();
        settings.providers.claude.permission_mode = ClaudePermissionMode::Plan;
        model.set_settings(&settings, &[]);
        assert_eq!(model.mode_choice().label, "Plan");
        let mut model = WorkspaceModel::fixture(0);
        model.show_snapshot(
            &[],
            &[WireThread {
                permission_mode: Some(WirePermissionMode::AcceptEdits),
                ..thread(1, None, "t")
            }],
        );
        model.select_thread(ThreadId::new(1));
        let choice = model.mode_choice();
        assert_eq!(choice.label, "Accept edits");
        assert_eq!(
            choice.tooltip,
            "This thread’s mode. File edits go ahead without asking; commands still ask."
        );
        model.upsert_thread(&WireThread {
            permission_mode: Some(WirePermissionMode::Default),
            ..thread(1, None, "t")
        });
        assert_eq!(model.mode_choice().label, "Supervised");
        // Its running Claude is told at once; the mode it has is not sent
        // again.
        assert_eq!(model.choose_mode(WirePermissionMode::Default), None);
        assert!(matches!(
            model.choose_mode(WirePermissionMode::Plan),
            Some((_, WireCommand::SetPermissionMode { mode, .. }))
                if mode == WirePermissionMode::Plan
        ));
    }

    /// What is chosen and attached in a draft goes with its first message,
    /// and comes back if the thread could not be made.
    #[test]
    fn a_draft_starts_its_thread_with_its_message_attachments_and_choices() {
        let mut model = WorkspaceModel::fixture(0);
        model.start_draft(Group::NoProject);
        let of = model.selection();
        let file = WireAttachment::File {
            path: "C:\\notes.txt".into(),
        };
        model.composer_mut().attach(of, file.clone());
        assert!(model.draft_ready(""), "an attachment is enough");
        assert_eq!(model.choose_mode(WirePermissionMode::Plan), None);
        assert_eq!(model.choose_effort(Some("high")), None);
        let (id, command) = model.submit_create_thread("read it").unwrap();
        let WireCommand::CreateThread { title, setup, .. } = command else {
            panic!("a thread in no project");
        };
        assert_eq!(title, "", "the daemon names it after the message");
        assert_eq!(
            setup,
            WireThreadSetup {
                message: Some(WireUserMessage {
                    text: "read it".into(),
                    attachments: vec![file],
                }),
                permission_mode: Some(WirePermissionMode::Plan),
                effort: Some("high".into()),
            }
        );
        assert!(!model.composer().has_attachments(of), "sent with it");
        let refused = CommandOutcome::Rejected("no".into());
        assert_eq!(
            model.command_outcome(id, refused, ""),
            Some(Restore::Composer("read it".into()))
        );
        assert!(model.composer().has_attachments(of), "back with the words");
    }

    /// A thread that could not be made gives its files back, though the
    /// user went on to another draft: they are with the words.
    #[test]
    fn a_failed_threads_files_come_back_with_its_words() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::NoProject);
        let of = model.selection();
        let file = WireAttachment::File {
            path: "C:\\notes.txt".into(),
        };
        model.composer_mut().attach(of, file);
        let (id, _) = model.submit_create_thread("read it").unwrap();
        model.start_draft(Group::Project(ProjectId::new(2)));
        let refused = CommandOutcome::Failed("disk full".into());
        assert!(model.command_outcome(id, refused, "").is_some());
        assert!(model.has_attachments());
        // Going back takes them along again.
        model.start_draft(Group::NoProject);
        assert!(model.has_attachments());
    }

    /// A message waits for a pasted image to be kept; one with only an
    /// attachment can be sent.
    #[test]
    fn a_message_waits_for_its_pasted_image() {
        let mut model = selected_thread_with(WireThreadStatus::Idle);
        let of = model.selection();
        let id = model.composer_mut().paste_image(of);
        assert!(!model.composer_can_send("look"));
        assert_eq!(model.submit_message("look"), None);
        model.image_saved(id, Ok("C:\\images\\a.png".into()));
        assert!(model.composer_can_send(""));
        let (_, command) = model.submit_message("").unwrap();
        assert!(matches!(
            command,
            WireCommand::SendMessage { attachments, .. } if attachments.len() == 1
        ));
        let lost = model.composer_mut().paste_image(of);
        model.image_saved(lost, Err("the disk is full".into()));
        assert!(
            model
                .status_label()
                .ends_with("the image was not attached: the disk is full")
        );
    }

    #[test]
    fn a_running_thread_can_be_stopped_and_an_idle_one_cannot() {
        let mut model = selected_thread_with(WireThreadStatus::Idle);
        assert!(!model.selected_running());
        assert_eq!(model.submit_stop(), None);
        for status in [
            WireThreadStatus::Running,
            WireThreadStatus::WaitingForUsageLimit { resets_at_ms: None },
        ] {
            let mut model = selected_thread_with(status);
            assert!(model.selected_running());
            let (id, command) = model.submit_stop().unwrap();
            assert_eq!(
                command,
                WireCommand::StopTurn {
                    thread_id: ThreadId::new(1)
                }
            );
            // A stop that fails has nothing to put back.
            let failed = CommandOutcome::Failed("x".into());
            assert_eq!(model.command_outcome(id, failed, ""), None);
        }
        model.start_draft(Group::NoProject);
        assert!(!model.selected_running());
    }

    /// Retry on a failed turn the row lists sends `retry_turn` for the
    /// selected thread; the button waits while it is on its way, and a
    /// refusal shows in the notice with nothing to put back.
    #[test]
    fn a_turn_the_row_offers_is_retried_once_at_a_time() {
        use super::super::transcript::{RetryButton, Row as TranscriptRow};
        use oneiric_protocol::transcript::{
            WireTurn, WireTurnEnding, WireTurnHeader, WireTurnOutcome,
        };
        let mut model = WorkspaceModel::fixture(0);
        model.show_snapshot(
            &[],
            &[WireThread {
                status: WireThreadStatus::Failed,
                retry_turns: vec![1],
                ..thread(1, None, "t")
            }],
        );
        model.select_thread(ThreadId::new(1));
        let failed = WireTurn {
            header: WireTurnHeader {
                attachments: Vec::new(),
                turn: 1,
                prompt: Some("fix it".into()),
                started_at_ms: 0,
                ending: Some(WireTurnEnding {
                    model: None,
                    outcome: WireTurnOutcome::Failed {
                        message: "boom".into(),
                        details: vec![],
                    },
                    ended_at_ms: 1,
                    usage: None,
                }),
            },
            entries: vec![],
        };
        model.transcript_mut().show(Some(ThreadId::new(1)));
        model
            .transcript_mut()
            .page(ThreadId::new(1), None, 5, vec![failed], None);
        let retry = |model: &WorkspaceModel| {
            model
                .transcript_rows()
                .into_iter()
                .find_map(|row| match row {
                    TranscriptRow::Notice { retry, .. } => retry,
                    _ => None,
                })
        };
        assert_eq!(
            retry(&model),
            Some(RetryButton {
                turn: 1,
                waiting: false
            })
        );
        let (id, command) = model.submit_retry(1).unwrap();
        assert_eq!(
            command,
            WireCommand::RetryTurn {
                thread_id: ThreadId::new(1),
                turn: 1
            }
        );
        assert_eq!(model.submit_retry(1), None);
        assert_eq!(
            retry(&model),
            Some(RetryButton {
                turn: 1,
                waiting: true
            })
        );
        let rejected = CommandOutcome::Rejected("turn 1 of thread-1 cannot be retried".into());
        assert_eq!(model.command_outcome(id, rejected, ""), None);
        assert!(model.submit_retry(1).is_some());
    }

    /// While Claude asks questions, the composer answers them: numbers
    /// choose, Continue goes on with what is typed, and the last sends
    /// every answer; the card stands for its tool call, and no card over
    /// the composer asks it again.
    #[test]
    fn claudes_questions_are_answered_in_the_conversation() {
        use super::super::cards::{ASK_PLACEHOLDER, PendingAsk};
        use oneiric_protocol::WireAnswer;
        let mut model = WorkspaceModel::fixture_conversation("conversation-ask-single").unwrap();
        assert_eq!(model.pending_ask(), Some(PendingAsk::Question("q1".into())));
        assert_eq!(model.message_placeholder(), ASK_PLACEHOLDER);
        assert_eq!(model.approvals(), []);
        let asking = |model: &WorkspaceModel| {
            model
                .transcript_rows()
                .into_iter()
                .find_map(|row| match row {
                    TranscriptRow::Ask(card) => Some(card),
                    _ => None,
                })
        };
        let rows = model.transcript_rows();
        assert!(
            !rows
                .iter()
                .any(|row| matches!(row, TranscriptRow::Tool(tool) if tool.target.is_empty()))
        );
        assert!(rows.iter().any(
            |row| matches!(row, TranscriptRow::AgentHeader { meta, .. } if meta.starts_with("Needs answer · "))
        ));
        model.choose("q1", 2);
        assert!(asking(&model).unwrap().options[1].chosen);
        assert_eq!(model.submit_ask_next("q1", ""), None);
        assert_eq!(asking(&model).unwrap().header, "Routes");
        model.choose("q1", 1);
        let (id, command) = model.submit_ask_next("q1", "and /api/files").unwrap();
        assert_eq!(
            command,
            WireCommand::ResolveApproval {
                thread_id: ThreadId::new(4),
                request_id: "q1".into(),
                decision: WireApprovalDecision::Answer {
                    answers: vec![
                        WireAnswer {
                            chosen: vec!["In memory".into()],
                            other: None,
                        },
                        WireAnswer {
                            chosen: vec!["/api/export".into()],
                            other: Some("and /api/files".into()),
                        },
                    ],
                },
            }
        );
        // The buttons wait while the answers are on their way.
        assert!(asking(&model).unwrap().waiting);
        assert_eq!(model.submit_ask_next("q1", ""), None);
        assert_eq!(
            model.command_outcome(id, CommandOutcome::Accepted, ""),
            None
        );
    }

    /// A plan's card waits for approval; Enter in the composer approves it
    /// with edits accepted, or, with words typed, sends it back with them.
    #[test]
    fn a_plan_is_answered_from_its_card_or_the_composer() {
        use super::super::cards::{PLAN_PLACEHOLDER, PendingAsk, PlanState, plan_answer};
        use oneiric_protocol::WirePermissionMode;
        let model = WorkspaceModel::fixture_conversation("conversation-plan").unwrap();
        assert_eq!(model.pending_ask(), Some(PendingAsk::Plan("p1".into())));
        assert_eq!(model.message_placeholder(), PLAN_PLACEHOLDER);
        let plans = |model: &WorkspaceModel| -> Vec<(PlanState, bool)> {
            model
                .transcript_rows()
                .into_iter()
                .filter_map(|row| match row {
                    TranscriptRow::Plan { card, .. } => Some((card.state, card.open)),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(plans(&model), [(PlanState::Pending, true)]);
        assert_eq!(
            plan_answer("  "),
            WireApprovalDecision::ApprovePlan {
                mode: WirePermissionMode::AcceptEdits
            }
        );
        assert_eq!(
            plan_answer(" No Redis. "),
            WireApprovalDecision::KeepPlanning {
                feedback: Some("No Redis.".into())
            }
        );
        let mut back = WorkspaceModel::fixture_conversation("conversation-plan-feedback").unwrap();
        assert_eq!(
            plans(&back),
            [
                (
                    PlanState::SentBack {
                        feedback: Some(
                            "No Redis for now. Keep it in memory, we run one instance.".into()
                        )
                    },
                    false
                ),
                (PlanState::Pending, true),
            ]
        );
        // Show plan opens the answered one.
        let key = back
            .transcript_rows()
            .into_iter()
            .find_map(|row| match row {
                TranscriptRow::Plan { key, .. } => Some(key),
                _ => None,
            })
            .unwrap();
        back.transcript_mut().toggle(key);
        assert!(plans(&back)[0].1);
    }

    /// Thread 1, running a turn with "a" and "b" queued (`a` on its way if
    /// `sending`), selected.
    fn with_queue(sending: bool) -> WorkspaceModel {
        let mut model = WorkspaceModel::fixture(0);
        let queued = |id: u64, text: &str, sending| WireQueuedMessage {
            attachments: Vec::new(),
            message_id: id,
            text: text.into(),
            sending,
        };
        model.show_snapshot(
            &[],
            &[WireThread {
                status: WireThreadStatus::Running,
                queue: vec![queued(1, "a", sending), queued(2, "b", false)],
                ..thread(1, None, "t")
            }],
        );
        model.select_thread(ThreadId::new(1));
        model
    }

    #[test]
    fn a_running_threads_composer_says_messages_are_queued() {
        let model = selected_thread_with(WireThreadStatus::Idle);
        assert_eq!(model.message_placeholder(), MESSAGE_PLACEHOLDER);
        assert_eq!(model.selected_queue(), None);
        let model = with_queue(false);
        assert_eq!(model.message_placeholder(), QUEUE_PLACEHOLDER);
        let queue = model.selected_queue().unwrap();
        assert_eq!(queue.title, "2 Queued Messages");
        assert_eq!(queue.entries.len(), 2);
    }

    #[test]
    fn each_queued_message_can_be_sent_now_removed_or_cleared() {
        let thread_id = ThreadId::new(1);
        let mut model = with_queue(false);
        assert_eq!(
            model.submit_send_queued_now(2).unwrap().1,
            WireCommand::SendQueuedMessageNow {
                thread_id,
                message_id: 2
            }
        );
        assert_eq!(
            model.submit_remove_queued(1).unwrap().1,
            WireCommand::RemoveQueuedMessage {
                thread_id,
                message_id: 1
            }
        );
        assert_eq!(
            model.submit_clear_queue().unwrap().1,
            WireCommand::ClearQueue { thread_id }
        );
    }

    /// Edit, as Zed's: the message leaves the queue and its text goes
    /// into the composer, after what is typed there.
    #[test]
    fn editing_a_queued_message_moves_it_into_the_composer() {
        let mut model = with_queue(false);
        let (_, command, text) = model.submit_edit_queued(2, "").unwrap();
        assert_eq!(
            command,
            WireCommand::RemoveQueuedMessage {
                thread_id: ThreadId::new(1),
                message_id: 2
            }
        );
        assert_eq!(text, "b");
        assert_eq!(model.submit_edit_queued(2, "typed").unwrap().2, "typed\nb");
        // One on its way, or not queued, cannot be.
        let mut model = with_queue(true);
        assert_eq!(model.submit_edit_queued(1, ""), None);
        assert_eq!(model.submit_edit_queued(9, ""), None);
    }

    /// Enter with nothing typed sends the queue's first now (Zed's fast
    /// track); with text, the text, which the daemon queues.
    #[test]
    fn enter_in_an_empty_composer_sends_the_first_queued_message_now() {
        let mut model = with_queue(false);
        assert_eq!(
            model.submit_message(" ").unwrap().1,
            WireCommand::SendQueuedMessageNow {
                thread_id: ThreadId::new(1),
                message_id: 1
            }
        );
        assert!(matches!(
            model.submit_message("c").unwrap().1,
            WireCommand::SendMessage { .. }
        ));
        // Not while the first is on its way already.
        let mut model = with_queue(true);
        assert!(matches!(
            model.submit_message("").unwrap().1,
            WireCommand::SendMessage { .. }
        ));
    }

    /// The thread's row's second line: its age, then what it is doing.
    fn row_status(model: &WorkspaceModel) -> Option<RowStatus> {
        model.entries().iter().find_map(|entry| match entry {
            SidebarEntry::Thread { status, .. } => status.clone(),
            _ => None,
        })
    }

    #[test]
    fn a_thread_row_says_what_the_thread_is_doing() {
        let model = selected_thread_with(WireThreadStatus::Idle);
        assert_eq!(row_status(&model), None);
        let model = selected_thread_with(WireThreadStatus::Running);
        assert_eq!(
            row_status(&model),
            Some(RowStatus {
                label: "Running".into(),
                tone: Tone::Accent,
            })
        );
    }

    fn github_with(pull: oneiric_protocol::github::WirePullRequest) -> WireGithub {
        WireGithub {
            checking: false,
            checked_at_ms: Some(0),
            cli: oneiric_protocol::github::WireGhCli::Unchecked,
            git: Default::default(),
            pull_requests: vec![oneiric_protocol::github::WireThreadPullRequest {
                thread_id: ThreadId::new(1),
                pull_request: pull,
            }],
            read_at_ms: Some(0),
            stale: false,
            problem: None,
        }
    }

    /// The canvas's sidebar: an idle thread's meta is its pull request.
    #[test]
    fn an_idle_threads_row_shows_its_pull_request() {
        use oneiric_protocol::github::{WireChecks, WirePullRequestState};
        let pull = crate::view_model::pull_request::fixture(
            131,
            WirePullRequestState::Open,
            Some(WireChecks::Failing),
            None,
        );
        let mut model = selected_thread_with(WireThreadStatus::Idle);
        model.set_github(&github_with(pull.clone()));
        assert_eq!(
            row_status(&model),
            Some(RowStatus {
                label: "CI failing".into(),
                tone: Tone::Error,
            })
        );
        // What the thread is doing comes first.
        let mut running = selected_thread_with(WireThreadStatus::Running);
        running.set_github(&github_with(pull));
        assert_eq!(row_status(&running).unwrap().label, "Running");
        // Losing the daemon loses what it read.
        model.set_status(ConnectionStatus::Disconnected("lost".into()));
        assert_eq!(row_status(&model), None);
    }

    #[test]
    fn a_thread_waiting_for_a_usage_limit_says_how_long_until_it_resets() {
        let mut model = selected_thread_with(WireThreadStatus::WaitingForUsageLimit {
            resets_at_ms: Some(10 * 60 * 60_000),
        });
        model.set_now(10 * 60 * 60_000 - (2 * 60 + 14) * 60_000);
        assert_eq!(
            row_status(&model),
            Some(RowStatus {
                label: "Waiting for limit · 2h 14m".into(),
                tone: Tone::Warning,
            })
        );
        // Past the reset (claude retries by itself), or with no reset known.
        model.set_now(10 * 60 * 60_000 + 1);
        assert_eq!(row_status(&model).unwrap().label, "Waiting for limit");
        let model =
            selected_thread_with(WireThreadStatus::WaitingForUsageLimit { resets_at_ms: None });
        assert_eq!(row_status(&model).unwrap().label, "Waiting for limit");
    }

    // Auto-resume.

    fn checked_choice(model: &WorkspaceModel) -> Option<AutoResumeChoice> {
        model
            .auto_resume_options(ThreadId::new(1))
            .into_iter()
            .find(|option| option.checked)
            .map(|option| option.choice)
    }

    #[test]
    fn a_threads_auto_resume_menu_says_its_choice_and_the_setting() {
        let mut model = selected_thread_with(WireThreadStatus::Idle);
        assert_eq!(
            checked_choice(&model),
            Some(AutoResumeChoice::FollowSetting)
        );
        let follow = |model: &WorkspaceModel| {
            model.auto_resume_options(ThreadId::new(1))[0]
                .description
                .clone()
        };
        assert_eq!(follow(&model), "As Settings → Providers → Claude says.");
        let mut settings = Settings::default();
        settings.providers.claude.auto_resume = false;
        model.set_settings(&settings, &[]);
        assert_eq!(
            follow(&model),
            "Off in Settings, so the turn stops at the limit."
        );
        model.upsert_thread(&WireThread {
            auto_resume: Some(true),
            ..thread(1, None, "t")
        });
        assert_eq!(checked_choice(&model), Some(AutoResumeChoice::Resume));
        // A thread the daemon has not sent has no menu.
        assert_eq!(model.auto_resume_options(ThreadId::new(9)), []);
    }

    #[test]
    fn choosing_auto_resume_sends_it_for_the_thread_unless_it_has_it() {
        let mut model = selected_thread_with(WireThreadStatus::Idle);
        let id = ThreadId::new(1);
        assert_eq!(
            model.submit_auto_resume(id, AutoResumeChoice::FollowSetting),
            None
        );
        let (_, command) = model
            .submit_auto_resume(id, AutoResumeChoice::DontResume)
            .unwrap();
        assert_eq!(
            command,
            WireCommand::SetAutoResume {
                thread_id: id,
                auto_resume: Some(false),
            }
        );
        // Nothing changes until the daemon's row says so.
        assert_eq!(
            checked_choice(&model),
            Some(AutoResumeChoice::FollowSetting)
        );
    }

    #[test]
    fn the_usage_meter_says_how_many_threads_wait_for_the_limit() {
        use oneiric_protocol::usage::WireUsageStatus;

        let waiting = WireThreadStatus::WaitingForUsageLimit { resets_at_ms: None };
        let mut model = WorkspaceModel::fixture(0);
        model.set_usage(Some(crate::view_model::usage::fixture(
            100.,
            WireUsageStatus::Limited,
            0,
        )));
        let lines = |model: &WorkspaceModel| model.usage_meter().unwrap().tooltip_lines;
        assert!(!lines(&model).iter().any(|line| line.contains("waiting")));
        model.show_snapshot(
            &[],
            &[
                WireThread {
                    status: waiting,
                    ..thread(1, None, "a")
                },
                thread(2, None, "b"),
            ],
        );
        assert!(lines(&model).contains(&"1 thread waiting for the limit".to_owned()));
        model.upsert_thread(&WireThread {
            status: waiting,
            ..thread(2, None, "b")
        });
        let meter = model.usage_meter().unwrap();
        assert!(
            meter
                .tooltip_lines
                .contains(&"2 threads waiting for the limit".to_owned())
        );
        assert!(
            meter
                .accessibility_label
                .contains("2 threads waiting for the limit")
        );
    }

    // Approvals.

    fn bash(id: &str, command: &str) -> WireApproval {
        WireApproval {
            asked_by: None,
            request_id: id.into(),
            tool: "Bash".into(),
            subject: command.into(),
            description: Some("Run the tests".into()),
            tool_call: None,
            kind: Default::default(),
            requested_at_ms: 0,
            always: None,
        }
    }

    /// Thread 1 selected, its agent asking `approvals`; thread 2 asking too.
    fn asking(approvals: Vec<WireApproval>) -> WorkspaceModel {
        let mut model = WorkspaceModel::fixture(0);
        model.show_snapshot(
            &[],
            &[
                WireThread {
                    status: WireThreadStatus::NeedsApproval,
                    approvals,
                    ..thread(1, None, "t")
                },
                WireThread {
                    status: WireThreadStatus::NeedsApproval,
                    approvals: vec![bash("other", "rm -rf build")],
                    ..thread(2, None, "u")
                },
            ],
        );
        model.select_thread(ThreadId::new(1));
        model
    }

    #[test]
    fn a_thread_that_needs_approval_says_so_in_the_warning_tone() {
        let model = selected_thread_with(WireThreadStatus::NeedsApproval);
        assert_eq!(
            row_status(&model),
            Some(RowStatus {
                label: "Needs approval".into(),
                tone: Tone::Warning,
            })
        );
    }

    #[test]
    fn the_selected_thread_shows_a_card_for_each_approval_it_waits_for() {
        let mut model = asking(vec![bash("r1", "cargo test"), bash("r2", "cargo fmt")]);
        let cards = model.approvals();
        assert_eq!(
            cards
                .iter()
                .map(|c| c.request_id.as_str())
                .collect::<Vec<_>>(),
            ["r1", "r2"]
        );
        assert_eq!(cards[0].tool, "Bash");
        assert_eq!(cards[0].subject, "cargo test");
        assert_eq!(cards[0].detail.as_deref(), Some("Run the tests"));
        // Another thread's are its own; a draft has none.
        model.select_thread(ThreadId::new(2));
        assert_eq!(model.approvals()[0].request_id, "other");
        model.start_draft(Group::NoProject);
        assert_eq!(model.approvals(), []);
    }

    #[test]
    fn an_answer_goes_to_the_selected_thread_once_and_its_card_waits_for_it() {
        let mut model = asking(vec![bash("r1", "cargo test")]);
        let (id, command) = model
            .submit_approval("r1", WireApprovalDecision::Allow)
            .unwrap();
        assert_eq!(
            command,
            WireCommand::ResolveApproval {
                thread_id: ThreadId::new(1),
                request_id: "r1".into(),
                decision: WireApprovalDecision::Allow,
            }
        );
        assert!(model.approvals()[0].answering);
        // A second click while the first is on its way sends nothing.
        assert_eq!(
            model.submit_approval("r1", WireApprovalDecision::Deny),
            None
        );
        // Refused (answered elsewhere first): the notice says so, nothing
        // to put back, and the card can be answered again until its row
        // says it is gone.
        let rejected = CommandOutcome::Rejected("thread-1 has no approval r1 waiting".into());
        assert_eq!(model.command_outcome(id, rejected, ""), None);
        assert_eq!(
            model.status_label(),
            "2 threads · command rejected: thread-1 has no approval r1 waiting"
        );
        assert!(!model.approvals()[0].answering);
        model.upsert_thread(&WireThread {
            status: WireThreadStatus::Running,
            ..thread(1, None, "t")
        });
        assert_eq!(model.approvals(), []);
    }

    #[test]
    fn an_answer_needs_a_connection() {
        let mut model = asking(vec![bash("r1", "cargo test")]);
        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        assert_eq!(
            model.submit_approval("r1", WireApprovalDecision::Deny),
            None
        );
        assert!(!model.approvals()[0].answering);
        assert!(
            model
                .status_label()
                .ends_with("command not sent: not connected to oneiricd")
        );
    }

    /// A turn waiting for an approval is still running: Stop stays, and
    /// its row says it needs approval (the daemon ranks it over a usage
    /// limit wait).
    #[test]
    fn a_thread_needing_approval_can_be_stopped() {
        let mut model = selected_thread_with(WireThreadStatus::NeedsApproval);
        assert_eq!(
            row_status(&model),
            Some(RowStatus {
                label: "Needs approval".into(),
                tone: Tone::Warning,
            })
        );
        assert!(model.selected_running());
        assert!(model.submit_stop().is_some());
    }

    #[test]
    fn a_thread_whose_last_turn_failed_or_hit_a_limit_says_so() {
        let model = selected_thread_with(WireThreadStatus::Failed);
        assert_eq!(
            row_status(&model),
            Some(RowStatus {
                label: "Failed".into(),
                tone: Tone::Error,
            })
        );
        assert!(!model.selected_running());
        let mut model = selected_thread_with(WireThreadStatus::UsageLimited {
            resets_at_ms: Some(10 * 60 * 60_000),
        });
        model.set_now(10 * 60 * 60_000 - (2 * 60 + 14) * 60_000);
        assert_eq!(
            row_status(&model),
            Some(RowStatus {
                label: "Limited · 2h 14m".into(),
                tone: Tone::Warning,
            })
        );
        assert!(!model.selected_running());
        // Past the reset, or with none known.
        model.set_now(10 * 60 * 60_000);
        assert_eq!(row_status(&model).unwrap().label, "Limited");
        let model = selected_thread_with(WireThreadStatus::UsageLimited { resets_at_ms: None });
        assert_eq!(row_status(&model).unwrap().label, "Limited");
    }

    /// A thread archived while its turn runs is in the archive at once,
    /// saying "Finishing…" there until the turn ends; it takes no
    /// messages, but can still be stopped.
    #[test]
    fn an_archived_thread_whose_turn_still_runs_says_it_is_finishing() {
        for status in [
            WireThreadStatus::Running,
            WireThreadStatus::NeedsApproval,
            WireThreadStatus::WaitingForUsageLimit { resets_at_ms: None },
        ] {
            let mut model = WorkspaceModel::fixture_with_archived();
            model.upsert_thread(&WireThread {
                archived_at_ms: Some(1),
                status,
                ..thread(3, None, "Draft release notes")
            });
            let finishing = model.entries().iter().find_map(|entry| match entry {
                SidebarEntry::Thread { id, status, .. } if *id == ThreadId::new(3) => {
                    status.clone()
                }
                _ => None,
            });
            assert_eq!(
                finishing,
                Some(RowStatus {
                    label: "Finishing…".into(),
                    tone: Tone::Accent,
                })
            );
            model.select_thread(ThreadId::new(3));
            assert_eq!(model.message_placeholder(), MESSAGE_PLACEHOLDER);
            assert!(model.submit_stop().is_some());
        }
        // Fully archived: nothing.
        let model = WorkspaceModel::fixture_with_archived();
        let idle = model.entries().iter().any(|entry| {
            matches!(entry, SidebarEntry::Thread { id, status: Some(_), .. } if *id == ThreadId::new(3))
        });
        assert!(!idle);
    }

    #[test]
    fn a_threads_status_follows_its_row() {
        let mut model = selected_thread_with(WireThreadStatus::Idle);
        model.upsert_thread(&WireThread {
            status: WireThreadStatus::Running,
            ..thread(1, None, "t")
        });
        assert_eq!(row_status(&model).unwrap().label, "Running");
        model.upsert_thread(&thread(1, None, "t"));
        assert_eq!(row_status(&model), None);
    }

    /// A thread's row says how long ago it was created, as of the time the
    /// view last gave; only threads are two lines.
    #[test]
    fn a_thread_row_says_its_age_as_of_now() {
        let mut model = WorkspaceModel::default();
        let mut created = thread(1, None, "t");
        created.created_at_ms = 1_000;
        model.show_snapshot(&[], &[created]);
        let age = |model: &WorkspaceModel| {
            model.entries().iter().find_map(|entry| match entry {
                SidebarEntry::Thread { age, .. } => Some(age.clone()),
                _ => None,
            })
        };
        model.set_now(1_000 + 30_000);
        assert_eq!(age(&model).as_deref(), Some("now"));
        model.set_now(1_000 + 3 * 60 * 60_000);
        assert_eq!(age(&model).as_deref(), Some("3h"));
        let two_line: Vec<bool> = model
            .entries()
            .iter()
            .map(SidebarEntry::is_two_line)
            .collect();
        assert_eq!(two_line, [false, true]);
    }

    /// The meter shows the usage last set, counting down to its reset as
    /// of the time the view last gave.
    #[test]
    fn the_usage_meter_counts_down_as_of_now() {
        use oneiric_protocol::usage::WireUsageStatus;

        let mut model = WorkspaceModel::default();
        assert_eq!(model.usage_meter(), None);
        let usage = crate::view_model::usage::fixture(100., WireUsageStatus::Limited, 0);
        model.set_usage(Some(usage));
        let label = |model: &WorkspaceModel| model.usage_meter().map(|meter| meter.label);
        assert_eq!(label(&model).as_deref(), Some("Limited · 2h 14m"));
        model.set_now(60 * 60_000);
        assert_eq!(label(&model).as_deref(), Some("Limited · 1h 14m"));
        model.set_usage(None);
        assert_eq!(model.usage_meter(), None);
    }

    /// Losing the daemon hides the meter: its usage may be out of date,
    /// and the next daemon sends its own.
    #[test]
    fn the_usage_is_dropped_when_the_connection_is_lost() {
        use oneiric_protocol::usage::WireUsageStatus;

        let usage = crate::view_model::usage::fixture(38., WireUsageStatus::Allowed, 0);
        for lost in [
            ConnectionStatus::Disconnected("gone".into()),
            ConnectionStatus::Connecting,
        ] {
            let mut model = WorkspaceModel::default();
            model.connected(false);
            model.set_usage(Some(usage.clone()));
            model.set_status(ConnectionStatus::Connected);
            assert!(model.usage_meter().is_some());
            model.set_status(lost);
            assert_eq!(model.usage(), None);
        }
    }

    #[test]
    fn the_account_names_who_and_where() {
        let mut model = WorkspaceModel::default();
        assert_eq!(model.account().label(), "Connecting…");
        model.set_machine(WireMachine {
            user: "Ada".into(),
            host: "DESK".into(),
        });
        assert_eq!(model.account().label(), "Ada | DESK");
        assert_eq!(model.account().heading(), "Ada · DESK");
    }

    /// A new thread goes where the selection is, never into an archived
    /// project.
    #[test]
    fn a_new_thread_goes_where_the_selection_is() {
        let mut model = WorkspaceModel::default();
        model.show_snapshot(
            &[project(1, "oneiric"), archived_project(2, "old")],
            &[thread(5, Some(1), "active"), thread(3, Some(2), "in old")],
        );
        assert_eq!(model.current_group(), Group::NoProject);
        model.select_thread(ThreadId::new(5));
        assert_eq!(model.current_group(), Group::Project(ProjectId::new(1)));
        model.select_thread(ThreadId::new(3));
        assert_eq!(model.current_group(), Group::NoProject);
        model.start_draft(Group::Project(ProjectId::new(1)));
        assert_eq!(model.current_group(), Group::Project(ProjectId::new(1)));
    }

    /// The palette lists the threads not in the archive (archived, or in
    /// an archived project), with their project: opening one never
    /// unarchives anything.
    #[test]
    fn the_palette_lists_threads_not_archived() {
        let mut model = WorkspaceModel::default();
        model.show_snapshot(
            &[project(1, "oneiric"), archived_project(3, "old")],
            &[
                thread(5, Some(1), "active"),
                archived_thread(4, Some(1), "done"),
                thread(3, Some(3), "in an archived project"),
                thread(2, None, "loose"),
            ],
        );
        let thread = |id, title: &str, project: &str| PaletteThread {
            id: ThreadId::new(id),
            title: title.into(),
            project: project.into(),
        };
        assert_eq!(
            model.palette_threads(),
            [
                thread(5, "active", "oneiric"),
                thread(2, "loose", NO_PROJECT)
            ]
        );
    }

    /// The right pane goes full screen and back; hiding it ends full
    /// screen, so it comes back in its place.
    #[test]
    fn the_right_pane_goes_full_screen_and_back() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert!(!model.right_panel_full_screen());
        model.toggle_right_panel_full_screen();
        assert!(model.right_panel_full_screen());
        model.toggle_right_panel_full_screen();
        assert!(!model.right_panel_full_screen());

        model.toggle_right_panel_full_screen();
        model.toggle_right_panel();
        assert!(!model.right_panel_open());
        assert!(!model.right_panel_full_screen());
        model.toggle_right_panel();
        assert!(model.right_panel_open());
        assert!(!model.right_panel_full_screen());
    }

    /// Each panel's button shows its panel, or hides the pane while its
    /// panel is shown; the other's opens in the pane's place.
    #[test]
    fn each_panels_button_shows_it_or_hides_the_pane() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert!(model.shows_panel(RightPanel::Review));
        model.toggle_right_panel_full_screen();
        model.toggle_panel(RightPanel::Subagents);
        assert!(model.shows_panel(RightPanel::Subagents));
        assert!(!model.right_panel_full_screen());
        model.toggle_panel(RightPanel::Subagents);
        assert!(!model.right_panel_open());
        // The pane's own toggle brings back the panel it showed.
        model.toggle_right_panel();
        assert!(model.shows_panel(RightPanel::Subagents));
        model.toggle_panel(RightPanel::Review);
        assert!(model.shows_panel(RightPanel::Review));
    }

    /// The subagent open is followed once, and no longer once another
    /// thread is selected.
    #[test]
    fn the_open_subagent_is_followed_until_another_thread_is_shown() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let id = model.threads()[0].id;
        model.select_thread(id);
        model.follow_selected();
        model.subagents_mut().tasks(
            id,
            1,
            crate::view_model::subagents::fixture_tasks(10_000_000),
        );
        model.subagents_mut().open("export");
        assert_eq!(model.follow_subagent(), Some(Some((id, "export".into()))));
        assert_eq!(model.follow_subagent(), None);
        let other = model.threads()[1].id;
        model.select_thread(other);
        model.follow_selected();
        assert_eq!(model.follow_subagent(), Some(None));
    }

    /// The full-screen button says what it will do next.
    #[test]
    fn the_full_screen_button_names_what_it_does_next() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert_eq!(model.full_screen_toggle(), FullScreenToggle::Enter);
        assert_eq!(FullScreenToggle::Enter.label(), "Full screen");
        model.toggle_right_panel_full_screen();
        assert_eq!(model.full_screen_toggle(), FullScreenToggle::Exit);
        assert_eq!(FullScreenToggle::Exit.label(), "Exit full screen");
    }

    /// The sidebar lists what there is. With nothing to list it shows the
    /// placeholder that adds a project once the daemon has said so, on the
    /// first run or with everything archived (only the archive lists that);
    /// before that, while connecting or out of reach, a line says there is
    /// nothing.
    #[test]
    fn the_sidebar_body_follows_what_there_is() {
        let mut model = WorkspaceModel::default();
        assert_eq!(model.sidebar_body(), SidebarBody::Empty);
        model.connected(false);
        assert_eq!(model.sidebar_body(), SidebarBody::Placeholder);
        model.show_snapshot(&[], &[archived_thread(1, None, "old")]);
        assert_eq!(model.sidebar_body(), SidebarBody::Placeholder);
        model.toggle_archived();
        assert_eq!(model.sidebar_body(), SidebarBody::List);
        assert_eq!(
            WorkspaceModel::fixture_with_projects().sidebar_body(),
            SidebarBody::List
        );
        let mut disconnected = WorkspaceModel::default();
        disconnected.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert_eq!(disconnected.sidebar_body(), SidebarBody::Empty);
    }

    /// Only a thread is the selected thread: a new thread being written,
    /// even in a project, is not.
    #[test]
    fn only_a_thread_is_the_selected_thread() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(4));
        assert_eq!(model.selected_thread(), Some(ThreadId::new(4)));
        model.start_draft(Group::Project(ProjectId::new(1)));
        assert_eq!(model.selected_thread(), None);
    }

    /// A row's menu archives or unarchives it, names what Delete… deletes,
    /// and shows F2 and Del only where they act.
    #[test]
    fn a_row_menu_fits_its_row() {
        let thread = RowMenu {
            target: Target::Thread(ThreadId::new(4)),
            selected: true,
            archived: false,
        };
        assert_eq!(thread.archive_label(), "Archive");
        assert_eq!(thread.delete_label(), "Delete thread…");
        assert!(thread.shows_rename_key() && thread.shows_delete_key());

        let project = RowMenu {
            target: Target::Project(ProjectId::new(1)),
            selected: true,
            archived: true,
        };
        assert_eq!(project.archive_label(), "Unarchive");
        assert_eq!(project.delete_label(), "Delete project…");
        // Del deletes only threads.
        assert!(project.shows_rename_key() && !project.shows_delete_key());

        let other = RowMenu {
            selected: false,
            ..thread
        };
        assert!(!other.shows_rename_key() && !other.shows_delete_key());
    }

    /// The History tab lists the shown thread's commits, local ones
    /// first.
    #[test]
    fn the_history_tab_lists_the_threads_commits_local_first() {
        use crate::view_model::commits::{CommitRow, CommitsBody, LOCAL_TITLE};
        let model = WorkspaceModel::fixture_history("history-commits").unwrap();
        assert_eq!(model.right_tab(), RightTab::History);
        assert_eq!(model.commits_body(), CommitsBody::Commits);
        let who: Vec<String> = model
            .commit_rows(DateFormat::Relative)
            .into_iter()
            .filter_map(|row| match row {
                CommitRow::Commit(line) => Some(line.who),
                _ => None,
            })
            .collect();
        assert_eq!(who, ["Claude", "You", "You", "ada lovelace"]);
        assert_eq!(
            model.commit_rows(DateFormat::Relative)[0],
            CommitRow::Group(LOCAL_TITLE)
        );
    }

    /// A History commit opens its changes in the Changes tab, as Zed's
    /// row opens the commit's diff; again, it only shows them.
    #[test]
    fn a_history_commit_opens_its_changes() {
        use crate::view_model::changes::ChangesRequest;
        use oneiric_protocol::git::WireChangesSource;
        let mut model = WorkspaceModel::fixture_history("history-commits").unwrap();
        let commit = WireChangesSource::Commit {
            sha: "e7f0c21".into(),
        };
        assert!(matches!(
            model.open_commit("e7f0c21"),
            Some(ChangesRequest::Changes { source, .. }) if source == commit
        ));
        assert_eq!(model.right_tab(), RightTab::Changes);
        assert_eq!(model.changes().source(), &commit);

        model.select_right_tab(RightTab::History);
        assert_eq!(model.open_commit("e7f0c21"), None);
        assert_eq!(model.right_tab(), RightTab::Changes);
    }

    /// GitHub is asked for a thread's pull requests only while the panel
    /// that shows them does.
    #[test]
    fn the_pull_requests_are_followed_only_while_their_panel_shows() {
        let mut model = WorkspaceModel::default();
        let thread = ThreadId::new(1);
        model.pull_request_panel_mut().show(Some(thread));
        assert_eq!(model.follow_pull_requests(), None, "the review shows");
        model.toggle_panel(RightPanel::PullRequests);
        let followed = |number| Followed {
            thread_id: Some(thread),
            number,
            of_origin: false,
            changes: false,
        };
        assert_eq!(model.follow_pull_requests(), Some(followed(None)));
        assert_eq!(model.follow_pull_requests(), None, "asked already");
        model.pull_request_panel_mut().open(31);
        assert_eq!(model.follow_pull_requests(), Some(followed(Some(31))));
        model.toggle_panel(RightPanel::PullRequests);
        assert_eq!(model.follow_pull_requests(), Some(Followed::default()));
    }

    /// One opened from the sidebar's list is of the repository `origin`
    /// points at, as are those opened from it; one from the panel's own
    /// list, of the one the thread's branches are pushed to.
    #[test]
    fn an_open_item_is_followed_in_the_repository_it_was_listed_of() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(4));
        model.pull_request_panel_mut().show(Some(ThreadId::new(4)));
        let kind = WireOpenItemKind::PullRequest;
        assert_eq!(model.open_item(kind, 31, ""), OpenedItem::Panel);
        let followed = |model: &mut WorkspaceModel| {
            let followed = model.follow_pull_requests().unwrap();
            (followed.number, followed.of_origin)
        };
        assert_eq!(followed(&mut model), (Some(31), true));
        model.pull_request_panel_mut().open(30);
        assert_eq!(followed(&mut model), (Some(30), true));
        model.pull_request_panel_mut().back();
        assert_eq!(followed(&mut model), (None, false));
        model.pull_request_panel_mut().open(31);
        assert_eq!(followed(&mut model), (Some(31), false));
        // The same number, of the other repository.
        assert_eq!(model.open_item(kind, 31, ""), OpenedItem::Panel);
        assert_eq!(followed(&mut model), (Some(31), true));
    }

    /// The right pane starts on Changes and keeps the tab picked.
    #[test]
    fn the_right_pane_keeps_its_tab() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert_eq!(model.right_tab(), RightTab::Changes);
        model.select_right_tab(RightTab::History);
        model.toggle_right_panel();
        model.toggle_right_panel();
        assert_eq!(model.right_tab(), RightTab::History);
        assert_eq!(RightTab::ALL.map(RightTab::label), ["Changes", "History"]);
    }

    /// The right pane starts shown and hides and shows again.
    #[test]
    fn the_right_panel_hides_and_shows() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert!(model.right_panel_open());
        model.toggle_right_panel();
        assert!(!model.right_panel_open());
        assert!(model.sidebar_open());
        model.toggle_right_panel();
        assert!(model.right_panel_open());
    }

    /// Collapsing the sidebar hides it and nothing else: what it lists and
    /// what is selected stay as they were.
    #[test]
    fn the_sidebar_collapses_and_expands() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(2));
        assert!(model.sidebar_open());
        model.toggle_sidebar();
        assert!(!model.sidebar_open());
        assert_eq!(model.entries().len(), 7);
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(2)));
        model.toggle_sidebar();
        assert!(model.sidebar_open());
    }

    /// The banner says nothing while all is well, and otherwise names the
    /// problem in the state's tone.
    #[test]
    fn the_banner_shows_only_problems() {
        let mut model = WorkspaceModel::fixture(1);
        assert_eq!(model.banner(), None);

        let (id, _) = model.submit_create_thread(" ").unwrap();
        model.command_outcome(id, CommandOutcome::Rejected("empty title".into()), "");
        assert_eq!(
            model.banner(),
            Some(Banner {
                tone: Tone::Error,
                title: "Command rejected".into(),
                detail: "empty title".into(),
            })
        );

        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        assert_eq!(
            model.banner(),
            Some(Banner {
                tone: Tone::Warning,
                title: "Not connected to oneiricd".into(),
                detail: "connection refused. Reconnecting. Command rejected: empty title.".into(),
            })
        );
        assert_eq!(
            WorkspaceModel::default().banner().map(|b| b.title),
            Some("Connecting to oneiricd".into())
        );
    }

    /// An update takes the banner from the moment it starts; why it failed
    /// waits behind a lost connection and a command's problem.
    #[test]
    fn the_banner_follows_an_update() {
        use oneiric_protocol::updates::{WireUpdate, WireUpdateState};
        let update = |state| WireUpdate {
            version: "0.1.0".into(),
            state,
        };
        let title = |model: &WorkspaceModel| model.banner().map(|banner| banner.title);
        let mut model = WorkspaceModel::fixture_with_projects();
        model
            .updates_mut()
            .show(&update(WireUpdateState::Installing {
                version: "0.2.0".into(),
            }));
        let updating = Some("Updating Oneiric to 0.2.0".to_owned());
        assert_eq!(title(&model), updating);
        model.set_status(ConnectionStatus::Disconnected("closed".into()));
        assert_eq!(title(&model), updating);
        assert_eq!(Some(model.status_label()), updating);
        model.connected(false);
        model
            .updates_mut()
            .show(&update(WireUpdateState::InstallFailed {
                version: "0.2.0".into(),
                reason: "it exited".into(),
            }));
        let failed = Some("Oneiric 0.2.0 was not installed".to_owned());
        assert_eq!(title(&model), failed);
        // Until the user goes on to something else.
        model.select_thread(ThreadId::new(4));
        assert_eq!(title(&model), failed);
        assert!(
            model
                .submit_archive(Target::Thread(ThreadId::new(4)))
                .is_some()
        );
        assert_eq!(title(&model), None);
    }

    /// The sidebar names a rename: what it renames, from its row's menu or
    /// F2 on what is selected.
    #[test]
    fn f2_renames_the_selected_thread_or_the_project_being_drafted_in() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(2));
        assert_eq!(
            model.selected_target(),
            Some(Target::Thread(ThreadId::new(2)))
        );
        model.start_draft(Group::Project(ProjectId::new(1)));
        assert_eq!(
            model.selected_target(),
            Some(Target::Project(ProjectId::new(1)))
        );
        // "No project" is not a project: it has no name to change.
        model.start_draft(Group::NoProject);
        assert_eq!(model.selected_target(), None);
    }

    /// Renaming edits the name in its row; the daemon's row, when it comes,
    /// shows the new name. Nothing is renamed optimistically.
    #[test]
    fn renaming_a_project_sends_its_new_name() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert_eq!(
            model
                .start_rename(Target::Project(ProjectId::new(1)))
                .as_deref(),
            Some("oneiric")
        );
        assert_eq!(model.renaming(), Some(Target::Project(ProjectId::new(1))));
        assert_eq!(sidebar(&model)[0], "# [oneiric] (2)");
        let (_, command) = model.submit_rename("Oneiric app").unwrap();
        assert_eq!(
            command,
            WireCommand::RenameProject {
                project_id: ProjectId::new(1),
                name: "Oneiric app".into(),
            }
        );
        assert_eq!(model.renaming(), None);
        assert_eq!(sidebar(&model)[0], "# oneiric (2)");
    }

    #[test]
    fn renaming_a_thread_sends_its_new_title_as_typed() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert_eq!(
            model
                .start_rename(Target::Thread(ThreadId::new(3)))
                .as_deref(),
            Some("Draft release notes")
        );
        assert!(sidebar(&model).contains(&"- [Draft release notes]".to_owned()));
        // Whether a title is valid is the daemon's decision.
        let (_, command) = model.submit_rename("  ").unwrap();
        assert_eq!(
            command,
            WireCommand::RenameThread {
                thread_id: ThreadId::new(3),
                title: "  ".into(),
            }
        );
    }

    /// A name left as it was sends nothing: renaming a thread to its own
    /// title would still move it to the top.
    #[test]
    fn an_unchanged_name_ends_the_rename_and_sends_nothing() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_rename(Target::Thread(ThreadId::new(3)));
        assert_eq!(model.submit_rename("Draft release notes"), None);
        assert_eq!(model.renaming(), None);
        assert_eq!(model.notice(), None);
    }

    #[test]
    fn a_cancelled_rename_sends_nothing() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_rename(Target::Project(ProjectId::new(2)));
        model.cancel_rename();
        assert_eq!(model.renaming(), None);
        assert_eq!(model.submit_rename("x"), None);
    }

    #[test]
    fn only_known_rows_and_one_at_a_time_are_renamed() {
        let mut model = WorkspaceModel::fixture_with_projects();
        assert_eq!(model.start_rename(Target::Project(ProjectId::new(9))), None);
        assert_eq!(model.start_rename(Target::Thread(ThreadId::new(9))), None);
        assert_eq!(model.renaming(), None);
        model.start_rename(Target::Project(ProjectId::new(1)));
        model.start_rename(Target::Thread(ThreadId::new(4)));
        assert_eq!(model.renaming(), Some(Target::Thread(ThreadId::new(4))));
        assert_eq!(
            sidebar(&model)[..2],
            ["# oneiric (2)", "- [Projects and threads in the sidebar]"]
        );
    }

    /// A rename whose row the daemon no longer sends ends.
    #[test]
    fn a_rename_whose_row_is_gone_ends() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_rename(Target::Project(ProjectId::new(1)));
        model.connected(true);
        assert_eq!(model.renaming(), None);
    }

    /// While not connected nothing is sent and the name being typed stays
    /// in its row.
    #[test]
    fn a_rename_while_disconnected_is_not_sent_and_stays_open() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        model.start_rename(Target::Project(ProjectId::new(1)));
        assert_eq!(model.submit_rename("app"), None);
        assert_eq!(model.renaming(), Some(Target::Project(ProjectId::new(1))));
        assert!(
            model
                .status_label()
                .ends_with("command not sent: not connected to oneiricd")
        );
    }

    /// A rename that did not go through opens again with what was typed,
    /// so it is never lost; unless another rename is open, or the row is
    /// gone.
    #[test]
    fn a_rename_that_did_not_go_through_opens_again_with_the_typed_name() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_rename(Target::Project(ProjectId::new(1)));
        let (id, _) = model.submit_rename("").unwrap();
        let rejected = CommandOutcome::Rejected("project name must not be empty".into());
        assert_eq!(
            model.command_outcome(id, rejected.clone(), ""),
            Some(Restore::Rename(String::new()))
        );
        assert_eq!(model.renaming(), Some(Target::Project(ProjectId::new(1))));
        assert_eq!(
            model.status_label(),
            "4 threads · command rejected: project name must not be empty"
        );

        // Another rename opened meanwhile is left alone.
        model.cancel_rename();
        model.start_rename(Target::Thread(ThreadId::new(1)));
        let (id, _) = model.submit_rename("x").unwrap();
        model.start_rename(Target::Thread(ThreadId::new(2)));
        assert_eq!(model.command_outcome(id, rejected.clone(), ""), None);
        assert_eq!(model.renaming(), Some(Target::Thread(ThreadId::new(2))));

        // An accepted rename does not come back.
        model.cancel_rename();
        model.start_rename(Target::Thread(ThreadId::new(1)));
        let (id, _) = model.submit_rename("y").unwrap();
        assert_eq!(
            model.command_outcome(id, CommandOutcome::Accepted, ""),
            None
        );
        assert_eq!(model.renaming(), None);

        // Nor does one whose row is gone.
        model.start_rename(Target::Thread(ThreadId::new(1)));
        let (id, _) = model.submit_rename("z").unwrap();
        model.show_snapshot(&[], &[]);
        assert_eq!(model.command_outcome(id, rejected, ""), None);
        assert_eq!(model.renaming(), None);
    }

    /// Archived rows leave the sidebar, which lists them only while the
    /// archive is open, in place of the projects: archived projects with
    /// all their threads, then archived threads of other groups, named
    /// with their project.
    #[test]
    fn archived_rows_are_listed_only_in_the_archive() {
        let mut model = WorkspaceModel::default();
        model.show_snapshot(
            &[project(1, "oneiric"), archived_project(2, "old")],
            &[
                thread(5, Some(1), "active"),
                archived_thread(4, Some(1), "done"),
                thread(3, Some(2), "in old"),
                archived_thread(2, None, "loose"),
            ],
        );
        assert_eq!(sidebar(&model), ["# oneiric (1)", "- active"]);
        assert!(model.has_archived());
        assert!(!model.archived_open());
        model.toggle_archived();
        assert!(model.archived_open());
        assert_eq!(
            sidebar(&model),
            [
                "# old (1)",
                "- in old",
                "- done · oneiric",
                "- loose · No project",
            ]
        );
        model.toggle_archived();
        assert_eq!(sidebar(&model), ["# oneiric (1)", "- active"]);
    }

    /// The archive is never open empty: with nothing archived it does not
    /// open, and its last row leaving it, unarchived or deleted, brings the
    /// projects back.
    #[test]
    fn the_archive_closes_when_nothing_is_left_in_it() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let projects = sidebar(&model);
        assert!(!model.has_archived());
        model.toggle_archived();
        assert!(!model.archived_open());

        model.upsert_thread(&archived_thread(3, None, "Draft release notes"));
        model.toggle_archived();
        assert_eq!(sidebar(&model), ["- Draft release notes · No project"]);
        model.upsert_thread(&thread(3, None, "Draft release notes"));
        assert!(!model.archived_open());
        assert_eq!(sidebar(&model), projects, "the projects again");

        model.upsert_thread(&archived_thread(3, None, "Draft release notes"));
        model.toggle_archived();
        model.remove_thread(ThreadId::new(3));
        assert!(!model.archived_open());
    }

    /// Starting a new thread leaves the archive for the projects, where
    /// the draft is.
    #[test]
    fn a_new_thread_leaves_the_archive() {
        let mut model = WorkspaceModel::fixture_with_archived();
        assert!(model.archived_open());
        model.start_draft(Group::Project(ProjectId::new(1)));
        assert!(!model.archived_open());
        assert_eq!(sidebar(&model)[0], "# oneiric (2) *");
    }

    /// A draft can stay open while the archive is shown; sending it brings
    /// the projects back, so the new thread is not hidden when it arrives.
    /// Unsent, it leaves the archive as it is.
    #[test]
    fn sending_a_new_thread_leaves_the_archive() {
        let mut model = WorkspaceModel::fixture_with_archived();
        model.start_draft(Group::Project(ProjectId::new(1)));
        model.toggle_archived();
        assert!(model.archived_open());

        model.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert_eq!(model.submit_create_thread("New idea"), None);
        assert!(model.archived_open());

        model.set_status(ConnectionStatus::Connected);
        assert!(model.submit_create_thread("New idea").is_some());
        assert!(!model.archived_open());
        assert_eq!(sidebar(&model)[0], "# oneiric (2) *");
    }

    /// A thread this window created takes its draft's place as the
    /// selection, whether its row comes after the daemon names it (as the
    /// daemon sends them) or before.
    #[test]
    fn a_created_thread_is_selected_when_its_row_arrives() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::Project(ProjectId::new(1)));
        let (id, _) = model.submit_create_thread("New idea").unwrap();
        assert_eq!(
            model.command_outcome(id, CommandOutcome::Created(ThreadId::new(9)), ""),
            None
        );
        assert_eq!(
            model.selection(),
            Selection::Draft(Group::Project(ProjectId::new(1))),
            "not before its row is here"
        );
        model.upsert_thread(&thread(9, Some(1), "New idea"));
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(9)));
        // The view takes it once, to focus it.
        assert_eq!(model.take_opened(), Some(ThreadId::new(9)));
        assert_eq!(model.take_opened(), None);

        // The row first.
        model.start_draft(Group::NoProject);
        let (id, _) = model.submit_create_thread("Another").unwrap();
        model.upsert_thread(&thread(10, None, "Another"));
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
        model.command_outcome(id, CommandOutcome::Created(ThreadId::new(10)), "");
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(10)));
    }

    /// Leaving the draft before the thread arrives keeps what was chosen
    /// instead; a later row of that thread does not take the selection.
    #[test]
    fn a_created_thread_does_not_take_a_selection_made_since() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let (id, _) = model.submit_create_thread("New idea").unwrap();
        model.command_outcome(id, CommandOutcome::Created(ThreadId::new(9)), "");
        model.select_thread(ThreadId::new(2));
        model.upsert_thread(&thread(9, None, "New idea"));
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(2)));

        model.start_draft(Group::NoProject);
        model.upsert_thread(&thread(9, None, "Renamed"));
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
    }

    /// Opening a thread from the archive unarchives it and shows the
    /// projects with it selected; its row moves when the daemon sends it
    /// unarchived. A thread not in the archive is only selected.
    #[test]
    fn opening_an_archived_thread_unarchives_and_selects_it() {
        let mut model = WorkspaceModel::default();
        model.connected(false);
        model.show_snapshot(
            &[project(1, "oneiric"), archived_project(2, "old")],
            &[
                archived_thread(4, Some(1), "done"),
                thread(3, Some(2), "in old"),
                archived_thread(2, Some(2), "done in old"),
                thread(1, Some(1), "active"),
            ],
        );
        model.toggle_archived();

        let unarchive = |id| {
            Some(WireCommand::UnarchiveThread {
                thread_id: ThreadId::new(id),
            })
        };
        let command = |sent: Option<(SubmissionId, WireCommand)>| sent.map(|(_, command)| command);
        assert_eq!(command(model.open_thread(ThreadId::new(4))), unarchive(4));
        assert!(!model.archived_open());
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(4)));

        // In an archived project, archived or not: the daemon brings the
        // project back with that thread alone.
        model.toggle_archived();
        assert_eq!(command(model.open_thread(ThreadId::new(3))), unarchive(3));
        model.toggle_archived();
        assert_eq!(command(model.open_thread(ThreadId::new(2))), unarchive(2));

        // One not archived, as the palette opens it, shows the projects.
        model.toggle_archived();
        assert_eq!(model.open_thread(ThreadId::new(1)), None);
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(1)));
        assert!(!model.archived_open());
    }

    #[test]
    fn a_thread_brought_up_takes_the_place_of_what_covers_it() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.toggle_right_panel_full_screen();
        model.toggle_archived();
        model.bring_up_thread(ThreadId::new(2));
        assert_eq!(model.thread_on_screen(), Some(ThreadId::new(2)));
        assert!(!model.archived_open());
    }

    /// Anyone can make a link to a thread, so following one changes nothing
    /// in the daemon.
    #[test]
    fn a_thread_in_the_archive_is_not_brought_up() {
        let mut model = WorkspaceModel::default();
        model.connected(false);
        model.show_snapshot(
            &[project(1, "oneiric"), archived_project(2, "old")],
            &[
                archived_thread(4, Some(1), "done"),
                thread(3, Some(2), "in old"),
            ],
        );
        let before = model.selection();
        for id in [4, 3, 99] {
            model.bring_up_thread(ThreadId::new(id));
            assert_eq!(model.selection(), before);
        }
    }

    /// While not connected, opening an archived thread sends nothing and
    /// changes nothing; the status line says why.
    #[test]
    fn opening_an_archived_thread_while_disconnected_changes_nothing() {
        let mut model = WorkspaceModel::fixture_with_archived();
        model.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert_eq!(model.open_thread(ThreadId::new(3)), None);
        assert!(model.archived_open());
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
        assert!(matches!(model.notice(), Some(CommandOutcome::NotSent(_))));
    }

    /// Archiving sends the command; the row moves only when the daemon
    /// sends it archived.
    #[test]
    fn archiving_and_unarchiving_send_their_commands() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let (_, command) = model
            .submit_archive(Target::Thread(ThreadId::new(2)))
            .unwrap();
        assert_eq!(
            command,
            WireCommand::ArchiveThread {
                thread_id: ThreadId::new(2)
            }
        );
        let (_, command) = model
            .submit_archive(Target::Project(ProjectId::new(1)))
            .unwrap();
        assert_eq!(
            command,
            WireCommand::ArchiveProject {
                project_id: ProjectId::new(1)
            }
        );
        let (_, command) = model
            .submit_unarchive(Target::Project(ProjectId::new(1)))
            .unwrap();
        assert_eq!(
            command,
            WireCommand::UnarchiveProject {
                project_id: ProjectId::new(1)
            }
        );
        let (_, command) = model
            .submit_unarchive(Target::Thread(ThreadId::new(2)))
            .unwrap();
        assert_eq!(
            command,
            WireCommand::UnarchiveThread {
                thread_id: ThreadId::new(2)
            }
        );
        assert_eq!(sidebar(&model).len(), 7, "nothing moved yet");

        model.set_status(ConnectionStatus::Disconnected("refused".into()));
        assert_eq!(model.submit_archive(Target::Thread(ThreadId::new(2))), None);
    }

    /// An archived project's header has no new-thread button, and a draft
    /// in it goes back to no project: it takes no new threads.
    #[test]
    fn a_project_being_archived_ends_a_draft_in_it() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.start_draft(Group::Project(ProjectId::new(2)));
        model.upsert_project(&archived_project(2, "the-zed"));
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
        model.toggle_archived();
        let header = model
            .entries()
            .iter()
            .find(|entry| matches!(entry, SidebarEntry::Group { group, .. } if *group == Group::Project(ProjectId::new(2))))
            .unwrap();
        assert!(matches!(header, SidebarEntry::Group { archived: true, .. }));
    }

    /// When the selected thread is archived the selection moves on, as
    /// Zed's sidebar does: to the next thread in its group, else the one
    /// before it, else the next or the one before anywhere in the list. The
    /// list is oneiric (4, 1), the-zed (2), No project (3).
    #[test]
    fn archiving_the_selected_thread_selects_its_neighbour() {
        let archive = |selected: u64| {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.select_thread(ThreadId::new(selected));
            let row = model.thread(ThreadId::new(selected)).unwrap().clone();
            model.upsert_thread(&archived_thread(
                selected,
                row.project_id.map(ProjectId::get),
                &row.title,
            ));
            model.selection()
        };
        // The next in its group, else the one before.
        assert_eq!(archive(4), Selection::Thread(ThreadId::new(1)));
        assert_eq!(archive(1), Selection::Thread(ThreadId::new(4)));
        // Alone in its group: the next in the list, else the one before.
        assert_eq!(archive(2), Selection::Thread(ThreadId::new(3)));
        assert_eq!(archive(3), Selection::Thread(ThreadId::new(2)));
    }

    /// The neighbour is picked among the threads shown, as Zed's is: none
    /// in a collapsed group, its own included. Archiving another thread
    /// moves nothing.
    #[test]
    fn the_neighbour_is_never_in_a_collapsed_group() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(4));
        model.toggle_group(Group::Project(ProjectId::new(1)));
        model.upsert_thread(&archived_thread(
            2,
            Some(2),
            "Read how the sidebar groups threads",
        ));
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(4)));
        model.upsert_thread(&archived_thread(
            4,
            Some(1),
            "Projects and threads in the sidebar",
        ));
        // Not 1, hidden in the collapsed oneiric; the-zed's 2 is archived.
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(3)));

        // Past a collapsed group after it, to the thread before.
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(2));
        model.toggle_group(Group::NoProject);
        model.upsert_thread(&archived_thread(
            2,
            Some(2),
            "Read how the sidebar groups threads",
        ));
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(1)));
    }

    /// With the archive open the sidebar does not show the projects; the
    /// neighbour of a selected thread archived then (from another window)
    /// is still picked from the projects' rows.
    #[test]
    fn the_neighbour_is_found_while_the_archive_is_open() {
        let mut model = WorkspaceModel::fixture_with_archived();
        model.select_thread(ThreadId::new(4));
        assert!(model.archived_open());
        model.upsert_thread(&archived_thread(
            4,
            Some(1),
            "Projects and threads in the sidebar",
        ));
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(1)));
    }

    /// Shift+Backspace archives the selected thread, if it is listed in
    /// the projects: a draft, or a thread in the archive, sends nothing.
    #[test]
    fn archiving_the_selection_needs_a_listed_thread() {
        let mut model = WorkspaceModel::fixture_with_archived();
        assert_eq!(model.submit_archive_selected(), None);
        model.select_thread(ThreadId::new(5));
        assert_eq!(model.submit_archive_selected(), None, "in the archive");
        model.select_thread(ThreadId::new(2));
        assert_eq!(
            model.submit_archive_selected().map(|(_, command)| command),
            Some(WireCommand::ArchiveThread {
                thread_id: ThreadId::new(2)
            })
        );
    }

    /// Deleting the last thread there is leaves a draft in its project.
    #[test]
    fn deleting_the_last_thread_leaves_a_draft_in_its_project() {
        let mut model = WorkspaceModel::default();
        model.connected(false);
        model.show_snapshot(&[project(1, "only")], &[thread(1, Some(1), "alone")]);
        model.select_thread(ThreadId::new(1));
        model.remove_thread(ThreadId::new(1));
        assert_eq!(
            model.selection(),
            Selection::Draft(Group::Project(ProjectId::new(1)))
        );
    }

    /// Archiving the selected thread's project moves the selection past
    /// all of the project's threads; with no thread left to pick, it goes to
    /// a draft in the thread's group (no project, once that is archived).
    #[test]
    fn archiving_the_selected_threads_project_skips_its_threads() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(4));
        model.upsert_project(&archived_project(1, "oneiric"));
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(2)));

        let mut model = WorkspaceModel::default();
        model.connected(false);
        model.show_snapshot(&[project(1, "only")], &[thread(1, Some(1), "alone")]);
        model.select_thread(ThreadId::new(1));
        model.upsert_thread(&archived_thread(1, Some(1), "alone"));
        assert_eq!(
            model.selection(),
            Selection::Draft(Group::Project(ProjectId::new(1)))
        );
    }

    /// Deleting asks first, saying what goes and what stays; the project's
    /// prompt lists the threads it deletes, archived ones too.
    #[test]
    fn a_delete_says_what_goes_and_what_stays() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.upsert_thread(&archived_thread(5, Some(1), "old"));
        assert_eq!(
            model.delete_prompt(Target::Thread(ThreadId::new(3))),
            Some(DeletePrompt {
                target: Target::Thread(ThreadId::new(3)),
                title: "Delete this thread?".into(),
                body: "\u{201c}Draft release notes\u{201d} and its history will be deleted. \
                       This cannot be undone."
                    .into(),
                confirm: "Delete thread".into(),
                thread_ids: vec![],
            })
        );
        // A thread in a project says its project stays.
        assert_eq!(
            model
                .delete_prompt(Target::Thread(ThreadId::new(2)))
                .unwrap()
                .body,
            "\u{201c}Read how the sidebar groups threads\u{201d} and its history will be \
             deleted; the project \u{201c}the-zed\u{201d} stays. This cannot be undone."
        );
        let prompt = model
            .delete_prompt(Target::Project(ProjectId::new(1)))
            .unwrap();
        assert_eq!(prompt.title, "Delete this project?");
        assert_eq!(
            prompt.body,
            "\u{201c}oneiric\u{201d} and its 3 threads will be deleted. The folder \
             C:\\work\\oneiric stays as it is. This cannot be undone."
        );
        assert_eq!(prompt.confirm, "Delete project");
        assert_eq!(prompt.thread_ids, [5, 4, 1].map(ThreadId::new));
        assert_eq!(
            model
                .delete_prompt(Target::Project(ProjectId::new(2)))
                .unwrap()
                .body,
            "\u{201c}the-zed\u{201d} and its thread will be deleted. The folder \
             C:\\work\\the-zed stays as it is. This cannot be undone."
        );
        assert_eq!(model.delete_prompt(Target::Thread(ThreadId::new(9))), None);
    }

    /// A thread with a worktree says its worktree and branch go too, with
    /// whatever was not committed there; so does a project with such
    /// threads. A worktree that failed has nothing to lose.
    #[test]
    fn a_delete_says_a_worktree_and_its_changes_go_with_the_thread() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let with = |id, status| {
            archived(thread(id, Some(1), "Fix login"), |t| {
                t.archived_at_ms = None;
                t.worktree = Some(Box::new(WireWorktree {
                    branch: format!("oneiric/thread-{id}"),
                    status,
                    setup_failure: None,
                    setup: None,
                }));
            })
        };
        model.upsert_thread(&with(
            4,
            WireWorktreeStatus::Ready {
                path: "C:\\wt\\oneiric\\thread-4".into(),
            },
        ));
        assert_eq!(
            model
                .delete_prompt(Target::Thread(ThreadId::new(4)))
                .unwrap()
                .body,
            "\u{201c}Fix login\u{201d} and its history will be deleted; the project \
             \u{201c}oneiric\u{201d} stays. Its worktree and branch oneiric/thread-4 go \
             too, uncommitted changes included. This cannot be undone."
        );
        assert_eq!(
            model
                .delete_prompt(Target::Project(ProjectId::new(1)))
                .unwrap()
                .body,
            "\u{201c}oneiric\u{201d} and its 2 threads will be deleted. One thread\u{2019}s \
             worktree and branch go too, uncommitted changes included. The folder \
             C:\\work\\oneiric stays as it is. This cannot be undone."
        );
        model.upsert_thread(&with(1, WireWorktreeStatus::Creating));
        assert!(
            model
                .delete_prompt(Target::Project(ProjectId::new(1)))
                .unwrap()
                .body
                .contains(" 2 threads\u{2019} worktrees and branches go too,")
        );
        model.upsert_thread(&with(
            4,
            WireWorktreeStatus::Failed {
                message: "fatal".into(),
                path: None,
            },
        ));
        assert_eq!(
            model
                .delete_prompt(Target::Thread(ThreadId::new(4)))
                .unwrap()
                .body,
            "\u{201c}Fix login\u{201d} and its history will be deleted; the project \
             \u{201c}oneiric\u{201d} stays. This cannot be undone."
        );
        // Git made it before copying files in failed: it goes too.
        model.upsert_thread(&with(
            4,
            WireWorktreeStatus::Failed {
                message: "copying .env failed".into(),
                path: Some("C:\\wt\\oneiric\\thread-4".into()),
            },
        ));
        assert!(
            model
                .delete_prompt(Target::Thread(ThreadId::new(4)))
                .unwrap()
                .body
                .contains("Its worktree and branch oneiric/thread-4 go too,")
        );
        let mut alone = WorkspaceModel::fixture_with_projects();
        alone.upsert_thread(&archived(thread(2, Some(2), "Only"), |t| {
            t.archived_at_ms = None;
            t.worktree = Some(Box::new(WireWorktree {
                branch: "oneiric/thread-2".into(),
                status: WireWorktreeStatus::Creating,
                setup_failure: None,
                setup: None,
            }));
        }));
        assert!(
            alone
                .delete_prompt(Target::Project(ProjectId::new(2)))
                .unwrap()
                .body
                .contains("and its thread will be deleted. Its worktree and branch go too,")
        );
    }

    #[test]
    fn a_confirmed_delete_sends_what_the_prompt_showed() {
        let mut model = WorkspaceModel::fixture_with_projects();
        let prompt = model
            .delete_prompt(Target::Project(ProjectId::new(1)))
            .unwrap();
        let (_, command) = model.submit_delete(&prompt).unwrap();
        assert_eq!(
            command,
            WireCommand::DeleteProject {
                project_id: ProjectId::new(1),
                thread_ids: vec![ThreadId::new(4), ThreadId::new(1)],
            }
        );
        let prompt = model
            .delete_prompt(Target::Thread(ThreadId::new(2)))
            .unwrap();
        let (_, command) = model.submit_delete(&prompt).unwrap();
        assert_eq!(
            command,
            WireCommand::DeleteThread {
                thread_id: ThreadId::new(2)
            }
        );
        // Nothing goes before the daemon says so.
        assert_eq!(model.threads().len(), 4);
    }

    /// A removed row goes; a deleted selected thread gives way to its
    /// neighbour, as an archived one does (the list is oneiric (4, 1),
    /// the-zed (2), No project (3)), and a draft in a deleted project goes
    /// to no project.
    #[test]
    fn removed_rows_go() {
        let mut model = WorkspaceModel::fixture_with_projects();
        model.select_thread(ThreadId::new(4));
        model.remove_thread(ThreadId::new(4));
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(1)));
        model.remove_thread(ThreadId::new(1));
        assert_eq!(model.selection(), Selection::Thread(ThreadId::new(2)));
        model.start_draft(Group::Project(ProjectId::new(1)));
        model.remove_project(ProjectId::new(1));
        assert_eq!(model.selection(), Selection::Draft(Group::NoProject));
        assert_eq!(
            sidebar(&model),
            [
                "# the-zed (1)",
                "- Read how the sidebar groups threads",
                "# No project (1) *",
                "- Draft release notes",
            ]
        );
        // Removing what is not there is nothing.
        model.remove_thread(ThreadId::new(42));
        model.remove_project(ProjectId::new(42));
    }
}
