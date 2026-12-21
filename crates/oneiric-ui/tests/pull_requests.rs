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
    WireGithubRepository, WireMergeMethod, WirePullRequestAction,
};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::pull_request_panel::PullRequestRequest;
use oneiric_ui::view_model::{CommandOutcome, WorkspaceModel};
use oneiric_ui::views::WorkspaceView;

const THREAD: ThreadId = ThreadId::new(4);

fn repository() -> WireGithubRepository {
    WireGithubRepository {
        owner: "acme".into(),
        name: "web".into(),
    }
}

fn panel(name: &str) -> WorkspaceModel {
    WorkspaceModel::fixture_pull_requests(name).unwrap()
}

fn opened(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> Option<u64> {
    cx.update(|_, cx| view.read(cx).model().pull_request_panel().opened())
}

fn acted(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext, outcome: CommandOutcome) {
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.pull_request_acted(THREAD, 31, outcome, cx);
        });
    });
    cx.run_until_parked();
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
    let request = PullRequestRequest {
        thread_id: THREAD,
        repository: repository(),
        number: 31,
        action: WirePullRequestAction::Comment {
            body: "Looks good".into(),
        },
    };
    assert_eq!(recorder.acts(), [request]);
    // One at a time.
    click(cx, selector::PULL_REQUEST_COMMENT);
    assert_eq!(recorder.acts().len(), 1);

    acted(&view, cx, CommandOutcome::Failed("offline".into()));
    assert_eq!(comment(&view, cx), "Looks good", "it stays to try again");
    click(cx, selector::PULL_REQUEST_COMMENT);
    assert_eq!(recorder.acts().len(), 2);
    acted(&view, cx, CommandOutcome::Accepted);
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
    let request = PullRequestRequest {
        thread_id: THREAD,
        repository: repository(),
        number: 31,
        action: WirePullRequestAction::Merge {
            method: WireMergeMethod::Squash,
            head_oid: "8d2b771e0c0f4b1f9b3c1c0d5a7e6f4b2a190817".into(),
        },
    };
    assert_eq!(recorder.acts(), [request]);
}
