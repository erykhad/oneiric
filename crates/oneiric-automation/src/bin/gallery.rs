//! Renders one UI component from fixture data, for humans and agents.
//!
//! ```text
//! gallery <component> [--out <file.png>]
//! components: workspace, workspace-empty, workspace-long,
//!             workspace-collapsed, sidebar-collapsed, thread-selected,
//!             thread-running, thread-needs-approval,
//!             project-renaming, thread-renaming, sidebar-archived,
//!             delete-project, delete-thread,
//!             composer-in-project, draft-checkout, draft-worktree, draft-issues,
//!             draft-bases, draft-no-git, thread-seeded,
//!             composer-typed, composer-rejected, composer-not-sent,
//!             settings, settings-modified, settings-problems,
//!             settings-disconnected, settings-search, settings-appearance,
//!             settings-notifications,
//!             settings-auto-resume, settings-auto-resume-off, auto-resume-menu,
//!             settings-keymap, settings-keymap-recording, settings-keymap-refused,
//!             settings-keymap-conflict, settings-keymap-changed,
//!             settings-keymap-terminal, settings-keymap-search,
//!             settings-general, settings-general-checking, settings-general-ready,
//!             settings-general-check-failed, settings-general-failed,
//!             settings-general-development,
//!             update-ready, update-menu, update-asking, update-installing, update-failed,
//!             settings-providers, settings-providers-path, settings-providers-newer,
//!             settings-providers-too-old, settings-providers-not-found,
//!             settings-providers-launcher, settings-providers-no-plan,
//!             settings-providers-checking, settings-providers-disconnected,
//!             settings-providers-ask-failed, settings-providers-version-unknown,
//!             settings-providers-defaults, settings-providers-bypass,
//!             workspace-usage, workspace-usage-limited,
//!             tokens, usage-meter, approval,
//!             conversation-empty, conversation-history, conversation-streaming,
//!             conversation-streaming-text, conversation-edits, conversation-done,
//!             composer-mentions, composer-commands,
//!             conversation-background-running, conversation-tools,
//!             conversation-agents, conversation-created-threads,
//!             conversation-many-threads, conversation-approval, conversation-denied, conversation-queue,
//!             conversation-limit-wait, conversation-limited, conversation-error,
//!             conversation-retried, conversation-interrupted, conversation-background,
//!             conversation-offline, conversation-ask-single, conversation-ask-multi,
//!             conversation-ask-answered, conversation-plan,
//!             conversation-plan-approved, conversation-plan-feedback, conversation-always-edit,
//!             conversation-always-allowed, conversation-jump,
//!             subagents-list, subagent-open, subagent-running, subagents-empty,
//!             subagent-row-stop, subagent-row-stopping, subagent-stopping, approval-subagent,
//!             changes-list, changes-tree, changes-base, changes-clean, changes-not-a-repository, changes-many,
//!             changes-git-running, changes-git-failed,
//!             history-commits, history-empty, history-many,
//!             pull-requests-list, pull-request-open, pull-request-ready,
//!             pull-request-commits, pull-request-changes, pull-request-reviewing,
//!             pull-request-editing, pull-request-replying, pull-request-merged,
//!             pull-requests-not-on-github,
//!             pull-requests-loading,
//!             settings-window-layout, settings-auto-fetch,
//!             settings-project-git-panel, title-bar-worktree, title-bar-chevron,
//!             title-bar-names-hidden, title-bar-long, title-bar-tooltip,
//!             changes-no-diff-stats, changes-commit-collapsed,
//!             history-absolute, history-iso, history-tooltip
//! ```
//!
//! The `conversation-*` components are the selected thread's conversation
//! in each scenario the design canvas's Conversation page draws
//! (`WorkspaceModel::fixture_conversation`), `conversation-jump` the
//! history scrolled up to its top, with "Jump to latest"; the `subagents-*` and
//! `subagent-*` components are its subagents pane, as boards 22 to 24
//! draw it (`WorkspaceModel::fixture_subagents`), `subagent-row-stop` with
//! the pointer over a running one's row, and `approval-subagent` what one
//! asks for;
//! the `changes-*` ones its
//! review pane's Changes tab over a git status
//! (`WorkspaceModel::fixture_changes`); the `history-*` ones its History
//! tab over the thread's commits (`WorkspaceModel::fixture_history`); the
//! `pull-request*` ones its Pull requests panel, as the Git & GitHub page's
//! boards 5 and 6 draw it (`WorkspaceModel::fixture_pull_requests`).
//!
//! The `title-bar-*` components, and `changes-*` and `history-*` ones named
//! by a preference, are a thread under the client preferences about the
//! title bar and the git panel ([`window_layout`]); a `*-tooltip` has the
//! pointer over what it is of.
//!
//! `settings-general*` is the settings window's General page in each state
//! of an update of Oneiric itself, and the `update-*` components are the
//! workspace: with a version ready (`update-menu` with the account menu
//! open), asking before it interrupts agents, while the daemon is away for
//! it, and after it failed.
//!
//! `tokens` is the theme's token sheet (`oneiric_ui::theme::preview`);
//! `usage-meter` is the status bar's usage meter in every state, each
//! with its tooltip drawn open (`oneiric_ui::components::usage::preview`);
//! `approval` is the approval card in each state
//! (`oneiric_ui::components::approval::preview`).
//!
//! With `--out` the window is captured after it has rendered, saved as
//! PNG, and the process exits. Capturing needs GPUI's `test-support`
//! (`Window::render_to_image`), which this dev-only crate enables, so the
//! shipped `oneiric-ui` carries no capture feature.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, Entity, TitlebarOptions, Window, WindowBounds, WindowOptions,
    px, size,
};
use gpui_component::Root;
use oneiric_automation::driver;
use oneiric_protocol::git::WireGitStatus;
use oneiric_protocol::settings::LogLevel;
use oneiric_protocol::start::{WireIssueRef, WireStartKind, WireStartPoint};
use oneiric_protocol::updates::{WireNoUpdates, WireUpdate, WireUpdateState};
use oneiric_protocol::usage::WireUsageStatus;
use oneiric_protocol::{
    ProjectId, ThreadId, WireProject, WireSetupFailure, WireSetupStep, WireSetupStepKind,
    WireSetupStepState, WireThread, WireThreadStatus, WireWorktreeSetup, WireWorktreeStatus,
};
use oneiric_ui::clock::{unix_now_ms, utc_offset_ms};
use oneiric_ui::elements::{frame_root, selector};
use oneiric_ui::preferences::set_preferences;
use oneiric_ui::view_model::changes::fixture_status;
use oneiric_ui::view_model::git_panel::{CommitEditor, DateFormat, FileView, GitPanelPreferences};
use oneiric_ui::view_model::keymap::recording::Press;
use oneiric_ui::view_model::keymap::{
    Change, Context as Where, Keymap, Keys, command_at, commands,
};
use oneiric_ui::view_model::settings::scope::SettingsScope;
use oneiric_ui::view_model::settings::{
    ClientPreferences, SETTINGS_CHANGED, SectionId, SettingsChange, SettingsModel,
};
use oneiric_ui::view_model::start_from::{StartList, StartPick, StartPoints};
use oneiric_ui::view_model::title_bar::{AccountButton, TitleBarPreferences};
use oneiric_ui::view_model::updates::Now;
use oneiric_ui::view_model::usage;
use oneiric_ui::view_model::{
    CommandOutcome, ConnectionStatus, Group, Target, TerminalFixture, WorkspaceModel,
};
use oneiric_ui::views::settings::{SETTINGS_WINDOW, SettingsView};
use oneiric_ui::views::updates::confirm_restart;
use oneiric_ui::views::{WorkspaceEvent, WorkspaceView};
use std::path::PathBuf;

