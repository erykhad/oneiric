//! GPUI views. Keep logic out of here; put it in the view-model.
//!
//! [`WorkspaceView`] is the window, laid out as the design canvas's Page 3
//! conversation artboards: a title bar across the top, then three panes
//! side by side, built from [`crate::components`] and sized with
//! gpui-component's resizable panel groups, with the status bar under the
//! centre and right panes. The sidebars keep the width they are given when
//! the window resizes; the centre takes the rest.
//!
//! - Title bar: over the sidebar and as wide, the search box that opens
//!   the command palette ([`CommandPalette`]); then the app's menus
//!   ([`app_menus`], drawn from `cx.get_menus()` except on macOS, whose
//!   menu bar shows them) behind a hamburger button that opens the first
//!   and shows every menu's name while one is open, as Zed's title bar does
//!   ([`MenuBar`]); the title of what the centre shows; the account
//!   ([`crate::view_model::Account`]: who and where the daemon runs, whose
//!   menu opens the settings), and Windows' caption buttons
//!   ([`crate::components::WindowCaptions`]); its empty space moves the
//!   window, and on macOS it leaves room for the traffic lights. The
//!   canvas's Git and Help menus and its panel buttons are left out.
//! - Left: the projects with their threads ([`SidebarEntry`]), virtualized,
//!   and a footer that collapses the sidebar, shows what is archived and
//!   adds a project. With nothing to list (the first run, or everything
//!   archived) a placeholder that adds a project takes the list's place
//!   (the canvas's "or Clone a repository" is left out). A project's or
//!   thread's row renames it from its context menu, or F2 ([`Rename`])
//!   renames what is selected; the name is edited in the row. A thread's row also renames
//!   and archives from buttons it shows on hover (in the archive, deletes).
//!   The menu archives it, or unarchives it; what is archived leaves the
//!   list and is listed only while the footer's clock (or Ctrl+G,
//!   [`ToggleArchive`]) is on, in the projects' place under an "Archived"
//!   header, as Zed's sidebar shows its thread history. Its last item
//!   deletes it, after a dialog that says what goes and what stays
//!   ([`crate::view_model::DeletePrompt`]), as Del ([`Delete`]) does for
//!   the selected thread.
//!   Under the list, over a line that is dragged to resize it, the open
//!   pull requests and issues of the project shown (`open_items`), while
//!   its repository is on GitHub.
//! - Centre: the selected thread's conversation (`conversation`: its
//!   turns as rows in a virtualized list, the newest at the bottom), with
//!   the composer that sends it a message at the bottom and, over it, a
//!   card for each tool call its agent asks to run, with Deny and Allow
//!   ([`crate::components::Approval`]), or a draft of a new thread with
//!   the composer that creates it, under no header (the title bar names
//!   it); a notice at its top while the daemon is out of reach or a
//!   command did not go through. A thread's sidebar row says what it is
//!   doing after its age (running, waiting for a usage limit, needing
//!   approval), as the design's two-line rows do.
//!   A thread whose agent runs in a terminal shows that terminal in the
//!   conversation's place. Under the conversation, or beside it, the
//!   terminal panel ([`terminals`]) while it is open.
//! - Right: one panel at a time ([`crate::view_model::RightPanel`]), as
//!   Zed's dock shows them. The review: Changes and History tabs
//!   ([`crate::view_model::RightTab`]): Changes lists the selected
//!   thread's changed files under its branch (`changes`), History the
//!   commits its `HEAD` reaches, local ones apart from remote ones, as
//!   Zed's History tab lists them (`commits`); after them, a button that lets the pane fill
//!   the window and a "More" menu. Or the subagents (`subagents`): the
//!   selected thread's subagents and background commands, a subagent
//!   opening to its conversation. Or the pull requests (`pull_requests`):
//!   the selected thread's by state, one opening to its overview as on
//!   GitHub, with a comment box and the merge button at its foot.
//! - Status bar: while the sidebar is collapsed, the button that brings it
//!   back; the problem the notice names, in its tone; and at its end a
//!   button per panel, the terminal's, the subagents' (with how many run),
//!   the pull requests', then the review's, each showing its panel or
//!   hiding the pane while it shows it.

mod cards;
mod changes;
mod commits;
mod composer;
mod conversation;
mod git;
mod model_picker;
mod open_items;
mod pull_requests;
pub mod settings;
mod start_from;
use crate::view_model::auto_resume::{
    self, AUTO_RESUME_HEADING, AUTO_RESUME_LABEL, AutoResumeChoice, AutoResumeOption,
};
use crate::view_model::pull_request_panel::editing::OptionsRequest;
use crate::view_model::pull_request_panel::{
    Followed, OverviewItem, PullRequestKey, PullRequestRequest, PullRequestTab,
};
mod setup;
mod subagents;
pub(crate) mod terminals;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use gpui::{
    Action, Anchor, AnyElement, App, AppContext as _, Context, DismissEvent, Entity, EventEmitter,
    ExternalPaths, FocusHandle, Focusable, FollowMode, InteractiveElement as _, IntoElement,
    KeyBinding, Keystroke, ListAlignment, ListState, Menu, MenuItem, OsAction, OwnedMenu,
    OwnedMenuItem, ParentElement, PathPromptOptions, Pixels, Render, Role, SharedString, Size,
    StatefulInteractiveElement as _, Styled, Subscription, Task, UniformListScrollHandle,
    WeakEntity, Window, actions, div, prelude::FluentBuilder as _, px, size,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_component::dialog::DialogFooter;
use gpui_component::input::{
    Copy, Cut, Escape, Input, InputContent, InputEvent, InputState, Paste, Redo, SelectAll,
    TextareaState, Undo,
};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::popover::Popover;
use gpui_component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_component::{
    Icon, IconName, Sizable as _, VirtualListScrollHandle, WindowExt as _, v_virtual_list,
};
use oneiric_protocol::composer::{WireFoundFile, WirePlace, WireSlashCommand};
use oneiric_protocol::providers::WireProviderStatus;
use oneiric_protocol::settings::ClaudePermissionMode;
use oneiric_protocol::transcript::{
    TranscriptChange, WireEntry, WireEntryAt, WireStreaming, WireTask, WireTurn,
};
use oneiric_protocol::usage::WireUsage;
use oneiric_protocol::{
    ProjectId, ThreadId, WireApprovalDecision, WireCommand, WireMachine, WireProject, WireThread,
};

use self::composer::ComposerKind;
use self::settings::OpenSettings;
use crate::clock::{unix_now_ms, utc_offset_ms};
use crate::components::{
    ActionButton, AgentMark, Approval, Bar, Dot, EmptyState, IconButton, ListRow, MenuTrigger,
    Notice, Pane, PanelTabs, PlaceholderRow, SearchBox, StatusBar, TitleBar, TriggerFace,
    UsageIndicator, key_text,
};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, HEADING_WEIGHT, IconSize, RowHeight,
    StyledTypography as _, TextSize,
};
use crate::view_model::cards::{PendingAsk, plan_answer};
use crate::view_model::start_from::{NoStartPoints, StartPoints};
use crate::view_model::transcript::Row as TranscriptRow;
use crate::view_model::{
    ApprovalCard, Center, CommandOutcome, ConnectionStatus, DELETE_THREAD_LABEL, DeletePrompt,
    EDIT_MENU, FullScreenToggle, Group, MESSAGE_PLACEHOLDER, MenuBar, NEW_THREAD_LABEL, QueueList,
    Restore, RightPanel, RightTab, RowMenu, SidebarBody, SidebarEntry, SubmissionId,
    TASK_PLACEHOLDER, Target, WorkspaceModel,
};

/// What the workspace asks of its owner. Views never talk to the daemon:
/// they emit events (GPUI's [`EventEmitter`]) and whoever subscribes acts on
/// them. The desktop app forwards [`WorkspaceEvent::Submit`] to its
/// connection thread; tests subscribe and record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceEvent {
    /// Send `command` to the daemon. The subscriber reports what became of
    /// it under `id` through [`WorkspaceView::command_outcome`], including
    /// [`CommandOutcome::NotSent`] if it cannot be handed over at all.
    Submit {
        id: SubmissionId,
        command: WireCommand,
    },
    /// Ask the daemon for the page of `thread_id`'s turns before
    /// `before`: the conversation is scrolled to its earliest row. It
    /// arrives through [`WorkspaceView::transcript_page`].
    ReadTranscript { thread_id: ThreadId, before: u64 },
    /// Stage (or, with `staged` false, unstage) `paths` in `thread_id`'s
    /// working folder (a checkbox or Stage All); its status follows.
    StageFiles {
        thread_id: ThreadId,
        paths: Vec<String>,
        staged: bool,
    },
    /// Read `thread_id`'s changes from `source` (a branch against its
    /// base, a commit, a turn); they arrive through
    /// [`WorkspaceView::changes_read`].
    ReadChanges {
        request_id: u64,
        thread_id: ThreadId,
        source: oneiric_protocol::git::WireChangesSource,
    },
    /// Read what `thread_id`'s Changes mode menu offers; it arrives
    /// through [`WorkspaceView::change_sources`].
    ReadChangeSources { thread_id: ThreadId },
    /// Ask the daemon to draft a commit message for `thread_id`'s changes,
    /// for the commit message editor. It arrives through
    /// [`WorkspaceView::commit_draft`].
    DraftCommitMessage { thread_id: ThreadId },
    /// Read the pull requests again now: every thread's, and the Pull
    /// requests panel's own.
    RefreshPullRequests,
    /// Read the next page of a kind of `project_id`'s open items; it
    /// arrives through [`WorkspaceView::set_open_items`].
    ReadMoreOpenItems {
        project_id: ProjectId,
        kind: oneiric_protocol::open_items::WireOpenItemKind,
    },
    /// Comment on, edit, review, merge or close a pull request of a
    /// thread's; what
    /// became of it arrives through [`WorkspaceView::pull_request_acted`].
    ActOnPullRequest(PullRequestRequest),
    /// Read what a detail of a pull request can be set to; it arrives
    /// through [`WorkspaceView::pull_request_options`].
    ReadPullRequestOptions(OptionsRequest),
    /// Ask the daemon what a draft in `project_id` can start from (ADR
    /// 0022). What it finds arrives through
    /// [`WorkspaceView::start_points`] under `search`.
    FindStartPoints {
        search: u64,
        project_id: ProjectId,
        kind: oneiric_protocol::start::WireStartKind,
        query: String,
    },
    /// Find files matching `query` to mention, in `place`'s folder. They
    /// arrive through [`WorkspaceView::files_found`] under `id`.
    FindFiles {
        id: u64,
        place: WirePlace,
        query: String,
    },
    /// Ask which commands and skills a message in `place` can start with.
    /// They arrive through [`WorkspaceView::commands_listed`] under `id`.
    ListCommands { id: u64, place: WirePlace },
    /// Have the daemon keep a pasted image, to attach it. Where it is
    /// arrives through [`WorkspaceView::image_saved`] under `id`.
    SaveImage {
        id: u64,
        media_type: String,
        bytes: Vec<u8>,
    },
    /// Try to reach the daemon now, not once the wait between tries is
    /// over.
    Reconnect,
    /// Do this with a terminal; what is answered arrives through
    /// [`WorkspaceView::terminal_reply`].
    Terminal(crate::view_model::terminals::TerminalRequest),
}

actions!(
    workspace,
    [
        /// Rename what is selected: the thread shown, or the project a new
        /// thread is being written in. Bound to F2.
        Rename,
        /// Rename the thread shown (Thread › Rename); available only while
        /// a thread is selected.
        RenameThread,
        /// Delete the thread shown, after asking; available only while a
        /// thread is selected (a project is deleted from its row's menu).
        /// Bound to Del, and to Ctrl+Backspace (Cmd+Shift+Backspace on
        /// macOS) as in Zed's sidebar.
        Delete,
        /// Archive the thread shown (Thread › Archive thread); available
        /// only while a thread is selected. Bound to Shift+Backspace, as in
        /// Zed's sidebar.
        ArchiveThread,
        /// Show the archive in the sidebar, or the projects again, as the
        /// clock in its footer does. Bound to Ctrl+G (Cmd+G on macOS), as
        /// Zed's thread history is.
        ToggleArchive,
        /// Start a new thread where the selection is
        /// ([`WorkspaceModel::current_group`]).
        NewThread,
        /// Pick a folder and add it as a project.
        AddProject,
        /// Show or hide the left sidebar.
        ToggleSidebar,
        /// Show or hide the right pane.
        ToggleRightPanel,
        /// Open the command palette. Bound to Ctrl+K (Cmd+K on macOS).
        CommandPalette,
        /// Stop the selected thread's running turn, as its Stop button
        /// does. Bound to Ctrl+. (Cmd+. on macOS).
        StopTurn,
        /// Quit the app; the app handles it.
        Quit
    ]
);

/// The key context of the workspace, for its bindings.
pub const KEY_CONTEXT: &str = "Workspace";
/// Where the keys that archive or delete a row act: the workspace, but
/// never while a text field (gpui-component's `Input`, anywhere in the
/// focus path) has focus, so Backspace with a modifier only ever edits
/// text there, on every platform.
const ROW_KEY_CONTEXT: &str = "Workspace && !Input && !Terminal";
/// Where the workspace's other keys act: anywhere but in a terminal, whose
/// program may know them.
const SHORTCUT_CONTEXT: &str = "Workspace && !Terminal";

/// A keystroke with the platform's main modifier: Cmd on macOS, Ctrl
/// elsewhere.
macro_rules! secondary {
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("cmd-", $key)
        } else {
            concat!("ctrl-", $key)
        }
    };
}

