//! What the client preferences about the title bar and the git panel do to
//! an open window: the worktree and branch after the title, the View
//! Options menu, and the commit editor hidden or shown, driven through
//! GPUI's real input dispatch in a test window. That the app keeps what
//! the menu asks for is covered in `crates/oneiric/tests/it/`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{TestAppContext, VisualTestContext, px, size};
use oneiric_protocol::ThreadId;
use oneiric_ui::elements::selector;
use oneiric_ui::preferences::set_preferences;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::WorkspaceModel;
use oneiric_ui::view_model::git_panel::{CommitEditor, FileView, GitPanelPreferences};
use oneiric_ui::view_model::preferences::PreferenceGroup;
use oneiric_ui::view_model::title_bar::TitleBarPreferences;
use oneiric_ui::views::WorkspaceEvent;

/// A thread with changes in its project's own folder, its Changes tab shown.
fn with_changes() -> WorkspaceModel {
    WorkspaceModel::fixture_changes("changes-list").unwrap()
}

fn shown(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn set<T: PreferenceGroup>(cx: &mut VisualTestContext, preferences: T) {
    cx.update(|_, cx| set_preferences(preferences, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn the_title_bar_names_the_worktree_and_branch_as_they_are_wanted(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, with_changes());
    let names = |cx: &mut VisualTestContext| {
        (
            shown(cx, selector::TITLE_BAR_WORKTREE),
            shown(cx, selector::TITLE_BAR_BRANCH),
        )
    };
    assert_eq!(names(cx), (true, true));
    let worktree = cx.debug_bounds(selector::TITLE_BAR_WORKTREE).unwrap();
    let branch = cx.debug_bounds(selector::TITLE_BAR_BRANCH).unwrap();
    assert!(worktree.right() <= branch.left());

    set(
        cx,
        TitleBarPreferences {
            show_worktree_name: false,
            ..TitleBarPreferences::default()
        },
    );
    assert_eq!(names(cx), (false, true));
    set(cx, TitleBarPreferences::default());

    // Another thread, whose status has not come.
    click(cx, selector::thread_row(ThreadId::new(2)).leak());
    assert_eq!(names(cx), (false, false));
    drop(view);
}

/// However narrow the window, the names end before the account button, and
/// the title keeps some of its room.
#[gpui::test]
fn the_names_stay_in_the_title_bar_of_a_narrow_window(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, with_changes());
    let wide = cx.debug_bounds(selector::TITLE_BAR_WORKTREE).unwrap();
    for width in [760., 560., 480.] {
        cx.simulate_resize(size(px(width), px(640.)));
        cx.run_until_parked();
        let menu = cx.debug_bounds(selector::SEARCH_BOX).unwrap();
        let worktree = cx.debug_bounds(selector::TITLE_BAR_WORKTREE).unwrap();
        let branch = cx.debug_bounds(selector::TITLE_BAR_BRANCH).unwrap();
        let account = cx.debug_bounds(selector::ACCOUNT_BUTTON).unwrap();
        assert!(branch.right() <= account.left(), "{width}");
        assert!(menu.right() < worktree.left(), "{width}");
        assert!(
            worktree.left() <= wide.left(),
            "{width}: the title gives way"
        );
    }
}

/// The menu asks for the preference its choice is, and shows what is in
/// effect: the app puts it there.
#[gpui::test]
fn the_view_options_menu_changes_the_preferences(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, with_changes());
    let asked = |cx: &mut VisualTestContext, keys: &str| {
        let before = recorder.events().len();
        click(cx, selector::VIEW_OPTIONS);
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        let events = recorder.events().split_off(before);
        events
            .into_iter()
            .filter_map(|event| match event {
                WorkspaceEvent::ChangeGitPanel(preferences) => Some(preferences),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let tree = GitPanelPreferences {
        view: FileView::Tree,
        ..GitPanelPreferences::default()
    };
    assert_eq!(asked(cx, "down enter"), [], "List is in effect");
    assert_eq!(asked(cx, "down down enter"), [tree]);
    set(cx, tree);
    assert_eq!(asked(cx, "down down enter"), [], "now Tree is");
}

#[gpui::test]
fn a_collapsed_commit_editor_still_commits_and_can_be_shown(cx: &mut TestAppContext) {
    cx.update(|cx| {
        set_preferences(
            GitPanelPreferences {
                commit_editor: CommitEditor::Collapsed,
                ..GitPanelPreferences::default()
            },
            cx,
        );
    });
    let (_view, recorder, cx) = open(cx, with_changes());
    assert!(!shown(cx, selector::COMMIT_MESSAGE_INPUT));
    click(cx, selector::GIT_COMMIT);
    assert_eq!(recorder.sent().len(), 1, "it commits without the editor");

    click(cx, selector::COMMIT_EDITOR_TOGGLE);
    assert!(shown(cx, selector::COMMIT_MESSAGE_INPUT));
    click(cx, selector::COMMIT_EDITOR_TOGGLE);
    assert!(!shown(cx, selector::COMMIT_MESSAGE_INPUT));

    // Changing the preference reaches the open window.
    set(cx, GitPanelPreferences::default());
    assert!(shown(cx, selector::COMMIT_MESSAGE_INPUT));
}
