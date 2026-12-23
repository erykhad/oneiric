//! Every command a key can be bound to, with its default keys. To add one:
//! a line in [`COMMANDS`] named as its GPUI action is
//! (`workspace::NewThread`); the binding, the Keymap page and the search
//! follow from it.

use super::{Binding, Context, Keys};

/// The headings of the Keymap page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    App,
    Threads,
    Panels,
    TerminalPanel,
    Terminal,
    Settings,
}

impl Group {
    pub const fn label(self) -> &'static str {
        match self {
            Self::App => "App",
            Self::Threads => "Projects and threads",
            Self::Panels => "Panels",
            Self::TerminalPanel => "Terminal panel",
            Self::Terminal => "In a terminal",
            Self::Settings => "Settings window",
        }
    }
}

/// The platforms a default key is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum On {
    Every,
    Mac,
    Others,
}

/// A default key: `secondary` is Cmd on macOS and Ctrl elsewhere.
type DefaultKey = (On, Context, &'static str);

/// Something the app does that a key can be bound to.
#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    /// Its action's name, which the keymap file uses.
    pub id: &'static str,
    pub title: &'static str,
    /// What the title does not say; may be empty.
    pub about: &'static str,
    pub group: Group,
    /// Where keys added to it work.
    pub context: Context,
    defaults: &'static [DefaultKey],
}

impl Command {
    pub(super) fn default_bindings(&'static self, mac: bool) -> Vec<Binding> {
        self.defaults
            .iter()
            .filter(|(on, ..)| match on {
                On::Every => true,
                On::Mac => mac,
                On::Others => !mac,
            })
            .filter_map(|(_, context, keys)| {
                Some(Binding {
                    command: self,
                    context: *context,
                    keys: Keys::parse_for(keys, mac)?,
                })
            })
            .collect()
    }

    /// How many default keys are written for the platform, readable or not.
    #[cfg(test)]
    pub(super) fn written(&self, mac: bool) -> usize {
        let other = if mac { On::Others } else { On::Mac };
        self.defaults.iter().filter(|(on, ..)| *on != other).count()
    }
}

pub const OPEN_SETTINGS: &str = "oneiric::OpenSettings";
pub const COMMAND_PALETTE: &str = "workspace::CommandPalette";
pub const ADD_PROJECT: &str = "workspace::AddProject";
pub const NEW_THREAD: &str = "workspace::NewThread";
pub const FIND_SETTING: &str = "settings::FocusSearch";

const fn command(
    group: Group,
    context: Context,
    id: &'static str,
    title: &'static str,
    about: &'static str,
    defaults: &'static [DefaultKey],
) -> Command {
    Command {
        id,
        title,
        about,
        group,
        context,
        defaults,
    }
}

