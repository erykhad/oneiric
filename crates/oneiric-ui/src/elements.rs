//! Named, actionable elements: what assistive technology, tests and dev
//! tools know them by.
//!
//! Every element a user (or an agent) can act on gets a [`Tag`]: its
//! selector, an AccessKit [`Role`] and a label. [`Accessible::tagged`] is the
//! one place that applies it:
//!
//! - on the element itself, through GPUI's accessibility API: the selector
//!   becomes the accessibility id (UIA `AutomationId` on Windows,
//!   `AXIdentifier` on macOS), plus the role and the label. Divs also get
//!   the selector as their element id, which GPUI needs to expose them;
//! - on a plain wrapper `div`, which sets GPUI's `debug_selector` (tests find
//!   the element with `VisualTestContext::debug_bounds(selector)`) and, only
//!   if a [`LayoutObserver`] is installed, reports where the element was laid
//!   out on every frame.
//!
//! The observer exists only for bounds: GPUI keeps debug bounds private to
//! its test contexts and builds the accessibility tree only while assistive
//! technology is connected, so the desktop app's automation surface (dev
//! builds only, in `oneiric-automation`) installs one to resolve a selector to
//! a point it can click. The shipped app installs none, and then tagging and
//! [`frame_root`] attach nothing: no per-frame work, no recording.
//!
//! The root view builds its root element with [`frame_root`], which tells
//! the observer when a frame starts and when every element in it has been
//! laid out.

use std::sync::OnceLock;

use gpui::{
    App, Bounds, Div, IntoElement, ParentElement, Pixels, Role, SharedString, Stateful, Window,
    div, prelude::*,
};
use gpui_component::button::Button;
use gpui_component::input::{Input, Textarea};

/// Selectors of the workspace's and the settings window's elements. Threads
/// are `thread-row-<id>`; a project's header is `project-row-<id>` and its
/// new-thread button `new-thread-in-project-<id>`; the group of threads in
/// no project uses `none` for the id. A setting's options are
/// `settings-choice-<key>-<value>`, its Reset `settings-reset-<key>` and
/// its override note `settings-overridden-<key>`; sections are
/// `settings-section-<id>`.
pub mod selector {
    use oneiric_protocol::ThreadId;
    use oneiric_protocol::open_items::WireOpenItemKind;

    use crate::view_model::Group;

