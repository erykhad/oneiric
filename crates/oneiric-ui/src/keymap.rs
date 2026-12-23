//! The app's shortcuts as GPUI has them (ADR 0029): the bindings made from
//! the keymap in effect, and what GPUI says of keys pressed.
//!
//! Every binding of the app is made here, from
//! [`crate::view_model::keymap::COMMANDS`], so the settings window's Keymap
//! page shows what is bound; `tests/it/keymap.rs` holds the sources to it.

use std::rc::Rc;

use gpui::{
    App, Global, KeyBinding, KeyBindingContextPredicate, KeyBindingMetaIndex, KeyContext,
    KeybindingKeystroke, Keystroke, Modifiers, SharedString,
};
use gpui_component::input::ToggleCodeActions;

use crate::terminal::SendKey;
use crate::view_model::keymap::recording::Press;
use crate::view_model::keymap::{Context, Keymap, Keys};

/// Marks the bindings made here, to tell them from gpui-component's (its
/// fields, menus and lists), which stay as they are.
pub const OURS: KeyBindingMetaIndex = KeyBindingMetaIndex(0x6f6e_6569);

/// Keys the window around a terminal binds (moving focus, closing what is
/// open), which are the program's there. No command's: the page does not
/// list them, and a command bound to one comes first.
const PASSED_ON: [&str; 6] = ["tab", "shift-tab", "escape", "enter", "up", "down"];

struct Active(Keymap);

impl Global for Active {}

/// The keymap in effect.
pub fn current(cx: &App) -> Keymap {
    cx.try_global::<Active>()
        .map(|active| active.0.clone())
        .unwrap_or_default()
}

/// Put `keymap` in effect in every window: its keys take the place of the
/// app's bindings before it. Bindings the app did not make stay.
pub fn set(keymap: Keymap, cx: &mut App) {
    let others: Vec<KeyBinding> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|binding| binding.meta() != Some(OURS))
        // A field's own Ctrl+. would come before Stop the agent; no field of
        // the app has code actions.
        .filter(|binding| !binding.action().partial_eq(&ToggleCodeActions))
        .cloned()
        .collect();
    let passed_on = PASSED_ON.iter().filter_map(|key| {
        let action = Box::new(SendKey(key));
        KeyBinding::load(key, action, predicate(Context::Terminal), false, None, cx).ok()
    });
    let commands = keymap.to_bind().into_iter().filter_map(|binding| {
        // Every command's action is registered and its keys can be read
        // (`tests::every_command_is_bound`).
        let action = cx.build_action(binding.command.id, None).ok()?;
        let (keys, context) = (binding.keys.to_string(), predicate(binding.context));
        KeyBinding::load(&keys, action, context, false, None, cx).ok()
    });
    let ours: Vec<KeyBinding> = passed_on
        .chain(commands)
        .map(|binding| binding.with_meta(OURS))
        .collect();
    cx.clear_key_bindings();
    cx.bind_keys(others);
    cx.bind_keys(ours);
    // What shows a key draws it again.
    cx.set_global(Active(keymap));
    cx.refresh_windows();
}

fn predicate(context: Context) -> Option<Rc<KeyBindingContextPredicate>> {
    let predicate = KeyBindingContextPredicate::parse(context.predicate()?);
    predicate.ok().map(Rc::new)
}

/// The key cap of the command `id` now, if it has keys.
pub fn label(id: &str, cx: &App) -> Option<SharedString> {
    let keymap = current(cx);
    let binding = keymap.of(id).next_back()?;
    Some(binding.keys.label().into())
}

/// `modifiers` and `key` as the app's own type.
pub(crate) fn keys(modifiers: &Modifiers, key: &str) -> Keys {
    Keys {
        function: modifiers.function,
        ctrl: modifiers.control,
        alt: modifiers.alt,
        platform: modifiers.platform,
        shift: modifiers.shift,
        key: key.to_owned(),
    }
}

/// `keystroke`, just pressed, as a shortcut would have it.
pub(crate) fn press(keystroke: &Keystroke, cx: &App) -> Press {
    // Windows reports Ctrl+Shift+5 as Ctrl+%: the mapper knows better.
    let mapper = cx.keyboard_mapper().as_ref();
    let bound = KeybindingKeystroke::new_with_mapper(keystroke.clone(), false, mapper);
    let modifiers = &keystroke.modifiers;
    let types = keystroke
        .key_char
        .as_ref()
        .is_some_and(|text| !text.chars().any(char::is_control));
    Press {
        keys: keys(bound.modifiers(), bound.key()),
        types_text: types && modifiers.control == modifiers.alt && !modifiers.platform,
        fields_use: fields_use(keystroke, cx),
    }
}

