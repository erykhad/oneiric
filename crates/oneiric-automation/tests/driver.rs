#![cfg(debug_assertions)]
//! The driver behind the automation surface: selectors resolved through the
//! element registry of a freshly drawn frame (not GPUI's test-only debug
//! bounds), input dispatched through the window as the platform would, one
//! event per App update.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AppContext as _, Entity, Pixels, Point, TestAppContext, VisualContext as _, VisualTestContext,
    WindowVisibility, px, size,
};
use gpui_component::Root;
use oneiric_automation::driver;
use oneiric_protocol::WireCommand;
use oneiric_ui::elements::{Role, selector};
use oneiric_ui::view_model::ThreadListModel;
use oneiric_ui::views::{ThreadListEvent, ThreadListView};

#[derive(Clone, Default)]
struct Recorder(Rc<RefCell<Vec<WireCommand>>>);

impl Recorder {
    fn record(&self, event: &ThreadListEvent) {
        let ThreadListEvent::Submit { command, .. } = event;
        self.0.borrow_mut().push(command.clone());
    }
}

fn open(
    cx: &mut TestAppContext,
    model: ThreadListModel,
) -> (Entity<ThreadListView>, Recorder, &mut VisualTestContext) {
    cx.update(oneiric_ui::init);
    let recorder = Recorder::default();
    let sink = recorder.clone();
    let mut view = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let list = cx.new(|cx| ThreadListView::new(model, window, cx));
        window
            .subscribe(&list, cx, move |_, event, _, _| sink.record(event))
            .detach();
        view = Some(list.clone());
        Root::new(list, window, cx)
    });
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    (view.unwrap(), recorder, cx)
}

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

fn composer_text(view: &Entity<ThreadListView>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| view.read(cx).composer_text(cx))
}

#[gpui::test]
async fn clicking_and_typing_by_selector_submits_a_command(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, ThreadListModel::fixture(0));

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
        *recorder.0.borrow(),
        [WireCommand::CreateThread {
            title: "Fix the Login, now!".into()
        }]
    );
    assert_eq!(composer_text(&view, cx), "");
}

#[gpui::test]
async fn clicking_the_button_by_selector_submits(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, ThreadListModel::fixture(0));

    click(cx, selector::NEW_THREAD_BUTTON).await.unwrap();

    assert_eq!(recorder.0.borrow().len(), 1);
}

#[gpui::test]
async fn unknown_selectors_and_keys_are_errors(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, ThreadListModel::fixture(0));

    let error = click(cx, "nope").await.unwrap_err();
    assert!(error.contains("new-thread-button"), "{error}");
    let error = press_keys(cx, "enter foo-a").await.unwrap_err();
    assert!(error.contains("foo-a"), "{error}");
    // A bad key sequence is rejected before anything is dispatched.
    assert!(recorder.0.borrow().is_empty());
}

#[gpui::test]
async fn a_fresh_frame_lists_what_was_painted(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, ThreadListModel::fixture(1));

    let frame = driver::fresh_frame(cx.window_handle(), &mut cx.to_async())
        .await
        .unwrap();
    let summary: Vec<(&str, Role)> = frame
        .elements
        .iter()
        .map(|e| (e.selector.as_str(), e.role))
        .collect();
    assert_eq!(
        summary,
        [
            (selector::STATUS_LINE, Role::Text),
            (selector::COMPOSER_INPUT, Role::TextInput),
            (selector::NEW_THREAD_BUTTON, Role::Button),
            ("thread-row-1", Role::ListItem),
        ]
    );
    assert_eq!(
        frame.scale_factor,
        cx.update(|window, _| window.scale_factor())
    );
}

#[gpui::test]
async fn a_fresh_frame_shows_changes_made_since_the_last_paint(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, ThreadListModel::fixture(1));
    // A row arrives and nothing has painted it yet.
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.model_mut()
                .apply(&oneiric_protocol::ServerMessage::Event {
                    seq: 2,
                    event: oneiric_protocol::WireEvent::ThreadCreated {
                        thread_id: 2,
                        title: "Second".into(),
                        created_at_ms: 0,
                    },
                });
            cx.notify();
        });
    });

    let frame = driver::fresh_frame(cx.window_handle(), &mut cx.to_async())
        .await
        .unwrap();

    assert!(frame.find("thread-row-2").is_some(), "{:?}", frame.elements);
}

#[gpui::test]
async fn typing_a_newline_submits_before_the_rest_is_typed(cx: &mut TestAppContext) {
    // As with a real keyboard: Enter submits "abc" (and clears the composer)
    // before "def" is typed.
    let (view, recorder, cx) = open(cx, ThreadListModel::fixture(0));
    click(cx, selector::COMPOSER_INPUT).await.unwrap();

    type_text(cx, "abc\ndef").await.unwrap();

    assert_eq!(
        *recorder.0.borrow(),
        [WireCommand::CreateThread {
            title: "abc".into()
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
    let (_view, recorder, cx) = open(cx, ThreadListModel::fixture(0));
    cx.simulate_visibility_change(WindowVisibility::Hidden);

    let error = click(cx, selector::NEW_THREAD_BUTTON).await.unwrap_err();

    assert!(error.contains("minimised"), "{error}");
    assert!(recorder.0.borrow().is_empty());
}