    pub const COMPOSER_INPUT: &str = "composer-input";
    pub const NEW_THREAD_BUTTON: &str = "new-thread-button";
    /// The selected thread's composer, and the button that sends it.
    pub const MESSAGE_INPUT: &str = "message-input";
    pub const SEND_MESSAGE_BUTTON: &str = "send-message-button";
    /// What takes the send button's place while the thread runs a turn.
    pub const STOP_TURN_BUTTON: &str = "stop-turn-button";
    /// The composer's buttons that attach files, mention one and list
    /// commands, the list open over it, and the context's ring.
    pub const ATTACH_BUTTON: &str = "attach-button";
    pub const MENTION_BUTTON: &str = "mention-button";
    pub const COMMANDS_BUTTON: &str = "commands-button";
    pub const SUGGESTIONS: &str = "composer-suggestions";
    pub const CONTEXT_METER: &str = "context-meter";
    /// The banner's button that tries the daemon again.
    pub const RETRY_NOW: &str = "retry-now";
    /// The composer's pickers: the permission mode, the model, and for a draft in a project the
    /// issue it starts from, where it works (its checkout or a new
    /// worktree) and its new branch's base (ADR 0022).
    pub const MODE_PICKER: &str = "mode-picker";
    pub const MODEL_PICKER: &str = "model-picker";
    /// The open model picker's column of providers.
    pub const MODEL_PROVIDERS: &str = "model-providers";
    pub const DRAFT_ISSUE: &str = "draft-issue";
    pub const DRAFT_PLACE: &str = "draft-place";
    pub const DRAFT_BASE: &str = "draft-base";
    /// The selected thread's worktree, at the end of its composer's hint.
    pub const WORKTREE_HINT: &str = "worktree-hint";
    pub const STATUS_LINE: &str = "status-line";
    /// The sidebar's empty state's button, on the first run: the same
    /// action as [`ADD_PROJECT_FOOTER_BUTTON`].
    pub const EMPTY_ADD_PROJECT_BUTTON: &str = "empty-add-project-button";
    /// The sidebar's foot's button that adds a project.
    pub const ADD_PROJECT_FOOTER_BUTTON: &str = "add-project-footer-button";
    /// Brings the collapsed sidebar back, at the start of the status bar.
    pub const SIDEBAR_TOGGLE: &str = "sidebar-toggle";
    /// Collapses the left sidebar, from its footer.
    pub const SIDEBAR_COLLAPSE: &str = "sidebar-collapse";
    /// Shows what is archived in the sidebar in place of the projects, or
    /// the projects again, from the sidebar's footer.
    pub const ARCHIVED_BUTTON: &str = "archived-button";
    /// The Claude usage meter, at the end of the status bar.
    pub const USAGE_METER: &str = "usage-meter";
    /// Shows or hides the right pane, at the end of the status bar.
    pub const RIGHT_PANEL_TOGGLE: &str = "right-panel-toggle";
    /// The right pane's full-screen button and its "More" menu, after its
    /// tabs.
    pub const RIGHT_PANEL_FULL_SCREEN: &str = "right-panel-full-screen";
    pub const RIGHT_PANEL_MORE: &str = "right-panel-more";
    /// The title bar's title: what the centre shows, while no menu is open.
    pub const TITLE: &str = "title-bar-title";
    /// The title bar's search box, over the sidebar, which opens the
    /// command palette.
    pub const SEARCH_BOX: &str = "search-box";
    /// The title bar's hamburger button, which opens the first of the
    /// app's menus and shows the others' names.
    pub const APP_MENU: &str = "app-menu";
    /// The thread's worktree and branch, after its title in the title bar.
    pub const TITLE_BAR_WORKTREE: &str = "title-bar-worktree";
    pub const TITLE_BAR_BRANCH: &str = "title-bar-branch";
    /// The title bar's avatar (or chevron), whose menu names the account
    /// and opens the settings.
    pub const ACCOUNT_BUTTON: &str = "account-button";
    /// The wait notice's button that opens the thread's auto-resume menu.
    pub const AUTO_RESUME_BUTTON: &str = "auto-resume-button";
    /// The branch row's remote button (Fetch, Push, Pull) and its menu,
    /// and the last commit's Uncommit.
    pub const GIT_REMOTE: &str = "git-remote";
    pub const GIT_REMOTE_MENU: &str = "git-remote-menu";
    pub const UNCOMMIT: &str = "uncommit";
    /// The commit editor's Commit button and its menu.
    pub const GIT_COMMIT: &str = "git-commit";
    pub const GIT_COMMIT_MENU: &str = "git-commit-menu";
    /// "Commit straight to main?"'s buttons.
    pub const GIT_GUARD_NEW_BRANCH: &str = "git-guard-new-branch";
    pub const GIT_GUARD_CANCEL: &str = "git-guard-cancel";
    pub const GIT_GUARD_COMMIT: &str = "git-guard-commit";
    /// "Undo this turn?"'s buttons.
    pub const UNDO_CANCEL: &str = "undo-cancel";
    pub const UNDO_CONFIRM: &str = "undo-confirm";
    /// The commit editor's field, its expand button and the button that
    /// asks for a drafted message.
    pub const COMMIT_MESSAGE_INPUT: &str = "commit-message-input";
    pub const COMMIT_EXPAND: &str = "commit-expand";
    /// Hides the commit editor, or shows it.
    pub const COMMIT_EDITOR_TOGGLE: &str = "commit-editor-toggle";
    pub const COMMIT_GENERATE: &str = "commit-generate";
    /// The commit checked out, the Changes tab's last row.
    pub const LAST_COMMIT: &str = "last-commit";
    /// The delete dialog's buttons.
    pub const DELETE_CANCEL: &str = "delete-cancel";
    pub const DELETE_CONFIRM: &str = "delete-confirm";
    /// The account menu's first item while a version is ready, and the
    /// buttons of the question before it interrupts agents.
    pub const UPDATE_RESTART: &str = "update-restart";
    pub const UPDATE_CANCEL: &str = "update-cancel";
    pub const UPDATE_CONFIRM: &str = "update-confirm";
    /// The General page's card of Oneiric itself, its button, and what
    /// stands in its place while there is none.
    pub const SETTINGS_UPDATE: &str = "settings-update";
    pub const SETTINGS_UPDATE_BUTTON: &str = "settings-update-button";
    pub const SETTINGS_UPDATES: &str = "settings-updates";
    /// The field in a project's or thread's row while it is renamed.
    pub const RENAME_INPUT: &str = "rename-input";
    /// The status bar's button that shows the terminal panel.
    pub const TERMINAL_TOGGLE: &str = "terminal-toggle";
    /// The terminal panel, its buttons, and the terminal keys go to.
    pub const TERMINAL_PANEL: &str = "terminal-panel";
    pub const TERMINAL_NEW: &str = "terminal-new";
    pub const TERMINAL_SPLIT: &str = "terminal-split";
    pub const TERMINAL_EXPAND: &str = "terminal-expand";
    pub const TERMINAL_RUN: &str = "terminal-run";
    pub const TERMINAL_PROBLEM: &str = "terminal-problem";
    /// The selected command's buttons.
    pub const TERMINAL_FIX: &str = "terminal-fix";
    pub const TERMINAL_QUOTE: &str = "terminal-quote";
    pub const TERMINAL_COPY_OUTPUT: &str = "terminal-copy-output";
    /// The buttons over the agent's commands.
    pub const TERMINAL_RUN_AGAIN: &str = "terminal-run-again";
    pub const TERMINAL_TAKE_OVER: &str = "terminal-take-over";
    pub const TERMINAL_CLOSE_CANCEL: &str = "terminal-close-cancel";
    pub const TERMINAL_CLOSE_CONFIRM: &str = "terminal-close-confirm";
    /// A draft's choice of what its thread runs.
    pub const DRAFT_RUNS: &str = "draft-runs";

