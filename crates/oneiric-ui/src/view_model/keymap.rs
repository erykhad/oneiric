//! The app's keyboard shortcuts (ADR 0029): the keymap in effect
//! ([`Keymap`], the default keys with the user's changes over them) and
//! where each key works ([`Context`]).
//!
//! [`COMMANDS`] is the only place the app's shortcuts are written:
//! `oneiric_ui::keymap` makes GPUI's bindings from it, and the settings
//! window's Keymap page lists it. Keys that are no command's (what a
//! terminal passes to its program, editing in a field, a menu's arrows) are
//! not here.

pub mod commands;
pub mod keys;
pub mod recording;

pub use commands::{COMMAND_IDS, COMMANDS, Command, Group, command_at};
pub use keys::Keys;

/// The app runs on macOS, whose shortcuts and key names are its own.
const MAC: bool = cfg!(target_os = "macos");

/// Where a shortcut works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Context {
    Anywhere,
    /// The main window, also while a terminal has the keyboard.
    Workspace,
    /// The main window but for its terminals, whose programs may know the
    /// key.
    OutsideTerminals,
    /// Nor in a text field, where the key edits.
    OutsideFields,
    TerminalPanel,
    Terminal,
    /// A terminal with something selected.
    TerminalSelection,
    SettingsWindow,
}

/// What can have the keyboard, one bit each.
mod place {
    pub(super) const WORKSPACE: u8 = 1;
    pub(super) const FIELD: u8 = 1 << 1;
    pub(super) const PANEL: u8 = 1 << 2;
    pub(super) const TERMINAL: u8 = 1 << 3;
    pub(super) const SELECTION: u8 = 1 << 4;
    pub(super) const SETTINGS: u8 = 1 << 5;
    pub(super) const SETTINGS_FIELD: u8 = 1 << 6;
}

impl Context {
    pub const ALL: [Self; 8] = [
        Self::Anywhere,
        Self::Workspace,
        Self::OutsideTerminals,
        Self::OutsideFields,
        Self::TerminalPanel,
        Self::Terminal,
        Self::TerminalSelection,
        Self::SettingsWindow,
    ];

    /// As GPUI and the keymap file spell it; `None` is anywhere.
    pub fn predicate(self) -> Option<&'static str> {
        match self {
            Self::Anywhere => None,
            Self::Workspace => Some("Workspace"),
            Self::OutsideTerminals => Some("Workspace && !Terminal"),
            Self::OutsideFields => Some("Workspace && !Input && !Terminal"),
            Self::TerminalPanel => Some("TerminalPanel"),
            Self::Terminal => Some("Terminal"),
            Self::TerminalSelection => Some("Terminal && selection"),
            Self::SettingsWindow => Some("SettingsWindow"),
        }
    }

    /// The context the keymap file spells `predicate`, however it spaces it.
    pub fn from_predicate(predicate: Option<&str>) -> Option<Self> {
        let bare = |text: &str| -> String { text.chars().filter(|c| !c.is_whitespace()).collect() };
        let wanted = predicate.map(bare).filter(|text| !text.is_empty());
        Self::ALL
            .into_iter()
            .find(|context| context.predicate().map(bare) == wanted)
    }

    /// Where it is, to end a sentence.
    pub fn place(self) -> &'static str {
        match self {
            Self::Anywhere => "everywhere",
            Self::Workspace => "in the main window",
            Self::OutsideTerminals => "outside terminals",
            Self::OutsideFields => "outside terminals and text fields",
            Self::TerminalPanel => "in the terminal panel",
            Self::Terminal => "in a terminal",
            Self::TerminalSelection => "in a terminal with text selected",
            Self::SettingsWindow => "in the settings window",
        }
    }

    fn places(self) -> u8 {
        use place::{FIELD, PANEL, SELECTION, SETTINGS, SETTINGS_FIELD, TERMINAL, WORKSPACE};
        match self {
            Self::Anywhere => u8::MAX,
            Self::Workspace => WORKSPACE | FIELD | PANEL | TERMINAL | SELECTION,
            Self::OutsideTerminals => WORKSPACE | FIELD | PANEL,
            Self::OutsideFields => WORKSPACE | PANEL,
            Self::TerminalPanel => PANEL | TERMINAL | SELECTION,
            Self::Terminal => TERMINAL | SELECTION,
            Self::TerminalSelection => SELECTION,
            Self::SettingsWindow => SETTINGS | SETTINGS_FIELD,
        }
    }

    /// Some place is in both.
    fn overlaps(self, other: Self) -> bool {
        self.places() & other.places() != 0
    }

    /// Every place of `other` is in it.
    fn covers(self, other: Self) -> bool {
        other.places() & !self.places() == 0
    }

    /// It has a place where text is typed into a field.
    pub fn has_fields(self) -> bool {
        self.places() & (place::FIELD | place::SETTINGS_FIELD) != 0
    }

    /// Which of two shortcuts with the same keys GPUI runs where both apply:
    /// the higher. A key bound anywhere comes first, then the one deeper in
    /// the window; at the same depth the one bound later, which
    /// [`Keymap::to_bind`] sees to.
    fn rank(self) -> u8 {
        match self {
            Self::Workspace | Self::SettingsWindow => 0,
            Self::OutsideTerminals => 1,
            Self::OutsideFields => 2,
            Self::TerminalPanel => 3,
            Self::Terminal => 4,
            Self::TerminalSelection => 5,
            Self::Anywhere => 6,
        }
    }

    /// The same keys do its command, not `other`'s, where both apply.
    fn beats(self, other: Self) -> bool {
        self.rank() > other.rank()
    }

    /// A shortcut of `other` could never be used again once its keys do
    /// something else here, or would keep them from it.
    fn takes_from(self, other: Self) -> bool {
        self.covers(other) || other == Self::Anywhere
    }
}

