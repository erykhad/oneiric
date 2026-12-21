//! The Pull requests panel in a test window, driven through GPUI's real
//! input dispatch: a row opens a pull request, a step of its stack another,
//! the comment box and the merge button ask the daemon for what they say,
//! and a comment being written stays with its pull request.
//!
//! What the daemon reads and does is covered by
//! `crates/oneiric-server/tests/pull_requests.rs`; what each row says by
//! `oneiric_ui::view_model::pull_request_panel`'s unit tests.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Entity, TestAppContext, VisualTestContext};
use oneiric_protocol::ThreadId;
use oneiric_protocol::pull_requests::{
    WireDetailField, WireDetailOption, WireDetailOptions, WireMergeMethod, WirePullRequestAction,
};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{Recorder, click, open};
use oneiric_ui::view_model::pull_request_panel::editing::EditTarget;
use oneiric_ui::view_model::{CommandOutcome, WorkspaceModel};
use oneiric_ui::views::WorkspaceView;

const THREAD: ThreadId = ThreadId::new(4);

fn panel(name: &str) -> WorkspaceModel {
    WorkspaceModel::fixture_pull_requests(name).unwrap()
}

fn opened(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> Option<u64> {
    cx.update(|_, cx| view.read(cx).model().pull_request_panel().opened())
}

/// The last thing asked of #31 came to `outcome`.
fn acted(
    view: &Entity<WorkspaceView>,
    recorder: &Recorder,
    cx: &mut VisualTestContext,
    outcome: CommandOutcome,
) {
    let id = recorder.acts().last().expect("nothing was asked").id;
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.pull_request_acted((THREAD, 31), id, outcome, cx);
        });
    });
    cx.run_until_parked();
}

fn actions(recorder: &Recorder) -> Vec<WirePullRequestAction> {
    recorder.acts().into_iter().map(|act| act.action).collect()
}

fn comment(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| view.read(cx).pull_request_comment_text(cx))
}

#[gpui::test]
fn a_row_opens_its_pull_request_and_the_chevron_goes_back(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, panel("pull-requests-list"));
    click(cx, "pull-request-31");
    assert_eq!(opened(&view, cx), Some(31));
    assert!(cx.debug_bounds(selector::PULL_REQUESTS).is_none());
    click(cx, selector::PULL_REQUEST_BACK);
    assert_eq!(opened(&view, cx), None);
    assert!(cx.debug_bounds(selector::PULL_REQUESTS).is_some());
}

#[gpui::test]
fn a_step_of_the_stack_opens_that_pull_request(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, panel("pull-request-open"));
    click(cx, "pull-request-step-29");
    assert_eq!(opened(&view, cx), Some(29));
}

#[gpui::test]
fn a_comment_is_sent_and_leaves_the_box_once_github_has_it(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, panel("pull-request-open"));
    // Blank, there is nothing to send.
    click(cx, selector::PULL_REQUEST_COMMENT);
    assert!(recorder.acts().is_empty());

    click(cx, selector::PULL_REQUEST_COMMENT_INPUT);
    cx.simulate_input("Looks good");
    click(cx, selector::PULL_REQUEST_COMMENT);
    let action = WirePullRequestAction::Comment {
        body: "Looks good".into(),
    };
    assert_eq!(actions(&recorder), [action]);
    // One at a time.
    click(cx, selector::PULL_REQUEST_COMMENT);
    assert_eq!(recorder.acts().len(), 1);

    acted(
        &view,
        &recorder,
        cx,
        CommandOutcome::Failed("offline".into()),
    );
    assert_eq!(comment(&view, cx), "Looks good", "it stays to try again");
    click(cx, selector::PULL_REQUEST_COMMENT);
    assert_eq!(recorder.acts().len(), 2);
    acted(&view, &recorder, cx, CommandOutcome::Accepted);
    assert_eq!(comment(&view, cx), "");
}

#[gpui::test]
fn a_comment_being_written_stays_with_its_pull_request(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, panel("pull-request-open"));
    click(cx, selector::PULL_REQUEST_COMMENT_INPUT);
    cx.simulate_input("Half a thought");
    click(cx, "pull-request-step-29");
    assert_eq!(comment(&view, cx), "");
    click(cx, selector::PULL_REQUEST_BACK);
    click(cx, "pull-request-31");
    assert_eq!(comment(&view, cx), "Half a thought");
}

#[gpui::test]
fn a_blocked_merge_button_does_nothing(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, panel("pull-request-open"));
    click(cx, selector::PULL_REQUEST_MERGE);
    assert!(recorder.acts().is_empty(), "#29 merges first");
}

#[gpui::test]
fn the_merge_button_merges_the_commit_shown(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, panel("pull-request-ready"));
    click(cx, selector::PULL_REQUEST_MERGE);
    let action = WirePullRequestAction::Merge {
        method: WireMergeMethod::Squash,
        head_oid: "8d2b771e0c0f4b1f9b3c1c0d5a7e6f4b2a190817".into(),
    };
    assert_eq!(actions(&recorder), [action]);
}

