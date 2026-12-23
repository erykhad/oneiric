#![cfg(debug_assertions)]
//! The driver behind the automation surface: selectors resolved through the
//! element registry of a freshly drawn frame (not GPUI's test-only debug
//! bounds), input dispatched through the window as the platform would, one
//! event per App update.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{
    Pixels, Point, Role, TestAppContext, VisualContext as _, VisualTestContext, WindowVisibility,
};
use oneiric_automation::driver;
use oneiric_protocol::{ThreadId, WireCommand};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{composer_text, first_message, open};
use oneiric_ui::view_model::{Group, WorkspaceModel};

async fn click(cx: &mut VisualTestContext, selector: &str) -> Result<Point<Pixels>, String> {
    let window = cx.window_handle();
    let mut async_cx = cx.to_async();
    let frame = driver::fresh_frame(window, &mut async_cx).await?;
    let (point, gesture) = driver::click(&frame, selector)?;
    driver::perform(gesture, window, &mut async_cx).await?;
    cx.run_until_parked();
    Ok(point)
}

async fn type_text(cx: &mut VisualTestContext, text: &str) -> Result<(), String> {
    let window = cx.window_handle();
    let gesture = driver::type_text(text)?;
    driver::perform(gesture, window, &mut cx.to_async()).await?;
    cx.run_until_parked();
    Ok(())
}

async fn press_keys(cx: &mut VisualTestContext, keys: &str) -> Result<(), String> {
    let window = cx.window_handle();
    let gesture = cx.update(|_, cx| driver::press_keys(keys, cx))?;
    driver::perform(gesture, window, &mut cx.to_async()).await?;
    cx.run_until_parked();
    Ok(())
}

#[gpui::test]
async fn clicking_and_typing_by_selector_submits_a_command(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));

    let point = click(cx, selector::COMPOSER_INPUT).await.unwrap();
    assert_eq!(
        Some(point),
        cx.debug_bounds(selector::COMPOSER_INPUT)
            .map(|b| b.center())
    );
    type_text(cx, "Fix the Login, now!").await.unwrap();
    assert_eq!(composer_text(&view, cx), "Fix the Login, now!");

    press_keys(cx, "enter").await.unwrap();

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            setup: first_message("Fix the Login, now!"),
            issue: None,
            model: None,
            title: String::new(),
            project_id: None,
        }]
    );
    assert_eq!(composer_text(&view, cx), "");
}

/// A hover moves the pointer to the element and leaves it there, pressing
/// nothing.
#[gpui::test]
async fn hovering_by_selector_moves_the_pointer_and_presses_nothing(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    let window = cx.window_handle();
    let mut async_cx = cx.to_async();
    let frame = driver::fresh_frame(window, &mut async_cx).await.unwrap();
    let (point, gesture) = driver::hover(&frame, selector::NEW_THREAD_BUTTON).unwrap();
    driver::perform(gesture, window, &mut async_cx)
        .await
        .unwrap();
    cx.run_until_parked();

    assert_eq!(
        Some(point),
        cx.debug_bounds(selector::NEW_THREAD_BUTTON)
            .map(|b| b.center())
    );
    assert_eq!(cx.update(|window, _| window.mouse_position()), point);
    assert!(recorder.sent().is_empty());
    assert!(driver::hover(&frame, "nope").is_err());
}

#[gpui::test]
async fn clicking_the_button_by_selector_submits(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));

    click(cx, selector::NEW_THREAD_BUTTON).await.unwrap();

    assert_eq!(recorder.sent().len(), 1);
}

#[gpui::test]
async fn unknown_selectors_and_keys_are_errors(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));

    let error = click(cx, "nope").await.unwrap_err();
    assert!(error.contains("new-thread-button"), "{error}");
    let error = press_keys(cx, "enter foo-a").await.unwrap_err();
    assert!(error.contains("foo-a"), "{error}");
    // A bad key sequence is rejected before anything is dispatched.
    assert!(recorder.sent().is_empty());
}

