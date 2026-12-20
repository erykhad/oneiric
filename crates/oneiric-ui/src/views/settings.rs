//! The settings window: its own title bar, a sidebar with search and the
//! sections, and the selected section's settings, one row each. Changes are
//! sent as they are made; there is no Save.
//!
//! The view holds what is local to the window (the search text and the
//! selected section); the daemon's settings live in a [`SettingsModel`]
//! entity its owner keeps, so the window opens up to date. The owner also
//! applies and keeps this app's client preferences (the theme), as the
//! window asks. What a click asks for comes from the model
//! ([`SettingsChange`]); the view only passes it on.

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement,
    KeyBinding, ParentElement, PathPromptOptions, Pixels, Render, Role, SharedString, Size, Styled,
    Subscription, Window, WindowControlArea, actions, div, prelude::*, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Icon, Sizable as _};

use crate::components::{AgentMark, IconButton, TRAFFIC_LIGHTS, WindowCaptions};
use crate::elements::{Accessible as _, Tag, selector};
use crate::theme::{
    ActiveColors as _, BarHeight, ControlSize, HEADING_WEIGHT, IconSize, OneiricColors, Radius,
    RowHeight, StyledTypography as _, TextSize, active_theme, colors_of,
};
use crate::view_model::settings::providers::{ProviderCard, ProviderList};
use crate::view_model::settings::source_control::{SourceControl, ToolList, ToolRow};
use crate::view_model::settings::{
    ChoiceOption, ClientPreferences, Page, PathValue, Row, RowControl, SectionId, SectionItem,
    SettingsChange, SettingsModel, ThemeOption,
};
use crate::view_model::{AgentKind, CommandOutcome, SubmissionId};
use oneiric_protocol::settings::{SettingControl, definitions};
use oneiric_protocol::usage::WireProvider;

/// What the settings window asks of its owner, which sends changes to the
/// daemon, applies and keeps the theme, and closes the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsEvent {
    /// Carry out a change the model made of a click.
    Change(SettingsChange),
    /// Close the window.
    Close,
}

pub const TITLE: &str = "Settings";

/// The Source Control section's refresh button.
const REFRESH_ICON: &str = "icons/refresh-cw.svg";
const REFRESH_LABEL: &str = "Check git and GitHub again";

actions!(settings, [CloseSettings, FocusSearch]);

// Opens the settings window; the app binds it to `Ctrl+,` (`Cmd+,` on
// macOS) and handles it. It lives here so views can offer it (the sidebar
// footer's menu does).
actions!(oneiric, [OpenSettings]);

/// The key context of the settings window, for its bindings.
pub const KEY_CONTEXT: &str = "SettingsWindow";

/// The settings window's keys: Esc closes it, `Ctrl+F` (`Cmd+F` on macOS)
/// goes to the search box.
pub fn key_bindings() -> Vec<KeyBinding> {
    let find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    vec![
        KeyBinding::new("escape", CloseSettings, Some(KEY_CONTEXT)),
        KeyBinding::new(find, FocusSearch, Some(KEY_CONTEXT)),
    ]
}

/// The window's size when it opens, and the smallest it can be made.
pub const SETTINGS_WINDOW: Size<Pixels> = Size {
    width: px(960.),
    height: px(640.),
};
pub const SETTINGS_WINDOW_MIN: Size<Pixels> = Size {
    width: px(640.),
    height: px(420.),
};

const SEARCH_PLACEHOLDER: &str = "Search settings";
/// What an empty command field says.
const NOT_SET: &str = "Not set";
/// The Change… button's label, and the file dialog's button.
const CHANGE_LABEL: &str = "Change…";
const CHOOSE_PROGRAM: &str = "Choose";
const CHECK_ICON: &str = "icons/check.svg";
/// The theme cards' columns, and the height of the window each draws.
const THEME_COLUMNS: u16 = 3;
const THEME_PREVIEW_HEIGHT: Pixels = px(72.);
const SIDEBAR_WIDTH: Pixels = px(232.);
const CONTENT_WIDTH: Pixels = px(720.);

