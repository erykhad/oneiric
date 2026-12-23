//! The settings window, through the desktop app's real wiring against a
//! real in-process daemon (see `click_through.rs`): it opens from the
//! account menu and from `Ctrl+,`, shows the daemon's
//! settings, writes a change into the daemon's `settings.json`, resets one,
//! and closes with Esc, or with the main window. Its theme is the app's
//! own: chosen there, it applies to every window and is kept in the app's
//! preferences for the next start, as those about the title bar and the git
//! panel are.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use gpui::{TestAppContext, VisualTestContext};
use oneiric::AppView;
use oneiric::preferences::FILE_NAME;
use oneiric::test_support::{Daemon, click, open_root, wait_for_app};
use oneiric_protocol::{ProjectId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::preferences::preferences;
use oneiric_ui::theme::{self, ActiveColors as _};
use oneiric_ui::view_model::ThemeId;
use oneiric_ui::view_model::git_panel::{FileView, GitPanelPreferences};
use oneiric_ui::view_model::settings::card::CardList;
use oneiric_ui::view_model::settings::scope::{ALL_PROJECTS, SettingsScope};
use oneiric_ui::view_model::settings::{
    ClientPreferences, RowControl, SectionId, SettingsChange, THEME_KEY,
};
use oneiric_ui::view_model::title_bar::TitleBarPreferences;
use oneiric_ui::views::WorkspaceEvent;
use oneiric_ui::views::settings::{SettingsEvent, SettingsView};

/// What opens the settings by default.
pub(super) const OPEN_SETTINGS_KEY: &str = if cfg!(target_os = "macos") {
    "cmd-,"
} else {
    "ctrl-,"
};

/// The setting these tests change: a switch, on by default.
const GUARD: &str = "git.confirmDefaultBranchCommit";

/// Whether the settings window shows [`GUARD`] on, once it has a value.
fn shown_guard(app: &AppView, cx: &gpui::App) -> Option<bool> {
    let settings = app.settings().read(cx);
    let page = settings.page(SectionId::SourceControl, "", ClientPreferences::default());
    match page.rows.iter().find(|row| row.key == GUARD)?.control {
        RowControl::Switch(on) => on,
        _ => None,
    }
}

/// A selector built at run time, as `click` needs a `'static` one.
pub(super) fn leak(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

/// A test context for the open settings window.
pub(super) fn settings_window(
    cx: &mut VisualTestContext,
    app: &gpui::Entity<AppView>,
) -> VisualTestContext {
    wait_for_app(cx, app, "the settings window", |app, _| {
        app.settings_window().is_some()
    });
    let handle = cx.update(|_, cx| app.read(cx).settings_window()).unwrap();
    VisualTestContext::from_window(handle.into(), cx)
}

/// Open Source Control, once git was checked: what the check finds shows over
/// git's own settings, and moves them down as it comes.
fn open_source_control(
    cx: &mut VisualTestContext,
    app: &gpui::Entity<AppView>,
    settings: &mut VisualTestContext,
) {
    wait_for_app(cx, app, "git to be checked", |app, cx| {
        let settings = app.settings().read(cx);
        let page = settings.page(SectionId::SourceControl, "", ClientPreferences::default());
        page.source_control
            .is_some_and(|found| match found.version_control {
                CardList::Cards(cards) => cards.iter().all(|card| card.can_check),
                CardList::Placeholder(_) => false,
            })
    });
    let section = selector::settings_section(SectionId::SourceControl.as_str());
    click(settings, leak(section));
    settings.run_until_parked();
}

fn wait_for_file(daemon: &Daemon, text: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let file = std::fs::read_to_string(daemon.settings_file()).unwrap_or_default();
        if file.contains(text) {
            return file;
        }
        assert!(Instant::now() < deadline, "no {text:?} in: {file}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui::test]
fn turning_a_switch_writes_it_to_the_daemon(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    std::fs::write(
        daemon.settings_file(),
        "{\n  // mine\n  \"git\": { \"setupScript\": \"pnpm i\" }\n}\n",
    )
    .unwrap();
    let (app, cx) = open_root(cx, &daemon);
    wait_for_app(cx, &app, "the settings", |app, cx| {
        shown_guard(app, cx) == Some(true)
    });

    // From the account menu: open it, pick its first item.
    click(cx, selector::ACCOUNT_BUTTON);
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    let mut settings = settings_window(cx, &app);
    // It opens on General.
    open_source_control(cx, &app, &mut settings);
    click(&mut settings, leak(selector::settings_switch(GUARD)));

    let file = wait_for_file(&daemon, "\"confirmDefaultBranchCommit\": false");
    assert!(file.contains("// mine"), "{file}");
    wait_for_app(cx, &app, "the switch to turn", |app, cx| {
        shown_guard(app, cx) == Some(false)
    });

    settings.simulate_keystrokes("escape");
    wait_for_app(cx, &app, "the window to close", |app, _| {
        app.settings_window().is_none()
    });
}

#[gpui::test]
fn the_shortcut_opens_the_window_once(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    let windows = cx.windows().len();

    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    settings.run_until_parked();
    assert_eq!(cx.windows().len(), windows + 1);

    // Again: the open window comes forward; no second one opens.
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), windows + 1);

    settings.simulate_keystrokes("escape");
    wait_for_app(cx, &app, "the window to close", |app, _| {
        app.settings_window().is_none()
    });
    assert_eq!(cx.windows().len(), windows);
}

#[gpui::test]
fn reset_removes_the_setting_from_the_file(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    std::fs::write(
        daemon.settings_file(),
        "{\n  // mine\n  \"git\": { \"confirmDefaultBranchCommit\": false }\n}\n",
    )
    .unwrap();
    let (app, cx) = open_root(cx, &daemon);
    wait_for_app(cx, &app, "the settings", |app, cx| {
        shown_guard(app, cx) == Some(false)
    });

    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    open_source_control(cx, &app, &mut settings);
    click(&mut settings, leak(selector::settings_reset(GUARD)));

    wait_for_app(cx, &app, "the default", |app, cx| {
        shown_guard(app, cx) == Some(true)
    });
    let file = std::fs::read_to_string(daemon.settings_file()).unwrap();
    assert!(file.contains("// mine"), "{file}");
    assert!(!file.contains("confirm"), "{file}");
    // Nothing is left to reset.
    settings.run_until_parked();
    assert!(
        settings
            .debug_bounds(leak(selector::settings_reset(GUARD)))
            .is_none()
    );
}

/// The settings window's scope, by what its bar says.
fn scope(app: &AppView, cx: &gpui::App) -> String {
    app.settings().read(cx).scope_bar().label
}

/// Make `folder` a project called `name`, as another client would.
fn create_project(daemon: &Daemon, folder: &std::path::Path, name: &str) {
    daemon.send(WireCommand::CreateProject {
        root: folder.to_str().unwrap().to_owned(),
        name: Some(name.to_owned()),
    });
}

/// A project chosen in the bar over the page has its own settings: a
/// switch turned there is written for it alone, the user's row then names
/// it and goes to it, and Reset takes the override out again.
#[gpui::test]
fn a_project_overrides_a_setting(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let folder = tempfile::tempdir().unwrap();
    create_project(&daemon, folder.path(), "acme-web");
    let (app, cx) = open_root(cx, &daemon);
    wait_for_app(cx, &app, "the project's settings", |app, cx| {
        shown_guard(app, cx) == Some(true) && app.settings().read(cx).scope_bar().options.len() == 2
    });
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    open_source_control(cx, &app, &mut settings);

    // All projects, then acme-web.
    click(&mut settings, selector::SETTINGS_SCOPE);
    settings.run_until_parked();
    settings.simulate_keystrokes("down down enter");
    wait_for_app(cx, &app, "the project's scope", |app, cx| {
        scope(app, cx) == "acme-web"
    });
    click(&mut settings, leak(selector::settings_switch(GUARD)));
    wait_for_file(&daemon, "\"confirmDefaultBranchCommit\": false");
    wait_for_app(cx, &app, "the switch to turn", |app, cx| {
        shown_guard(app, cx) == Some(false)
    });

    // Back to all projects, where the user's own is as it was.
    click(&mut settings, selector::SETTINGS_SCOPE);
    settings.run_until_parked();
    settings.simulate_keystrokes("down enter");
    wait_for_app(cx, &app, "all projects", |app, cx| {
        shown_guard(app, cx) == Some(true)
    });
    click(&mut settings, leak(selector::settings_reach(GUARD)));
    wait_for_app(cx, &app, "the project's scope again", |app, cx| {
        scope(app, cx) == "acme-web"
    });
    click(&mut settings, leak(selector::settings_reset(GUARD)));
    wait_for_app(cx, &app, "the user's setting again", |app, cx| {
        shown_guard(app, cx) == Some(true)
    });
    let file = std::fs::read_to_string(daemon.settings_file()).unwrap();
    assert!(!file.contains("projects"), "{file}");

    // The project goes, and its scope with it.
    daemon.send(WireCommand::DeleteProject {
        project_id: ProjectId::new(1),
        thread_ids: Vec::new(),
    });
    wait_for_app(cx, &app, "all projects again", |app, cx| {
        scope(app, cx) == ALL_PROJECTS
    });
}

/// Text typed for one scope is not carried into another.
#[gpui::test]
fn what_is_typed_stays_in_its_scope(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let folder = tempfile::tempdir().unwrap();
    create_project(&daemon, folder.path(), "acme-web");
    let (app, cx) = open_root(cx, &daemon);
    wait_for_app(cx, &app, "the project's settings", |app, cx| {
        shown_guard(app, cx) == Some(true) && app.settings().read(cx).scope_bar().options.len() == 2
    });
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    open_source_control(cx, &app, &mut settings);
    click(
        &mut settings,
        leak(selector::settings_field("git.setupScript")),
    );
    settings.simulate_input("npm ci");
    // The scope changes under the field, with nothing else clicked.
    let project = SettingsScope::Project(ProjectId::new(1));
    cx.update(|_, cx| {
        app.read(cx).settings().clone().update(cx, |model, cx| {
            model.set_scope(project);
            cx.notify();
        });
    });
    settings.run_until_parked();
    settings.simulate_keystrokes("enter");
    settings.run_until_parked();
    // A write that is made, so there is a file to look at.
    click(&mut settings, leak(selector::settings_switch(GUARD)));
    let file = wait_for_file(&daemon, "\"confirmDefaultBranchCommit\": false");
    assert!(!file.contains("npm ci"), "{file}");
}

#[gpui::test]
fn closing_the_main_window_closes_settings_too(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    settings_window(cx, &app);
    let settings: gpui::AnyWindowHandle = cx
        .update(|_, cx| app.read(cx).settings_window())
        .unwrap()
        .into();
    assert!(cx.windows().contains(&settings));
    // Only the main window keeps the app's view alive.
    drop(app);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(!cx.windows().contains(&settings));
}

/// The app's client preferences file, in the daemon's temporary config
/// directory (see `open_root`).
fn preferences_file(daemon: &Daemon) -> std::path::PathBuf {
    daemon.settings_file().with_file_name(FILE_NAME)
}

/// Open the settings on Appearance and choose `theme` there.
fn choose_theme(cx: &mut VisualTestContext, app: &gpui::Entity<AppView>, theme: ThemeId) {
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, app);
    click(
        &mut settings,
        leak(selector::settings_section(SectionId::Appearance.as_str())),
    );
    click(
        &mut settings,
        leak(selector::settings_choice(THEME_KEY, theme.id())),
    );
}

#[gpui::test]
fn choosing_a_theme_applies_it_and_keeps_it(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    choose_theme(cx, &app, ThemeId::TokyoNight);

    wait_for_app(cx, &app, "the theme", |_, cx| {
        theme::active_theme(cx) == ThemeId::TokyoNight
    });
    cx.update(|_, cx| {
        let tokyo = theme::colors_of(ThemeId::TokyoNight, cx).background;
        assert_eq!(cx.colors().background, tokyo);
    });
    // The save runs on the app's executor: wait while it runs.
    let file = preferences_file(&daemon);
    wait_for_app(cx, &app, "the theme to be kept", |_, _| {
        std::fs::read_to_string(&file).is_ok_and(|text| text.contains("\"tokyo-night\""))
    });
    cx.update(|_, cx| assert_eq!(app.read(cx).settings().read(cx).theme_notice(), None));
}

/// A preferences file the app cannot read is the person's to fix: the
/// theme still applies, the window says why it was not kept, and the file
/// is left as it was.
#[gpui::test]
fn a_theme_that_cannot_be_kept_still_applies_and_says_why(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let file = preferences_file(&daemon);
    std::fs::write(&file, "{ broken").unwrap();
    let (app, cx) = open_root(cx, &daemon);
    choose_theme(cx, &app, ThemeId::Graphite);

    wait_for_app(cx, &app, "the notice", |app, cx| {
        theme::active_theme(cx) == ThemeId::Graphite
            && app
                .settings()
                .read(cx)
                .theme_notice()
                .is_some_and(|notice| notice.contains("not valid JSON"))
    });
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ broken");
}

/// The Window & Layout page's preferences, and the Changes tab's View
/// Options menu, change the same values: in effect at once in every window,
/// and kept.
#[gpui::test]
fn the_git_panel_is_changed_from_the_settings_and_from_its_menu(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let file = preferences_file(&daemon);
    std::fs::write(&file, r#"{ "titleBar": { "accountButton": "chevron" } }"#).unwrap();
    let (app, cx) = open_root(cx, &daemon);
    let kept = |cx: &mut VisualTestContext, what: &str, expected: serde_json::Value| {
        wait_for_app(cx, &app, what, |_, _| {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|now| now == expected)
        });
    };
    // The chevron opens the same menu.
    click(cx, selector::ACCOUNT_BUTTON);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let mut settings = settings_window(cx, &app);
    click(
        &mut settings,
        leak(selector::settings_section(SectionId::WindowLayout.as_str())),
    );
    click(
        &mut settings,
        leak(selector::settings_switch("titleBar.showBranchName")),
    );
    kept(
        cx,
        "the switch to be kept",
        serde_json::json!({ "titleBar": { "accountButton": "chevron", "showBranchName": false } }),
    );

    let tree = GitPanelPreferences {
        view: FileView::Tree,
        ..GitPanelPreferences::default()
    };
    cx.update(|_, cx| {
        let workspace = app.read(cx).workspace().clone();
        workspace.update(cx, |_, cx| cx.emit(WorkspaceEvent::ChangeGitPanel(tree)));
    });
    kept(
        cx,
        "the menu's choice to be kept",
        serde_json::json!({
            "titleBar": { "accountButton": "chevron", "showBranchName": false },
            "gitPanel": { "view": "tree" },
        }),
    );
    cx.update(|_, cx| {
        assert_eq!(preferences::<GitPanelPreferences>(cx), tree);
        assert!(!preferences::<TitleBarPreferences>(cx).show_branch_name);
    });
}

#[gpui::test]
fn the_app_starts_in_the_theme_it_kept(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    std::fs::write(preferences_file(&daemon), r#"{ "theme": "everforest" }"#).unwrap();
    let (_, cx) = open_root(cx, &daemon);
    cx.update(|_, cx| assert_eq!(theme::active_theme(cx), ThemeId::Everforest));
}

/// Closing the main window drops the app's view; a save it started just
/// before still runs, and quitting waits for it.
#[gpui::test]
fn a_theme_chosen_just_before_closing_is_kept(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    settings_window(cx, &app);
    let handle = cx.update(|_, cx| app.read(cx).settings_window()).unwrap();
    let view = cx.update(|_, cx| {
        handle
            .update(cx, |root, _, _| root.view().clone())
            .unwrap()
            .downcast::<SettingsView>()
            .unwrap()
    });
    // Ask for the theme, then close the main window before anything else
    // runs: a click would let the save finish first.
    cx.update(|_, cx| {
        view.update(cx, |_, cx| {
            cx.emit(SettingsEvent::Change(SettingsChange::Theme(ThemeId::Delta)));
        });
    });
    drop(app);
    cx.update(|window, _| window.remove_window());

    let file = preferences_file(&daemon);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        if text.contains("\"delta\"") {
            break;
        }
        assert!(Instant::now() < deadline, "not kept: {text:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The Providers page shows Claude's setup as the daemon checked it (the test daemon finds no claude), and Check again asks it
/// to check again.
#[gpui::test]
fn the_providers_page_checks_claudes_setup(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    let providers = SectionId::Providers;
    click(
        &mut settings,
        leak(selector::settings_section(providers.as_str())),
    );
    let headline = |app: &AppView, cx: &gpui::App| {
        app.settings()
            .read(cx)
            .page(providers, "", Default::default())
            .providers
            .and_then(|list| match list {
                CardList::Cards(cards) => cards.first().map(|card| card.headline.clone()),
                CardList::Placeholder(_) => None,
            })
    };
    wait_for_app(cx, &app, "Claude's setup", |app, cx| {
        headline(app, cx).as_deref() == Some("Not found")
    });
    settings.run_until_parked();
    let check = leak(selector::settings_provider_check("claude"));
    assert!(settings.debug_bounds(check).is_some());
    click(&mut settings, check);
    // The daemon checks again and finds what it found before.
    wait_for_app(cx, &app, "Claude's setup again", |app, cx| {
        headline(app, cx).as_deref() == Some("Not found")
    });

    // Its settings fold away with its card, which a check did not fold.
    let path = leak(selector::settings_change("providers.claude.path"));
    let toggle = leak(selector::settings_card_toggle("claude"));
    settings.run_until_parked();
    assert!(settings.debug_bounds(path).is_some());
    click(&mut settings, toggle);
    settings.run_until_parked();
    assert!(settings.debug_bounds(path).is_none());
    click(&mut settings, toggle);
    settings.run_until_parked();
    assert!(settings.debug_bounds(path).is_some());
}

/// The sidebar lists a section's headings by its chevron alone, and one of
/// them opens its page there. The shell is chosen in a menu, which brings up
/// what goes with the choice.
#[gpui::test]
fn the_shell_is_chosen_under_the_terminals_headings(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    wait_for_app(cx, &app, "the settings", |app, cx| {
        shown_guard(app, cx).is_some()
    });
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    let shows = |settings: &mut VisualTestContext, selector: String| {
        settings.run_until_parked();
        settings.debug_bounds(leak(selector)).is_some()
    };
    let environment = || selector::settings_group("Environment");
    let shell = || selector::settings_menu("terminal.shell");
    let toggle = leak(selector::settings_section_toggle("terminal"));

    assert!(!shows(&mut settings, environment()));
    click(&mut settings, toggle);
    assert!(shows(&mut settings, environment()));
    assert!(!shows(&mut settings, shell()), "its page is not open yet");
    click(&mut settings, toggle);
    assert!(!shows(&mut settings, environment()));

    click(&mut settings, toggle);
    click(&mut settings, leak(environment()));
    assert!(shows(&mut settings, shell()));
    let program = || selector::settings_change("terminal.program");
    assert!(!shows(&mut settings, program()));
    click(&mut settings, leak(shell()));
    settings.run_until_parked();
    settings.simulate_keystrokes("down down enter");
    wait_for_file(&daemon, "\"program\"");
    wait_for_app(cx, &app, "the choice", |app, cx| {
        let settings = app.settings().read(cx);
        let page = settings.page(SectionId::Terminal, "", ClientPreferences::default());
        page.rows.iter().any(|row| row.key == "terminal.program")
    });
    assert!(shows(&mut settings, program()));
    let arguments = selector::settings_field("terminal.arguments");
    assert!(!shows(&mut settings, arguments));
}

/// A heading of a page that is not open yet: the page opens there, and is
/// drawn there without anything else happening.
#[gpui::test]
fn a_heading_far_down_another_page_is_scrolled_to(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    wait_for_app(cx, &app, "the settings", |app, cx| {
        shown_guard(app, cx).is_some()
    });
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    let toggle = selector::settings_section_toggle("terminal");
    click(&mut settings, leak(toggle));
    settings.run_until_parked();
    click(
        &mut settings,
        leak(selector::settings_group("Advanced settings")),
    );
    settings.run_until_parked();
    let field = leak(selector::settings_field("terminal.maxScrollHistoryLines"));
    let height = settings.update(|window, _| window.viewport_size().height);
    let at = settings.debug_bounds(field).unwrap();
    assert!(at.bottom() < height, "{at:?} in {height:?}");
}
