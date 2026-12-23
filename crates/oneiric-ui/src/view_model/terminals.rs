//! The terminal panel's state (ADR 0027): the selected thread's terminals
//! as the daemon lists them, in tabs, which one is open, the project's
//! scripts, the commands the thread's agent ran, and what of a terminal's
//! output goes along with the next message.
//!
//! What a terminal shows is not here: each is drawn by an emulator of its
//! own ([`crate::terminal`]).
//!
//! Whether the panel is open, and its tab, are kept for each thread while
//! the app runs. A thread's terminals are followed only while they can be
//! seen: the panel is open, or the thread is a terminal's
//! ([`TerminalsModel::follow`]).

use std::collections::HashMap;

use oneiric_protocol::ThreadId;
use oneiric_protocol::terminal::{
    PROMPT_LINK, TerminalId, WireBlock, WireBlockState, WireLocatedFile, WireOpenTerminal,
    WireScript, WireTerminal, WireTerminalKind, WireTerminalState,
};
use oneiric_protocol::transcript::{
    WireEntry, WireToolCall, WireToolKind, WireToolStatus, WireTurn,
};
use serde::{Deserialize, Serialize};

use super::Tone;
use super::terminal_preferences::TerminalPreferences;

/// The most of a command's output that goes along with a message, from its
/// end: errors are there.
const LONGEST_EXCERPT: usize = 16 * 1024;

/// What the panel asks of the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalRequest {
    /// Open a terminal; [`TerminalsModel::opened`] tells which one did.
    Open {
        thread_id: ThreadId,
        what: WireOpenTerminal,
        beside: Option<TerminalId>,
    },
    Input {
        terminal_id: TerminalId,
        text: String,
    },
    Resize {
        terminal_id: TerminalId,
        columns: u16,
        lines: u16,
    },
    /// Forget its scrollback, and clear its screen.
    Clear(TerminalId),
    /// Find the file its text names, or that of a command the agent ran.
    Locate {
        thread_id: ThreadId,
        terminal_id: Option<TerminalId>,
        written: String,
    },
    /// Run what an ended one ran again.
    Restart(TerminalId),
    /// End them; if `ask`, only if nothing runs in any.
    Close {
        thread_id: ThreadId,
        terminal_ids: Vec<TerminalId>,
        ask: bool,
    },
    ReadScripts(ThreadId),
    /// Make sure the scripts' file is there; its path comes back.
    EditScripts(ThreadId),
}

/// What a request that is answered came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalReply {
    Opened(TerminalId),
    /// The scripts' file, to open for the user.
    ScriptsFile(String),
    /// The file a terminal's text names, to show the user, if there is one.
    Located(Option<WireLocatedFile>),
    /// `terminal_ids` are closed, or none is, if any is `running` something.
    Closed {
        terminal_ids: Vec<TerminalId>,
        running: Vec<TerminalId>,
    },
}

/// A tab of the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TabId {
    /// The terminals the daemon lists with this tab number.
    Terminals(u64),
    /// The commands the thread's agent ran.
    Agent,
}

/// A tab, ready to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub id: TabId,
    pub label: String,
    /// The whole of what the label stands for.
    pub tooltip: String,
    pub mark: TabMark,
    /// The port something in it serves on.
    pub port: Option<u16>,
    pub active: bool,
}

/// What a tab starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabMark {
    /// A shell to type into.
    Shell,
    /// The agent's own mark.
    Agent,
    /// How the command it is for stands: running, or how it ended.
    State(Tone),
}

/// The line over a terminal that says what it is: over a command's always,
/// and over each of several side by side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneHeader {
    /// The command's tone ([`TabMark::State`]); none for a shell.
    pub tone: Option<Tone>,
    pub name: String,
    /// The command, or the folder the shell is in.
    pub detail: String,
    /// How it ended, once it did ("exit 1").
    pub ended: Option<(String, Tone)>,
    pub port: Option<u16>,
    /// It can run again: it ended.
    pub restarts: bool,
}

/// A script in the Run menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRow {
    pub name: String,
    pub command: String,
    pub running: bool,
}

/// A command the thread's agent ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCommand {
    /// The agent's id for the call.
    pub id: String,
    pub command: String,
    pub output: String,
    pub state: WireBlockState,
    /// When it started, or its turn for one from before that was kept.
    pub started_at_ms: u64,
    /// How the call stood when this was read of it: its status, and how
    /// much it had printed.
    read: (Option<WireToolStatus>, usize),
}

/// The line over the agent's commands (board 2), for the one selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentHeader {
    /// "Run by Claude at 14:23 · read-only".
    pub text: String,
    pub ended: Option<(String, Tone)>,
}

/// A command and what it printed, to send to the agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Excerpt {
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub output: String,
}

impl Excerpt {
    /// What its chip on the composer says: "pnpm lint · 8 lines".
    pub fn label(&self) -> String {
        let lines = match self.output.lines().count() {
            1 => "1 line".to_owned(),
            lines => format!("{lines} lines"),
        };
        match &self.command {
            Some(command) => format!("{} · {lines}", first_line(command)),
            None => format!("Terminal · {lines}"),
        }
    }

    /// It ended, and not well.
    pub fn failed(&self) -> bool {
        self.exit_code.is_some_and(|code| code != 0)
    }

    /// How a message to the agent quotes it.
    fn quoted(&self) -> String {
        let mut start = self.output.len().saturating_sub(LONGEST_EXCERPT);
        while !self.output.is_char_boundary(start) {
            start += 1;
        }
        let cut = if start > 0 {
            "[the start is left out]\n"
        } else {
            ""
        };
        let output = &self.output[start..];
        // A fence longer than any in the output.
        let ticks = output
            .split(|c| c != '`')
            .map(str::len)
            .max()
            .unwrap_or(0)
            .max(2)
            + 1;
        let fence = "`".repeat(ticks);
        let what = match (&self.command, self.exit_code) {
            (Some(command), Some(code)) => {
                format!("Output of `{}` (exit code {code}):", one_line(command))
            }
            (Some(command), None) => format!("Output of `{}`:", one_line(command)),
            (None, _) => "From my terminal:".to_owned(),
        };
        if output.is_empty() {
            return format!("{what} nothing.");
        }
        format!("{what}\n{fence}\n{cut}{output}\n{fence}")
    }