pub struct SettingsView {
    model: Entity<SettingsModel>,
    search: Entity<InputState>,
    /// The text field of each command setting, by key: what is typed is
    /// sent on Enter or when the field loses focus.
    fields: Vec<(String, Entity<InputState>)>,
    section: SectionId,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SettingsView {
    pub fn new(model: Entity<SettingsModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(SEARCH_PLACEHOLDER));
        let mut subscriptions = vec![
            // A field being typed in keeps what is typed; the others show
            // what the daemon sent.
            cx.observe_in(&model, window, |this, _, window, cx| {
                this.sync_fields(window, cx);
                cx.notify();
            }),
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    cx.notify();
                }
            }),
        ];
        let fields: Vec<(String, Entity<InputState>)> = definitions()
            .into_iter()
            .filter(|def| def.control == SettingControl::Command)
            .map(|def| {
                let field = cx.new(|cx| InputState::new(window, cx).placeholder(NOT_SET));
                (def.key, field)
            })
            .collect();
        for (key, field) in &fields {
            let key = key.clone();
            subscriptions.push(cx.subscribe_in(
                field,
                window,
                move |this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        this.commit_field(&key, cx);
                    }
                },
            ));
        }
        let mut view = Self {
            model,
            search,
            fields,
            section: SectionId::default(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        view.sync_fields(window, cx);
        view
    }

    fn field(&self, key: &str) -> Option<&Entity<InputState>> {
        self.fields
            .iter()
            .find(|(field_key, _)| field_key == key)
            .map(|(_, field)| field)
    }

    /// Show in each field not being typed in what its setting holds.
    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = client_preferences(cx);
        for (key, field) in &self.fields {
            if field.read(cx).focus_handle(cx).is_focused(window) {
                continue;
            }
            let value = match self.model.read(cx).row_control(key, current) {
                Some(RowControl::Command(PathValue::Set(line))) => line,
                _ => String::new(),
            };
            if field.read(cx).value().as_ref() != value {
                field.update(cx, |field, cx| field.set_value(value, window, cx));
            }
        }
    }

    /// Send what the field at `key` holds, if it changed.
    fn commit_field(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(text) = self
            .field(key)
            .map(|field| field.read(cx).value().to_string())
        else {
            return;
        };
        let change = self.model.update(cx, |model, cx| {
            cx.notify();
            model.set_text(key, &text)
        });
        if let Some(change) = change {
            cx.emit(SettingsEvent::Change(change));
        }
    }

    pub fn model(&self) -> &Entity<SettingsModel> {
        &self.model
    }

    /// What the search box holds.
    pub fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }

    /// Put text in the search box, as if typed (for gallery fixtures).
    pub fn set_query(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |input, cx| input.set_value(query, window, cx));
        cx.notify();
    }

    /// Show the section `id`, clearing the search, as clicking it in the
    /// sidebar does (for gallery fixtures, like [`Self::set_query`]).
    pub fn select(&mut self, id: SectionId, window: &mut Window, cx: &mut Context<Self>) {
        self.section = id;
        self.set_query("", window, cx);
    }

    fn set_switch(&mut self, key: &str, on: bool, cx: &mut Context<Self>) {
        let change = self.model.update(cx, |model, cx| {
            cx.notify();
            model.set_switch(key, on)
        });
        if let Some(change) = change {
            cx.emit(SettingsEvent::Change(change));
        }
    }

    fn choose(&mut self, key: &str, value: &str, cx: &mut Context<Self>) {
        let current = client_preferences(cx);
        let change = self.model.update(cx, |model, cx| {
            cx.notify();
            model.choose(key, value, current)
        });
        if let Some(change) = change {
            cx.emit(SettingsEvent::Change(change));
        }
    }

    /// Pick a program with the platform's dialog and set the path setting
    /// at `key` to it. The program is on this machine, which is the
    /// daemon's while the daemon serves loopback only.
    fn pick_path(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(CHOOSE_PROGRAM.into()),
        });
        let key = key.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths
                .first()
                .map(|path| path.to_string_lossy().into_owned())
            else {
                return;
            };
            // The window may be gone by the time the dialog closes.
            let _ = this.update(cx, |this, cx| this.choose(&key, &path, cx));
        })
        .detach();
    }

    fn refresh_source_control(&mut self, cx: &mut Context<Self>) {
        if let Some(change) = self.model.read(cx).refresh_source_control() {
            cx.emit(SettingsEvent::Change(change));
        }
    }

    fn check_providers(&mut self, cx: &mut Context<Self>) {
        if let Some(change) = self.model.read(cx).check_providers() {
            cx.emit(SettingsEvent::Change(change));
        }
    }

    fn reset(&mut self, key: &str, cx: &mut Context<Self>) {
        let current = client_preferences(cx);
        let change = self.model.update(cx, |model, cx| {
            cx.notify();
            model.reset(key, current)
        });
        if let Some(change) = change {
            cx.emit(SettingsEvent::Change(change));
        }
    }

    fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.search.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    fn title_bar(&self, colors: &OneiricColors, cx: &App) -> impl IntoElement {
        let title = div()
            .id("settings-title")
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .pl(if cfg!(target_os = "macos") {
                TRAFFIC_LIGHTS
            } else {
                px(14.)
            })
            .window_control_area(WindowControlArea::Drag)
            .typography(TextSize::Ui, cx)
            .font_weight(HEADING_WEIGHT)
            .text_color(colors.text_secondary)
            .child(TITLE);
        div()
            .flex_none()
            .h(BarHeight::TitleBar.height())
            .flex()
            .bg(colors.window_background)
            .border_b_1()
            .border_color(colors.border)
            .child(title)
            .child(WindowCaptions::new())
    }

    fn sidebar(&self, colors: &OneiricColors, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let model = self.model.read(cx);
        let sections = model.sections(self.section, query);
        let (status, tone) = model.status();
        let search = div()
            .h(ControlSize::Field.height())
            .flex()
            .items_center()
            .gap_2()
            .pl_1()
            .pr_2()
            .mb(px(6.))
            .rounded(Radius::Control.px())
            .bg(colors.element_background)
            .border_1()
            .border_color(colors.border_variant)
            .child(
                Input::new(&self.search)
                    .appearance(false)
                    .with_size(gpui_component::Size::XSmall)
                    .tagged(Tag::new(
                        selector::SETTINGS_SEARCH,
                        Role::SearchInput,
                        SEARCH_PLACEHOLDER,
                    ))
                    .flex_1(),
            )
            .child(key_cap(
                if cfg!(target_os = "macos") {
                    "Cmd+F"
                } else {
                    "Ctrl+F"
                },
                colors,
                cx,
            ));
        let items: Vec<AnyElement> = sections
            .into_iter()
            .map(|item| self.section_item(item, colors, cx))
            .collect();
        div()
            .w(SIDEBAR_WIDTH)
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.))
            .p_2()
            .border_r_1()
            .border_color(colors.border)
            .child(search)
            .children(items)
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.text_muted)
                    .child(dot(colors.tone(tone)))
                    .child(div().child(status.clone()))
                    .tagged(Tag::new(selector::SETTINGS_STATUS, Role::Status, status)),
            )
            .into_any_element()
    }

    fn section_item(
        &self,
        item: SectionItem,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = item.id;
        let selector = selector::settings_section(id.as_str());
        div()
            .id(SharedString::from(selector.clone()))
            .h(RowHeight::Menu.height())
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .rounded(Radius::Control.px())
            .typography(TextSize::Ui, cx)
            .map(|row| {
                if item.selected {
                    row.bg(colors.element_selected).text_color(colors.text)
                } else {
                    row.text_color(colors.text_secondary)
                        .cursor_pointer()
                        .hover(|style| style.bg(colors.ghost_element_hover))
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| this.select(id, window, cx)))
            .child(div().flex_1().child(item.label))
            .when(item.has_problem, |row| row.child(dot(colors.error)))
            .tagged(Tag::new(selector, Role::Tab, item.label))
            .into_any_element()
    }

    fn content(&self, colors: &OneiricColors, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let model = self.model.read(cx);
        let Page {
            title,
            intro,
            problems,
            notice,
            providers,
            source_control,
            rows,
        } = model.page(self.section, query, client_preferences(cx));
        let header = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .pb_3()
            .child(
                div()
                    .typography(TextSize::Ui, cx)
                    .font_weight(HEADING_WEIGHT)
                    .child(title),
            )
            .child(
                div()
                    .typography(TextSize::Ui, cx)
                    .text_color(colors.text_muted)
                    .child(intro),
            );
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .map(|row| self.row(row, colors, cx))
            .collect();
        let providers: Vec<AnyElement> = match providers {
            None => Vec::new(),
            Some(ProviderList::Cards(cards)) => cards
                .into_iter()
                .map(|card| self.provider_card(card, colors, cx))
                .collect(),
            Some(ProviderList::Placeholder(why)) => vec![providers_placeholder(why, colors, cx)],
        };
        // Source Control: its settings under "Repositories", then what
        // the daemon found.
        let repositories = source_control
            .as_ref()
            .map(|_| group_heading("Repositories", colors, cx).into_any_element());
        let found = source_control
            .map(|found| self.source_control(found, colors, cx))
            .unwrap_or_default();
        div()
            .id("settings-content")
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .px_8()
            .pt_5()
            .pb_8()
            .child(
                div()
                    .max_w(CONTENT_WIDTH)
                    .flex()
                    .flex_col()
                    .child(header)
                    .when(!problems.is_empty(), |page| {
                        page.child(problem_banner(&problems, colors, cx))
                    })
                    .when_some(notice, |page, notice| {
                        page.child(
                            div()
                                .pb_2()
                                .typography(TextSize::Ui, cx)
                                .text_color(colors.error)
                                .child(notice.clone())
                                .tagged(Tag::new(selector::SETTINGS_NOTICE, Role::Status, notice)),
                        )
                    })
                    .children(providers)
                    .children(repositories)
                    .children(rows)
                    .children(found),
            )
            .into_any_element()
    }

    /// A provider's setup: its mark, name and where it stands, with Check
    /// again, and the lines under it, as the model words them.
    fn provider_card(
        &self,
        card: ProviderCard,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let check = tinted_button(
            selector::settings_provider_check(card.id),
            card.check_label,
            card.can_check,
            cx.listener(|this, _, _, cx| this.check_providers(cx)),
            colors,
            cx,
        );
        let mark = match card.provider {
            WireProvider::Claude => AgentMark::new(AgentKind::ClaudeCode),
        };
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(mark)
            .child(div().typography(TextSize::Ui, cx).child(card.name))
            .child(dot(colors.tone(card.tone)))
            .child(
                div()
                    .typography(TextSize::Ui, cx)
                    .text_color(colors.tone(card.tone))
                    .child(card.headline.clone())
                    .tagged(Tag::new(
                        selector::settings_provider(card.id),
                        Role::Status,
                        format!("{}: {}", card.name, card.headline),
                    )),
            )
            .child(div().flex_1())
            .child(check);
        let lines = card.details.into_iter().map(|line| {
            div()
                .pl(IconSize::Small.px() + px(8.))
                .typography(TextSize::Meta, cx)
                .text_color(
                    line.tone
                        .map_or(colors.text_muted, |tone| colors.tone(tone)),
                )
                .child(line.text)
        });
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .py_3p5()
            .border_t_1()
            .border_color(colors.border)
            .child(header)
            .children(lines)
            .into_any_element()
    }

    /// The Source Control section's lists: version control, with the
    /// refresh button, and source control providers.
    fn source_control(
        &self,
        found: SourceControl,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let refresh = IconButton::new(
            Tag::new(
                selector::SETTINGS_SOURCE_CONTROL_REFRESH,
                Role::Button,
                REFRESH_LABEL,
            ),
            Icon::empty().path(REFRESH_ICON),
        )
        .icon_size(IconSize::XSmall)
        .disabled(!found.can_refresh)
        .on_click(cx.listener(|this, _, _, cx| this.refresh_source_control(cx)));
        let mut elements = vec![
            group_heading("Version control", colors, cx)
                .child(div().flex_1())
                .child(refresh)
                .into_any_element(),
        ];
        elements.extend(tool_list(found.version_control, colors, cx));
        elements.push(group_heading("Source control providers", colors, cx).into_any_element());
        elements.extend(tool_list(found.providers, colors, cx));
        elements
    }

    /// A row: its text and Reset, and its control: a choice beside them,
    /// or the theme cards under them, across the row.
    fn row(&self, row: Row, colors: &OneiricColors, cx: &mut Context<Self>) -> AnyElement {
        let (beside, below) = match &row.control {
            RowControl::Choice(options) => (
                Some(self.segmented(&row.key, options, row.enabled, colors, cx)),
                None,
            ),
            RowControl::Theme(options) => (None, Some(self.themes(&row.key, options, colors, cx))),
            RowControl::Path(value) => (
                Some(self.path(&row.key, value, row.enabled, colors, cx)),
                None,
            ),
            RowControl::Switch(on) => (
                Some(self.switch(&row.key, &row.title, *on, row.enabled, cx)),
                None,
            ),
            RowControl::Command(_) => (None, self.command_field(&row, colors, cx)),
            RowControl::Note(text) => (
                Some(
                    div()
                        .typography(TextSize::Meta, cx)
                        .text_color(colors.text_muted)
                        .child(text.clone())
                        .into_any_element(),
                ),
                None,
            ),
        };
        let controls = div()
            .flex()
            .items_center()
            .gap_2()
            // Shown while it is not at its default, so the row does not jump
            // while a write is on its way; it acts only when a change can be
            // sent.
            .when(row.modified, |controls| {
                controls.child(self.reset_button(&row.key, row.enabled, colors, cx))
            })
            .children(beside);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_6()
            .gap_y(px(10.))
            .py_3p5()
            .border_t_1()
            .border_color(colors.border)
            .child(about(&row, colors, cx))
            .child(controls)
            .when_some(below, |line, below| line.child(div().w_full().child(below)))
            .into_any_element()
    }

    fn reset_button(
        &self,
        key: &str,
        enabled: bool,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let selector = selector::settings_reset(key);
        let key = key.to_owned();
        div()
            .id(SharedString::from(selector.clone()))
            .h(ControlSize::Control.height())
            .px_2p5()
            .flex()
            .items_center()
            .rounded(Radius::Control.px())
            .typography(TextSize::Meta, cx)
            .text_color(if enabled {
                colors.text_muted
            } else {
                colors.text_disabled
            })
            .when(enabled, |reset| {
                reset
                    .cursor_pointer()
                    .hover(|style| style.bg(colors.element_selected).text_color(colors.text))
                    .on_click(cx.listener(move |this, _, _, cx| this.reset(&key, cx)))
            })
            .child("Reset")
            .tagged(Tag::new(selector, Role::Button, "Reset"))
    }

    /// A path setting's control: the path in a well (or that it is unset),
    /// and Change…, which picks the program with the platform's dialog.
    fn path(
        &self,
        key: &str,
        value: &PathValue,
        enabled: bool,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = |text: &'static str| {
            div()
                .truncate()
                .typography(TextSize::Meta, cx)
                .text_color(colors.text_muted)
                .child(text)
        };
        let well = div()
            .max_w(PATH_WELL_WIDTH)
            .h(ControlSize::Field.height())
            .px_2p5()
            .flex()
            .items_center()
            .overflow_hidden()
            .rounded(Radius::Control.px())
            .bg(colors.window_background)
            .border_1()
            .border_color(colors.border_variant)
            .child(match value {
                PathValue::Set(path) => div()
                    .truncate()
                    .typography(TextSize::CodeSmall, cx)
                    .text_color(colors.text)
                    .child(path.clone()),
                PathValue::Unset => muted("Not set"),
                PathValue::Unknown => muted("Unknown"),
            });
        let key_owned = key.to_owned();
        let change = tinted_button(
            selector::settings_change(key),
            CHANGE_LABEL,
            enabled,
            cx.listener(move |this, _, window, cx| this.pick_path(&key_owned, window, cx)),
            colors,
            cx,
        );
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(well)
            .child(change)
            .into_any_element()
    }

    /// A command setting's field, across the row under its text, in the
    /// code font: what is typed is sent on Enter or on leaving it.
    fn command_field(
        &self,
        row: &Row,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let field = self.field(&row.key)?;
        let selector = selector::settings_field(&row.key);
        Some(
            div()
                .typography(TextSize::CodeSmall, cx)
                .text_color(colors.text)
                .child(
                    Input::new(field)
                        .with_size(gpui_component::Size::Small)
                        .disabled(!row.enabled)
                        .tagged(Tag::new(selector, Role::TextInput, row.title.clone())),
                )
                .into_any_element(),
        )
    }

    /// A card per theme, each drawing a small window in its own colours.
    fn themes(
        &self,
        key: &str,
        options: &[ThemeOption],
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cards: Vec<AnyElement> = options
            .iter()
            .map(|option| {
                let value = option.theme.id();
                let selector = selector::settings_choice(key, value);
                let key = key.to_owned();
                let preview = theme_preview(colors_of(option.theme, cx));
                let label = div()
                    .h(RowHeight::Menu.height())
                    .px_2p5()
                    .flex()
                    .items_center()
                    .gap_2()
                    .typography(TextSize::Ui, cx)
                    .text_color(if option.selected {
                        colors.text
                    } else {
                        colors.text_secondary
                    })
                    .child(div().flex_1().truncate().child(option.label))
                    .when(option.selected, |label| {
                        label.child(
                            Icon::empty()
                                .path(CHECK_ICON)
                                .size(IconSize::XSmall.px())
                                .text_color(colors.accent),
                        )
                    });
                div()
                    .id(SharedString::from(selector.clone()))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(Radius::Block.px())
                    .border_1()
                    .map(|card| {
                        if option.selected {
                            card.border_color(colors.accent).bg(colors.element_selected)
                        } else {
                            card.border_color(colors.border_variant)
                                .cursor_pointer()
                                .hover(|style| {
                                    style
                                        .border_color(colors.border_strong)
                                        .bg(colors.ghost_element_hover)
                                })
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.choose(&key, value, cx)),
                                )
                        }
                    })
                    .child(preview)
                    .child(label)
                    .tagged(Tag::new(selector, Role::RadioButton, option.label))
                    .into_any_element()
            })
            .collect();
        div()
            .grid()
            .grid_cols(THEME_COLUMNS)
            .gap_3()
            .children(cards)
            .into_any_element()
    }

    /// An on/off setting's control: gpui-component's switch, off and
    /// disabled until the daemon's settings are in.
    fn switch(
        &self,
        key: &str,
        title: &str,
        on: Option<bool>,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selector = selector::settings_switch(key);
        let key = key.to_owned();
        div()
            .child(
                Switch::new(SharedString::from(selector.clone()))
                    .checked(on.unwrap_or(false))
                    .disabled(!enabled || on.is_none())
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        this.set_switch(&key, *checked, cx);
                    })),
            )
            .tagged(Tag::new(selector, Role::Switch, title.to_owned()))
            .into_any_element()
    }

    fn segmented(
        &self,
        key: &str,
        options: &[ChoiceOption],
        enabled: bool,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let items: Vec<AnyElement> = options
            .iter()
            .map(|option| {
                let selector = selector::settings_choice(key, &option.value);
                let (key, value) = (key.to_owned(), option.value.clone());
                let text = if option.selected {
                    colors.text
                } else if enabled {
                    colors.text_muted
                } else {
                    colors.text_disabled
                };
                div()
                    .id(SharedString::from(selector.clone()))
                    .h(ControlSize::Small.height())
                    .px_2p5()
                    .flex()
                    .items_center()
                    .rounded(Radius::Control.px())
                    .typography(TextSize::Meta, cx)
                    .text_color(text)
                    .when(option.selected, |item| item.bg(colors.element_filled))
                    .when(enabled && !option.selected, |item| {
                        item.cursor_pointer()
                            .hover(|style| {
                                style.bg(colors.element_selected).text_color(colors.text)
                            })
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.choose(&key, &value, cx)),
                            )
                    })
                    .child(option.label.clone())
                    .tagged(Tag::new(selector, Role::RadioButton, option.label.clone()))
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .gap(px(2.))
            .p(px(2.))
            .rounded(Radius::Block.px())
            .bg(colors.window_background)
            .children(items)
            .into_any_element()
    }
}

