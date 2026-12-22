//! Reviews (ADR 0024) in a test window, driven through GPUI's real input
//! dispatch: the Changes header's Review button, a review's row and the way
//! back from it, its folded brief, and its findings in the thread it
//! reviewed and in that thread's queue.
//!
//! What the daemon does with each command is covered by
//! `crates/oneiric-server/tests/reviews.rs`, and the whole way there and
//! back by `crates/oneiric/tests/reviews.rs`; what each row says by
//! `oneiric_ui::view_model`'s unit tests.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
use oneiric_protocol::git::WireChangesSource;
use oneiric_protocol::{ThreadId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::transcript::Row;
use oneiric_ui::view_model::{CommandOutcome, RightPanel, WorkspaceModel};
use oneiric_ui::views::WorkspaceView;

const PARENT: ThreadId = ThreadId::new(4);
const REVIEW: ThreadId = ThreadId::new(9);

fn fixture(name: &str) -> WorkspaceModel {
    WorkspaceModel::fixture_reviews(name)
        .or_else(|| WorkspaceModel::fixture_changes(name))
        .expect("a fixture")
}

fn named(selector: String) -> &'static str {
    selector.leak()
}

fn read<T>(
    view: &Entity<WorkspaceView>,
    cx: &mut VisualTestContext,
    read: impl FnOnce(&WorkspaceModel) -> T,
) -> T {
    cx.update(|_, cx| read(view.read(cx).model()))
}

#[gpui::test]
fn review_starts_one_of_the_source_shown_and_shows_it_running(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, fixture("changes-base"));
    click(cx, selector::START_REVIEW);
    // Until the daemon has replied, a second click starts none.
    click(cx, selector::START_REVIEW);
    assert_eq!(
        recorder.sent(),
        [WireCommand::StartReview {
            thread_id: PARENT,
            source: WireChangesSource::Base {
                branch: "main".into()
            },
            model: None,
        }]
    );
    let id = recorder.last_id();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.command_outcome(id, CommandOutcome::Created(REVIEW), window, cx);
        });
    });
    cx.run_until_parked();
    assert!(read(&view, cx, |model| {
        model.shows_panel(RightPanel::Subagents) && model.selected_thread() == Some(PARENT)
    }));
    assert!(cx.debug_bounds(selector::START_REVIEW).is_none());
}

#[gpui::test]
fn review_waits_while_the_thread_works(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, fixture("review-waits"));
    click(cx, selector::START_REVIEW);
    assert!(recorder.sent().is_empty());
}

/// The Changes header keeps to its pane at the pane's narrowest, with the
/// Review button whole in it: its start (what is shown, the lines changed)
/// is cut off, and can still be clicked.
#[gpui::test]
fn review_fits_the_narrowest_pane(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, fixture("changes-list"));
    let edge = |cx: &mut VisualTestContext| {
        let tab = cx.debug_bounds(named(selector::right_tab("Changes")));
        tab.unwrap().left()
    };
    let before = edge(cx);
    let (from, to) = (
        point(before - px(1.), px(300.)),
        point(before + px(200.), px(300.)),
    );
    cx.simulate_mouse_move(from, None, Modifiers::none());
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        point(before + px(20.), px(300.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let narrow = edge(cx);
    assert!(narrow > before + px(80.), "{before:?} to {narrow:?}");
    let mode = cx.debug_bounds(selector::CHANGES_MODE).unwrap();
    let review = cx.debug_bounds(selector::START_REVIEW).unwrap();
    let stage = cx.debug_bounds(selector::STAGE_ALL_MENU).unwrap();
    assert!(mode.center().x < review.left(), "{mode:?} {review:?}");
    assert!(review.right() < stage.left(), "{review:?} {stage:?}");
    assert!(stage.right() <= px(960.), "{stage:?}");
}

#[gpui::test]
fn a_reviews_row_opens_its_thread_and_the_chevron_goes_back(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, fixture("reviews-list"));
    let selected = |cx: &mut VisualTestContext| read(&view, cx, WorkspaceModel::selected_thread);
    assert!(cx.debug_bounds(selector::REVIEW_BACK).is_none());

    click(cx, named(selector::review(ThreadId::new(11))));
    assert_eq!(selected(cx), Some(ThreadId::new(11)));
    click(cx, selector::REVIEW_BACK);
    assert_eq!(selected(cx), Some(PARENT));
}

/// A review's thread stages nothing and runs no git, and its brief is
/// folded until it is opened.
#[gpui::test]
fn a_reviews_thread_has_no_git_actions_and_a_folded_brief(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, fixture("review-thread"));
    assert!(cx.debug_bounds(selector::CHANGES).is_some());
    for gone in [
        selector::STAGE_ALL,
        selector::GIT_COMMIT,
        selector::GIT_REMOTE,
        selector::UNCOMMIT,
        selector::START_REVIEW,
        named(selector::change_file_checkbox(1)),
        named(selector::change_section_checkbox("Tracked")),
    ] {
        assert!(cx.debug_bounds(gone).is_none(), "{gone}");
    }
    let open = |cx: &mut VisualTestContext| {
        read(&view, cx, |model| match &model.transcript_rows()[0] {
            Row::Brief { open, .. } => *open,
            row => panic!("not the brief: {row:?}"),
        })
    };
    let brief = named(selector::review_brief(1));
    assert!(!open(cx));
    click(cx, brief);
    assert!(open(cx));
    // It opened downwards: its line is still there to close it, and the
    // list then follows its newest row again.
    assert!(cx.debug_bounds(selector::JUMP_TO_LATEST).is_some());
    click(cx, brief);
    assert!(!open(cx));
    assert!(cx.debug_bounds(selector::JUMP_TO_LATEST).is_none());
}

#[gpui::test]
fn findings_name_their_review_and_open_it(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, fixture("review-findings"));
    // The window is too short for both turns.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.scroll_conversation_to_top();
            cx.notify();
        });
        window.refresh();
    });
    cx.run_until_parked();
    click(cx, named(selector::findings_review(2)));
    assert_eq!(
        read(&view, cx, WorkspaceModel::selected_thread),
        Some(REVIEW)
    );
}

#[gpui::test]
fn queued_findings_offer_send_now_and_remove_but_no_edit(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, fixture("review-findings-queued"));
    assert!(cx.debug_bounds(named(selector::edit_queued(1))).is_none());
    assert!(cx.debug_bounds(named(selector::edit_queued(2))).is_some());
    click(cx, named(selector::remove_queued(1)));
    click(cx, named(selector::send_queued_now(1)));
    assert_eq!(
        recorder.sent(),
        [
            WireCommand::RemoveQueuedMessage {
                thread_id: PARENT,
                message_id: 1
            },
            WireCommand::SendQueuedMessageNow {
                thread_id: PARENT,
                message_id: 1
            },
        ]
    );
}