    /// A terminal's tab, by its number, or the agent's commands'.
    pub fn terminal_tab(tab: Option<u64>) -> String {
        tab.map_or_else(
            || "terminal-tab-agent".to_owned(),
            |tab| format!("terminal-tab-{tab}"),
        )
    }

    /// What closes a tab.
    pub fn terminal_tab_close(tab: u64) -> String {
        format!("terminal-tab-close-{tab}")
    }

    /// A terminal, by its id.
    pub fn terminal(id: u64) -> String {
        format!("terminal-{id}")
    }

    /// The button on the line over a terminal that runs it again, or
    /// opens what it serves.
    pub fn terminal_restart(id: u64) -> String {
        format!("terminal-restart-{id}")
    }

    pub fn terminal_preview(id: u64) -> String {
        format!("terminal-preview-{id}")
    }

    /// Output on the composer, and what takes it off.
    pub fn excerpt(index: usize) -> String {
        format!("excerpt-{index}")
    }

    pub fn excerpt_remove(index: usize) -> String {
        format!("excerpt-remove-{index}")
    }

    pub const SETTINGS_SEARCH: &str = "settings-search";
    pub const SETTINGS_STATUS: &str = "settings-status";
    pub const SETTINGS_PROBLEMS: &str = "settings-problems";
    pub const SETTINGS_NOTICE: &str = "settings-notice";
    /// The menu that chooses whom the settings are for.
    pub const SETTINGS_SCOPE: &str = "settings-scope";
    /// That nothing on the page can be changed for the project chosen.
    pub const SETTINGS_PAGE_NOTE: &str = "settings-page-note";
    /// On the Keymap page: what of its file could not be used, what is said
    /// while a shortcut is changed with its buttons, and Reset all.
    pub const SETTINGS_KEYMAP_PROBLEMS: &str = "settings-keymap-problems";
    pub const SETTINGS_RECORDING: &str = "settings-recording";
    pub const SETTINGS_RECORDING_GO_ON: &str = "settings-recording-go-on";
    pub const SETTINGS_RECORDING_UNASSIGN: &str = "settings-recording-unassign";
    pub const SETTINGS_RECORDING_CANCEL: &str = "settings-recording-cancel";
    pub const SETTINGS_RESET_ALL: &str = "settings-reset-all";
    pub const SETTINGS_RESET_ALL_CONFIRM: &str = "settings-reset-all-confirm";
    pub const SETTINGS_RESET_ALL_CANCEL: &str = "settings-reset-all-cancel";
    /// What the Providers section says when it has no list.
    pub const SETTINGS_PROVIDERS: &str = "settings-providers";
    /// The Source Control section's version control list, while it waits
    /// for the daemon.
    pub const SETTINGS_VERSION_CONTROL: &str = "settings-version-control";
    /// The Source Control section's source control providers list, while
    /// it waits for the daemon.
    pub const SETTINGS_SOURCE_CONTROL_PROVIDERS: &str = "settings-source-control-providers";

    pub fn thread_row(id: ThreadId) -> String {
        format!("thread-row-{}", id.get())
    }

    pub fn group_row(group: Group) -> String {
        format!("project-row-{}", group_id(group))
    }

    /// One of the right pane's tabs, by its name: `right-tab-changes`.
    pub fn right_tab(name: &str) -> String {
        format!("right-tab-{}", name.to_lowercase())
    }

    /// One of the title bar's menus, by its name, shown while a menu is
    /// open: `menu-file`.
    pub fn menu(name: &str) -> String {
        format!("menu-{}", name.to_lowercase())
    }

    /// The rename and archive buttons a thread's row shows on hover.
    pub fn rename_thread(id: ThreadId) -> String {
        format!("rename-thread-{}", id.get())
    }

    pub fn archive_thread(id: ThreadId) -> String {
        format!("archive-thread-{}", id.get())
    }

    /// The delete button a thread's row in the archive shows on hover.
    pub fn delete_thread(id: ThreadId) -> String {
        format!("delete-thread-{}", id.get())
    }