/// Keys that do a command, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub command: &'static Command,
    pub context: Context,
    pub keys: Keys,
}

impl Binding {
    fn is_default(&self) -> bool {
        self.command.default_bindings(MAC).contains(self)
    }
}

/// One change to the default keys, as the keymap file holds it: in
/// `context`, `keys` do `command`, or nothing (`None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub context: Context,
    pub keys: Keys,
    pub command: Option<&'static Command>,
}

/// The shortcuts in effect. In one context, keys do one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    /// Command by command, each one's default keys first ([`Self::sorted`]).
    bindings: Vec<Binding>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::default_for(MAC)
    }
}

impl Keymap {
    fn default_for(mac: bool) -> Self {
        let bindings = COMMANDS
            .iter()
            .flat_map(|command| command.default_bindings(mac))
            .collect();
        Self { bindings }
    }

    /// The default keys with `changes` over them, in whatever order. Keys
    /// given to a command in a context are no other's there; keys that do
    /// nothing take the default keys out of every context theirs covers. Of
    /// two changes to the same keys in the same context the last counts.
    pub fn with_changes(changes: &[Change]) -> Self {
        let changes: Vec<&Change> = changes
            .iter()
            .enumerate()
            .filter(|(at, change)| {
                !changes[at + 1..]
                    .iter()
                    .any(|later| later.context == change.context && later.keys == change.keys)
            })
            .map(|(_, change)| change)
            .collect();
        let mut bindings = Self::default().bindings;
        bindings.retain(|binding| {
            !changes.iter().any(|change| {
                change.keys == binding.keys
                    && (change.context == binding.context
                        || (change.command.is_none() && change.context.covers(binding.context)))
            })
        });
        bindings.extend(changes.iter().filter_map(|change| {
            Some(Binding {
                command: change.command?,
                context: change.context,
                keys: change.keys.clone(),
            })
        }));
        Self::sorted(&bindings)
    }

    /// What of it is not the default, the least that says so.
    pub fn changes(&self) -> Vec<Change> {
        let gone = Self::default().bindings.into_iter().filter(|default| {
            !self
                .bindings
                .iter()
                .any(|binding| binding.context == default.context && binding.keys == default.keys)
        });
        let gone = gone.map(|default| Change {
            context: default.context,
            keys: default.keys,
            command: None,
        });
        let given = self
            .bindings
            .iter()
            .filter(|binding| !binding.is_default())
            .map(|binding| Change {
                context: binding.context,
                keys: binding.keys.clone(),
                command: Some(binding.command),
            });
        gone.chain(given).collect()
    }

