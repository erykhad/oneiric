//! The foot of the Changes tab (ADR 0017), as the design canvas's board 0
//! and Zed's git panel draw it: the branch row with its Push or Pull split
//! button; what a running action has done and why the last one stopped;
//! the commit box (its message, its expand, hide and draft buttons, its
//! Commit split button); and the commit checked out. Also "Commit straight to
//! main?" (board 2's guard).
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
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, Sizable as _};
use oneiric_protocol::ThreadId;

use super::{WorkspaceEvent, WorkspaceView};
use crate::components::{IconButton, MenuTrigger, SplitButton, TriggerFace};
use crate::elements::{Accessible as _, Tag, selector};
use crate::preferences::preferences;
use crate::theme::{ActiveColors as _, Color, IconSize, StyledTypography as _, TextSize};
use crate::view_model::Tone;
use crate::view_model::git_bar::{CommitButton, GitChoice, RemoteIcon, SyncArrow};
use crate::view_model::git_panel::{CommitEditorLayout, GitPanelPreferences};
use crate::view_model::{GitClick, GuardAnswer};

const GIT_BRANCH_ICON: &str = "icons/git-branch.svg";
const SPARKLES_ICON: &str = "icons/sparkles.svg";
const ARROW_UP_ICON: &str = "icons/arrow-up.svg";
const ARROW_DOWN_ICON: &str = "icons/arrow-down.svg";
const FETCH_ICON: &str = "icons/refresh-cw.svg";
const LOADER_ICON: &str = "icons/loader-circle.svg";
const UNDO_ICON: &str = "icons/undo-2.svg";
const REMOTE_MENU_LABEL: &str = "More remote actions";
const UNCOMMIT_LABEL: &str = "Uncommit";
const UNDO_TURN: &str = "Undo turn";
const MAXIMIZE_ICON: &str = "icons/maximize-2.svg";
const MINIMIZE_ICON: &str = "icons/minimize-2.svg";
/// The commit editor: six lines of 12px code type, Zed's panel editor's
/// (`MAX_PANEL_EDITOR_LINES`), and the field's own padding.
const FIELD_HEIGHT: Pixels = px(6. * 18. + 8.);
const DIALOG_WIDTH: Pixels = px(420.);
const COMMIT_MENU_LABEL: &str = "More commit actions";
const COMMIT_PLACEHOLDER: &str = "Enter commit message";
const DRAFTING_PLACEHOLDER: &str = "Drafting a message…";
const GENERATE_LABEL: &str = "Generate commit message";
const EXPAND_LABEL: &str = "Expand commit editor";
const COLLAPSE_LABEL: &str = "Collapse commit editor";
const SHOW_LABEL: &str = "Show commit editor";
const HIDE_LABEL: &str = "Hide commit editor";
const CHEVRON_UP_ICON: &str = "icons/chevron-up.svg";
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";

/// The commit box's field, and what it is showing.
pub(super) struct CommitBox {
    input: Entity<TextareaState>,
    placeholder: &'static str,
    layout: CommitEditorLayout,
}

impl CommitBox {
    pub(super) fn new(window: &mut Window, cx: &mut Context<WorkspaceView>) -> Self {
        Self {
            input: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(6)
                    .placeholder(COMMIT_PLACEHOLDER)
            }),
            placeholder: COMMIT_PLACEHOLDER,
            layout: CommitEditorLayout::default(),
        }
    }

    pub(super) fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub(super) fn set_text(&self, text: &str, window: &mut Window, cx: &mut App) {
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
    }
}