    /// The message that asks the agent to fix what went wrong.
    pub fn fix_request(&self) -> String {
        let command = self.command.as_deref().map_or_else(
            || "This command".to_owned(),
            |command| format!("`{}`", one_line(command)),
        );
        let how = match self.exit_code {
            Some(code) => format!("failed with exit code {code}"),
            None => "failed".to_owned(),
        };
        format!("{command} {how}. Fix it.\n\n{}", self.quoted())
    }
}

/// `text` with `excerpts` quoted after it, as the message to send.
pub fn message_with(text: &str, excerpts: &[Excerpt]) -> String {
    std::iter::once(text.to_owned())
        .filter(|text| !text.trim().is_empty())
        .chain(excerpts.iter().map(Excerpt::quoted))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// What closing asks before it ends something that runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosePrompt {
    pub title: String,
    pub body: String,
}

/// How a thread's panel stands in this window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Panel {
    open: bool,
    active: Option<TabId>,
    /// The terminal last used in each tab.
    focused: HashMap<u64, TerminalId>,
    /// Output to send along with the thread's next message.
    excerpts: Vec<Excerpt>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalsModel {
    panels: HashMap<ThreadId, Panel>,
    /// The panel fills the centre, the conversation hidden.
    expanded: bool,
    /// The thread the daemon was last asked to follow the terminals of.
    followed: Option<ThreadId>,
    /// That thread's terminals; `None` until they came.
    terminals: Option<Vec<WireTerminal>>,
    scripts: Vec<WireScript>,
    /// Why the scripts could not be read, or the last request was refused.
    scripts_problem: Option<String>,
    problem: Option<String>,
    /// The followed thread's agent's commands, oldest first.
    agent: Vec<AgentCommand>,
    /// A terminal to open as soon as the list says there is none.
    open_first: bool,
    /// One that opened and is to be shown once it is listed, which tells
    /// its tab.
    opening: Option<TerminalId>,
}

impl TerminalsModel {
    /// Follow the terminals of `selected` if they can be seen: its panel
    /// is open, or it runs its agent in one (`is_terminal`). The thread to
    /// ask the daemon to follow (`None`: none), or `None` when nothing
    /// changed.
    pub fn follow(
        &mut self,
        selected: Option<ThreadId>,
        is_terminal: bool,
    ) -> Option<Option<ThreadId>> {
        let seen = selected.filter(|id| is_terminal || self.is_open(*id));
        if seen == self.followed {
            return None;
        }
        self.followed = seen;
        self.terminals = None;
        self.scripts = Vec::new();
        self.scripts_problem = None;
        self.problem = None;
        self.opening = None;
        Some(seen)
    }

    /// The connection was lost: the daemon sends the list again once it is
    /// back.
    pub fn disconnected(&mut self) {
        self.terminals = None;
    }

    pub fn followed(&self) -> Option<ThreadId> {
        self.followed
    }

    // The panel.

    pub fn is_open(&self, thread_id: ThreadId) -> bool {
        self.panels.get(&thread_id).is_some_and(|panel| panel.open)
    }

    /// Show `thread_id`'s panel, or hide it. Showing it with no terminal
    /// opens one: the request for it, if that is known already.
    pub fn toggle(&mut self, thread_id: ThreadId) -> Option<TerminalRequest> {
        let panel = self.panels.entry(thread_id).or_default();
        panel.open = !panel.open;
        self.open_first = panel.open;
        if !panel.open {
            self.expanded = false;
        }
        (self.followed == Some(thread_id) && self.listed())
            .then(|| self.first_terminal(thread_id))
            .flatten()
    }

    /// The request for a first terminal, if the panel was opened for one
    /// and there is none.
    fn first_terminal(&mut self, thread_id: ThreadId) -> Option<TerminalRequest> {
        let first = std::mem::take(&mut self.open_first);
        let empty = self.panel_terminals().next().is_none();
        (first && empty && self.is_open(thread_id)).then_some(TerminalRequest::Open {
            thread_id,
            what: WireOpenTerminal::Shell { typed: None },
            beside: None,
        })
    }

    /// Show `thread_id`'s panel.
    pub fn show(&mut self, thread_id: ThreadId) {
        self.panels.entry(thread_id).or_default().open = true;
    }

    pub fn expanded(&self) -> bool {
        self.expanded
    }

    pub fn toggle_expanded(&mut self) {
        self.expanded = !self.expanded;
    }