    /// The same shortcuts are always in the same order, so keymaps compare.
    fn sorted(bindings: &[Binding]) -> Self {
        let mut sorted = Vec::with_capacity(bindings.len());
        for command in COMMANDS {
            let defaults = command.default_bindings(MAC);
            let (kept, mut given): (Vec<Binding>, Vec<Binding>) = bindings
                .iter()
                .filter(|binding| binding.command == command)
                .cloned()
                .partition(|binding| defaults.contains(binding));
            sorted.extend(
                defaults
                    .into_iter()
                    .filter(|binding| kept.contains(binding)),
            );
            given.sort_by_key(|binding| (binding.keys.to_string(), binding.context.predicate()));
            sorted.extend(given);
        }
        Self { bindings: sorted }
    }

    /// The keys of the command `id`.
    pub fn of(&self, id: &str) -> impl DoubleEndedIterator<Item = &Binding> {
        self.bindings
            .iter()
            .filter(move |binding| binding.command.id == id)
    }

    /// Every shortcut in the order to bind them: what GPUI is to prefer
    /// comes last.
    pub fn to_bind(&self) -> Vec<&Binding> {
        let mut bindings: Vec<&Binding> = self.bindings.iter().collect();
        bindings.sort_by_key(|binding| {
            let given = !binding.is_default();
            (binding.context.rank(), given)
        });
        bindings
    }

    pub fn is_changed(&self, command: &'static Command) -> bool {
        let defaults = command.default_bindings(MAC);
        !self.of(command.id).eq(defaults.iter())
    }

    /// How many commands are not at their default keys.
    pub fn changed(&self) -> usize {
        COMMANDS
            .iter()
            .filter(|command| self.is_changed(command))
            .count()
    }

    /// The other commands' shortcuts with `keys` somewhere in `context`.
    fn clashes(&self, command: &Command, context: Context, keys: &Keys) -> Vec<&Binding> {
        self.bindings
            .iter()
            .filter(|other| {
                other.command != command && other.keys == *keys && other.context.overlaps(context)
            })
            .collect()
    }

    /// Add `added`, taking its keys from the shortcuts that could then
    /// never be used ([`Context::takes_from`]).
    fn bind(&mut self, added: Binding) {
        self.bindings.retain(|other| {
            let gone = if other.command == added.command {
                other.context == added.context
            } else {
                added.context.takes_from(other.context)
            };
            other.keys != added.keys || !gone
        });
        self.bindings.push(added);
        *self = Self::sorted(&self.bindings);
    }

    /// It without `binding`.
    #[must_use]
    pub fn without(&self, binding: &Binding) -> Self {
        let mut keymap = self.clone();
        keymap.bindings.retain(|other| other != binding);
        keymap
    }

    /// It with `command` at its default keys, which it takes back from
    /// whatever has them; `None` if it has them.
    pub fn reset(&self, command: &'static Command) -> Option<Self> {
        if !self.is_changed(command) {
            return None;
        }
        let mut keymap = self.clone();
        keymap.bindings.retain(|binding| binding.command != command);
        for default in command.default_bindings(MAC) {
            keymap.bind(default);
        }
        Some(keymap)
    }

    /// Where another command has `command`'s keys although both have them,
    /// said for people, and whether one of its shortcuts never works.
    pub fn overruled(&self, command: &Command) -> Option<(String, bool)> {
        self.of(command.id).find_map(|binding| {
            let other = self
                .clashes(command, binding.context, &binding.keys)
                .into_iter()
                .find(|other| other.context.beats(binding.context))?;
            let text = format!(
                "{} does “{}” {}.",
                binding.keys.label(),
                other.command.title,
                other.context.place()
            );
            Some((text, other.context == Context::Anywhere))
        })
    }
}

#[cfg(test)]
mod tests;
