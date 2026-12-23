//! The terminal panel (canvas boards 1 to 4, ADR 0027): the selected
//! thread's terminals in tabs under its conversation, the
//! commands its agent ran in a tab of their own, the project's scripts
//! behind Run, and a terminal thread's own terminal in the conversation's
//! place.
//!
//! What shows is [`TerminalsModel`]'s; each terminal is drawn by a
//! [`TerminalView`] kept here while the daemon lists it.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, Pixels, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, actions, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::Icon;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::dialog::DialogFooter;
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_component::{Sizable as _, WindowExt as _};
use oneiric_protocol::ThreadId;
use oneiric_protocol::terminal::{
    TerminalId, WireBlock, WireLocatedFile, WireOpenTerminal, WireScript, WireTerminal,
};

use super::{WorkspaceEvent, WorkspaceView};
use crate::components::{
    ActionButton, AgentMark, Dot, EmptyState, IconButton, MenuTrigger, TriggerFace,
};
use crate::elements::{Accessible as _, Tag, selector};
use crate::terminal::{self, GridSize, Target, TerminalEvent, TerminalView};
use crate::theme::{
    ActiveColors as _, BarHeight, Color, ControlSize, HEADING_WEIGHT, IconSize, Radius,
    StyledTypography as _, TextSize,
};
use crate::view_model::terminal_preferences::Bell;
use crate::view_model::terminals::{
    ClosePrompt, PaneHeader, Tab, TabId, TabMark, TerminalReply, TerminalRequest, typed_path,
};
use crate::view_model::{AgentKind, RightTab, TerminalFixture, Tone};

actions!(
    terminal_panel,
    [
        /// Show or hide the selected thread's terminal panel. Bound to
        /// Ctrl+`, as in Zed.
        ToggleTerminal,
        /// Open another terminal in a tab of its own.
        NewTerminal,
        /// Open another beside the one keys go to.
        SplitTerminal,
        /// Close the terminal keys go to.
        CloseTerminal,
        NextTerminalTab,
        PreviousTerminalTab,
    ]
);

pub(super) const TOGGLE_LABEL: &str = "Toggle terminal";
pub(super) const NEW_LABEL: &str = "New terminal";
const SPLIT_LABEL: &str = "Split";
const EXPAND_LABEL: &str = "Full screen";
const COLLAPSE_LABEL: &str = "Exit full screen";
const RUN_LABEL: &str = "Run";
const EDIT_SCRIPTS_LABEL: &str = "Edit scripts…";
const NO_SCRIPTS: &str = "No scripts yet";
const RUN_AGAIN_LABEL: &str = "Re-run";
const TAKE_OVER_LABEL: &str = "Open as my terminal";
const PREVIEW_LABEL: &str = "Open preview";
const EMPTY: &str = "No terminal in this thread yet";
const CLOSE_LABEL: &str = "Close";
const CANCEL_LABEL: &str = "Cancel";
/// The key context of the panel.
const PANEL_CONTEXT: &str = "TerminalPanel";

const SPLIT_ICON: &str = "icons/columns-2.svg";

/// The line over a terminal in a split, and over the agent's commands.
const HEADER_HEIGHT: Pixels = px(28.);
/// How tall the panel is until the user drags it.
const PANEL_HEIGHT: Pixels = px(320.);
const LEAST: Pixels = px(120.);
const MOST: Pixels = px(3000.);
const DIALOG_WIDTH: Pixels = px(400.);
const MENU_WIDTH: Pixels = px(300.);

/// The panel's keys. The workspace's own step aside in a terminal
/// ([`terminal::KEY_CONTEXT`]); these are the ones that do not.
pub(super) fn key_bindings() -> Vec<KeyBinding> {
    let panel = Some(PANEL_CONTEXT);
    let mut bindings = vec![
        KeyBinding::new("ctrl-`", ToggleTerminal, Some(super::KEY_CONTEXT)),
        KeyBinding::new("ctrl-shift-`", NewTerminal, Some(super::KEY_CONTEXT)),
        KeyBinding::new("ctrl-pagedown", NextTerminalTab, panel),
        KeyBinding::new("ctrl-pageup", PreviousTerminalTab, panel),
    ];
    if cfg!(target_os = "macos") {
        bindings.extend([
            KeyBinding::new("cmd-d", SplitTerminal, panel),
            KeyBinding::new("cmd-w", CloseTerminal, panel),
            KeyBinding::new("cmd-t", NewTerminal, panel),
        ]);
    } else {
        bindings.extend([
            KeyBinding::new("ctrl-shift-5", SplitTerminal, panel),
            KeyBinding::new("ctrl-shift-w", CloseTerminal, panel),
        ]);
    }
    bindings
}

/// A terminal's view, and what listens to it.
struct Shown {
    id: TerminalId,
    view: Entity<TerminalView>,
    _events: Subscription,
}

/// The views of the followed thread's terminals.
#[derive(Default)]
pub(super) struct TerminalViews {
    /// The thread they are of.
    thread: Option<ThreadId>,
    shown: Vec<Shown>,
    /// What shows the agent's commands, once its tab has been open.
    agent: Option<(Entity<TerminalView>, Subscription)>,
    /// The terminal to give the keyboard to once it is listed.
    focus: Option<TerminalId>,
    /// Closed, and still listed: what takes their place gets the keyboard
    /// once they are not.
    closing: Vec<TerminalId>,
    /// The panel of this thread was opened by the user, who types into what
    /// it shows once that is listed.
    opened: Option<ThreadId>,
    /// Where the tabs are scrolled to, and the one last brought into view.
    tabs: ScrollHandle,
    tab_shown: Option<TabId>,
}