    /// Why the last request of the panel was not done.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub fn dismiss_problem(&mut self) {
        self.problem = None;
    }

    // What the daemon sends.

    /// `thread_id`'s terminals, as they now are. The request for a first
    /// one, if the panel was opened for it and there is none.
    pub fn list(
        &mut self,
        thread_id: ThreadId,
        terminals: Vec<WireTerminal>,
    ) -> Option<TerminalRequest> {
        if self.followed != Some(thread_id) {
            return None;
        }
        self.terminals = Some(terminals);
        if let Some(id) = self.opening.filter(|id| self.terminal(*id).is_some()) {
            self.opening = None;
            self.focus(thread_id, id);
        }
        self.first_terminal(thread_id)
    }

    /// Terminal `id` opened (or a script ran in it again): show it.
    pub fn opened(&mut self, thread_id: ThreadId, id: TerminalId) {
        self.problem = None;
        if self.terminal(id).is_some() {
            self.focus(thread_id, id);
        } else if self.followed == Some(thread_id) {
            self.opening = Some(id);
        }
    }

    /// A request about `thread_id`'s terminals was refused.
    pub fn refused(&mut self, thread_id: ThreadId, why: String) {
        if self.followed == Some(thread_id) {
            self.problem = Some(why);
        }
    }

    pub fn show_scripts(
        &mut self,
        thread_id: ThreadId,
        scripts: Vec<WireScript>,
        problem: Option<String>,
    ) {
        if self.followed == Some(thread_id) {
            self.scripts = scripts;
            self.scripts_problem = problem;
        }
    }

    /// The followed thread's turns changed: list the commands its agent
    /// ran. Whether that changed anything.
    pub fn agent_ran(&mut self, turns: &[WireTurn]) -> bool {
        // Asked for with every word the agent says, so what it printed is
        // only copied when some of it is new.
        let same = commands_in(turns).count() == self.agent.len()
            && commands_in(turns)
                .zip(&self.agent)
                .all(|((_, call), known)| call.id == known.id && read_of(call) == known.read);
        if same {
            return false;
        }
        self.agent = commands_in(turns).map(agent_command).collect();
        true
    }

    // Terminals.

    /// Every terminal of the followed thread.
    pub fn terminals(&self) -> &[WireTerminal] {
        self.terminals.as_deref().unwrap_or_default()
    }

    /// Whether the list has come.
    pub fn listed(&self) -> bool {
        self.terminals.is_some()
    }

    pub fn terminal(&self, id: TerminalId) -> Option<&WireTerminal> {
        self.terminals()
            .iter()
            .find(|terminal| terminal.terminal_id == id)
    }

    /// The terminal the followed thread's agent runs in, for a terminal
    /// thread: the centre shows it, not the panel.
    pub fn agent_terminal(&self) -> Option<&WireTerminal> {
        self.terminals().iter().find(|terminal| is_agents(terminal))
    }

    fn panel_terminals(&self) -> impl Iterator<Item = &WireTerminal> {
        self.terminals()
            .iter()
            .filter(|terminal| !is_agents(terminal))
    }

    /// The terminals side by side in tab `tab`.
    pub fn panes(&self, tab: u64) -> Vec<&WireTerminal> {
        self.panel_terminals()
            .filter(|terminal| terminal.tab == tab)
            .collect()
    }

    // Tabs.

    fn tab_ids(&self, preferences: &TerminalPreferences) -> Vec<TabId> {
        let mut ids: Vec<TabId> = Vec::new();
        for terminal in self.panel_terminals() {
            let id = TabId::Terminals(terminal.tab);
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if preferences.agent_commands && !self.agent.is_empty() {
            ids.push(TabId::Agent);
        }
        ids
    }

    /// The tab that shows: the one chosen, or the last if that is gone.
    pub fn active(&self, preferences: &TerminalPreferences) -> Option<TabId> {
        let ids = self.tab_ids(preferences);
        let chosen = self
            .followed
            .and_then(|id| self.panels.get(&id))
            .and_then(|panel| panel.active)
            .filter(|tab| ids.contains(tab));
        chosen
            // A terminal rather than the agent's, which is read-only.
            .or_else(|| ids.iter().rfind(|id| **id != TabId::Agent).copied())
            .or_else(|| ids.last().copied())
    }

    pub fn activate(&mut self, tab: TabId) {
        if let Some(thread_id) = self.followed {
            self.panels.entry(thread_id).or_default().active = Some(tab);
        }
    }

    /// Make the tab `step` after the open one the open one, around the
    /// ends.
    pub fn activate_next(&mut self, step: isize, preferences: &TerminalPreferences) {
        let ids = self.tab_ids(preferences);
        let Some(at) = self
            .active(preferences)
            .and_then(|active| ids.iter().position(|id| *id == active))
        else {
            return;
        };
        let count = isize::try_from(ids.len()).unwrap_or(1);
        let next = (isize::try_from(at).unwrap_or(0) + step).rem_euclid(count);
        if let Some(id) = usize::try_from(next).ok().and_then(|next| ids.get(next)) {
            self.activate(*id);
        }
    }

    pub fn tabs(&self, preferences: &TerminalPreferences) -> Vec<Tab> {
        let active = self.active(preferences);
        self.tab_ids(preferences)
            .into_iter()
            .map(|id| Tab {
                active: active == Some(id),
                ..self.tab(id)
            })
            .collect()
    }

    fn tab(&self, id: TabId) -> Tab {
        let TabId::Terminals(tab) = id else {
            let latest = self
                .agent
                .last()
                .map_or("", |command| command.command.as_str());
            return Tab {
                id,
                label: shortened(&first_line(latest)),
                tooltip: "The commands Claude ran in this thread".to_owned(),
                mark: TabMark::Agent,
                port: None,
                active: false,
            };
        };
        let panes = self.panes(tab);
        // A shell gives its tab its name, wherever it stands in it.
        let main = panes
            .iter()
            .find(|terminal| terminal.kind == WireTerminalKind::Shell)
            .or(panes.first());
        let name = main.map_or_else(String::new, |main| name(main));
        let label = match panes.len() {
            0 | 1 => shortened(&name),
            count => format!("{} · {count} panes", shortened(&name)),
        };
        Tab {
            id,
            label,
            tooltip: main.map_or_else(String::new, |main| match &main.kind {
                WireTerminalKind::Command { command, .. } | WireTerminalKind::Agent { command } => {
                    command.clone()
                }
                WireTerminalKind::Shell => format!("{} in {}", main.shell, main.folder),
            }),
            mark: match main.map(|main| (&main.kind, main.state)) {
                Some((WireTerminalKind::Command { .. }, state)) => TabMark::State(tone(state)),
                _ => TabMark::Shell,
            },
            port: panes.iter().find_map(|terminal| terminal.port),
            active: false,
        }
    }

    /// The line over terminal `id`, if it has one.
    pub fn header(&self, id: TerminalId) -> Option<PaneHeader> {
        let terminal = self.terminal(id)?;
        let alone = self.panes(terminal.tab).len() < 2;
        let (name, detail) = match &terminal.kind {
            WireTerminalKind::Command { name, command } => (name, command),
            WireTerminalKind::Shell | WireTerminalKind::Agent { .. }
                if alone && !matches!(terminal.state, WireTerminalState::Exited { .. }) =>
            {
                return None;
            }
            _ => (&terminal.shell, &terminal.folder),
        };
        let command = matches!(terminal.kind, WireTerminalKind::Command { .. });
        Some(PaneHeader {
            tone: command.then(|| tone(terminal.state)),
            // A command run again is its own name.
            detail: if name == detail {
                String::new()
            } else {
                first_line(detail)
            },
            name: first_line(name),
            ended: ending(terminal.state),
            port: terminal.port,
            restarts: matches!(terminal.state, WireTerminalState::Exited { .. }),
        })
    }

    /// The terminal keys go to: the one last used in the open tab.
    pub fn focused(&self, preferences: &TerminalPreferences) -> Option<TerminalId> {
        let Some(TabId::Terminals(tab)) = self.active(preferences) else {
            return None;
        };
        let panes = self.panes(tab);
        let last = self
            .followed
            .and_then(|id| self.panels.get(&id))
            .and_then(|panel| panel.focused.get(&tab));
        panes
            .iter()
            .find(|terminal| Some(&terminal.terminal_id) == last)
            .or(panes.last())
            .map(|terminal| terminal.terminal_id)
    }

    /// Terminal `id` was used: its tab is the open one, and keys go to it.
    pub fn focus(&mut self, thread_id: ThreadId, id: TerminalId) {
        let Some(tab) = self.terminal(id).map(|terminal| terminal.tab) else {
            return;
        };
        let panel = self.panels.entry(thread_id).or_default();
        panel.active = Some(TabId::Terminals(tab));
        panel.focused.insert(tab, id);
    }

    /// What to ask before terminal `id`, in which something runs, is
    /// closed.
    pub fn close_prompt(&self, id: TerminalId) -> Option<ClosePrompt> {
        let terminal = self.terminal(id)?;
        let what = match &terminal.kind {
            WireTerminalKind::Command { name, .. } => format!("“{}”", first_line(name)),
            _ => "a command".to_owned(),
        };
        Some(ClosePrompt {
            title: "Close this terminal?".to_owned(),
            body: format!("It is still running {what}, which ends with it."),
        })
    }

    // Scripts.

    /// The Run menu's scripts.
    pub fn scripts(&self) -> Vec<ScriptRow> {
        self.scripts
            .iter()
            .map(|script| ScriptRow {
                name: script.name.clone(),
                command: script.command.clone(),
                running: self.terminals().iter().any(|terminal| {
                    terminal.state == WireTerminalState::Running
                        && matches!(&terminal.kind, WireTerminalKind::Command { name, .. } if *name == script.name)
                }),
            })
            .collect()
    }

    /// Why there are no scripts, if their file cannot be used.
    pub fn scripts_problem(&self) -> Option<&str> {
        self.scripts_problem.as_deref()
    }

    // The agent's commands.

    pub fn agent_commands(&self) -> &[AgentCommand] {
        &self.agent
    }

    /// The number the agent's emulator has for the command of call `id`.
    pub fn agent_block(&self, id: &str) -> Option<u64> {
        let at = self.agent.iter().position(|command| command.id == id)?;
        u64::try_from(at + 1).ok()
    }

    /// The command that the agent's emulator numbers `block`.
    pub fn agent_command(&self, block: u64) -> Option<&AgentCommand> {
        self.agent.get(usize::try_from(block.checked_sub(1)?).ok()?)
    }

    /// The line over the agent's commands, with command `block` selected;
    /// `clock` says a time as the user reads it.
    pub fn agent_header(&self, block: u64, clock: impl Fn(u64) -> String) -> Option<AgentHeader> {
        let command = self.agent_command(block)?;
        Some(AgentHeader {
            text: format!(
                "Run by Claude at {} · read-only",
                clock(command.started_at_ms)
            ),
            ended: match command.state {
                WireBlockState::Finished { exit_code } => {
                    ending(WireTerminalState::Exited { exit_code })
                }
                WireBlockState::Prompt | WireBlockState::Running => None,
            },
        })
    }

    /// What an emulator draws for the agent's commands (board 2): each
    /// after a prompt of its own, marked as a shell's prompts are, so they
    /// can be told apart and selected.
    pub fn agent_screen(&self) -> (String, Vec<WireBlock>) {
        // Nothing is typed here, so there is no cursor.
        let mut text = "\x1b[?25l".to_owned();
        let mut blocks = Vec::new();
        for (id, command) in (1..).zip(&self.agent) {
            let typed = drawable(&command.command, false).replace('\n', "\r\n");
            text.push_str(&format!(
                "\x1b]8;id=prompt-{id};{PROMPT_LINK}{id}\x1b\\\x1b[35mclaude \x1b[90m❯\x1b[0m \
                 \x1b]8;;\x1b\\\x1b[97m{typed}\x1b[0m\r\n"
            ));
            let output = drawable(&command.output, true);
            let output = output.trim_end();
            if !output.is_empty() {
                text.push_str(&output.replace("\r\n", "\n").replace('\n', "\r\n"));
                text.push_str("\x1b[0m\r\n");
            }
            blocks.push(WireBlock {
                id,
                command: Some(command.command.clone()),
                state: command.state,
            });
        }
        (text, blocks)
    }

    // What goes along with the next message.

    /// Send `excerpt` along with `thread_id`'s next message.
    pub fn attach(&mut self, thread_id: ThreadId, excerpt: Excerpt) {
        let excerpts = &mut self.panels.entry(thread_id).or_default().excerpts;
        if !excerpts.contains(&excerpt) {
            excerpts.push(excerpt);
        }
    }

    pub fn attached(&self, thread_id: ThreadId) -> &[Excerpt] {
        self.panels
            .get(&thread_id)
            .map(|panel| panel.excerpts.as_slice())
            .unwrap_or_default()
    }

    pub fn detach(&mut self, thread_id: ThreadId, index: usize) {
        if let Some(panel) = self.panels.get_mut(&thread_id)
            && index < panel.excerpts.len()
        {
            panel.excerpts.remove(index);
        }
    }

    /// They went with a message.
    pub fn detach_all(&mut self, thread_id: ThreadId) {
        if let Some(panel) = self.panels.get_mut(&thread_id) {
            panel.excerpts.clear();
        }
    }

    /// `thread_id` was deleted.
    pub fn forget(&mut self, thread_id: ThreadId) {
        self.panels.remove(&thread_id);
    }
}

