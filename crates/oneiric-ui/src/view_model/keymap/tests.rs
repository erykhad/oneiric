use super::commands::{ADD_PROJECT, NEW_THREAD, OPEN_SETTINGS};
use super::recording::{Press, Pressed, Recording};
use super::*;

const PALETTE: &str = commands::COMMAND_PALETTE;
const CLOSE_TERMINAL: &str = "terminal_panel::CloseTerminal";
const COPY: &str = "terminal::Copy";

fn keys(text: &str) -> Keys {
    Keys::parse(text).unwrap_or_else(|| panic!("{text} is no key"))
}

/// Keys no default has, on any platform.
fn free() -> Keys {
    keys("ctrl-alt-j")
}

fn command(id: &str) -> &'static Command {
    command_at(id).unwrap()
}

fn press(text: &str) -> Press {
    Press {
        keys: keys(text),
        types_text: false,
        fields_use: false,
    }
}

fn first(keymap: &Keymap, id: &str) -> Binding {
    keymap.of(id).next().unwrap().clone()
}

/// What a file that says `changes` makes of the default keys.
fn changed(changes: &[(Context, &Keys, Option<&str>)]) -> Keymap {
    let changes: Vec<Change> = changes
        .iter()
        .map(|(context, keys, id)| Change {
            context: *context,
            keys: (*keys).clone(),
            command: id.map(command),
        })
        .collect();
    Keymap::with_changes(&changes)
}

/// The keymap after `id`'s first shortcut (or a new one) is given `text`,
/// going on where it asks, with what it asked.
fn record(keymap: &Keymap, id: &str, text: &str) -> (Keymap, Option<String>) {
    let mut recording = Recording::new(command(id), keymap.of(id).next().cloned());
    match recording.press(&press(text), keymap) {
        Pressed::Changed(keymap) => (keymap, None),
        Pressed::Waiting => {
            let asked = recording.prompt().0;
            (recording.go_on().unwrap(), Some(asked))
        }
        Pressed::Cancelled => panic!("{text} was cancelled"),
    }
}

#[test]
fn every_default_key_can_be_read() {
    for mac in [false, true] {
        for command in COMMANDS {
            let read = command.default_bindings(mac).len();
            assert_eq!(read, command.written(mac), "{}", command.id);
        }
    }
}

/// No default key does two things in one place, on any platform.
#[test]
fn default_keys_do_not_clash() {
    for mac in [false, true] {
        let keymap = Keymap::default_for(mac);
        for binding in &keymap.bindings {
            let clashes = keymap.clashes(binding.command, binding.context, &binding.keys);
            assert_eq!(clashes, Vec::<&Binding>::new(), "{binding:?}");
        }
    }
}

#[test]
fn every_command_is_listed_once_and_its_group_is_together() {
    let mut groups: Vec<Group> = COMMANDS.iter().map(|command| command.group).collect();
    groups.dedup();
    let mut seen = Vec::new();
    for group in groups {
        assert!(!seen.contains(&group), "{group:?} is in two parts");
        seen.push(group);
    }
    for (at, command) in COMMANDS.iter().enumerate() {
        assert_eq!(COMMAND_IDS[at], command.id);
        let same = COMMANDS.iter().filter(|other| other.id == command.id);
        assert_eq!(same.count(), 1, "{}", command.id);
    }
}

#[test]
fn a_context_is_read_however_it_is_spaced() {
    for context in Context::ALL {
        let predicate = context.predicate();
        assert_eq!(Context::from_predicate(predicate), Some(context));
    }
    let spaced = Context::from_predicate(Some(" Workspace&&!Terminal "));
    assert_eq!(spaced, Some(Context::OutsideTerminals));
    assert_eq!(Context::from_predicate(Some("")), Some(Context::Anywhere));
    assert_eq!(Context::from_predicate(Some("Editor")), None);
}

#[test]
fn keys_are_read_as_gpui_spells_them() {
    let read = keys("ctrl-shift-k");
    assert!(read.ctrl && read.shift && !read.alt && !read.platform);
    assert_eq!(read.key, "k");
    assert_eq!(keys("shift-ctrl-K"), read);
    assert_eq!(keys("ctrl-K"), read);
    assert_eq!(keys("ctrl--").key, "-");
    assert_eq!(keys("-").key, "-");
    assert_eq!(keys("Ctrl-PageDown").key, "pagedown");
    assert_eq!(keys("F2").key, "f2");
    assert_eq!(Keys::parse_for("secondary-k", true).unwrap().key, "k");
    assert!(Keys::parse_for("secondary-k", true).unwrap().platform);
    assert!(Keys::parse_for("secondary-k", false).unwrap().ctrl);
    for text in [
        "",
        "ctrl-",
        "ctrl",
        "ctrl-pgdwn",
        "hyper-k",
        "f25",
        "ctrl-k ctrl-s",
    ] {
        assert_eq!(Keys::parse(text), None, "{text}");
    }
}