/// The comment box and the merge button belong to the conversation.
#[gpui::test]
fn the_other_tabs_have_neither_a_comment_box_nor_a_merge_button(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, panel("pull-request-open"));
    assert!(cx.debug_bounds(selector::PULL_REQUEST_MERGE).is_some());
    for tab in ["pull-request-tab-commits", "pull-request-tab-changes"] {
        click(cx, tab);
        assert!(cx.debug_bounds(selector::PULL_REQUEST_MERGE).is_none());
        assert!(
            cx.debug_bounds(selector::PULL_REQUEST_COMMENT_INPUT)
                .is_none()
        );
    }
    assert!(cx.debug_bounds(selector::PULL_REQUEST_REVIEW).is_some());
}

/// Merged, the button stays in its place and does nothing.
#[gpui::test]
fn a_merged_pull_request_keeps_its_merge_button(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, panel("pull-request-merged"));
    click(cx, selector::PULL_REQUEST_MERGE);
    assert!(recorder.acts().is_empty());
}

#[gpui::test]
fn the_description_is_edited_in_place(cx: &mut TestAppContext) {
    let mut model = panel("pull-request-open");
    // Its details would push the description out of the small window.
    model.pull_request_panel_mut().edit(EditTarget::Description);
    let (view, recorder, cx) = open(cx, model);
    reveal(&view, cx, 7);
    // The cursor is in it already, after what was there.
    cx.simulate_input("More.");
    click(cx, selector::PULL_REQUEST_EDITOR_SAVE);
    let sent = actions(&recorder);
    assert!(
        matches!(
            &sent[..],
            [WirePullRequestAction::Describe { body, was }]
                if body.contains("More.") && was.starts_with("## Summary")
        ),
        "{sent:?}"
    );
}

/// Scroll the open pull request's list so block `index` is at its top.
fn reveal(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext, index: usize) {
    cx.update(|_, cx| {
        view.update(cx, |view, cx| view.scroll_pull_request_to(index, cx));
    });
    cx.run_until_parked();
}

/// A line's number picks it; the comment is written under it and goes out
/// at once or in a review.
#[gpui::test]
fn a_line_is_picked_by_its_number_and_commented_on(cx: &mut TestAppContext) {
    let mut model = panel("pull-request-changes");
    model.pull_request_panel_mut().cancel_edit();
    let (view, recorder, cx) = open(cx, model);
    reveal(&view, cx, 3);
    click(cx, "diff-line-1-0-3");
    // Under the thread that is on the line already.
    reveal(&view, cx, 10);
    cx.simulate_input("Why ten?");
    click(cx, selector::PULL_REQUEST_EDITOR_ALSO);
    let sent = actions(&recorder);
    assert!(
        matches!(
            &sent[..],
            [WirePullRequestAction::CommentOnLines { lines, body, in_review: false, .. }]
                if body == "Why ten?" && lines.end.line == 21 && lines.start.is_none()
        ),
        "{sent:?}"
    );
}

#[gpui::test]
fn a_file_is_marked_as_viewed_and_folds(cx: &mut TestAppContext) {
    let mut model = panel("pull-request-changes");
    model.pull_request_panel_mut().cancel_edit();
    let (view, recorder, cx) = open(cx, model);
    reveal(&view, cx, 3);
    assert!(cx.debug_bounds("diff-line-1-0-3").is_some());
    click(cx, "pull-request-file-1-viewed");
    assert!(cx.debug_bounds("diff-line-1-0-3").is_none());
    assert_eq!(
        actions(&recorder),
        [WirePullRequestAction::MarkViewed {
            path: "src/server/routes/export.ts".into(),
            viewed: true
        }]
    );
}

/// A detail's list opens from its button; what was picked goes out when it
/// closes.
#[gpui::test]
fn labels_are_picked_from_a_list(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, panel("pull-request-open"));
    click(cx, "pull-request-detail-labels");
    let asked = recorder.options().remove(0);
    assert_eq!(asked.field, WireDetailField::Labels);
    let option = |id: &str, chosen| WireDetailOption {
        id: id.into(),
        name: id.into(),
        detail: None,
        color: None,
        chosen,
    };
    let options = WireDetailOptions {
        options: vec![option("backend", true), option("bug", false)],
        more: false,
    };
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.pull_request_options(asked.id, Ok(options), window, cx);
        });
    });
    cx.run_until_parked();
    // The search field has the cursor.
    cx.simulate_input("bug");
    cx.simulate_keystrokes("enter");
    // Once for what was searched for, once for the list.
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(
        actions(&recorder),
        [WirePullRequestAction::SetDetails {
            field: WireDetailField::Labels,
            add: vec!["bug".into()],
            remove: Vec::new(),
        }]
    );
}