impl TerminalViews {
    pub(super) fn view(&self, id: TerminalId) -> Option<&Entity<TerminalView>> {
        let shown = self.shown.iter().find(|shown| shown.id == id)?;
        Some(&shown.view)
    }
}

impl WorkspaceView {
    /// Follow the selected thread's terminals while they can be seen; the
    /// thread to ask the daemon to follow, or `None` when nothing changed.
    pub fn follow_terminals(&mut self, cx: &mut Context<Self>) -> Option<Option<ThreadId>> {
        let followed = self.model.follow_terminals()?;
        self.terminal_views = TerminalViews {
            thread: followed,
            opened: self
                .terminal_views
                .opened
                .filter(|id| Some(*id) == followed),
            ..TerminalViews::default()
        };
        self.model.sync_agent_commands();
        cx.notify();
        Some(followed)
    }

    // What the daemon sends.

    /// The followed thread's terminals are these.
    pub fn terminals(
        &mut self,
        thread_id: ThreadId,
        terminals: Vec<WireTerminal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.terminal_views.thread != Some(thread_id) {
            return;
        }
        self.terminal_views
            .shown
            .retain(|shown| terminals.iter().any(|t| t.terminal_id == shown.id));
        for terminal in &terminals {
            let id = terminal.terminal_id;
            if self.terminal_views.view(id).is_some() {
                continue;
            }
            // A terminal thread has no agent to send output to but the
            // program itself.
            let quotes = self.model.can_message(thread_id);
            let view = cx.new(|cx| TerminalView::new(quotes, window, cx));
            let events = cx.subscribe_in(&view, window, move |this, _, event, window, cx| {
                this.terminal_event(id, event, window, cx);
            });
            self.terminal_views.shown.push(Shown {
                id,
                view,
                _events: events,
            });
        }
        let new = !self.model.terminals().listed();
        let first = self.model.terminals_mut().list(thread_id, terminals);
        // A terminal thread is typed into, so it gets the keyboard as it is
        // shown, unless the user is typing elsewhere by now.
        let agent = self.model.terminals().agent_terminal();
        if new && self.focus.is_focused(window) {
            self.terminal_views.focus = agent.map(|terminal| terminal.terminal_id);
        }
        self.focus_terminal(window, cx);
        // The first one gets the keyboard as it opens, if there was none.
        if self.terminal_views.opened.take().is_some() && first.is_none() {
            self.focus_panel(window, cx);
        }
        self.focus_after_closing(window, cx);
        self.request_terminal(first, cx);
        cx.notify();
    }

    /// Terminal `id` shows `text`, drawn for a grid of `size` that keeps
    /// `scrollback` lines.
    pub fn terminal_screen(
        &mut self,
        id: TerminalId,
        size: GridSize,
        scrollback: usize,
        text: &str,
        blocks: Vec<WireBlock>,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.terminal_views.view(id) {
            view.update(cx, |view, cx| view.show(size, scrollback, text, blocks, cx));
        }
    }

    /// Terminal `id` wrote `text`.
    pub fn terminal_output(
        &mut self,
        id: TerminalId,
        text: &str,
        blocks: Vec<WireBlock>,
        bell: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.terminal_views.view(id) {
            view.update(cx, |view, cx| view.write(text, blocks, window, cx));
        }
        if bell && terminal::preferences(cx).bell == Bell::System {
            window.play_system_bell();
        }
    }

    /// What a request about `thread_id`'s terminals came to.
    pub fn terminal_reply(
        &mut self,
        thread_id: ThreadId,
        reply: Result<TerminalReply, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match reply {
            Ok(TerminalReply::Opened(id)) => {
                self.model.terminals_mut().opened(thread_id, id);
                self.terminal_views.focus = Some(id);
                self.focus_terminal(window, cx);
            }
            // With its own app: an editor for JSON, usually.
            Ok(TerminalReply::ScriptsFile(path)) => cx.open_with_system(&PathBuf::from(path)),
            // One that is not there was only text that looked like it.
            Ok(TerminalReply::Located(None)) => {}
            Ok(TerminalReply::Located(Some(file))) => self.show_file(thread_id, &file, cx),
            // The user looks at others now: nothing was closed, or nothing
            // here has to change.
            Ok(TerminalReply::Closed { .. }) if self.terminal_views.thread != Some(thread_id) => {}
            Ok(TerminalReply::Closed {
                terminal_ids,
                running,
            }) => {
                let terminals = self.model.terminals();
                let prompt = running.iter().find_map(|id| terminals.close_prompt(*id));
                if running.is_empty() {
                    self.closed(&terminal_ids, window, cx);
                } else if let Some(prompt) = prompt
                    && !window.has_active_dialog(cx)
                {
                    self.confirm_close(prompt, terminal_ids, window, cx);
                }
            }
            Err(why) => self.model.terminals_mut().refused(thread_id, why),
        }
        cx.notify();
    }

    pub fn scripts(
        &mut self,
        thread_id: ThreadId,
        scripts: Vec<WireScript>,
        problem: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.model
            .terminals_mut()
            .show_scripts(thread_id, scripts, problem);
        cx.notify();
    }