#[test]
fn keys_are_spelled_as_they_are_read() {
    for text in [
        "ctrl-alt-shift-f5",
        "shift-pageup",
        "ctrl--",
        "f2",
        "ctrl-+",
    ] {
        assert_eq!(keys(text).to_string(), text);
    }
    let platform = keys("cmd-k");
    assert_eq!(keys(&platform.to_string()), platform);
}

#[test]
fn a_key_cap_reads_as_the_platform_writes_it() {
    let label = |text: &str| {
        let keys = keys(text);
        (keys.label_for(false), keys.label_for(true))
    };
    let pair = |others: &str, mac: &str| (others.to_owned(), mac.to_owned());
    assert_eq!(label("ctrl-shift-g"), pair("Ctrl Shift G", "⌃⇧G"));
    assert_eq!(label("ctrl-+"), pair("Ctrl +", "⌃+"));
    assert_eq!(label("ctrl-pagedown"), pair("Ctrl Page Down", "⌃Page Down"));
    assert_eq!(label("shift-backspace"), pair("Shift Backspace", "⇧⌫"));
    assert_eq!(label("escape"), pair("Esc", "⎋"));
    assert_eq!(label("alt-cmd-up"), pair("Alt Win Up", "⌥⌘↑"));
}

#[test]
fn a_search_finds_keys_however_they_are_typed() {
    let palette = keys("ctrl-k");
    for query in [
        "ctrl+k",
        "Ctrl K",
        "ctrl-k",
        "control k",
        "⌃K",
        "ctrl",
        "ctrl+",
    ] {
        assert!(palette.matches(query), "{query}");
    }
    for query in ["k", "ctrl+shift+k", "ctrl+o", "cmd+k", "ctrl k s", "", "+"] {
        assert!(!palette.matches(query), "{query}");
    }
    let next = keys("ctrl-pagedown");
    for query in [
        "ctrl+page",
        "ctrl+page down",
        "pgdn",
        "pagedown",
        "ctrl pgdn",
    ] {
        assert!(next.matches(query), "{query}");
    }
    // One letter is a key, not the start of one.
    assert!(!next.matches("ctrl+p"));
    assert!(keys("f2").matches("f2"));
    assert!(keys("delete").matches("del"));
    assert!(keys("ctrl-shift-5").matches("shift ctrl 5"));
    assert!(!keys("ctrl-shift-5").matches("ctrl 5"));
}

#[test]
fn new_keys_take_the_place_of_the_old() {
    let default = Keymap::default();
    assert_eq!(default.changed(), 0);
    let (keymap, asked) = record(&default, PALETTE, "ctrl-alt-j");
    assert_eq!(asked, None);
    let palette: Vec<&Binding> = keymap.of(PALETTE).collect();
    assert_eq!(palette.len(), 1);
    assert_eq!(palette[0].keys, free());
    assert_eq!(palette[0].context, Context::OutsideTerminals);
    assert!(keymap.is_changed(command(PALETTE)));
    assert_eq!(keymap.changed(), 1);
    assert_eq!(keymap.reset(command(PALETTE)), Some(default));
}

/// One of several keys keeps where it works, and the others stay.
#[test]
fn one_of_several_keys_can_be_changed() {
    let default = Keymap::default();
    let copy = |keymap: &Keymap| keymap.of(COPY).cloned().collect::<Vec<_>>();
    let before = copy(&default);
    let last = before.last().unwrap().clone();
    let mut recording = Recording::new(command(COPY), Some(last.clone()));
    let Pressed::Changed(keymap) = recording.press(&press("ctrl-alt-j"), &default) else {
        panic!("it asked");
    };
    let after = copy(&keymap);
    assert_eq!(after.len(), before.len());
    assert!(!after.contains(&last));
    let new = after.iter().find(|binding| binding.keys == free()).unwrap();
    assert_eq!(new.context, last.context);
}

#[test]
fn a_command_can_have_one_more_key() {
    let default = Keymap::default();
    let mut recording = Recording::new(command(PALETTE), None);
    assert_eq!(recording.unassign(&default), None);
    let Pressed::Changed(keymap) = recording.press(&press("ctrl-alt-j"), &default) else {
        panic!("it asked");
    };
    assert_eq!(keymap.of(PALETTE).count(), 2);
}

#[test]
fn a_shortcut_can_be_unassigned() {
    let default = Keymap::default();
    let palette = first(&default, PALETTE);
    let recording = Recording::new(command(PALETTE), Some(palette));
    let keymap = recording.unassign(&default).unwrap();
    assert_eq!(keymap.of(PALETTE).count(), 0);
    assert!(keymap.is_changed(command(PALETTE)));
}

