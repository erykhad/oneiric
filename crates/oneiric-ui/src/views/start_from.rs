//! The new thread's pickers, in and under its composer (ADR 0022): the
//! issue it starts from, in the input box; where it works, the project's
//! current checkout or a new worktree, under it; and the base branch of
//! the worktree's new branch, at that row's end. The issue and the base
//! branch are searched for: a button that opens gpui-component's
//! [`Command`] in a [`Popover`], over what the daemon finds.
//!
//! The words, the rows and what is picked come from
//! [`crate::view_model::start_from`]; the view draws them, waits for
//! typing to pause before it searches, and emits
//! [`WorkspaceEvent::FindStartPoints`]. A branch's row is Zed's branch
//! picker's: its name over who committed to it last, when and what, local
//! branches apart from remote ones.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, AppContext as _, Context, Entity, Focusable as _, IntoElement,
    ParentElement, Pixels, Role, SharedString, StatefulInteractiveElement as _, Styled, WeakEntity,
    Window, div, px,
};
use gpui_component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_component::menu::DropdownMenu as _;
use gpui_component::popover::Popover;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Icon, IndexPath};
use oneiric_protocol::ProjectId;

use super::{WorkspaceEvent, WorkspaceView, described_item, note};
use crate::components::{MenuTrigger, TriggerFace};
use crate::elements::{Tag, selector};
use crate::theme::{
    ActiveColors as _, Color, ControlSize, IconSize, StyledTypography as _, TextSize,
};
use crate::view_model::Tone;
use crate::view_model::start_from::{BranchPlace, StartList, StartRow, StartSearch};

const ISSUE_ICON: &str = "icons/circle.svg";
const GIT_BRANCH_ICON: &str = "icons/git-branch.svg";
const FOLDER_ICON: &str = "icons/folder.svg";
const CHECK_ICON: &str = "icons/check.svg";
/// A remote branch's icon: its host's, or any other's.
const GITHUB_ICON: &str = "icons/brand-github.svg";
const SERVER_ICON: &str = "icons/server.svg";
const CURRENT_CHECKOUT: &str = "Current checkout";
const NEW_WORKTREE: &str = "New worktree";
/// A list's width, and its rows' height before it scrolls: the issues',
/// and the branches', as wide as Zed's branch picker when it drops down
/// from a button (20 rems; its modal is 34).
const LIST_WIDTH: Pixels = px(340.);
const LIST_MAX_HEIGHT: Pixels = px(240.);
const BRANCHES_WIDTH: Pixels = px(320.);
const BRANCHES_MAX_HEIGHT: Pixels = px(320.);
/// What a branch's two lines take back of a [`CommandItem`]'s padding (6),
/// to have that of Zed's rows (4).
const BRANCH_INSET: Pixels = px(-2.);
/// The space over the row under the composer.
const PLACE_ROW_TOP: Pixels = px(4.);
/// How long typing must pause before the daemon is asked: a search costs
/// the user a `gh` call.
const SEARCH_PAUSE: Duration = Duration::from_millis(300);

/// The picker open now: its search field and highlighted row.
pub(super) struct OpenStartList {
    list: StartList,
    /// The draft it is for ([`StartPicker::draft`]).
    ///
    /// [`StartPicker::draft`]: crate::view_model::start_from::StartPicker::draft
    draft: u64,
    state: Entity<CommandState>,
}