/// The keystroke that opens the command palette (Ctrl+K, Cmd+K on macOS).
const COMMAND_PALETTE_KEY: &str = secondary!("k");
/// The keystroke that adds a project (Ctrl+O, Cmd+O on macOS).
const ADD_PROJECT_KEY: &str = secondary!("o");
/// The keystroke that stops the selected thread's turn (Ctrl+., Cmd+. on
/// macOS), as the design's Stop button names it.
const STOP_TURN_KEY: &str = secondary!(".");
/// Zed's sidebar keys: Ctrl+G (Cmd+G) shows or hides the thread history,
/// Shift+Backspace archives the thread shown, and Ctrl+Backspace
/// (Cmd+Shift+Backspace on macOS) deletes it.
const TOGGLE_ARCHIVE_KEY: &str = secondary!("g");
const ARCHIVE_THREAD_KEY: &str = "shift-backspace";
const DELETE_THREAD_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-shift-backspace"
} else {
    "ctrl-backspace"
};

/// How a key cap shows `keys` ([`crate::components::key_text`]).
fn key_label(keys: &'static str) -> SharedString {
    Keystroke::parse(keys).map_or_else(|_| keys.into(), |keystroke| key_text(&keystroke))
}

/// The workspace's keys: F2 renames what is selected, Del or
/// Ctrl+Backspace deletes it (after asking), Shift+Backspace archives it,
/// Ctrl+G shows or hides the archive, Ctrl+K opens the command palette,
/// Ctrl+O adds a project, Ctrl+. stops the selected thread's turn, and
/// Ctrl+` shows or hides its terminals. A field that has focus takes Del
/// and Backspace first, and a terminal every key but its panel's.
pub fn key_bindings() -> Vec<KeyBinding> {
    let mut bindings = vec![
        KeyBinding::new("f2", Rename, Some(SHORTCUT_CONTEXT)),
        KeyBinding::new("delete", Delete, Some(SHORTCUT_CONTEXT)),
        KeyBinding::new(DELETE_THREAD_KEY, Delete, Some(ROW_KEY_CONTEXT)),
        KeyBinding::new(ARCHIVE_THREAD_KEY, ArchiveThread, Some(ROW_KEY_CONTEXT)),
        KeyBinding::new(TOGGLE_ARCHIVE_KEY, ToggleArchive, Some(SHORTCUT_CONTEXT)),
        KeyBinding::new(COMMAND_PALETTE_KEY, CommandPalette, Some(SHORTCUT_CONTEXT)),
        KeyBinding::new(ADD_PROJECT_KEY, AddProject, Some(SHORTCUT_CONTEXT)),
        KeyBinding::new(STOP_TURN_KEY, StopTurn, Some(SHORTCUT_CONTEXT)),
    ];
    bindings.extend(terminals::key_bindings());
    bindings
}

/// The app's menus, for `cx.set_menus`: the title bar draws them on
/// Windows behind its hamburger (as Zed's does), macOS shows them in its
/// menu bar. Each item is
/// an action the app or the workspace handles; menus with nothing behind
/// them yet (Git, Help) are left out.
pub fn app_menus() -> Vec<Menu> {
    let mut menus = Vec::new();
    let mut file = vec![
        MenuItem::action(NEW_THREAD_LABEL, NewThread),
        MenuItem::action(ADD_PROJECT_ITEM, AddProject),
    ];
    // Settings and quitting: macOS's app menu has them; elsewhere, File.
    let settings_and_quit = |quit: &'static str| {
        [
            MenuItem::action(SETTINGS_ITEM, OpenSettings),
            MenuItem::separator(),
            MenuItem::action(quit, Quit),
        ]
    };
    if cfg!(target_os = "macos") {
        menus.push(Menu {
            name: "Oneiric".into(),
            items: settings_and_quit("Quit Oneiric").into(),
            disabled: false,
        });
    } else {
        file.push(MenuItem::separator());
        file.extend(settings_and_quit("Exit"));
    }
    menus.extend([
        Menu {
            name: "File".into(),
            items: file,
            disabled: false,
        },
        Menu {
            name: EDIT_MENU.into(),
            items: vec![
                MenuItem::os_action("Undo", Undo, OsAction::Undo),
                MenuItem::os_action("Redo", Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", Cut, OsAction::Cut),
                MenuItem::os_action("Copy", Copy, OsAction::Copy),
                MenuItem::os_action("Paste", Paste, OsAction::Paste),
                MenuItem::separator(),
                MenuItem::os_action("Select all", SelectAll, OsAction::SelectAll),
            ],
            disabled: false,
        },
        Menu {
            name: "View".into(),
            items: vec![
                MenuItem::action(COMMAND_PALETTE_LABEL, CommandPalette),
                MenuItem::separator(),
                MenuItem::action(TOGGLE_SIDEBAR_LABEL, ToggleSidebar),
                MenuItem::action(TOGGLE_ARCHIVE_LABEL, ToggleArchive),
                MenuItem::action(TOGGLE_RIGHT_PANEL_LABEL, ToggleRightPanel),
                MenuItem::separator(),
                MenuItem::action(terminals::TOGGLE_LABEL, terminals::ToggleTerminal),
                MenuItem::action(terminals::NEW_LABEL, terminals::NewTerminal),
            ],
            disabled: false,
        },
        Menu {
            name: "Thread".into(),
            items: vec![
                MenuItem::action(NEW_THREAD_LABEL, NewThread),
                MenuItem::separator(),
                MenuItem::action(RENAME_ITEM, RenameThread),
                MenuItem::action(ARCHIVE_THREAD_LABEL, ArchiveThread),
                MenuItem::separator(),
                MenuItem::action(DELETE_THREAD_LABEL, Delete),
            ],
            disabled: false,
        },
    ]);
    menus
}

/// The commands the palette offers after the threads, as
/// [`crate::view_model::palette_commands`] picks them from the menus.
fn palette_commands() -> Vec<(SharedString, Box<dyn Action>)> {
    let menus = app_menus().into_iter().map(|menu| {
        let items = menu
            .items
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, action, .. } => Some((name, action)),
                _ => None,
            })
            .collect::<Vec<_>>();
        (menu.name, items)
    });
    crate::view_model::palette_commands(menus, |action| action.partial_eq(&CommandPalette))
}

/// What a row of the command palette stands for: a thread to show, or a
/// command to dispatch from the workspace.
enum PaletteChoice {
    Thread(ThreadId),
    Command(Box<dyn Action>),
}

/// The item that renames a project or thread, in its menu and the
/// Thread menu.
const RENAME_ITEM: &str = "Rename";
const CANCEL_LABEL: &str = "Cancel";
/// The delete dialog's width.
const DELETE_DIALOG_WIDTH: Pixels = px(420.);
/// The sidebar's header while it shows what is archived.
const ARCHIVED_LABEL: &str = "Archived";
/// The account menu's item that opens the settings window.
const SETTINGS_ITEM: &str = "Settings…";
/// The button that tries the daemon again at once.
const RETRY_NOW_LABEL: &str = "Retry now";
const SEND_MESSAGE_LABEL: &str = "Send message";
/// The button that takes the send button's place while the thread runs.
const STOP_TURN_LABEL: &str = "Stop";
/// The queue's buttons, as Zed's queued messages have them.
const CLEAR_QUEUE_LABEL: &str = "Clear all";
const EDIT_QUEUED_LABEL: &str = "Edit queued message";
const SEND_QUEUED_NOW_LABEL: &str = "Send now";
const REMOVE_QUEUED_LABEL: &str = "Remove from queue";
/// What a queued message on its way says instead of its buttons, and what
/// a paused queue's title adds.
const SENDING_LABEL: &str = "Sending…";
const PAUSED_LABEL: &str = " · Paused";
const X_ICON: &str = "icons/x.svg";
/// A row of the queue over the composer, as the design's queued message.
const QUEUE_ROW_HEIGHT: Pixels = px(32.);
const ADD_PROJECT_LABEL: &str = "Add project";
const SIDEBAR_EMPTY: &str = "No projects or threads yet";
/// The menu item and palette command that add a project (they ask for a
/// folder, hence the ellipsis).
const ADD_PROJECT_ITEM: &str = "Add project…";
const RENAME_THREAD_LABEL: &str = "Rename thread";
const ARCHIVE_THREAD_LABEL: &str = "Archive thread";
const TOGGLE_SIDEBAR_LABEL: &str = "Toggle sidebar";
const EXPAND_SIDEBAR_LABEL: &str = "Show sidebar";
const COLLAPSE_SIDEBAR_LABEL: &str = "Collapse sidebar";
const ARCHIVED_THREADS_LABEL: &str = "Archived threads";
/// The View menu's item, and the clock's tooltip while the projects or
/// the archive are shown.
const TOGGLE_ARCHIVE_LABEL: &str = "Toggle archive";
const SHOW_ARCHIVE_LABEL: &str = "Show archive";
const HIDE_ARCHIVE_LABEL: &str = "Hide archive";
const TOGGLE_RIGHT_PANEL_LABEL: &str = "Toggle right panel";
const COMMAND_PALETTE_LABEL: &str = "Command palette";
/// What the title bar's search box says, and the palette's placeholder.
const SEARCH_LABEL: &str = "Search or run a command";
const PALETTE_THREADS: &str = "Threads";
const PALETTE_COMMANDS: &str = "Commands";
/// The palette's width and its distance from the window's top.
const PALETTE_WIDTH: Pixels = px(560.);
const PALETTE_TOP: Pixels = px(48.);
/// Icons bundled in `assets/icons` that gpui-component's own names do not
/// cover.
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
pub(super) const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
const ARCHIVE_ICON: &str = "icons/archive.svg";
const TRASH_ICON: &str = "icons/trash-2.svg";
const TERMINAL_ICON: &str = "icons/terminal.svg";
const PENCIL_ICON: &str = "icons/pencil.svg";
const SHIELD_ICON: &str = "icons/shield.svg";
const CLOCK_ICON: &str = "icons/clock.svg";
const FOLDER_PLUS_ICON: &str = "icons/folder-plus.svg";
const PANEL_LEFT_ICON: &str = "icons/panel-left.svg";
const PANEL_RIGHT_ICON: &str = "icons/panel-right.svg";
const SUBAGENTS_ICON: &str = "icons/subagents.svg";
const SEARCH_ICON: &str = "icons/search.svg";
const MENU_ICON: &str = "icons/menu.svg";
/// The title bar's hamburger button, as Zed names its own.
const APP_MENU_LABEL: &str = "Application menu";
const MAXIMIZE_ICON: &str = "icons/maximize-2.svg";
const MINIMIZE_ICON: &str = "icons/minimize-2.svg";
const ELLIPSIS_ICON: &str = "icons/ellipsis.svg";
/// The right pane's "More" button and its menu's item.
const MORE_LABEL: &str = "More";
const HIDE_PANEL_LABEL: &str = "Hide panel";
const FOLDER_ICON: &str = "icons/folder.svg";
/// The empty states, worded as Zed words its own.
const NO_PROJECTS_MESSAGE: &str = "Add a project to start threads in it";
const NO_THREADS_MESSAGE: &str = "No threads yet";
/// The new thread's heading.
const DRAFT_HEADING: &str = "What should Claude work on?";
/// The new thread's room under it (it sits a little above the middle) and
/// between its heading and the composer.
const DRAFT_BOTTOM: Pixels = px(48.);
const DRAFT_HEADING_GAP: Pixels = px(22.);
/// The width of the sidebar's empty state's column (Zed's `w_48`).
const SIDEBAR_EMPTY_WIDTH: Pixels = px(192.);
const SEND_ICON: &str = "icons/arrow-up.svg";

/// The design's widths: the sidebar 264px, the right pane 400px and no
/// wider than 540; the centre takes the rest. The sidebar may be dragged
/// between Zed's threads-sidebar limits (200 to 800).
const LEFT_WIDTH: Pixels = px(264.);
const LEFT_MIN_WIDTH: Pixels = px(200.);
const LEFT_MAX_WIDTH: Pixels = px(800.);
const RIGHT_WIDTH: Pixels = px(400.);
const RIGHT_MIN_WIDTH: Pixels = px(280.);
const RIGHT_MAX_WIDTH: Pixels = px(540.);
/// The space over the sidebar's first row, and over each later group's
/// header, as the design's.
const SIDEBAR_LIST_TOP: Pixels = px(6.);
const GROUP_GAP: Pixels = px(4.);
/// The composer's widest, and its insets: the field's 14 at the sides,
/// 10 over it and 4 under; the toolbar's 6.
const COMPOSER_MAX_WIDTH: Pixels = px(760.);
const COMPOSER_FIELD_X: Pixels = px(14.);
const COMPOSER_FIELD_TOP: Pixels = px(10.);
const COMPOSER_FIELD_BOTTOM: Pixels = px(4.);
const COMPOSER_TOOLBAR_X: Pixels = px(6.);
/// The composer's toolbar, as the design's input box has it.
const COMPOSER_TOOLBAR_HEIGHT: Pixels = px(40.);
/// How often the sidebar's ages are worked out again: often enough that
/// "now" turns into "1m" on time.
const AGE_TICKS: u64 = 30;
/// How often they are while something shown counts seconds ("Working ·
/// 24s").
const SECOND_TICK: std::time::Duration = std::time::Duration::from_secs(1);
/// The hint line under the composer.
const COMPOSER_HINT_HEIGHT: Pixels = px(20.);

