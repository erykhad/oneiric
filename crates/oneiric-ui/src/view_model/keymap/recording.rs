//! Changing a shortcut on the Keymap page: the next keys pressed are the
//! command's, unless they are another's already, which is asked about
//! first.

use super::{Binding, Command, Context, Keymap, Keys, MAC};

/// Keys as they were pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Press {
    pub keys: Keys,
    /// They type text although Ctrl and Alt are held, as AltGr does.
    pub types_text: bool,
    /// A text field takes them itself.
    pub fields_use: bool,
}

/// What came of a key press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pressed {
    /// It still waits, for keys or for an answer.
    Waiting,
    /// It is over, and changed nothing.
    Cancelled,
    /// It is over; this is the keymap now.
    Changed(Keymap),
}

/// A command whose shortcut is being changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    command: &'static Command,
    /// The shortcut the new keys take the place of; `None` adds one.
    replaces: Option<Binding>,
    /// Why the last keys pressed cannot be a shortcut.
    refused: Option<String>,
    asking: Option<Asking>,
}

/// Going on would cost something: what, and the keymap it would make.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asking {
    text: String,
    keymap: Keymap,
}

impl Recording {
    /// Wait for the keys that take the place of `replaces`, or are one more
    /// of `command`'s.
    pub fn new(command: &'static Command, replaces: Option<Binding>) -> Self {
        Self {
            command,
            replaces,
            refused: None,
            asking: None,
        }
    }

    /// Reset `command`: the keymap that makes, or the question to ask first
    /// if its default keys are another's now. `None` if it has them.
    pub fn reset(command: &'static Command, keymap: &Keymap) -> Option<Result<Keymap, Self>> {
        let reset = keymap.reset(command)?;
        let cost = reset
            .of(command.id)
            .find_map(|binding| cost(keymap, binding, false));
        Some(match cost {
            None => Ok(reset),
            Some(text) => Err(Self {
                asking: Some(Asking {
                    text,
                    keymap: reset,
                }),
                ..Self::new(command, None)
            }),
        })
    }

    pub fn command(&self) -> &'static Command {
        self.command
    }

    pub fn replaces(&self) -> Option<&Binding> {
        self.replaces.as_ref()
    }

    /// It waits for an answer, not for keys.
    pub fn is_asking(&self) -> bool {
        self.asking.is_some()
    }

    /// What it says, and whether that is a warning: what to do, or what is
    /// in the way.
    pub fn prompt(&self) -> (String, bool) {
        match (&self.asking, &self.refused) {
            (Some(asking), _) => (asking.text.clone(), true),
            (None, Some(refused)) => (refused.clone(), true),
            (None, None) => ("Press the new keys. Esc cancels.".to_owned(), false),
        }
    }

    /// Keys were pressed while `keymap` was in effect. Esc always cancels,
    /// Enter goes on where it asks, and others are the command's.
    pub fn press(&mut self, press: &Press, keymap: &Keymap) -> Pressed {
        if press.keys.is("escape") {
            return Pressed::Cancelled;
        }
        let asked = self.asking.take();
        if let Some(asked) = asked.filter(|_| press.keys.is("enter")) {
            return Pressed::Changed(asked.keymap);
        }
        self.refused = refusal(press);
        if self.refused.is_some() {
            return Pressed::Waiting;
        }
        let replaces = self.replaces.as_ref();
        let binding = Binding {
            command: self.command,
            context: replaces.map_or(self.command.context, |binding| binding.context),
            keys: press.keys.clone(),
        };
        let mut changed = replaces.map_or_else(|| keymap.clone(), |old| keymap.without(old));
        changed.bind(binding.clone());
        if changed == *keymap {
            return Pressed::Cancelled;
        }
        match cost(keymap, &binding, press.fields_use) {
            None => Pressed::Changed(changed),
            Some(text) => {
                self.asking = Some(Asking {
                    text,
                    keymap: changed,
                });
                Pressed::Waiting
            }
        }
    }

    /// The keymap that going on with what it asks about makes.
    pub fn go_on(self) -> Option<Keymap> {
        self.asking.map(|asking| asking.keymap)
    }

    /// `keymap` without the shortcut being changed; `None` if one is being
    /// added.
    pub fn unassign(&self, keymap: &Keymap) -> Option<Keymap> {
        let binding = self.replaces.as_ref()?;
        Some(keymap.without(binding))
    }
}

/// Why these keys cannot be a shortcut.
fn refusal(press: &Press) -> Option<String> {
    let keys = &press.keys;
    let label = keys.label();
    if press.types_text || keys.types_text() {
        let hold = if MAC { "⌘ or ⌃" } else { "Ctrl or Alt" };
        return Some(format!("{label} types text. Hold {hold} and press it."));
    }
    let shift_tab = Keys::parse("shift-tab").as_ref() == Some(keys);
    let moves = ["enter", "tab", "up", "down", "left", "right"]
        .iter()
        .any(|key| keys.is(key));
    (moves || shift_tab).then(|| format!("{label} moves around or chooses. Press other keys."))
}

/// What giving `binding` its keys costs in `keymap`, for people.
fn cost(keymap: &Keymap, binding: &Binding, fields_use: bool) -> Option<String> {
    let clash = clash(keymap, binding);
    if !fields_use || !binding.context.has_fields() {
        return clash;
    }
    let label = binding.keys.label();
    if binding.context == Context::Anywhere {
        // A binding for everywhere comes before a field's own.
        let lost = format!("{label} edits text, and text fields would lose it.");
        return Some(clash.map_or(lost.clone(), |clash| format!("{lost} {clash}")));
    }
    clash.or_else(|| {
        Some(format!(
            "{label} edits text, so this would not work while you type in a field."
        ))
    })
}

/// The other commands that have `binding`'s keys in `keymap`, for people.
fn clash(keymap: &Keymap, binding: &Binding) -> Option<String> {
    let label = binding.keys.label();
    let context = binding.context;
    let (lost, shared): (Vec<&Binding>, Vec<&Binding>) = keymap
        .clashes(binding.command, context, &binding.keys)
        .into_iter()
        .partition(|other| context.takes_from(other.context));
    let names = |bindings: &[&Binding]| {
        let mut names: Vec<String> = bindings
            .iter()
            .map(|other| format!("“{}”", other.command.title))
            .collect();
        names.dedup();
        names.join(" and ")
    };
    if !lost.is_empty() {
        let lost = names(&lost);
        return Some(format!("{label} is used by {lost}, which would lose it."));
    }
    if let Some(other) = shared.first() {
        // The narrower of the two has the keys where both apply.
        let (place, does) = if context.beats(other.context) {
            (context.place(), "do this")
        } else {
            (other.context.place(), "still do that")
        };
        return Some(format!(
            "{label} is used by {}. It would {does} {place}.",
            names(&shared)
        ));
    }
    None
}
