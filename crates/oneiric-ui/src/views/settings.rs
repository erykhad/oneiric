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

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla, IntoElement,
    ParentElement, PathPromptOptions, Pixels, Render, Role, ScrollHandle, SharedString, Size,
    Styled, Subscription, Window, WindowControlArea, actions, div, prelude::*, px, svg,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Icon, Sizable as _};

use crate::clock::{unix_now_ms, utc_offset_ms};
use crate::components::{
    AgentMark, IconButton, KeyCap, MenuTrigger, TRAFFIC_LIGHTS, TriggerFace, WindowCaptions,
};
use crate::elements::{Accessible as _, Tag, selector};
use crate::preferences::preferences;
use crate::theme::{
    ActiveColors as _, BarHeight, ControlSize, HEADING_WEIGHT, IconSize, OneiricColors, Radius,
    RowHeight, StyledTypography as _, TextSize, active_theme, colors_of,
};
use crate::view_model::keymap::commands;
use crate::view_model::settings::card::{CardList, CardMark, StatusCard};
use crate::view_model::settings::providers::names;
use crate::view_model::settings::scope::SettingsScope;
use crate::view_model::settings::{
    CLAUDE, ChoiceNote, ChoiceOption, ClientPreferences, GroupItem, OWN_VARIABLES, Page, PathValue,
    Row, RowControl, SOURCE_CONTROL_PROVIDERS, SectionId, SectionItem, SettingsChange,
    SettingsModel, ThemeOption, UPDATES, VERSION_CONTROL, Variables,
};
use crate::view_model::updates::Now;
use crate::view_model::{AgentKind, CommandOutcome, SubmissionId};
use oneiric_protocol::usage::WireProvider;

mod keymap;
mod scope;

use scope::READ_ONLY;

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

/// Git's and GitHub's cards' marks.
const GIT_ICON: &str = "icons/brand-git.svg";
const GITHUB_ICON: &str = "icons/brand-github.svg";
/// Oneiric's own.
const ONEIRIC_MARK: &str = "brand/mark.svg";

actions!(settings, [CloseSettings, FocusSearch]);

// Opens the settings window; the app binds it to `Ctrl+,` (`Cmd+,` on
// macOS) and handles it. It lives here so views can offer it (the sidebar
// footer's menu does).
actions!(oneiric, [OpenSettings]);

/// The key context of the settings window, for its bindings.
pub const KEY_CONTEXT: &str = "SettingsWindow";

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
const CHEVRON_RIGHT_ICON: &str = "icons/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icons/chevron-down.svg";
/// Where the sidebar has its chevrons, and the line under one.
const CHEVRON_COLUMN: Pixels = px(22.);
/// The theme cards' columns, and the height of the window each draws.
const THEME_COLUMNS: u16 = 3;
const THEME_PREVIEW_HEIGHT: Pixels = px(72.);
const SIDEBAR_WIDTH: Pixels = px(232.);
const CONTENT_WIDTH: Pixels = px(720.);

pub struct SettingsView {
    model: Entity<SettingsModel>,
    search: Entity<InputState>,
    section: SectionId,
    /// The heading on its page the user went to, selected in the sidebar in
    /// its place.
    group: Option<&'static str>,
    /// The sections whose headings the sidebar lists.
    expanded: HashSet<SectionId>,
    /// The cards the user opened or folded, by id; the others are as their
    /// list starts them.
    cards_open: HashMap<&'static str, bool>,
    focus: FocusHandle,
    /// The fields of the rows that take text, by what each is for
    /// ([`Self::sync_fields`]).
    fields: HashMap<FieldId, Field>,
    /// Whom the fields' values are for.
    fields_scope: SettingsScope,
    /// Where the page is scrolled to, and the heading to scroll it to as it
    /// is drawn next.
    scroll: ScrollHandle,
    go_to: Cell<Option<&'static str>>,
    /// What the Keymap page is in the middle of.
    editing: keymap::Editing,
    _subscriptions: Vec<Subscription>,
}

/// A part of a page, and its name if it is a heading.
type Part = (Option<&'static str>, AnyElement);

/// What a field on the page is for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum FieldId {
    /// The value of the row with this key.
    Row(String),
    /// The value of a variable of the row with this key.
    Variable(String, String),
    /// The name and the value of a variable to add to it.
    NewName(String),
    NewValue(String),
}

struct Field {
    input: Entity<InputState>,
    /// The value it was last given: another replaces what it holds, unless
    /// the user is typing there.
    given: String,
    _events: Subscription,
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
        let subscriptions = vec![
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
        let mut view = Self {
            model,
            search,
            fields: HashMap::new(),
            fields_scope: SettingsScope::default(),
            section: SectionId::default(),
            group: None,
            expanded: HashSet::new(),
            cards_open: HashMap::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            go_to: Cell::new(None),
            editing: keymap::Editing::default(),
            _subscriptions: subscriptions,
        };
        view.sync_fields(window, cx);
        view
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
        if self.section != id {
            self.scroll.set_offset(gpui::Point::default());
        }
        self.section = id;
        self.group = None;
        self.stop_editing(cx);
        self.set_query("", window, cx);
    }

