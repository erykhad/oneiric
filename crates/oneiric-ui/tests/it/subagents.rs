//! The subagents pane in a test window, driven through GPUI's real input
//! dispatch: the status bar's button shows and hides it, a subagent's row
//! opens it, the back chevron returns to the list, and a background
//! command's row opens nothing; the conversation's row of the call that
//! started a subagent opens it in the pane; a running task's Stop button
//! stops it alone, by pointer and keyboard.
//!
//! What the daemon sends is covered by
//! `crates/oneiric-server/tests/it/transcripts.rs`; the rows themselves by
//! `oneiric_ui::view_model::subagents`' unit tests.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use gpui::{Entity, KeyUpEvent, Keystroke, TestAppContext, VisualTestContext};
use oneiric_protocol::{ThreadId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::subagents::{StopTask, fixture_tasks};
use oneiric_ui::view_model::transcript::Row;
use oneiric_ui::view_model::{CommandOutcome, RightPanel, WorkspaceModel};
use oneiric_ui::views::WorkspaceView;

/// The fixture's background command and a finished subagent.
const DEV_ROW: &str = "subagent-dev";
const EXPORT_ROW: &str = "subagent-export";
/// The rows of the calls that started subagents, and of the one that
/// started the command (the conversation's fifth entry).
const EXPORT_CALL: &str = "conversation-subagent-export";
const REPORTS_CALL: &str = "conversation-subagent-reports";
const DEV_CALL: &str = "conversation-toggle-1-4";

/// The tools conversation with the fixture's tasks, the pane closed.
fn with_tasks() -> WorkspaceModel {
    let mut model = WorkspaceModel::fixture_conversation("conversation-tools").unwrap();
    let now = model.now_ms();
    model
        .subagents_mut()
        .tasks(ThreadId::new(4), 100, fixture_tasks(now));
    model
}

#[gpui::test]
fn the_status_bar_button_shows_the_pane_and_hides_it(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, with_tasks());
    let shows = |view: &gpui::Entity<_>, cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            let view: &oneiric_ui::views::WorkspaceView = view.read(cx);
            view.model().shows_panel(RightPanel::Subagents)
        })
    };
    assert!(!shows(&view, cx));
    click(cx, selector::SUBAGENTS_TOGGLE);
    assert!(shows(&view, cx));
    assert!(cx.debug_bounds(selector::SUBAGENTS).is_some());
    click(cx, selector::SUBAGENTS_TOGGLE);
    assert!(!shows(&view, cx));
    assert!(cx.debug_bounds(selector::SUBAGENTS).is_none());
}

#[gpui::test]
fn a_subagents_row_opens_it_and_the_chevron_goes_back(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, with_tasks());
    click(cx, selector::SUBAGENTS_TOGGLE);
    let opened = |view: &gpui::Entity<_>, cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            let view: &oneiric_ui::views::WorkspaceView = view.read(cx);
            view.model().subagents().opened().map(|(_, task)| task)
        })
    };
    // A background command shows its status only.
    assert_eq!(selector::subagent("dev"), DEV_ROW);
    click(cx, DEV_ROW);
    assert_eq!(opened(&view, cx), None);

    click(cx, EXPORT_ROW);
    assert_eq!(opened(&view, cx).as_deref(), Some("export"));
    assert!(cx.debug_bounds(selector::SUBAGENT_BACK).is_some());
    assert!(cx.debug_bounds(selector::SUBAGENTS).is_none());

    click(cx, selector::SUBAGENT_BACK);
    assert_eq!(opened(&view, cx), None);
    assert!(cx.debug_bounds(selector::SUBAGENTS).is_some());
}