    /// The queue over the selected thread's composer, its Clear All, and
    /// each queued message's row and buttons, by its number in the queue.
    pub const QUEUE_LIST: &str = "queue-list";
    /// The new worktree's setup over the selected thread's composer, and
    /// its buttons for a failed step.
    pub const SETUP_STEPS: &str = "setup-steps";
    pub const RETRY_SETUP_BUTTON: &str = "retry-setup-button";
    pub const SKIP_SETUP_BUTTON: &str = "skip-setup-button";
    pub const CLEAR_QUEUE_BUTTON: &str = "clear-queue-button";

    /// The selected thread's conversation, a virtualized list.
    pub const CONVERSATION: &str = "conversation";
    /// Over the conversation while it is scrolled away from its newest
    /// row: brings it back.
    pub const JUMP_TO_LATEST: &str = "jump-to-latest";

    /// A conversation row that opens and closes (a tool call with output,
    /// a thought with text), by its turn and its index in the turn.
    pub fn conversation_toggle(turn: u64, index: u32) -> String {
        format!("conversation-toggle-{turn}-{index}")
    }

    /// The conversation row of the call that started subagent `task_id`,
    /// which opens it in the subagents pane.
    pub fn conversation_subagent(task_id: &str) -> String {
        format!("conversation-subagent-{task_id}")
    }

    /// A question's card, its options by number, and its buttons; a
    /// plan's card and its buttons; each by the request it answers.
    pub fn ask_card(request_id: &str) -> String {
        format!("ask-{request_id}")
    }

    pub fn ask_option(request_id: &str, number: usize) -> String {
        format!("ask-option-{request_id}-{number}")
    }

    pub fn ask_next(request_id: &str) -> String {
        format!("ask-next-{request_id}")
    }

    pub fn ask_skip(request_id: &str) -> String {
        format!("ask-skip-{request_id}")
    }

    pub fn ask_back(request_id: &str) -> String {
        format!("ask-back-{request_id}")
    }

    pub fn plan_card(request_id: &str) -> String {
        format!("plan-{request_id}")
    }

    pub fn keep_planning(request_id: &str) -> String {
        format!("keep-planning-{request_id}")
    }

    /// Approve with edits accepted (`accept_edits`), or asking first.
    pub fn approve_plan(request_id: &str, accept_edits: bool) -> String {
        if accept_edits {
            format!("approve-plan-edits-{request_id}")
        } else {
            format!("approve-plan-{request_id}")
        }
    }

    /// A turn's Retry button, by the turn's number.
    pub fn retry_turn(turn: u64) -> String {
        format!("retry-turn-{turn}")
    }

    /// Shows or hides the subagents pane, at the end of the status bar.
    pub const SUBAGENTS_TOGGLE: &str = "subagents-toggle";
    /// The subagents pane's list of tasks, a virtualized list.
    pub const SUBAGENTS: &str = "subagents";
    /// The open subagent's back button, and its conversation.
    pub const SUBAGENT_BACK: &str = "subagent-back";
    pub const SUBAGENT_CONVERSATION: &str = "subagent-conversation";

    /// A thread the card of request `request_id` asks to create, by its
    /// place, or (`None`) the line that lists them all.
    pub fn asked_thread(request_id: &str, place: Option<usize>) -> String {
        match place {
            Some(index) => format!("asked-thread-{request_id}-{index}"),
            None => format!("asked-threads-more-{request_id}"),
        }
    }

    /// A thread an agent created, under the call that did.
    pub fn created_thread(id: ThreadId) -> String {
        format!("created-thread-{}", id.get())
    }

    /// A running task's Stop button, on its row in the pane and in the
    /// open subagent's header.
    pub fn stop_task(task_id: &str) -> String {
        format!("stop-task-{task_id}")
    }

    /// Which subagent asks an approval, by the request.
    pub fn asker(request_id: &str) -> String {
        format!("asker-{request_id}")
    }

    /// A provider in the open model picker, by its name, and a level of
    /// effort (`None`: the model's own).
    pub fn model_provider(name: &str) -> String {
        format!("model-provider-{}", name.to_lowercase())
    }

    pub fn model_effort(level: Option<&str>) -> String {
        format!("model-effort-{}", level.unwrap_or("default"))
    }

    /// The open pull requests and issues at the sidebar's foot (a
    /// virtualized list): each kind's title, its "Show more", and an item.
    pub const OPEN_ITEMS: &str = "open-items";

    pub fn open_items_section(kind: WireOpenItemKind) -> String {
        format!("open-items-section-{kind:?}").to_lowercase()
    }

    pub fn open_items_more(kind: WireOpenItemKind) -> String {
        format!("open-items-more-{kind:?}").to_lowercase()
    }

    pub fn open_item(kind: WireOpenItemKind, number: u64) -> String {
        format!("open-item-{kind:?}-{number}").to_lowercase()
    }

