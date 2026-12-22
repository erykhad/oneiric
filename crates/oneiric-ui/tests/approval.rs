//! The approval card over the selected thread's composer, driven through
//! GPUI's real input dispatch in a test window: its buttons send the answer
//! once, and the card goes when the daemon's row no longer lists it.
//!
//! The test subscribes to the view's events and only records them; the
//! daemon's side is covered by `crates/oneiric-server/tests/turns.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::TestAppContext;
use oneiric_protocol::{
    ProjectId, ThreadId, WireApprovalDecision, WireCommand, WireThread, WireThreadStatus,
};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::{CommandOutcome, RightPanel, WorkspaceModel};

/// The fixture's selected thread and the request its agent waits on.
const THREAD: u64 = 4;
const ALLOW: &str = "allow-approval-r1";
const DENY: &str = "deny-approval-r1";

fn answer(decision: WireApprovalDecision) -> WireCommand {
    WireCommand::ResolveApproval {
        thread_id: ThreadId::new(THREAD),
        request_id: "r1".into(),
        decision,
    }
}

#[gpui::test]
fn allow_answers_the_selected_threads_request_once(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_approval());
    assert_eq!(selector::allow_approval("r1"), ALLOW);
    assert!(cx.debug_bounds(DENY).is_some());

    click(cx, ALLOW);
    // Its answer is on its way: a second click sends nothing.
    click(cx, ALLOW);
    click(cx, DENY);

    assert_eq!(recorder.sent(), [answer(WireApprovalDecision::Allow)]);
}

#[gpui::test]
fn deny_answers_it_and_the_card_goes_when_the_row_says_so(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_approval());

    click(cx, DENY);
    assert_eq!(recorder.sent(), [answer(WireApprovalDecision::Deny)]);
    let id = recorder.last_id();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.command_outcome(id, CommandOutcome::Accepted, window, cx);
            view.upsert_thread(
                &WireThread {
                    model: None,
                    thread_id: ThreadId::new(THREAD),
                    project_id: Some(ProjectId::new(1)),
                    title: "Projects and threads in the sidebar".into(),
                    created_at_ms: 0,
                    archived_at_ms: None,
                    status: WireThreadStatus::Running,
                    approvals: Vec::new(),
                    queue: Vec::new(),
                    queue_paused: false,
                    auto_resume: None,
                    retry_turns: Vec::new(),
                    permission_mode: None,
                    worktree: None,
                    git: None,
                    seed: None,
                    ..WireThread::default()
                },
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds(DENY).is_none());
    assert!(cx.debug_bounds(selector::MESSAGE_INPUT).is_some());
}

/// The line over what a subagent asks opens the subagent in the pane.
#[gpui::test]
fn the_line_that_says_who_asks_opens_the_subagent(cx: &mut TestAppContext) {
    const ASKER: &str = "asker-r1";
    let model = WorkspaceModel::fixture_subagents("approval-subagent").unwrap();
    let (view, _recorder, cx) = open(cx, model);
    assert_eq!(selector::asker("r1"), ASKER);
    click(cx, ASKER);
    let shown = cx.update(|_, cx| {
        let model = view.read(cx).model();
        model
            .subagents()
            .opened()
            .filter(|_| model.shows_panel(RightPanel::Subagents))
    });
    assert_eq!(shown, Some((ThreadId::new(THREAD), "reports".into())));
}