impl WorkspaceView {
    /// The row under a project's draft's composer: where the thread
    /// works, and, for a new worktree (`worktree`), the branch its own
    /// starts from.
    pub(super) fn render_draft_place(&self, worktree: bool, cx: &mut Context<Self>) -> AnyElement {
        let (label, icon) = if worktree {
            (NEW_WORKTREE, GIT_BRANCH_ICON)
        } else {
            (CURRENT_CHECKOUT, FOLDER_ICON)
        };
        let view = cx.entity().downgrade();
        let place = MenuTrigger::new(
            Tag::new(
                selector::DRAFT_PLACE,
                Role::Button,
                format!("Works in: {label}"),
            ),
            TriggerFace::Picker,
        )
        .text(label)
        .icon(icon)
        .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
            [
                (
                    CURRENT_CHECKOUT,
                    "In the project's folder, on the branch it has checked out",
                    false,
                ),
                (NEW_WORKTREE, "In a folder and on a branch of its own", true),
            ]
            .into_iter()
            .fold(
                menu.check_side(gpui_component::Side::Right),
                |menu, (label, description, value)| {
                    let view = view.clone();
                    menu.item(
                        described_item(label, Some(description.into()))
                            .checked(value == worktree)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.model.set_draft_worktree(value);
                                    cx.notify();
                                });
                            }),
                    )
                },
            )
        });
        div()
            .mt(PLACE_ROW_TOP)
            .h(ControlSize::Small.height())
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(place)
            .when(worktree, |row| {
                row.child(self.render_start_list(StartList::Bases, cx))
            })
            .into_any_element()
    }

    /// `list`'s button, and its searchable list while it is open.
    pub(super) fn render_start_list(&self, list: StartList, cx: &mut Context<Self>) -> AnyElement {
        let picker = self.model.start_picker();
        let label = picker.label(list);
        let tooltip = SharedString::from(picker.tooltip(list));
        let (selector, name, icon, anchor) = match list {
            StartList::Issues => (
                selector::DRAFT_ISSUE,
                "Start from",
                ISSUE_ICON,
                Anchor::TopLeft,
            ),
            StartList::Bases => (
                selector::DRAFT_BASE,
                "Base branch",
                GIT_BRANCH_ICON,
                Anchor::TopRight,
            ),
        };
        let open = self.start_list.as_ref().filter(|open| open.list == list);
        let trigger = MenuTrigger::new(
            Tag::new(selector, Role::Button, format!("{name}: {label}")),
            TriggerFace::Picker,
        )
        .text(label)
        .icon(icon)
        // Not over the open list.
        .when(open.is_none(), |trigger| {
            trigger.tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        });
        let view = cx.entity().downgrade();
        Popover::new(SharedString::from(format!("{selector}-list")))
            .anchor(anchor)
            .p_0()
            .w(match list {
                StartList::Issues => LIST_WIDTH,
                StartList::Bases => BRANCHES_WIDTH,
            })
            .open(open.is_some())
            .on_open_change({
                let view = view.clone();
                move |open, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if *open {
                            this.open_start_list(list, window, cx);
                        } else {
                            this.start_list = None;
                            cx.notify();
                        }
                    });
                }
            })
            .when_some(open, |popover, open| {
                let state = open.state.clone();
                let rows = picker.rows(list);
                let empty = SharedString::from(picker.empty_text(list));
                let problem = picker.problem(list).map(str::to_owned);
                let branches = BranchRows {
                    now_ms: self.model.now_ms(),
                    utc_offset_ms: self.model.utc_offset_ms(),
                    remote_icon: if self.model.on_github() {
                        GITHUB_ICON
                    } else {
                        SERVER_ICON
                    },
                };
                popover
                    .track_focus(&state.focus_handle(cx))
                    .content(move |_, _, _| {
                        start_list(
                            list,
                            &state,
                            rows.clone(),
                            empty.clone(),
                            problem.clone(),
                            branches,
                            view.clone(),
                        )
                    })
            })
            .trigger(trigger)
            .into_any_element()
    }

    /// Open `list` with an empty search, and search at once.
    pub fn open_start_list(
        &mut self,
        list: StartList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((project_id, search)) = self.model.open_start_list(list) else {
            return;
        };
        emit_search(project_id, search, cx);
        let state = cx.new(|cx| CommandState::new(window, cx));
        // The popover a click opened took focus itself, before there was a
        // field to give it to.
        state.update(cx, |state, cx| state.focus(window, cx));
        let draft = self.model.start_picker().draft();
        self.start_list = Some(OpenStartList { list, draft, state });
        cx.notify();
    }

    /// Close the open list and go back to the composer.
    fn close_start_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_list = None;
        self.composer
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Ask whether a new draft's project has a git repository, and where a
    /// new branch starts in it, once.
    pub(super) fn ask_for_repository(&mut self, cx: &mut Context<Self>) {
        if let Some((project_id, search)) = self.model.first_start_search() {
            emit_search(project_id, search, cx);
        }
    }

    /// Keep the draft's composer's placeholder and the open list's spinner
    /// as the model says.
    pub(super) fn sync_start_pickers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.draft_placeholder() != self.draft_placeholder.as_ref() {
            let placeholder = SharedString::from(self.model.draft_placeholder().to_owned());
            self.draft_placeholder = placeholder.clone();
            self.composer.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
        let draft = self.model.start_picker().draft();
        if self
            .start_list
            .as_ref()
            .is_some_and(|open| open.draft != draft)
        {
            self.start_list = None;
        }
        if let Some(open) = &self.start_list {
            let loading = self.model.start_picker().loading(open.list);
            if open.state.read(cx).is_loading() != loading {
                open.state
                    .update(cx, |state, cx| state.set_loading(loading, window, cx));
            }
        }
    }

    /// What is typed in `list` changed: search once typing pauses.
    fn start_query_changed(&mut self, list: StartList, query: &str, cx: &mut Context<Self>) {
        let search = self.model.set_start_query(list, query);
        self._start_search_timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_PAUSE).await;
            let _ = this.update(cx, |this, cx| {
                if let Some((project_id, search)) = this.model.start_search_for(list, search) {
                    emit_search(project_id, search, cx);
                }
            });
        });
        cx.notify();
    }
}

