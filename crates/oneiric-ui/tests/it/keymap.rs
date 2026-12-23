//! Every shortcut is made in `src/keymap.rs`, from the table of commands
//! (`view_model/keymap/commands.rs`), so the settings window's Keymap page
//! cannot miss one. This test reads the UI crates' sources and fails on a
//! binding made anywhere else, tests aside.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use super::no_colour_literals::files;

const CALLS: [&str; 3] = ["KeyBinding::new(", "KeyBinding::load(", "bind_keys("];

#[test]
fn no_shortcut_is_bound_outside_the_keymap() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR"));
    let app = ui.with_file_name("oneiric");
    let keymap = ui.join("src").join("keymap.rs");
    let mut offences = Vec::new();
    for path in [ui.join("src"), app.join("src")]
        .iter()
        .flat_map(|dir| files(dir))
        .filter(|path| *path != keymap)
    {
        let text = std::fs::read_to_string(&path).unwrap();
        let shipped = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
        let calls = CALLS.iter().filter(|call| shipped.contains(*call));
        offences.extend(calls.map(|call| format!("{}: {call}", path.display())));
    }
    assert!(
        offences.is_empty(),
        "shortcuts bound outside src/keymap.rs (add a command to view_model/keymap/commands.rs):\n{}",
        offences.join("\n")
    );
}