/// The window's three panes over a [`WorkspaceModel`].
pub struct WorkspaceView {
    model: WorkspaceModel,
    composer: Entity<TextareaState>,
    /// The selected thread's composer: what is typed there is a message.
    message: Entity<TextareaState>,
    /// The thread the message composer's words are for, and what was typed
    /// for others and not sent.
    message_of: Option<ThreadId>,
    message_drafts: HashMap<ThreadId, InputContent>,
    /// Where the composer's open list is scrolled to, and its search
    /// waiting for typing to pause.
    suggestions_scroll: UniformListScrollHandle,
    _mention_timer: Task<()>,
    /// When Enter or Esc last came to a composer, to tell one held down.
    last_answer_key: Option<Instant>,
    /// The Changes tab's commit box (board 0).
    commit_box: git::CommitBox,
    /// The Changes tab's mode menu, while it is open.
    mode_menu: Option<gpui::WeakEntity<gpui_component::menu::PopupMenu>>,
    /// The placeholder it was last given ([`Self::sync_message_placeholder`]).
    message_placeholder: &'static str,
    /// The field in the row being renamed; one rename at a time.
    rename: Entity<InputState>,
    /// The draft's issue or base branch list, while one is open.
    start_list: Option<start_from::OpenStartList>,
    /// The composer's model picker, while it is open.
    model_picker: Option<model_picker::OpenModelPicker>,
    /// The search waiting for typing to pause; replaced on every change.
    _start_search_timer: Task<()>,
    /// The placeholder the draft's composer was last given.
    draft_placeholder: SharedString,
    /// Focused when a sidebar row is clicked, so F2 reaches the workspace.
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
    /// Where the sidebar's list is scrolled to, kept across renders.
    sidebar_scroll: VirtualListScrollHandle,
    /// Whether the sidebar's list was the archive when last drawn: when it
    /// switches, the list scrolls to the selection (or the top).
    sidebar_shows_archive: bool,
    /// Redraws now and then, so the sidebar's ages and the usage meter's
    /// countdowns stay true.
    _ticks: Task<()>,
    /// Which of the title bar's menus is open.
    menu_bar: MenuBar,
    /// The open menu's popup, built when the menu opens
    /// ([`Self::change_menu_bar`]).
    app_menu: Option<OpenAppMenu>,
    /// The sidebar's and the rest's widths, so the title bar's part over
    /// the sidebar is as wide as the sidebar.
    panes: Entity<ResizableState>,
    /// The heights of the sidebar's threads and of the open items under
    /// them, kept while those are hidden.
    sidebar_panes: Entity<ResizableState>,
    /// The conversation's list: where it is scrolled, and its rows'
    /// heights.
    conversation: ListState,
    /// The rows the list was last told of ([`Self::sync_conversation`]).
    conversation_rows: Vec<TranscriptRow>,
    /// The thread those rows are of.
    conversation_thread: Option<ThreadId>,
    /// The open subagent's conversation's list, as the conversation's.
    subagent_list: ListState,
    subagent_rows: Vec<TranscriptRow>,
    /// The subagent those rows are of.
    subagent_shown: Option<(ThreadId, String)>,
    /// The open pull request's overview, a list whose blocks differ in
    /// height; its blocks as last drawn; and which pull request they are,
    /// in which of its tabs.
    pull_request_list: ListState,
    pull_request_rows: Vec<OverviewItem>,
    pull_request_shown: Option<(u64, PullRequestTab)>,
    /// What the blocks were last laid out of: the panel's revision, and the
    /// time.
    pull_request_drawn: Option<(u64, u64)>,
    /// The comment box under it.
    pull_request_comment: pull_requests::CommentBox,
    /// The field for what is written in place, and the open detail's list.
    pull_request_editor: pull_requests::InlineEditor,
    pull_request_picker: Option<Entity<CommandState>>,
    /// The followed thread's terminals, drawn.
    terminal_views: terminals::TerminalViews,
}

/// The title bar's open menu ([`MenuBar::open`]): the popup that shows its
/// items and where they act; the popup's dismissal closes the menu.
struct OpenAppMenu {
    popup: Entity<PopupMenu>,
    /// Where focus was in the workspace (or the workspace itself) when the
    /// first menu opened; menus opened from there on act on it too, not on
    /// the popup that had focus.
    target: FocusHandle,
    _dismissed: Subscription,
}

impl EventEmitter<WorkspaceEvent> for WorkspaceView {}

