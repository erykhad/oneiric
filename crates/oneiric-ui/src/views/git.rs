//! The git button (ADR 0017; the design canvas's board 2): the branch row
//! at the bottom of the Changes tab, with the next step as its button and
//! every step in its menu; what a running action has done; why the last
//! one stopped; "Commit straight to main?"; and the commit message editor.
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
use gpui_component::dialog::DialogFooter;
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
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
            .children(bar.pull_request.clone().map(|(label, about)| {
                let tip = about.clone();
                div()
                    .id("git-pull-request")
                    .flex_none()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.color(Color::Tone(label.tone)))
                    .child(label.label)
                    .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    .tagged(Tag::new(selector::GIT_PULL_REQUEST, Role::Status, about))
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

    /// The user picked `choice`: send it, or ask first, or write a message.
    fn click_git(&mut self, choice: GitChoice, window: &mut Window, cx: &mut Context<Self>) {
        let click = self.model.click_git(choice);
        self.git_clicked(click, window, cx);
        if self.model.git_guard().is_some() {
            self.open_git_guard(window, cx);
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