/// A row's text: its section (in search results), its title with where it
/// applies and whether it is modified, what it does, what outranks it, and
/// its key.
fn about(row: &Row, colors: &OneiricColors, cx: &App) -> impl IntoElement {
    let name = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(div().typography(TextSize::Ui, cx).child(row.title.clone()))
        .when_some(row.scope.label(), |name, label| {
            name.child(chip(label, colors, cx))
        })
        .when(row.modified, |name| name.child(dot(colors.accent)));
    div()
        .flex_1()
        .min_w(px(260.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .when_some(row.section, |about, section| {
            about.child(
                div()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.text_muted)
                    .child(section),
            )
        })
        .child(name)
        .child(
            div()
                .typography(TextSize::Ui, cx)
                .text_color(colors.text_muted)
                .child(row.description.clone()),
        )
        .when_some(row.note.clone(), |about, note| {
            let label = note.text.clone();
            about.child(
                div()
                    .typography(TextSize::Meta, cx)
                    .text_color(if note.danger {
                        colors.warning
                    } else {
                        colors.text_secondary
                    })
                    .child(note.text)
                    .tagged(Tag::new(
                        selector::settings_note(&row.key),
                        Role::Status,
                        label,
                    )),
            )
        })
        .when_some(row.overridden.clone(), |about, overridden| {
            about.child(
                div()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.warning)
                    .child(overridden.clone())
                    .tagged(Tag::new(
                        selector::settings_overridden(&row.key),
                        Role::Status,
                        overridden,
                    )),
            )
        })
        .child(
            div()
                .typography(TextSize::CodeSmall, cx)
                .text_color(colors.text_gutter)
                .child(row.key.clone()),
        )
}

