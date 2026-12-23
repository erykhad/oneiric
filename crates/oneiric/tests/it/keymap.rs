//! Shortcuts through the desktop app's real wiring (see
//! `settings_window.rs`): one changed on the settings window's Keymap page
//! works in the main window at once and is kept in `keymap.json`, keys in
//! use are asked about first, and the file's own changes are used.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Entity, TestAppContext, VisualTestContext};
use oneiric::AppView;
use oneiric::keymap_file::FILE_NAME;
use oneiric::test_support::{Daemon, click, open_root, wait_for_app};
use oneiric_ui::elements::selector;
use oneiric_ui::keymap;
use oneiric_ui::view_model::keymap::commands::{ADD_PROJECT, COMMAND_PALETTE, OPEN_SETTINGS};
use oneiric_ui::view_model::keymap::{COMMAND_IDS, Change, Keymap, Keys, command_at};
use oneiric_ui::view_model::settings::SectionId;

use super::settings_window::{OPEN_SETTINGS_KEY, leak, settings_window};

const TOGGLE_SIDEBAR: &str = "workspace::ToggleSidebar";

fn keymap_file(daemon: &Daemon) -> std::path::PathBuf {
    daemon.settings_file().with_file_name(FILE_NAME)
}

fn sidebar_shown(app: &Entity<AppView>, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| {
        let workspace = app.read(cx).workspace();
        workspace.read(cx).model().sidebar_shown()
    })
}

/// How the keymap in effect spells the keys of `id`.
fn keys_of(cx: &mut VisualTestContext, id: &str) -> Vec<String> {
    cx.update(|_, cx| {
        let keymap = keymap::current(cx);
        keymap
            .of(id)
            .map(|binding| binding.keys.to_string())
            .collect()
    })
}

/// Open the settings with the row of the command `id` found by `query`.
fn find(cx: &mut VisualTestContext, app: &Entity<AppView>, query: &str) -> VisualTestContext {
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, app);
    click(&mut settings, selector::SETTINGS_SEARCH);
    settings.simulate_input(query);
    settings.run_until_parked();
    settings
}

/// The app in a window whose composer has the keyboard, as in use.
fn open<'a>(
    cx: &'a mut TestAppContext,
    daemon: &Daemon,
) -> (Entity<AppView>, &'a mut VisualTestContext) {
    let (app, cx) = open_root(cx, daemon);
    click(cx, selector::COMPOSER_INPUT);
    (app, cx)
}

/// Every binding of the app is one of the table's: a key bound elsewhere
/// would not be on the Keymap page.
#[gpui::test]
fn every_shortcut_of_the_app_is_in_the_table(cx: &mut TestAppContext) {
    /// Actions no key is offered for: Rename has the menu's (F2), and
    /// `SendKey` is what a terminal passes on.
    const NOT_OFFERED: [&str; 2] = ["workspace::RenameThread", "terminal::SendKey"];
    let daemon = Daemon::start();
    let (_app, cx) = open_root(cx, &daemon);
    cx.update(|_, cx| {
        let namespace = |name: &str| name.split("::").next().unwrap_or_default().to_owned();
        let own: Vec<String> = COMMAND_IDS.iter().map(|id| namespace(id)).collect();
        let bindings = cx.key_bindings();
        for binding in bindings.borrow().bindings() {
            let name = binding.action().name();
            let ours = binding.meta() == Some(keymap::OURS);
            assert_eq!(ours, own.contains(&namespace(name)), "{binding:?}");
        }
        // Nor is there a command the page leaves out.
        for name in cx.all_action_names() {
            let listed = COMMAND_IDS.contains(name) || NOT_OFFERED.contains(name);
            assert!(listed || !own.contains(&namespace(name)), "{name}");
        }
    });
}

/// Nothing has been clicked since the app started.
#[gpui::test]
fn shortcuts_work_as_soon_as_the_window_opens(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open_root(cx, &daemon);
    assert!(sidebar_shown(&app, cx));
    cx.simulate_keystrokes("ctrl-k");
    cx.run_until_parked();
    cx.simulate_input("toggle sidebar");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!sidebar_shown(&app, cx), "the palette ran the command");
}

