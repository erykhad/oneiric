//! The thread list's composer, driven through GPUI's real input dispatch in a
//! test window: clicks land on the bounds recorded for debug selectors, and
//! typing goes through key dispatch and the focused input handler.
//!
//! The command sink here only records commands; the same view against a real
//! daemon is covered by `crates/oneiric/tests/click_through.rs`.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use gpui_component::Root;
use oneiric_protocol::{ServerMessage, WireCommand, WireEvent};
use oneiric_ui::elements::{ElementRegistry, Role, selector};
use oneiric_ui::view_model::{ConnectionStatus, ThreadListModel};
use oneiric_ui::views::{CommandSink, ThreadListView};

#[derive(Clone, Default)]
struct Recorder(Rc<RefCell<Vec<WireCommand>>>);

impl CommandSink for Recorder {
    fn send(&self, command: WireCommand) -> Result<(), String> {
        self.0.borrow_mut().push(command);
        Ok(())
    }
}

impl Recorder {
    fn sent(&self) -> Vec<WireCommand> {
        self.0.borrow().clone()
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

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} was not painted"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn composer_text(view: &Entity<ThreadListView>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| view.read(cx).composer_text(cx))
}

fn status_label(view: &Entity<ThreadListView>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| view.read(cx).model().status_label())
}

#[gpui::test]
fn clicking_new_thread_sends_the_typed_title_and_clears_the_input(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, ThreadListModel::fixture(0));

    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Fix login");
    assert_eq!(composer_text(&view, cx), "Fix login");

    click(cx, selector::NEW_THREAD_BUTTON);

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            title: "Fix login".into()
        }]
    );
    assert_eq!(composer_text(&view, cx), "");
    // Never optimistic: no row until the daemon's event arrives.
    assert!(cx.update(|_, cx| view.read(cx).model().rows().is_empty()));
    assert!(cx.debug_bounds("thread-row-1").is_none());
}

#[gpui::test]
fn enter_in_the_input_submits(cx: &mut TestAppContext) {
    let (view, recorder, cx) = open(cx, ThreadListModel::fixture(0));

    click(cx, selector::COMPOSER_INPUT);
    cx.simulate_input("Ship it");
    cx.simulate_keystrokes("enter");

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread {
            title: "Ship it".into()
        }]
    );
    assert_eq!(composer_text(&view, cx), "");
}

#[gpui::test]
fn an_empty_title_is_sent_for_the_daemon_to_judge(cx: &mut TestAppContext) {
    let (_view, recorder, cx) = open(cx, ThreadListModel::fixture(0));

    click(cx, selector::NEW_THREAD_BUTTON);

    assert_eq!(
        recorder.sent(),
        [WireCommand::CreateThread { title: "".into() }]
    );
}

#[gpui::test]
fn the_row_appears_when_the_daemon_event_arrives(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, ThreadListModel::fixture(0));
    assert!(cx.debug_bounds("thread-row-1").is_none());

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.model_mut().apply(&ServerMessage::Event {
                seq: 1,
                event: WireEvent::ThreadCreated {
                    thread_id: 1,
                    title: "Fix login".into(),
                    created_at_ms: 0,
                },
            });
            cx.notify();
        });
    });
    cx.run_until_parked();

    assert!(cx.debug_bounds("thread-row-1").is_some());
    assert_eq!(status_label(&view, cx), "1 threads");
}

#[gpui::test]
fn submitting_while_disconnected_sends_nothing_and_keeps_the_text(cx: &mut TestAppContext) {
    let mut model = ThreadListModel::default();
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

#[gpui::test]
fn the_element_registry_matches_the_debug_selectors(cx: &mut TestAppContext) {
    // The live automation surface resolves selectors through the registry,
    // because GPUI only exposes debug bounds to test contexts.
    let (_view, _recorder, cx) = open(cx, ThreadListModel::fixture(2));

    let elements = cx.update(|_, cx| cx.global::<ElementRegistry>().elements().to_vec());
    for (name, role) in [
        (selector::COMPOSER_INPUT, Role::TextInput),
        (selector::NEW_THREAD_BUTTON, Role::Button),
        (selector::STATUS_LINE, Role::Text),
        ("thread-row-1", Role::ListItem),
        ("thread-row-2", Role::ListItem),
    ] {
        let element = elements
            .iter()
            .find(|element| element.selector == name)
            .unwrap_or_else(|| panic!("{name} missing from {elements:?}"));
        assert_eq!(element.role, role, "{name}");
        assert_eq!(Some(element.bounds), cx.debug_bounds(name), "{name}");
    }
    let button = elements
        .iter()
        .find(|element| element.selector == selector::NEW_THREAD_BUTTON)
        .unwrap();
    assert_eq!(button.label, "New thread");
}
