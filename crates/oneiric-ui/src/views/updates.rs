//! The question before an update interrupts agents, in whichever window the
//! restart was asked for.

use gpui::{App, IntoElement as _, ParentElement as _, Role, Styled as _, Window, div};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;
use gpui_component::{Sizable as _, WindowExt as _};

use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{ActiveColors as _, HEADING_WEIGHT, StyledTypography as _, TextSize};
use crate::view_model::updates::restart_prompt;

const CANCEL_LABEL: &str = "Cancel";

/// Ask in `window` whether to update though `threads` threads are working;
/// `confirmed` runs if the user says so. Cancel has the focus, so an Enter
/// or a second click that was already on its way interrupts nothing.
pub fn confirm_restart(
    threads: u64,
    confirmed: impl Fn(&mut App) + Clone + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let prompt = restart_prompt(threads);
    let cancel = cx.focus_handle();
    // The builder runs again whenever the dialog layer is rebuilt; only its
    // first run takes focus.
    let initial_focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if initial_focus.replace(false) {
            cancel.focus(window, cx);
        }
        let confirmed = confirmed.clone();
        let colors = cx.colors();
        dialog
            .title(
                div()
                    .typography(TextSize::Ui, cx)
                    .font_weight(HEADING_WEIGHT)
                    .child(prompt.title.clone()),
            )
            .w(super::DELETE_DIALOG_WIDTH)
            .child(
                div()
                    .typography(TextSize::Ui, cx)
                    .text_color(colors.text_muted)
                    .child(prompt.body.clone()),
            )
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new(selector::UPDATE_CANCEL)
                            .label(CANCEL_LABEL)
                            .outline()
                            .small()
                            .track_focus(&cancel)
                            .on_click(|_, window, cx| window.close_dialog(cx))
                            .tagged(Tag::new(
                                selector::UPDATE_CANCEL,
                                Role::Button,
                                CANCEL_LABEL,
                            )),
                    )
                    .child(
                        Button::new(selector::UPDATE_CONFIRM)
                            .label(prompt.confirm)
                            .danger()
                            .small()
                            .on_click(move |_, window, cx| {
                                confirmed(cx);
                                window.close_dialog(cx);
                            })
                            .tagged(Tag::new(
                                selector::UPDATE_CONFIRM,
                                Role::Button,
                                prompt.confirm,
                            )),
                    )
                    .into_any_element(),
            )
    });
}