/// The drawing inside a theme card: the app's window at a small scale, so
/// its sizes are its own, not the design system's.
mod preview {
    use gpui::{Pixels, px};

    /// The title bar's height.
    pub(super) const TITLE_BAR: Pixels = px(8.);
    pub(super) const SIDEBAR_WIDTH: Pixels = px(52.);
    /// Space around and between the lines in a pane.
    pub(super) const PADDING: Pixels = px(6.);
    pub(super) const GAP: Pixels = px(5.);
    /// A line of text, drawn as a bar.
    pub(super) const LINE: Pixels = px(4.);
    /// The selected row around a sidebar line, and the padding inside it.
    pub(super) const ROW: Pixels = px(10.);
    pub(super) const ROW_INSET: Pixels = px(3.);
    /// The raised input box in the pane.
    pub(super) const INPUT: Pixels = px(14.);
    pub(super) const INPUT_INSET: Pixels = px(4.);
    /// A dot of a state colour, and the space between dots.
    pub(super) const DOT: Pixels = px(6.);
    pub(super) const DOT_GAP: Pixels = px(4.);
}

/// A window drawn small in the tokens `theme`: a title bar, a sidebar with
/// a selected row, and a pane with text, a raised box and the state
/// colours. It draws another theme than the one applied, so it takes that
/// theme's colours as they are rather than as [`crate::theme::Color`] roles,
/// which resolve against the applied one.
fn theme_preview(theme: &OneiricColors) -> impl IntoElement {
    let line = |color: Hsla, width: f32| {
        div()
            .h(preview::LINE)
            .w(gpui::relative(width))
            .rounded(Radius::Full.px())
            .bg(color)
    };
    let sidebar = div()
        .w(preview::SIDEBAR_WIDTH)
        .flex_none()
        .flex()
        .flex_col()
        .gap(preview::GAP)
        .p(preview::PADDING)
        .bg(theme.background)
        .border_r_1()
        .border_color(theme.border)
        .child(
            div()
                .h(preview::ROW)
                .px(preview::ROW_INSET)
                .flex()
                .items_center()
                .rounded(Radius::Control.px())
                .bg(theme.element_selected)
                .child(line(theme.text, 0.8)),
        )
        .child(
            div()
                .px(preview::ROW_INSET)
                .child(line(theme.text_muted, 0.6)),
        )
        .child(
            div()
                .px(preview::ROW_INSET)
                .child(line(theme.text_muted, 0.7)),
        );
    let states = div().flex().gap(preview::DOT_GAP).children(
        [
            theme.accent,
            theme.success,
            theme.warning,
            theme.error,
            theme.merged,
        ]
        .map(|color| {
            div()
                .size(preview::DOT)
                .rounded(Radius::Full.px())
                .bg(color)
        }),
    );
    let pane = div()
        .flex_1()
        .flex()
        .flex_col()
        .gap(preview::GAP)
        .p(preview::PADDING)
        .bg(theme.background)
        .child(line(theme.text, 0.7))
        .child(line(theme.text_muted, 0.5))
        .child(
            div()
                .h(preview::INPUT)
                .px(preview::INPUT_INSET)
                .flex()
                .items_center()
                .rounded(Radius::Control.px())
                .bg(theme.surface_raised)
                .border_1()
                .border_color(theme.border_variant)
                .child(line(theme.text_placeholder, 0.4)),
        )
        .child(states);
    div()
        .h(THEME_PREVIEW_HEIGHT)
        .flex()
        .flex_col()
        .bg(theme.window_background)
        .child(
            div()
                .h(preview::TITLE_BAR)
                .flex_none()
                .border_b_1()
                .border_color(theme.border),
        )
        .child(div().flex_1().min_h_0().flex().child(sidebar).child(pane))
}