impl Focusable for WorkspaceView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl WorkspaceView {
    pub fn new(mut model: WorkspaceModel, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let now = unix_now_ms();
        model.set_now(now);
        model.set_utc_offset(utc_offset_ms(now));
        let composer = composer::field(TASK_PLACEHOLDER, window, cx);
        let message = composer::field(MESSAGE_PLACEHOLDER, window, cx);
        let rename = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(
                &message,
                window,
                // Enter is the composer's own (`render_field`).
                |this, message, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => {}
                    InputEvent::Change => this.composer_changed(message, cx),
                    InputEvent::Focus | InputEvent::Blur => cx.notify(),
                },
            ),
            cx.subscribe_in(
                &composer,
                window,
                |this, composer, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } => {}
                    // The send button lights up with text to send, and the
                    // box's edge with focus.
                    InputEvent::Change => this.composer_changed(composer, cx),
                    InputEvent::Focus | InputEvent::Blur => cx.notify(),
                },
            ),
            // Enter renames; Esc, or leaving the field, cancels, so only
            // Enter sends a name.
            cx.subscribe_in(
                &rename,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => this.commit_rename(window, cx),
                    InputEvent::Blur if this.model.renaming().is_some() => {
                        this.cancel_rename(window, cx)
                    }
                    _ => {}
                },
            ),
        ];
        Self {
            model,
            composer,
            message,
            message_of: None,
            message_drafts: HashMap::new(),
            suggestions_scroll: UniformListScrollHandle::new(),
            _mention_timer: Task::ready(()),
            last_answer_key: None,
            commit_box: git::CommitBox::new(window, cx),
            mode_menu: None,
            message_placeholder: MESSAGE_PLACEHOLDER,
            rename,
            start_list: None,
            model_picker: None,
            _start_search_timer: Task::ready(()),
            draft_placeholder: TASK_PLACEHOLDER.into(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
            sidebar_scroll: VirtualListScrollHandle::new(),
            sidebar_shows_archive: false,
            menu_bar: MenuBar::default(),
            app_menu: None,
            panes: cx.new(|_| ResizableState::default()),
            sidebar_panes: cx.new(|_| ResizableState::default()),
            conversation: {
                let list = ListState::new(0, ListAlignment::Top, conversation::OVERDRAW);
                list.set_follow_mode(FollowMode::Tail);
                // "Jump to latest" shows while the list does not follow its
                // newest row: redraw when that changes.
                let view = cx.entity().downgrade();
                let mut following = true;
                list.set_scroll_handler(move |event, _window, cx| {
                    let turned = event.is_following_tail != following;
                    following = event.is_following_tail;
                    // Nor does a waiting card scroll out of sight: it then
                    // shows over the composer.
                    let _ = view.update(cx, |this, cx| {
                        if turned || this.model.approval_by_key().is_some() {
                            cx.notify();
                        }
                    });
                });
                list
            },
            conversation_rows: Vec::new(),
            conversation_thread: None,
            subagent_list: {
                let list = ListState::new(0, ListAlignment::Top, conversation::OVERDRAW);
                list.set_follow_mode(FollowMode::Tail);
                list
            },
            subagent_rows: Vec::new(),
            subagent_shown: None,
            pull_request_list: {
                let list = ListState::new(0, ListAlignment::Top, px(400.));
                let view = cx.entity().downgrade();
                list.set_scroll_handler(move |event, _window, cx| {
                    let (view, end) = (view.clone(), event.visible_range.end);
                    // The list is still scrolling while it tells.
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.close_scrolled_detail_picker(end, cx);
                        });
                    });
                });
                list
            },
            pull_request_rows: Vec::new(),
            pull_request_shown: None,
            pull_request_drawn: None,
            pull_request_comment: pull_requests::CommentBox::new(window, cx),
            pull_request_editor: pull_requests::InlineEditor::new(window, cx),
            pull_request_picker: None,
            terminal_views: terminals::TerminalViews::default(),
            _ticks: cx.spawn(async move |this, cx| {
                for second in 1_u64.. {
                    cx.background_executor().timer(SECOND_TICK).await;
                    let ticked = this.update(cx, |this, cx| {
                        if second % AGE_TICKS != 0 && !this.model.counts_seconds() {
                            return;
                        }
                        let now = unix_now_ms();
                        this.model.set_now(now);
                        this.model.set_utc_offset(utc_offset_ms(now));
                        cx.notify();
                    });
                    if ticked.is_err() {
                        break;
                    }
                }
            }),
        }
    }

    pub fn model(&self) -> &WorkspaceModel {
        &self.model
    }

    /// Show `projects` and `threads`, replacing every row. A thread this
    /// window created may be among them; it is then selected, and focused.
    pub fn show_snapshot(
        &mut self,
        projects: &[WireProject],
        threads: &[WireThread],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.show_snapshot(projects, threads);
        self.focus_opened(window, cx);
        cx.notify();
    }

    /// Replace `project`'s row, or add it last.
    pub fn upsert_project(&mut self, project: &WireProject, cx: &mut Context<Self>) {
        self.model.upsert_project(project);
        cx.notify();
    }

    /// Move `thread`'s row, new or not, to the top of its group. A thread
    /// this window created is then selected, and focused.
    pub fn upsert_thread(
        &mut self,
        thread: &WireThread,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.upsert_thread(thread);
        self.focus_opened(window, cx);
        cx.notify();
    }

    /// Focus the workspace if a thread this window created has just taken
    /// its draft's place ([`WorkspaceModel::take_opened`]): the composer
    /// that had focus is gone, and F2 and Del should reach the thread.
    fn focus_opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.take_opened().is_some() {
            window.focus(&self.focus, cx);
        }
    }

    /// The connection is up, to the daemon on `machine`; with `reset`, drop
    /// the rows (see [`WorkspaceModel::connected`]).
    pub fn connected(&mut self, reset: bool, machine: WireMachine, cx: &mut Context<Self>) {
        self.model.connected(reset);
        self.model.set_machine(machine);
        cx.notify();
    }

    pub fn set_status(&mut self, status: ConnectionStatus, cx: &mut Context<Self>) {
        if matches!(status, ConnectionStatus::Disconnected(_)) {
            self.model.transcript_mut().disconnected();
            self.model.terminals_mut().disconnected();
        }
        self.model.set_status(status);
        cx.notify();
    }

    /// Follow the selected thread's conversation if it is not followed
    /// yet; the thread to ask the daemon to follow (`None`: none), or
    /// `None` when nothing changed. See
    /// [`WorkspaceModel::follow_selected`].
    pub fn follow_selected(&mut self, cx: &mut Context<Self>) -> Option<Option<ThreadId>> {
        let followed = self.model.follow_selected();
        if followed.is_some() {
            cx.notify();
        }
        followed
    }

    /// Follow the subagent open in the subagents pane, if it is not
    /// followed yet; see [`WorkspaceModel::follow_subagent`].
    pub fn follow_subagent(&mut self) -> Option<Option<(ThreadId, String)>> {
        self.model.follow_subagent()
    }

    /// Follow the Pull requests panel's thread and open pull request, if
    /// that changed; see [`WorkspaceModel::follow_pull_requests`].
    pub fn follow_pull_requests(&mut self) -> Option<Followed> {
        self.model.follow_pull_requests()
    }

    /// Follow the open items of the project shown, if that changed; see
    /// [`WorkspaceModel::follow_open_items`].
    pub fn follow_open_items(&mut self) -> Option<Option<ProjectId>> {
        self.model.follow_open_items()
    }

    /// A project's open pull requests and issues came.
    pub fn set_open_items(
        &mut self,
        project_id: ProjectId,
        items: oneiric_protocol::open_items::WireOpenItems,
        cx: &mut Context<Self>,
    ) {
        self.model.set_open_items(project_id, items);
        cx.notify();
    }

    /// A thread's pull requests came, for the Pull requests panel.
    pub fn pull_requests(
        &mut self,
        thread_id: ThreadId,
        list: oneiric_protocol::pull_requests::WirePullRequestList,
        cx: &mut Context<Self>,
    ) {
        self.model
            .pull_request_panel_mut()
            .set_list(thread_id, list);
        cx.notify();
    }

    /// One pull request of a thread came, for the Pull requests panel.
    pub fn pull_request(
        &mut self,
        thread_id: ThreadId,
        number: u64,
        view: oneiric_protocol::pull_requests::WirePullRequestView,
        cx: &mut Context<Self>,
    ) {
        self.model
            .pull_request_panel_mut()
            .set_view(thread_id, number, view);
        cx.notify();
    }

    /// What the open pull request changes came, for its Changes tab.
    pub fn pull_request_changes(
        &mut self,
        thread_id: ThreadId,
        number: u64,
        changes: oneiric_protocol::pull_requests::WirePullRequestChanges,
        cx: &mut Context<Self>,
    ) {
        self.model
            .pull_request_panel_mut()
            .set_changes(thread_id, number, changes);
        cx.notify();
    }

    /// What became of request `id` ([`WorkspaceEvent::ActOnPullRequest`]),
    /// on pull request `key`.
    pub fn pull_request_acted(
        &mut self,
        key: PullRequestKey,
        id: u64,
        outcome: CommandOutcome,
        cx: &mut Context<Self>,
    ) {
        self.model.pull_request_panel_mut().acted(key, id, outcome);
        cx.notify();
    }

    /// What request `id` ([`WorkspaceEvent::ReadPullRequestOptions`]) can
    /// be set to, or why that is not known.
    pub fn pull_request_options(
        &mut self,
        id: u64,
        options: Result<oneiric_protocol::pull_requests::WireDetailOptions, CommandOutcome>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // An answer for a list closed since says nothing of the one open.
        let open = self.model.pull_request_panel_mut().set_options(id, options);
        if let Some(picker) = self.pull_request_picker.as_ref().filter(|_| open) {
            picker.update(cx, |picker, cx| picker.set_loading(false, window, cx));
        }
        cx.notify();
    }

    /// What the open pull request's comment box holds, for tests and
    /// automation.
    pub fn pull_request_comment_text(&self, cx: &App) -> String {
        self.pull_request_comment.text(cx)
    }

    /// The followed thread's tasks came.
    pub fn tasks(
        &mut self,
        thread_id: ThreadId,
        seq: u64,
        tasks: Vec<WireTask>,
        cx: &mut Context<Self>,
    ) {
        self.model.subagents_mut().tasks(thread_id, seq, tasks);
        cx.notify();
    }

    /// The daemon read the followed thread's git status.
    pub fn git_status(
        &mut self,
        thread_id: ThreadId,
        status: oneiric_protocol::git::WireGitStatus,
        cx: &mut Context<Self>,
    ) {
        self.model.changes_mut().set(thread_id, status);
        if self.model.changes().thread_id() == Some(thread_id) {
            for request in self.model.changes_mut().after_status() {
                self.request_changes(request, cx);
            }
        }
        cx.notify();
    }

    /// The daemon read `thread_id`'s changes from `source`.
    pub fn changes_read(
        &mut self,
        request_id: u64,
        thread_id: ThreadId,
        source: oneiric_protocol::git::WireChangesSource,
        changes: oneiric_protocol::git::WireSourceChanges,
        cx: &mut Context<Self>,
    ) {
        self.model
            .changes_mut()
            .changes_read(request_id, thread_id, &source, changes);
        cx.notify();
    }

    /// The daemon read what `thread_id`'s Changes mode menu offers.
    pub fn change_sources(
        &mut self,
        thread_id: ThreadId,
        sources: oneiric_protocol::git::WireChangeSources,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.changes_mut().sources_read(thread_id, sources);
        // The mode menu, if open, offers what just came.
        if let Some(menu) = self.mode_menu.as_ref().and_then(gpui::WeakEntity::upgrade) {
            let items = self.model.changes().mode_menu();
            let view = cx.entity().downgrade();
            menu.update(cx, |menu, cx| {
                menu.rebuild(window, cx, move |popup, window, cx| {
                    changes::fill_mode_menu(popup, items, view, window, cx)
                });
            });
        }
        cx.notify();
    }

    /// The event at `seq` changed a task of the followed thread.
    pub fn task_changed(
        &mut self,
        thread_id: ThreadId,
        seq: u64,
        task: WireTask,
        cx: &mut Context<Self>,
    ) {
        self.model
            .subagents_mut()
            .task_changed(thread_id, seq, task);
        cx.notify();
    }

    /// The open subagent's conversation came.
    pub fn subagent_transcript(
        &mut self,
        thread_id: ThreadId,
        task_id: &str,
        seq: u64,
        prompt: Option<String>,
        entries: Vec<WireEntry>,
        cx: &mut Context<Self>,
    ) {
        self.model
            .subagents_mut()
            .subagent_transcript(thread_id, task_id, seq, prompt, entries);
        cx.notify();
    }

    /// The event at `seq` changed an entry of the open subagent.
    pub fn subagent_changed(
        &mut self,
        thread_id: ThreadId,
        task_id: &str,
        seq: u64,
        entry: WireEntryAt,
        cx: &mut Context<Self>,
    ) {
        self.model
            .subagents_mut()
            .subagent_changed(thread_id, task_id, seq, entry);
        cx.notify();
    }

    /// A page of a thread's turns came (see
    /// [`crate::view_model::transcript::TranscriptModel::page`]).
    pub fn transcript_page(
        &mut self,
        thread_id: ThreadId,
        before: Option<u64>,
        seq: u64,
        turns: Vec<WireTurn>,
        earlier: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.model
            .transcript_mut()
            .page(thread_id, before, seq, turns, earlier);
        self.sync_agent_terminal(cx);
        cx.notify();
    }

    /// The event at `seq` changed a turn of a thread.
    pub fn transcript_changed(
        &mut self,
        thread_id: ThreadId,
        seq: u64,
        change: TranscriptChange,
        cx: &mut Context<Self>,
    ) {
        self.model.transcript_mut().changed(thread_id, seq, change);
        self.sync_agent_terminal(cx);
        cx.notify();
    }

    /// What a thread's agent is writing now.
    pub fn transcript_streaming(
        &mut self,
        thread_id: ThreadId,
        turn: u64,
        streaming: Option<WireStreaming>,
        cx: &mut Context<Self>,
    ) {
        self.model
            .transcript_mut()
            .streaming(thread_id, turn, streaming);
        cx.notify();
    }

    /// GitHub as the daemon last read it: each thread's pull request, for
    /// the sidebar.
    pub fn set_github(
        &mut self,
        github: &oneiric_protocol::github::WireGithub,
        cx: &mut Context<Self>,
    ) {
        self.model.set_github(github);
        cx.notify();
    }

    /// What the daemon found for the draft's pickers' search `search`, or
    /// why it found nothing.
    pub fn start_points(
        &mut self,
        search: u64,
        found: Result<StartPoints, NoStartPoints>,
        cx: &mut Context<Self>,
    ) {
        self.model.start_points(search, found);
        cx.notify();
    }

    /// The files the daemon found for search `id`, or why it found none.
    pub fn files_found(
        &mut self,
        id: u64,
        found: Result<Vec<WireFoundFile>, String>,
        cx: &mut Context<Self>,
    ) {
        self.model.composer_mut().files_found(id, found);
        cx.notify();
    }

    /// The commands and skills asked for under `id`, or why there are none.
    pub fn commands_listed(
        &mut self,
        id: u64,
        found: Result<Vec<WireSlashCommand>, String>,
        cx: &mut Context<Self>,
    ) {
        self.model.composer_mut().commands_listed(id, found);
        cx.notify();
    }

    /// Where the daemon keeps the image pasted as `id`, or why it does not:
    /// its chip then goes, and the banner says why.
    pub fn image_saved(&mut self, id: u64, saved: Result<String, String>, cx: &mut Context<Self>) {
        self.model.image_saved(id, saved);
        cx.notify();
    }

    /// The permission mode a thread with none of its own starts in: the
    /// daemon's `providers.claude.permissionMode`, as it last sent it.
    pub fn set_mode_setting(&mut self, mode: ClaudePermissionMode, cx: &mut Context<Self>) {
        self.model.set_mode_setting(mode);
        cx.notify();
    }

    /// The providers as the daemon last checked them, for the composer's
    /// model picker.
    pub fn set_providers(&mut self, providers: &[WireProviderStatus], cx: &mut Context<Self>) {
        self.model.set_providers(providers);
        cx.notify();
    }

    /// What a thread with no model of its own runs: the daemon's
    /// `providers.claude.model`, as it last sent it.
    pub fn set_model_setting(&mut self, model: Option<String>, cx: &mut Context<Self>) {
        self.model.set_model_setting(model);
        cx.notify();
    }

    /// Choose the model named `value` for the draft or the selected
    /// thread.
    fn choose_model(&mut self, value: &str, cx: &mut Context<Self>) {
        let submitted = self.model.choose_model(value);
        self.emit_submitted(submitted, cx);
    }

    /// The plan usage the daemon sent, for the status bar's meter.
    pub fn set_usage(&mut self, usage: WireUsage, cx: &mut Context<Self>) {
        self.model.set_usage(Some(usage));
        cx.notify();
    }

    pub fn composer_text(&self, cx: &gpui::App) -> String {
        self.composer.read(cx).value().to_string()
    }

    /// Put text in the composer, as if typed (for gallery fixtures).
    pub fn set_composer_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// What the selected thread's composer holds.
    pub fn message_text(&self, cx: &gpui::App) -> String {
        self.message.read(cx).value().to_string()
    }

    /// Put text in the selected thread's composer, as if typed.
    pub fn set_message_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.message
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// Show what became of submission `id`. If a new thread or a message
    /// did not go through, its text goes back into its composer (unless
    /// the user has typed there since); if a rename did not, it opens
    /// again with the name typed (unless another one is open).
    pub fn command_outcome(
        &mut self,
        id: SubmissionId,
        outcome: CommandOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composer = match self.model.message_thread(id) {
            Some(thread_id) => self.message_text_of(thread_id, cx),
            None => self.composer_text(cx),
        };
        let restore = self.model.command_outcome(id, outcome, &composer);
        self.focus_opened(window, cx);
        match restore {
            Some(Restore::Composer(text)) => self.set_composer_text(&text, window, cx),
            Some(Restore::Message(thread_id, text)) => {
                self.restore_message(thread_id, &text, window, cx);
            }
            Some(Restore::Rename(name)) => self.edit_name(&name, window, cx),
            None => {}
        }
        cx.notify();
    }

    /// Start renaming `target` in its row, with its name selected in the
    /// field.
    pub fn start_rename(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = self.model.start_rename(target) {
            self.edit_name(&name, window, cx);
        }
        cx.notify();
    }

    /// The name in the rename field as typed so far.
    pub fn rename_text(&self, cx: &gpui::App) -> String {
        self.rename.read(cx).value().to_string()
    }

    /// Put `name` in the rename field, selected, and focus it.
    fn edit_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.rename.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.select_all(window, cx);
            input.focus(window, cx);
        });
    }

    /// Send the name in the rename field, if it changed. The rename ends
    /// (unless nothing could be sent) and focus goes back to the sidebar.
    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.renaming().is_none() {
            return;
        }
        let name = self.rename_text(cx);
        if let Some((id, command)) = self.model.submit_rename(&name) {
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        if self.model.renaming().is_none() {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Stop renaming; nothing is sent.
    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.cancel_rename();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// F2: rename what is selected, if it has a name to change.
    fn rename_selected(&mut self, _: &Rename, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.model.selected_target() {
            self.start_rename(target, window, cx);
        }
    }

    /// Ask the daemon to archive `target`. Its row moves when the daemon
    /// sends it archived.
    pub fn archive(&mut self, target: Target, cx: &mut Context<Self>) {
        let submitted = self.model.submit_archive(target);
        self.emit_submitted(submitted, cx);
    }

    /// Ask the daemon to unarchive `target`, as [`Self::archive`]; a
    /// thread in an archived project comes back with its project, alone.
    pub fn unarchive(&mut self, target: Target, cx: &mut Context<Self>) {
        let submitted = self.model.submit_unarchive(target);
        self.emit_submitted(submitted, cx);
    }

    /// Choose `choice` as thread `thread_id`'s auto-resume.
    pub fn set_auto_resume(
        &mut self,
        thread_id: ThreadId,
        choice: AutoResumeChoice,
        cx: &mut Context<Self>,
    ) {
        let submitted = self.model.submit_auto_resume(thread_id, choice);
        self.emit_submitted(submitted, cx);
    }

    /// What a thread with no auto-resume of its own follows: the
    /// daemon's `providers.claude.autoResume`, as it last sent it.
    pub fn set_auto_resume_setting(&mut self, on: Option<bool>, cx: &mut Context<Self>) {
        self.model.set_auto_resume_setting(on);
        cx.notify();
    }

    /// Whether the git button asks before committing on the default
    /// branch: the daemon's `git.confirmDefaultBranchCommit`.
    pub fn set_commit_guard_setting(&mut self, on: bool, cx: &mut Context<Self>) {
        self.model.set_commit_guard_setting(on);
        cx.notify();
    }

    /// Hand submitted commands (none if they may not be sent) to whoever
    /// subscribes.
    fn emit_submitted(
        &mut self,
        submitted: impl IntoIterator<Item = (SubmissionId, WireCommand)>,
        cx: &mut Context<Self>,
    ) {
        for (id, command) in submitted {
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// Ask whether to delete `target`, saying what goes and what stays;
    /// the delete is sent only if confirmed. Focus starts on Cancel, so
    /// Enter never deletes unless the delete button has been given focus.
    ///
    /// The dialog binds Enter (on key down) to its own confirm, before a
    /// focused button acts (on key up), so the confirm does what the
    /// focused button would: delete on the delete button, cancel anywhere
    /// else.
    pub fn confirm_delete(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.model.delete_prompt(target) else {
            return;
        };
        let view = cx.entity().downgrade();
        let cancel = cx.focus_handle();
        let confirm = cx.focus_handle();
        // The builder runs again whenever the dialog layer is rebuilt; only
        // its first run takes focus.
        let initial_focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) {
                cancel.focus(window, cx);
            }
            let delete = {
                let view = view.clone();
                let prompt = prompt.clone();
                move |cx: &mut gpui::App| {
                    let _ = view.update(cx, |this, cx| this.delete(&prompt, cx));
                }
            };
            let on_enter = {
                let delete = delete.clone();
                let confirm = confirm.clone();
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                    if confirm.is_focused(window) {
                        delete(cx);
                    }
                    true
                }
            };
            let colors = cx.colors();
            dialog
                .title(
                    div()
                        .typography(TextSize::Ui, cx)
                        .font_weight(HEADING_WEIGHT)
                        .child(prompt.title.clone()),
                )
                .on_ok(on_enter)
                .w(DELETE_DIALOG_WIDTH)
                .child(
                    div()
                        .typography(TextSize::Ui, cx)
                        .text_color(colors.text_muted)
                        .child(prompt.body.clone()),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new(selector::DELETE_CANCEL)
                                .label(CANCEL_LABEL)
                                .outline()
                                .small()
                                .track_focus(&cancel)
                                .on_click(|_, window, cx| window.close_dialog(cx))
                                .tagged(Tag::new(
                                    selector::DELETE_CANCEL,
                                    Role::Button,
                                    CANCEL_LABEL,
                                )),
                        )
                        .child(
                            Button::new(selector::DELETE_CONFIRM)
                                .label(prompt.confirm.clone())
                                .danger()
                                .small()
                                .track_focus(&confirm)
                                .on_click(move |_, window, cx| {
                                    delete(cx);
                                    window.close_dialog(cx);
                                })
                                .tagged(Tag::new(
                                    selector::DELETE_CONFIRM,
                                    Role::Button,
                                    prompt.confirm.clone(),
                                )),
                        ),
                )
        });
    }

    /// Send the delete `prompt` asked about. Rows go when the daemon sends
    /// them removed.
    fn delete(&mut self, prompt: &DeletePrompt, cx: &mut Context<Self>) {
        if let Some((id, command)) = self.model.submit_delete(prompt) {
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// Thread › Archive thread, or Shift+Backspace: archive the selected
    /// thread ([`WorkspaceModel::submit_archive_selected`]).
    fn archive_selected(&mut self, _: &ArchiveThread, _: &mut Window, cx: &mut Context<Self>) {
        let submitted = self.model.submit_archive_selected();
        self.emit_submitted(submitted, cx);
    }

    /// Keep the selected thread's composer's placeholder in step with the
    /// thread: while a turn runs, what is typed is queued.
    fn sync_message_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = self.model.message_placeholder();
        if placeholder != self.message_placeholder {
            self.message_placeholder = placeholder;
            self.message.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
    }

    /// A queued message's Edit: it leaves the queue, and its text goes
    /// into the composer, focused.
    fn edit_queued(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let composer = self.message_text(cx);
        if let Some((submission, command, text)) = self.model.submit_edit_queued(id, &composer) {
            self.set_message_text(&text, window, cx);
            self.message.update(cx, |input, cx| input.focus(window, cx));
            cx.emit(WorkspaceEvent::Submit {
                id: submission,
                command,
            });
        }
        cx.notify();
    }

    /// Ctrl+. or the Stop button: stop the selected thread's turn, if it
    /// runs one.
    fn stop_turn(&mut self, _: &StopTurn, _: &mut Window, cx: &mut Context<Self>) {
        let submitted = self.model.submit_stop();
        self.emit_submitted(submitted, cx);
    }

    /// Del: delete the selected thread, after asking. A project is
    /// deleted only from its menu: while a new thread is being written the
    /// action is not available (see [`Self::render`]).
    fn delete_selected(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.model.selected_thread() {
            self.confirm_delete(Target::Thread(id), window, cx);
        }
    }

    /// Thread › Rename: rename the selected thread, never the project a new
    /// thread is being written in (F2 does that).
    fn rename_selected_thread(
        &mut self,
        _: &RenameThread,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.model.selected_thread() {
            self.start_rename(Target::Thread(id), window, cx);
        }
    }

    /// The daemon deleted the project `id`: its row goes.
    pub fn remove_project(&mut self, id: ProjectId, cx: &mut Context<Self>) {
        self.model.remove_project(id);
        cx.notify();
    }

    /// The daemon deleted the thread `id`: its row goes.
    pub fn remove_thread(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        self.model.remove_thread(id);
        self.message_drafts.remove(&id);
        cx.notify();
    }

    fn toggle_archived(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.toggle_archived();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Ask the daemon to add the folder `root` as a project. The "Add
    /// project" button picks the folder with the platform's dialog and
    /// calls this; tests and dev tools call it directly.
    pub fn add_project(&mut self, root: &str, cx: &mut Context<Self>) {
        if let Some((id, command)) = self.model.submit_create_project(root) {
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// Pick a folder with the platform's dialog and add it as a project.
    /// The folder is on this machine, which is the daemon's while the
    /// daemon serves loopback only.
    fn pick_project_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(ADD_PROJECT_LABEL.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(root) = paths
                .first()
                .map(|path| path.to_string_lossy().into_owned())
            else {
                return;
            };
            // The view may be gone by the time the dialog closes.
            let _ = this.update(cx, |this, cx| this.add_project(&root, cx));
        })
        .detach();
    }

    /// Open thread `id` ([`WorkspaceModel::open_thread`]): select it,
    /// unarchiving it first if it is in the archive.
    fn select_thread(&mut self, id: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        let submitted = self.model.open_thread(id);
        window.focus(&self.focus, cx);
        self.emit_submitted(submitted, cx);
    }

    /// Start a new thread in `group`, with the composer focused.
    fn start_draft(&mut self, group: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.model.start_draft(group);
        self.composer
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn toggle_group(&mut self, group: Group, window: &mut Window, cx: &mut Context<Self>) {
        self.model.toggle_group(group);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Emit the composer's text as a [`WorkspaceEvent::Submit`] and clear the
    /// composer; [`Self::command_outcome`] restores the text if the command
    /// then does not go through.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer_text(cx);
        if let Some((id, command)) = self.model.submit_create_thread(&text) {
            self.set_composer_text("", window, cx);
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// Emit the selected thread's composer's text as a message to it and
    /// clear the composer; [`Self::command_outcome`] restores the text if
    /// the daemon refuses it (a turn is running, say).
    fn submit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // While Claude waits for answers or a plan's approval, the
        // composer answers it (boards 25, 26 and 29).
        match self.model.pending_ask() {
            Some(PendingAsk::Question(request_id)) => {
                self.ask_next(&request_id, window, cx);
                return;
            }
            Some(PendingAsk::Plan(request_id)) => {
                if self.model.answering(&request_id) {
                    return;
                }
                let decision = plan_answer(&self.message_text(cx));
                if let Some((id, command)) = self.model.submit_approval(&request_id, decision) {
                    self.set_message_text("", window, cx);
                    cx.emit(WorkspaceEvent::Submit { id, command });
                }
                cx.notify();
                return;
            }
            None => {}
        }
        let text = self.message_text(cx);
        if let Some((id, command)) = self.model.submit_message(&text) {
            self.set_message_text("", window, cx);
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// Emit the answer to the selected thread's approval `request_id`; its
    /// card goes when the daemon's row says it no longer waits.
    fn answer_approval(
        &mut self,
        request_id: &str,
        decision: WireApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        if let Some((id, command)) = self.model.submit_approval(request_id, decision) {
            cx.emit(WorkspaceEvent::Submit { id, command });
        }
        cx.notify();
    }

    /// The window's title bar: over the sidebar (while it is shown) the
    /// search box that opens the command palette, then the app's menu (on
    /// macOS the system's menu bar has it), the title of what the centre
    /// shows (hidden while the menus' names show, as Zed's title bar hides
    /// its project), and the account.
    fn render_title_bar(&mut self, cx: &mut Context<Self>) -> TitleBar {
        let bar = self
            .render_app_menu(cx)
            .into_iter()
            .fold(TitleBar::new(), TitleBar::start)
            .end(self.render_account());
        // The menus' names take the title's room while they show.
        let bar = if self.menu_bar.is_expanded() {
            bar
        } else {
            bar.title(self.model.title())
        };
        // The sidebar's width as last laid out, which is zero on the frame
        // it comes back on (the model then remembers the width it had).
        let measured = self
            .panes
            .read(cx)
            .sizes()
            .first()
            .map_or(0., |width| width.as_f32());
        match self.model.sidebar_width(measured, LEFT_WIDTH.as_f32()) {
            Some(width) => bar.sidebar(
                px(width),
                SearchBox::new(
                    Tag::new(selector::SEARCH_BOX, Role::Button, SEARCH_LABEL),
                    Icon::empty().path(SEARCH_ICON),
                )
                .on_click(cx.listener(|this, _, window, cx| this.open_command_palette(window, cx))),
            ),
            None => bar,
        }
    }

    /// The app's menus as the title bar draws them: none on macOS, whose
    /// menu bar shows them.
    fn title_bar_menus(cx: &gpui::App) -> Vec<OwnedMenu> {
        if cfg!(target_os = "macos") {
            Vec::new()
        } else {
            cx.get_menus().unwrap_or_default()
        }
    }

    /// The app's menu in the title bar, as Zed's: a hamburger that opens
    /// the first menu while none is open; while one is, every menu's name
    /// ([`app_menu_button`]). Nothing without menus.
    fn render_app_menu(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let menus = Self::title_bar_menus(cx);
        let Some(first) = menus.first().map(|menu| menu.name.clone()) else {
            return Vec::new();
        };
        if !self.menu_bar.is_expanded() {
            let hamburger = IconButton::new(
                Tag::new(selector::APP_MENU, Role::Button, APP_MENU_LABEL),
                Icon::empty().path(MENU_ICON),
            )
            .control_size(ControlSize::Control)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.change_menu_bar(|bar| bar.open_menu(&first), window, cx);
            }));
            return vec![hamburger.into_any_element()];
        }
        let view = cx.entity().downgrade();
        menus
            .into_iter()
            .map(|menu| {
                let popup = self
                    .app_menu
                    .as_ref()
                    .filter(|_| self.menu_bar.open() == Some(menu.name.as_ref()))
                    .map(|open| open.popup.clone());
                app_menu_button(menu.name, popup, view.clone(), cx).into_any_element()
            })
            .collect()
    }

    /// Open, switch or close the title bar's menus with `change`, keeping
    /// the open menu's popup in step: built when a menu opens, so its items
    /// are greyed out as of then ([`app_menu_popup`]), and dropped when it
    /// closes. A menu that is no longer among the app's menus closes.
    fn change_menu_bar(
        &mut self,
        change: impl FnOnce(&mut MenuBar),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.menu_bar.open().map(str::to_owned);
        change(&mut self.menu_bar);
        cx.notify();
        if self.menu_bar.open() != before.as_deref() {
            self.rebuild_app_menu(window, cx);
        }
    }

    /// Build the popup of the menu that has just opened, or drop it if
    /// none is open now ([`Self::change_menu_bar`]).
    fn rebuild_app_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.app_menu.take();
        let Some(name) = self.menu_bar.open().map(str::to_owned) else {
            return;
        };
        let Some(menu) = Self::title_bar_menus(cx)
            .into_iter()
            .find(|menu| menu.name.as_ref() == name)
        else {
            self.menu_bar.close(&name);
            return;
        };
        // Where the first menu was opened from; the menus switched to
        // from there act on it too, not on the popup that had focus.
        let target = match previous {
            Some(previous) => previous.target,
            None => match window.focused(cx) {
                Some(focus) if self.focus.contains_focused(window, cx) => focus,
                _ => self.focus.clone(),
            },
        };
        let popup = app_menu_popup(menu.items, target.clone(), window, cx);
        let dismissed = cx.subscribe_in(
            &popup,
            window,
            move |this, _, _: &DismissEvent, window, cx| {
                this.change_menu_bar(|bar| bar.close(&name), window, cx);
            },
        );
        self.app_menu = Some(OpenAppMenu {
            popup,
            target,
            _dismissed: dismissed,
        });
    }

    /// The account: an avatar whose menu says who and where the daemon
    /// runs and opens the settings ([`OpenSettings`], which the app
    /// handles).
    fn render_account(&self) -> impl IntoElement {
        let account = self.model.account();
        let (label, heading) = (account.label(), account.heading());
        MenuTrigger::new(
            Tag::new(selector::ACCOUNT_BUTTON, Role::Button, label),
            TriggerFace::Avatar(account.initial.into()),
        )
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            menu.label(heading.clone())
                .separator()
                .menu(SETTINGS_ITEM, Box::new(OpenSettings))
        })
    }

    /// The status bar's button that shows the right pane's review (or
    /// hides the pane while it shows it).
    fn right_panel_toggle(&self, cx: &mut Context<Self>) -> IconButton {
        IconButton::new(
            Tag::new(
                selector::RIGHT_PANEL_TOGGLE,
                Role::Button,
                TOGGLE_RIGHT_PANEL_LABEL,
            ),
            Icon::empty().path(PANEL_RIGHT_ICON),
        )
        .control_size(ControlSize::Chip)
        .toggle_state(self.model.shows_panel(RightPanel::Review))
        .on_click(cx.listener(|this, _, _window, cx| {
            this.model.toggle_panel(RightPanel::Review);
            cx.notify();
        }))
    }

    /// The status bar's button that shows the subagents pane (or hides
    /// the pane while it shows it), with how many run.
    fn subagents_toggle(&self, cx: &mut Context<Self>) -> IconButton {
        let subagents = self.model.subagents();
        IconButton::new(
            Tag::new(
                selector::SUBAGENTS_TOGGLE,
                Role::Button,
                subagents.toggle_label(),
            ),
            Icon::empty().path(SUBAGENTS_ICON),
        )
        .control_size(ControlSize::Chip)
        .badge(subagents.badge())
        .toggle_state(self.model.shows_panel(RightPanel::Subagents))
        .on_click(cx.listener(|this, _, _window, cx| {
            this.model.toggle_panel(RightPanel::Subagents);
            cx.notify();
        }))
    }

    /// The status bar's button that shows the Pull requests panel (or
    /// hides the pane while it shows it).
    fn pull_requests_toggle(&self, cx: &mut Context<Self>) -> IconButton {
        IconButton::new(
            Tag::new(
                selector::PULL_REQUESTS_TOGGLE,
                Role::Button,
                crate::view_model::pull_request_panel::PULL_REQUESTS_LABEL,
            ),
            Icon::empty().path(pull_requests::PULL_REQUEST_ICON),
        )
        .control_size(ControlSize::Chip)
        .toggle_state(self.model.shows_panel(RightPanel::PullRequests))
        .on_click(cx.listener(|this, _, _window, cx| {
            this.model.toggle_panel(RightPanel::PullRequests);
            cx.notify();
        }))
    }

    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> Pane {
        let add_project = |id: &'static str, cx: &mut Context<Self>| {
            IconButton::new(
                Tag::new(id, Role::Button, ADD_PROJECT_LABEL),
                Icon::empty().path(FOLDER_PLUS_ICON),
            )
            .control_size(ControlSize::Chip)
            .on_click(cx.listener(|this, _, window, cx| this.pick_project_folder(window, cx)))
        };

        let body = self.model.sidebar_body();
        let list = match body {
            // As the design's first-run screen has it: the placeholder
            // alone, with no header over it.
            SidebarBody::Placeholder => EmptyState::new(NO_PROJECTS_MESSAGE)
                .size(TextSize::Meta)
                .width(SIDEBAR_EMPTY_WIDTH)
                .action(
                    ActionButton::new(Tag::new(
                        selector::EMPTY_ADD_PROJECT_BUTTON,
                        Role::Button,
                        ADD_PROJECT_LABEL,
                    ))
                    .subtle()
                    .keys(key_label(ADD_PROJECT_KEY))
                    .full_width()
                    .on_click(
                        cx.listener(|this, _, window, cx| this.pick_project_folder(window, cx)),
                    ),
                )
                .into_any_element(),
            SidebarBody::Empty => div()
                .px_3()
                .py_1p5()
                .text_color(cx.colors().color(Color::Muted))
                .child(SIDEBAR_EMPTY)
                .into_any_element(),
            SidebarBody::List => {
                // Virtualized, with each row's own height (the one the row is
                // drawn at): one line for a project, two for a thread.
                let sizes = self
                    .model
                    .entries()
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| {
                        size(
                            px(0.),
                            entry_gap(index, entry) + entry_height(entry).height(),
                        )
                    })
                    .collect::<Vec<Size<Pixels>>>();
                v_virtual_list(
                    cx.entity(),
                    "sidebar-entries",
                    std::rc::Rc::new(sizes),
                    move |this, range: std::ops::Range<usize>, _window, cx| {
                        range
                            .filter_map(|index| {
                                let entry = this.model.entries().get(index)?.clone();
                                Some(sidebar_row(index, entry, &this.rename, cx))
                            })
                            .collect::<Vec<_>>()
                    },
                )
                .track_scroll(&self.sidebar_scroll)
                .flex_1()
                .into_any_element()
            }
        };

        let collapse = IconButton::new(
            Tag::new(
                selector::SIDEBAR_COLLAPSE,
                Role::Button,
                COLLAPSE_SIDEBAR_LABEL,
            ),
            Icon::empty().path(PANEL_LEFT_ICON),
        )
        .control_size(ControlSize::Chip)
        .on_click(cx.listener(|this, _, _window, cx| this.toggle_sidebar(cx)));
        let archived = IconButton::new(
            Tag::new(
                selector::ARCHIVED_BUTTON,
                Role::Button,
                ARCHIVED_THREADS_LABEL,
            ),
            Icon::empty().path(CLOCK_ICON),
        )
        .control_size(ControlSize::Chip)
        // Nothing to show while nothing is archived (the archive closes
        // when its last row leaves).
        .disabled(!self.model.has_archived())
        .toggle_state(self.model.archived_open())
        .tooltip_with_action(
            if self.model.archived_open() {
                HIDE_ARCHIVE_LABEL
            } else {
                SHOW_ARCHIVE_LABEL
            },
            &ToggleArchive,
            KEY_CONTEXT,
        )
        .on_click(cx.listener(|this, _, window, cx| this.toggle_archived(window, cx)));

        // The archive says it is the archive; the projects need no header.
        let pane = if self.model.archived_open() {
            Pane::new().header(
                Bar::header()
                    .title(ARCHIVED_LABEL)
                    .title_color(Color::Secondary),
            )
        } else {
            Pane::new()
        };
        let list = div()
            .size_full()
            .flex()
            .flex_col()
            .pt(SIDEBAR_LIST_TOP)
            .child(list);
        let body = match self.render_open_items(cx) {
            Some(open_items) => v_resizable("sidebar-panes")
                .with_state(&self.sidebar_panes)
                .child(resizable_panel().child(list))
                .child(
                    resizable_panel()
                        .size(open_items::HEIGHT)
                        .size_range(open_items::LEAST..open_items::most(window))
                        .fixed()
                        .child(open_items),
                )
                .into_any_element(),
            None => list.into_any_element(),
        };
        pane.body(div().flex_1().min_h_0().child(body)).footer(
            StatusBar::pane()
                .start(collapse)
                .start(archived)
                .end(add_project(selector::ADD_PROJECT_FOOTER_BUTTON, cx)),
        )
    }

    fn render_center(&mut self, window: &Window, cx: &mut Context<Self>) -> Pane {
        let notice = self.model.banner().map(|banner| {
            let notice = Notice::new(
                Tag::new(
                    selector::STATUS_LINE,
                    Role::Status,
                    self.model.status_label(),
                ),
                banner.tone,
                banner.title,
                banner.detail,
            );
            let lost = matches!(self.model.status(), ConnectionStatus::Disconnected(_));
            let notice = if lost {
                notice.action(
                    ActionButton::new(Tag::new(selector::RETRY_NOW, Role::Button, RETRY_NOW_LABEL))
                        .control_size(ControlSize::Small)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(WorkspaceEvent::Reconnect))),
                )
            } else {
                notice
            };
            div().flex_none().px_5().pt_3().child(notice)
        });
        // No header: the title bar names what is shown.
        match self.model.center() {
            Center::Terminal { waiting, .. } => {
                let terminal = self.render_agent_terminal(waiting, cx);
                // It has no composer for its worktree's setup to show over.
                let setup = self
                    .model
                    .setup_steps()
                    .map(|steps| div().p_3().child(setup::setup_steps(steps, cx)));
                Pane::new()
                    .body(div().children(notice).children(setup))
                    .body(div().flex_1().min_h_0().child(terminal))
            }
            Center::Thread { .. } => Pane::new()
                .body(div().children(notice))
                .body(self.render_conversation(cx))
                .body(
                    // The design's composer, at the foot of the
                    // conversation, as wide as the draft's, with what the
                    // agent waits for an answer to over it.
                    div()
                        .flex_none()
                        .flex()
                        .justify_center()
                        .px_6()
                        .pb_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .max_w(COMPOSER_MAX_WIDTH)
                                .flex()
                                .flex_col()
                                .gap_2()
                                .children(self.render_approvals(cx))
                                // The issue the thread started from goes
                                // with its first message (ADR 0022).
                                .children(self.model.seed_note().map(|note| {
                                    div()
                                        .px_1()
                                        .truncate()
                                        .typography(TextSize::Meta, cx)
                                        .text_color(cx.colors().color(Color::Muted))
                                        .child(note)
                                }))
                                .child(self.render_composer(ComposerKind::Message, window, cx)),
                        ),
                ),
            Center::Draft {
                project,
                root,
                worktree,
            } => Pane::new()
                .body(div().children(notice))
                .body(self.render_draft(project, root, worktree, window, cx)),
        }
    }

    /// The selected thread's approval cards that the conversation does not
    /// show where they were asked (its turns have not come, or it is
    /// scrolled away from them), oldest first.
    fn render_approvals(&self, cx: &mut Context<Self>) -> Vec<Approval> {
        let list = &self.conversation;
        // Rows not laid out yet are at the end, which it follows.
        let in_view = |index: usize| match list.item_is_above_viewport(index) {
            Some(above) => !above && list.item_is_below_viewport(index) != Some(true),
            None => list.is_following_tail(),
        };
        let shown: HashSet<&str> = self
            .conversation_rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| match row {
                TranscriptRow::Approval(card) if in_view(index) => Some(card.request_id.as_str()),
                _ => None,
            })
            .collect();
        self.model
            .approvals()
            .into_iter()
            .filter(|card| !shown.contains(card.request_id.as_str()))
            .map(|card| self.approval_card(card, cx))
            .collect()
    }

    /// The card of a tool call that waits, its buttons answering it.
    fn approval_card(&self, card: ApprovalCard, cx: &mut Context<Self>) -> Approval {
        let allow = card.request_id.clone();
        let always = card.request_id.clone();
        let deny = card.request_id.clone();
        let asker = card.asker.as_ref().and_then(|asker| asker.opens.clone());
        let asked = card.request_id.clone();
        let view = cx.entity().downgrade();
        Approval::new(card)
            .on_thread(move |place, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.model.toggle_asked_thread(&asked, place);
                    cx.notify();
                });
            })
            .on_asker(cx.listener(move |this, _, _window, cx| {
                this.open_subagent(asker.as_deref(), cx);
            }))
            .on_allow(cx.listener(move |this, _, _window, cx| {
                this.answer_approval(&allow, WireApprovalDecision::Allow, cx);
            }))
            .on_always(cx.listener(move |this, _, _window, cx| {
                this.answer_approval(&always, WireApprovalDecision::AllowAlways, cx);
            }))
            .on_deny(cx.listener(move |this, _, _window, cx| {
                this.answer_approval(&deny, WireApprovalDecision::Deny, cx);
            }))
    }

    /// A new thread, as the canvas's "new thread" screen has it: a heading
    /// and where the thread will be, then the composer, together a little
    /// above the middle of the pane.
    fn render_draft(
        &mut self,
        project: String,
        root: Option<String>,
        worktree: Option<bool>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.ask_for_repository(cx);
        // Offered only where git has a repository to offer them from.
        let worktree = worktree.filter(|_| self.model.draft_has_repository());
        let colors = cx.colors();
        let place = div()
            .max_w_full()
            .flex()
            .items_center()
            .gap_1p5()
            .typography(TextSize::Meta, cx)
            .text_color(colors.color(Color::Muted))
            .child(Icon::empty().path(FOLDER_ICON).size(IconSize::XSmall.px()))
            .child(project)
            .when_some(root, |place, root| {
                place
                    .child(div().text_color(colors.separator).child("·"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .typography(TextSize::CodeSmall, cx)
                            .text_color(colors.color(Color::Secondary))
                            .child(root),
                    )
            });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .justify_center()
            .pb(DRAFT_BOTTOM)
            .child(
                div().flex().justify_center().px_6().child(
                    div()
                        .flex_1()
                        // A narrow pane squeezes it: the heading wraps.
                        .min_w_0()
                        .max_w(COMPOSER_MAX_WIDTH)
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .text_center()
                                .gap_2p5()
                                .mb(DRAFT_HEADING_GAP)
                                .child(div().typography(TextSize::Title, cx).child(DRAFT_HEADING))
                                .child(place),
                        )
                        .child(self.render_composer(ComposerKind::Draft { worktree }, window, cx)),
                ),
            )
    }

    /// The right pane: its tabs, Changes and History. Changes shows the
    /// selected thread's git status (`changes`), History its commits
    /// (`commits`); with no thread selected they say they have
    /// nothing yet, as Zed's empty panels do.
    fn render_right(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Pane {
        match self.model.right_panel() {
            RightPanel::Subagents => return self.render_subagents(cx),
            RightPanel::PullRequests => return self.render_pull_requests(window, cx),
            RightPanel::Review => {}
        }
        let open = self.model.right_tab();
        let changed = self
            .model
            .selected_thread()
            .and(self.model.changes().count())
            .filter(|count| *count > 0);
        let tabs = RightTab::ALL
            .into_iter()
            .fold(PanelTabs::new(), |tabs, tab| {
                let tabs = tabs.tab(
                    Tag::new(selector::right_tab(tab.label()), Role::Tab, tab.label()),
                    tab == open,
                    cx.listener(move |this, _, _window, cx| this.select_right_tab(tab, cx)),
                );
                match tab {
                    RightTab::Changes => tabs.count(changed.map(|count| format!("({count})"))),
                    RightTab::History => tabs,
                }
            });
        let (full_screen, more) = self.panel_buttons(cx);
        let body = match open {
            _ if self.model.selected_thread().is_none() => {
                EmptyState::new(open.placeholder()).into_any_element()
            }
            RightTab::Changes => self.render_changes(window, cx),
            RightTab::History => self.render_commits(cx),
        };
        Pane::new().body(tabs.end(full_screen).end(more)).body(body)
    }

    /// What every panel of the right pane ends its header with: the button
    /// that lets the pane fill the window (or gives the rest back) and the
    /// "More" menu.
    fn panel_buttons(&self, cx: &mut Context<Self>) -> (IconButton, AnyElement) {
        let full_screen = self.model.full_screen_toggle();
        let full_screen_icon = match full_screen {
            FullScreenToggle::Enter => MAXIMIZE_ICON,
            FullScreenToggle::Exit => MINIMIZE_ICON,
        };
        let toggle = IconButton::new(
            Tag::new(
                selector::RIGHT_PANEL_FULL_SCREEN,
                Role::Button,
                full_screen.label(),
            ),
            Icon::empty().path(full_screen_icon),
        )
        .on_click(cx.listener(|this, _, _window, cx| this.toggle_right_panel_full_screen(cx)));
        let view = cx.entity().downgrade();
        let more = MenuTrigger::new(
            Tag::new(selector::RIGHT_PANEL_MORE, Role::Button, MORE_LABEL),
            TriggerFace::Icon(Box::new(Icon::empty().path(ELLIPSIS_ICON))),
        )
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let view = view.clone();
            menu.item(
                PopupMenuItem::new(HIDE_PANEL_LABEL).on_click(move |_, _, cx| {
                    let _ = view.update(cx, |this, cx| this.toggle_right_panel(cx));
                }),
            )
        });
        (toggle, more.into_any_element())
    }

    fn toggle_right_panel_full_screen(&mut self, cx: &mut Context<Self>) {
        self.model.toggle_right_panel_full_screen();
        cx.notify();
    }

    fn select_right_tab(&mut self, tab: RightTab, cx: &mut Context<Self>) {
        self.model.select_right_tab(tab);
        cx.notify();
    }

    /// The window's status bar: while the sidebar is collapsed, the button
    /// that brings it back; what is wrong, in its tone, when anything is;
    /// the Claude usage meter, while there is usage to show; at its end the
    /// terminal's button, then, after a line, the right pane's. The meter's
    /// countdowns stay true because the view hands the model the time
    /// every [`AGE_TICK`].
    fn render_status_bar(&self, cx: &mut Context<Self>) -> StatusBar {
        let expand = (!self.model.sidebar_open()).then(|| {
            IconButton::new(
                Tag::new(selector::SIDEBAR_TOGGLE, Role::Button, EXPAND_SIDEBAR_LABEL),
                Icon::empty().path(PANEL_LEFT_ICON),
            )
            .control_size(ControlSize::Chip)
            .on_click(cx.listener(|this, _, _window, cx| this.toggle_sidebar(cx)))
        });
        let problem = self.model.banner().map(|banner| {
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap_1p5()
                .text_color(cx.colors().tone(banner.tone))
                .child(Dot::new(banner.tone))
                .child(div().min_w_0().truncate().child(banner.title))
        });
        let bar = StatusBar::window().start(
            div()
                .flex()
                .items_center()
                .gap_2()
                .children(expand)
                .children(problem),
        );
        let bar = match self.model.usage_meter() {
            Some(meter) => bar.end(UsageIndicator::new(meter)),
            None => bar,
        };
        let bar = match self.terminal_toggle(cx) {
            Some(toggle) => bar.end(toggle).end_divider(cx),
            None => bar,
        };
        bar.end(self.subagents_toggle(cx))
            .end(self.pull_requests_toggle(cx))
            .end(self.right_panel_toggle(cx))
    }

    /// Open the command palette over the window: the threads not archived
    /// (choosing one shows it), then the commands the menus have (choosing
    /// one closes the palette and dispatches its action from the
    /// workspace, as a menu would).
    pub fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let threads = self.model.palette_threads();
        // Only what the workspace, which a command is dispatched from,
        // would handle now (no Delete without a thread selected).
        let commands = palette_commands()
            .into_iter()
            .filter(|(_, action)| window.is_action_available_in(action.as_ref(), &self.focus, cx))
            .collect::<Vec<_>>();
        let state = cx.new(|cx| CommandState::new(window, cx));
        state.update(cx, |state, cx| state.focus(window, cx));
        let view = cx.entity().downgrade();
        let focus = self.focus.clone();
        window.open_dialog(cx, move |dialog, _window, _cx| {
            let thread_items = threads.iter().map(|thread| {
                CommandItem::new()
                    .label(thread.title.clone())
                    .keywords([thread.project.clone()])
            });
            let command_items = commands
                .iter()
                .map(|(label, _)| CommandItem::new().label(label.clone()));
            // What each row stands for, by the palette's section and row.
            let choices: Vec<Vec<PaletteChoice>> = vec![
                threads
                    .iter()
                    .map(|thread| PaletteChoice::Thread(thread.id))
                    .collect(),
                commands
                    .iter()
                    .map(|(_, action)| PaletteChoice::Command(action.boxed_clone()))
                    .collect(),
            ];
            let on_confirm = {
                let view = view.clone();
                let focus = focus.clone();
                move |path: gpui_component::IndexPath, window: &mut Window, cx: &mut gpui::App| {
                    window.close_dialog(cx);
                    match choices
                        .get(path.section)
                        .and_then(|rows| rows.get(path.row))
                    {
                        Some(PaletteChoice::Thread(id)) => {
                            let id = *id;
                            let _ = view.update(cx, |this, cx| this.select_thread(id, window, cx));
                        }
                        Some(PaletteChoice::Command(action)) => {
                            window.focus(&focus, cx);
                            window.dispatch_action(action.boxed_clone(), cx);
                        }
                        None => {}
                    }
                }
            };
            dialog
                .w(PALETTE_WIDTH)
                .margin_top(PALETTE_TOP)
                .close_button(false)
                .p_0()
                .child(
                    Command::new(&state)
                        .group(
                            CommandGroup::new()
                                .label(PALETTE_THREADS)
                                .items(thread_items),
                        )
                        .group(
                            CommandGroup::new()
                                .label(PALETTE_COMMANDS)
                                .items(command_items),
                        )
                        .placeholder(SEARCH_LABEL)
                        .bordered(false)
                        .on_confirm(on_confirm)
                        .on_cancel(|window, cx| window.close_dialog(cx)),
                )
        });
    }

    /// Ctrl+K, or View › Command palette.
    fn command_palette(&mut self, _: &CommandPalette, window: &mut Window, cx: &mut Context<Self>) {
        self.open_command_palette(window, cx);
    }

    /// Start a new thread where the selection is.
    fn new_thread(&mut self, _: &NewThread, window: &mut Window, cx: &mut Context<Self>) {
        let group = self.model.current_group();
        self.start_draft(group, window, cx);
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.model.toggle_sidebar();
        cx.notify();
    }

    fn toggle_right_panel(&mut self, cx: &mut Context<Self>) {
        self.model.toggle_right_panel();
        cx.notify();
    }

    /// The selected thread's queue, at the top of its composer's box, as
    /// the design draws a queued message there and Zed lists them over its
    /// message editor: a title ("2 Queued Messages", "· Paused" while it
    /// waits for the user) with Clear all, then each message on a row with
    /// Edit, Send now and Remove, or "Sending…" once it is on its way.
    fn render_queue(&self, queue: QueueList, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.colors();
        let row = || {
            div()
                .h(QUEUE_ROW_HEIGHT)
                .pl(COMPOSER_FIELD_X)
                .pr(COMPOSER_TOOLBAR_X)
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(colors.border_variant)
                .typography(TextSize::Meta, cx)
        };
        let title = if queue.paused {
            format!("{}{PAUSED_LABEL}", queue.title)
        } else {
            queue.title.clone()
        };
        let header = row()
            .child(
                Icon::empty()
                    .path(CLOCK_ICON)
                    .size(IconSize::XSmall.px())
                    .text_color(colors.color(Color::Placeholder)),
            )
            .child(
                div()
                    .flex_1()
                    .text_color(colors.color(Color::Muted))
                    .child(title),
            )
            .child(
                ActionButton::new(Tag::new(
                    selector::CLEAR_QUEUE_BUTTON,
                    Role::Button,
                    CLEAR_QUEUE_LABEL,
                ))
                .subtle()
                .control_size(ControlSize::Chip)
                .on_click(cx.listener(|this, _, _, cx| {
                    let submitted = this.model.submit_clear_queue();
                    this.emit_submitted(submitted, cx);
                })),
            );
        let entries = queue.entries.into_iter().map(|entry| {
            let id = entry.id;
            let button = |selector: String, label: &'static str, icon: &'static str| {
                IconButton::new(
                    Tag::new(selector, Role::Button, label),
                    Icon::empty().path(icon),
                )
                .control_size(ControlSize::Chip)
                .icon_size(IconSize::XSmall)
            };
            let actions = if entry.sending {
                div()
                    .flex_none()
                    .px_1()
                    .text_color(colors.color(Color::Muted))
                    .child(SENDING_LABEL)
                    .into_any_element()
            } else {
                div()
                    .flex_none()
                    .flex()
                    .gap_0p5()
                    .child(
                        button(selector::edit_queued(id), EDIT_QUEUED_LABEL, PENCIL_ICON).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.edit_queued(id, window, cx)
                            }),
                        ),
                    )
                    .child(
                        button(
                            selector::send_queued_now(id),
                            SEND_QUEUED_NOW_LABEL,
                            SEND_ICON,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let submitted = this.model.submit_send_queued_now(id);
                            this.emit_submitted(submitted, cx);
                        })),
                    )
                    .child(
                        button(selector::remove_queued(id), REMOVE_QUEUED_LABEL, X_ICON).on_click(
                            cx.listener(move |this, _, _, cx| {
                                let submitted = this.model.submit_remove_queued(id);
                                this.emit_submitted(submitted, cx);
                            }),
                        ),
                    )
                    .into_any_element()
            };
            row()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(colors.color(Color::Secondary))
                        .child(entry.text.replace('\n', " ")),
                )
                .child(actions)
                .tagged(Tag::new(
                    selector::queued_message(id),
                    Role::ListItem,
                    entry.text,
                ))
        });
        div()
            .flex()
            .flex_col()
            .child(header)
            .children(entries)
            .tagged(Tag::new(selector::QUEUE_LIST, Role::List, queue.title))
    }
}