    /// The status bar's button that shows the Pull requests panel; the
    /// panel's list (virtualized), its refresh button; the open pull
    /// request's back button, its number (which links to GitHub), its
    /// overview, its checks' line, its comment box and its merge bar.
    pub const PULL_REQUESTS_TOGGLE: &str = "pull-requests-toggle";
    pub const PULL_REQUESTS: &str = "pull-requests";
    pub const PULL_REQUESTS_REFRESH: &str = "pull-requests-refresh";
    pub const PULL_REQUEST_BACK: &str = "pull-request-back";
    pub const PULL_REQUEST_ON_GITHUB: &str = "pull-request-on-github";
    pub const PULL_REQUEST_OVERVIEW: &str = "pull-request-overview";
    pub const PULL_REQUEST_CHECKS: &str = "pull-request-checks";
    pub const PULL_REQUEST_COMMENT_INPUT: &str = "pull-request-comment-input";
    pub const PULL_REQUEST_COMMENT_EXPAND: &str = "pull-request-comment-expand";
    pub const PULL_REQUEST_COMMENT: &str = "pull-request-comment";
    pub const PULL_REQUEST_COMMENT_MENU: &str = "pull-request-comment-menu";
    pub const PULL_REQUEST_MERGE: &str = "pull-request-merge";
    pub const PULL_REQUEST_MERGE_MENU: &str = "pull-request-merge-menu";
    pub const PULL_REQUEST_MERGE_WHEN_READY: &str = "pull-request-merge-when-ready";

    /// Refreshing the open pull request; editing its description; the field
    /// text is written in, and its buttons.
    pub const PULL_REQUEST_REFRESH: &str = "pull-request-refresh";
    pub const PULL_REQUEST_DESCRIBE: &str = "pull-request-describe";
    pub const PULL_REQUEST_EDITOR: &str = "pull-request-editor";
    pub const PULL_REQUEST_EDITOR_SAVE: &str = "pull-request-editor-save";
    pub const PULL_REQUEST_EDITOR_ALSO: &str = "pull-request-editor-also";
    pub const PULL_REQUEST_EDITOR_CANCEL: &str = "pull-request-editor-cancel";
    /// The Changes tab's "Files", and the review: its main button, the
    /// others, its summary and throwing it away.
    pub const PULL_REQUEST_FILES: &str = "pull-request-files";
    pub const PULL_REQUEST_REVIEW: &str = "pull-request-review";
    pub const PULL_REQUEST_REVIEW_MENU: &str = "pull-request-review-menu";
    pub const PULL_REQUEST_REVIEW_SUMMARY: &str = "pull-request-review-summary";
    pub const PULL_REQUEST_REVIEW_DISCARD: &str = "pull-request-review-discard";

    /// The button that opens a detail's list.
    pub fn pull_request_detail(field: oneiric_protocol::pull_requests::WireDetailField) -> String {
        format!("pull-request-detail-{field:?}").to_lowercase()
    }

    /// Answering an item of the activity that has no thread, by its key.
    pub fn activity_reply(key: &str) -> String {
        format!("{key}-reply")
    }

    /// A review thread's buttons, by its id: answer it, resolve it, fold it
    /// or not, show it in the Changes tab.
    pub fn thread_reply(id: &str) -> String {
        format!("thread-{id}-reply")
    }

    pub fn thread_resolve(id: &str) -> String {
        format!("thread-{id}-resolve")
    }

    pub fn thread_fold(id: &str) -> String {
        format!("thread-{id}-fold")
    }

    pub fn thread_in_changes(id: &str) -> String {
        format!("thread-{id}-in-changes")
    }

    /// Changing a comment of a review not yet submitted, by its id.
    pub fn review_comment_edit(id: &str) -> String {
        format!("review-comment-{id}-edit")
    }

    pub fn review_comment_delete(id: &str) -> String {
        format!("review-comment-{id}-delete")
    }

    /// A file in the Changes tab, by its place, and its viewed mark.
    pub fn pull_request_file(index: usize) -> String {
        format!("pull-request-file-{index}")
    }

    pub fn pull_request_file_viewed(index: usize) -> String {
        format!("pull-request-file-{index}-viewed")
    }

    /// A diff line's number, by its file, hunk and place.
    pub fn diff_line(file: usize, hunk: usize, line: usize) -> String {
        format!("diff-line-{file}-{hunk}-{line}")
    }

    /// A tab of the open pull request, by its label.
    pub fn pull_request_tab(label: &str) -> String {
        format!("pull-request-tab-{}", label.to_lowercase())
    }

    /// A pull request in the open one's stack, by its number.
    pub fn pull_request_step(number: u64) -> String {
        format!("pull-request-step-{number}")
    }

    /// A pull request's row in the Pull requests panel, by its number.
    pub fn pull_request(number: u64) -> String {
        format!("pull-request-{number}")
    }

