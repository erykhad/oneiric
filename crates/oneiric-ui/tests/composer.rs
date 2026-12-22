//! The workspace's sidebar and composer, driven through GPUI's real input dispatch in a
//! test window: clicks land on the bounds recorded for debug selectors, and
//! typing goes through key dispatch and the focused input handler.
//!
//! The test subscribes to the view's events and only records them; the same view against a real
//! daemon is covered by `crates/oneiric/tests/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Entity, Role, TestAppContext, VisualTestContext};
use oneiric_protocol::providers::{WireModel, WireProgram, WireProviderStatus, WireSignIn};
use oneiric_protocol::start::{WireIssueRef, WireStartFrom, WireStartKind, WireStartPoint};
use oneiric_protocol::usage::WireProvider;
use oneiric_protocol::{ProjectId, ThreadId, WireCommand, WireThread};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{Recorder, click, composer_text, open, status_label};
use oneiric_ui::view_model::start_from::StartPoints;
use oneiric_ui::view_model::{
    CommandOutcome, ConnectionStatus, Group, SubmissionId, WorkspaceModel,
};
use oneiric_ui::views::WorkspaceView;
use serde_json::Value;

#[gpui::test]
fn clicking_new_thread_sends_the_typed_title_and_clears_the_input(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));

    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Fix login");
    assert_eq!(composer_text(&view, cx), "Fix login");

    click(cx, selector::NEW_THREAD_BUTTON);

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            issue: None,
            model: None,
            title: "Fix login".into(),
            project_id: None,
        }]
    );
    assert_eq!(composer_text(&view, cx), "");
    // Never optimistic: no row until the daemon's event arrives.
    assert!(cx.update(|_, cx| view.read(cx).model().threads().is_empty()));
    assert!(cx.debug_bounds("thread-row-1").is_none());
}

#[gpui::test]
fn enter_in_the_input_submits(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));

    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Ship it");
    cx.simulate_keystrokes("enter");

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            issue: None,
            model: None,
            title: "Ship it".into(),
            project_id: None,
        }]
    );
    assert_eq!(composer_text(&view, cx), "");
}

#[gpui::test]
fn an_empty_title_is_sent_for_the_daemon_to_judge(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));

    click(cx, selector::NEW_THREAD_BUTTON);

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            issue: None,
            model: None,
            title: "".into(),
            project_id: None,
        }]
    );
}

#[gpui::test]
fn the_row_appears_when_the_daemon_event_arrives(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    assert!(cx.debug_bounds("thread-row-1").is_none());

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let thread = WireThread {
                model: None,
                thread_id: ThreadId::new(1),
                project_id: None,
                title: "Fix login".into(),
                created_at_ms: 0,
                archived_at_ms: None,
                status: Default::default(),
                queue: Vec::new(),
                queue_paused: false,
                retry_turns: Vec::new(),
                approvals: Vec::new(),
                auto_resume: None,
                permission_mode: None,
                worktree: None,
                git: None,
                seed: None,
                ..WireThread::default()
            };
            view.upsert_thread(&thread, window, cx);
        });
    });
    cx.run_until_parked();

    assert!(cx.debug_bounds("thread-row-1").is_some());
    assert_eq!(status_label(&view, cx), "1 threads");
}

#[gpui::test]
fn submitting_while_disconnected_sends_nothing_and_keeps_the_text(cx: &mut TestAppContext) {
    let mut model = WorkspaceModel::default();
    model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
    let (view, recorder, cx) = open(cx, model);

    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Fix login");
    click(cx, selector::NEW_THREAD_BUTTON);

    assert!(recorder.sent().is_empty());
    assert_eq!(composer_text(&view, cx), "Fix login");
    assert!(
        status_label(&view, cx).ends_with("command not sent: not connected to oneiricd"),
        "{}",
        status_label(&view, cx)
    );
}