/// How tall a sidebar row is drawn, and measured by the virtual list: two
/// lines for a thread ([`SidebarEntry::is_two_line`]), one otherwise.
fn entry_height(entry: &SidebarEntry) -> RowHeight {
    if entry.is_two_line() {
        RowHeight::Thread
    } else {
        RowHeight::Row
    }
}

/// The space over a sidebar row: a group's header stands a little apart
/// from the threads over it; the first row, `index` 0, has none over it.
fn entry_gap(index: usize, entry: &SidebarEntry) -> Pixels {
    match entry {
        SidebarEntry::Group { .. } if index > 0 => GROUP_GAP,
        _ => px(0.),
    }
}

/// One sidebar row: "No threads yet" under a project with none, a project
/// (its folder, unless it is "No project", then its name, its chevron after
/// the name on hover; click to show or hide its threads; `+`, always shown,
/// to start a thread in it unless it is archived), a thread (click to show
/// it, unarchiving it first if it is in the archive; on hover, buttons that
/// rename and archive it, or, in the archive, one that deletes it). A project or thread renames
/// and archives (or unarchives) from its context menu, and while it is
/// being renamed shows the `rename` field in its label's place.
fn sidebar_row(
    index: usize,
    entry: SidebarEntry,
    rename: &Entity<InputState>,
    cx: &mut Context<WorkspaceView>,
) -> AnyElement {
    let view = cx.entity().downgrade();
    let height = entry_height(&entry);
    let gap = entry_gap(index, &entry);
    let row = match entry {
        SidebarEntry::NoThreads { group } => {
            return PlaceholderRow::new(Tag::new(
                selector::no_threads(group),
                Role::ListItem,
                NO_THREADS_MESSAGE,
            ))
            .into_any_element();
        }
        SidebarEntry::Group {
            group,
            name,
            thread_count,
            new_thread_label,
            collapsed,
            drafting,
            renaming,
            archived,
        } => {
            let new_thread = IconButton::new(
                Tag::new(
                    selector::new_thread_in(group),
                    Role::Button,
                    new_thread_label,
                ),
                IconName::Plus,
            )
            .on_click(cx.listener(move |this, _, window, cx| this.start_draft(group, window, cx)));
            let row = ListRow::new(Tag::new(selector::group_row(group), Role::ListItem, &name))
                .height(height)
                // A project's folder; "No project" is no folder, but its
                // name lines up with theirs.
                .map(|row| match group.project_id() {
                    Some(_) => row.marker(
                        Icon::empty()
                            .path(FOLDER_ICON)
                            .size(IconSize::XSmall.px())
                            .text_color(cx.colors().color(Color::Muted)),
                    ),
                    None => row.marker_column(),
                })
                .disclosure(chevron(collapsed))
                .emphasis()
                .meta(thread_count.to_string())
                // An archived project takes no new threads.
                .map(|row| {
                    if archived {
                        row.reserve_end()
                    } else {
                        row.end(new_thread)
                    }
                })
                .selected(drafting)
                .when(renaming, |row| row.editor(rename_field(rename, &name, cx)))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.toggle_group(group, window, cx)),
                );
            // "No project" is not a project: nothing to rename or archive.
            match group.project_id() {
                Some(id) => row.context_menu(row_menu(
                    view,
                    RowMenu {
                        target: Target::Project(id),
                        selected: drafting,
                        archived,
                    },
                )),
                None => row,
            }
        }
        SidebarEntry::Thread {
            id,
            title,
            agent,
            terminal,
            age,
            status,
            selected,
            renaming,
            archived,
            meta,
        } => {
            // When it was created, what it is doing (in its tone), then,
            // for an archived thread listed on its own, where it was.
            let separator = cx.colors().separator;
            let detail = div()
                .flex()
                .gap_1p5()
                .child(age)
                .when_some(status, |detail, status| {
                    detail.child(div().text_color(separator).child("·")).child(
                        div()
                            .text_color(cx.colors().tone(status.tone))
                            .child(status.label),
                    )
                })
                .when_some(meta, |detail, meta| {
                    detail
                        .child(div().text_color(cx.colors().separator).child("·"))
                        .child(meta)
                });
            let target = Target::Thread(id);
            // On hover: rename and archive, or, in the archive, delete
            // (which asks first), as Zed's history offers.
            let mut actions = Vec::new();
            if renaming {
                // The field takes the row; no buttons over it.
            } else if archived {
                actions.push(
                    IconButton::new(
                        Tag::new(
                            selector::delete_thread(id),
                            Role::Button,
                            DELETE_THREAD_LABEL,
                        ),
                        Icon::empty().path(TRASH_ICON),
                    )
                    .control_size(ControlSize::Chip)
                    .icon_size(IconSize::XSmall)
                    // Delete's key acts on the selected thread, as Zed's
                    // tooltip for its trash button says.
                    .tooltip_with_action(DELETE_THREAD_LABEL, &Delete, KEY_CONTEXT)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.confirm_delete(target, window, cx)
                    })),
                );
            } else {
                let rename_button = IconButton::new(
                    Tag::new(
                        selector::rename_thread(id),
                        Role::Button,
                        RENAME_THREAD_LABEL,
                    ),
                    Icon::empty().path(PENCIL_ICON),
                )
                .control_size(ControlSize::Chip)
                .icon_size(IconSize::XSmall)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.start_rename(target, window, cx)),
                );
                let archive_button = IconButton::new(
                    Tag::new(
                        selector::archive_thread(id),
                        Role::Button,
                        ARCHIVE_THREAD_LABEL,
                    ),
                    Icon::empty().path(ARCHIVE_ICON),
                )
                .control_size(ControlSize::Chip)
                .icon_size(IconSize::XSmall)
                .on_click(cx.listener(move |this, _, _window, cx| this.archive(target, cx)));
                actions.extend([rename_button, archive_button]);
            }
            ListRow::new(Tag::new(selector::thread_row(id), Role::ListItem, &title))
                .height(height)
                .nested()
                .map(|row| match terminal {
                    true => row.marker(
                        Icon::empty()
                            .path(TERMINAL_ICON)
                            .size(IconSize::Small.px())
                            .text_color(cx.colors().color(Color::Muted)),
                    ),
                    false => row.marker(AgentMark::new(agent)),
                })
                .detail(detail)
                .selected(selected)
                .map(|row| actions.into_iter().fold(row, ListRow::end_on_hover))
                .when(renaming, |row| row.editor(rename_field(rename, &title, cx)))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.select_thread(id, window, cx)),
                )
                .context_menu(row_menu(
                    view,
                    RowMenu {
                        target,
                        selected,
                        archived,
                    },
                ))
        }
    };
    div().pt(gap).child(row).into_any_element()
}