    /// The conversation changed: so may the commands in it.
    pub(super) fn sync_agent_terminal(&mut self, cx: &mut Context<Self>) {
        let selected = self.selected_agent_command(cx);
        let terminals = self.model.terminals();
        let latest = terminals.agent_commands().last().map(|last| &last.id);
        // The latest one stays selected as others come, as long as the user
        // selects no other.
        let follows = selected.is_none() || selected.as_ref() == latest;
        if !self.model.sync_agent_commands() {
            return;
        }
        let terminals = self.model.terminals();
        let kept = selected
            .filter(|_| !follows)
            .and_then(|id| terminals.agent_block(&id));
        self.show_agent_commands(kept, cx);
    }

    /// The agent's id for the command of its that is selected.
    fn selected_agent_command(&self, cx: &gpui::App) -> Option<String> {
        let (view, _) = self.terminal_views.agent.as_ref()?;
        let block = view.read(cx).selected_block()?;
        let command = self.model.terminals().agent_command(block)?;
        Some(command.id.clone())
    }

    /// Show `fixture`, as if the daemon had sent it (for the gallery and
    /// tests).
    pub fn show_terminal_fixture(
        &mut self,
        fixture: TerminalFixture,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread_id) = fixture.thread_id else {
            return;
        };
        self.follow_terminals(cx);
        self.terminals(thread_id, fixture.terminals, window, cx);
        let size = GridSize {
            columns: 80,
            lines: 24,
        };
        for (id, text, blocks) in fixture.screens {
            self.terminal_screen(id, size, 10_000, &text, blocks, cx);
        }
        self.scripts(thread_id, fixture.scripts, None, cx);
    }

    /// Terminal `id` as it is drawn, for tests and automation.
    pub fn terminal_view(&self, id: TerminalId) -> Option<&Entity<TerminalView>> {
        self.terminal_views.view(id)
    }

    // What the user does.

    fn request_terminal(&mut self, request: Option<TerminalRequest>, cx: &mut Context<Self>) {
        if let Some(request) = request {
            cx.emit(WorkspaceEvent::Terminal(request));
        }
    }

    /// Give the keyboard to the terminal that just opened, once there is a
    /// view of it.
    fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.terminal_views.focus else {
            return;
        };
        if let Some(view) = self.terminal_views.view(id) {
            let focus = view.focus_handle(cx);
            window.focus(&focus, cx);
            self.terminal_views.focus = None;
        }
    }

    /// Focus what the panel shows: the terminal last used in its tab.
    fn focus_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let preferences = terminal::preferences(cx);
        let view = match self.model.terminals().active(&preferences) {
            Some(TabId::Agent) => self.terminal_views.agent.as_ref().map(|(view, _)| view),
            _ => self
                .model
                .terminals()
                .focused(&preferences)
                .and_then(|id| self.terminal_views.view(id)),
        };
        if let Some(view) = view {
            let focus = view.focus_handle(cx);
            window.focus(&focus, cx);
        }
    }

    pub(super) fn toggle_terminal(
        &mut self,
        _: &ToggleTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread_id) = self.model.selected_thread() else {
            return;
        };
        let request = self.model.terminals_mut().toggle(thread_id);
        self.request_terminal(request, cx);
        if self.model.terminals().is_open(thread_id) {
            cx.emit(WorkspaceEvent::Terminal(TerminalRequest::ReadScripts(
                thread_id,
            )));
            if self.model.terminals().listed() {
                self.focus_panel(window, cx);
            } else {
                // What it shows gets the keyboard when it is there.
                self.terminal_views.opened = Some(thread_id);
            }
        } else {
            self.terminal_views.opened = None;
            // Its terminal is gone from the window: back to the workspace,
            // so the app's keys work.
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Open a terminal for `what` in the selected thread, showing the
    /// panel.
    fn open_terminal(
        &mut self,
        what: WireOpenTerminal,
        beside: Option<TerminalId>,
        cx: &mut Context<Self>,
    ) {
        let Some(thread_id) = self.model.selected_thread() else {
            return;
        };
        self.model.terminals_mut().show(thread_id);
        cx.emit(WorkspaceEvent::Terminal(TerminalRequest::Open {
            thread_id,
            what,
            beside,
        }));
        cx.notify();
    }

    pub(super) fn new_terminal(&mut self, _: &NewTerminal, _: &mut Window, cx: &mut Context<Self>) {
        self.open_terminal(WireOpenTerminal::Shell { typed: None }, None, cx);
    }

    fn split_terminal(&mut self, _: &SplitTerminal, _: &mut Window, cx: &mut Context<Self>) {
        let beside = self.model.terminals().focused(&terminal::preferences(cx));
        self.open_terminal(WireOpenTerminal::Shell { typed: None }, beside, cx);
    }

    fn close_focused(&mut self, _: &CloseTerminal, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.model.terminals().focused(&terminal::preferences(cx)) {
            let ask = terminal::preferences(cx).ask_before_closing;
            self.close_terminals(vec![id], ask, cx);
        }
    }

    /// Close `ids`; if `ask`, only if nothing runs in any, which the daemon
    /// knows best.
    fn close_terminals(&mut self, ids: Vec<TerminalId>, ask: bool, cx: &mut Context<Self>) {
        if let Some(thread_id) = self.terminal_views.thread {
            cx.emit(WorkspaceEvent::Terminal(TerminalRequest::Close {
                thread_id,
                terminal_ids: ids,
                ask,
            }));
        }
    }

    /// The daemon closed `ids`.
    fn closed(&mut self, ids: &[TerminalId], window: &mut Window, cx: &mut Context<Self>) {
        // The one that had the keyboard goes.
        window.focus(&self.focus, cx);
        self.terminal_views.closing = ids.to_vec();
        self.focus_after_closing(window, cx);
        cx.notify();
    }

    /// Give the keyboard to what the panel shows now in place of what was
    /// closed, once the list says what that is.
    fn focus_after_closing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closing = &self.terminal_views.closing;
        let terminals = self.model.terminals();
        if closing.is_empty() || closing.iter().any(|id| terminals.terminal(*id).is_some()) {
            return;
        }
        self.terminal_views.closing.clear();
        // The user may have gone elsewhere since.
        if self.focus.is_focused(window) {
            self.focus_panel(window, cx);
        }
    }

    fn confirm_close(
        &mut self,
        prompt: ClosePrompt,
        ids: Vec<TerminalId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().downgrade();
        let cancel = cx.focus_handle();
        let confirm = cx.focus_handle();
        let initial_focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if initial_focus.replace(false) {
                confirm.focus(window, cx);
            }
            let close = {
                let (view, ids) = (view.clone(), ids.clone());
                move |_: &mut Window, cx: &mut gpui::App| {
                    let ids = ids.clone();
                    let _ = view.update(cx, |this, cx| this.close_terminals(ids, false, cx));
                }
            };
            let on_enter = {
                let (close, confirm) = (close.clone(), confirm.clone());
                move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| {
                    if confirm.is_focused(window) {
                        close(window, cx);
                    }
                    true
                }
            };
            dialog
                .title(
                    div()
                        .typography(TextSize::Ui, cx)
                        .font_weight(HEADING_WEIGHT)
                        .child(prompt.title.clone()),
                )
                .on_ok(on_enter)
                .w(DIALOG_WIDTH)
                .child(
                    div()
                        .typography(TextSize::Ui, cx)
                        .text_color(cx.colors().text_muted)
                        .child(prompt.body.clone()),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new(selector::TERMINAL_CLOSE_CANCEL)
                                .label(CANCEL_LABEL)
                                .outline()
                                .small()
                                .track_focus(&cancel)
                                .on_click(|_, window, cx| window.close_dialog(cx))
                                .tagged(Tag::new(
                                    selector::TERMINAL_CLOSE_CANCEL,
                                    Role::Button,
                                    CANCEL_LABEL,
                                )),
                        )
                        .child(
                            Button::new(selector::TERMINAL_CLOSE_CONFIRM)
                                .label(CLOSE_LABEL)
                                .danger()
                                .small()
                                .track_focus(&confirm)
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    close(window, cx);
                                })
                                .tagged(Tag::new(
                                    selector::TERMINAL_CLOSE_CONFIRM,
                                    Role::Button,
                                    CLOSE_LABEL,
                                )),
                        ),
                )
        });
    }

    fn terminal_event(
        &mut self,
        id: TerminalId,
        event: &TerminalEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = match event {
            TerminalEvent::Input(text) => TerminalRequest::Input {
                terminal_id: id,
                text: text.clone(),
            },
            TerminalEvent::Dropped(paths) => {
                let Some(terminal) = self.model.terminals().terminal(id) else {
                    return;
                };
                let typed = paths
                    .iter()
                    .filter_map(|path| typed_path(&path.to_string_lossy(), &terminal.shell));
                let text: String = typed.map(|path| path + " ").collect();
                if text.is_empty() {
                    return;
                }
                TerminalRequest::Input {
                    terminal_id: id,
                    text,
                }
            }
            TerminalEvent::Resized(size) => TerminalRequest::Resize {
                terminal_id: id,
                columns: size.columns,
                lines: size.lines,
            },
            TerminalEvent::Focused => {
                if let Some(thread_id) = self.terminal_views.thread {
                    self.model.terminals_mut().focus(thread_id, id);
                    cx.notify();
                }
                return;
            }
            TerminalEvent::Clear => TerminalRequest::Clear(id),
            TerminalEvent::Open(target) => return self.open_target(target, Some(id), cx),
            TerminalEvent::Quote(_) | TerminalEvent::Fix(_) => {
                return self.send_excerpt(event, window, cx);
            }
        };
        cx.emit(WorkspaceEvent::Terminal(request));
    }

    /// Put output along the next message, or ask the agent to fix it.
    fn send_excerpt(&mut self, event: &TerminalEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            TerminalEvent::Quote(excerpt) => {
                if let Some(thread_id) = self.model.selected_thread() {
                    self.model
                        .terminals_mut()
                        .attach(thread_id, excerpt.clone());
                    // The composer has to show for the words that go with
                    // it.
                    if self.model.terminals().expanded() {
                        self.model.terminals_mut().toggle_expanded();
                    }
                    let focus = self.message.focus_handle(cx);
                    window.focus(&focus, cx);
                }
            }
            TerminalEvent::Fix(excerpt) => {
                if let Some((id, command)) = self.model.submit_fix(excerpt) {
                    cx.emit(WorkspaceEvent::Submit { id, command });
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Open what a link in `terminal`, or in the agent's commands, names. A
    /// file is the daemon's to find first ([`Self::show_file`]).
    fn open_target(
        &mut self,
        target: &Target,
        terminal: Option<TerminalId>,
        cx: &mut Context<Self>,
    ) {
        match target {
            Target::Url(url) => cx.open_url(url),
            Target::File(written) => {
                if let Some(thread_id) = self.model.selected_thread() {
                    let request = TerminalRequest::Locate {
                        thread_id,
                        terminal_id: terminal,
                        written: written.clone(),
                    };
                    cx.emit(WorkspaceEvent::Terminal(request));
                }
            }
        }
    }

    /// Show `file`: one that `thread_id` changed in the Changes tab, any
    /// other with its own app, or where it is if that could run it.
    fn show_file(&mut self, thread_id: ThreadId, file: &WireLocatedFile, cx: &mut Context<Self>) {
        let changes = self.model.changes();
        let changed = changes.thread_id() == Some(thread_id)
            && file
                .in_folder
                .as_ref()
                .is_some_and(|path| changes.lists(path));
        let path = Path::new(&file.path);
        if changed {
            self.model.show_right_tab(RightTab::Changes);
        } else if file.shows {
            cx.open_with_system(path);
        } else {
            cx.reveal_path(path);
        }
    }

    // Drawing.

    /// The status bar's button that shows the panel, or hides it.
    pub(super) fn terminal_toggle(&self, cx: &mut Context<Self>) -> Option<IconButton> {
        let thread_id = self.model.selected_thread()?;
        let terminals = self.model.terminals();
        Some(
            IconButton::new(
                Tag::new(selector::TERMINAL_TOGGLE, Role::Button, TOGGLE_LABEL),
                Icon::empty().path(super::TERMINAL_ICON),
            )
            .control_size(ControlSize::Chip)
            .tooltip_with_action(TOGGLE_LABEL, &ToggleTerminal, super::KEY_CONTEXT)
            .toggle_state(terminals.is_open(thread_id))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_terminal(&ToggleTerminal, window, cx);
            })),
        )
    }

    /// `centre` with the selected thread's terminal panel under it, if it is
    /// open; the panel alone while it is full screen.
    pub(super) fn with_terminals(
        &mut self,
        centre: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = self
            .model
            .selected_thread()
            .is_some_and(|id| self.model.terminals().is_open(id));
        if !open {
            return centre;
        }
        let panel = self.render_terminal_panel(window, cx);
        if self.model.terminals().expanded() {
            return panel;
        }
        v_resizable("terminal-bottom")
            .child(resizable_panel().child(centre))
            .child(
                resizable_panel()
                    .size(PANEL_HEIGHT)
                    .size_range(LEAST..MOST)
                    .fixed()
                    .child(panel),
            )
            .into_any_element()
    }

    fn render_terminal_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let preferences = terminal::preferences(cx);
        let active = self.model.terminals().active(&preferences);
        let body = match active {
            None => EmptyState::new(EMPTY)
                .action(
                    ActionButton::new(Tag::new("terminal-empty-new", Role::Button, NEW_LABEL))
                        .subtle()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.new_terminal(&NewTerminal, window, cx);
                        })),
                )
                .into_any_element(),
            Some(TabId::Agent) => self.render_agent_commands(window, cx),
            Some(TabId::Terminals(tab)) => self.render_panes(tab, cx),
        };
        self.show_open_tab(cx);
        let problem = self
            .model
            .terminals()
            .problem()
            .map(str::to_owned)
            .map(|problem| self.render_problem(problem, cx));
        let colors = cx.colors();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .border_t_1()
            .border_color(colors.border)
            .key_context(PANEL_CONTEXT)
            .on_action(cx.listener(Self::split_terminal))
            .on_action(cx.listener(Self::close_focused))
            .on_action(cx.listener(|this, _: &NextTerminalTab, window, cx| {
                this.next_tab(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousTerminalTab, window, cx| {
                this.next_tab(-1, window, cx);
            }))
            .child(self.render_tabs(cx))
            .children(problem)
            .child(div().flex_1().min_h_0().child(body))
            .tagged(Tag::new(selector::TERMINAL_PANEL, Role::Region, "Terminal"))
            .size_full()
            .into_any_element()
    }

    fn next_tab(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let preferences = terminal::preferences(cx);
        self.model.terminals_mut().activate_next(step, &preferences);
        self.focus_panel(window, cx);
        cx.notify();
    }

    fn render_problem(&self, problem: String, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors();
        div()
            .flex_none()
            .px_3()
            .py_1p5()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(colors.border)
            .typography(TextSize::Meta, cx)
            .text_color(colors.error)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(problem.clone())
                    .tagged(Tag::new(selector::TERMINAL_PROBLEM, Role::Status, problem)),
            )
            .child(
                IconButton::new(
                    Tag::new("terminal-problem-dismiss", Role::Button, "Dismiss"),
                    Icon::empty().path(super::X_ICON),
                )
                .control_size(ControlSize::Chip)
                .icon_size(IconSize::XSmall)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.model.terminals_mut().dismiss_problem();
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    /// Bring the open tab into view when another is opened.
    fn show_open_tab(&mut self, cx: &mut Context<Self>) {
        let tabs = self.model.terminals().tabs(&terminal::preferences(cx));
        let open = tabs.iter().position(|tab| tab.active);
        let id = open.map(|at| tabs[at].id);
        if self.terminal_views.tab_shown != id {
            self.terminal_views.tab_shown = id;
            if let Some(at) = open {
                self.terminal_views.tabs.scroll_to_item(at);
            }
        }
    }

    /// The panel's tabs, then Run, New terminal, Split and Full screen.
    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let preferences = terminal::preferences(cx);
        let terminals = self.model.terminals();
        let expanded = terminals.expanded();
        let split = terminals
            .focused(&preferences)
            .and_then(|id| terminals.terminal(id))
            .map(|terminal| terminals.panes(terminal.tab).len());
        let tabs: Vec<AnyElement> = terminals
            .tabs(&preferences)
            .into_iter()
            .map(|tab| self.render_tab(tab, cx))
            .collect();
        let new = IconButton::new(
            Tag::new(selector::TERMINAL_NEW, Role::Button, NEW_LABEL),
            Icon::empty().path("icons/plus.svg"),
        )
        .tooltip_with_action(NEW_LABEL, &NewTerminal, super::KEY_CONTEXT)
        .on_click(cx.listener(|this, _, window, cx| this.new_terminal(&NewTerminal, window, cx)));
        let split = IconButton::new(
            Tag::new(selector::TERMINAL_SPLIT, Role::Button, SPLIT_LABEL),
            Icon::empty().path(SPLIT_ICON),
        )
        .tooltip_with_action(SPLIT_LABEL, &SplitTerminal, PANEL_CONTEXT)
        .toggle_state(split.is_some_and(|panes| panes > 1))
        .disabled(split.is_none())
        .on_click(
            cx.listener(|this, _, window, cx| this.split_terminal(&SplitTerminal, window, cx)),
        );
        let (label, icon) = if expanded {
            (COLLAPSE_LABEL, super::MINIMIZE_ICON)
        } else {
            (EXPAND_LABEL, super::MAXIMIZE_ICON)
        };
        let expand = IconButton::new(
            Tag::new(selector::TERMINAL_EXPAND, Role::Button, label),
            Icon::empty().path(icon),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.model.terminals_mut().toggle_expanded();
            cx.notify();
        }));
        let run = self.render_run(cx);
        let colors = cx.colors();
        div()
            .flex_none()
            .h(BarHeight::Header.height())
            .flex()
            .bg(colors.tab_inactive_background)
            .child(
                div()
                    .id("terminal-tabs")
                    .track_scroll(&self.terminal_views.tabs)
                    .flex()
                    .h_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                div()
                    .flex_grow(1.)
                    .flex_shrink_0()
                    .h_full()
                    .px_1p5()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(2.))
                    .border_b_1()
                    .border_color(colors.border)
                    .children(run)
                    .child(new)
                    .child(split)
                    .child(expand),
            )
    }

    fn render_tab(&self, tab: Tab, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.colors();
        let number = match tab.id {
            TabId::Terminals(number) => Some(number),
            TabId::Agent => None,
        };
        let name = selector::terminal_tab(number);
        let mark = match tab.mark {
            TabMark::Shell => Icon::empty()
                .path(super::TERMINAL_ICON)
                .size(IconSize::XSmall.px())
                .into_any_element(),
            TabMark::Agent => AgentMark::new(AgentKind::ClaudeCode).into_any_element(),
            TabMark::State(tone) => Dot::new(tone).into_any_element(),
        };
        let close = number.map(|number| {
            div()
                // There, but only seen where the pointer or the keyboard
                // is, as Zed's.
                .when(!tab.active, |close| {
                    close
                        .invisible()
                        .group_hover("terminal-tab", |style| style.visible())
                })
                .child(
                    IconButton::new(
                        Tag::new(
                            selector::terminal_tab_close(number),
                            Role::Button,
                            CLOSE_LABEL,
                        ),
                        Icon::empty().path(super::X_ICON),
                    )
                    .control_size(ControlSize::Chip)
                    .icon_size(IconSize::XSmall)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ids = this.model.terminals().panes(number);
                        let ids = ids.iter().map(|pane| pane.terminal_id).collect();
                        let ask = terminal::preferences(cx).ask_before_closing;
                        this.close_terminals(ids, ask, cx);
                    })),
                )
        });
        let tooltip = SharedString::from(tab.tooltip);
        let id = tab.id;
        div()
            .id(SharedString::from(name.clone()))
            .group("terminal-tab")
            .h_full()
            .flex_none()
            .pl_2p5()
            .pr(if number.is_some() { px(4.) } else { px(10.) })
            .flex()
            .items_center()
            .gap_1p5()
            .typography(TextSize::Meta, cx)
            .border_r_1()
            .border_color(colors.border)
            .map(|element| {
                if tab.active {
                    element.bg(colors.background).text_color(colors.text)
                } else {
                    element
                        .border_b_1()
                        .text_color(colors.color(Color::Muted))
                        .cursor_pointer()
                        .hover(|style| style.bg(colors.ghost_element_hover).text_color(colors.text))
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.model.terminals_mut().activate(id);
                this.focus_panel(window, cx);
                cx.notify();
            }))
            .child(mark)
            .child(div().whitespace_nowrap().child(tab.label.clone()))
            .children(tab.port.map(|port| port_chip(port, cx)))
            .children(close)
            .tooltip(move |window, cx| {
                gpui_component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            })
            .tagged(Tag::new(name, Role::Tab, tab.label))
            .h_full()
            .flex_none()
            .into_any_element()
    }

    /// Run: the project's scripts (board 3), for a thread in a project.
    fn render_run(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let thread_id = self.model.selected_thread()?;
        let project = self.model.project_of(thread_id)?;
        let scripts = self.model.terminals().scripts();
        let problem = self.model.terminals().scripts_problem().map(str::to_owned);
        let view = cx.entity().downgrade();
        let trigger = MenuTrigger::new(
            Tag::new(selector::TERMINAL_RUN, Role::Button, RUN_LABEL),
            TriggerFace::Picker,
        )
        // As the menu opens, so it lists what the file now says the next
        // time; what it says now was read when the panel opened.
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |_, _, _, cx| {
                cx.emit(WorkspaceEvent::Terminal(TerminalRequest::ReadScripts(
                    thread_id,
                )));
            }),
        );
        Some(trigger.dropdown_menu_with_anchor(
            gpui::Anchor::TopRight,
            move |menu: PopupMenu, _, _| {
                let menu = menu.min_w(MENU_WIDTH).label(format!("Scripts · {project}"));
                let menu = match &problem {
                    Some(problem) => menu.item(PopupMenuItem::new(problem.clone()).disabled(true)),
                    None if scripts.is_empty() => {
                        menu.item(PopupMenuItem::new(NO_SCRIPTS).disabled(true))
                    }
                    None => scripts.iter().fold(menu, |menu, script| {
                        let row = script.clone();
                        let name = script.name.clone();
                        let view = view.clone();
                        menu.item(
                            PopupMenuItem::element(move |_, cx| {
                                let colors = cx.colors();
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .child(
                                        div().flex_1().min_w_0().truncate().child(row.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .max_w(px(180.))
                                            .truncate()
                                            .typography(TextSize::CodeSmall, cx)
                                            .text_color(colors.text_gutter)
                                            .child(row.command.clone()),
                                    )
                                    .when(row.running, |item| item.child(Dot::new(Tone::Success)))
                            })
                            .accessibility_label(script.name.clone())
                            .on_click(move |_, _, cx| {
                                let what = WireOpenTerminal::Script { name: name.clone() };
                                let _ = view.update(cx, |this, cx| {
                                    this.open_terminal(what, None, cx);
                                });
                            }),
                        )
                    }),
                };
                let view = view.clone();
                menu.separator().item(
                    PopupMenuItem::new(EDIT_SCRIPTS_LABEL)
                        .icon(Icon::empty().path(super::PENCIL_ICON))
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |_, cx| {
                                cx.emit(WorkspaceEvent::Terminal(TerminalRequest::EditScripts(
                                    thread_id,
                                )));
                            });
                        }),
                )
            },
        ))
    }

    /// Tab `tab`'s terminals, side by side.
    fn render_panes(&self, tab: u64, cx: &mut Context<Self>) -> AnyElement {
        let ids: Vec<TerminalId> = self
            .model
            .terminals()
            .panes(tab)
            .iter()
            .map(|terminal| terminal.terminal_id)
            .collect();
        let several = ids.len() > 1;
        let panes: Vec<AnyElement> = ids.into_iter().map(|id| self.render_pane(id, cx)).collect();
        if !several {
            return div().size_full().children(panes).into_any_element();
        }
        panes
            .into_iter()
            .fold(
                h_resizable(SharedString::from(format!("terminal-panes-{tab}"))),
                |group, pane| group.child(resizable_panel().child(pane)),
            )
            .into_any_element()
    }

    /// Terminal `id`, under the line that says what it is if it has one.
    fn render_pane(&self, id: TerminalId, cx: &mut Context<Self>) -> AnyElement {
        let header = self
            .model
            .terminals()
            .header(id)
            .map(|header| self.render_pane_header(id, header, cx));
        let label = self
            .model
            .terminals()
            .terminal(id)
            .map_or_else(String::new, |terminal| terminal.shell.clone());
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(header)
            .child(
                div()
                    .size_full()
                    .children(self.terminal_views.view(id).cloned())
                    .tagged(Tag::new(
                        selector::terminal(id.get()),
                        Role::Terminal,
                        label,
                    ))
                    .flex_1()
                    .min_h_0(),
            )
            .into_any_element()
    }

    fn render_pane_header(
        &self,
        id: TerminalId,
        header: PaneHeader,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let restart = header.restarts.then(|| {
            let restart = cx.listener(move |_, _: &gpui::ClickEvent, _, cx| {
                cx.emit(WorkspaceEvent::Terminal(TerminalRequest::Restart(id)));
            });
            let name = selector::terminal_restart(id.get());
            quiet_button(name, RUN_AGAIN_LABEL, Color::Secondary, restart, cx)
        });
        let preview = header.port.map(|port| {
            quiet_button(
                selector::terminal_preview(id.get()),
                PREVIEW_LABEL,
                Color::Tone(Tone::Accent),
                move |_, _, cx| cx.open_url(&format!("http://localhost:{port}/")),
                cx,
            )
        });
        let colors = cx.colors();
        header_bar(cx)
            .children(header.tone.map(Dot::new))
            .child(
                div()
                    .flex_none()
                    .max_w(px(240.))
                    .truncate()
                    .text_color(colors.text)
                    .child(header.name),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .typography(TextSize::CodeSmall, cx)
                    .text_color(colors.text_gutter)
                    .child(header.detail),
            )
            .children(header.ended.map(|(text, tone)| ended(text, tone, cx)))
            .child(div().flex_1())
            .children(header.port.map(|port| port_chip(port, cx)))
            .children(preview)
            .children(restart)
    }

    /// The commands the agent ran, as board 2 shows them: the line that
    /// says whose they are, then all of them, one selected.
    fn render_agent_commands(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.terminal_views.agent.is_none() {
            let view = cx.new(|cx| TerminalView::showing(window, cx));
            let events = cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
                TerminalEvent::Open(target) => this.open_target(target, None, cx),
                TerminalEvent::Quote(_) | TerminalEvent::Fix(_) => {
                    this.send_excerpt(event, window, cx);
                }
                TerminalEvent::Input(_)
                | TerminalEvent::Dropped(_)
                | TerminalEvent::Clear
                | TerminalEvent::Resized(_)
                | TerminalEvent::Focused => cx.notify(),
            });
            self.terminal_views.agent = Some((view, events));
            self.show_agent_commands(None, cx);
        }
        let Some(view) = self
            .terminal_views
            .agent
            .as_ref()
            .map(|(view, _)| view.clone())
        else {
            return div().into_any_element();
        };
        let selected = view.read(cx).selected_block();
        let header = selected.and_then(|id| {
            let model = &self.model;
            let header = model.terminals().agent_header(id, |at| model.clock(at))?;
            let command = model.terminals().agent_command(id)?.command.clone();
            Some((header, command))
        });
        let header = header.map(|(header, command)| {
            let typed = command.clone();
            let again = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                let command = command.clone();
                this.open_terminal(WireOpenTerminal::AgentCommand { command }, None, cx);
            });
            let take_over = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                // At the prompt, for the user to run or change.
                let typed = Some(typed.clone());
                this.open_terminal(WireOpenTerminal::Shell { typed }, None, cx);
            });
            let again = quiet_button(
                selector::TERMINAL_RUN_AGAIN.into(),
                RUN_AGAIN_LABEL,
                Color::Secondary,
                again,
                cx,
            );
            let take_over = quiet_button(
                selector::TERMINAL_TAKE_OVER.into(),
                TAKE_OVER_LABEL,
                Color::Secondary,
                take_over,
                cx,
            );
            header_bar(cx)
                .child(AgentMark::new(AgentKind::ClaudeCode))
                .child(div().truncate().child(header.text))
                .children(header.ended.map(|(text, tone)| ended(text, tone, cx)))
                .child(div().flex_1())
                .child(again)
                .child(take_over)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(header)
            .child(div().flex_1().min_h_0().child(view))
            .into_any_element()
    }

    /// Draw the agent's commands again, with `select` selected, or the
    /// latest.
    fn show_agent_commands(&mut self, select: Option<u64>, cx: &mut Context<Self>) {
        let Some((view, _)) = &self.terminal_views.agent else {
            return;
        };
        let (text, blocks) = self.model.terminals().agent_screen();
        let select = select.or_else(|| blocks.last().map(|block| block.id));
        view.update(cx, |view, cx| view.show_text(&text, blocks, select, cx));
    }

    /// A terminal thread's own terminal, in the conversation's place
    /// (board 4), or why it is not there.
    pub(super) fn render_agent_terminal(
        &self,
        waiting: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let terminal = self
            .model
            .terminals()
            .agent_terminal()
            .map(|terminal| terminal.terminal_id);
        match (waiting, terminal) {
            (None, Some(id)) => self.render_pane(id, cx),
            (waiting, _) => EmptyState::new(waiting.unwrap_or_default()).into_any_element(),
        }
    }
}