/// The accessibility tree of the last frame, as (role, label) per node. (The
/// debug dump leaves out accessibility ids; `elements`' unit tests check
/// those.)
fn accessibility_nodes(cx: &mut VisualTestContext) -> Vec<(String, String)> {
    let json = cx
        .update(|window, _| window.debug_a11y_tree_json())
        .expect("no accessibility tree was built");
    let tree: Value = serde_json::from_str(&json).unwrap();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    tree["nodes"]
        .as_object()
        .unwrap()
        .values()
        .map(|node| (text(&node["aria"]["role"]), text(&node["aria"]["label"])))
        .collect()
}

#[gpui::test]
fn tagged_elements_are_exposed_to_assistive_technology(cx: &mut TestAppContext) {
    // One tag per element feeds the accessibility tree (what screen readers
    // and UI Automation see) and the debug selectors (what tests click).
    // What the automation surface records is oneiric-automation's test.
    // Disconnected, so the status line is painted: it shows only when
    // something is wrong.
    let mut model = WorkspaceModel::fixture(2);
    model.set_status(ConnectionStatus::Disconnected("connection refused".into()));
    let (_view, _recorder, cx) = open(cx, model);
    cx.simulate_accessibility_activation();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    let nodes = accessibility_nodes(cx);
    for (name, role, label) in [
        (
            selector::STATUS_LINE,
            Role::Status,
            "Disconnected: connection refused",
        ),
        (
            selector::ADD_PROJECT_FOOTER_BUTTON,
            Role::Button,
            "Add project",
        ),
        ("project-row-none", Role::ListItem, "No project"),
        (
            selector::COMPOSER_INPUT,
            Role::TextInput,
            "New thread title",
        ),
        (selector::NEW_THREAD_BUTTON, Role::Button, "New thread"),
        (
            "thread-row-1",
            Role::ListItem,
            "Thread 1: refactor the session state machine",
        ),
        (
            "thread-row-2",
            Role::ListItem,
            "Thread 2: refactor the session state machine",
        ),
    ] {
        let node = (format!("{role:?}"), label.to_owned());
        assert!(nodes.contains(&node), "{node:?} missing from {nodes:#?}");
        assert!(
            cx.debug_bounds(name).is_some(),
            "{name} has no debug bounds"
        );
    }
}

fn report(
    view: &Entity<WorkspaceView>,
    cx: &mut VisualTestContext,
    id: SubmissionId,
    outcome: CommandOutcome,
) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.command_outcome(id, outcome, window, cx));
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_command_that_was_not_sent_after_all_puts_the_text_back(cx: &mut TestAppContext) {
    // The view-model thought it was connected, but the connection thread was
    // reconnecting and refused the command after the composer was cleared.
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Fix login");
    cx.simulate_keystrokes("enter");
    assert_eq!(composer_text(&view, cx), "");

    let id = recorder.last_id();
    report(
        &view,
        cx,
        id,
        CommandOutcome::NotSent("not connected to oneiricd".into()),
    );

    assert_eq!(composer_text(&view, cx), "Fix login");
    assert!(status_label(&view, cx).ends_with("command not sent: not connected to oneiricd"));
}

#[gpui::test]
fn a_command_whose_reply_was_lost_puts_the_text_back_and_says_so(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Fix login");
    cx.simulate_keystrokes("enter");

    let id = recorder.last_id();
    report(
        &view,
        cx,
        id,
        CommandOutcome::Unknown("connection reset".into()),
    );

    assert_eq!(composer_text(&view, cx), "Fix login");
    assert_eq!(
        status_label(&view, cx),
        "0 threads · command may not have been sent: connection reset"
    );
}