impl WorkspaceView {
    /// The foot of the Changes tab, while the selected thread's folder is
    /// in a repository: Zed's `PanelRepoFooter`, then its commit editor and
    /// footer, then its previous commit.
    pub(super) fn render_git_foot(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = self.model.git_bar()?;
        let colors = cx.colors().clone();

        let branch = div()
            .id("git-branch")
            .min_w_0()
            .truncate()
            .child(bar.branch.clone());
        let branch = match bar.upstream.clone() {
            Some(upstream) => branch
                .tooltip(move |window, cx| Tooltip::new(upstream.clone()).build(window, cx))
                .into_any_element(),
            None => branch.into_any_element(),
        };
        let remote = bar.remote.clone().map(|button| {
            let counts = button
                .counts
                .iter()
                .map(|(arrow, count)| {
                    let path = match arrow {
                        SyncArrow::Up => ARROW_UP_ICON,
                        SyncArrow::Down => ARROW_DOWN_ICON,
                    };
                    (Icon::empty().path(path), count.to_string().into())
                })
                .collect();
            let mut split = SplitButton::new(
                Tag::new(selector::GIT_REMOTE, Role::Button, button.label.clone()),
                self.git_menu(
                    selector::GIT_REMOTE_MENU,
                    REMOTE_MENU_LABEL,
                    bar.remote_menu.clone(),
                    cx,
                ),
            )
            .counts(counts)
            .disabled(button.next.is_none());
            if let Some(icon) = button.icon {
                split = split.icon(Icon::empty().path(match icon {
                    RemoteIcon::Fetch => FETCH_ICON,
                    RemoteIcon::Publish => ARROW_UP_ICON,
                    RemoteIcon::Busy => LOADER_ICON,
                }));
            }
            if let Some(busy) = bar.busy.clone() {
                split = split.tooltip(busy);
            }
            let next = button.next;
            split.on_click(cx.listener(move |this, _, window, cx| {
                if let Some(choice) = next {
                    this.click_git(choice, window, cx);
                }
            }))
        });
        // Zed's `PanelRepoFooter`: px_2, py_1p5, the branch at 12px a pixel
        // or two after its icon (dimmed, as with one repository), the
        // remote button at the end.
        let branch_row = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_1()
            .px_2()
            .py_1p5()
            .typography(TextSize::Meta, cx)
            .text_color(colors.text)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .h(px(16.))
                    .items_center()
                    .gap_0p5()
                    .child(
                        svg()
                            .flex_none()
                            .path(GIT_BRANCH_ICON)
                            .size(IconSize::Small.px())
                            .text_color(colors.color(Color::Disabled)),
                    )
                    .child(branch),
            )
            .children(remote);