#[gpui::test]
fn a_recorded_shortcut_works_at_once_and_is_kept(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open(cx, &daemon);
    assert!(sidebar_shown(&app, cx));
    cx.simulate_keystrokes("ctrl-alt-j");
    assert!(sidebar_shown(&app, cx));

    let mut settings = find(cx, &app, "toggle sidebar");
    click(
        &mut settings,
        leak(selector::settings_keys(TOGGLE_SIDEBAR, 0)),
    );
    // The search field has the keyboard, and is typed into no more.
    settings.simulate_keystrokes("x ctrl-alt-j");
    settings.run_until_parked();
    assert_eq!(keys_of(cx, TOGGLE_SIDEBAR), ["ctrl-alt-j"]);
    assert!(
        settings
            .debug_bounds(selector::SETTINGS_RECORDING)
            .is_none()
    );

    cx.simulate_keystrokes("ctrl-alt-j");
    assert!(!sidebar_shown(&app, cx));
    let file = keymap_file(&daemon);
    wait_for_app(cx, &app, "the shortcut to be kept", |_, _| {
        std::fs::read_to_string(&file)
            .is_ok_and(|text| text.contains("\"ctrl-alt-j\": \"workspace::ToggleSidebar\""))
    });

    // Reset, it does nothing again.
    click(
        &mut settings,
        leak(selector::settings_reset(TOGGLE_SIDEBAR)),
    );
    assert_eq!(keys_of(cx, TOGGLE_SIDEBAR), Vec::<String>::new());
    cx.simulate_keystrokes("ctrl-alt-j");
    assert!(!sidebar_shown(&app, cx));
}

/// Esc leaves the shortcut as it was, and the window open.
/// Why the page warns of it: a shortcut for everywhere takes its key from
/// the fields, and only that.
#[gpui::test]
fn a_shortcut_for_everywhere_takes_its_key_from_fields(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open(cx, &daemon);
    let text = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| app.read(cx).workspace().read(cx).composer_text(cx))
    };
    cx.simulate_input("abc");
    let bind = |cx: &mut VisualTestContext, id: &str| {
        let command = command_at(id).unwrap();
        let keymap = Keymap::with_changes(&[Change {
            context: command.context,
            keys: Keys::parse("backspace").unwrap(),
            command: Some(command),
        }]);
        cx.update(|_, cx| keymap::set(keymap, cx));
    };
    bind(cx, COMMAND_PALETTE);
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(cx), "ab", "the field comes first");
    bind(cx, OPEN_SETTINGS);
    cx.simulate_keystrokes("backspace");
    cx.run_until_parked();
    assert_eq!(text(cx), "ab");
    assert!(cx.update(|_, cx| app.read(cx).settings_window()).is_some());
}

#[gpui::test]
fn esc_cancels_a_recording(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open(cx, &daemon);
    let mut settings = find(cx, &app, "command palette");
    let before = keys_of(cx, COMMAND_PALETTE);
    click(
        &mut settings,
        leak(selector::settings_keys(COMMAND_PALETTE, 0)),
    );
    assert!(
        settings
            .debug_bounds(selector::SETTINGS_RECORDING)
            .is_some()
    );
    settings.simulate_keystrokes("escape");
    settings.run_until_parked();
    assert!(
        settings
            .debug_bounds(selector::SETTINGS_RECORDING)
            .is_none()
    );
    assert_eq!(keys_of(cx, COMMAND_PALETTE), before);
    cx.update(|_, cx| assert!(app.read(cx).settings_window().is_some()));

    // As does clicking elsewhere.
    click(
        &mut settings,
        leak(selector::settings_keys(COMMAND_PALETTE, 0)),
    );
    click(&mut settings, selector::SETTINGS_SEARCH);
    assert!(
        settings
            .debug_bounds(selector::SETTINGS_RECORDING)
            .is_none()
    );
}