/// A thread sent from the composer is selected once the daemon names it
/// and its row arrives, and has focus: F2 renames it.
#[gpui::test]
fn a_sent_thread_is_selected_and_focused_when_it_arrives(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Fix login");
    cx.simulate_keystrokes("enter");
    assert_eq!(recorder.sent().len(), 1);

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.command_outcome(
                SubmissionId(1),
                CommandOutcome::Created(ThreadId::new(1)),
                window,
                cx,
            );
            let thread = WireThread {
                model: None,
                thread_id: ThreadId::new(1),
                project_id: None,
                title: "Fix login".into(),
                created_at_ms: 0,
                archived_at_ms: None,
                status: Default::default(),
                queue: Vec::new(),
                queue_paused: false,
                retry_turns: Vec::new(),
                approvals: Vec::new(),
                auto_resume: None,
                permission_mode: None,
                worktree: None,
                git: None,
                seed: None,
                ..WireThread::default()
            };
            view.upsert_thread(&thread, window, cx);
        });
    });
    cx.run_until_parked();

    assert_eq!(
        cx.update(|_, cx| view.read(cx).model().selected_thread()),
        Some(ThreadId::new(1))
    );
    cx.simulate_keystrokes("f2");
    assert_eq!(
        cx.update(|_, cx| view.read(cx).model().renaming()),
        Some(oneiric_ui::view_model::Target::Thread(ThreadId::new(1)))
    );
}

/// A selected thread's composer sends it a message; one the daemon refuses
/// comes back into that composer, not the draft's.
#[gpui::test]
fn a_selected_threads_composer_sends_it_a_message(cx: &mut TestAppContext) {
    let mut model = WorkspaceModel::fixture(1);
    model.select_thread(ThreadId::new(1));
    let (view, recorder, cx) = open(cx, model);

    click(cx, selector::MESSAGE_INPUT);
    cx.simulate_input("Fix the login redirect");
    cx.simulate_keystrokes("enter");

    assert_eq!(
        recorder.sent(),
        [WireCommand::SendMessage {
            thread_id: ThreadId::new(1),
            text: "Fix the login redirect".into(),
        }]
    );
    let message = |cx: &mut VisualTestContext| cx.update(|_, cx| view.read(cx).message_text(cx));
    assert_eq!(message(cx), "");

    let id = recorder.last_id();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let rejected = CommandOutcome::Rejected("thread-1 is still running a turn".into());
            view.command_outcome(id, rejected, window, cx)
        })
    });
    assert_eq!(message(cx), "Fix the login redirect");
    assert_eq!(composer_text(&view, cx), "");
}

/// While the selected thread runs a turn, Stop takes Send's place; it,
/// or Ctrl+., stops the turn, and Enter still sends what is typed.
#[gpui::test]
fn a_running_threads_stop_button_and_ctrl_period_stop_its_turn(cx: &mut TestAppContext) {
    let model = WorkspaceModel::fixture_with_turns();
    let running = model.selected_thread().unwrap();
    let (_view, recorder, cx) = open(cx, model);
    assert!(cx.debug_bounds(selector::SEND_MESSAGE_BUTTON).is_none());

    click(cx, selector::STOP_TURN_BUTTON);
    click(cx, selector::MESSAGE_INPUT);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-."
    } else {
        "ctrl-."
    });
    cx.simulate_input("Also add a test");
    cx.simulate_keystrokes("enter");

    let stop = WireCommand::StopTurn { thread_id: running };
    assert_eq!(
        recorder.sent(),
        [
            stop.clone(),
            stop,
            WireCommand::SendMessage {
                thread_id: running,
                text: "Also add a test".into(),
            }
        ]
    );
}

/// The queue over a running thread's composer: each message's Send now,
/// Remove and Edit (which takes it out and puts its text in the
/// composer), and Clear all; Enter with nothing typed sends the first now.
#[gpui::test]
fn the_queued_messages_buttons_send_remove_edit_and_clear(cx: &mut TestAppContext) {
    let model = WorkspaceModel::fixture_with_queue(false, false);
    let thread_id = model.selected_thread().unwrap();
    let (view, recorder, cx) = open(cx, model);

    click(cx, selector::send_queued_now(2).leak());
    click(cx, selector::remove_queued(1).leak());
    click(cx, selector::edit_queued(2).leak());
    click(cx, selector::CLEAR_QUEUE_BUTTON);
    let message = cx.update(|_, cx| view.read(cx).message_text(cx));
    assert_eq!(message, "Mount it on /api/reports too");
    cx.update(|window, cx| view.update(cx, |view, cx| view.set_message_text("", window, cx)));
    click(cx, selector::MESSAGE_INPUT);
    cx.simulate_keystrokes("enter");

    assert_eq!(
        recorder.sent(),
        [
            WireCommand::SendQueuedMessageNow {
                thread_id,
                message_id: 2
            },
            WireCommand::RemoveQueuedMessage {
                thread_id,
                message_id: 1
            },
            WireCommand::RemoveQueuedMessage {
                thread_id,
                message_id: 2
            },
            WireCommand::ClearQueue { thread_id },
            WireCommand::SendQueuedMessageNow {
                thread_id,
                message_id: 1
            },
        ]
    );
}