/// One of the app's menus by name, in the title bar while a menu is open:
/// a button whose `popup` shows while the menu is open (it is then given
/// focus). Pressing the button opens or closes the menu; while another
/// menu is open, pointing at it opens it instead ([`MenuBar::hover`]).
fn app_menu_button(
    name: SharedString,
    popup: Option<Entity<PopupMenu>>,
    view: WeakEntity<WorkspaceView>,
    cx: &gpui::App,
) -> impl IntoElement {
    let tag = Tag::new(selector::menu(&name), Role::Button, name.clone());
    let trigger = MenuTrigger::new(tag, TriggerFace::Label).on_hover({
        let view = view.clone();
        let name = name.clone();
        move |hovered, window, cx| {
            if *hovered {
                let _ = view.update(cx, |this, cx| {
                    this.change_menu_bar(|bar| bar.hover(&name), window, cx);
                });
            }
        }
    });
    let focus = popup.as_ref().map(|popup| popup.focus_handle(cx));
    Popover::new(SharedString::from(format!("app-menu-{name}")))
        .appearance(false)
        .overlay_closable(false)
        .anchor(Anchor::TopLeft)
        .open(popup.is_some())
        .on_open_change(move |open, window, cx| {
            let _ = view.update(cx, |this, cx| {
                this.change_menu_bar(
                    |bar| {
                        if *open {
                            bar.open_menu(&name);
                        } else {
                            bar.close(&name);
                        }
                    },
                    window,
                    cx,
                );
            });
        })
        .when_some(focus, |popover, focus| popover.track_focus(&focus))
        .when_some(popup, |popover, popup| {
            popover.content(move |_, _, _| popup.clone())
        })
        .trigger(trigger)
}