/// Every command, in the page's order: group by group.
pub static COMMANDS: &[Command] = {
    use Context::{
        Anywhere, OutsideFields, OutsideTerminals, SettingsWindow, Terminal, TerminalPanel,
        TerminalSelection, Workspace,
    };
    use On::{Every, Mac, Others};
    &[
        command(
            Group::App,
            Anywhere,
            OPEN_SETTINGS,
            "Open settings",
            "The account menu opens them too.",
            &[(Every, Anywhere, "secondary-,")],
        ),
        command(
            Group::App,
            OutsideTerminals,
            COMMAND_PALETTE,
            "Command palette",
            "Finds a thread or runs a command.",
            &[(Every, OutsideTerminals, "secondary-k")],
        ),
        command(
            Group::App,
            OutsideTerminals,
            "workspace::Quit",
            "Quit Oneiric",
            "",
            &[],
        ),
        command(
            Group::Threads,
            OutsideTerminals,
            NEW_THREAD,
            "New thread",
            "",
            &[],
        ),
        command(
            Group::Threads,
            OutsideTerminals,
            ADD_PROJECT,
            "Add project",
            "",
            &[(Every, OutsideTerminals, "secondary-o")],
        ),
        command(
            Group::Threads,
            OutsideTerminals,
            "workspace::Rename",
            "Rename",
            "The thread shown, or the project a new thread is written in.",
            &[(Every, OutsideTerminals, "f2")],
        ),
        // These two and the archive's below are Zed's sidebar keys.
        command(
            Group::Threads,
            OutsideFields,
            "workspace::ArchiveThread",
            "Archive thread",
            "The thread shown, while you are not typing.",
            &[(Every, OutsideFields, "shift-backspace")],
        ),
        command(
            Group::Threads,
            OutsideFields,
            "workspace::Delete",
            "Delete thread",
            "The thread shown, after asking.",
            &[
                (Every, OutsideTerminals, "delete"),
                (Mac, OutsideFields, "cmd-shift-backspace"),
                (Others, OutsideFields, "ctrl-backspace"),
            ],
        ),
        command(
            Group::Threads,
            OutsideTerminals,
            "workspace::StopTurn",
            "Stop the agent",
            "Ends the turn the thread shown is running.",
            &[(Every, OutsideTerminals, "secondary-.")],
        ),
        command(
            Group::Panels,
            OutsideTerminals,
            "workspace::ToggleSidebar",
            "Toggle sidebar",
            "",
            &[],
        ),
        command(
            Group::Panels,
            OutsideTerminals,
            "workspace::ToggleArchive",
            "Toggle archive",
            "",
            &[(Every, OutsideTerminals, "secondary-g")],
        ),
        command(
            Group::Panels,
            OutsideTerminals,
            "workspace::ToggleRightPanel",
            "Toggle right panel",
            "",
            &[],
        ),
        command(
            Group::Panels,
            Workspace,
            "terminal_panel::ToggleTerminal",
            "Toggle terminal",
            "Works inside a terminal too.",
            &[(Every, Workspace, "ctrl-`")],
        ),
        command(
            Group::TerminalPanel,
            Workspace,
            "terminal_panel::NewTerminal",
            "New terminal",
            "Works outside the panel too.",
            &[
                (Every, Workspace, "ctrl-shift-`"),
                (Mac, TerminalPanel, "cmd-t"),
            ],
        ),
        command(
            Group::TerminalPanel,
            TerminalPanel,
            "terminal_panel::SplitTerminal",
            "Split terminal",
            "",
            &[
                (Mac, TerminalPanel, "cmd-d"),
                (Others, TerminalPanel, "ctrl-shift-5"),
            ],
        ),
        command(
            Group::TerminalPanel,
            TerminalPanel,
            "terminal_panel::CloseTerminal",
            "Close terminal",
            "",
            &[
                (Mac, TerminalPanel, "cmd-w"),
                (Others, TerminalPanel, "ctrl-shift-w"),
            ],
        ),
        command(
            Group::TerminalPanel,
            TerminalPanel,
            "terminal_panel::NextTerminalTab",
            "Next terminal tab",
            "",
            &[(Every, TerminalPanel, "ctrl-pagedown")],
        ),
        command(
            Group::TerminalPanel,
            TerminalPanel,
            "terminal_panel::PreviousTerminalTab",
            "Previous terminal tab",
            "",
            &[(Every, TerminalPanel, "ctrl-pageup")],
        ),
        // A terminal's keys, as Zed has them: copying takes Shift, since
        // Ctrl+C interrupts, unless something is selected.
        command(
            Group::Terminal,
            Terminal,
            "terminal::Copy",
            "Copy",
            "The text selected in the terminal.",
            &[
                (Every, Terminal, "ctrl-insert"),
                (Mac, Terminal, "cmd-c"),
                (Others, TerminalSelection, "ctrl-c"),
                (Others, Terminal, "ctrl-shift-c"),
            ],
        ),
        command(
            Group::Terminal,
            Terminal,
            "terminal::Paste",
            "Paste",
            "Types what is on the clipboard.",
            &[
                (Every, Terminal, "shift-insert"),
                (Mac, Terminal, "cmd-v"),
                (Others, Terminal, "ctrl-v"),
                (Others, Terminal, "ctrl-shift-v"),
            ],
        ),
        command(
            Group::Terminal,
            Terminal,
            "terminal::SelectAll",
            "Select all",
            "Including what scrolled off the screen.",
            &[(Mac, Terminal, "cmd-a"), (Others, Terminal, "ctrl-shift-a")],
        ),
        command(
            Group::Terminal,
            Terminal,
            "terminal::Clear",
            "Clear",
            "The screen, and what scrolled off it.",
            &[(Mac, Terminal, "cmd-k"), (Others, Terminal, "ctrl-shift-l")],
        ),
        command(
            Group::Terminal,
            Terminal,
            "terminal::ScrollPageUp",
            "Scroll up a page",
            "",
            &[(Every, Terminal, "shift-pageup")],
        ),
        command(
            Group::Terminal,
            Terminal,
            "terminal::ScrollPageDown",
            "Scroll down a page",
            "",
            &[(Every, Terminal, "shift-pagedown")],
        ),
        command(
            Group::Terminal,
            Terminal,
            "terminal::ScrollLineUp",
            "Scroll up a line",
            "",
            &[(Every, Terminal, "shift-up")],
        ),
        command(
            Group::Terminal,
            Terminal,
            "terminal::ScrollLineDown",
            "Scroll down a line",
            "",
            &[(Every, Terminal, "shift-down")],
        ),
        command(
            Group::Terminal,
            Terminal,
            "terminal::ScrollToTop",
            "Scroll to the top",
            "",
            &[(Every, Terminal, "shift-home")],
        ),
        command(
            Group::Terminal,
            Terminal,
            "terminal::ScrollToBottom",
            "Scroll to the bottom",
            "",
            &[(Every, Terminal, "shift-end")],
        ),
        command(
            Group::Settings,
            SettingsWindow,
            FIND_SETTING,
            "Find a setting",
            "",
            &[(Every, SettingsWindow, "secondary-f")],
        ),
        command(
            Group::Settings,
            SettingsWindow,
            "settings::CloseSettings",
            "Close settings",
            "",
            &[(Every, SettingsWindow, "escape")],
        ),
    ]
};

/// Every command's id, in order.
pub static COMMAND_IDS: [&str; COMMANDS.len()] = {
    let mut ids = [""; COMMANDS.len()];
    let mut at = 0;
    while at < ids.len() {
        ids[at] = COMMANDS[at].id;
        at += 1;
    }
    ids
};

/// The command with this id.
pub fn command_at(id: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|command| command.id == id)
}
