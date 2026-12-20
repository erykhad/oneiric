//! The git button (ADR 0017; the design canvas's board 2): the branch row
//! at the bottom of the Changes tab, with the next step as its button and
//! every step in its menu; what a running action has done; why the last
//! one stopped; "Commit straight to main?"; the commit message editor;
//! and board 4's choices for merging the thread's branch locally.
//!
//! What each part says comes from [`crate::view_model::git_bar`] and the
//! workspace model; the view only draws it and turns clicks into
//! [`WorkspaceEvent`]s.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _,
    IntoElement, ParentElement, Pixels, Role, StatefulInteractiveElement as _, Styled, Window, div,
    px, svg,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::DialogFooter;
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _, WindowExt as _};

use super::{WorkspaceEvent, WorkspaceView};
use crate::components::{ActionButton, MenuTrigger, TriggerFace};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{ActiveColors as _, Color, IconSize, StyledTypography as _, TextSize};
use crate::view_model::Tone;
use crate::view_model::git_bar::GitChoice;
use crate::view_model::{GitClick, GuardAnswer};

const GIT_BRANCH_ICON: &str = "icons/git-branch.svg";
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
/// The branch row: 40, a toolbar row with room for a control.
const BAR_HEIGHT: Pixels = px(40.);
const DIALOG_WIDTH: Pixels = px(420.);
const GIT_MENU_LABEL: &str = "More git actions";

