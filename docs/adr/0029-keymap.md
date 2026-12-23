# 0029: Shortcuts come from one table of commands; the user's changes are a `keymap.json` in Zed's format

Status: accepted (2026-12-23)

## Context

ADR 0006 put keybindings on the client, in a desktop `keymap.json`. Until
now every view made its own GPUI bindings from constants, key caps showed
those constants, and nothing listed or changed a shortcut.

Zed's keymap editor is the reference: a table of actions with their keys and
contexts, keys recorded by pressing them, and a JSONC file of
`{ "context", "bindings" }` sections that is as much for hands as for the
editor. GPUI matches a key against context predicates along the focus path:
a binding without a context comes first, then the one deepest in the
window, then, at the same depth, the one bound last.

Windows reports a shifted digit or sign as the character it types:
Ctrl+Shift+5 arrives as `ctrl-%`. `KeyBinding::new` binds what is written,
so the split and new terminal shortcuts could not be pressed there;
`KeyBinding::load` asks the keyboard's layout.

## Decision

- **One table.** `view_model::keymap::COMMANDS` holds every command: its id
  (the GPUI action's name, which builds the action), title, group, context
  and default keys per platform. `oneiric_ui::keymap` alone makes GPUI's
  bindings from it. A test reads the sources for bindings made elsewhere,
  and another compares the running app's bindings and actions with the
  table. Keys that are no command's are not listed: what a terminal passes
  to its program, editing in a field, a menu's arrows, Enter and Esc on a
  card or in the composer.
- **A new keymap replaces only the app's bindings.** They carry a mark
  (`KeyBinding::meta`); GPUI's keymap is cleared and gets back
  gpui-component's own (fields, menus, lists) and then the new ones. One of
  gpui-component's is left out: Ctrl+. for a field's code actions, which no
  field here has and which hid the key that stops the agent.
- **Contexts are a closed set** (`Context`), each a predicate and the places
  it covers, so whether two shortcuts overlap is known without a window.
- **Changing one on the page.** A click on a key cap takes the next keys
  pressed, before any shortcut or field (`App::intercept_keystrokes`); Esc
  always cancels, so it cannot be recorded there. Refused are keys that type
  text (AltGr's too) and Enter, Tab and the arrows alone, which move
  around. Keys another command has where this one acts are asked about,
  naming it. Going on takes them from it when it could never use them
  again; where both can live, the narrower context wins there and the page
  says so under the other. Keys a text field uses itself are asked about
  too, since the field comes first. A reset that would take keys back asks
  in the same way.
- **The file is Zed's.** `keymap.json`, beside `desktop.json`, a JSONC array
  of sections; `null` takes a default key away. Only what differs from the
  defaults is there, so a later default reaches whoever did not change it.
  Its lines count whatever their order: a line is a key in a context, and
  the last of two for the same wins. `null` takes the key from every
  default in a context its own covers.
- **The window edits the lines it must** and keeps the rest, comments and
  lines it cannot use included. An entry that cannot be used costs only
  itself and is said on the page. A file that does not parse is never
  overwritten: a change then applies until the app closes and the page says
  why. Nor is a file that changed since it was read: the page then shows
  what it says now.
- **It is read again when a window of the app is activated**, so an edit in
  another program is used when the user comes back.
- **What shows a key asks the keymap** (`keymap::label`, or the binding of
  an action in a tooltip or menu), never a constant.
- **Locked out of nothing.** The account menu opens the settings whatever
  is bound, and Reset all asks in the page.

## Considered options

- **Contexts as free predicates, as in Zed.** Rejected for now: the page
  could not say where such a shortcut works or what it overlaps. A context
  the app does not have is reported.
- **Any registered action in the file.** Rejected for the same reason:
  a shortcut the page does not show could not be found or undone there.
- **Key sequences (`ctrl-k ctrl-s`).** GPUI can bind them, but recording
  needs a way to say that the first stroke is not all, and every key that
  starts one waits a second. An entry with two strokes is reported.
- **Keys kept in `desktop.json`.** Rejected: ADR 0006 already gave them a
  file, and Zed's format in a file of its own can be shared.
- **Watching the file.** Reading it on activation does the same for a
  person's edits without a watcher.

## Consequences

- A new command is one line in the table; without it the tests fail.
- The user's changes do not sync between machines: the file is this
  device's. Zed's own `keymap.json` can be a source of lines, not copied
  whole, since the actions and contexts are this app's.