        let commit_box = self.render_commit_box(&bar.commit, bar.menu.clone(), cx);
        // Zed's previous commit row: p_1p5, its subject at 12px in px_1.
        let last_commit = bar.last_commit.clone().map(|commit| {
            let sha = commit.sha.clone();
            let uncommit = commit.undo.map(|can| {
                IconButton::new(
                    Tag::new(selector::UNCOMMIT, Role::Button, UNCOMMIT_LABEL),
                    Icon::empty().path(UNDO_ICON),
                )
                .disabled(!can)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.click_git(GitChoice::Uncommit, window, cx);
                }))
            });
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .gap_1p5()
                .p_1p5()
                .border_t_1()
                .border_color(colors.border)
                .typography(TextSize::Meta, cx)
                .text_color(colors.text)
                .child(
                    div()
                        .id("last-commit-subject")
                        .flex_1()
                        .min_w_0()
                        .px_1()
                        .truncate()
                        .child(commit.subject.clone())
                        .tooltip(move |window, cx| Tooltip::new(sha.clone()).build(window, cx)),
                )
                .children(uncommit)
                .tagged(Tag::new(
                    selector::LAST_COMMIT,
                    Role::Status,
                    commit.subject,
                ))
        });
        let expanded = self.commit_box.layout.is_filling();
        let foot = div()
            .flex_none()
            .flex()
            .flex_col()
            .child(branch_row)
            .child(commit_box)
            .children(last_commit);
        // Expanded, the editor shares the tab with the files, as Zed's
        // fills its panel.
        Some(
            if expanded {
                foot.flex_1().min_h_0()
            } else {
                foot
            }
            .into_any_element(),
        )
    }

    /// Zed's commit editor and footer: the field (12px code type, six
    /// lines) with the expand button beside it, unless it is hidden; a
    /// draft's problem; then the button that hides or shows it, the draft
    /// button and the Commit split button.
    fn render_commit_box(
        &self,
        commit: &CommitButton,
        menu: Vec<(GitChoice, bool)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = cx.colors().clone();
        let expanded = self.commit_box.layout.is_filling();
        let hidden = self.commit_box.layout.is_hidden();
        let can_generate = !self.model.commit_drafting() && commit.enabled;
        let field = div()
            .size_full()
            .child(
                Textarea::new(&self.commit_box.input)
                    .appearance(false)
                    .xsmall()
                    .h_full()
                    .typography(TextSize::CodeSmall, cx),
            )
            .tagged(Tag::new(
                selector::COMMIT_MESSAGE_INPUT,
                Role::TextInput,
                "Commit message",
            ))
            // The tag's wrapper is what the row lays out.
            .flex_1()
            .min_w_0()
            .h_full();
        let expand = IconButton::new(
            Tag::new(
                selector::COMMIT_EXPAND,
                Role::Button,
                if expanded {
                    COLLAPSE_LABEL
                } else {
                    EXPAND_LABEL
                },
            ),
            Icon::empty().path(if expanded {
                MINIMIZE_ICON
            } else {
                MAXIMIZE_ICON
            }),
        )
        .on_click(cx.listener(|this, _, _window, cx| {
            this.commit_box.layout.toggle_filling();
            cx.notify();
        }));
        let toggle = IconButton::new(
            Tag::new(
                selector::COMMIT_EDITOR_TOGGLE,
                Role::Button,
                if hidden { SHOW_LABEL } else { HIDE_LABEL },
            ),
            Icon::empty().path(if hidden {
                CHEVRON_UP_ICON
            } else {
                CHEVRON_DOWN_ICON
            }),
        )
        .on_click(cx.listener(|this, _, _window, cx| {
            this.commit_box.layout.toggle_hidden();
            cx.notify();
        }));
        let generate = IconButton::new(
            Tag::new(selector::COMMIT_GENERATE, Role::Button, GENERATE_LABEL),
            // Mauve, as the canvas draws it, while it can be clicked.
            Icon::empty()
                .path(SPARKLES_ICON)
                .text_color(if can_generate {
                    colors.tone(Tone::Merged)
                } else {
                    colors.color(Color::Disabled)
                }),
        )
        .disabled(!can_generate)
        .on_click(cx.listener(|this, _, _window, cx| {
            if let GitClick::Draft(thread_id) = this.model.generate_commit_message() {
                // It is written there.
                this.commit_box.layout.show();
                cx.emit(WorkspaceEvent::DraftCommitMessage { thread_id });
            }
            cx.notify();
        }));
        let commit_button = SplitButton::new(
            Tag::new(selector::GIT_COMMIT, Role::Button, commit.label.clone()),
            self.git_menu(selector::GIT_COMMIT_MENU, COMMIT_MENU_LABEL, menu, cx),
        )
        .disabled(!commit.enabled)
        .tooltip(commit.tooltip.clone())
        .on_click(cx.listener(|this, _, window, cx| {
            this.click_git(GitChoice::Commit, window, cx);
        }));
        let problem = self.model.commit_draft_problem().map(|problem| {
            div()
                .px_2()
                .pb_1()
                .truncate()
                .typography(TextSize::Meta, cx)
                .text_color(colors.color(Color::Tone(Tone::Error)))
                .child(format!("No draft: {problem}"))
        });
        let editor = div()
            .flex()
            .pt_2()
            .pl_1()
            .child(field)
            // Zed's vertical buttons: p_1p5 beside the editor.
            .child(div().flex_none().p_1p5().child(expand));
        let editor = if expanded {
            editor.flex_1().min_h_0()
        } else {
            editor.h(FIELD_HEIGHT)
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .when(expanded, |container| container.flex_1().min_h_0())
            .bg(colors.surface_raised)
            .border_t_1()
            .border_color(colors.border)
            .when(!hidden, |container| container.child(editor))
            .children(problem)
            .child(
                // Zed's commit footer: p_1p5.
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .p_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            .child(toggle)
                            .child(generate),
                    )
                    .child(commit_button),
            )
            .into_any_element()
    }

    /// A split button's menu: `items`, each greyed out unless it can run.
    fn git_menu(
        &self,
        selector: &'static str,
        label: &'static str,
        items: Vec<(GitChoice, bool)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = cx.entity().downgrade();
        MenuTrigger::new(
            Tag::new(selector, Role::Button, label),
            TriggerFace::SplitEnd,
        )
        .dropdown_menu_with_anchor(Anchor::BottomRight, move |mut menu, _, _| {
            for (choice, can) in items.clone() {
                let view = view.clone();
                menu = menu.item(PopupMenuItem::new(choice.label()).disabled(!can).on_click(
                    move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.click_git(choice, window, cx));
                    },
                ));
            }
            menu
        })
    }

    /// Keep the commit box as the model says
    /// ([`crate::view_model::WorkspaceModel::commit_box_clears`]): empty
    /// for another thread or once its commit landed; its placeholder says
    /// while a draft is on its way.
    pub(super) fn follow_commit_box(&mut self, window: &mut Window, cx: &mut App) {
        let git_panel: GitPanelPreferences = preferences(cx);
        self.commit_box.layout.follow(git_panel.commit_editor);
        if self.model.commit_box_clears() {
            self.commit_box.set_text("", window, cx);
        }
        let placeholder = if self.model.commit_drafting() {
            DRAFTING_PLACEHOLDER
        } else {
            COMMIT_PLACEHOLDER
        };
        if self.commit_box.placeholder != placeholder {
            self.commit_box.placeholder = placeholder;
            self.commit_box.input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
    }

    /// The user picked `choice`: send it with the box's message, or ask
    /// first.
    pub(super) fn click_git(
        &mut self,
        choice: GitChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = self.commit_box.text(cx);
        let click = self.model.click_git(choice, &message);
        self.git_clicked(click, cx);
        if self.model.git_guard().is_some() {
            self.open_git_guard(window, cx);
        }
    }

    fn git_clicked(&mut self, click: GitClick, cx: &mut Context<Self>) {
        match click {
            GitClick::Send(id, command) => cx.emit(WorkspaceEvent::Submit { id, command }),
            GitClick::Draft(thread_id) => {
                cx.emit(WorkspaceEvent::DraftCommitMessage { thread_id });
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
        let answer = move |answer: GuardAnswer, cx: &mut App| {
            let _ = view.update(cx, |this, cx| {
                let click = this.model.answer_git_guard(answer);
                this.git_clicked(click, cx);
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
                    move |_, _window, cx| cancel(GuardAnswer::Cancel, cx)
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new(selector::GIT_GUARD_NEW_BRANCH)
                                .label("Move changes to a new branch")
                                .primary()
                                .small()
                                .on_click(move |_, window, cx| {
                                    new_branch(GuardAnswer::NewBranch, cx);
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
                                    here(GuardAnswer::CommitHere, cx);
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    /// Ask before undoing turn `turn`: it puts back every file that changed
    /// while the turn ran, also one the user changed meanwhile, which only
    /// the Changes tab lists, so that opens beside the question.
    pub(super) fn confirm_undo(&mut self, turn: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.review_turn(turn, cx);
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _window, cx| {
            let colors = cx.colors();
            let view = view.clone();
            dialog
                .title(div().typography(TextSize::Ui, cx).child("Undo this turn?"))
                .w(DIALOG_WIDTH)
                .child(
                    div()
                        .typography(TextSize::Ui, cx)
                        .text_color(colors.text_muted)
                        .child(
                            "Every file that changed while it ran goes back to how it was, \
                             also one you changed yourself meanwhile. The Changes tab lists \
                             them. If one was changed again since, nothing is undone.",
                        ),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new(selector::UNDO_CANCEL)
                                .label("Cancel")
                                .outline()
                                .small()
                                .on_click(|_, window, cx| window.close_dialog(cx))
                                .tagged(Tag::new(selector::UNDO_CANCEL, Role::Button, "Cancel")),
                        )
                        .child(
                            Button::new(selector::UNDO_CONFIRM)
                                .label(UNDO_TURN)
                                .danger()
                                .small()
                                .on_click(move |_, window, cx| {
                                    let _ = view.update(cx, |this, cx| {
                                        let submitted = this.model.submit_undo_turn(turn);
                                        this.emit_submitted(submitted, cx);
                                    });
                                    window.close_dialog(cx);
                                })
                                .tagged(Tag::new(selector::UNDO_CONFIRM, Role::Button, UNDO_TURN)),
                        ),
                )
        });
    }

    /// The daemon drafted a message for `thread_id` (subject and body), or
    /// said why it could not: the draft goes into the commit box.
    pub fn commit_draft(
        &mut self,
        thread_id: ThreadId,
        draft: Result<(String, String), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &draft {
            Ok((subject, body)) => {
                if let Some(text) = self.model.commit_drafted(thread_id, subject, body) {
                    self.commit_box.set_text(&text, window, cx);
                }
            }
            Err(reason) => self.model.commit_draft_failed(thread_id, reason),
        }
        cx.notify();
    }
}