    /// The Changes tab's list of files, a virtualized list.
    pub const CHANGES: &str = "changes";
    /// The Changes header's view options menu (Zed's), and its Stage All
    /// (or Unstage All).
    pub const VIEW_OPTIONS: &str = "view-options";
    pub const STAGE_ALL: &str = "stage-all";
    pub const STAGE_ALL_MENU: &str = "stage-all-menu";
    /// The Changes header's mode menu ("Uncommitted").
    pub const CHANGES_MODE: &str = "changes-mode";

    /// A file's row in the Changes tab, by its index in the list.
    pub fn change_file(index: usize) -> String {
        format!("change-file-{index}")
    }

    /// The checkbox of the file in row `index` of the Changes list.
    pub fn change_file_checkbox(index: usize) -> String {
        format!("change-file-checkbox-{index}")
    }

    /// The header of the Changes list's section `title` ("Tracked"), and
    /// its checkbox.
    pub fn change_section(title: &str) -> String {
        format!("change-section-{}", title.to_lowercase())
    }

    pub fn change_section_checkbox(title: &str) -> String {
        format!("change-section-checkbox-{}", title.to_lowercase())
    }

    /// The History tab's list of commits, a virtualized list.
    pub const COMMITS: &str = "commits";

    /// A commit's row in the History tab, by its index in the list.
    pub fn commit(index: usize) -> String {
        format!("commit-{index}")
    }

    /// A task's row in the subagents pane, by its id.
    pub fn subagent(task_id: &str) -> String {
        format!("subagent-{task_id}")
    }

    /// A row of the open subagent's conversation that opens and closes, by
    /// its index.
    pub fn subagent_toggle(index: u32) -> String {
        format!("subagent-toggle-{index}")
    }

    /// Row `index` of the list open over the composer.
    pub fn suggestion(index: usize) -> String {
        format!("composer-suggestion-{index}")
    }

    /// Something attached to the composer, and the button that takes it
    /// off.
    pub fn attachment(id: u64) -> String {
        format!("attachment-{id}")
    }

    pub fn remove_attachment(id: u64) -> String {
        format!("remove-attachment-{id}")
    }

    /// The buttons under turn `turn`, by what they do (`review`,
    /// `commit`, `open-pr`, `copy`, `undo`), and its error's Copy
    /// (`copy-error`).
    pub fn turn_action(turn: u64, action: &str) -> String {
        format!("turn-{turn}-{action}")
    }

    /// An edit's "Open in Changes".
    pub fn open_in_changes(turn: u64, index: u32) -> String {
        format!("open-in-changes-{turn}-{index}")
    }

    pub fn queued_message(id: u64) -> String {
        format!("queued-message-{id}")
    }

    pub fn edit_queued(id: u64) -> String {
        format!("edit-queued-{id}")
    }

    pub fn send_queued_now(id: u64) -> String {
        format!("send-queued-now-{id}")
    }

    pub fn remove_queued(id: u64) -> String {
        format!("remove-queued-{id}")
    }

    /// "No threads yet", under a project that has none.
    pub fn no_threads(group: Group) -> String {
        format!("no-threads-in-project-{}", group_id(group))
    }

    /// An approval card, and its Allow and Deny buttons, by the request
    /// it answers.
    pub fn approval(request_id: &str) -> String {
        format!("approval-{request_id}")
    }

    pub fn allow_approval(request_id: &str) -> String {
        format!("allow-approval-{request_id}")
    }

    pub fn deny_approval(request_id: &str) -> String {
        format!("deny-approval-{request_id}")
    }

    pub fn always_approval(request_id: &str) -> String {
        format!("always-approval-{request_id}")
    }

    pub fn new_thread_in(group: Group) -> String {
        format!("new-thread-in-project-{}", group_id(group))
    }

    fn group_id(group: Group) -> String {
        group
            .project_id()
            .map_or_else(|| "none".to_owned(), |id| id.get().to_string())
    }

    /// The option `value` (as the settings file spells it) of the setting
    /// at dotted `key`.
    pub fn settings_choice(key: &str, value: &str) -> String {
        format!("settings-choice-{key}-{value}")
    }

    /// The switch of the on/off setting at dotted `key`.
    pub fn settings_switch(key: &str) -> String {
        format!("settings-switch-{key}")
    }

    /// The heading of a group of rows in a settings section.
    pub fn settings_group(name: &str) -> String {
        format!("settings-group-{}", name.to_lowercase().replace(' ', "-"))
    }

    /// The control of the row at `key` where it is a menu, or a field.
    pub fn settings_menu(key: &str) -> String {
        format!("settings-menu-{key}")
    }

    pub fn settings_field(key: &str) -> String {
        format!("settings-field-{key}")
    }

    /// The key cap of the command `id`'s shortcut `at`.
    pub fn settings_keys(id: &str, at: usize) -> String {
        format!("settings-keys-{id}-{at}")
    }

