//! Whom the settings are for: the bar over the page that says so and
//! chooses, and what a row says of the projects it reaches.

use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Pixels, Role, SharedString, Styled,
    WeakEntity, Window, div, prelude::*, px,
};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};

use super::SettingsView;
use crate::components::{MenuTrigger, TriggerFace};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{BarHeight, OneiricColors, StyledTypography as _, TextSize};
use crate::view_model::settings::Row;
use crate::view_model::settings::scope::{APPLYING, Reach, ScopeOption, SettingsScope};

/// The widest a machine's name grows before it truncates.
const MACHINE_WIDTH: Pixels = px(220.);
/// How strongly a control shows that only shows a value.
pub(super) const READ_ONLY: f32 = 0.5;

impl SettingsView {
    /// Show the settings for `scope`, as choosing it in the bar does.
    pub fn set_scope(&mut self, scope: SettingsScope, cx: &mut Context<Self>) {
        self.model.update(cx, |model, cx| {
            model.set_scope(scope);
            cx.notify();
        });
    }

    /// "Applying settings for ‹machine› / ‹project›", the project in a
    /// menu.
    pub(super) fn scope_bar(&self, colors: &OneiricColors, cx: &mut Context<Self>) -> AnyElement {
        let bar = self.model.read(cx).scope_bar();
        let view = cx.entity().downgrade();
        let named = Tag::new(
            selector::SETTINGS_SCOPE,
            Role::ComboBox,
            format!("{APPLYING}: {}", bar.label),
        );
        let choose = MenuTrigger::new(named, TriggerFace::Picker)
            .text(bar.label)
            .dropdown_menu(move |menu, _, _| scopes(menu, &bar.options, &view));
        div()
            .flex_none()
            .h(BarHeight::Header.height())
            .px_8()
            .flex()
            .items_center()
            .gap_1p5()
            .overflow_hidden()
            .border_b_1()
            .border_color(colors.border)
            .typography(TextSize::Meta, cx)
            .text_color(colors.text_muted)
            .child(div().flex_none().child(APPLYING))
            .child(
                div()
                    .max_w(MACHINE_WIDTH)
                    .truncate()
                    .text_color(colors.text_secondary)
                    .child(bar.machine),
            )
            .child(div().flex_none().text_color(colors.text_gutter).child("/"))
            // Its own padding is before its text already.
            .child(div().flex_none().ml(px(-6.)).child(choose))
            .into_any_element()
    }

    /// The line a row has about the projects it reaches. One that names
    /// projects goes to theirs: to the one, or to one chosen from a menu.
    pub(super) fn reach(
        &self,
        row: &Row,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reach = row.reach.as_ref()?;
        let text = reach.text();
        let selector = selector::settings_reach(&row.key);
        let line = match reach {
            Reach::EveryProject => div()
                .typography(TextSize::Meta, cx)
                .text_color(colors.text_muted)
                .child(text.clone())
                .tagged(Tag::new(selector, Role::Status, text))
                .into_any_element(),
            Reach::OverriddenIn(projects) => match &projects[..] {
                [one] => {
                    let (scope, hover) = (one.scope, colors.text);
                    div()
                        .flex()
                        .child(
                            div()
                                .id(SharedString::from(selector.clone()))
                                .typography(TextSize::Meta, cx)
                                .text_color(colors.text_muted)
                                .cursor_pointer()
                                .hover(move |style| style.text_color(hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_scope(scope, cx);
                                }))
                                .child(text.clone())
                                .tagged(Tag::new(selector, Role::Link, text)),
                        )
                        .into_any_element()
                }
                _ => {
                    let (view, projects) = (cx.entity().downgrade(), projects.clone());
                    let tag = Tag::new(selector, Role::ComboBox, text);
                    let choose = MenuTrigger::new(tag, TriggerFace::Picker)
                        .dropdown_menu(move |menu, _, _| scopes(menu, &projects, &view));
                    // In line with the text over it.
                    div().flex().ml(px(-6.)).child(choose).into_any_element()
                }
            },
        };
        Some(line)
    }
}

/// `menu` with the choices `options`, each showing its settings in `view`.
fn scopes(menu: PopupMenu, options: &[ScopeOption], view: &WeakEntity<SettingsView>) -> PopupMenu {
    // There can be any number of projects.
    let menu = menu.scrollable(true).max_h(px(360.));
    options.iter().fold(menu, |menu, option| {
        let (view, scope) = (view.clone(), option.scope);
        menu.item(
            PopupMenuItem::new(option.label.clone())
                .checked(option.selected)
                .on_click(move |_, _: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| this.set_scope(scope, cx));
                }),
        )
    })
}