fn is_agents(terminal: &WireTerminal) -> bool {
    matches!(terminal.kind, WireTerminalKind::Agent { .. })
}

/// What a terminal is called: its script, the title its program gave it, or
/// its shell.
fn name(terminal: &WireTerminal) -> String {
    match &terminal.kind {
        WireTerminalKind::Command { name, .. } => first_line(name),
        WireTerminalKind::Shell | WireTerminalKind::Agent { .. } => terminal
            .title
            .as_deref()
            .filter(|title| !is_the_shells(title, terminal))
            .map_or_else(|| terminal.shell.clone(), str::to_owned),
    }
}

/// Whether `title` only names the shell's program, as Windows titles a
/// console with its path until something gives it another.
fn is_the_shells(title: &str, terminal: &WireTerminal) -> bool {
    let program = title.rsplit(['/', '\\']).next().unwrap_or(title);
    let program = program.strip_suffix(".exe").unwrap_or(program);
    let shell = terminal.shell.to_lowercase();
    let program = program.to_lowercase();
    title.contains(['/', '\\']) && (program == shell || program == "pwsh")
}

/// `path` as `shell` (what a terminal says it runs) reads one typed at its
/// prompt, quoted if it has to be; `None` for one that would do more than
/// name a file as it is typed.
pub fn typed_path(path: &str, shell: &str) -> Option<String> {
    if path.is_empty() || path.contains(char::is_control) {
        return None;
    }
    let plain = |c: char| c.is_alphanumeric() || "/\\:._-+,@".contains(c);
    let windows = matches!(shell, "PowerShell" | "cmd");
    // To the others a backslash is a quote of its own.
    if path.chars().all(|c| plain(c) && (windows || c != '\\')) {
        return Some(path.to_owned());
    }
    Some(match shell {
        "PowerShell" => format!("'{}'", path.replace('\'', "''")),
        // No quote can be in a name there, but it reads `%NAME%` in quotes.
        "cmd" => format!("\"{path}\""),
        "fish" => {
            let path = path.replace('\\', "\\\\").replace('\'', "\\'");
            format!("'{path}'")
        }
        _ => format!("'{}'", path.replace('\'', "'\\''")),
    })
}