    /// Show the page of section `id` from its heading `group` on.
    pub fn open_group(
        &mut self,
        id: SectionId,
        group: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select(id, window, cx);
        self.group = Some(group);
        self.expanded.insert(id);
        self.go_to.set(Some(group));
        if group == CLAUDE {
            self.cards_open.insert(names(WireProvider::Claude).1, true);
        }
    }

    /// List section `id`'s headings in the sidebar, or stop listing them.
    pub fn toggle_section(&mut self, id: SectionId, cx: &mut Context<Self>) {
        if self.expanded.remove(&id) {
            // One that is not listed cannot be the one selected.
            if self.section == id {
                self.group = None;
            }
        } else {
            self.expanded.insert(id);
        }
        cx.notify();
    }

    /// Open the card `id`, or fold it if it is `open`.
    fn toggle_card(&mut self, id: &'static str, open: bool, cx: &mut Context<Self>) {
        self.cards_open.insert(id, !open);
        cx.notify();
    }

    fn set_switch(&mut self, key: &str, on: bool, cx: &mut Context<Self>) {
        let current = client_preferences(cx);
        let change = self.model.update(cx, |model, cx| {
            cx.notify();
            model.set_switch(key, on, &current)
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

    /// Give every field on the page the value its row has, making those
    /// that are not there yet and dropping the rest.
    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scope = self.model.read(cx).scope();
        if self.fields_scope != scope {
            self.fields_scope = scope;
            // What is typed into one was meant for the scope it was in.
            let typing = |field: &Field| field.input.read(cx).focus_handle(cx).is_focused(window);
            if self.fields.values().any(typing) {
                window.focus(&self.focus, cx);
            }
            self.fields.clear();
        }
        let query = self.query(cx);
        let page = self
            .model
            .read(cx)
            .page(self.section, &query, client_preferences(cx));
        let mut wanted: Vec<(FieldId, String, String)> = Vec::new();
        for row in page.rows {
            match row.control {
                RowControl::Number(field) => {
                    let value = field.value.map(|value| value.to_string());
                    let value = value.unwrap_or_default();
                    wanted.push((FieldId::Row(row.key), value, String::new()));
                }
                RowControl::Text(field) => wanted.push((
                    FieldId::Row(row.key),
                    field.value.unwrap_or_default(),
                    field.placeholder,
                )),
                RowControl::Command(value) => {
                    let line = match value {
                        PathValue::Set(line) => line,
                        PathValue::Unset | PathValue::Unknown => String::new(),
                    };
                    wanted.push((FieldId::Row(row.key), line, NOT_SET.to_owned()));
                }
                RowControl::Variables(variables) => {
                    let key = row.key;
                    for (name, value) in variables.unwrap_or_default().own {
                        let id = FieldId::Variable(key.clone(), name);
                        wanted.push((id, value, String::new()));
                    }
                    let new = [
                        (FieldId::NewName(key.clone()), "Name"),
                        (FieldId::NewValue(key), "Value"),
                    ];
                    wanted.extend(new.map(|(id, hint)| (id, String::new(), hint.to_owned())));
                }
                _ => {}
            }
        }
        self.fields
            .retain(|id, _| wanted.iter().any(|(wanted, ..)| wanted == id));
        for (id, value, placeholder) in wanted {
            let Some(field) = self.fields.get_mut(&id) else {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value.clone())
                });
                let events = cx.subscribe_in(&input, window, {
                    let id = id.clone();
                    move |this, _, event: &InputEvent, window, cx| {
                        let done = matches!(event, InputEvent::PressEnter { .. })
                            // A variable is added when it is whole, not as
                            // its first field is left.
                            || (matches!(event, InputEvent::Blur)
                                && matches!(id, FieldId::Row(_) | FieldId::Variable(..)));
                        if done {
                            this.commit(&id, window, cx);
                        }
                    }
                });
                self.fields.insert(
                    id,
                    Field {
                        input,
                        given: value,
                        _events: events,
                    },
                );
                continue;
            };
            let typing = field.input.read(cx).focus_handle(cx).is_focused(window);
            if field.given != value && !typing {
                field.given.clone_from(&value);
                field
                    .input
                    .update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
    }

    fn typed(&self, id: &FieldId, cx: &App) -> String {
        self.fields
            .get(id)
            .map(|field| field.input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Send what field `id` holds. What cannot be taken goes back to what
    /// the setting is.
    fn commit(&mut self, id: &FieldId, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.typed(id, cx);
        let current = client_preferences(cx);
        let change = match id {
            FieldId::Row(key) => self.model.update(cx, |model, cx| {
                cx.notify();
                model.type_value(key, &typed, &current)
            }),
            FieldId::Variable(key, name) => self.model.update(cx, |model, cx| {
                cx.notify();
                model.set_variable(key, name, Some(&typed))
            }),
            FieldId::NewName(key) | FieldId::NewValue(key) => {
                return self.add_variable(&key.clone(), window, cx);
            }
        };
        match change {
            Some(change) => cx.emit(SettingsEvent::Change(change)),
            None => self.put_back(id, window, cx),
        }
    }

    /// Show the value the setting has in field `id` again.
    fn put_back(&mut self, id: &FieldId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.fields.get(id)
            && field.input.read(cx).value() != field.given.as_str()
        {
            let given = field.given.clone();
            field
                .input
                .update(cx, |input, cx| input.set_value(given, window, cx));
        }
    }

    fn add_variable(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let fields = [
            FieldId::NewName(key.to_owned()),
            FieldId::NewValue(key.to_owned()),
        ];
        let [name, value] = fields.each_ref().map(|id| self.typed(id, cx));
        let change = self.model.update(cx, |model, cx| {
            cx.notify();
            model.set_variable(key, &name, Some(&value))
        });
        if let Some(change) = change {
            for id in &fields {
                self.put_back(id, window, cx);
            }
            cx.emit(SettingsEvent::Change(change));
        }
    }

    fn remove_variable(&mut self, key: &str, name: &str, cx: &mut Context<Self>) {
        let change = self.model.update(cx, |model, cx| {
            cx.notify();
            model.set_variable(key, name, None)
        });
        if let Some(change) = change {
            cx.emit(SettingsEvent::Change(change));
        }
    }

    /// A group's heading within a section, as Zed's settings head theirs:
    /// small, muted, above its rows, and where the sidebar goes to.
    fn heading(label: &'static str, colors: &OneiricColors, cx: &App) -> Part {
        let heading = div()
            .h(ControlSize::Field.height())
            .mt_5()
            .mb_1()
            .flex()
            .items_center()
            .typography(TextSize::Meta, cx)
            .font_weight(HEADING_WEIGHT)
            .text_color(colors.text_muted)
            .child(label);
        (Some(label), heading.into_any_element())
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
        let scope = self.model.read(cx).scope();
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
            // The window may be gone by the time the dialog closes, or show
            // the settings for another project, which this is not for.
            let _ = this.update(cx, |this, cx| {
                if this.model.read(cx).scope() == scope {
                    this.choose(&key, &path, cx);
                }
            });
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

    /// Check for updates, or restart to update: what the General page's
    /// button says.
    fn update_oneiric(&mut self, cx: &mut Context<Self>) {
        let change = self.model.update(cx, |model, cx| {
            cx.notify();
            model.update()
        });
        if let Some(change) = change {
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
        let sections = model.sections((self.section, self.group), &self.expanded, query);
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
            .children(crate::keymap::label(commands::FIND_SETTING, cx).map(KeyCap::new));
        let items: Vec<AnyElement> = sections
            .into_iter()
            .flat_map(|item| {
                let (id, groups) = (item.id, item.groups.clone());
                let section = self.section_item(item, colors, cx);
                let groups = groups
                    .into_iter()
                    .map(|group| self.group_item(id, group, colors, cx))
                    .collect::<Vec<_>>();
                std::iter::once(section).chain(groups)
            })
            .collect();
        div()
            .w(SIDEBAR_WIDTH)
            .flex_none()
            .flex()
            .flex_col()
            .p_2()
            .bg(colors.background)
            .border_r_1()
            .border_color(colors.border)
            .child(search)
            .child(
                div()
                    .id("settings-sidebar")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(items),
            )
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

    /// A section, as Zed's settings list one: a chevron that lists its
    /// headings, and its name, which opens its page (and
    /// lists them too on a double click).
    fn section_item(
        &self,
        item: SectionItem,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = item.id;
        let selector = selector::settings_section(id.as_str());
        let chevron = {
            let (label, icon) = if item.expanded {
                (format!("Collapse {}", item.label), CHEVRON_DOWN_ICON)
            } else {
                (format!("Expand {}", item.label), CHEVRON_RIGHT_ICON)
            };
            IconButton::new(
                Tag::new(
                    selector::settings_section_toggle(id.as_str()),
                    Role::DisclosureTriangle,
                    label,
                ),
                Icon::empty().path(icon),
            )
            .control_size(ControlSize::Chip)
            .icon_size(IconSize::Small)
            .on_click(cx.listener(move |this, _, _, cx| {
                // Not a click on the section too.
                cx.stop_propagation();
                this.toggle_section(id, cx);
            }))
        };
        sidebar_line(selector.clone(), item.selected, colors, cx)
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.toggle_section(id, cx);
                    } else {
                        this.select(id, window, cx);
                    }
                }),
            )
            .child(
                div()
                    .w(CHEVRON_COLUMN)
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(chevron),
            )
            .child(div().flex_1().child(item.label))
            .when(item.has_problem, |row| row.child(dot(colors.error)))
            .tagged(Tag::new(selector, Role::Tab, item.label))
            .into_any_element()
    }

    /// A heading of section `id`'s page, listed under it beside a line that
    /// runs down from its chevron.
    fn group_item(
        &self,
        id: SectionId,
        item: GroupItem,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = item.label;
        let selector = selector::settings_group(label);
        sidebar_line(selector.clone(), item.selected, colors, cx)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_group(id, label, window, cx);
            }))
            .child(
                div()
                    .w(CHEVRON_COLUMN)
                    .h_full()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(div().w(px(1.)).h_full().bg(colors.border_variant)),
            )
            .child(label)
            .tagged(Tag::new(selector, Role::Link, label))
            .into_any_element()
    }

    fn content(&self, colors: &OneiricColors, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let now_ms = unix_now_ms();
        let now = Now {
            ms: now_ms,
            utc_offset_ms: utc_offset_ms(now_ms),
        };
        // The page below is drawn from it: nothing else needs to know.
        self.model.update(cx, |model, _| model.set_now(now));
        let model = self.model.read(cx);
        let Page {
            title,
            intro,
            note,
            problems,
            notice,
            providers,
            source_control,
            keymap_problems,
            changed_shortcuts,
            updates,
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
        let plain = |element: AnyElement| -> Part { (None, element) };
        let mut parts = vec![plain(header.into_any_element())];
        if let Some(note) = note {
            let shown = div()
                .pb_3()
                .typography(TextSize::Ui, cx)
                .text_color(colors.text_muted)
                .child(note)
                .tagged(Tag::new(selector::SETTINGS_PAGE_NOTE, Role::Status, note));
            parts.push(plain(shown.into_any_element()));
        }
        if !problems.is_empty() {
            parts.push(plain(problem_banner(
                "oneiricd could not use all of settings.json",
                selector::SETTINGS_PROBLEMS,
                &problems,
                colors,
                cx,
            )));
        }
        if !keymap_problems.is_empty() {
            parts.push(plain(problem_banner(
                "Some of keymap.json could not be used",
                selector::SETTINGS_KEYMAP_PROBLEMS,
                &keymap_problems,
                colors,
                cx,
            )));
        }
        if let Some(notice) = notice {
            let shown = div()
                .pb_2()
                .typography(TextSize::Ui, cx)
                .text_color(colors.error)
                .child(notice.clone())
                .tagged(Tag::new(selector::SETTINGS_NOTICE, Role::Status, notice));
            parts.push(plain(shown.into_any_element()));
        }
        if changed_shortcuts > 0 {
            parts.push(plain(self.reset_all(changed_shortcuts, colors, cx)));
        }
        // Without cards to be in, their settings show as any other.
        let cards: Vec<&'static str> = providers
            .iter()
            .chain(&updates)
            .chain(
                source_control
                    .iter()
                    .flat_map(|found| [&found.version_control, &found.providers]),
            )
            .flat_map(|list| match list {
                CardList::Cards(cards) => cards.as_slice(),
                CardList::Placeholder(_) => &[],
            })
            .map(|card| card.id)
            .collect();
        let (mut in_cards, rows): (Vec<Row>, Vec<Row>) = rows
            .into_iter()
            .partition(|row| row.card.is_some_and(|card| cards.contains(&card)));
        if let Some(list) = providers {
            parts.extend(self.cards(
                list,
                &mut in_cards,
                selector::SETTINGS_PROVIDERS,
                colors,
                cx,
            ));
        }
        if let Some(list) = updates {
            parts.push(Self::heading(UPDATES, colors, cx));
            parts.extend(self.cards(list, &mut in_cards, selector::SETTINGS_UPDATES, colors, cx));
        }
        for row in rows {
            parts.extend(row.group.map(|group| Self::heading(group, colors, cx)));
            parts.push(plain(self.row(row, colors, cx)));
        }
        if let Some(found) = source_control {
            let lists = [
                (
                    VERSION_CONTROL,
                    found.version_control,
                    selector::SETTINGS_VERSION_CONTROL,
                ),
                (
                    SOURCE_CONTROL_PROVIDERS,
                    found.providers,
                    selector::SETTINGS_SOURCE_CONTROL_PROVIDERS,
                ),
            ];
            for (heading, list, placeholder) in lists {
                parts.push(Self::heading(heading, colors, cx));
                parts.extend(self.cards(list, &mut in_cards, placeholder, colors, cx));
            }
        }
        if let Some(group) = self.go_to.take()
            && let Some(index) = parts.iter().position(|(label, _)| *label == Some(group))
        {
            self.scroll.scroll_to_top_of_item(index);
        }
        // Each a child of what scrolls, which goes to one by its index.
        let parts = parts
            .into_iter()
            .map(|(_, part)| div().w_full().max_w(CONTENT_WIDTH).flex_none().child(part));
        div()
            .id("settings-content")
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .px_8()
            .pt_5()
            .pb_8()
            .children(parts)
            .into_any_element()
    }

    /// A list of cards, each with its own of `rows`, or why there is none
    /// (tagged `placeholder`). A card is a place the sidebar can go to, by
    /// its name.
    fn cards(
        &self,
        list: CardList,
        rows: &mut Vec<Row>,
        placeholder: &'static str,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> Vec<Part> {
        let starts_open = list.starts_open();
        match list {
            CardList::Cards(cards) => cards
                .into_iter()
                .map(|card| {
                    let (own, others) = std::mem::take(rows)
                        .into_iter()
                        .partition(|row| row.card == Some(card.id));
                    *rows = others;
                    let open = self.cards_open.get(card.id).copied();
                    let open = open.unwrap_or(starts_open);
                    let name = card.name;
                    (Some(name), self.status_card(card, open, own, colors, cx))
                })
                .collect(),
            CardList::Placeholder(why) => {
                vec![(None, cards_placeholder(why, placeholder, colors, cx))]
            }
        }
    }

    /// A program's setup, a provider's or git's or GitHub's, all drawn
    /// alike: its mark, name and where it stands, with Check again; while
    /// `open`, the lines under it, as the model words them, and `rows`, the
    /// settings that go with it. A click on its header opens or folds it.
    fn status_card(
        &self,
        card: StatusCard,
        open: bool,
        rows: Vec<Row>,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = card.id;
        let (status, check) = match card.mark {
            CardMark::Provider(_) => (
                selector::settings_provider(card.id),
                selector::settings_provider_check(card.id),
            ),
            CardMark::Git | CardMark::Github => (
                selector::settings_source_control(card.id),
                selector::settings_source_control_check(card.id),
            ),
            CardMark::Oneiric => (
                selector::SETTINGS_UPDATE.to_owned(),
                selector::SETTINGS_UPDATE_BUTTON.to_owned(),
            ),
        };
        let mark = card.mark;
        let check = tinted_button(
            check,
            card.check_label,
            card.can_check,
            cx.listener(move |this, _, _, cx| {
                // Not a click on the header too.
                cx.stop_propagation();
                match mark {
                    CardMark::Provider(_) => this.check_providers(cx),
                    CardMark::Git | CardMark::Github => this.refresh_source_control(cx),
                    CardMark::Oneiric => this.update_oneiric(cx),
                }
            }),
            colors,
            cx,
        );
        let icon = |path: &'static str| {
            svg()
                .flex_none()
                .path(path)
                .size(IconSize::Small.px())
                .text_color(colors.text)
                .into_any_element()
        };
        let mark = match card.mark {
            CardMark::Provider(WireProvider::Claude) => {
                AgentMark::new(AgentKind::ClaudeCode).into_any_element()
            }
            CardMark::Git => icon(GIT_ICON),
            CardMark::Github => icon(GITHUB_ICON),
            CardMark::Oneiric => icon(ONEIRIC_MARK),
        };
        let tone = card
            .tone
            .map_or(colors.text_muted, |tone| colors.tone(tone));
        let (verb, chevron) = if open {
            ("Collapse", CHEVRON_DOWN_ICON)
        } else {
            ("Expand", CHEVRON_RIGHT_ICON)
        };
        let toggle = selector::settings_card_toggle(id);
        let header = div()
            .id(SharedString::from(toggle.clone()))
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .cursor_pointer()
            .hover(|style| style.bg(colors.ghost_element_hover))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_card(id, open, cx)))
            .child(
                svg()
                    .flex_none()
                    .path(chevron)
                    .size(IconSize::XSmall.px())
                    .text_color(colors.text_muted),
            )
            .child(mark)
            .child(div().typography(TextSize::Ui, cx).child(card.name))
            .child(dot(tone))
            .child(
                div()
                    .typography(TextSize::Ui, cx)
                    .text_color(tone)
                    .child(card.headline.clone())
                    .tagged(Tag::new(
                        status,
                        Role::Status,
                        format!("{}: {}", card.name, card.headline),
                    )),
            )
            .child(div().flex_1())
            .child(check)
            .tagged(Tag::new(
                toggle,
                Role::DisclosureTriangle,
                format!("{verb} {}", card.name),
            ));
        let body = open.then(|| {
            let lines: Vec<AnyElement> = card
                .details
                .into_iter()
                .map(|line| {
                    let tone = line.tone.map(|tone| colors.tone(tone));
                    div()
                        .typography(TextSize::Meta, cx)
                        .text_color(tone.unwrap_or(colors.text_muted))
                        .child(line.text)
                        .into_any_element()
                })
                .collect();
            let rows: Vec<AnyElement> = rows
                .into_iter()
                .map(|row| self.row(row, colors, cx))
                .collect();
            div()
                .px_4()
                .border_t_1()
                .border_color(colors.border)
                .child(div().flex().flex_col().gap(px(2.)).py_3().children(lines))
                .children(rows)
        });
        div()
            .mb_2()
            .flex()
            .flex_col()
            .rounded(Radius::Block.px())
            .border_1()
            .border_color(colors.border)
            .overflow_hidden()
            .child(header)
            .children(body)
            .into_any_element()
    }

    /// A row: its text and Reset, and its control: a choice beside them,
    /// or the theme cards under them, across the row.
    fn row(&self, row: Row, colors: &OneiricColors, cx: &mut Context<Self>) -> AnyElement {
        let read_only = self.model.read(cx).is_for_every_project(&row.key);
        let reach = self.reach(&row, colors, cx);
        let (beside, below) = match &row.control {
            RowControl::Keys(bindings) => return self.shortcut_row(&row, bindings, colors, cx),
            RowControl::Theme(options) => (
                None,
                Some(self.themes(&row.key, options, row.enabled, colors, cx)),
            ),
            RowControl::Path(value) => (
                Some(self.path(&row.key, value, row.enabled, colors, cx)),
                None,
            ),
            RowControl::Switch(on) => (
                Some(self.switch(&row.key, &row.title, *on, row.enabled, cx)),
                None,
            ),
            RowControl::Menu(options) => {
                (Some(self.menu(&row.key, options, row.enabled, cx)), None)
            }
            RowControl::Number(field) => (
                Some(self.field(
                    &FieldId::Row(row.key.clone()),
                    &row.title,
                    NUMBER_WIDTH,
                    Some(&field.unit),
                    row.enabled,
                    colors,
                    cx,
                )),
                None,
            ),
            RowControl::Text(_) => (
                Some(self.field(
                    &FieldId::Row(row.key.clone()),
                    &row.title,
                    TEXT_WIDTH,
                    None,
                    row.enabled,
                    colors,
                    cx,
                )),
                None,
            ),
            RowControl::Variables(variables) => (
                None,
                Some(self.variables(
                    &row.key,
                    variables.clone().unwrap_or_default(),
                    row.enabled,
                    colors,
                    cx,
                )),
            ),
            RowControl::Command(_) => (None, Some(self.command_field(&row, colors, cx))),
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
            .when(read_only, |controls| controls.opacity(READ_ONLY))
            // Shown while it is not at its default, so the row does not jump
            // while a write is on its way; it acts only when a change can be
            // sent.
            .when(row.modified, |controls| {
                controls.child(self.reset_button(&row.key, row.enabled, colors, cx))
            })
            .children(beside);
        let line = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_6()
            .gap_y(px(10.))
            .py_3p5()
            .border_t_1()
            .map(|line| {
                // As Zed draws what belongs to the choice over it.
                if row.under {
                    line.px_4()
                        .border_dashed()
                        .border_color(colors.border_variant)
                        .bg(colors.element_background.opacity(0.4))
                } else {
                    line.border_color(colors.border)
                }
            })
            .child(about(&row, reach, colors, cx))
            .child(controls)
            .when_some(below, |line, below| {
                let below = div().w_full().child(below);
                line.child(below.when(read_only, |below| below.opacity(READ_ONLY)))
            });
        line.into_any_element()
    }

    /// One of a few, chosen from a menu.
    fn menu(
        &self,
        key: &str,
        options: &[ChoiceOption],
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = options
            .iter()
            .find(|option| option.selected)
            .map_or_else(String::new, |option| option.label.clone());
        let trigger = MenuTrigger::new(
            Tag::new(selector::settings_menu(key), Role::ComboBox, label),
            TriggerFace::Picker,
        );
        if !enabled {
            return trigger.into_any_element();
        }
        let view = cx.entity().downgrade();
        let (key, options) = (key.to_owned(), options.to_vec());
        trigger
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                options.iter().fold(menu, |menu, option| {
                    let (view, key) = (view.clone(), key.clone());
                    let value = option.value.clone();
                    menu.item(
                        PopupMenuItem::new(option.label.clone())
                            .checked(option.selected)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| this.choose(&key, &value, cx));
                            }),
                    )
                })
            })
            .into_any_element()
    }

    /// The field `id` in a well, with what it counts after it.
    #[expect(clippy::too_many_arguments, reason = "how one control is drawn")]
    fn field(
        &self,
        id: &FieldId,
        title: &str,
        width: impl Into<gpui::Length> + Clone,
        unit: Option<&str>,
        enabled: bool,
        colors: &OneiricColors,
        cx: &App,
    ) -> AnyElement {
        let Some(field) = self.fields.get(id) else {
            return div().into_any_element();
        };
        let selector = match id {
            FieldId::Row(key) => selector::settings_field(key),
            FieldId::Variable(key, name) => selector::settings_field(&format!("{key}.{name}")),
            FieldId::NewName(key) => selector::settings_field(&format!("{key}+name")),
            FieldId::NewValue(key) => selector::settings_field(&format!("{key}+value")),
        };
        div()
            .w(width)
            .h(ControlSize::Field.height())
            .pl_1()
            .pr_2()
            .flex()
            .items_center()
            .rounded(Radius::Control.px())
            .bg(colors.window_background)
            .border_1()
            .border_color(colors.border_variant)
            .child(
                Input::new(&field.input)
                    .appearance(false)
                    .with_size(gpui_component::Size::XSmall)
                    .disabled(!enabled)
                    .tagged(Tag::new(selector, Role::TextInput, title.to_owned()))
                    .flex_1()
                    .min_w_0(),
            )
            .children(unit.filter(|unit| !unit.is_empty()).map(|unit| {
                div()
                    .flex_none()
                    .typography(TextSize::Meta, cx)
                    .text_color(colors.text_muted)
                    .child(unit.to_owned())
            }))
            .into_any_element()
    }

    /// Names with values (board 5): the user's (or the project's own, with
    /// the user's it has besides), each to change or remove, a line to add
    /// one, and those oneiricd sets.
    fn variables(
        &self,
        key: &str,
        variables: Variables,
        enabled: bool,
        colors: &OneiricColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let line = || {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_2p5()
                .py_1()
                .border_t_1()
                .border_color(colors.border)
        };
        let name = |name: String| {
            div()
                .w(NAME_WIDTH)
                .flex_none()
                .truncate()
                .typography(TextSize::CodeSmall, cx)
                .child(name)
        };
        let titles = div()
            .flex()
            .gap_2()
            .px_2p5()
            .py_1()
            .typography(TextSize::Meta, cx)
            .text_color(colors.text_muted)
            .child(div().w(NAME_WIDTH).flex_none().child("Name"))
            .child("Value");
        let own: Vec<AnyElement> = variables
            .own
            .iter()
            .map(|(variable, _)| {
                let id = FieldId::Variable(key.to_owned(), variable.clone());
                let (key, removed) = (key.to_owned(), variable.clone());
                let remove = IconButton::new(
                    Tag::new(
                        selector::settings_remove(&format!("{key}.{variable}")),
                        Role::Button,
                        format!("Remove {variable}"),
                    ),
                    Icon::empty().path("icons/x.svg"),
                )
                .icon_size(IconSize::XSmall)
                .disabled(!enabled)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.remove_variable(&key, &removed, cx);
                }));
                line()
                    .child(name(variable.clone()))
                    .child(self.field(&id, variable, VALUE_WIDTH, None, enabled, colors, cx))
                    .child(div().flex_1())
                    .child(remove)
                    .into_any_element()
            })
            .collect();
        let (new_name, new_value) = (
            FieldId::NewName(key.to_owned()),
            FieldId::NewValue(key.to_owned()),
        );
        let add_to = key.to_owned();
        let add = line()
            .child(self.field(&new_name, "Name", NAME_WIDTH, None, enabled, colors, cx))
            .child(self.field(&new_value, "Value", VALUE_WIDTH, None, enabled, colors, cx))
            .child(div().flex_1())
            .child(tinted_button(
                selector::settings_add(key),
                "Add variable",
                enabled,
                cx.listener(move |this, _, window, cx| this.add_variable(&add_to, window, cx)),
                colors,
                cx,
            ));
        let heading = |text: &'static str| {
            line()
                .bg(colors.window_background)
                .typography(TextSize::Meta, cx)
                .text_color(colors.text_muted)
                .child(text)
        };
        let inherited: Vec<_> = variables
            .inherited
            .into_iter()
            .map(|(variable, value)| {
                line()
                    .text_color(colors.text_muted)
                    .child(name(variable))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .typography(TextSize::CodeSmall, cx)
                            .child(value),
                    )
            })
            .collect();
        let set_by_us = OWN_VARIABLES.iter().map(|(variable, about)| {
            line()
                .text_color(colors.text_muted)
                .child(name((*variable).to_owned()))
                .child(div().typography(TextSize::Meta, cx).child(*about))
        });
        div()
            .rounded(Radius::Block.px())
            .border_1()
            .border_color(colors.border_variant)
            .overflow_hidden()
            .child(titles)
            .children(own)
            .child(add)
            .when(!inherited.is_empty(), |list| {
                list.child(heading("Set by you for every project"))
                    .children(inherited)
            })
            .child(heading("Set by oneiricd in every terminal and script"))
            .children(set_by_us)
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
    fn command_field(&self, row: &Row, colors: &OneiricColors, cx: &App) -> AnyElement {
        let id = FieldId::Row(row.key.clone());
        let whole = gpui::relative(1.);
        div()
            .typography(TextSize::CodeSmall, cx)
            .text_color(colors.text)
            .child(self.field(&id, &row.title, whole, None, row.enabled, colors, cx))
            .into_any_element()
    }

    /// A card per theme, each drawing a small window in its own colours.
    fn themes(
        &self,
        key: &str,
        options: &[ThemeOption],
        enabled: bool,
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
                        } else if !enabled {
                            card.border_color(colors.border_variant)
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
}