/// The client preferences in effect: the app holds them, not the model.
fn client_preferences(cx: &App) -> ClientPreferences {
    ClientPreferences {
        theme: active_theme(cx),
    }
}

/// Why the Providers section has no list, as Zed draws an empty panel:
/// one muted line, centred.
fn providers_placeholder(why: &'static str, colors: &OneiricColors, cx: &App) -> AnyElement {
    div()
        .flex()
        .justify_center()
        .py_6()
        .border_t_1()
        .border_color(colors.border)
        .typography(TextSize::Ui, cx)
        .text_color(colors.text_muted)
        .child(why)
        .tagged(Tag::new(selector::SETTINGS_PROVIDERS, Role::Status, why))
        .into_any_element()
}

/// A group's heading within a section, as Zed's settings head theirs:
/// small, muted, above its rows.
fn group_heading(label: &'static str, colors: &OneiricColors, cx: &App) -> gpui::Div {
    div()
        .h(ControlSize::Field.height())
        .mt_5()
        .mb_1()
        .flex()
        .items_center()
        .typography(TextSize::Meta, cx)
        .font_weight(HEADING_WEIGHT)
        .text_color(colors.text_muted)
        .child(label)
}

/// A Source Control list: a row per program, or why there is none.
fn tool_list(list: ToolList, colors: &OneiricColors, cx: &App) -> Vec<AnyElement> {
    match list {
        ToolList::Rows(rows) => rows
            .into_iter()
            .map(|row| tool_row(row, colors, cx))
            .collect(),
        ToolList::Placeholder(why) => vec![
            div()
                .flex()
                .justify_center()
                .py_6()
                .border_t_1()
                .border_color(colors.border)
                .typography(TextSize::Ui, cx)
                .text_color(colors.text_muted)
                .child(why)
                .into_any_element(),
        ],
    }
}