/// Keys another command has are its until the user goes on.
#[test]
fn keys_in_use_are_asked_about_first() {
    let default = Keymap::default();
    let taken = first(&default, ADD_PROJECT).keys;
    let mut recording = Recording::new(command(NEW_THREAD), None);
    let pressed = recording.press(&press(&taken.to_string()), &default);
    assert_eq!(pressed, Pressed::Waiting);
    assert!(recording.is_asking());
    let (text, warns) = recording.prompt();
    assert!(warns);
    assert_eq!(
        text,
        format!(
            "{} is used by “Add project”, which would lose it.",
            taken.label()
        )
    );

    // Esc leaves them.
    let mut cancelled = recording.clone();
    assert_eq!(
        cancelled.press(&press("escape"), &default),
        Pressed::Cancelled
    );

    // Other keys are taken instead.
    let mut other = recording.clone();
    let Pressed::Changed(keymap) = other.press(&press("ctrl-alt-j"), &default) else {
        panic!("it asked");
    };
    assert_eq!(first(&keymap, ADD_PROJECT).keys, taken);

    // Enter goes on, as its button does.
    let mut entered = recording.clone();
    let keymap = recording.go_on().unwrap();
    assert_eq!(
        entered.press(&press("enter"), &default),
        Pressed::Changed(keymap.clone())
    );
    assert_eq!(first(&keymap, NEW_THREAD).keys, taken);
    assert_eq!(keymap.of(ADD_PROJECT).count(), 0);
}

/// The keys of a command that acts elsewhere are free.
#[test]
fn keys_used_where_a_command_does_not_act_are_free() {
    let default = Keymap::default();
    let palette = first(&default, PALETTE).keys;
    let (_, asked) = record(&default, "terminal::Clear", &palette.to_string());
    assert_eq!(asked, None);
}

/// In the terminal panel a panel's command wins over one of the whole
/// window, which keeps its keys elsewhere.
#[test]
fn a_narrower_command_shares_keys() {
    let default = Keymap::default();
    let palette = first(&default, PALETTE);
    let (keymap, asked) = record(&default, CLOSE_TERMINAL, &palette.keys.to_string());
    let label = palette.keys.label();
    assert_eq!(
        asked.unwrap(),
        format!("{label} is used by “Command palette”. It would do this in the terminal panel.")
    );
    assert_eq!(first(&keymap, PALETTE), palette);
    assert_eq!(
        keymap.overruled(command(PALETTE)),
        Some((
            format!("{label} does “Close terminal” in the terminal panel."),
            false
        ))
    );
    assert_eq!(keymap.overruled(command(CLOSE_TERMINAL)), None);
    // It is bound after it, so GPUI prefers it.
    let order: Vec<&str> = keymap
        .to_bind()
        .iter()
        .map(|binding| binding.command.id)
        .collect();
    let at = |id| order.iter().position(|other| *other == id).unwrap();
    assert!(at(PALETTE) < at(CLOSE_TERMINAL));
}

/// A key bound anywhere comes first in GPUI: nothing shares it.
#[test]
fn keys_that_work_everywhere_are_not_shared() {
    let default = Keymap::default();
    let settings = first(&default, OPEN_SETTINGS).keys;
    let (keymap, asked) = record(&default, PALETTE, &settings.to_string());
    assert!(asked.unwrap().contains("which would lose it"));
    assert_eq!(keymap.of(OPEN_SETTINGS).count(), 0);

    // A file can say so all the same; the page says what comes of it.
    let palette = first(&default, PALETTE).keys;
    let keymap = changed(&[(Context::Anywhere, &palette, Some(NEW_THREAD))]);
    let (text, never) = keymap.overruled(command(PALETTE)).unwrap();
    assert_eq!(
        text,
        format!("{} does “New thread” everywhere.", palette.label())
    );
    assert!(never);
}

#[test]
fn keys_a_text_field_uses_are_asked_about() {
    let default = Keymap::default();
    let edits = Press {
        fields_use: true,
        ..press("ctrl-alt-j")
    };
    let mut recording = Recording::new(command(NEW_THREAD), None);
    assert_eq!(recording.press(&edits, &default), Pressed::Waiting);
    assert!(recording.prompt().0.contains("while you type in a field"));
    // One for everywhere comes before the field's own.
    let mut recording = Recording::new(command(OPEN_SETTINGS), None);
    assert_eq!(recording.press(&edits, &default), Pressed::Waiting);
    assert!(recording.prompt().0.contains("text fields would lose it"));
    // Nothing is typed in fields where this one acts.
    let mut recording = Recording::new(command(CLOSE_TERMINAL), None);
    let pressed = recording.press(&edits, &default);
    assert!(matches!(pressed, Pressed::Changed(_)));
}