/// The least a row's text is before its control goes under it.
const ABOUT_MIN_WIDTH: Pixels = px(260.);

/// What the value of the row at `key` means.
fn choice_note(key: &str, note: ChoiceNote, colors: &OneiricColors, cx: &App) -> impl IntoElement {
    div()
        .typography(TextSize::Meta, cx)
        .text_color(if note.danger {
            colors.warning
        } else {
            colors.text_secondary
        })
        .child(note.text.clone())
        .tagged(Tag::new(
            selector::settings_note(key),
            Role::Status,
            note.text,
        ))
}

/// A row's text: its section (in search results), its title with where it
/// applies and whether it is modified, what it does, what outranks it,
/// which projects it reaches (`reach`), and its key.
fn about(
    row: &Row,
    reach: Option<AnyElement>,
    colors: &OneiricColors,
    cx: &App,
) -> impl IntoElement {
    let name = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(div().typography(TextSize::Ui, cx).child(row.title.clone()))
        .when_some(row.chip, |name, label| name.child(chip(label, colors, cx)))
        .when(row.modified, |name| name.child(dot(colors.accent)));
    div()
        .flex_1()
        .min_w(ABOUT_MIN_WIDTH)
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
        .when(!row.description.is_empty(), |about| {
            about.child(
                div()
                    .typography(TextSize::Ui, cx)
                    .text_color(colors.text_muted)
                    .child(row.description.clone()),
            )
        })
        .when_some(row.note.clone(), |about, note| {
            about.child(choice_note(&row.key, note, colors, cx))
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
        .children(reach)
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
        terminal: preferences(cx),
        title_bar: preferences(cx),
        git_panel: preferences(cx),
        notifications: preferences(cx),
        keymap: crate::keymap::current(cx),
    }
}

/// Why a list of cards is empty, as Zed draws an empty panel: one muted
/// line, centred, tagged `selector`.
fn cards_placeholder(
    why: &'static str,
    selector: &'static str,
    colors: &OneiricColors,
    cx: &App,
) -> AnyElement {
    div()
        .flex()
        .justify_center()
        .py_6()
        .border_t_1()
        .border_color(colors.border)
        .typography(TextSize::Ui, cx)
        .text_color(colors.text_muted)
        .child(why)
        .tagged(Tag::new(selector, Role::Status, why))
        .into_any_element()
}

/// A line of the sidebar, a section's or a heading's.
fn sidebar_line(
    selector: String,
    selected: bool,
    colors: &OneiricColors,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let hover = colors.ghost_element_hover;
    div()
        .id(SharedString::from(selector))
        .h(RowHeight::Menu.height())
        .flex_none()
        .flex()
        .items_center()
        .gap_1p5()
        .pl_0p5()
        .pr_2()
        .rounded(Radius::Control.px())
        .typography(TextSize::Ui, cx)
        .cursor_pointer()
        .map(|row| {
            if selected {
                row.bg(colors.element_selected).text_color(colors.text)
            } else {
                row.text_color(colors.text_secondary)
                    .hover(move |style| style.bg(hover))
            }
        })
}

/// The widest a path well grows before it truncates.
const PATH_WELL_WIDTH: Pixels = px(240.);

/// A field's width, for a number, words, and a variable's name and value.
const NUMBER_WIDTH: Pixels = px(112.);
const TEXT_WIDTH: Pixels = px(220.);
const NAME_WIDTH: Pixels = px(200.);
const VALUE_WIDTH: Pixels = px(300.);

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

/// What of a file could not be used, tagged `selector`.
fn problem_banner(
    headline: &'static str,
    selector: &'static str,
    problems: &[String],
    colors: &OneiricColors,
    cx: &App,
) -> AnyElement {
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
        .child(div().text_color(colors.error).child(headline))
        .children(problems.iter().map(|problem| {
            div()
                .text_color(colors.text_secondary)
                .child(problem.clone())
        }))
        .tagged(Tag::new(selector, Role::Status, summary))
        .into_any_element()
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_fields(window, cx);
        let colors = cx.colors().clone();
        let query = self.query(cx);
        let title_bar = self.title_bar(&colors, cx).into_any_element();
        let sidebar = self.sidebar(&colors, &query, cx);
        let scope_bar = self.scope_bar(&colors, cx);
        let content = self.content(&colors, &query, cx);
        div()
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|_, _: &CloseSettings, _, cx| cx.emit(SettingsEvent::Close)))
            .on_action(cx.listener(Self::focus_search))
            .size_full()
            .flex()
            .flex_col()
            // The page on base, the sidebar on mantle: Zed's editor and
            // panel surfaces.
            .bg(colors.surface_raised)
            .text_color(colors.text)
            .typography(TextSize::Ui, cx)
            .child(title_bar)
            .child(
                div().flex_1().min_h_0().flex().child(sidebar).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(scope_bar)
                        .child(content),
                ),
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