    /// What adds to the row at `key`, and what removes a part of it.
    pub fn settings_add(key: &str) -> String {
        format!("settings-add-{key}")
    }

    pub fn settings_remove(key: &str) -> String {
        format!("settings-remove-{key}")
    }

    /// A section in the settings window's sidebar.
    pub fn settings_section(id: &str) -> String {
        format!("settings-section-{id}")
    }

    /// The chevron that lists a section's headings under it.
    pub fn settings_section_toggle(id: &str) -> String {
        format!("settings-section-toggle-{id}")
    }

    /// The note that something outranks the setting at dotted `key`.
    pub fn settings_overridden(key: &str) -> String {
        format!("settings-overridden-{key}")
    }

    /// What the row at dotted `key` says of the projects it reaches.
    pub fn settings_reach(key: &str) -> String {
        format!("settings-reach-{key}")
    }

    /// The Reset button of the setting at dotted `key`.
    pub fn settings_reset(key: &str) -> String {
        format!("settings-reset-{key}")
    }

    /// What the value of the setting at dotted `key` means, under it.
    pub fn settings_note(key: &str) -> String {
        format!("settings-note-{key}")
    }

    /// The Change… button of the path setting at dotted `key`.
    pub fn settings_change(key: &str) -> String {
        format!("settings-change-{key}")
    }

    /// The card of a provider (`claude`) in the Providers section.
    pub fn settings_provider(id: &str) -> String {
        format!("settings-provider-{id}")
    }

    /// The header that folds or unfolds a card (`claude`, `git`).
    pub fn settings_card_toggle(id: &str) -> String {
        format!("settings-card-toggle-{id}")
    }

    /// A provider's Check again button.
    pub fn settings_provider_check(id: &str) -> String {
        format!("settings-provider-check-{id}")
    }

    /// The card of a program (`git`, `github`) in the Source Control
    /// section.
    pub fn settings_source_control(id: &str) -> String {
        format!("settings-source-control-{id}")
    }

    /// A Source Control card's Check again button.
    pub fn settings_source_control_check(id: &str) -> String {
        format!("settings-source-control-check-{id}")
    }
}

/// What an element is known by: its selector (also its accessibility id),
/// what kind of thing it is, and the name a screen reader announces
/// (visible text, or the placeholder for an input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub selector: SharedString,
    pub role: Role,
    pub label: SharedString,
}

impl Tag {
    pub fn new(
        selector: impl Into<SharedString>,
        role: Role,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            selector: selector.into(),
            role,
            label: label.into(),
        }
    }
}

/// An element that can carry a [`Tag`].
pub trait Accessible: Sized {
    type Output: IntoElement;

    /// Expose this element to assistive technology as `tag` says.
    fn accessible(self, tag: &Tag) -> Self::Output;

    /// [`Self::accessible`], wrapped so tests and the automation surface find
    /// it by selector (see the module docs). The wrapper is a plain `div`;
    /// style it if the element must grow.
    fn tagged(self, tag: Tag) -> Div {
        let element = self.accessible(&tag);
        track(tag, element)
    }
}

impl Accessible for Div {
    type Output = Stateful<Div>;

    fn accessible(self, tag: &Tag) -> Stateful<Div> {
        self.id(tag.selector.clone())
            .role(tag.role)
            .accessibility_id(tag.selector.clone())
            .aria_label(tag.label.clone())
    }
}

/// A div that already has an id (one made clickable, say) keeps it.
impl Accessible for Stateful<Div> {
    type Output = Stateful<Div>;

    fn accessible(self, tag: &Tag) -> Stateful<Div> {
        self.role(tag.role)
            .accessibility_id(tag.selector.clone())
            .aria_label(tag.label.clone())
    }
}

impl Accessible for Button {
    type Output = Button;

    fn accessible(self, tag: &Tag) -> Button {
        self.role(tag.role)
            .accessibility_id(tag.selector.clone())
            .accessibility_label(tag.label.clone())
    }
}

impl Accessible for Textarea {
    type Output = Textarea;

    fn accessible(self, tag: &Tag) -> Textarea {
        self.accessibility_id(tag.selector.clone())
            .aria_label(tag.label.clone())
    }
}

impl Accessible for Input {
    type Output = Input;

    fn accessible(self, tag: &Tag) -> Input {
        self.id(tag.selector.clone())
            .role(tag.role)
            .accessibility_id(tag.selector.clone())
            .aria_label(tag.label.clone())
    }
}

