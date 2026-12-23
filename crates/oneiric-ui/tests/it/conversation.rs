//! The selected thread's conversation in a test window, driven through
//! GPUI's real input dispatch: its rows are listed, a tool row opens to
//! its output when clicked, a thread with no turns shows the empty state
//! in the list's place, and "Jump to latest" shows while the list is
//! scrolled away from its newest row.
//!
//! What the daemon sends is covered by
//! `crates/oneiric-server/tests/it/transcripts.rs`; the rows themselves by
//! `oneiric_ui::view_model::transcript`'s unit tests.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::TestAppContext;
use oneiric_protocol::WireCommand;
use oneiric_protocol::git::{WireChangesSource, WireGitAction};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::WorkspaceModel;
use oneiric_ui::view_model::transcript::Row;
use oneiric_ui::views::WorkspaceView;

/// The tools fixture's first row with output: the Read of export.ts.
const READ_ROW: &str = "conversation-toggle-1-0";

fn fixture(name: &str) -> WorkspaceModel {
    WorkspaceModel::fixture_conversation(name).expect("a conversation fixture")
}

#[gpui::test]
fn a_tool_row_opens_to_its_output_when_clicked(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, fixture("conversation-tools"));
    assert_eq!(selector::conversation_toggle(1, 0), READ_ROW);
    assert!(cx.debug_bounds(selector::CONVERSATION).is_some());
    let outputs = |view: &gpui::Entity<WorkspaceView>, cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            view.read(cx)
                .model()
                .transcript_rows()
                .into_iter()
                .filter_map(|row| match row {
                    Row::Output { key, .. } => Some(key.index),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    // The failed lint opens by itself.
    assert_eq!(outputs(&view, cx), [4]);

    // The first row is over what this small window shows of the newest.
    cx.update(|window, cx| {
        view.update(cx, |view, _| view.scroll_conversation_to_top());
        window.refresh();
    });
    cx.run_until_parked();
    click(cx, READ_ROW);
    assert_eq!(outputs(&view, cx), [0, 4]);
    click(cx, READ_ROW);
    assert_eq!(outputs(&view, cx), [4]);
}

#[gpui::test]
fn a_thread_with_no_turns_shows_the_empty_state(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, fixture("conversation-empty"));
    assert!(cx.debug_bounds(selector::CONVERSATION).is_none());
    assert!(cx.debug_bounds(selector::MESSAGE_INPUT).is_some());
}

#[gpui::test]
fn jump_to_latest_shows_while_scrolled_up_and_brings_the_newest_back(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, fixture("conversation-history"));
    // Following the newest row: no button.
    assert!(cx.debug_bounds(selector::JUMP_TO_LATEST).is_none());

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.scroll_conversation_to_top();
            cx.notify();
        });
        window.refresh();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds(selector::JUMP_TO_LATEST).is_some());

    click(cx, selector::JUMP_TO_LATEST);
    assert!(cx.debug_bounds(selector::JUMP_TO_LATEST).is_none());
}

/// Undo asks first, with the files it would put back shown beside the
/// question: they may be more than the turn's own.
#[gpui::test]
fn undoing_a_turn_shows_its_files_and_asks_first(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, fixture("conversation-done"));
    let undo = selector::turn_action(1, "undo").leak();
    click(cx, undo);
    let turn = WireChangesSource::Turn { turn: 1 };
    assert_eq!(
        recorder.reads().last().map(|(_, source)| source),
        Some(&turn)
    );
    click(cx, selector::UNDO_CANCEL);
    assert!(recorder.sent().is_empty());
    click(cx, undo);
    click(cx, selector::UNDO_CONFIRM);
    assert!(matches!(
        &recorder.sent()[..],
        [WireCommand::RunGitAction {
            action: WireGitAction::UndoTurn { turn: 1 },
            ..
        }]
    ));
}
