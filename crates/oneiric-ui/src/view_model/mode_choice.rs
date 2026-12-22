//! The permission mode a thread runs in, as the composer's picker offers
//! it (board 7's "Supervised ▾"): Claude's six, worded as the settings
//! window words them, with the one in effect checked: the thread's own,
//! else the user's setting.

use oneiric_protocol::WirePermissionMode;
use oneiric_protocol::settings::ClaudePermissionMode;

/// What the picker shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeChoice {
    /// The mode in effect, on the button.
    pub label: &'static str,
    /// What it means, under the pointer.
    pub tooltip: String,
    /// It lets every call go ahead: the button warns.
    pub danger: bool,
    pub options: Vec<ModeOption>,
}

/// One mode to choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModeOption {
    pub mode: WirePermissionMode,
    pub label: &'static str,
    pub description: &'static str,
    pub checked: bool,
}

/// The modes in the order offered, from the one that asks most to the one
/// that never does.
const MODES: [(WirePermissionMode, &str, &str); 6] = [
    (
        WirePermissionMode::Default,
        "Supervised",
        "Edits, and commands that are not read-only, ask first",
    ),
    (
        WirePermissionMode::AcceptEdits,
        "Accept edits",
        "File edits go ahead without asking; commands still ask",
    ),
    (
        WirePermissionMode::Plan,
        "Plan",
        "Claude reads and plans; you approve the plan before it changes anything",
    ),
    (
        WirePermissionMode::Auto,
        "Auto",
        "Claude decides which calls to ask about",
    ),
    (
        WirePermissionMode::DontAsk,
        "Don’t ask",
        "What your Claude settings do not allow is denied without asking",
    ),
    (
        WirePermissionMode::BypassPermissions,
        "Bypass",
        "Dangerous: everything runs without asking, from the next message at the latest",
    ),
];

/// The picker for a thread whose own mode is `own` while the user's
/// setting is `setting`.
pub fn choice(own: Option<WirePermissionMode>, setting: ClaudePermissionMode) -> ModeChoice {
    let mode = own.unwrap_or(of_setting(setting));
    let options: Vec<ModeOption> = MODES
        .iter()
        .map(|(offered, label, description)| ModeOption {
            mode: *offered,
            label,
            description,
            checked: *offered == mode,
        })
        .collect();
    let (label, description) = options
        .iter()
        .find(|option| option.checked)
        .map_or(("Supervised", ""), |option| {
            (option.label, option.description)
        });
    let whose = if own.is_some() {
        "This thread’s mode"
    } else {
        "The mode in your settings"
    };
    ModeChoice {
        label,
        tooltip: format!("{whose}. {description}."),
        danger: mode == WirePermissionMode::BypassPermissions,
        options,
    }
}

fn of_setting(setting: ClaudePermissionMode) -> WirePermissionMode {
    match setting {
        ClaudePermissionMode::Default => WirePermissionMode::Default,
        ClaudePermissionMode::AcceptEdits => WirePermissionMode::AcceptEdits,
        ClaudePermissionMode::Plan => WirePermissionMode::Plan,
        ClaudePermissionMode::Auto => WirePermissionMode::Auto,
        ClaudePermissionMode::DontAsk => WirePermissionMode::DontAsk,
        ClaudePermissionMode::BypassPermissions => WirePermissionMode::BypassPermissions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_threads_own_mode_wins_over_the_setting() {
        let follows = choice(None, ClaudePermissionMode::Plan);
        assert_eq!(follows.label, "Plan");
        assert!(follows.tooltip.starts_with("The mode in your settings"));
        let own = choice(
            Some(WirePermissionMode::BypassPermissions),
            ClaudePermissionMode::Plan,
        );
        assert_eq!((own.label, own.danger), ("Bypass", true));
        let checked: Vec<_> = own.options.iter().filter(|o| o.checked).collect();
        assert_eq!(checked.len(), 1);
        assert_eq!(checked[0].mode, WirePermissionMode::BypassPermissions);
    }
}