/// A program: its status dot, its name and version (in the code font) and,
/// under them, where it stands.
fn tool_row(row: ToolRow, colors: &OneiricColors, cx: &App) -> AnyElement {
    let tone = |tone: Option<crate::view_model::Tone>| {
        tone.map_or(colors.text_muted, |tone| colors.tone(tone))
    };
    let title = div()
        .flex()
        .items_baseline()
        .gap_2()
        .child(
            div()
                .typography(TextSize::Ui, cx)
                .text_color(colors.text)
                .child(row.name),
        )
        .when_some(row.version, |title, version| {
            title.child(
                div()
                    .typography(TextSize::CodeSmall, cx)
                    .text_color(colors.text_muted)
                    .child(version),
            )
        });
    let label = format!("{}: {}", row.name, row.status);
    div()
        .flex()
        .items_center()
        .gap_3()
        .py_3()
        .border_t_1()
        .border_color(colors.border)
        .child(dot(tone(row.dot)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .min_w_0()
                .child(title)
                .child(
                    div()
                        .typography(TextSize::Meta, cx)
                        .text_color(tone(row.status_tone))
                        .child(row.status),
                )
                .when_some(row.warning, |column, warning| {
                    column.child(
                        div()
                            .typography(TextSize::Meta, cx)
                            .text_color(colors.tone(crate::view_model::Tone::Warning))
                            .child(warning),
                    )
                }),
        )
        .tagged(Tag::new(
            selector::settings_source_control(row.id),
            Role::Status,
            label,
        ))
        .into_any_element()
}

/// The widest a path well grows before it truncates.
const PATH_WELL_WIDTH: Pixels = px(240.);

/// A button on a tinted ground, as the design canvas draws Change… and
/// Check again; muted and inert while `enabled` is false.
fn tinted_button(
    selector: String,
    label: &'static str,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    colors: &OneiricColors,
    cx: &App,
) -> impl IntoElement {
    div()
        .id(SharedString::from(selector.clone()))
        .flex_none()
        .h(ControlSize::Field.height())
        .px_2p5()
        .flex()
        .items_center()
        .rounded(Radius::Control.px())
        .bg(colors.element_background)
        .typography(TextSize::Meta, cx)
        .text_color(if enabled {
            colors.text
        } else {
            colors.text_disabled
        })
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(colors.element_selected))
                .on_click(on_click)
        })
        .child(label)
        .tagged(Tag::new(selector, Role::Button, label))
}

