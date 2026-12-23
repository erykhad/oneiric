//! The History tab in a test window, driven through GPUI's real input
//! dispatch: a commit's row opens its changes in the Changes tab and asks
//! the daemon for them.
//!
//! What the daemon reads for a commit is covered by
//! `crates/oneiric-server/tests/it/change_sources.rs`; the rows themselves by
//! `oneiric_ui::view_model::commits`' unit tests.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::TestAppContext;
use oneiric_protocol::ThreadId;
use oneiric_protocol::git::WireChangesSource;
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::{RightTab, WorkspaceModel};

/// The fixture's first local commit, under the "Local" title.
const FIRST_COMMIT: &str = "commit-1";

#[gpui::test]
fn a_commits_row_opens_its_changes(cx: &mut TestAppContext) {
    let model = WorkspaceModel::fixture_history("history-commits").unwrap();
    let (view, recorder, cx) = open(cx, model);
    let commit = WireChangesSource::Commit {
        sha: "e7f0c21".into(),
    };
    assert_eq!(selector::commit(1), FIRST_COMMIT);
    click(cx, FIRST_COMMIT);
    cx.update(|_, cx| {
        let model = view.read(cx).model();
        assert_eq!(model.right_tab(), RightTab::Changes);
        assert_eq!(model.changes().source(), &commit);
    });
    assert!(cx.debug_bounds(FIRST_COMMIT).is_none());
    assert_eq!(recorder.reads(), [(ThreadId::new(4), commit)]);
}