impl WorkspaceView {
    /// The branch row and what goes with it, while the selected thread's
    /// folder is in a repository.
    pub(super) fn render_git_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = self.model.git_bar()?;
        let colors = cx.colors();
        let next = bar.next;
        let free = bar.busy.is_none();
        let mut button = ActionButton::new(Tag::new(
            selector::GIT_BUTTON,
            Role::Button,
            bar.label.clone(),
        ))
        .disabled(!free || next.is_none());
        if !free || next.is_none() {
            button = button.subtle();
        }
        if let Some(busy) = bar.busy.clone() {
            button = button.tooltip(busy);
        }
        let button = button.on_click(cx.listener(move |this, _, window, cx| {
            if let Some(choice) = next {
                this.click_git(choice, window, cx);
            }
        }));
        let view = cx.entity().downgrade();
        let menu_items = bar.menu.clone();
        let menu = MenuTrigger::new(
            Tag::new(selector::GIT_MENU, Role::Button, GIT_MENU_LABEL),
            TriggerFace::Icon(Box::new(Icon::empty().path(CHEVRON_DOWN_ICON))),
        )
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
            for (choice, can) in menu_items.clone() {
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new(choice.label()).disabled(!can).on_click(
                    move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.click_git(choice, window, cx));
                    },
                ));
            }
            menu
        });
        let row = div()
            .h(BAR_HEIGHT)
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .pl_3()
            .pr(px(6.))
            .border_t_1()
            .border_color(colors.border)
            .typography(TextSize::Ui, cx)
            .text_color(colors.text)
            .child(
                svg()
                    .flex_none()
                    .path(GIT_BRANCH_ICON)
                    .size(IconSize::Small.px())
                    .text_color(colors.color(Color::Muted)),
            )
            .child(div().min_w_0().truncate().child(bar.branch.clone()))
            .children(bar.summary.clone().map(|summary| {
                div()
                    .flex_none()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Muted))
                    .child(summary)
            }))
            .child(div().flex_1())
            .child(button)
            .child(menu);
        let lines = bar.progress.iter().map(|line| {
            div()
                .px_3()
                .truncate()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Muted))
                .child(line.clone())
        });
        let failure = bar.failure.clone().map(|message| {
            let first = message.lines().next().unwrap_or_default().to_owned();
            div()
                .id("git-failure")
                .px_3()
                .truncate()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Tone(Tone::Error)))
                .child(first)
                .tooltip(move |window, cx| Tooltip::new(message.clone()).build(window, cx))
                .tagged(Tag::new(selector::GIT_FAILURE, Role::Status, "Git failed"))
        });
        let below = !bar.progress.is_empty() || bar.failure.is_some();
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .when(below, |column| column.pb_1p5())
                .child(row)
                .children(lines)
                .children(failure)
                .into_any_element(),
        )
    }

    /// Open board 4's choices for merging the selected thread's branch
    /// locally, as its menu's "Merge locally…" does (for the gallery).
    pub fn open_merge_locally(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.click_git(GitChoice::MergeLocally, window, cx);
    }

    /// The user picked `choice`: send it, or ask first, or write a message.
    fn click_git(&mut self, choice: GitChoice, window: &mut Window, cx: &mut Context<Self>) {
        let click = self.model.click_git(choice);
        self.git_clicked(click, window, cx);
        if self.model.git_guard().is_some() {
            self.open_git_guard(window, cx);
        }
        if self.model.merge_editor().is_some() {
            self.open_merge_dialog(window, cx);
        }
    }

    fn git_clicked(&mut self, click: GitClick, window: &mut Window, cx: &mut Context<Self>) {
        match click {
            GitClick::Send(id, command) => cx.emit(WorkspaceEvent::Submit { id, command }),
            GitClick::Draft(thread_id) => {
                cx.emit(WorkspaceEvent::DraftCommitMessage { thread_id });
                self.open_commit_editor(window, cx);
            }
            GitClick::Nothing => {}
        }
        cx.notify();
    }

    /// "Commit straight to main?" (board 2's guard).
    fn open_git_guard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(guard) = self.model.git_guard().cloned() else {
            return;
        };
        let view = cx.entity().downgrade();
        let answer = move |answer: GuardAnswer, window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |this, cx| {
                let click = this.model.answer_git_guard(answer);
                this.git_clicked(click, window, cx);
            });
        };
        window.open_dialog(cx, move |dialog, _window, cx| {
            let colors = cx.colors();
            let (new_branch, cancel, here) = (answer.clone(), answer.clone(), answer.clone());
            dialog
                .title(
                    div()
                        .typography(TextSize::Ui, cx)
                        .child(format!("Commit straight to {}?", guard.branch)),
                )
                .w(DIALOG_WIDTH)
                .child(
                    div()
                        .typography(TextSize::Ui, cx)
                        .text_color(colors.text_muted)
                        .child(format!(
                            "This thread works in your local checkout, which is on {}. Most \
                             changes go through a branch and a pull request.",
                            guard.branch
                        )),
                )
                .on_close({
                    let cancel = cancel.clone();
                    move |_, window, cx| cancel(GuardAnswer::Cancel, window, cx)
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new(selector::GIT_GUARD_NEW_BRANCH)
                                .label("Move changes to a new branch")
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| {
                                    new_branch(GuardAnswer::NewBranch, window, cx);
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new(selector::GIT_GUARD_CANCEL)
                                .label("Cancel")
                                .outline()
                                .small()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new(selector::GIT_GUARD_COMMIT)
                                .label(format!("Commit to {}", guard.branch))
                                .outline()
                                .small()
                                .on_click(move |_, window, cx| {
                                    here(GuardAnswer::CommitHere, window, cx);
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    /// The commit message editor: the draft once it comes, then the
    /// user's own words.
    fn open_commit_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(6)
                .placeholder("Drafting a message…")
        });
        self.commit_input = Some(input.clone());
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let colors = cx.colors();
            let submit = {
                let view = view.clone();
                let input = input.clone();
                move |window: &mut Window, cx: &mut App| {
                    let text = input.read(cx).value().to_string();
                    let mut sent = false;
                    let _ = view.update(cx, |this, cx| {
                        let click = this.model.submit_commit_message(&text);
                        sent = matches!(click, GitClick::Send(..));
                        this.git_clicked(click, window, cx);
                    });
                    if sent {
                        window.close_dialog(cx);
                    }
                }
            };
            let problem = view
                .upgrade()
                .and_then(|view| view.read(cx).model.commit_editor().cloned())
                .and_then(|editor| editor.problem);
            let cancel_view = view.clone();
            dialog
                .title(div().typography(TextSize::Ui, cx).child("Commit message"))
                .w(DIALOG_WIDTH)
                .on_close(move |_, _window, cx| {
                    let _ = cancel_view.update(cx, |this, cx| {
                        this.model.cancel_commit_message();
                        this.commit_input = None;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .h(px(160.))
                        .child(Textarea::new(&input).h_full())
                        .tagged(Tag::new(
                            selector::COMMIT_MESSAGE_INPUT,
                            Role::TextInput,
                            "Commit message",
                        )),
                )
                .children(problem.map(|problem| {
                    div()
                        .typography(TextSize::Meta, cx)
                        .text_color(colors.color(Color::Tone(Tone::Error)))
                        .child(format!("No draft: {problem}"))
                }))
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new(selector::COMMIT_MESSAGE_CANCEL)
                                .label("Cancel")
                                .outline()
                                .small()
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new(selector::COMMIT_MESSAGE_SUBMIT)
                                .label("Commit")
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| submit(window, cx)),
                        ),
                )
        });
    }

    /// Board 4, "Merge into main": the branch and what it brings, the
    /// message (unless rebasing), removing the worktree after, where the
    /// default branch moves; then pushing it after, the strategy, and the
    /// button.
    fn open_merge_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(placeholder) = self
            .model
            .merge_editor()
            .map(|editor| editor.message_placeholder())
        else {
            return;
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .placeholder(placeholder)
        });
        self.merge_input = Some(input.clone());
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let Some(editor) = view
                .upgrade()
                .and_then(|view| view.read(cx).model.merge_editor().cloned())
            else {
                return dialog;
            };
            let colors = cx.colors();
            let muted = colors.color(Color::Muted);
            let update = {
                let view = view.clone();
                move |cx: &mut App, change: &dyn Fn(&mut WorkspaceView, &mut Context<WorkspaceView>)| {
                    let _ = view.update(cx, |this, cx| {
                        change(this, cx);
                        cx.notify();
                    });
                }
            };
            let submit = {
                let view = view.clone();
                let input = input.clone();
                move |window: &mut Window, cx: &mut App| {
                    let text = input.read(cx).value().to_string();
                    let _ = view.update(cx, |this, cx| {
                        let click = this.model.submit_merge(&text);
                        this.merge_input = None;
                        this.git_clicked(click, window, cx);
                    });
                    window.close_dialog(cx);
                }
            };
            let route = div()
                .flex()
                .items_center()
                .gap_2()
                .typography(TextSize::Ui, cx)
                .text_color(muted)
                .child(
                    svg()
                        .flex_none()
                        .path(GIT_BRANCH_ICON)
                        .size(IconSize::Small.px())
                        .text_color(muted),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(colors.text)
                        .child(editor.branch.clone()),
                )
                .child("→")
                .child(div().text_color(colors.text).child(editor.into.clone()))
                .child(div().flex_1())
                .child(div().flex_none().child(editor.count()));
            let message = editor.takes_message().then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .typography(TextSize::Meta, cx)
                            .text_color(muted)
                            .child("Commit message"),
                    )
                    .child(
                        div()
                            .h(px(104.))
                            .child(Textarea::new(&input).h_full())
                            .tagged(Tag::new(
                                selector::MERGE_MESSAGE_INPUT,
                                Role::TextInput,
                                "Commit message",
                            )),
                    )
            });
            let remove = {
                let update = update.clone();
                Checkbox::new(selector::MERGE_REMOVE_WORKTREE)
                    .label("Then remove the worktree")
                    .checked(editor.remove_worktree)
                    .on_click(move |_, _, cx| {
                        update(cx, &|this, _| this.model.toggle_merge_remove_worktree());
                    })
            };
            let note = div()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(colors.color(Color::Tone(Tone::Warning)).opacity(0.08))
                .typography(TextSize::Meta, cx)
                .text_color(colors.text_muted)
                .child(editor.note());
            let push = editor.can_push.then(|| {
                let update = update.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.text_muted)
                    .child(
                        Switch::new(selector::MERGE_PUSH)
                            .checked(editor.push)
                            .small()
                            .on_click(move |_, _, cx| {
                                update(cx, &|this, _| this.model.toggle_merge_push());
                            }),
                    )
                    .child(format!("Push {} after", editor.into))
                    .tagged(Tag::new(
                        selector::MERGE_PUSH,
                        Role::Switch,
                        format!("Push {} after", editor.into),
                    ))
            });
            let strategies = editor.strategies();
            let strategy_view = view.clone();
            let strategy = Button::new(selector::MERGE_STRATEGY)
                .icon(Icon::empty().path(CHEVRON_DOWN_ICON))
                .outline()
                .small()
                .tooltip("How it merges")
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
                    for (strategy, label, chosen) in strategies.clone() {
                        let view = strategy_view.clone();
                        menu = menu.item(PopupMenuItem::new(label).checked(chosen).on_click(
                            move |_, window, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.model.choose_merge_strategy(strategy);
                                    this.merge_strategy_chosen(window, cx);
                                });
                            },
                        ));
                    }
                    menu
                });
            let cancel_view = view.clone();
            dialog
                .title(div().typography(TextSize::Ui, cx).child(editor.title()))
                .w(DIALOG_WIDTH)
                .on_close(move |_, _window, cx| {
                    let _ = cancel_view.update(cx, |this, cx| {
                        this.model.cancel_merge();
                        this.merge_input = None;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(route)
                        .children(message)
                        .child(remove)
                        .child(note),
                )
                .footer(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .typography(TextSize::Meta, cx)
                                .text_color(muted)
                                .child(editor.summary()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .children(push)
                                .child(div().flex_1())
                                .child(
                                    Button::new(selector::MERGE_CANCEL)
                                        .label("Cancel")
                                        .outline()
                                        .small()
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                )
                                .child(strategy)
                                .child(
                                    Button::new(selector::MERGE_SUBMIT)
                                        .label(editor.submit_label())
                                        .primary()
                                        .small()
                                        .on_click(move |_, window, cx| submit(window, cx)),
                                ),
                        ),
                )
        });
    }

    /// A strategy was chosen: the message box says what fills it if empty.
    fn merge_strategy_chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(editor), Some(input)) = (self.model.merge_editor(), self.merge_input.as_ref())
        {
            let placeholder = editor.message_placeholder();
            input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
        cx.notify();
    }

    /// The daemon drafted a message for `thread_id` (subject and body), or
    /// said why it could not: the editor starts from it.
    pub fn commit_draft(
        &mut self,
        thread_id: oneiric_protocol::ThreadId,
        draft: Result<(String, String), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &draft {
            Ok((subject, body)) => self.model.commit_drafted(thread_id, subject, body),
            Err(reason) => self.model.commit_draft_failed(thread_id, reason),
        }
        let text = self
            .model
            .commit_editor()
            .filter(|editor| editor.thread_id == thread_id)
            .and_then(|editor| editor.draft.clone());
        if let (Some(text), Some(input)) = (text, self.commit_input.as_ref()) {
            input.update(cx, |input, cx| {
                input.set_placeholder("Write a commit message", window, cx);
                input.set_value(text, window, cx);
            });
        }
        cx.notify();
    }
}

/// The input the commit message editor writes in, while it is open.
pub(super) type CommitInput = Option<Entity<TextareaState>>;