#[gpui::test]
async fn a_fresh_frame_lists_what_was_painted(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, WorkspaceModel::fixture(1));

    let frame = driver::fresh_frame(cx.window_handle(), &mut cx.to_async())
        .await
        .unwrap();
    let summary: Vec<(&str, Role)> = frame
        .elements
        .iter()
        .map(|e| (e.selector(), e.tag.role))
        .collect();
    // The title bar first, then the sidebar (its foot last), the centre, the right pane's
    // tabs and the status bar;
    // the status line is painted only when there is something wrong to say (not here:
    // connected, no notice).
    assert_eq!(
        summary,
        [
            (selector::SEARCH_BOX, Role::Button),
            (selector::TITLE, Role::Label),
            (selector::ACCOUNT_BUTTON, Role::Button),
            (
                selector::new_thread_in(Group::NoProject).as_str(),
                Role::Button
            ),
            (
                selector::group_row(Group::NoProject).as_str(),
                Role::ListItem
            ),
            (
                selector::rename_thread(ThreadId::new(1)).as_str(),
                Role::Button
            ),
            (
                selector::archive_thread(ThreadId::new(1)).as_str(),
                Role::Button
            ),
            (
                selector::thread_row(ThreadId::new(1)).as_str(),
                Role::ListItem
            ),
            (selector::SIDEBAR_COLLAPSE, Role::Button),
            (selector::ARCHIVED_BUTTON, Role::Button),
            (selector::ADD_PROJECT_FOOTER_BUTTON, Role::Button),
            (selector::COMPOSER_INPUT, Role::MultilineTextInput),
            (selector::ATTACH_BUTTON, Role::Button),
            (selector::MENTION_BUTTON, Role::Button),
            (selector::COMMANDS_BUTTON, Role::Button),
            (selector::MODE_PICKER, Role::Button),
            (selector::DRAFT_RUNS, Role::Button),
            (selector::NEW_THREAD_BUTTON, Role::Button),
            (selector::right_tab("Changes").as_str(), Role::Tab),
            (selector::right_tab("History").as_str(), Role::Tab),
            (selector::RIGHT_PANEL_FULL_SCREEN, Role::Button),
            (selector::RIGHT_PANEL_MORE, Role::Button),
            (selector::SUBAGENTS_TOGGLE, Role::Button),
            (selector::PULL_REQUESTS_TOGGLE, Role::Button),
            (selector::RIGHT_PANEL_TOGGLE, Role::Button),
        ]
    );
    assert_eq!(
        frame.scale_factor,
        cx.update(|window, _| window.scale_factor())
    );
}

#[gpui::test]
async fn a_fresh_frame_shows_changes_made_since_the_last_paint(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, WorkspaceModel::fixture(1));
    // A row arrives and nothing has painted it yet.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let thread = oneiric_protocol::WireThread {
                ended_turn: None,
                created_by: None,
                context: None,
                effort: None,
                model: None,
                thread_id: ThreadId::new(2),
                project_id: None,
                title: "Second".into(),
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
                terminal: None,
                seed: None,
            };
            view.upsert_thread(&thread, window, cx);
        });
    });

    let frame = driver::fresh_frame(cx.window_handle(), &mut cx.to_async())
        .await
        .unwrap();

    assert!(
        frame
            .find(&selector::thread_row(ThreadId::new(2)))
            .is_some(),
        "{:?}",
        frame.elements
    );
}

#[gpui::test]
async fn typing_a_newline_submits_before_the_rest_is_typed(cx: &mut TestAppContext) {
    // As with a real keyboard: Enter submits "abc" (and clears the composer)
    // before "def" is typed.
    let (view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    click(cx, selector::COMPOSER_INPUT).await.unwrap();

    type_text(cx, "abc\ndef").await.unwrap();

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            setup: first_message("abc"),
            issue: None,
            model: None,
            title: String::new(),
            project_id: None,
        }]
    );
    assert_eq!(composer_text(&view, cx), "def");
}

#[test]
fn text_longer_than_the_limit_is_refused_before_typing() {
    let at_limit = "x".repeat(driver::MAX_TYPED_CHARS);
    assert_eq!(driver::type_text(&at_limit).unwrap().len(), at_limit.len());
    let error = driver::type_text(&format!("{at_limit}x")).unwrap_err();
    assert!(error.contains("at most"), "{error}");
}

#[gpui::test]
async fn a_hidden_window_refuses_clicks_instead_of_using_stale_bounds(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, WorkspaceModel::fixture(0));
    cx.simulate_visibility_change(WindowVisibility::Hidden);

    let error = click(cx, selector::NEW_THREAD_BUTTON).await.unwrap_err();

    assert!(error.contains("minimised"), "{error}");
    assert!(recorder.sent().is_empty());
}