fn dot(color: Hsla) -> impl IntoElement {
    div()
        .flex_none()
        .size(px(6.))
        .rounded(Radius::Full.px())
        .bg(color)
}

fn chip(label: &'static str, colors: &OneiricColors, cx: &App) -> impl IntoElement {
    div()
        .h(px(18.))
        .px_1p5()
        .flex()
        .items_center()
        .rounded(Radius::Control.px())
        .bg(colors.element_background)
        .typography(TextSize::Meta, cx)
        .text_color(colors.text_muted)
        .child(label)
}

fn key_cap(label: &'static str, colors: &OneiricColors, cx: &App) -> impl IntoElement {
    div()
        .flex_none()
        .h(px(18.))
        .px(px(5.))
        .flex()
        .items_center()
        .rounded(Radius::Control.px())
        .border_1()
        .border_color(colors.border_strong)
        .typography(TextSize::Meta, cx)
        .text_color(colors.text_muted)
        .child(label)
}

fn problem_banner(problems: &[String], colors: &OneiricColors, cx: &App) -> AnyElement {
    let summary = problems.join("\n");
    div()
        .mb_2()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px_3()
        .py_2()
        .rounded(Radius::Block.px())
        .bg(colors.error_background)
        .typography(TextSize::Ui, cx)
        .child(
            div()
                .text_color(colors.error)
                .child("oneiricd could not use all of settings.json"),
        )
        .children(problems.iter().map(|problem| {
            div()
                .text_color(colors.text_secondary)
                .child(problem.clone())
        }))
        .tagged(Tag::new(selector::SETTINGS_PROBLEMS, Role::Status, summary))
        .into_any_element()
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.colors().clone();
        let query = self.query(cx);
        let title_bar = self.title_bar(&colors, cx).into_any_element();
        let sidebar = self.sidebar(&colors, &query, cx);
        let content = self.content(&colors, &query, cx);
        div()
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|_, _: &CloseSettings, _, cx| cx.emit(SettingsEvent::Close)))
            .on_action(cx.listener(Self::focus_search))
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.text)
            .typography(TextSize::Ui, cx)
            .child(title_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(sidebar)
                    .child(content),
            )
    }
}

/// What became of a write, for owners that hold the model.
pub fn write_outcome(
    model: &Entity<SettingsModel>,
    id: SubmissionId,
    outcome: CommandOutcome,
    cx: &mut App,
) {
    model.update(cx, |model, cx| {
        model.write_outcome(id, outcome);
        cx.notify();
    });
}