#[gpui::test]
fn keys_in_use_are_taken_only_after_a_yes(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open(cx, &daemon);
    let taken = keys_of(cx, ADD_PROJECT);
    let palette = keys_of(cx, COMMAND_PALETTE);
    let mut settings = find(cx, &app, "command palette");
    let cap = leak(selector::settings_keys(COMMAND_PALETTE, 0));
    for (answer, expected) in [
        (selector::SETTINGS_RECORDING_CANCEL, (&palette, &taken)),
        (selector::SETTINGS_RECORDING_GO_ON, (&taken, &Vec::new())),
    ] {
        click(&mut settings, cap);
        settings.simulate_keystrokes(&taken[0]);
        settings.run_until_parked();
        assert_eq!(keys_of(cx, COMMAND_PALETTE), palette);
        click(&mut settings, answer);
        let now = (keys_of(cx, COMMAND_PALETTE), keys_of(cx, ADD_PROJECT));
        assert_eq!((&now.0, &now.1), expected);
    }
}

#[gpui::test]
fn reset_all_asks_first(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    std::fs::write(
        keymap_file(&daemon),
        r#"[{ "bindings": { "ctrl-alt-j": "workspace::ToggleSidebar" } }]"#,
    )
    .unwrap();
    let (app, cx) = open(cx, &daemon);
    // The file's shortcuts are used from the start.
    assert_eq!(keys_of(cx, TOGGLE_SIDEBAR), ["ctrl-alt-j"]);
    cx.simulate_keystrokes(OPEN_SETTINGS_KEY);
    let mut settings = settings_window(cx, &app);
    let section = selector::settings_section(SectionId::Keymap.as_str());
    click(&mut settings, leak(section));
    click(&mut settings, selector::SETTINGS_RESET_ALL);
    assert_eq!(keys_of(cx, TOGGLE_SIDEBAR), ["ctrl-alt-j"]);
    click(&mut settings, selector::SETTINGS_RESET_ALL_CONFIRM);
    cx.update(|_, cx| assert_eq!(keymap::current(cx), Keymap::default()));
    assert!(
        settings
            .debug_bounds(selector::SETTINGS_RESET_ALL)
            .is_none()
    );
}

/// A file the app cannot read is the person's to fix: a change still
/// applies, the page says why it was not kept, and the file stays.
#[gpui::test]
fn a_broken_file_is_left_alone(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let file = keymap_file(&daemon);
    std::fs::write(&file, "[ broken").unwrap();
    let (app, cx) = open(cx, &daemon);
    let page = |app: &Entity<AppView>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let settings = app.read(cx).settings().read(cx);
            settings.page(SectionId::Keymap, "", Default::default())
        })
    };
    assert_eq!(page(&app, cx).keymap_problems.len(), 1);
    let mut settings = find(cx, &app, "toggle sidebar");
    click(
        &mut settings,
        leak(selector::settings_keys(TOGGLE_SIDEBAR, 0)),
    );
    settings.simulate_keystrokes("ctrl-alt-j");
    settings.run_until_parked();
    assert_eq!(keys_of(cx, TOGGLE_SIDEBAR), ["ctrl-alt-j"]);
    let notice = page(&app, cx).notice.unwrap();
    assert!(notice.contains("keymap.json is not valid"), "{notice}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "[ broken");
}

/// What was changed in an editor is used when the user is back.
#[gpui::test]
fn a_file_changed_by_hand_is_read_again(cx: &mut TestAppContext) {
    let daemon = Daemon::start();
    let (app, cx) = open(cx, &daemon);
    cx.deactivate_window();
    std::fs::write(
        keymap_file(&daemon),
        r#"[{ "context": "Workspace", "bindings": { "ctrl-alt-j": "workspace::ToggleSidebar" } }]"#,
    )
    .unwrap();
    cx.update(|window, _| window.activate_window());
    wait_for_app(cx, &app, "the file's shortcut", |_, cx| {
        keymap::current(cx).of(TOGGLE_SIDEBAR).count() == 1
    });
    cx.simulate_keystrokes("ctrl-alt-j");
    assert!(!sidebar_shown(&app, cx));
}
