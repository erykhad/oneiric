//! The Pull requests panel in a test window, driven through GPUI's real
//! input dispatch: a row opens a pull request, a step of its stack another,
//! the comment box and the merge button ask the daemon for what they say,
//! and a comment being written stays with its pull request.
//!
//! What the daemon reads and does is covered by
//! `crates/oneiric-server/tests/it/pull_requests.rs`; what each row says by
//! `oneiric_ui::view_model::pull_request_panel`'s unit tests.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
use oneiric_protocol::ThreadId;
use oneiric_protocol::pull_requests::{
    WireDetailField, WireDetailOption, WireDetailOptions, WireMergeMethod, WirePullRequestAction,
};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{Recorder, click, open};
use oneiric_ui::view_model::pull_request_panel::editing::EditTarget;
use oneiric_ui::view_model::pull_request_panel::fixtures::fixture_view;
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

/// One opened before it was read shows its top once it is, not its end.
#[gpui::test]
fn a_pull_request_opens_at_its_top(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, panel("pull-requests-list"));
    click(cx, "pull-request-31");
    assert!(cx.debug_bounds(selector::PULL_REQUEST_ON_GITHUB).is_none());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let read = fixture_view(THREAD, view.model().now_ms()).unwrap();
            view.pull_request(THREAD, 31, read, cx);
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds(selector::PULL_REQUEST_ON_GITHUB).is_some());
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
                if *body == format!("{was}More.") && was.starts_with("## Summary")
        ),
        "{sent:?}"
    );
}

/// A comment without a thread is quoted in the box, and answered after it.
#[gpui::test]
fn an_answer_goes_after_the_quote(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, panel("pull-request-merged"));
    let rows = cx.update(|_, cx| {
        let model = view.read(cx).model();
        model.pull_request_panel().overview(model.now_ms()).len()
    });
    reveal(&view, cx, rows - 3);
    click(cx, "pr-31-activity-3-reply");
    cx.simulate_input("Agreed");
    assert_eq!(
        comment(&view, cx),
        "> Thanks, **merging** once CI is green.\n\nAgreed"
    );
}

/// Buttons that would do nothing while something else is being done do not
/// look as if they would.
#[gpui::test]
fn a_detail_waits_while_something_is_done(cx: &mut TestAppContext) {
    let mut model = panel("pull-request-open");
    assert!(
        model
            .pull_request_panel_mut()
            .resolve("PRRT_1", true)
            .is_some()
    );
    let (_view, recorder, cx) = open(cx, model);
    click(cx, "pull-request-detail-labels");
    assert!(recorder.options().is_empty());
}

/// A detail's list whose row is scrolled away closes, and what was picked
/// is sent, not lost.
#[gpui::test]
fn a_list_scrolled_out_of_sight_sends_what_was_picked(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, panel("pull-request-open"));
    click(cx, "pull-request-detail-labels");
    let asked = recorder.options().remove(0);
    offer(&view, cx, asked.id);
    cx.simulate_input("bug");
    cx.simulate_keystrokes("enter");
    let list = cx
        .debug_bounds(selector::PULL_REQUEST_OVERVIEW)
        .expect("the pull request is drawn");
    // Clear of the panel's edge, which resizes it, and of the open list.
    let at = gpui::point(list.left() + gpui::px(30.), list.bottom() - gpui::px(20.));
    let wheel = |lines: f32| gpui::ScrollEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(lines))),
        ..Default::default()
    };
    cx.simulate_event(wheel(-1.));
    cx.run_until_parked();
    assert!(actions(&recorder).is_empty(), "its row is still there");
    cx.simulate_event(wheel(-900.));
    cx.run_until_parked();
    assert!(matches!(
        &actions(&recorder)[..],
        [WirePullRequestAction::SetDetails { add, .. }] if *add == ["bug"]
    ));
}

/// The narrowest panel has room for every button.
#[gpui::test]
fn the_buttons_fit_the_narrowest_panel(cx: &mut TestAppContext) {
    for (fixture, buttons) in [
        (
            "pull-request-changes",
            &[
                selector::PULL_REQUEST_EDITOR_SAVE,
                selector::PULL_REQUEST_EDITOR_ALSO,
                selector::PULL_REQUEST_EDITOR_CANCEL,
                selector::PULL_REQUEST_REVIEW,
            ][..],
        ),
        (
            "pull-request-reviewing",
            &[
                selector::PULL_REQUEST_REVIEW_SUMMARY,
                selector::PULL_REQUEST_REVIEW,
                selector::PULL_REQUEST_REVIEW_MENU,
            ],
        ),
    ] {
        let (view, _recorder, cx) = open(cx, panel(fixture));
        // Drag its edge as far in as it goes.
        let pane = cx
            .debug_bounds(selector::PULL_REQUEST_OVERVIEW)
            .expect("the pull request is drawn");
        let edge = gpui::point(pane.left(), pane.center().y);
        let far = gpui::point(pane.right(), pane.center().y);
        cx.simulate_mouse_move(edge, None, Modifiers::default());
        cx.simulate_mouse_down(edge, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(far, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(far, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(far, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        if fixture == "pull-request-changes" {
            reveal(&view, cx, 9);
        }
        let pane = cx
            .debug_bounds(selector::PULL_REQUEST_OVERVIEW)
            .expect("the pull request is drawn");
        assert!(pane.size.width < gpui::px(290.), "{:?}", pane.size);
        for button in buttons {
            let bounds = cx
                .debug_bounds(button)
                .unwrap_or_else(|| panic!("{button} is not drawn"));
            assert!(
                bounds.left() >= pane.left() && bounds.right() <= pane.right(),
                "{button} {bounds:?} leaves {pane:?}"
            );
        }
    }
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

/// Two labels come for request `id`: "backend", which is set, and "bug".
fn offer(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext, id: u64) {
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
            view.pull_request_options(id, Ok(options), window, cx);
        });
    });
    cx.run_until_parked();
}

/// A detail's list opens from its button; what was picked goes out when it
/// closes.
#[gpui::test]
fn labels_are_picked_from_a_list(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, panel("pull-request-open"));
    click(cx, "pull-request-detail-labels");
    let asked = recorder.options().remove(0);
    assert_eq!(asked.field, WireDetailField::Labels);
    offer(&view, cx, asked.id);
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
