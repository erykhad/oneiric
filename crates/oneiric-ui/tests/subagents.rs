//! The subagents pane in a test window, driven through GPUI's real input
//! dispatch: the status bar's button shows and hides it, a subagent's row
//! opens it, the back chevron returns to the list, and a background
//! command's row opens nothing.
//!
//! What the daemon sends is covered by
//! `crates/oneiric-server/tests/transcripts.rs`; the rows themselves by
//! `oneiric_ui::view_model::subagents`' unit tests.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::TestAppContext;
use oneiric_protocol::ThreadId;
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::subagents::fixture_tasks;
use oneiric_ui::view_model::{RightPanel, WorkspaceModel};

/// The fixture's background command and a finished subagent.
const DEV_ROW: &str = "subagent-dev";
const EXPORT_ROW: &str = "subagent-export";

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
