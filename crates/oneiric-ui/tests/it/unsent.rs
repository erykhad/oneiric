//! What is written and not sent, put back in the workspace's fields.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::TestAppContext;
use oneiric_protocol::ThreadId;
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, composer_text, open};
use oneiric_ui::view_model::WorkspaceModel;
use oneiric_ui::view_model::unsent::{Unsent, UnsentCommit, UnsentDraft};

/// The window opened a while before the daemon answered.
#[gpui::test]
fn words_typed_meanwhile_stay(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture_with_projects());
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("and this");
    let unsent = Unsent {
        draft: UnsentDraft {
            text: "Fix it".into(),
            ..UnsentDraft::default()
        },
        ..Unsent::default()
    };
    cx.update(|window, cx| view.update(cx, |view, cx| view.restore_unsent(unsent, window, cx)));
    cx.run_until_parked();
    assert_eq!(composer_text(&view, cx), "Fix it\n\nand this");
}

/// The commit box empties for another thread, not for the one its message
/// is put back for.
#[gpui::test]
fn a_commit_message_is_back_in_its_box(cx: &mut TestAppContext) {
    let model = WorkspaceModel::fixture_changes("changes-list").unwrap();
    let thread_id = model.selected_thread().unwrap();
    let (view, _recorder, cx) = open(cx, model);
    let commit = |thread_id: ThreadId| Unsent {
        open: Some(thread_id),
        commit: Some(UnsentCommit {
            thread_id,
            message: "Add x".into(),
        }),
        ..Unsent::default()
    };
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.restore_unsent(commit(thread_id), window, cx)
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds(selector::COMMIT_MESSAGE_INPUT).is_some());
    let kept = cx.update(|_, cx| view.read(cx).unsent(cx));
    assert_eq!(kept.commit, commit(thread_id).commit);
}
