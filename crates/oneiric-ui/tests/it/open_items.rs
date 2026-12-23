//! The open pull requests and issues at the sidebar's foot, driven through
//! GPUI's real input dispatch in a test window (ADR 0032). What a daemon
//! reads for them is covered by `oneiric-server`'s own tests.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use gpui::{Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, point, px, size};
use oneiric_protocol::open_items::{WireOpenItemKind, WireOpenItems};
use oneiric_protocol::{ProjectId, ThreadId};
use oneiric_ui::elements::selector;
use oneiric_ui::test_support::{click, open};
use oneiric_ui::view_model::open_items::{OpenItemRow, fixture};
use oneiric_ui::view_model::{Group, RightPanel, WorkspaceModel};
use oneiric_ui::views::WorkspaceEvent;

fn named(selector: String) -> &'static str {
    selector.leak()
}

/// Thread 4, of project 1, is selected; nothing is known of its items.
fn model() -> WorkspaceModel {
    let mut model = WorkspaceModel::fixture_with_projects();
    model.select_thread(ThreadId::new(4));
    model
}

fn height(cx: &mut VisualTestContext) -> Pixels {
    cx.debug_bounds(selector::OPEN_ITEMS).unwrap().size.height
}

/// They show once the daemon says the project is on GitHub, and only for
/// the project shown.
#[gpui::test]
fn the_open_items_are_those_of_the_project_shown(cx: &mut TestAppContext) {
    let (view, _recorder, cx) = open(cx, model());
    assert!(cx.debug_bounds(selector::OPEN_ITEMS).is_none());

    let project = ProjectId::new(1);
    cx.update(|_, cx| view.update(cx, |view, cx| view.set_open_items(project, fixture(), cx)));
    cx.run_until_parked();
    let pull = named(selector::open_item(WireOpenItemKind::PullRequest, 131));
    assert!(cx.debug_bounds(pull).is_some());
    assert_eq!(height(cx), px(190.));

    // A thread in no project has none, and one in a project elsewhere.
    click(cx, named(selector::thread_row(ThreadId::new(3))));
    assert!(cx.debug_bounds(selector::OPEN_ITEMS).is_none());
    let elsewhere = WireOpenItems {
        read_at_ms: Some(1),
        ..WireOpenItems::default()
    };
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_open_items(ProjectId::new(2), elsewhere, cx)
        })
    });
    click(cx, named(selector::thread_row(ThreadId::new(2))));
    assert!(cx.debug_bounds(selector::OPEN_ITEMS).is_none());

    // Back at the first, as it was; a draft in the project shows them too.
    click(cx, named(selector::thread_row(ThreadId::new(4))));
    assert_eq!(height(cx), px(190.));
    click(cx, named(selector::new_thread_in(Group::Project(project))));
    assert!(cx.debug_bounds(pull).is_some());
}

/// Dragging the line over them gives them more room, which they keep while
/// another thread is shown.
#[gpui::test]
fn dragging_their_top_edge_resizes_them(cx: &mut TestAppContext) {
    let mut model = model();
    model.set_open_items(ProjectId::new(1), fixture());
    let (_view, _recorder, cx) = open(cx, model);
    let list = cx.debug_bounds(selector::OPEN_ITEMS).unwrap();
    let line = point(list.center().x, list.top());

    cx.simulate_mouse_move(line, None, Modifiers::none());
    cx.simulate_mouse_down(line, MouseButton::Left, Modifiers::none());
    for up in [20., 60., 100.] {
        let at = line - point(px(0.), px(up));
        cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }
    let end = line - point(px(0.), px(100.));
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let dragged = height(cx);
    assert!(
        (dragged - px(290.)).abs() <= px(2.),
        "dragged 100 up from 190: {dragged:?}"
    );

    click(cx, named(selector::thread_row(ThreadId::new(3))));
    assert!(cx.debug_bounds(selector::OPEN_ITEMS).is_none());
    click(cx, named(selector::thread_row(ThreadId::new(4))));
    assert_eq!(height(cx), dragged);
}

