//! What follows the title in the title bar: the thread's worktree and
//! branch, as Zed's title bar draws them (`render_worktree_and_branch`):
//! small muted labels, each after its icon, a faint "/" between them. They
//! are labels, not buttons: they lie in the bar's space that moves the
//! window, and only say more in a tooltip.
//!
//! What they say comes from [`crate::view_model::title_bar`].

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement, Role,
    StatefulInteractiveElement as _, Styled, div, px, svg,
};
use gpui_component::tooltip::Tooltip;

use super::WorkspaceView;
use crate::elements::{Accessible as _, Tag, selector};
use crate::preferences::preferences;
use crate::theme::{ActiveColors as _, Color, IconSize, StyledTypography as _, TextSize};
use crate::view_model::title_bar::CheckoutLabel;

const GIT_WORKTREE_ICON: &str = "icons/git-worktree.svg";
const GIT_BRANCH_ICON: &str = "icons/git-branch.svg";
/// How faint the "/" is, as Zed's.
const SEPARATOR_ALPHA: f32 = 0.25;

impl WorkspaceView {
    /// The worktree and the branch of the thread shown, those the user
    /// wants of them; `None` when there is nothing to say.
    pub(super) fn render_checkout(&self, cx: &App) -> Option<AnyElement> {
        let checkout = self.model.checkout(&preferences(cx))?;
        let both = checkout.worktree.is_some() && checkout.branch.is_some();
        let worktree = checkout.worktree.map(|worktree| {
            label(
                selector::TITLE_BAR_WORKTREE,
                GIT_WORKTREE_ICON,
                worktree,
                cx,
            )
        });
        let branch = checkout
            .branch
            .map(|branch| label(selector::TITLE_BAR_BRANCH, GIT_BRANCH_ICON, branch, cx));
        Some(
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(1.))
                .typography(TextSize::Meta, cx)
                .text_color(cx.colors().color(Color::Muted))
                .children(worktree)
                .when(both, |labels| {
                    labels.child(div().flex_none().opacity(SEPARATOR_ALPHA).child("/"))
                })
                .children(branch)
                .into_any_element(),
        )
    }
}

/// One of them: its icon, its name, and what it is in full in a tooltip.
fn label(
    selector: &'static str,
    icon: &'static str,
    label: CheckoutLabel,
    cx: &App,
) -> impl IntoElement {
    let CheckoutLabel { text, tooltip } = label;
    let tag = Tag::new(selector, Role::Label, tooltip.clone());
    div()
        .id(selector)
        .min_w_0()
        .flex()
        .items_center()
        .gap_1()
        .px_1()
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .child(
            svg()
                .flex_none()
                .path(icon)
                .size(IconSize::XSmall.px())
                .text_color(cx.colors().color(Color::Muted)),
        )
        .child(div().min_w_0().truncate().child(text))
        .tagged(tag)
        // The tag's wrapper is what the row lays out.
        .min_w_0()
        .flex()
}
