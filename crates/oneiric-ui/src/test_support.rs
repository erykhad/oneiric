//! GPUI test helpers for the workspace, for tests in this and other crates.
//! Behind the `test-support` feature, which only `[dev-dependencies]` enable.
//!
//! [`open`] puts a [`WorkspaceView`] in a test window under a root view that
//! does what the desktop app's root does for the element registry
//! ([`frame_root`]) and records the view's events instead of sending them.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render,
    Styled as _, Subscription, TestAppContext, VisualTestContext, Window, px, size,
};
use gpui_component::Root;
use oneiric_protocol::composer::{WireThreadSetup, WireUserMessage};
use oneiric_protocol::git::WireChangesSource;
use oneiric_protocol::start::WireStartKind;
use oneiric_protocol::{ThreadId, WireCommand};

use crate::elements::frame_root;
use crate::view_model::pull_request_panel::PullRequestRequest;
use crate::view_model::pull_request_panel::editing::OptionsRequest;
use crate::view_model::terminals::TerminalRequest;
use crate::view_model::{SubmissionId, WorkspaceModel};
use crate::views::{WorkspaceEvent, WorkspaceView};

/// The commands a workspace submitted, the changes it asked the daemon to
/// read, and what it asked of pull requests, in order.
#[derive(Clone, Default)]
pub struct Recorder {
    sent: Rc<RefCell<Vec<(SubmissionId, WireCommand)>>>,
    reads: Rc<RefCell<Vec<(ThreadId, WireChangesSource)>>>,
    acts: Rc<RefCell<Vec<PullRequestRequest>>>,
    options: Rc<RefCell<Vec<OptionsRequest>>>,
    searches: Rc<RefCell<Vec<(u64, WireStartKind, String)>>>,
    events: Rc<RefCell<Vec<WorkspaceEvent>>>,
    terminal: Rc<RefCell<Vec<TerminalRequest>>>,
}

impl Recorder {
    /// Record a submitted command, a read of a source's changes or an
    /// action on a pull request; asking for an earlier page of the
    /// conversation sends none.
    fn record(&self, event: &WorkspaceEvent) {
        self.events.borrow_mut().push(event.clone());
        match event {
            WorkspaceEvent::Submit { id, command } => {
                self.sent.borrow_mut().push((*id, command.clone()));
            }
            WorkspaceEvent::ReadChanges {
                thread_id, source, ..
            } => self.reads.borrow_mut().push((*thread_id, source.clone())),
            WorkspaceEvent::ActOnPullRequest(request) => {
                self.acts.borrow_mut().push(request.clone());
            }
            WorkspaceEvent::ReadPullRequestOptions(request) => {
                self.options.borrow_mut().push(request.clone());
            }
            WorkspaceEvent::FindStartPoints {
                search,
                kind,
                query,
                ..
            } => self
                .searches
                .borrow_mut()
                .push((*search, *kind, query.clone())),
            WorkspaceEvent::Terminal(request) => {
                self.terminal.borrow_mut().push(request.clone());
            }
            _ => {}
        }
    }

    /// What was asked of terminals since this was last called.
    pub fn take_terminal(&self) -> Vec<TerminalRequest> {
        std::mem::take(&mut self.terminal.borrow_mut())
    }

    /// Every event, in order.
    pub fn events(&self) -> Vec<WorkspaceEvent> {
        self.events.borrow().clone()
    }

    /// The details' lists asked for.
    pub fn options(&self) -> Vec<OptionsRequest> {
        self.options.borrow().clone()
    }

    /// What was asked of pull requests.
    pub fn acts(&self) -> Vec<PullRequestRequest> {
        self.acts.borrow().clone()
    }

    /// What a draft's pickers asked to find: each search's id, kind and
    /// query.
    pub fn searches(&self) -> Vec<(u64, WireStartKind, String)> {
        self.searches.borrow().clone()
    }

    /// The sources whose changes were asked for, and for which thread.
    pub fn reads(&self) -> Vec<(ThreadId, WireChangesSource)> {
        self.reads.borrow().clone()
    }

    pub fn sent(&self) -> Vec<WireCommand> {
        self.sent
            .borrow()
            .iter()
            .map(|(_, command)| command.clone())
            .collect()
    }

    pub fn last_id(&self) -> SubmissionId {
        self.sent.borrow().last().expect("nothing was sent").0
    }
}

/// The window's root view in tests: the workspace, its events recorded.
struct TestRoot {
    workspace: Entity<WorkspaceView>,
    _subscription: Subscription,
}

impl Render for TestRoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        frame_root(cx).size_full().child(self.workspace.clone())
    }
}

/// A 960×640 test window showing a workspace over `model`, with the
/// workspace's keys bound as the app binds them, and what it submits.
pub fn open(
    cx: &mut TestAppContext,
    model: WorkspaceModel,
) -> (Entity<WorkspaceView>, Recorder, &mut VisualTestContext) {
    cx.update(crate::init).unwrap();
    cx.update(|cx| {
        cx.bind_keys(crate::views::key_bindings());
        cx.bind_keys(crate::terminal::key_bindings());
    });
    let recorder = Recorder::default();
    let sink = recorder.clone();
    let mut view = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| WorkspaceView::new(model, window, cx));
        view = Some(workspace.clone());
        let root = cx.new(|cx| TestRoot {
            _subscription: cx.subscribe(&workspace, move |_, _, event, _| sink.record(event)),
            workspace,
        });
        Root::new(root, window, cx)
    });
    cx.simulate_resize(size(px(960.0), px(640.0)));
    cx.run_until_parked();
    (view.unwrap(), recorder, cx)
}

/// Click the centre of the element painted with debug selector `selector`.
pub fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} was not painted"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

/// What a new thread starts with when only `text` was typed in its draft.
pub fn first_message(text: &str) -> WireThreadSetup {
    WireThreadSetup {
        message: Some(WireUserMessage {
            text: text.to_owned(),
            attachments: Vec::new(),
        }),
        ..WireThreadSetup::default()
    }
}

pub fn composer_text(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| view.read(cx).composer_text(cx))
}

pub fn status_label(view: &Entity<WorkspaceView>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| view.read(cx).model().status_label())
}
