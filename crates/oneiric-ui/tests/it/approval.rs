//! The approval card over the selected thread's composer, driven through
//! GPUI's real input dispatch in a test window: its buttons send the answer
//! once, and the card goes when the daemon's row no longer lists it.
//!
//! The test subscribes to the view's events and only records them; the
//! daemon's side is covered by `crates/oneiric-server/tests/it/turns.rs`.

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
                    ended_turn: None,
                    created_by: None,
                    context: None,
                    effort: None,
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
                    terminal: None,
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

/// What a thread asked for would do is read by opening it on the card.
#[gpui::test]
fn a_thread_asked_for_opens_to_its_task(cx: &mut TestAppContext) {
    const SECOND: &str = "asked-thread-r1-1";
    let model = WorkspaceModel::fixture_conversation("conversation-many-threads").unwrap();
    let (view, recorder, cx) = open(cx, model);
    assert_eq!(selector::asked_thread("r1", Some(1)), SECOND);
    let open = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| view.read(cx).model().approvals()[0].threads[1].open)
    };
    assert!(open(cx), "the fixture has it open");
    click(cx, SECOND);
    assert!(!open(cx));
    click(cx, SECOND);
    assert!(open(cx));
    assert!(recorder.sent().is_empty(), "reading answers nothing");
}

/// Asked to create many threads, one answer is for all of them.
#[gpui::test]
fn one_answer_is_for_all_the_threads_asked_for(cx: &mut TestAppContext) {
    let model = WorkspaceModel::fixture_conversation("conversation-many-threads").unwrap();
    let (_view, recorder, cx) = open(cx, model);
    click(cx, ALLOW);
    assert_eq!(recorder.sent(), [answer(WireApprovalDecision::Allow)]);
}

/// A thread the agent created opens from its line under the call.
#[gpui::test]
fn a_created_thread_opens_from_the_call_that_created_it(cx: &mut TestAppContext) {
    const CREATED: &str = "created-thread-21";
    let model = WorkspaceModel::fixture_conversation("conversation-created-threads").unwrap();
    let (view, _recorder, cx) = open(cx, model);
    let created = ThreadId::new(21);
    assert_eq!(selector::created_thread(created), CREATED);
    click(cx, CREATED);
    let selected = cx.update(|_, cx| view.read(cx).model().selected_thread());
    assert_eq!(selected, Some(created));
}

/// The card's keys answer it from the composer, but only while nothing is
/// typed there: Enter then sends what is.
#[gpui::test]
fn enter_allows_and_esc_denies_while_nothing_is_typed(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_approval());
    click(cx, selector::MESSAGE_INPUT);
    cx.simulate_input("wait");
    cx.simulate_keystrokes("escape");
    assert!(recorder.sent().is_empty());
    cx.simulate_keystrokes("enter");
    assert!(matches!(
        &recorder.sent()[..],
        [WireCommand::SendMessage { text, .. }] if text == "wait"
    ));
    // Held down, it does not go on to allow the call.
    cx.simulate_keystrokes("enter enter enter");
    assert_eq!(recorder.sent().len(), 1);
    let pause = std::time::Duration::from_secs(2);
    cx.executor().advance_clock(pause);
    cx.simulate_keystrokes("enter");
    assert_eq!(recorder.sent()[1..], [answer(WireApprovalDecision::Allow)]);
    // Its answer is on its way.
    cx.executor().advance_clock(pause);
    cx.simulate_keystrokes("escape");
    assert_eq!(recorder.sent().len(), 2);
}

#[gpui::test]
fn esc_denies_with_nothing_typed(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_approval());
    click(cx, selector::MESSAGE_INPUT);
    cx.simulate_keystrokes("escape");
    assert_eq!(recorder.sent(), [answer(WireApprovalDecision::Deny)]);
}

/// An image pasted to go with a message, not yet kept by the daemon, is
/// something written: Enter waits for it, and answers nothing.
#[gpui::test]
fn enter_with_an_image_on_its_way_allows_nothing(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture_with_approval());
    click(cx, selector::MESSAGE_INPUT);
    let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![1]);
    cx.write_to_clipboard(gpui::ClipboardItem {
        entries: vec![gpui::ClipboardEntry::Image(image)],
    });
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    });
    assert!(cx.update(|_, cx| view.read(cx).model().has_attachments()));
    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes("escape");
    assert!(recorder.sent().is_empty());
}