#[gpui::test]
fn a_subagents_row_in_the_conversation_opens_it_in_the_pane(cx: &mut TestAppContext) {
    let model = WorkspaceModel::fixture_conversation("conversation-agents").unwrap();
    let (view, _recorder, cx) = open(cx, model);
    // The subagent the pane shows, and the ones whose rows are highlighted.
    let shows = |view: &gpui::Entity<_>, cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            let view: &oneiric_ui::views::WorkspaceView = view.read(cx);
            let model = view.model();
            let opened = model.subagents().opened().map(|(_, task)| task);
            let highlighted: Vec<_> = model
                .transcript_rows()
                .into_iter()
                .filter_map(|row| match row {
                    Row::Tool(tool) => tool.subagent.filter(|s| s.shown).map(|s| s.task_id),
                    _ => None,
                })
                .collect();
            (
                opened.filter(|_| model.shows_panel(RightPanel::Subagents)),
                highlighted,
            )
        })
    };
    assert_eq!(selector::conversation_subagent("export"), EXPORT_CALL);
    // The right pane shows the review.
    assert_eq!(shows(&view, cx), (None, vec![]));
    click(cx, EXPORT_CALL);
    let export = (Some("export".to_owned()), vec!["export".to_owned()]);
    assert_eq!(shows(&view, cx), export);
    assert!(cx.debug_bounds(selector::SUBAGENT_BACK).is_some());

    // With the pane hidden no row is highlighted; a click shows it again.
    click(cx, selector::SUBAGENTS_TOGGLE);
    assert_eq!(shows(&view, cx), (None, vec![]));
    click(cx, EXPORT_CALL);
    assert_eq!(shows(&view, cx), export);

    // Another subagent's row takes its place.
    click(cx, REPORTS_CALL);
    let reports = (Some("reports".to_owned()), vec!["reports".to_owned()]);
    assert_eq!(shows(&view, cx), reports);
    click(cx, selector::SUBAGENT_BACK);
    assert_eq!(shows(&view, cx), (None, vec![]));
    assert!(cx.debug_bounds(selector::SUBAGENTS).is_some());

    // The background command's row is not one to click.
    assert!(cx.debug_bounds(DEV_CALL).is_none());
}

const STOP_REPORTS: &str = "stop-task-reports";

fn fixture(name: &str) -> WorkspaceModel {
    WorkspaceModel::fixture_subagents(name).expect("a fixture")
}

fn stop(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext, task: &str) -> Option<StopTask> {
    cx.update(|_, cx| view.read(cx).model().subagents().stop(task))
}

fn opened(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> Option<(ThreadId, String)> {
    cx.update(|_, cx| view.read(cx).model().subagents().opened())
}

fn stops(task: &str) -> WireCommand {
    WireCommand::StopTask {
        thread_id: ThreadId::new(4),
        task_id: task.into(),
    }
}

/// Stop on a row stops that task alone and does not open it; it waits
/// until the task ends, or for long enough that Claude must have refused.
#[gpui::test]
fn a_rows_stop_stops_its_task_and_comes_back_if_nothing_happens(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, fixture("subagents-list"));
    assert_eq!(selector::stop_task("reports"), STOP_REPORTS);
    click(cx, STOP_REPORTS);
    assert_eq!(recorder.sent(), [stops("reports")]);
    // Neither that click nor one while it waits reaches the row.
    click(cx, STOP_REPORTS);
    assert_eq!(recorder.sent().len(), 1);
    assert_eq!(opened(&view, cx), None);
    assert_eq!(stop(&view, cx, "reports"), Some(StopTask::Stopping));

    let id = recorder.last_id();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.command_outcome(id, CommandOutcome::Accepted, window, cx);
        });
    });
    cx.executor().advance_clock(Duration::from_secs(9));
    cx.run_until_parked();
    assert_eq!(stop(&view, cx, "reports"), Some(StopTask::Stopping));
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(stop(&view, cx, "reports"), Some(StopTask::Ready));
    // A finished task has none.
    assert!(cx.debug_bounds("stop-task-export").is_none());
}

#[gpui::test]
fn the_open_subagents_header_stops_it(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, fixture("subagent-running"));
    click(cx, STOP_REPORTS);
    assert_eq!(recorder.sent(), [stops("reports")]);
}

/// Tab reaches the Stop buttons and Space presses them (in the composer,
/// which Tab reaches first, it types one).
#[gpui::test]
fn stop_is_reached_from_the_keyboard(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, fixture("subagents-list"));
    for _ in 0..12 {
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        // A button acts as the key comes up.
        cx.simulate_keystrokes("space");
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("space").unwrap(),
        });
        cx.run_until_parked();
        if !recorder.sent().is_empty() {
            break;
        }
    }
    assert_eq!(recorder.sent(), [stops("reports")]);
}