/// Something that wants to know where tagged elements were laid out, each
/// frame: the automation surface's element registry. At most one per
/// process ([`observe_layout`]).
pub trait LayoutObserver: Send + Sync + 'static {
    /// A frame starts: the root view is rendering it.
    fn frame_started(&self, cx: &mut App);

    /// `tag`'s element was laid out in this frame. `visible` is the part of
    /// it that is visible (its layout bounds clipped to the content mask,
    /// e.g. a list's viewport), in logical window pixels, the coordinate
    /// space of GPUI mouse events. An element with no visible part is not
    /// reported.
    fn element_laid_out(&self, tag: &Tag, visible: Bounds<Pixels>, cx: &mut App);

    /// Every element of the frame has been laid out.
    fn frame_complete(&self, window: &Window, cx: &mut App);
}

static OBSERVER: OnceLock<Box<dyn LayoutObserver>> = OnceLock::new();

/// Install the process's layout observer, before the first frame. Only the
/// first call takes effect; `false` if one was installed already.
pub fn observe_layout(observer: impl LayoutObserver) -> bool {
    OBSERVER.set(Box::new(observer)).is_ok()
}

fn observer() -> Option<&'static dyn LayoutObserver> {
    OBSERVER.get().map(|observer| &**observer)
}

/// The root element of the window's root view, built in its `render`, which
/// GPUI calls for every frame it draws. With a [`LayoutObserver`] installed it
/// starts the observer's frame and completes it once everything inside has
/// been laid out; without one it is a plain `div`.
pub fn frame_root(cx: &mut App) -> Div {
    let Some(observer) = observer() else {
        return div();
    };
    observer.frame_started(cx);
    div().on_children_prepainted(move |_, window, cx| observer.frame_complete(window, cx))
}

/// Wrap `child`, which already carries `tag`, in a `div` with its debug
/// selector that reports it to the layout observer, if one is installed (see
/// the module docs).
fn track(tag: Tag, child: impl IntoElement) -> Div {
    let wrapper = div().debug_selector({
        let selector = tag.selector.to_string();
        move || selector
    });
    let wrapper = match observer() {
        Some(observer) => wrapper.on_children_prepainted(move |children, window, cx| {
            let Some(bounds) = children.first() else {
                return;
            };
            let visible = bounds.intersect(&window.content_mask().bounds);
            if visible.size.width > Pixels::ZERO && visible.size.height > Pixels::ZERO {
                observer.element_laid_out(&tag, visible, cx);
            }
        }),
        None => wrapper,
    };
    wrapper.child(child)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::accesskit::Node;
    use gpui::{Context, Element, Entity, TestAppContext};
    use gpui_component::ElementExt as _;
    use gpui_component::input::InputState;

    use super::*;

    /// The accessibility node GPUI would build for `element`.
    fn node(element: &impl Element) -> Node {
        let mut node = Node::new(element.a11y_role().unwrap_or(Role::Unknown));
        element.write_a11y_info(&mut node);
        node
    }

    fn tags() -> [Tag; 2] {
        [
            Tag::new("status-line", Role::Status, "2 threads"),
            Tag::new("composer-input", Role::TextInput, "New thread title"),
        ]
    }

    /// Builds tagged elements during prepaint (elements render only while a
    /// frame is drawn) and keeps their accessibility nodes. Not a `Button`:
    /// its node is two components down (gpui-component's over gpui-base's),
    /// out of reach here; the view's accessibility tree test covers its role
    /// and label, and its id goes through the same `accessibility_id`.
    struct Probe {
        input: Entity<InputState>,
        nodes: Rc<RefCell<Vec<Node>>>,
    }

    impl Render for Probe {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let input = self.input.clone();
            let nodes = self.nodes.clone();
            div().on_prepaint(move |_, window, cx| {
                let [status, composer] = tags();
                let status = node(&div().child("2 threads").accessible(&status));
                // An input's node is its editor's, which rendering the input
                // sets up.
                let _ = Input::new(&input).accessible(&composer).render(window, cx);
                let composer = input.update(cx, |input, cx| {
                    node(&input.render(window, cx).into_element())
                });
                *nodes.borrow_mut() = vec![status, composer];
            })
        }
    }

    #[gpui::test]
    fn the_tag_becomes_the_accessibility_id_role_and_label(cx: &mut TestAppContext) {
        cx.update(crate::init).unwrap();
        let nodes = Rc::new(RefCell::new(Vec::new()));
        let probe_nodes = nodes.clone();
        let (_, cx) = cx.add_window_view(|window, cx| Probe {
            input: cx.new(|cx| InputState::new(window, cx)),
            nodes: probe_nodes,
        });
        cx.run_until_parked();

        let nodes = nodes.borrow();
        assert_eq!(nodes.len(), 2);
        for (node, tag) in nodes.iter().zip(tags()) {
            assert_eq!(node.author_id(), Some(tag.selector.as_ref()), "{node:?}");
            assert_eq!(node.role(), tag.role, "{node:?}");
            assert_eq!(node.label(), Some(tag.label.as_ref()), "{node:?}");
        }
    }
}