/// The popup of one of the app's menus. Its items act on `target`, where
/// focus was in the workspace (so Edit's reach the field being typed in) or
/// the workspace itself, and are greyed out where nothing would handle
/// them there (Thread › Delete thread… while a new thread is being
/// written), as macOS's menu bar does by itself.
fn app_menu_popup(
    items: Vec<OwnedMenuItem>,
    target: FocusHandle,
    window: &mut Window,
    cx: &mut gpui::App,
) -> Entity<PopupMenu> {
    PopupMenu::build(window, cx, move |popup, window, cx| {
        items.iter().fold(
            popup.action_context(target.clone()),
            |popup, item| match item {
                OwnedMenuItem::Separator => popup.separator(),
                OwnedMenuItem::Action { name, action, .. } => popup.menu_with_disabled(
                    name.clone(),
                    action.boxed_clone(),
                    !window.is_action_available_in(action.as_ref(), &target, cx),
                ),
                OwnedMenuItem::Submenu(_) | OwnedMenuItem::SystemMenu(_) => popup,
            },
        )
    })
}

/// A collapsible row's chevron: right while what it heads is hidden, down
/// while it is shown.
fn chevron(collapsed: bool) -> Icon {
    Icon::empty().path(if collapsed {
        CHEVRON_RIGHT_ICON
    } else {
        CHEVRON_DOWN_ICON
    })
}