/// The line over a terminal.
fn header_bar(cx: &gpui::App) -> gpui::Div {
    let colors = cx.colors();
    div()
        .flex_none()
        .h(HEADER_HEIGHT)
        .pl_3()
        .pr_2()
        .flex()
        .items_center()
        .gap_1p5()
        .border_b_1()
        .border_color(colors.border)
        .typography(TextSize::Meta, cx)
        .text_color(colors.color(Color::Muted))
}

/// How something ended, in its tone.
fn ended(text: String, tone: Tone, cx: &gpui::App) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .text_color(cx.colors().tone(tone))
        .child(text)
}

/// The port something serves on, as the design's chip.
fn port_chip(port: u16, cx: &gpui::App) -> impl IntoElement + use<> {
    let colors = cx.colors();
    div()
        .flex_none()
        .h(px(16.))
        .px(px(5.))
        .flex()
        .items_center()
        .rounded(Radius::Control.px())
        .bg(colors.element_background)
        .typography(TextSize::Hint, cx)
        .text_color(colors.color(Color::Muted))
        .child(format!(":{port}"))
}

/// A button that is text until the pointer is on it.
fn quiet_button(
    name: String,
    label: &'static str,
    color: Color,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    cx: &gpui::App,
) -> AnyElement {
    let colors = cx.colors();
    let hover = colors.ghost_element_hover;
    div()
        .id(SharedString::from(name.clone()))
        .flex_none()
        .h(px(22.))
        .px_2p5()
        .flex()
        .items_center()
        .rounded(Radius::Control.px())
        .text_color(colors.color(color))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_click(on_click)
        .child(label)
        .tagged(Tag::new(name, Role::Button, label))
        .into_any_element()
}