/// "Show more" asks for the next page of its kind; a title folds its kind.
#[gpui::test]
fn show_more_asks_for_the_next_page(cx: &mut TestAppContext) {
    let mut model = model();
    model.set_open_items(ProjectId::new(1), fixture());
    let (_view, recorder, cx) = open(cx, model);

    let more = named(selector::open_items_more(WireOpenItemKind::Issue));
    click(cx, more);
    assert!(
        recorder
            .events()
            .contains(&WorkspaceEvent::ReadMoreOpenItems {
                project_id: ProjectId::new(1),
                kind: WireOpenItemKind::Issue,
            })
    );

    click(
        cx,
        named(selector::open_items_section(WireOpenItemKind::Issue)),
    );
    assert!(cx.debug_bounds(more).is_none());
}

/// A pull request opens in the panel for the selected thread; an issue, or
/// a pull request with no thread to show it in, on its page.
#[gpui::test]
fn a_pull_request_opens_in_the_panel_and_an_issue_on_its_page(cx: &mut TestAppContext) {
    let project = ProjectId::new(1);
    let mut model = model();
    model.set_open_items(project, fixture());
    let (view, _recorder, cx) = open(cx, model);
    let pull = named(selector::open_item(WireOpenItemKind::PullRequest, 128));

    click(cx, pull);
    cx.update(|_, cx| {
        let model = view.read(cx).model();
        assert!(model.shows_panel(RightPanel::PullRequests));
        assert_eq!(model.pull_request_panel().opened(), Some(128));
    });
    assert_eq!(cx.opened_url(), None);

    click(cx, named(selector::open_item(WireOpenItemKind::Issue, 418)));
    let page = "https://github.com/acme/web/issues/418";
    assert_eq!(cx.opened_url().as_deref(), Some(page));

    click(cx, named(selector::new_thread_in(Group::Project(project))));
    click(cx, pull);
    let page = "https://github.com/acme/web/pull/128";
    assert_eq!(cx.opened_url().as_deref(), Some(page));
}

/// "Show more" says it is reading at once, before the daemon does: it may
/// be reading something else first.
#[gpui::test]
fn show_more_says_so_at_once(cx: &mut TestAppContext) {
    let mut model = model();
    model.set_open_items(ProjectId::new(1), fixture());
    let (view, _recorder, cx) = open(cx, model);
    click(
        cx,
        named(selector::open_items_more(WireOpenItemKind::Issue)),
    );
    let rows = cx.update(|_, cx| view.read(cx).model().open_item_rows().unwrap());
    assert_eq!(
        rows.last(),
        Some(&OpenItemRow::More {
            kind: WireOpenItemKind::Issue,
            loading: true
        })
    );
}

/// Dragged tall and the window then made small, the list still ends within
/// the sidebar, over its footer.
#[gpui::test]
fn they_fit_a_window_made_smaller(cx: &mut TestAppContext) {
    let mut model = model();
    model.set_open_items(ProjectId::new(1), fixture());
    let (_view, _recorder, cx) = open(cx, model);
    cx.simulate_resize(size(px(1200.), px(1200.)));
    cx.run_until_parked();
    let line = {
        let list = cx.debug_bounds(selector::OPEN_ITEMS).unwrap();
        point(list.center().x, list.top())
    };
    cx.simulate_mouse_move(line, None, Modifiers::none());
    cx.simulate_mouse_down(line, MouseButton::Left, Modifiers::none());
    for up in [20., 300., 600.] {
        let at = line - point(px(0.), px(up));
        cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }
    let end = line - point(px(0.), px(600.));
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert!(height(cx) > px(700.), "{:?}", height(cx));

    cx.simulate_resize(size(px(1200.), px(500.)));
    cx.run_until_parked();
    let list = cx.debug_bounds(selector::OPEN_ITEMS).unwrap();
    let footer = cx
        .debug_bounds(selector::ADD_PROJECT_FOOTER_BUTTON)
        .unwrap();
    assert!(
        list.bottom() <= footer.top(),
        "the list ends at {:?}, its footer starts at {:?}",
        list.bottom(),
        footer.top()
    );
}
