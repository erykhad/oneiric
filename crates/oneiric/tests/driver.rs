//! The driver behind the automation surface: selectors resolved through the
//! element registry (not GPUI's test-only debug bounds), input dispatched
//! through the window as the platform would.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use gpui_component::Root;
use oneiric::driver;
use oneiric_protocol::WireCommand;
use oneiric_ui::elements::{Role, selector};
use oneiric_ui::view_model::ThreadListModel;
use oneiric_ui::views::{CommandSink, ThreadListView};

#[derive(Clone, Default)]
struct Recorder(Rc<RefCell<Vec<WireCommand>>>);

impl CommandSink for Recorder {
    fn send(&self, command: WireCommand) -> Result<(), String> {
        self.0.borrow_mut().push(command);
        Ok(())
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
        let list = cx.new(|cx| ThreadListView::new(model, Rc::new(sink), window, cx));
        view = Some(list.clone());
        Root::new(list, window, cx)
    });
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    (view.unwrap(), recorder, cx)
}

fn run<R>(cx: &mut VisualTestContext, f: impl FnOnce(&mut gpui::Window, &mut gpui::App) -> R) -> R {
    let result = cx.update(f);
    cx.run_until_parked();
    result
}

#[gpui::test]
fn clicking_and_typing_by_selector_submits_a_command(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, ThreadListModel::fixture(0));

    let point = run(cx, |window, cx| {
        driver::click(selector::COMPOSER_INPUT, window, cx)
    })
    .unwrap();
    assert_eq!(
        Some(point),
        cx.debug_bounds(selector::COMPOSER_INPUT)
            .map(|b| b.center())
    );
    run(cx, |window, cx| {
        driver::type_text("Fix the Login, now!", window, cx)
    });
    assert_eq!(
        cx.update(|_, cx| view.read(cx).composer_text(cx)),
        "Fix the Login, now!"
    );

    run(cx, |window, cx| driver::press_keys("enter", window, cx)).unwrap();

    assert_eq!(
        *recorder.0.borrow(),
        [WireCommand::CreateThread {
            title: "Fix the Login, now!".into()
        }]
    );
    assert_eq!(cx.update(|_, cx| view.read(cx).composer_text(cx)), "");
}

#[gpui::test]
fn clicking_the_button_by_selector_submits(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, ThreadListModel::fixture(0));

    run(cx, |window, cx| {
        driver::click(selector::NEW_THREAD_BUTTON, window, cx)
    })
    .unwrap();

    assert_eq!(recorder.0.borrow().len(), 1);
}

#[gpui::test]
fn unknown_selectors_and_keys_are_errors(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, ThreadListModel::fixture(0));

    let error = run(cx, |window, cx| driver::click("nope", window, cx)).unwrap_err();
    assert!(error.contains("new-thread-button"), "{error}");
    let error = run(cx, |window, cx| {
        driver::press_keys("enter foo-a", window, cx)
    })
    .unwrap_err();
    assert!(error.contains("foo-a"), "{error}");
    // A bad key sequence is rejected before anything is dispatched.
    assert!(recorder.0.borrow().is_empty());
}

#[gpui::test]
fn elements_lists_what_was_painted(cx: &mut TestAppContext) {
    let (_view, _recorder, cx) = open(cx, ThreadListModel::fixture(1));

    let elements = cx.update(|_, cx| driver::elements(cx));
    let summary: Vec<(&str, Role)> = elements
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
}
