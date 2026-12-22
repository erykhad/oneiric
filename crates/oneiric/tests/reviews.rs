//! A review end to end in the desktop app (ADR 0024): the root view, the
//! connection thread, a real in-process daemon, the user's real `git` in a
//! temporary repository, and a fake `claude` playing recordings as the
//! reviewer and as the reviewed thread's agent. A click on Review starts
//! one, its row says how it stands, and what it finds shows in the thread
//! by itself.

// Integration tests may start a real daemon (clippy.toml, disallowed-types).
#![allow(clippy::disallowed_types)]
// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use gpui::TestAppContext;
use oneiric::test_support::{Daemon, click, has_row, open_app, wait_until};
use oneiric_process::{Spawn, resolve_program};
use oneiric_protocol::ProjectId;
use oneiric_server::test_support::{FakeClaude, Recorded};
use oneiric_ui::elements::selector;
use oneiric_ui::view_model::transcript::Row;
use oneiric_ui::view_model::{Group, RightPanel};

fn git(dir: &Path, args: &[&str]) {
    let finished = Spawn::background(resolve_program("git").unwrap())
        .current_dir(dir)
        .args(args.iter().copied())
        .run()
        .unwrap();
    assert!(finished.success(), "git {args:?}: {finished:?}");
}

/// A repository with one commit and one change to it.
fn repository(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "test@example.com"]);
    git(root, &["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "first"]);
    std::fs::write(root.join("README.md"), "hello\nthere\n").unwrap();
}

#[gpui::test]
fn a_reviews_findings_come_back_to_the_thread_it_was_started_from(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    repository(folder.path());
    // The reviewer, then the thread its findings wake: each says "hello".
    let hello = || Recorded::new("2.1.352", "plain-turn", 0);
    let daemon = Daemon::start_with_claude(FakeClaude::playing([hello(), hello()]));
    let (view, cx) = open_app(cx, &daemon);
    let root = folder.path().to_str().unwrap().to_owned();
    cx.update(|_, cx| view.update(cx, |view, cx| view.add_project(&root, cx)));
    wait_until(cx, &view, "the project", |view| {
        !view.model().projects().is_empty()
    });

    let project = Group::Project(ProjectId::new(1));
    click(cx, selector::new_thread_in(project).leak());
    cx.simulate_input("Greet twice");
    click(cx, selector::NEW_THREAD_BUTTON);
    wait_until(cx, &view, "the thread's changes, ready to review", |view| {
        let button = view.model().review_button();
        button.is_some_and(|button| button.enabled)
    });
    let parent = cx.update(|_, cx| view.read(cx).model().selected_thread());

    click(cx, selector::START_REVIEW);
    wait_until(cx, &view, "the review among the subagents", |view| {
        let model = view.model();
        has_row(view, "Review: Greet twice")
            && model.shows_panel(RightPanel::Subagents)
            && model.subagents().count() == 1
    });
    wait_until(cx, &view, "its findings, and the reply to them", |view| {
        let rows = view.model().transcript_rows();
        let findings = rows.iter().any(|row| {
            matches!(row, Row::Findings { title, review: Some(_), text, .. }
                if title == "Review: Greet twice" && text == "hello")
        });
        let reply = Row::Text {
            text: "hello".into(),
        };
        findings && rows.contains(&reply)
    });
    // The user stayed where they were, and nothing runs any more.
    cx.update(|_, cx| {
        let model = view.read(cx).model();
        assert_eq!(model.selected_thread(), parent);
        assert_eq!(model.subagents().badge(), None);
    });
}