const COMPONENTS: &str = "workspace, workspace-empty, first-run, project-without-threads, workspace-long, workspace-collapsed, \
                          sidebar-collapsed, \
                          thread-selected, thread-running, thread-needs-approval, thread-queued, \
                          thread-queue-sending, thread-queue-paused, sidebar-archived-finishing, project-renaming, \
                          thread-renaming, thread-setup-progress, thread-setup-failed-retry, \
                          sidebar-archived, delete-project, delete-thread, command-palette, model-picker, model-picker-draft, \
                          composer-in-project, composer-typed, \
                          composer-rejected, composer-not-sent, \
                          settings, settings-modified, settings-problems, \
                          settings-disconnected, settings-search, settings-appearance, \
                          settings-notifications, \
                          settings-auto-resume, settings-auto-resume-off, auto-resume-menu, \
                          settings-keymap, settings-keymap-recording, settings-keymap-refused, \
                          settings-keymap-conflict, settings-keymap-changed, \
                          settings-keymap-terminal, settings-keymap-search, \
                          settings-general, settings-general-checking, settings-general-ready, \
                          settings-general-check-failed, settings-general-failed, \
                          settings-general-development, \
                          update-ready, update-menu, update-asking, update-installing, \
                          update-failed, \
                          settings-source-control, settings-source-control-set, \
                          settings-source-control-signed-out, settings-source-control-missing, \
                          thread-setting-up, thread-setup-failed, sidebar-pull-requests, sidebar-open-items, \
                          settings-providers, settings-providers-path, settings-providers-newer, \
                          settings-providers-too-old, settings-providers-not-found, \
                          settings-providers-launcher, settings-providers-no-plan, \
                          settings-providers-checking, settings-providers-disconnected, \
                          settings-providers-ask-failed, settings-providers-version-unknown, \
                          settings-providers-defaults, settings-providers-bypass, \
                          workspace-usage, workspace-usage-limited, tokens, usage-meter, approval, \
                          conversation-empty, conversation-history, conversation-streaming, \
                          conversation-streaming-text, conversation-edits, conversation-done, \
                          composer-mentions, composer-commands, conversation-background-running, \
                          conversation-tools, conversation-agents, \
                          conversation-created-threads, conversation-many-threads, conversation-approval, \
                          conversation-denied, conversation-queue, conversation-limit-wait, \
                          conversation-limited, conversation-error, conversation-retried, \
                          conversation-interrupted, \
                          conversation-background, conversation-offline, conversation-ask-single, \
                          conversation-ask-multi, conversation-ask-answered, conversation-plan, \
                          conversation-plan-approved, conversation-plan-feedback, \
                          conversation-always-edit, conversation-always-allowed, conversation-jump, \
                          subagents-list, subagent-open, subagent-running, subagents-empty, \
                          subagent-row-stop, subagent-row-stopping, subagent-stopping, approval-subagent, \
                          changes-list, changes-tree, changes-base, changes-clean, changes-not-a-repository, changes-many, \
                          changes-git-running, changes-git-failed, \
                          history-commits, history-empty, history-many, \
                          settings-project, settings-project-overridden, \
                          settings-project-overridden-in-several, \
                          settings-project-source-control, settings-project-appearance, \
                          settings-project-terminal, \
                          settings-terminal, settings-terminal-arguments, \
                          settings-terminal-behavior, \
                          terminal-panel, terminal-agent-commands, terminal-split, \
                          terminal-thread, terminal-empty, \
                          pull-requests-list, pull-request-open, pull-request-ready, \
                          pull-request-commits, pull-request-changes, pull-request-reviewing, \
                          pull-request-editing, pull-request-replying, pull-request-merged, \
                          pull-requests-not-on-github, pull-requests-loading, \
                          settings-window-layout, settings-auto-fetch, \
                          settings-project-git-panel, title-bar-worktree, title-bar-chevron, \
                          title-bar-names-hidden, title-bar-long, title-bar-tooltip, \
                          changes-no-diff-stats, changes-commit-collapsed, \
                          history-absolute, history-iso, history-tooltip";

/// The client preferences about the title bar and the git panel a
/// component is drawn with: the defaults, but for what its name says.
fn window_layout(component: &str) -> (TitleBarPreferences, GitPanelPreferences) {
    let title_bar = TitleBarPreferences::default();
    let git_panel = GitPanelPreferences::default();
    match component {
        "title-bar-chevron" => (
            TitleBarPreferences {
                account_button: AccountButton::Chevron,
                ..title_bar
            },
            git_panel,
        ),
        "title-bar-names-hidden" => (
            TitleBarPreferences {
                show_worktree_name: false,
                show_branch_name: false,
                ..title_bar
            },
            git_panel,
        ),
        "changes-tree" => (
            title_bar,
            GitPanelPreferences {
                view: FileView::Tree,
                ..git_panel
            },
        ),
        "changes-no-diff-stats" => (
            title_bar,
            GitPanelPreferences {
                diff_stats: false,
                ..git_panel
            },
        ),
        "changes-commit-collapsed" => (
            title_bar,
            GitPanelPreferences {
                commit_editor: CommitEditor::Collapsed,
                ..git_panel
            },
        ),
        "history-absolute" | "history-iso" => (
            title_bar,
            GitPanelPreferences {
                date_format: if component == "history-iso" {
                    DateFormat::Iso
                } else {
                    DateFormat::Absolute
                },
                ..git_panel
            },
        ),
        _ => (title_bar, git_panel),
    }
}

/// A thread in a worktree of its own, called `title`, on `branch`.
fn in_worktree(title: &str, branch: &str) -> Option<WorkspaceModel> {
    let mut model = WorkspaceModel::fixture_changes("changes-list")?;
    let thread_id = model.selected_thread()?;
    let WireGitStatus::Repository(mut repo) = fixture_status() else {
        return None;
    };
    repo.branch = Some(branch.into());
    model
        .changes_mut()
        .set(thread_id, WireGitStatus::Repository(repo));
    model.upsert_thread(&WireThread {
        thread_id,
        project_id: Some(ProjectId::new(1)),
        title: title.into(),
        created_at_ms: unix_now_ms() - 60_000,
        worktree: Some(Box::new(oneiric_protocol::WireWorktree {
            setup: None,
            setup_failure: None,
            branch: branch.into(),
            status: WireWorktreeStatus::Ready {
                path: r"C:\Users\you\AppData\Local\Oneiric\worktrees\app\thread-4".into(),
            },
        })),
        ..WireThread::default()
    });
    Some(model)
}

/// How a daemon of 0.1.0 stands with a newer version, in `component`'s
/// state.
fn update_fixture(component: &str) -> Option<WireUpdate> {
    let version = || "0.2.0".to_owned();
    let state = match component {
        "settings-general" => WireUpdateState::UpToDate {
            checked_at_ms: unix_now_ms() - 12 * 60 * 1_000,
        },
        "settings-general-checking" => WireUpdateState::Checking,
        "settings-general-ready" | "update-ready" | "update-menu" | "update-asking" => {
            WireUpdateState::Ready { version: version() }
        }
        "settings-general-check-failed" => WireUpdateState::CheckFailed {
            reason: "could not reach github.com (io: failed to lookup address information)".into(),
        },
        "settings-general-failed" | "update-failed" => WireUpdateState::InstallFailed {
            version: version(),
            reason: "the new daemon (pid 18244) exited before it was ready; see \
                     C:\\Users\\ada\\AppData\\Local\\Programs\\oneiric\\updates\\logs\\\
                     oneiricd-0.2.0.log"
                .into(),
        },
        "settings-general-development" => WireUpdateState::Unavailable {
            reason: WireNoUpdates::Development,
        },
        "update-installing" => WireUpdateState::Installing { version: version() },
        _ => return None,
    };
    Some(WireUpdate {
        version: "0.1.0".into(),
        state,
    })
}

/// The workspace in `component`'s state of an update of Oneiric itself.
fn updating_workspace(component: &str) -> Option<WorkspaceModel> {
    let update = update_fixture(component)?;
    let mut model = WorkspaceModel::fixture_conversation("conversation-done")?;
    if matches!(component, "update-installing" | "update-failed") {
        // Its failure is news only to a window that saw it start.
        model
            .updates_mut()
            .show(&update_fixture("update-installing")?);
    }
    model.updates_mut().show(&update);
    if component == "update-installing" {
        model.set_status(ConnectionStatus::Disconnected("connection closed".into()));
    }
    Some(model)
}