/// The field that edits `name` in its row: borderless, in the row's own
/// text size and one line tall, so the name stays where it was and a
/// thread's second line stays under it.
fn rename_field(rename: &Entity<InputState>, name: &str, cx: &gpui::App) -> impl IntoElement {
    Input::new(rename)
        .appearance(false)
        // XSmall is gpui-component's one-line field: a line tall, no
        // padding over or under it.
        .xsmall()
        .px_0()
        .typography(TextSize::Ui, cx)
        .tagged(Tag::new(
            selector::RENAME_INPUT,
            Role::TextInput,
            format!("Rename {name}"),
        ))
}

/// A thread's auto-resume choices (the design canvas's boards 37 and 38):
/// a heading, then each choice with what it means under it, the thread's
/// own checked; choosing one sends it. Read when the menu opens, so it is
/// as the thread's row is then.
pub(crate) fn auto_resume_menu(
    menu: PopupMenu,
    view: WeakEntity<WorkspaceView>,
    thread_id: ThreadId,
    cx: &App,
) -> PopupMenu {
    let options = view
        .upgrade()
        .map(|view| view.read(cx).model.auto_resume_options(thread_id))
        .unwrap_or_default();
    auto_resume_items(menu, options, move |choice, cx| {
        let _ = view.update(cx, |this, cx| this.set_auto_resume(thread_id, choice, cx));
    })
}

/// `options` as menu items, `choose` called with the one chosen.
fn auto_resume_items(
    menu: PopupMenu,
    options: Vec<AutoResumeOption>,
    choose: impl Fn(AutoResumeChoice, &mut App) + Clone + 'static,
) -> PopupMenu {
    let mut menu = menu
        .label(AUTO_RESUME_HEADING)
        .check_side(gpui_component::Side::Right)
        .min_w(px(280.));
    for option in options {
        let choose = choose.clone();
        let choice = option.choice;
        let item = described_item(option.title, Some(option.description.into()))
            .checked(option.checked)
            .on_click(move |_, _, cx| choose(choice, cx));
        menu = menu.item(item);
    }
    menu
}

/// A line where a searchable list's rows would be, or under them.
fn note(text: SharedString, cx: &App) -> impl IntoElement + use<> {
    div()
        .w_full()
        .px_3()
        .py_2()
        .typography(TextSize::Meta, cx)
        .text_color(cx.colors().color(Color::Muted))
        .child(text)
}

/// A menu item of `title` with what it means under it, muted.
fn described_item(
    title: impl Into<SharedString>,
    description: Option<SharedString>,
) -> PopupMenuItem {
    let title = title.into();
    let shown = title.clone();
    PopupMenuItem::element(move |_, cx| {
        let colors = cx.colors();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .py_0p5()
            .child(div().typography(TextSize::Ui, cx).child(shown.clone()))
            .children(description.clone().map(|description| {
                div()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Muted))
                    .child(description)
            }))
    })
    .accessibility_label(title)
}

/// The auto-resume menu drawn open, for the gallery
/// (`just gallery auto-resume-menu`): a thread following the setting,
/// which is on.
pub fn auto_resume_preview(window: &mut Window, cx: &mut App) -> AnyElement {
    let options = auto_resume::options(None, Some(true));
    let menu = PopupMenu::build(window, cx, move |menu, _, _| {
        auto_resume_items(menu, options, |_, _| {})
    });
    let background = cx.colors().background;
    div()
        .size_full()
        .p_5()
        .bg(background)
        .child(div().w(px(320.)).child(menu))
        .into_any_element()
}

/// A project's or thread's context menu ([`RowMenu`]): Rename, then
/// Archive or Unarchive, then, last and in the error colour, Delete…,
/// which asks first. The view may be gone by the time the menu is used, so
/// each item checks.
fn row_menu(
    view: WeakEntity<WorkspaceView>,
    row: RowMenu,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, window, cx| {
        let RowMenu {
            target, archived, ..
        } = row;
        let rename = view.clone();
        let archive = view.clone();
        let auto_resume = view.clone();
        let delete = view.clone();
        let menu = menu
            .item(
                PopupMenuItem::new(RENAME_ITEM)
                    .when(row.shows_rename_key(), |item| item.action(Box::new(Rename)))
                    .on_click(move |_, window, cx| {
                        let _ = rename.update(cx, |this, cx| this.start_rename(target, window, cx));
                    }),
            )
            .item(
                PopupMenuItem::new(row.archive_label()).on_click(move |_, _, cx| {
                    let _ = archive.update(cx, |this, cx| {
                        if archived {
                            this.unarchive(target, cx);
                        } else {
                            this.archive(target, cx);
                        }
                    });
                }),
            );
        // A thread's own auto-resume, while it is not archived.
        let menu = match target {
            Target::Thread(thread_id) if !archived => {
                menu.separator()
                    .submenu(AUTO_RESUME_LABEL, window, cx, move |menu, _, cx| {
                        auto_resume_menu(menu, auto_resume.clone(), thread_id, cx)
                    })
            }
            _ => menu,
        };
        menu.separator().item(
            PopupMenuItem::new(row.delete_label())
                .when(row.shows_delete_key(), |item| item.action(Box::new(Delete)))
                .danger()
                .on_click(move |_, window, cx| {
                    let _ = delete.update(cx, |this, cx| this.confirm_delete(target, window, cx));
                }),
        )
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_message_draft(window, cx);
        self.sync_message_placeholder(window, cx);
        self.sync_start_pickers(window, cx);
        self.sync_model_picker();
        // The projects and the archive share the list: one does not keep
        // where the other was scrolled to.
        if self.model.archived_open() != self.sidebar_shows_archive {
            self.sidebar_shows_archive = self.model.archived_open();
            let selected = self
                .model
                .entries()
                .iter()
                .position(|entry| matches!(entry, SidebarEntry::Thread { selected: true, .. }));
            self.sidebar_scroll
                .scroll_to_item(selected.unwrap_or(0), gpui::ScrollStrategy::Top);
        }
        // The centre and the right pane, over the status bar; in full
        // screen, the right pane alone.
        let full_screen = self.model.right_panel_full_screen();
        let main = if full_screen {
            self.render_right(window, cx).into_any_element()
        } else {
            let centre = self.render_center(window, cx).into_any_element();
            let centre = self.with_terminals(centre, window, cx);
            h_resizable("workspace-main")
                .child(
                    resizable_panel().child(
                        // Files dropped anywhere on it are attached.
                        div()
                            .size_full()
                            .drag_over::<ExternalPaths>(|style, _, _, cx| {
                                style.bg(cx.colors().ghost_element_hover)
                            })
                            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                                this.attach_paths(paths, cx);
                            }))
                            .child(centre),
                    ),
                )
                .child(
                    resizable_panel()
                        .size(RIGHT_WIDTH)
                        .size_range(RIGHT_MIN_WIDTH..RIGHT_MAX_WIDTH)
                        .fixed()
                        .visible(self.model.right_panel_open())
                        .child(self.render_right(window, cx)),
                )
                .into_any_element()
        };
        let main = div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(main))
            .child(self.render_status_bar(cx));
        let panes = h_resizable("workspace")
            .with_state(&self.panes)
            .child(
                resizable_panel()
                    .size(LEFT_WIDTH)
                    .size_range(LEFT_MIN_WIDTH..LEFT_MAX_WIDTH)
                    .fixed()
                    .visible(self.model.sidebar_shown())
                    .child(self.render_sidebar(window, cx)),
            )
            .child(resizable_panel().child(main));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.colors().window_background)
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            // The waiting card's keys, while no field or button has focus.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if !this.focus.is_focused(window)
                    || event.is_held
                    || event.keystroke.modifiers.modified()
                {
                    return;
                }
                let decision = match event.keystroke.key.as_str() {
                    "enter" => WireApprovalDecision::Allow,
                    "escape" => WireApprovalDecision::Deny,
                    _ => return,
                };
                if this.answer_by_key(decision, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(Self::rename_selected))
            // Thread › Rename and Delete act on a thread alone, so they are
            // available (and the menus enable them) only while one is
            // selected.
            .when(self.model.selected_thread().is_some(), |workspace| {
                workspace
                    .on_action(cx.listener(Self::rename_selected_thread))
                    .on_action(cx.listener(Self::archive_selected))
                    .on_action(cx.listener(Self::delete_selected))
                    .on_action(cx.listener(Self::stop_turn))
                    .on_action(cx.listener(Self::toggle_terminal))
                    .on_action(cx.listener(Self::new_terminal))
            })
            .on_action(cx.listener(Self::new_thread))
            .on_action(cx.listener(Self::command_palette))
            .on_action(
                cx.listener(|this, _: &AddProject, window, cx| {
                    this.pick_project_folder(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleArchive, window, cx| this.toggle_archived(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleRightPanel, _, cx| this.toggle_right_panel(cx)))
            // Esc in the rename field (which lets it through) cancels.
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                if this.model.renaming().is_some() {
                    this.cancel_rename(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(self.render_title_bar(cx))
            .child(div().flex_1().min_h_0().child(panes))
    }
}