/// Answer the last search a draft's pickers sent with `found`.
fn answer(
    view: &Entity<WorkspaceView>,
    recorder: &Recorder,
    cx: &mut VisualTestContext,
    found: StartPoints,
) {
    let (search, _, _) = recorder.searches().last().cloned().expect("nothing asked");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| view.start_points(search, Ok(found), cx));
    });
    cx.run_until_parked();
}

fn repository(points: Vec<WireStartPoint>) -> StartPoints {
    StartPoints {
        no_repository: false,
        base: Some("origin/main".into()),
        points,
    }
}

/// A window on a draft in project 1.
fn open_draft(
    cx: &mut TestAppContext,
) -> (Entity<WorkspaceView>, Recorder, &mut VisualTestContext) {
    let mut model = WorkspaceModel::fixture_with_projects();
    model.start_draft(Group::Project(ProjectId::new(1)));
    open(cx, model)
}

/// Let typing in a picker's search pause for long enough to be sent.
fn pause(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(400));
    cx.run_until_parked();
}

/// The issue is searched for from the input box and named by its number
/// once picked; with nothing typed it names the thread.
#[gpui::test]
fn an_issue_is_searched_for_and_picked_in_the_input_box(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open_draft(cx);
    assert!(
        cx.debug_bounds(selector::DRAFT_ISSUE).is_none(),
        "not offered before the daemon said there is a repository"
    );
    answer(&view, &recorder, cx, repository(Vec::new()));

    click(cx, selector::DRAFT_ISSUE);
    let searches = recorder.searches();
    assert_eq!(searches.len(), 2, "{searches:?}");
    assert_eq!(searches[1].1, WireStartKind::Issue);
    cx.simulate_input("cs");
    cx.simulate_input("v");
    pause(cx);
    let searches = recorder.searches();
    assert_eq!(searches.len(), 3, "typing is one search: {searches:?}");
    assert_eq!(searches[2].2, "csv");
    let issue = WireStartPoint::Issue {
        number: 418,
        title: "CSV export breaks on emoji".into(),
        branch: "418-csv-export-breaks-on-emoji".into(),
    };
    answer(&view, &recorder, cx, repository(vec![issue]));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    // Focus is back in the composer: Enter sends.
    cx.simulate_keystrokes("enter");
    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            title: "CSV export breaks on emoji".into(),
            project_id: Some(ProjectId::new(1)),
            model: None,
            issue: Some(WireIssueRef {
                number: 418,
                title: "CSV export breaks on emoji".into(),
            }),
        }]
    );
}

/// Enter before a typed search is answered picks nothing: not the first
/// issue of the search before it.
#[gpui::test]
fn enter_before_the_answer_picks_no_earlier_issue(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open_draft(cx);
    answer(&view, &recorder, cx, repository(Vec::new()));
    let issue = |number, title: &str| WireStartPoint::Issue {
        number,
        title: title.into(),
        branch: String::new(),
    };
    click(cx, selector::DRAFT_ISSUE);
    answer(&view, &recorder, cx, repository(vec![issue(7, "Newest")]));
    cx.simulate_input("csv");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let picked = |view: &Entity<WorkspaceView>, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let picker = view.read(cx).model().start_picker();
            picker.issue().map(|issue| issue.number)
        })
    };
    assert_eq!(picked(&view, cx), None);
    // Still open: answered, Enter picks what was searched for.
    pause(cx);
    answer(&view, &recorder, cx, repository(vec![issue(9, "CSV")]));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(picked(&view, cx), Some(9));
    assert!(recorder.sent().is_empty());
}