/// Whether a text field does something with `keystroke` itself: it is
/// deeper in the window than the app's commands, so it comes first.
fn fields_use(keystroke: &Keystroke, cx: &App) -> bool {
    let Ok(field) = KeyContext::parse("Input") else {
        return false;
    };
    cx.all_bindings_for_input(std::slice::from_ref(keystroke))
        .iter()
        .filter(|binding| binding.meta() != Some(OURS))
        .filter_map(KeyBinding::predicate)
        .any(|predicate| predicate.eval(std::slice::from_ref(&field)))
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use gpui_component::input::SelectAll;

    use super::*;
    use crate::view_model::keymap::{Change, command_at, commands};

    fn init(cx: &mut TestAppContext) {
        cx.update(crate::init).unwrap();
    }

    fn count(cx: &App, ours: bool) -> usize {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        keymap
            .bindings()
            .filter(|binding| (binding.meta() == Some(OURS)) == ours)
            .count()
    }

    #[gpui::test]
    fn every_command_is_bound(cx: &mut TestAppContext) {
        init(cx);
        cx.update(|cx| {
            for id in crate::view_model::keymap::COMMAND_IDS {
                assert!(cx.build_action(id, None).is_ok(), "{id} is no action");
            }
            for context in Context::ALL {
                let bound = predicate(context).is_some();
                assert_eq!(bound, context != Context::Anywhere, "{context:?}");
            }
            set(Keymap::default(), cx);
            let commands = Keymap::default().to_bind().len();
            assert_eq!(count(cx, true), commands + PASSED_ON.len());
        });
    }

    /// The contexts are those the views set.
    #[gpui::test]
    fn a_context_is_where_its_view_is(_: &mut TestAppContext) {
        let stack = |contexts: &[&str]| -> Vec<KeyContext> {
            contexts
                .iter()
                .map(|context| KeyContext::parse(context).unwrap())
                .collect()
        };
        let workspace = crate::views::KEY_CONTEXT;
        let panel = crate::views::terminals::PANEL_CONTEXT;
        let terminal = crate::terminal::KEY_CONTEXT;
        let selection = format!("{terminal} selection");
        let settings = crate::views::settings::KEY_CONTEXT;
        // Where the keyboard is, and the contexts that apply there.
        let places = [
            (
                stack(&[workspace]),
                vec![
                    Context::Workspace,
                    Context::OutsideTerminals,
                    Context::OutsideFields,
                ],
            ),
            (
                stack(&[workspace, "Input"]),
                vec![Context::Workspace, Context::OutsideTerminals],
            ),
            (
                stack(&[workspace, panel]),
                vec![
                    Context::Workspace,
                    Context::OutsideTerminals,
                    Context::OutsideFields,
                    Context::TerminalPanel,
                ],
            ),
            (
                stack(&[workspace, panel, terminal]),
                vec![
                    Context::Workspace,
                    Context::TerminalPanel,
                    Context::Terminal,
                ],
            ),
            (
                stack(&[workspace, panel, &selection]),
                vec![
                    Context::Workspace,
                    Context::TerminalPanel,
                    Context::Terminal,
                    Context::TerminalSelection,
                ],
            ),
            (stack(&[settings, "Input"]), vec![Context::SettingsWindow]),
        ];
        for (stack, expected) in places {
            let applying: Vec<Context> = Context::ALL
                .into_iter()
                .filter(|context| {
                    predicate(*context)
                        .is_some_and(|predicate| predicate.depth_of(&stack).is_some())
                })
                .collect();
            assert_eq!(applying, expected, "{stack:?}");
        }
    }

    /// A new keymap replaces the app's keys and leaves the fields' and
    /// menus' as they were, however often one is set.
    #[gpui::test]
    fn others_bindings_stay(cx: &mut TestAppContext) {
        init(cx);
        cx.update(|cx| {
            set(Keymap::default(), cx);
            let (ours, others) = (count(cx, true), count(cx, false));
            assert!(others > 50, "gpui-component binds its fields and menus");
            let none = Keymap::with_changes(&[Change {
                context: Context::Anywhere,
                keys: Keys::parse("f2").unwrap(),
                command: None,
            }]);
            set(none.clone(), cx);
            assert_eq!((count(cx, true), count(cx, false)), (ours - 1, others));
            assert_eq!(current(cx), none);
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            assert!(keymap.bindings_for_action(&SelectAll).next().is_some());
        });
    }

    #[gpui::test]
    fn a_label_is_the_keys_in_effect(cx: &mut TestAppContext) {
        init(cx);
        cx.update(|cx| {
            let palette = commands::COMMAND_PALETTE;
            let default = label(palette, cx).unwrap();
            let keymap = Keymap::with_changes(&[Change {
                context: Context::OutsideTerminals,
                keys: Keys::parse("ctrl-alt-j").unwrap(),
                command: command_at(palette),
            }]);
            set(keymap.clone(), cx);
            assert_ne!(label(palette, cx).unwrap(), default);
            let gone = keymap.of(palette).cloned().collect::<Vec<_>>();
            let gone = gone
                .iter()
                .fold(keymap, |keymap, binding| keymap.without(binding));
            set(gone, cx);
            assert_eq!(label(palette, cx), None);
        });
    }

    #[gpui::test]
    fn a_press_says_what_the_keys_do_already(cx: &mut TestAppContext) {
        init(cx);
        cx.update(|cx| {
            set(Keymap::default(), cx);
            let read = |text: &'static str, typed: Option<&str>| {
                let keystroke = Keystroke {
                    key_char: typed.map(str::to_owned),
                    ..Keystroke::parse(text).unwrap()
                };
                press(&keystroke, cx)
            };
            let select_all = if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            };
            assert!(read(select_all, None).fields_use);
            let free = read("ctrl-alt-j", None);
            assert!(!free.fields_use && !free.types_text);
            assert_eq!(free.keys, Keys::parse("ctrl-alt-j").unwrap());
            // AltGr+Q on a German keyboard.
            assert!(read("ctrl-alt-q", Some("@")).types_text);
            assert!(read("a", Some("a")).types_text);
            assert!(!read("ctrl-a", Some("a")).types_text);
        });
    }
}