#[test]
fn keys_that_type_or_move_around_are_refused() {
    let default = Keymap::default();
    for text in [
        "a",
        "shift-a",
        "space",
        "-",
        "enter",
        "tab",
        "shift-tab",
        "up",
    ] {
        let mut recording = Recording::new(command(NEW_THREAD), None);
        assert_eq!(recording.press(&press(text), &default), Pressed::Waiting);
        assert!(!recording.is_asking(), "{text}");
        assert!(recording.prompt().1, "{text}");
        // It still waits, and takes the next keys.
        let next = recording.press(&press("ctrl-alt-j"), &default);
        assert!(matches!(next, Pressed::Changed(_)), "{text}");
    }
    // AltGr is Ctrl and Alt on Windows.
    let alt_gr = Press {
        types_text: true,
        ..press("ctrl-alt-q")
    };
    let mut recording = Recording::new(command(NEW_THREAD), None);
    assert_eq!(recording.press(&alt_gr, &default), Pressed::Waiting);
    assert!(!recording.is_asking());
}

#[test]
fn the_same_keys_again_change_nothing() {
    let default = Keymap::default();
    let palette = first(&default, PALETTE);
    let mut recording = Recording::new(command(PALETTE), Some(palette.clone()));
    let pressed = recording.press(&press(&palette.keys.to_string()), &default);
    assert_eq!(pressed, Pressed::Cancelled);
}

/// A reset asks before it takes back keys given to another command.
#[test]
fn a_reset_takes_its_keys_back() {
    let default = Keymap::default();
    assert_eq!(Recording::reset(command(PALETTE), &default), None);
    let palette = first(&default, PALETTE).keys;
    let mut recording = Recording::new(command(NEW_THREAD), None);
    recording.press(&press(&palette.to_string()), &default);
    let given = recording.go_on().unwrap();

    let Some(Err(asking)) = Recording::reset(command(PALETTE), &given) else {
        panic!("it did not ask");
    };
    assert!(asking.is_asking());
    assert!(asking.prompt().0.contains("“New thread”"));
    assert_eq!(asking.go_on(), Some(default.clone()));

    // The other way round there is nothing to take.
    let Some(Ok(freed)) = Recording::reset(command(NEW_THREAD), &given) else {
        panic!("it asked");
    };
    assert_eq!(freed.of(NEW_THREAD).count(), 0);
}

/// What is kept is only what differs, and makes the same keymap again.
#[test]
fn the_changes_make_the_same_keymap_again() {
    let default = Keymap::default();
    assert_eq!(default.changes(), []);
    let palette = first(&default, PALETTE).keys;
    let project = first(&default, ADD_PROJECT).keys;
    let (one, _) = record(&default, PALETTE, "ctrl-alt-j");
    let (two, _) = record(&one, NEW_THREAD, &palette.to_string());
    let (three, _) = record(&two, OPEN_SETTINGS, &project.to_string());
    let four = three.without(&first(&three, COPY));
    let (five, _) = record(&four, CLOSE_TERMINAL, "ctrl-alt-j");
    for keymap in [&one, &two, &three, &four, &five] {
        assert_eq!(&Keymap::with_changes(&keymap.changes()), keymap);
    }
    assert_eq!(
        one.changes(),
        [
            Change {
                context: Context::OutsideTerminals,
                keys: palette.clone(),
                command: None,
            },
            Change {
                context: Context::OutsideTerminals,
                keys: free(),
                command: Some(command(PALETTE)),
            },
        ]
    );
    // Given to another in the same place, one line says both.
    let of_palette = two.changes().into_iter().filter(|it| it.keys == palette);
    assert_eq!(of_palette.count(), 1);
}

#[test]
fn a_file_changes_the_default_keys() {
    let default = Keymap::default();
    let palette = first(&default, PALETTE).keys;
    // Nothing, in a context that covers the default's.
    let gone = changed(&[(Context::Workspace, &palette, None)]);
    assert_eq!(gone.of(PALETTE).count(), 0);
    // In one that does not, it is no change.
    assert_eq!(changed(&[(Context::Terminal, &palette, None)]), default);
    // The last of two counts.
    let last = changed(&[
        (Context::OutsideTerminals, &palette, Some(NEW_THREAD)),
        (Context::OutsideTerminals, &palette, Some(PALETTE)),
    ]);
    assert_eq!(last, default);
}

/// What the page says while it records is as short as its other texts.
#[test]
fn what_recording_says_is_short() {
    let default = Keymap::default();
    for id in COMMAND_IDS {
        for binding in default.to_bind() {
            let mut recording = Recording::new(command(id), None);
            let edits = Press {
                fields_use: true,
                ..press(&binding.keys.to_string())
            };
            recording.press(&edits, &default);
            let text = recording.prompt().0;
            assert!(text.chars().count() <= 140, "{text}");
        }
    }
}