/// A label's text, cut where a tab would grow too wide.
fn shortened(label: &str) -> String {
    const LONGEST: usize = 32;
    if label.chars().count() <= LONGEST {
        return label.to_owned();
    }
    let cut: String = label.chars().take(LONGEST - 1).collect();
    format!("{}…", cut.trim_end())
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_owned()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tone(state: WireTerminalState) -> Tone {
    match state {
        WireTerminalState::Running => Tone::Success,
        WireTerminalState::Exited {
            exit_code: None | Some(0),
        } => Tone::Info,
        WireTerminalState::Exited { exit_code: Some(_) } => Tone::Error,
        WireTerminalState::Idle => Tone::Info,
    }
}

/// How a terminal's program ended, once it did.
fn ending(state: WireTerminalState) -> Option<(String, Tone)> {
    match state {
        WireTerminalState::Exited { exit_code: None } => Some(("stopped".to_owned(), Tone::Info)),
        WireTerminalState::Exited {
            exit_code: Some(code),
        } => {
            let tone = if code == 0 {
                Tone::Success
            } else {
                Tone::Error
            };
            Some((format!("exit {code}"), tone))
        }
        WireTerminalState::Idle | WireTerminalState::Running => None,
    }
}

/// The calls that ran a command in `turns`, oldest first, each with when
/// its turn started. One the user did not allow never ran.
fn commands_in(turns: &[WireTurn]) -> impl Iterator<Item = (u64, &WireToolCall)> {
    turns.iter().flat_map(|turn| {
        turn.entries.iter().filter_map(|entry| match entry {
            WireEntry::Tool(call)
                if call.tool_kind == WireToolKind::Command
                    && call.status != Some(WireToolStatus::Denied) =>
            {
                Some((turn.header.started_at_ms, call))
            }
            _ => None,
        })
    })
}

fn read_of(call: &WireToolCall) -> (Option<WireToolStatus>, usize) {
    (call.status, call.output.as_ref().map_or(0, String::len))
}

fn agent_command((turn_started_at_ms, call): (u64, &WireToolCall)) -> AgentCommand {
    let output = call.output.clone().unwrap_or_default();
    let (said, rest) = exit_code_in(&output);
    let state = match call.status {
        None => WireBlockState::Running,
        Some(WireToolStatus::Succeeded) => WireBlockState::Finished { exit_code: Some(0) },
        Some(WireToolStatus::Failed) => WireBlockState::Finished {
            exit_code: said.or(Some(1)),
        },
        Some(WireToolStatus::Stopped | WireToolStatus::Denied) => {
            WireBlockState::Finished { exit_code: None }
        }
    };
    AgentCommand {
        id: call.id.clone(),
        command: call.target.clone(),
        output: match call.status {
            Some(WireToolStatus::Failed) => rest.to_owned(),
            _ => output,
        },
        state,
        started_at_ms: call.started_at_ms.unwrap_or(turn_started_at_ms),
        read: read_of(call),
    }
}

/// `text` without what would do anything to a terminal but write on it, or
/// colour what is written (if `colours`): it was not printed on one, and
/// others share the screen it is drawn on.
fn drawable(text: &str, colours: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(|c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        out.push_str(&rest[..at]);
        let sequence = &rest[at..];
        let length = sequence_length(sequence);
        let (sequence, after) = sequence.split_at(length);
        let is_colour = sequence
            .strip_prefix("\x1b[")
            .and_then(|rest| rest.strip_suffix('m'))
            .is_some_and(|numbers| {
                numbers
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, ';' | ':'))
            });
        if colours && is_colour {
            out.push_str(sequence);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// How much of `text`, which starts with a control character, is the
/// sequence it starts. One that never ends takes no more than its line.
fn sequence_length(text: &str) -> usize {
    let mut chars = text.char_indices();
    let first = chars.next().map_or(0, |(_, c)| c.len_utf8());
    if !text.starts_with('\x1b') {
        return first;
    }
    let line = text.find('\n').unwrap_or(text.len());
    let ends = |is_end: fn(char) -> bool| {
        text[..line]
            .char_indices()
            .skip(2)
            .find(|(_, c)| is_end(*c))
            .map_or(line, |(at, c)| at + c.len_utf8())
    };
    match chars.next() {
        Some((_, '[')) => ends(|c| ('\x40'..='\x7e').contains(&c)),
        // To its bell, or the `ESC` of the `ESC \\` that ends it.
        Some((_, ']' | 'P' | 'X' | '^' | '_')) => {
            let end = ends(|c| matches!(c, '\x07' | '\x1b'));
            let closed = text[..end].ends_with('\x1b') && text[end..].starts_with('\\');
            end + usize::from(closed)
        }
        // A character set, and the like.
        Some((_, '(' | ')' | '*' | '+' | '#' | '%' | ' ')) => ends(|c| !matches!(c, ' '..='/')),
        Some((at, c)) if !c.is_control() => at + c.len_utf8(),
        _ => first,
    }
}

/// The exit code Claude puts before what a failed command printed ("Exit
/// code 1"), and what it printed.
fn exit_code_in(output: &str) -> (Option<i32>, &str) {
    let (first, rest) = output.split_once('\n').unwrap_or((output, ""));
    match first
        .trim()
        .strip_prefix("Exit code ")
        .and_then(|code| code.parse().ok())
    {
        Some(code) => (Some(code), rest),
        None => (None, output),
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::transcript::{WireToolCall, WireTurnHeader};

    use super::*;

    const THREAD: ThreadId = ThreadId::new(7);

    fn preferences() -> TerminalPreferences {
        TerminalPreferences::default()
    }

    fn terminal(id: u64, tab: u64, kind: WireTerminalKind) -> WireTerminal {
        WireTerminal {
            terminal_id: TerminalId::new(id),
            tab,
            kind,
            shell: "zsh".into(),
            title: None,
            folder: "/work".into(),
            state: WireTerminalState::Idle,
            port: None,
        }
    }

    fn shell(id: u64, tab: u64) -> WireTerminal {
        terminal(id, tab, WireTerminalKind::Shell)
    }

    fn script(id: u64, name: &str) -> WireTerminal {
        WireTerminal {
            state: WireTerminalState::Running,
            ..terminal(
                id,
                id,
                WireTerminalKind::Command {
                    name: name.into(),
                    command: format!("pnpm {name}"),
                },
            )
        }
    }

    /// The panel open on `terminals`.
    fn showing(terminals: Vec<WireTerminal>) -> TerminalsModel {
        let mut model = TerminalsModel::default();
        model.toggle(THREAD);
        assert_eq!(model.follow(Some(THREAD), false), Some(Some(THREAD)));
        model.open_first = false;
        model.list(THREAD, terminals);
        model
    }

    fn labels(model: &TerminalsModel) -> Vec<(String, bool)> {
        model
            .tabs(&preferences())
            .into_iter()
            .map(|tab| (tab.label, tab.active))
            .collect()
    }

    fn ran(command: &str, status: Option<WireToolStatus>, output: &str) -> WireEntry {
        WireEntry::Tool(WireToolCall {
            detail: None,
            tests: None,
            id: command.into(),
            tool: "Bash".into(),
            tool_kind: WireToolKind::Command,
            target: command.into(),
            change: None,
            status,
            output: Some(output.into()),
            background: false,
            started_at_ms: None,
        })
    }

    fn turn(entries: Vec<WireEntry>) -> WireTurn {
        WireTurn {
            header: WireTurnHeader {
                attachments: Vec::new(),
                turn: 1,
                prompt: None,
                started_at_ms: 60_000,
                ending: None,
            },
            entries,
        }
    }

    #[test]
    fn terminals_are_followed_only_while_they_can_be_seen() {
        let mut model = TerminalsModel::default();
        assert_eq!(model.follow(Some(THREAD), false), None);
        model.toggle(THREAD);
        assert_eq!(model.follow(Some(THREAD), false), Some(Some(THREAD)));
        assert_eq!(model.follow(Some(THREAD), false), None);
        // Another thread's panel is its own.
        assert_eq!(model.follow(Some(ThreadId::new(8)), false), Some(None));
        assert_eq!(model.follow(Some(THREAD), false), Some(Some(THREAD)));
        model.toggle(THREAD);
        assert_eq!(model.follow(Some(THREAD), false), Some(None));
        // A terminal thread's is always seen.
        assert_eq!(model.follow(Some(THREAD), true), Some(Some(THREAD)));
    }

    #[test]
    fn opening_the_panel_opens_a_first_terminal_once() {
        let mut model = TerminalsModel::default();
        model.toggle(THREAD);
        model.follow(Some(THREAD), false);
        let first = model.list(THREAD, Vec::new());
        assert!(matches!(first, Some(TerminalRequest::Open { .. })));
        // The user closed it: another does not open by itself.
        assert_eq!(model.list(THREAD, Vec::new()), None);
        // One that is there is shown.
        model.toggle(THREAD);
        model.toggle(THREAD);
        assert_eq!(model.list(THREAD, vec![shell(1, 1)]), None);
        assert_eq!(model.list(ThreadId::new(8), Vec::new()), None);
    }

    #[test]
    fn tabs_say_what_runs_in_them() {
        let mut serving = script(2, "dev");
        serving.port = Some(5174);
        let mut model = showing(vec![shell(1, 1), serving, shell(3, 1)]);
        assert_eq!(
            labels(&model),
            [("zsh · 2 panes".into(), false), ("dev".into(), true)]
        );
        let tabs = model.tabs(&preferences());
        assert_eq!(tabs[0].mark, TabMark::Shell);
        assert_eq!(tabs[1].mark, TabMark::State(Tone::Success));
        assert_eq!(tabs[1].port, Some(5174));

        model.activate(TabId::Terminals(1));
        assert_eq!(model.focused(&preferences()), Some(TerminalId::new(3)));
        model.focus(THREAD, TerminalId::new(1));
        assert_eq!(model.focused(&preferences()), Some(TerminalId::new(1)));
        model.activate_next(1, &preferences());
        assert_eq!(model.active(&preferences()), Some(TabId::Terminals(2)));
        model.activate_next(1, &preferences());
        assert_eq!(model.active(&preferences()), Some(TabId::Terminals(1)));
        // Its tab gone, another is open.
        model.list(THREAD, vec![script(2, "dev")]);
        assert_eq!(labels(&model), [("dev".into(), true)]);
    }

    /// The reply that a terminal opened comes before the list that has it:
    /// its tab is not known until then.
    #[test]
    fn a_terminal_that_opened_shows_once_it_is_listed() {
        let mut model = showing(vec![shell(1, 1), script(2, "dev")]);
        assert_eq!(model.active(&preferences()), Some(TabId::Terminals(2)));
        model.opened(THREAD, TerminalId::new(3));
        assert_eq!(model.active(&preferences()), Some(TabId::Terminals(2)));
        model.list(THREAD, vec![shell(1, 1), shell(3, 1), script(2, "dev")]);
        assert_eq!(model.active(&preferences()), Some(TabId::Terminals(1)));
        assert_eq!(model.focused(&preferences()), Some(TerminalId::new(3)));
        // Only once: what the user does then stands.
        model.activate(TabId::Terminals(2));
        model.list(THREAD, vec![shell(1, 1), shell(3, 1), script(2, "dev")]);
        assert_eq!(model.active(&preferences()), Some(TabId::Terminals(2)));
    }

    #[test]
    fn a_programs_title_names_its_tab_unless_it_is_the_shells_path() {
        let titled = |title: &str| WireTerminal {
            title: Some(title.into()),
            shell: "PowerShell".into(),
            ..shell(1, 1)
        };
        let label = |terminal: WireTerminal, preferences: &TerminalPreferences| {
            showing(vec![terminal]).tabs(preferences)[0].label.clone()
        };
        assert_eq!(label(titled("vim"), &preferences()), "vim");
        let windows = "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe";
        assert_eq!(label(titled(windows), &preferences()), "PowerShell");
        assert_eq!(
            label(titled(&"x".repeat(50)), &preferences())
                .chars()
                .count(),
            32
        );
    }

    #[test]
    fn a_line_over_a_terminal_says_what_it_is_when_that_is_not_plain() {
        let mut ended = script(2, "test");
        ended.state = WireTerminalState::Exited { exit_code: Some(1) };
        let model = showing(vec![shell(1, 1), ended, shell(3, 3), shell(4, 3)]);
        assert_eq!(model.header(TerminalId::new(1)), None);
        let header = model.header(TerminalId::new(2)).unwrap();
        assert_eq!((header.name.as_str(), header.restarts), ("test", true));
        assert_eq!(header.detail, "pnpm test");
        assert_eq!(header.ended, Some(("exit 1".into(), Tone::Error)));
        let header = model.header(TerminalId::new(4)).unwrap();
        assert_eq!(
            (header.name.as_str(), header.detail.as_str(), header.tone),
            ("zsh", "/work", None)
        );
    }

    #[test]
    fn closing_asks_about_what_runs_by_its_name() {
        let model = showing(vec![shell(1, 1), script(2, "dev")]);
        let body = |id| model.close_prompt(TerminalId::new(id)).unwrap().body;
        assert!(body(1).contains("a command"));
        assert!(body(2).contains("“dev”"));
        assert_eq!(model.close_prompt(TerminalId::new(3)), None);
    }

    #[test]
    fn a_terminal_threads_own_is_not_in_the_panel() {
        let agent = WireTerminalKind::Agent {
            command: "codex".into(),
        };
        let mut model = TerminalsModel::default();
        model.follow(Some(THREAD), true);
        model.list(THREAD, vec![terminal(1, 1, agent), shell(2, 2)]);
        assert_eq!(
            model.agent_terminal().map(|t| t.terminal_id),
            Some(TerminalId::new(1))
        );
        assert_eq!(labels(&model), [("zsh".into(), true)]);
    }

    #[test]
    fn the_agents_commands_have_a_tab_named_by_the_latest() {
        let mut model = showing(vec![shell(1, 1)]);
        let turns = [turn(vec![
            ran("pnpm test", Some(WireToolStatus::Succeeded), "ok\n"),
            ran("rm -rf /", Some(WireToolStatus::Denied), ""),
            ran(
                "pnpm lint",
                Some(WireToolStatus::Failed),
                "Exit code 2\nbad\nworse",
            ),
        ])];
        assert!(model.agent_ran(&turns));
        assert!(!model.agent_ran(&turns));
        // It does not take the place of a terminal by itself.
        assert_eq!(
            labels(&model),
            [("zsh".into(), true), ("pnpm lint".into(), false)]
        );
        let lint = model.agent_command(2).unwrap();
        assert_eq!(lint.output, "bad\nworse");
        assert_eq!(lint.state, WireBlockState::Finished { exit_code: Some(2) });
        let header = model.agent_header(2, |ms| format!("<{ms}>")).unwrap();
        assert_eq!(header.text, "Run by Claude at <60000> · read-only");
        // At its own time, where that was kept.
        let mut timed = turns.clone();
        if let WireEntry::Tool(call) = &mut timed[0].entries[2] {
            call.started_at_ms = Some(65_000);
            call.id = "again".into();
        }
        assert!(model.agent_ran(&timed));
        let header = model.agent_header(2, |ms| format!("<{ms}>")).unwrap();
        assert_eq!(header.text, "Run by Claude at <65000> · read-only");
        assert_eq!(model.agent_block("again"), Some(2));
        assert_eq!(header.ended, Some(("exit 2".into(), Tone::Error)));
        let (text, blocks) = model.agent_screen();
        assert_eq!(blocks.len(), 2);
        assert!(text.contains("oneiric-prompt:2") && text.contains("bad\r\nworse"));
        let hidden = TerminalPreferences {
            agent_commands: false,
            ..preferences()
        };
        assert_eq!(model.tabs(&hidden).len(), 1);
    }

    #[test]
    fn what_the_agent_printed_only_writes_and_colours() {
        for (text, drawn) in [
            (
                "a\x1b[1;31mred\x1b[0m\r\n\tb",
                "a\x1b[1;31mred\x1b[0m\r\n\tb",
            ),
            // A reset, the alternate screen, a cursor that moves.
            ("a\x1bcb\x1b[?1049hc\x1b[2Jd\x1b[?25me\x1b(0f", "abcdef"),
            // A title, a link, and one that never ends.
            ("a\x1b]0;t\x07b\x1b]8;;http://x\x1b\\c\x1b\\", "abc"),
            ("a\x1b]0;never\nb", "a\nb"),
            ("a\x1b[12", "a"),
            ("a\x07\u{9b}2J\x1b", "a2J"),
        ] {
            assert_eq!(drawable(text, true), drawn, "{text:?}");
        }
        assert_eq!(drawable("a\x1b[1mb", false), "ab");
    }

    #[test]
    fn output_goes_along_with_a_message_as_a_quote() {
        let lint = Excerpt {
            command: Some("pnpm lint".into()),
            exit_code: Some(1),
            output: "a\n```\nb".into(),
        };
        assert_eq!(lint.label(), "pnpm lint · 3 lines");
        assert!(lint.failed());
        let selection = Excerpt {
            command: None,
            exit_code: None,
            output: "one".into(),
        };
        assert_eq!(selection.label(), "Terminal · 1 line");
        assert_eq!(
            message_with("Why?", &[lint.clone(), selection]),
            "Why?\n\nOutput of `pnpm lint` (exit code 1):\n````\na\n```\nb\n````\n\nFrom my \
             terminal:\n```\none\n```"
        );
        assert!(message_with(" ", std::slice::from_ref(&lint)).starts_with("Output of"));
        assert!(
            lint.fix_request()
                .starts_with("`pnpm lint` failed with exit code 1. Fix it.\n\nOutput of")
        );
        let long = Excerpt {
            output: "é".repeat(LONGEST_EXCERPT),
            ..lint.clone()
        };
        let sent = message_with("", &[long]);
        assert!(sent.contains("[the start is left out]") && sent.len() < LONGEST_EXCERPT + 200);

        let mut model = TerminalsModel::default();
        model.attach(THREAD, lint.clone());
        model.attach(THREAD, lint);
        assert_eq!(model.attached(THREAD).len(), 1);
        assert!(model.attached(ThreadId::new(8)).is_empty());
        model.detach(THREAD, 0);
        assert!(model.attached(THREAD).is_empty());
    }

    #[test]
    fn a_running_script_says_so_in_the_menu() {
        let mut model = showing(vec![script(2, "dev")]);
        let listed = ["dev", "test"].map(|name| WireScript {
            name: name.into(),
            command: format!("pnpm {name}"),
        });
        model.show_scripts(THREAD, listed.into(), None);
        let running: Vec<bool> = model.scripts().iter().map(|row| row.running).collect();
        assert_eq!(running, [true, false]);
        model.refused(THREAD, "no".into());
        assert_eq!(model.problem(), Some("no"));
        model.opened(THREAD, TerminalId::new(2));
        assert_eq!(model.problem(), None);
    }

    #[test]
    fn a_dropped_files_path_is_typed_as_its_shell_reads_it() {
        for (path, shell, typed) in [
            ("/a/b.rs", "zsh", "/a/b.rs"),
            ("/it's here", "bash", r"'/it'\''s here'"),
            ("/it's here", "fish", r"'/it\'s here'"),
            (r"C:\a\b.rs", "PowerShell", r"C:\a\b.rs"),
            (r"C:\it's", "PowerShell", r"'C:\it''s'"),
            (r"C:\a b", "cmd", "\"C:\\a b\""),
            (r"C:\a\b.rs", "bash", r"'C:\a\b.rs'"),
            ("/$(x)", "zsh", "'/$(x)'"),
        ] {
            assert_eq!(
                typed_path(path, shell).as_deref(),
                Some(typed),
                "{path} {shell}"
            );
        }
        // Enter is in it.
        assert_eq!(typed_path("/a\nrm", "zsh"), None);
    }
}