/// The Source Control section (its settings, git and GitHub as the daemon
/// found them) in `component`'s state.
fn source_control_fixture(component: &str) -> SettingsModel {
    use oneiric_protocol::git::WireGitProgram;
    use oneiric_protocol::github::{WireGhCli, WireGhSignIn, WireGithub};
    use oneiric_protocol::settings::GitSettings;

    let git_settings = if component == "settings-source-control-set" {
        GitSettings {
            setup_script: Some("pnpm install && cp ../shared/.env.local .".into()),
            confirm_default_branch_commit: false,
            ..GitSettings::default()
        }
    } else {
        GitSettings::default()
    };
    let mut model = SettingsModel::fixture_with_git(git_settings);
    let (git, cli) = if component == "settings-source-control-missing" {
        (
            WireGitProgram::Missing {
                reason: "git was not found on PATH".into(),
            },
            WireGhCli::Missing {
                reason: "gh was not found on PATH".into(),
            },
        )
    } else {
        let sign_in = if component == "settings-source-control-signed-out" {
            WireGhSignIn::SignedOut
        } else {
            WireGhSignIn::SignedIn {
                login: "octocat".into(),
            }
        };
        (
            WireGitProgram::Found {
                path: r"C:\Program Files\Git\cmd\git.exe".into(),
                version: Some("2.47.1.windows.1".into()),
            },
            WireGhCli::Found {
                path: r"C:\Program Files\GitHub CLI\gh.exe".into(),
                version: Some("2.106.0".into()),
                sign_in,
            },
        )
    };
    model.show_github(WireGithub {
        checking: false,
        checked_at_ms: Some(1),
        cli,
        git,
        pull_requests: Vec::new(),
        read_at_ms: None,
        stale: false,
        problem: None,
    });
    model
}

/// A stateless preview function (`preview` in a component's module).
type PreviewFn = fn(&mut Window, &mut App) -> AnyElement;