/// Under the input box: a new worktree in place of the current checkout,
/// and then the branch it starts from.
#[gpui::test]
fn a_new_worktree_and_its_base_branch_are_picked_under_the_input_box(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open_draft(cx);
    answer(&view, &recorder, cx, repository(Vec::new()));
    assert!(
        cx.debug_bounds(selector::DRAFT_BASE).is_none(),
        "the current checkout has no base to pick"
    );
    click(cx, selector::DRAFT_PLACE);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();

    click(cx, selector::DRAFT_BASE);
    let branch = WireStartPoint::Branch {
        name: "release/2".into(),
        local: false,
    };
    answer(&view, &recorder, cx, repository(vec![branch]));
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds(selector::DRAFT_BASE).is_some(),
        "the list closed, its button stays"
    );
    cx.simulate_input("Ship it");
    cx.simulate_keystrokes("enter");
    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThreadInWorktree {
            title: "Ship it".into(),
            project_id: ProjectId::new(1),
            start: Some(WireStartFrom::BaseBranch {
                name: "release/2".into()
            }),
            model: None,
        }]
    );
}

/// Esc closes a list and goes back to the composer, picking nothing.
#[gpui::test]
fn esc_closes_a_list_and_goes_back_to_the_input_box(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open_draft(cx);
    answer(&view, &recorder, cx, repository(Vec::new()));
    click(cx, selector::DRAFT_ISSUE);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_input("Fix login");
    assert_eq!(composer_text(&view, cx), "Fix login");
}

/// A project whose folder has no git has no worktree, base branch or
/// issue to offer; the model still is.
#[gpui::test]
fn a_project_with_no_git_offers_only_the_model(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open_draft(cx);
    let none = StartPoints {
        no_repository: true,
        ..StartPoints::default()
    };
    answer(&view, &recorder, cx, none);
    give_models(&view, cx);
    for hidden in [
        selector::DRAFT_ISSUE,
        selector::DRAFT_PLACE,
        selector::DRAFT_BASE,
    ] {
        assert!(cx.debug_bounds(hidden).is_none(), "{hidden}");
    }
    assert!(cx.debug_bounds(selector::MODEL_PICKER).is_some());
}

fn give_models(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) {
    let models = [("default", "Default (recommended)"), ("opus", "Opus")];
    let claude = WireProviderStatus {
        provider: WireProvider::Claude,
        checking: false,
        checked_at_ms: None,
        program: WireProgram::Unchecked,
        sign_in: WireSignIn::Unknown,
        models: models
            .map(|(value, label)| WireModel {
                value: value.into(),
                label: label.into(),
                description: None,
                default: value == "default",
            })
            .into(),
    };
    cx.update(|_, cx| view.update(cx, |view, cx| view.set_providers(&[claude], cx)));
    cx.run_until_parked();
}

/// The model is picked in the input box: a draft's goes with its thread, a
/// thread's is sent at once.
#[gpui::test]
fn the_model_is_picked_in_the_input_box(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(1));
    assert!(
        cx.debug_bounds(selector::MODEL_PICKER).is_none(),
        "none known yet"
    );
    give_models(&view, cx);
    click(cx, selector::MODEL_PICKER);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert!(recorder.sent().is_empty(), "kept for the thread");
    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Ship it");
    cx.simulate_keystrokes("enter");
    assert!(
        matches!(&recorder.sent()[..], [WireCommand::CreateThread { model: Some(model), .. }] if model == "opus"),
        "{:?}",
        recorder.sent()
    );

    click(cx, "thread-row-1");
    click(cx, selector::MODEL_PICKER);
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(
        recorder.sent().last(),
        Some(&WireCommand::SetThreadModel {
            thread_id: ThreadId::new(1),
            model: Some("opus".into()),
        })
    );
}