fn emit_search(project_id: ProjectId, search: StartSearch, cx: &mut Context<WorkspaceView>) {
    cx.emit(WorkspaceEvent::FindStartPoints {
        search: search.id,
        project_id,
        kind: search.kind,
        query: search.query,
    });
}

/// The open list: its search field over `rows`, as the daemon found them;
/// choosing one picks it and closes the list, Esc closes it. `problem` is
/// why it could not be searched, said under the rows it keeps.
fn start_list(
    list: StartList,
    state: &Entity<CommandState>,
    rows: Vec<StartRow>,
    empty: SharedString,
    problem: Option<String>,
    branches: BranchRows,
    view: WeakEntity<WorkspaceView>,
) -> impl IntoElement + use<> {
    let problem = problem.filter(|_| !rows.is_empty()).map(SharedString::from);
    // The rows come section by section.
    let mut sections: Vec<(Option<&'static str>, Vec<StartRow>)> = Vec::new();
    for row in rows {
        let title = row.place.and_then(BranchPlace::section);
        match sections.last_mut() {
            Some((last, rows)) if *last == title => rows.push(row),
            _ => sections.push((title, vec![row])),
        }
    }
    let picks: Vec<Vec<_>> = sections
        .iter()
        .map(|(_, rows)| rows.iter().map(|row| row.pick.clone()).collect())
        .collect();
    let on_query = view.clone();
    let on_cancel = view.clone();
    Command::new(state)
        .bordered(false)
        // The daemon matched them.
        .filterable(false)
        .placeholder(list.placeholder())
        .max_h(match list {
            StartList::Issues => LIST_MAX_HEIGHT,
            StartList::Bases => BRANCHES_MAX_HEIGHT,
        })
        .map(|command| {
            sections
                .into_iter()
                .fold(command, |command, (title, rows)| {
                    let items = rows.into_iter().map(|row| match row.place {
                        Some(place) => branch_item(row, place, branches),
                        None => issue_item(row),
                    });
                    let group = CommandGroup::new().items(items);
                    command.group(match title {
                        Some(title) => group.label(title),
                        None => group,
                    })
                })
        })
        .empty(move |_, _, cx| note(empty.clone(), cx))
        .when_some(problem, |command, problem| {
            command.footer(move |_, _, cx| note(problem.clone(), cx))
        })
        .on_query(move |query, _, cx| {
            let _ = on_query.update(cx, |this, cx| this.start_query_changed(list, query, cx));
        })
        .on_confirm(move |path: IndexPath, window, cx| {
            let Some(pick) = picks
                .get(path.section)
                .and_then(|picks| picks.get(path.row))
                .cloned()
            else {
                return;
            };
            let _ = view.update(cx, |this, cx| {
                this.model.pick_start(pick);
                this.close_start_list(window, cx);
            });
        })
        .on_cancel(move |window, cx| {
            let _ = on_cancel.update(cx, |this, cx| this.close_start_list(window, cx));
        })
}

/// What the branches' rows are drawn with: the time, for how long ago each
/// was committed to, and a remote branch's icon.
#[derive(Clone, Copy)]
struct BranchRows {
    now_ms: u64,
    utc_offset_ms: i64,
    remote_icon: &'static str,
}

/// A branch, as Zed's branch picker draws it: where it is as an icon (a
/// check when it is the one picked), its name, and under it who committed
/// to it last, when, and what.
fn branch_item(row: StartRow, place: BranchPlace, with: BranchRows) -> CommandItem {
    let detail = row.detail(with.now_ms, with.utc_offset_ms);
    let icon = match place {
        _ if row.checked => CHECK_ICON,
        BranchPlace::Remote => with.remote_icon,
        BranchPlace::Default | BranchPlace::Local => GIT_BRANCH_ICON,
    };
    CommandItem::new()
        .label(row.label.clone())
        .disabled(!row.enabled)
        .child(move |_, cx| {
            let colors = cx.colors();
            let icon_color = if row.checked {
                colors.tone(Tone::Accent)
            } else {
                colors.color(Color::Muted)
            };
            let last = detail.len().saturating_sub(1);
            let detail = detail.iter().enumerate().flat_map(|(index, part)| {
                let dot =
                    (index > 0).then(|| div().flex_none().text_color(colors.separator).child("•"));
                // What was committed takes the rest, cut to fit.
                let part = div().child(part.clone()).map(|part| {
                    if index == last {
                        part.flex_1().min_w_0().truncate()
                    } else {
                        part.flex_none()
                    }
                });
                dot.into_iter().chain([part])
            });
            div()
                .flex_1()
                .min_w_0()
                .my(BRANCH_INSET)
                .flex()
                .items_center()
                .gap_2p5()
                .child(
                    Icon::empty()
                        .path(icon)
                        .size(IconSize::Small.px())
                        .text_color(icon_color),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .truncate()
                                .typography(TextSize::Ui, cx)
                                .when(!row.enabled, |name| {
                                    name.text_color(colors.color(Color::Placeholder))
                                })
                                .child(row.label.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .gap_1p5()
                                .whitespace_nowrap()
                                .typography(TextSize::Meta, cx)
                                .text_color(colors.color(Color::Muted))
                                .children(detail),
                        ),
                )
        })
}

/// An issue's number and title.
fn issue_item(row: StartRow) -> CommandItem {
    let name = match &row.number {
        Some(number) => format!("{number} {}", row.label),
        None => row.label.clone(),
    };
    CommandItem::new()
        .label(name)
        .checked(row.checked)
        .disabled(!row.enabled)
        .child(move |_, cx| {
            let colors = cx.colors();
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .typography(TextSize::Ui, cx)
                .when(!row.enabled, |item| {
                    item.text_color(colors.color(Color::Placeholder))
                })
                .children(row.number.clone().map(|number| {
                    div()
                        .flex_none()
                        .typography(TextSize::CodeSmall, cx)
                        .text_color(colors.color(Color::Secondary))
                        .child(number)
                }))
                .child(div().flex_1().min_w_0().truncate().child(row.label.clone()))
        })
}