/// What the gallery renders.
enum Component {
    /// The workspace over a model, with text already in its composer.
    Workspace(Box<WorkspaceModel>, &'static str),
    /// The workspace over a model, renaming a row.
    Renaming(Box<WorkspaceModel>, Target),
    /// The workspace over a model, asking whether to delete a row.
    Deleting(Box<WorkspaceModel>, Target),
    /// The workspace over a model, with the command palette open.
    Palette(Box<WorkspaceModel>),
    /// The workspace over a model, with the composer's model picker open.
    Models(Box<WorkspaceModel>),
    /// The workspace over a draft, what it searches for found at once,
    /// with one of its pickers' lists open, if any.
    Draft(Box<WorkspaceModel>, Option<StartList>),
    /// The workspace over a model, `@` or `/` typed in its composer: the
    /// list that opens, what it asks for found at once.
    Suggesting(Box<WorkspaceModel>, &'static str),
    /// The workspace over a model, its conversation scrolled to the top.
    ScrolledUp(Box<WorkspaceModel>),
    /// The workspace over a model, the pointer over the element with a
    /// selector, so what its row shows on hover does.
    Pointing(Box<WorkspaceModel>, String),
    /// The workspace over a model, the element with a selector clicked, so
    /// the menu it opens shows.
    Clicked(Box<WorkspaceModel>, String),
    /// The workspace over a model, asking whether to update though this
    /// many threads are working.
    Restarting(Box<WorkspaceModel>, u64),
    /// The workspace over a model, with what its terminals show.
    Terminals(Box<WorkspaceModel>, Box<TerminalFixture>),
    /// A section of the settings window, scrolled to a heading.
    SettingsAt(Box<SettingsModel>, SectionId, &'static str),
    /// The settings window over a model, with text in its search box, on
    /// a section (`None`: the one it opens on).
    Settings(Box<SettingsModel>, &'static str, Option<SectionId>),
    /// The settings window's Keymap page, as the fixture's name says.
    Keymap(String),
    /// A preview function's sheet.
    Preview(PreviewFn),
}

fn component(name: &str) -> Option<Component> {
    match name {
        "tokens" => Some(Component::Preview(oneiric_ui::theme::preview::tokens)),
        "usage-meter" => Some(Component::Preview(oneiric_ui::components::usage::preview)),
        "auto-resume-menu" => Some(Component::Preview(oneiric_ui::views::auto_resume_preview)),
        "approval" => Some(Component::Preview(
            oneiric_ui::components::approval::preview,
        )),
        "update-menu" => updating_workspace(name)
            .map(|model| Component::Clicked(Box::new(model), selector::ACCOUNT_BUTTON.to_owned())),
        "update-asking" => {
            updating_workspace(name).map(|model| Component::Restarting(Box::new(model), 3))
        }
        _ if name.starts_with("update-") => {
            updating_workspace(name).map(|model| Component::Workspace(Box::new(model), ""))
        }
        _ if name.starts_with("settings-general") => update_fixture(name).map(|update| {
            let ms = unix_now_ms();
            let now = Now {
                ms,
                utc_offset_ms: utc_offset_ms(ms),
            };
            let model = SettingsModel::fixture_with_update(update, now);
            Component::Settings(Box::new(model), "", Some(SectionId::General))
        }),
        "settings-search" => Some(Component::Settings(
            Box::new(SettingsModel::fixture(LogLevel::Info)),
            "script",
            None,
        )),
        "settings-auto-resume" | "settings-auto-resume-off" => {
            let claude = oneiric_protocol::settings::ClaudeSettings {
                auto_resume: name == "settings-auto-resume",
                ..oneiric_protocol::settings::ClaudeSettings::default()
            };
            Some(Component::Settings(
                Box::new(SettingsModel::fixture_with_claude(claude, None)),
                "resume",
                None,
            ))
        }
        "settings-source-control"
        | "settings-source-control-set"
        | "settings-source-control-signed-out"
        | "settings-source-control-missing" => Some(Component::Settings(
            Box::new(source_control_fixture(name)),
            "",
            Some(SectionId::SourceControl),
        )),
        "settings-terminal" | "settings-terminal-arguments" | "settings-terminal-behavior" => {
            use oneiric_protocol::settings::{TerminalSettings, TerminalShell};
            let terminal = match name {
                "settings-terminal-arguments" => TerminalSettings {
                    shell: TerminalShell::WithArguments,
                    program: Some("/opt/homebrew/bin/fish".into()),
                    arguments: vec!["--login".into()],
                    ..TerminalSettings::default()
                },
                _ => TerminalSettings::default(),
            };
            let heading = match name {
                "settings-terminal-behavior" => "Behavior settings",
                _ => "Environment",
            };
            let model = SettingsModel::fixture_with_terminal(terminal);
            Some(Component::SettingsAt(
                Box::new(model),
                SectionId::Terminal,
                heading,
            ))
        }
        _ if name.starts_with("terminal-") => WorkspaceModel::fixture_terminals(name)
            .map(|(model, shown)| Component::Terminals(Box::new(model), Box::new(shown))),
        "settings-project" => projects_settings(
            SettingsScope::Project(ProjectId::new(1)),
            SectionId::Providers,
        ),
        "settings-project-overridden" => {
            projects_settings(SettingsScope::AllProjects, SectionId::SourceControl)
        }
        "settings-project-overridden-in-several" => {
            projects_settings(SettingsScope::AllProjects, SectionId::Providers)
        }
        "settings-project-source-control" => projects_settings(
            SettingsScope::Project(ProjectId::new(1)),
            SectionId::SourceControl,
        ),
        "settings-project-appearance" => projects_settings(
            SettingsScope::Project(ProjectId::new(1)),
            SectionId::Appearance,
        ),
        "settings-project-terminal" => {
            let mut model = SettingsModel::fixture_with_projects();
            model.set_scope(SettingsScope::Project(ProjectId::new(1)));
            Some(Component::SettingsAt(
                Box::new(model),
                SectionId::Terminal,
                "Environment",
            ))
        }
        "settings-appearance" => Some(Component::Settings(
            Box::new(SettingsModel::fixture(LogLevel::Info)),
            "",
            Some(SectionId::Appearance),
        )),
        "settings" | "settings-modified" | "settings-problems" | "settings-disconnected" => {
            settings_fixture(name).map(|model| {
                Component::Settings(Box::new(model), "", Some(SectionId::SourceControl))
            })
        }
        "settings-keymap"
        | "settings-keymap-recording"
        | "settings-keymap-refused"
        | "settings-keymap-conflict"
        | "settings-keymap-changed"
        | "settings-keymap-terminal"
        | "settings-keymap-search" => Some(Component::Keymap(name.to_owned())),
        _ if name.starts_with("settings-providers") => providers_fixture(name)
            .map(|model| Component::Settings(Box::new(model), "", Some(SectionId::Providers))),
        "project-renaming" => Some(Component::Renaming(
            Box::new(WorkspaceModel::fixture_with_projects()),
            Target::Project(ProjectId::new(2)),
        )),
        "thread-renaming" => {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.select_thread(ThreadId::new(4));
            Some(Component::Renaming(
                Box::new(model),
                Target::Thread(ThreadId::new(4)),
            ))
        }
        "delete-project" => Some(Component::Deleting(
            Box::new(WorkspaceModel::fixture_with_projects()),
            Target::Project(ProjectId::new(1)),
        )),
        "conversation-jump" => WorkspaceModel::fixture_conversation("conversation-history")
            .map(|model| Component::ScrolledUp(Box::new(model))),
        "subagent-row-stop" => WorkspaceModel::fixture_subagents("subagents-list")
            .map(|model| Component::Pointing(Box::new(model), selector::subagent("reports"))),
        "draft-checkout" | "draft-worktree" | "draft-issues" | "draft-bases" | "draft-no-git" => {
            draft(name).map(|(model, list)| Component::Draft(Box::new(model), list))
        }
        "composer-mentions" | "composer-commands" => {
            let typed = if name == "composer-mentions" {
                "@"
            } else {
                "/"
            };
            fixture("conversation-done")
                .map(|(model, _)| Component::Suggesting(Box::new(model), typed))
        }
        "command-palette" => Some(Component::Palette(Box::new(
            WorkspaceModel::fixture_with_projects(),
        ))),
        "model-picker" | "model-picker-draft" => {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.set_providers(&[claude_with_models()]);
            let mut settings = oneiric_protocol::settings::Settings::default();
            settings.providers.claude.model = Some("opus".into());
            model.set_settings(&settings, &[]);
            if name == "model-picker" {
                model.select_thread(ThreadId::new(4));
            } else {
                model.start_draft(Group::Project(ProjectId::new(1)));
            }
            Some(Component::Models(Box::new(model)))
        }
        "delete-thread" => Some(Component::Deleting(
            Box::new(WorkspaceModel::fixture_with_projects()),
            Target::Thread(ThreadId::new(3)),
        )),
        "settings-window-layout" => Some(Component::Settings(
            Box::new(SettingsModel::fixture(LogLevel::Info)),
            "",
            Some(SectionId::WindowLayout),
        )),
        "settings-auto-fetch" => {
            let git = oneiric_protocol::settings::GitSettings {
                auto_fetch: true,
                ..Default::default()
            };
            let model = Box::new(SettingsModel::fixture_with_git(git));
            let section = SectionId::WindowLayout;
            Some(Component::SettingsAt(model, section, "Git panel"))
        }
        "settings-project-git-panel" => {
            let mut model = Box::new(SettingsModel::fixture_with_projects());
            model.set_scope(SettingsScope::Project(ProjectId::new(1)));
            let section = SectionId::WindowLayout;
            Some(Component::SettingsAt(model, section, "Git panel"))
        }
        "title-bar-chevron"
        | "title-bar-names-hidden"
        | "changes-no-diff-stats"
        | "changes-commit-collapsed" => component("changes-list"),
        "history-absolute" | "history-iso" => component("history-commits"),
        "history-tooltip" => WorkspaceModel::fixture_history("history-commits")
            .map(|model| Component::Pointing(Box::new(model), selector::commit(1))),
        "title-bar-worktree" | "title-bar-tooltip" => {
            let model = in_worktree("Rate-limit the exports", "oneiric/rate-limit-exports")?;
            Some(if name == "title-bar-tooltip" {
                let branch = selector::TITLE_BAR_BRANCH.to_owned();
                Component::Pointing(Box::new(model), branch)
            } else {
                Component::Workspace(Box::new(model), "")
            })
        }
        "title-bar-long" => in_worktree(
            "Rate-limit the exports, retry the ones that failed with a backoff, and tell the \
             client in the response how long it has to wait before it may ask again",
            "oneiric/rate-limit-the-exports-and-retry-the-ones-that-failed",
        )
        .map(|model| Component::Workspace(Box::new(model), "")),
        _ => fixture(name).map(|(model, text)| Component::Workspace(Box::new(model), text)),
    }
}

/// The settings window with projects that override some of them, on
/// `section` for `scope`.
fn projects_settings(scope: SettingsScope, section: SectionId) -> Option<Component> {
    let mut model = SettingsModel::fixture_with_projects();
    model.show_providers(vec![claude_with_models()]);
    model.set_scope(scope);
    Some(Component::Settings(Box::new(model), "", Some(section)))
}

/// The window root around a workspace whose elements the driver finds.
struct Tracked(Entity<WorkspaceView>);

impl Render for Tracked {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        frame_root(cx).size_full().child(self.0.clone())
    }
}

/// The window root around a preview function.
struct Preview(PreviewFn);

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        (self.0)(window, cx)
    }
}

/// A settings window model.
fn settings_fixture(component: &str) -> Option<SettingsModel> {
    match component {
        "settings" => Some(SettingsModel::fixture(LogLevel::Info)),
        "settings-modified" => Some(SettingsModel::fixture_with_git(
            oneiric_protocol::settings::GitSettings {
                confirm_default_branch_commit: false,
                ..Default::default()
            },
        )),
        "settings-problems" => {
            let problem = "`log.level`: unknown variant `loud`, expected one of `error`, \
                           `warn`, `info`, `debug`, `trace`; using its default";
            let mut model = SettingsModel::fixture_with(
                LogLevel::Info,
                |status| status.problems.push(problem.into()),
                Vec::new(),
            );
            if let Some(SettingsChange::Write { id, .. }) =
                model.choose("log.level", "debug", ClientPreferences::default())
            {
                let rejected = CommandOutcome::Rejected(SETTINGS_CHANGED.into());
                model.write_outcome(id, rejected);
            }
            Some(model)
        }
        "settings-disconnected" => {
            let mut model = SettingsModel::default();
            model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
            Some(model)
        }
        _ => None,
    }
}

/// A settings window model for the Providers section: Claude's path, and
/// its setup as the daemon would have checked it.
fn providers_fixture(component: &str) -> Option<SettingsModel> {
    use oneiric_protocol::providers::{
        WireFoundBy, WireMissing, WireProgram, WireProviderStatus, WireSignIn, WireVersion,
    };
    use oneiric_protocol::settings::{ClaudePermissionMode, ClaudeSettings};
    use oneiric_protocol::usage::WireProvider;

    let status = |program, sign_in| {
        let asked =
            matches!(program, WireProgram::Found { .. }) && !matches!(sign_in, WireSignIn::Unknown);
        WireProviderStatus {
            provider: WireProvider::Claude,
            checking: false,
            checked_at_ms: Some(1),
            program,
            sign_in,
            models: if asked { claude_models() } else { Vec::new() },
        }
    };
    let found = |path: &str, found_by, version| WireProgram::Found {
        path: path.into(),
        found_by,
        version,
    };
    let installed = r"C:\Users\eryk\.local\bin\claude.exe";
    let tested = || WireVersion::Tested {
        version: "2.1.352".into(),
    };
    let pro = || WireSignIn::Plan {
        plan: "Claude Pro".into(),
    };
    let model =
        |path: Option<&str>, status| SettingsModel::fixture_with_provider(path, Some(status));
    match component {
        "settings-providers" => Some(model(
            None,
            status(
                found(installed, WireFoundBy::InstallFolder, tested()),
                pro(),
            ),
        )),
        "settings-providers-path" => {
            let path = r"D:\tools\claude\claude.exe";
            Some(model(
                Some(path),
                status(
                    found(path, WireFoundBy::Setting, tested()),
                    WireSignIn::Platform {
                        id: "bedrock".into(),
                        label: "Amazon Bedrock".into(),
                    },
                ),
            ))
        }
        "settings-providers-newer" => Some(model(
            None,
            status(
                found(
                    installed,
                    WireFoundBy::Path,
                    WireVersion::Newer {
                        version: "2.2.0".into(),
                        newest_tested: "2.1.352".into(),
                    },
                ),
                WireSignIn::Plan {
                    plan: "Claude Max".into(),
                },
            ),
        )),
        "settings-providers-too-old" => Some(model(
            None,
            status(
                found(
                    installed,
                    WireFoundBy::InstallFolder,
                    WireVersion::TooOld {
                        version: "2.0.14".into(),
                        oldest_tested: "2.1.352".into(),
                    },
                ),
                WireSignIn::Unknown,
            ),
        )),
        "settings-providers-not-found" => {
            let path = r"D:\tools\claude.exe";
            Some(model(
                Some(path),
                status(
                    WireProgram::Missing {
                        reason: WireMissing::NotAtPath,
                        path: Some(path.into()),
                    },
                    WireSignIn::Unknown,
                ),
            ))
        }
        "settings-providers-launcher" => Some(model(
            None,
            status(
                WireProgram::Missing {
                    reason: WireMissing::Launcher,
                    path: Some(r"C:\Users\eryk\AppData\Roaming\npm\claude.cmd".into()),
                },
                WireSignIn::Unknown,
            ),
        )),
        "settings-providers-no-plan" => Some(model(
            None,
            status(
                found(installed, WireFoundBy::InstallFolder, tested()),
                WireSignIn::NoPlan,
            ),
        )),
        "settings-providers-checking" => {
            let mut checking = status(
                found(installed, WireFoundBy::InstallFolder, tested()),
                pro(),
            );
            checking.checking = true;
            Some(model(None, checking))
        }
        "settings-providers-ask-failed" => Some(model(
            None,
            status(
                found(installed, WireFoundBy::InstallFolder, tested()),
                WireSignIn::Failed {
                    reason: "claude exited before answering initialize: Invalid API key".into(),
                },
            ),
        )),
        "settings-providers-version-unknown" => Some(model(
            None,
            status(
                found(
                    installed,
                    WireFoundBy::InstallFolder,
                    WireVersion::Unknown {
                        reason: "claude --version did not finish within 15s".into(),
                    },
                ),
                WireSignIn::Unknown,
            ),
        )),
        "settings-providers-defaults" | "settings-providers-bypass" => {
            let permission_mode = if component == "settings-providers-bypass" {
                ClaudePermissionMode::BypassPermissions
            } else {
                ClaudePermissionMode::AcceptEdits
            };
            Some(SettingsModel::fixture_with_claude(
                ClaudeSettings {
                    path: None,
                    model: Some("opus".into()),
                    permission_mode,
                    ..ClaudeSettings::default()
                },
                Some(status(
                    found(installed, WireFoundBy::InstallFolder, tested()),
                    pro(),
                )),
            ))
        }
        "settings-providers-disconnected" => {
            let mut model = SettingsModel::default();
            model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
            Some(model)
        }
        _ => None,
    }
}

/// A model and the text already typed into the composer.
/// A worktree's setup as the daemon lists it: `steps`, the failed one
/// with `failure` (its message and output); the script `pnpm install`.
fn setup_steps(
    steps: &[(WireSetupStepKind, WireSetupStepState)],
    failure: Option<(&str, &str)>,
) -> WireWorktreeSetup {
    let failed = |state| state == WireSetupStepState::Failed;
    WireWorktreeSetup {
        steps: steps
            .iter()
            .map(|&(step, state)| WireSetupStep {
                step,
                state,
                failure: failure.filter(|_| failed(state)).map(|(message, output)| {
                    WireSetupFailure {
                        message: message.into(),
                        output: output.into(),
                    }
                }),
            })
            .collect(),
        script: Some("pnpm install".into()),
        can_retry: steps.iter().any(|&(_, state)| failed(state)),
        can_skip: steps
            .iter()
            .any(|&(step, state)| step == WireSetupStepKind::RunScript && failed(state)),
    }
}

/// A draft in a project with the composer's pickers (ADR 0022): in the
/// current checkout, in a new worktree with an issue picked, with the
/// issue or base branch list open (returned), or in a project with no git,
/// which has none of them.
fn draft(component: &str) -> Option<(WorkspaceModel, Option<StartList>)> {
    let open = match component {
        "draft-issues" => Some(StartList::Issues),
        "draft-bases" => Some(StartList::Bases),
        "draft-checkout" | "draft-worktree" | "draft-no-git" => None,
        _ => return None,
    };
    let mut model = WorkspaceModel::fixture_with_projects();
    model.set_providers(&[claude_with_models()]);
    let mut settings = oneiric_protocol::settings::Settings::default();
    settings.providers.claude.model = Some("opus".into());
    model.set_settings(&settings, &[]);
    model.start_draft(Group::Project(ProjectId::new(1)));
    model.set_draft_worktree(component != "draft-checkout");
    if component == "draft-no-git"
        && let Some((_, first)) = model.first_start_search()
    {
        let none = StartPoints {
            no_repository: true,
            ..StartPoints::default()
        };
        model.start_points(first.id, Ok(none));
    }
    if matches!(component, "draft-worktree" | "draft-issues") {
        model.pick_start(StartPick::Issue(WireIssueRef {
            number: 418,
            title: "CSV export breaks on emoji".into(),
        }));
    }
    Some((model, open))
}

/// Answer what a composer's list asks for, as the daemon would.
fn found_at_once(
    view: &mut WorkspaceView,
    event: &WorkspaceEvent,
    cx: &mut Context<WorkspaceView>,
) {
    use oneiric_protocol::composer::{WireCommandOrigin, WireFoundFile, WireSlashCommand};
    match event {
        WorkspaceEvent::FindStartPoints { search, kind, .. } => {
            view.start_points(*search, Ok(start_points(*kind)), cx);
        }
        WorkspaceEvent::FindFiles { id, .. } => {
            let found = [
                ("src/server/middleware", true),
                ("src/server/middleware/rateLimit.ts", false),
                ("src/server/middleware/rateLimit.test.ts", false),
                ("src/server/routes/export.ts", false),
                ("package.json", false),
            ]
            .map(|(path, folder)| WireFoundFile {
                path: path.into(),
                folder,
            });
            view.files_found(*id, Ok(found.into()), cx);
        }
        WorkspaceEvent::ListCommands { id, .. } => {
            let command =
                |name: &str, hint: Option<&str>, description: &str, origin| WireSlashCommand {
                    name: name.into(),
                    description: description.into(),
                    argument_hint: hint.map(Into::into),
                    origin,
                };
            let found = vec![
                command(
                    "run-app",
                    None,
                    "Runs the app and drives its window",
                    WireCommandOrigin::Project,
                ),
                command(
                    "review",
                    Some("[pr]"),
                    "Review a pull request",
                    WireCommandOrigin::BuiltIn,
                ),
                command(
                    "explain",
                    None,
                    "Walk through how a part of the code works",
                    WireCommandOrigin::User,
                ),
                command(
                    "compact",
                    Some("[instructions]"),
                    "Summarize the conversation to free up context",
                    WireCommandOrigin::BuiltIn,
                ),
            ];
            view.commands_listed(*id, Ok(found), cx);
        }
        _ => {}
    }
}

/// What the daemon would find in a draft's project.
fn start_points(kind: WireStartKind) -> StartPoints {
    let points = match kind {
        WireStartKind::Branch => [
            ("main", true, "Eryk", 2, "Merge pull request #131"),
            ("release/2.4", true, "ana-r", 26, "Cut 2.4"),
            (
                "eng-412-rate-limit",
                false,
                "mo-k",
                75,
                "Count requests to /api/export in Redis, so every server sees the same number",
            ),
            ("docs/limits", false, "ana-r", 400, "Say what 429 means"),
        ]
        .map(
            |(name, local, author, hours, subject)| WireStartPoint::Branch {
                name: name.into(),
                local,
                commit: Some(oneiric_protocol::start::WireBranchCommit {
                    author: author.into(),
                    committed_at_ms: unix_now_ms() - hours * 60 * 60_000,
                    subject: subject.into(),
                }),
            },
        )
        .into(),
        WireStartKind::Issue => [
            (418, "CSV export breaks on emoji"),
            (421, "Retry failed exports with backoff"),
            (
                140,
                "Docs: rate limits for /api/export, and what a client sees past them",
            ),
        ]
        .map(|(number, title)| WireStartPoint::Issue {
            number,
            title: title.into(),
            branch: String::new(),
        })
        .into(),
        WireStartKind::PullRequest => Vec::new(),
    };
    StartPoints {
        no_repository: false,
        base: Some("origin/main".into()),
        points,
    }
}

/// Claude as the daemon reports it, with the models 2.1.352 lists.
fn claude_with_models() -> oneiric_protocol::providers::WireProviderStatus {
    use oneiric_protocol::providers::{WireFoundBy, WireProgram, WireSignIn, WireVersion};
    oneiric_protocol::providers::WireProviderStatus {
        provider: oneiric_protocol::usage::WireProvider::Claude,
        checking: false,
        checked_at_ms: Some(1),
        program: WireProgram::Found {
            path: "claude".into(),
            found_by: WireFoundBy::InstallFolder,
            version: WireVersion::Tested {
                version: "2.1.352".into(),
            },
        },
        sign_in: WireSignIn::Unknown,
        models: claude_models(),
    }
}

/// The models 2.1.352 lists, when it was asked.
fn claude_models() -> Vec<oneiric_protocol::providers::WireModel> {
    [
        ("default", "Default (recommended)"),
        ("opus", "Opus"),
        ("fable", "Fable"),
        ("sonnet", "Sonnet"),
        ("haiku", "Haiku"),
    ]
    .map(|(value, label)| oneiric_protocol::providers::WireModel {
        value: value.into(),
        label: label.into(),
        description: None,
        default: value == "default",
        efforts: if value == "haiku" {
            Vec::new()
        } else {
            ["low", "medium", "high", "xhigh", "max"]
                .map(Into::into)
                .into()
        },
    })
    .into()
}

fn fixture(component: &str) -> Option<(WorkspaceModel, &'static str)> {
    let disconnected = || {
        let mut model = WorkspaceModel::default();
        model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
        model
    };
    match component {
        "workspace" => Some((WorkspaceModel::fixture_with_projects(), "")),
        "workspace-long" => Some((WorkspaceModel::fixture(10_000), "")),
        "workspace-empty" => Some((disconnected(), "")),
        "first-run" => Some((WorkspaceModel::fixture(0), "")),
        "project-without-threads" => {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.upsert_project(&WireProject {
                project_id: ProjectId::new(9),
                name: "billing-service".into(),
                root: "C:\\work\\billing-service".into(),
                created_at_ms: 0,
                archived_at_ms: None,
                new_threads_in_worktree: false,
            });
            Some((model, ""))
        }
        "workspace-collapsed" => {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.toggle_group(Group::Project(ProjectId::new(1)));
            Some((model, ""))
        }
        "sidebar-collapsed" => {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.select_thread(ThreadId::new(4));
            model.toggle_sidebar();
            Some((model, ""))
        }
        "thread-selected" => {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.select_thread(ThreadId::new(4));
            Some((model, ""))
        }
        "thread-in-worktree" => Some((
            WorkspaceModel::fixture_with_worktree(WireWorktreeStatus::Ready {
                path: "C:\\Users\\you\\AppData\\Local\\Oneiric\\worktrees\\oneiric\\thread-4"
                    .into(),
            }),
            "",
        )),
        "thread-worktree-failed" => Some((
            WorkspaceModel::fixture_with_setup(
                WireWorktreeStatus::Failed {
                    message: "fatal: not a git repository (or any of the parent directories): .git"
                        .into(),
                    path: None,
                },
                Some(setup_steps(
                    &[
                        (
                            WireSetupStepKind::CreateWorktree,
                            WireSetupStepState::Failed,
                        ),
                        (WireSetupStepKind::CopyFiles, WireSetupStepState::Pending),
                        (WireSetupStepKind::RunScript, WireSetupStepState::Pending),
                    ],
                    Some((
                        "fatal: not a git repository (or any of the parent directories): .git",
                        "",
                    )),
                )),
                &[],
            ),
            "",
        )),
        "thread-setup-progress" => Some((
            WorkspaceModel::fixture_with_setup(
                WireWorktreeStatus::Creating,
                Some(setup_steps(
                    &[
                        (WireSetupStepKind::CreateWorktree, WireSetupStepState::Done),
                        (WireSetupStepKind::CopyFiles, WireSetupStepState::Running),
                        (WireSetupStepKind::RunScript, WireSetupStepState::Pending),
                    ],
                    None,
                )),
                &["Add a sidebar row for archived threads"],
            ),
            "",
        )),
        "thread-setting-up" => Some((
            WorkspaceModel::fixture_with_setup(
                WireWorktreeStatus::SettingUp {
                    path: "C:\\Users\\you\\AppData\\Local\\Oneiric\\worktrees\\oneiric\\thread-4"
                        .into(),
                    script: "pnpm install".into(),
                },
                Some(setup_steps(
                    &[
                        (WireSetupStepKind::CreateWorktree, WireSetupStepState::Done),
                        (WireSetupStepKind::CopyFiles, WireSetupStepState::Done),
                        (WireSetupStepKind::RunScript, WireSetupStepState::Running),
                    ],
                    None,
                )),
                &[],
            ),
            "",
        )),
        "thread-setup-failed" | "thread-setup-failed-retry" => Some((
            WorkspaceModel::fixture_with_setup(
                WireWorktreeStatus::Ready {
                    path: "C:\\Users\\you\\AppData\\Local\\Oneiric\\worktrees\\oneiric\\thread-4"
                        .into(),
                },
                Some(setup_steps(
                    &[
                        (WireSetupStepKind::CreateWorktree, WireSetupStepState::Done),
                        (WireSetupStepKind::CopyFiles, WireSetupStepState::Done),
                        (WireSetupStepKind::RunScript, WireSetupStepState::Failed),
                    ],
                    Some((
                        "The setup script exited with code 1.",
                        "Lockfile is up to date, resolution step is skipped\n\
                         Progress: resolved 1, reused 0, downloaded 0, added 0\n\
                         ERR_PNPM_NO_LOCKFILE  Cannot install with \"frozen-lockfile\" \
                         because pnpm-lock.yaml is absent",
                    )),
                )),
                if component == "thread-setup-failed-retry" {
                    &["Add a sidebar row for archived threads"]
                } else {
                    &[]
                },
            ),
            "",
        )),
        "thread-running" => Some((WorkspaceModel::fixture_with_turns(), "")),
        "thread-needs-approval" => Some((WorkspaceModel::fixture_with_approval(), "")),
        "thread-queued" => Some((WorkspaceModel::fixture_with_queue(false, false), "")),
        "thread-queue-sending" => Some((WorkspaceModel::fixture_with_queue(true, false), "")),
        "thread-queue-paused" => Some((WorkspaceModel::fixture_with_queue(false, true), "")),
        "sidebar-archived-finishing" => {
            let mut model = WorkspaceModel::fixture_with_archived();
            model.upsert_thread(&WireThread {
                ended_turn: None,
                created_by: None,
                context: None,
                effort: None,
                model: None,
                thread_id: ThreadId::new(3),
                project_id: None,
                title: "Draft release notes".into(),
                created_at_ms: unix_now_ms() - 4 * 60_000,
                archived_at_ms: Some(1),
                status: WireThreadStatus::Running,
                queue: Vec::new(),
                queue_paused: false,
                retry_turns: Vec::new(),
                approvals: Vec::new(),
                auto_resume: None,
                permission_mode: None,
                worktree: None,
                git: None,
                seed: None,
                terminal: None,
            });
            Some((model, ""))
        }
        "sidebar-archived" => Some((WorkspaceModel::fixture_with_archived(), "")),
        "workspace-usage" | "workspace-usage-limited" => {
            let (percent, status) = match component {
                "workspace-usage" => (38., WireUsageStatus::Allowed),
                _ => (100., WireUsageStatus::Limited),
            };
            let mut model = WorkspaceModel::fixture_with_projects();
            model.set_usage(Some(usage::fixture(percent, status, unix_now_ms())));
            Some((model, ""))
        }
        "composer-in-project" => {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.start_draft(Group::Project(ProjectId::new(2)));
            Some((model, "Port the sidebar's project groups"))
        }
        "composer-worktree" => {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.start_draft(Group::Project(ProjectId::new(2)));
            model.set_draft_worktree(true);
            Some((model, "Port the sidebar's project groups"))
        }
        "thread-seeded" => {
            let mut model = WorkspaceModel::fixture_with_projects();
            model.set_providers(&[claude_with_models()]);
            model.upsert_thread(&WireThread {
                ended_turn: None,
                created_by: None,
                terminal: None,
                context: None,
                effort: None,
                model: None,
                thread_id: ThreadId::new(40),
                project_id: Some(ProjectId::new(1)),
                title: "CSV export breaks on emoji".into(),
                created_at_ms: unix_now_ms() - 60_000,
                archived_at_ms: None,
                status: WireThreadStatus::Idle,
                queue: Vec::new(),
                queue_paused: false,
                retry_turns: Vec::new(),
                approvals: Vec::new(),
                auto_resume: None,
                permission_mode: None,
                worktree: Some(Box::new(oneiric_protocol::WireWorktree {
                    setup: None,
                    setup_failure: None,
                    branch: "418-csv-export-breaks-on-emoji".into(),
                    status: WireWorktreeStatus::Ready {
                        path: "C:\\oneiric\\worktrees\\app\\thread-40".into(),
                    },
                })),
                git: None,
                seed: Some(
                    "Issue #418: CSV export breaks on emoji\n\
                     https://github.com/acme/web/issues/418\n\n\
                     Exporting a name with an emoji in it fails with a 500."
                        .into(),
                ),
            });
            model.select_thread(ThreadId::new(40));
            Some((model, ""))
        }
        "composer-typed" => Some((WorkspaceModel::fixture(3), "Fix the login redirect")),
        "composer-rejected" => {
            let mut model = WorkspaceModel::fixture(3);
            if let Some((id, _)) = model.submit_create_thread("") {
                let rejected = CommandOutcome::Rejected("thread title must not be empty".into());
                model.command_outcome(id, rejected, "");
            }
            Some((model, ""))
        }
        "composer-not-sent" => {
            let mut model = disconnected();
            let _ = model.submit_create_thread("Fix the login redirect");
            Some((model, "Fix the login redirect"))
        }
        // The selected thread's conversation in each scenario of the
        // design canvas's Conversation page.
        _ => WorkspaceModel::fixture_conversation(component)
            .or_else(|| WorkspaceModel::fixture_subagents(component))
            .or_else(|| WorkspaceModel::fixture_changes(component))
            .or_else(|| WorkspaceModel::fixture_history(component))
            .or_else(|| WorkspaceModel::fixture_github(component))
            .or_else(|| WorkspaceModel::fixture_pull_requests(component))
            .map(|mut model| {
                model.set_providers(&[claude_with_models()]);
                (model, WorkspaceModel::fixture_typed(component))
            }),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let name = args.next().unwrap_or_default();
    let mut out: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--out", Some(path)) => out = Some(path.into()),
            _ => exit_with(&format!("unknown argument: {arg}")),
        }
    }
    let Some(component) = self::component(&name) else {
        exit_with(&format!(
            "usage: gallery <component> [--out file.png]; components: {COMPONENTS}"
        ));
    };
    let tall = name.starts_with("pull-request-");
    let replying = name == "pull-request-replying";
    let tooltip = name.ends_with("-tooltip");
    gpui_platform::application()
        .with_assets(oneiric_ui::assets::Assets)
        .run(move |cx: &mut App| {
            if let Err(err) = oneiric_ui::init(cx) {
                exit_with(&format!("cannot start the UI: {err}"));
            }
            let (title_bar, git_panel) = window_layout(&name);
            set_preferences(title_bar, cx);
            set_preferences(git_panel, cx);
            // As the app binds them, so what shows a key does.
            oneiric_ui::keymap::set(shortcuts(&name), cx);
            // As the app sets them, so the title bar shows its menus.
            cx.set_menus(oneiric_ui::views::app_menus());
            let window_size = match component {
                // As tall as board 6, so all of a pull request shows.
                Component::Workspace(..) if tall => size(px(1200.0), px(1326.0)),
                Component::Workspace(..)
                | Component::Renaming(..)
                | Component::Deleting(..)
                | Component::Palette(..)
                | Component::Models(..)
                | Component::Draft(..)
                | Component::Pointing(..)
                | Component::Clicked(..)
                | Component::Restarting(..)
                | Component::Suggesting(..)
                | Component::Terminals(..)
                | Component::ScrolledUp(..) => size(px(1200.0), px(720.0)),
                // Tall enough for its settings and both lists.
                Component::Settings(_, _, Some(SectionId::SourceControl)) => {
                    size(SETTINGS_WINDOW.width, px(1000.0))
                }
                Component::Settings(_, _, Some(SectionId::WindowLayout)) => {
                    size(SETTINGS_WINDOW.width, px(1060.0))
                }
                Component::Settings(..) | Component::Keymap(_) => SETTINGS_WINDOW,
                Component::SettingsAt(..) => size(px(960.0), px(980.0)),
                Component::Preview(_) => size(px(1280.0), px(980.0)),
            };
            let bounds = Bounds::centered(None, window_size, cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // As the app opens its windows: they draw their own
                    // title bars.
                    titlebar: Some(TitlebarOptions {
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    // A dialog slides in, and a list opens once the window
                    // is drawn: capture it once it is still.
                    let settle = matches!(
                        component,
                        Component::Deleting(..)
                            | Component::Restarting(..)
                            | Component::Palette(..)
                            | Component::Models(..)
                            | Component::Draft(..)
                            | Component::Suggesting(..)
                            | Component::SettingsAt(..)
                            | Component::Keymap(_)
                    );
                    if let Some(path) = out {
                        if let Component::Pointing(_, selector) | Component::Clicked(_, selector) =
                            &component
                        {
                            let clicks = matches!(component, Component::Clicked(..));
                            let selector = selector.clone();
                            let handle = window.window_handle();
                            window
                                .spawn(cx, async move |cx| {
                                    cx.background_executor().timer(DIALOG_SETTLE).await;
                                    let done = if clicks {
                                        click(&selector, handle, cx).await
                                    } else {
                                        point_at(&selector, handle, cx).await
                                    };
                                    if let Err(err) = done {
                                        exit_with(&err);
                                    }
                                    if tooltip {
                                        cx.background_executor().timer(TOOLTIP_DELAY).await;
                                    }
                                    if clicks {
                                        cx.background_executor().timer(DIALOG_SETTLE).await;
                                    }
                                    let _ = cx.update(|window, _| {
                                        schedule_capture(window, path);
                                        window.refresh();
                                    });
                                })
                                .detach();
                        } else if settle {
                            window
                                .spawn(cx, async move |cx| {
                                    cx.background_executor().timer(DIALOG_SETTLE).await;
                                    let _ = cx.update(|window, _| {
                                        schedule_capture(window, path);
                                        window.refresh();
                                    });
                                })
                                .detach();
                        } else {
                            schedule_capture(window, path);
                        }
                    }
                    match component {
                        Component::Workspace(model, composer_text) => {
                            // With a thread selected, the text is typed in
                            // its composer; else in the draft's.
                            let in_thread = model.selected_thread().is_some();
                            let view = cx.new(|cx| {
                                let mut view = WorkspaceView::new(*model, window, cx);
                                if in_thread {
                                    view.set_message_text(composer_text, window, cx);
                                } else {
                                    view.set_composer_text(composer_text, window, cx);
                                }
                                if replying {
                                    // Its last block: where the answer is
                                    // being written is below the fold.
                                    view.scroll_pull_request_to(usize::MAX, cx);
                                }
                                view
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Pointing(model, _) | Component::Clicked(model, _) => {
                            // Before the first frame, so it records it.
                            oneiric_automation::registry::install();
                            let view = cx.new(|cx| WorkspaceView::new(*model, window, cx));
                            let view = cx.new(|_| Tracked(view));
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Terminals(model, shown) => {
                            let view = cx.new(|cx| {
                                let mut view = WorkspaceView::new(*model, window, cx);
                                view.show_terminal_fixture(*shown, window, cx);
                                view
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::SettingsAt(model, section, heading) => {
                            let model = cx.new(|_| *model);
                            let view = cx.new(|cx| {
                                let mut view = SettingsView::new(model, window, cx);
                                view.open_group(section, heading, window, cx);
                                view
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::ScrolledUp(model) => {
                            let view = cx.new(|cx| {
                                let mut view = WorkspaceView::new(*model, window, cx);
                                view.scroll_conversation_to_top();
                                view
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Renaming(model, target) => {
                            let view = cx.new(|cx| {
                                let mut view = WorkspaceView::new(*model, window, cx);
                                view.start_rename(target, window, cx);
                                view
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Restarting(model, threads) => {
                            let view = cx.new(|cx| WorkspaceView::new(*model, window, cx));
                            window.defer(cx, move |window, cx| {
                                confirm_restart(threads, |_| {}, window, cx);
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Deleting(model, target) => {
                            let view = cx.new(|cx| WorkspaceView::new(*model, window, cx));
                            let asking = view.clone();
                            // The dialog opens in the window's root, once
                            // there is one.
                            window.defer(cx, move |window, cx| {
                                asking.update(cx, |view, cx| {
                                    view.confirm_delete(target, window, cx);
                                });
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Draft(model, list) => {
                            let view = cx.new(|cx| {
                                let view = WorkspaceView::new(*model, window, cx);
                                // What it asks to find is found at once.
                                cx.subscribe_self(|view: &mut WorkspaceView, event, cx| {
                                    if let WorkspaceEvent::FindStartPoints {
                                        search, kind, ..
                                    } = event
                                    {
                                        view.start_points(*search, Ok(start_points(*kind)), cx);
                                    }
                                })
                                .detach();
                                view
                            });
                            let opening = view.clone();
                            window.defer(cx, move |window, cx| {
                                if let Some(list) = list {
                                    opening.update(cx, |view, cx| {
                                        view.open_start_list(list, window, cx);
                                    });
                                }
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Suggesting(model, typed) => {
                            let view = cx.new(|cx| {
                                let view = WorkspaceView::new(*model, window, cx);
                                cx.subscribe_self(found_at_once).detach();
                                view
                            });
                            let typing = view.clone();
                            window.defer(cx, move |window, cx| {
                                typing.update(cx, |view, cx| {
                                    view.type_in_composer(typed, window, cx);
                                });
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Models(model) => {
                            let view = cx.new(|cx| WorkspaceView::new(*model, window, cx));
                            let opening = view.clone();
                            window.defer(cx, move |window, cx| {
                                opening.update(cx, |view, cx| view.open_model_picker(window, cx));
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Palette(model) => {
                            let view = cx.new(|cx| WorkspaceView::new(*model, window, cx));
                            let opening = view.clone();
                            window.defer(cx, move |window, cx| {
                                opening
                                    .update(cx, |view, cx| view.open_command_palette(window, cx));
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Settings(model, query, section) => {
                            let model = cx.new(|_| *model);
                            let view = cx.new(|cx| {
                                let mut view = SettingsView::new(model, window, cx);
                                if let Some(section) = section {
                                    view.select(section, window, cx);
                                }
                                view.set_query(query, window, cx);
                                view
                            });
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Keymap(name) => {
                            let view = cx.new(|cx| keymap_page(&name, window, cx));
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                        Component::Preview(preview) => {
                            let view = cx.new(|_| Preview(preview));
                            cx.new(|cx| Root::new(view, window, cx))
                        }
                    }
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

/// The shortcuts in effect in the component `name`: the default ones, but
/// where changed ones are shown.
fn shortcuts(name: &str) -> Keymap {
    if name != "settings-keymap-changed" {
        return Keymap::default();
    }
    let change = |context, keys: &str, id: &str| {
        Some(Change {
            context,
            keys: Keys::parse(keys)?,
            command: command_at(id),
        })
    };
    let changes = [
        change(Where::OutsideTerminals, "ctrl-n", "workspace::NewThread"),
        // No command: the keys do nothing.
        change(Where::OutsideTerminals, "ctrl-o", ""),
        change(
            Where::TerminalPanel,
            "ctrl-k",
            "terminal_panel::SplitTerminal",
        ),
    ];
    Keymap::with_changes(&changes.into_iter().flatten().collect::<Vec<_>>())
}

/// The settings window on its Keymap page, in the state `name` says.
fn keymap_page(
    name: &str,
    window: &mut gpui::Window,
    cx: &mut Context<SettingsView>,
) -> SettingsView {
    let model = cx.new(|_| {
        let mut model = SettingsModel::fixture(LogLevel::Info);
        if name == "settings-keymap-changed" {
            model.show_keymap_problems(vec![
                "“ctrl-2”: there is no command “workspace::Fly”.".to_owned(),
            ]);
        }
        model
    });
    let mut view = SettingsView::new(model, window, cx);
    view.select(SectionId::Keymap, window, cx);
    view.toggle_section(SectionId::Keymap, cx);
    let mut press = |view: &mut SettingsView, keys: Option<&str>| {
        view.record(commands::COMMAND_PALETTE, Some(0), window, cx);
        if let Some(keys) = keys.and_then(Keys::parse) {
            let press = Press {
                keys,
                types_text: false,
                fields_use: false,
            };
            view.press(&press, cx);
        }
    };
    match name {
        "settings-keymap-recording" => press(&mut view, None),
        "settings-keymap-refused" => press(&mut view, Some("j")),
        "settings-keymap-conflict" => press(&mut view, Some("ctrl-o")),
        "settings-keymap-terminal" => {
            view.open_group(SectionId::Keymap, "In a terminal", window, cx);
        }
        "settings-keymap-search" => view.set_query("ctrl+shift", window, cx),
        _ => {}
    }
    view
}

/// Move the pointer to the element with `selector`.
async fn point_at(
    selector: &str,
    window: gpui::AnyWindowHandle,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    let frame = driver::fresh_frame(window, cx).await?;
    let (_, gesture) = driver::hover(&frame, selector)?;
    driver::perform(gesture, window, cx).await
}

/// Click the element with `selector`.
async fn click(
    selector: &str,
    window: gpui::AnyWindowHandle,
    cx: &mut gpui::AsyncApp,
) -> Result<(), String> {
    let frame = driver::fresh_frame(window, cx).await?;
    let (_, gesture) = driver::click(&frame, selector)?;
    driver::perform(gesture, window, cx).await
}

/// How long a dialog takes to slide in, and then some.
const DIALOG_SETTLE: std::time::Duration = std::time::Duration::from_millis(600);

/// How long the pointer rests before a tooltip shows, and then some.
const TOOLTIP_DELAY: std::time::Duration = std::time::Duration::from_millis(1200);

/// Capture two frames from now, so layout and text have settled.
fn schedule_capture(window: &mut gpui::Window, path: PathBuf) {
    window.on_next_frame(move |window, _cx| {
        window.on_next_frame(move |window, cx| {
            let result = window.render_to_image().and_then(|image| {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                image.save(&path).map_err(Into::into)
            });
            match result {
                Ok(()) => {
                    println!("saved {}", path.display());
                    cx.quit();
                }
                Err(err) => exit_with(&format!("capture failed: {err:#}")),
            }
        });
    });
}

fn exit_with(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(2);
}
