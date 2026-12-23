//! Plain data the views render. No GPUI types, so tests need no window.
//!
//! [`WorkspaceModel`] is the window's state: the daemon's projects and
//! threads, what is selected, the selected thread's conversation
//! ([`transcript::TranscriptModel`]), and what became of this UI's
//! commands. The
//! rest of this module is what it is made of and what views share.

mod menu_bar;
mod workspace;

pub use menu_bar::MenuBar;
pub use workspace::{
    ALLOW_ALL_EDITS_LABEL, ALWAYS_ALLOW_LABEL, Account, AlwaysButton, ApprovalCard, Banner, Center,
    DELETE_THREAD_LABEL, DeletePrompt, FullScreenToggle, Group, NEW_THREAD_LABEL, NO_PROJECT,
    PaletteThread, ProjectRow, Restore, RightPanel, RightTab, RowMenu, RowStatus, Selection,
    SidebarBody, SidebarEntry, Target, ThreadRow, WorkspaceModel,
};
pub use workspace::{
    CHANGES_FIXTURES, CONVERSATION_FIXTURES, GITHUB_FIXTURES, HISTORY_FIXTURES,
    MESSAGE_PLACEHOLDER, OFFLINE_PLACEHOLDER, PULL_REQUESTS_FIXTURES, QUEUE_PLACEHOLDER,
    QueueEntry, QueueList, RETRY_SETUP_LABEL, SKIP_SETUP_LABEL, SUBAGENTS_FIXTURES, SetupStepRow,
    SetupSteps, StepError, StepState, TASK_PLACEHOLDER, TERMINAL_FIXTURES, TerminalFixture,
};
pub use workspace::{CommitBoxState, CommitDraft, GitClick, GitGuard, GuardAnswer};

pub mod asker;
pub mod auto_resume;
pub mod cards;
pub mod changes;
pub mod commits;
pub mod composer;
pub mod context_meter;
pub mod git_bar;
pub mod git_panel;
pub mod keymap;
pub mod mode_choice;
pub mod model_choice;
pub mod notifications;
pub mod open_items;
pub mod preferences;
pub mod pull_request;
pub mod pull_request_panel;
pub mod settings;
pub mod start_from;
pub mod subagents;
pub mod terminal_preferences;
pub mod terminals;
pub mod title_bar;
pub mod transcript;
pub mod unsent;
pub mod updates;
pub mod usage;

use oneiric_protocol::ThreadId;

/// What a state means, as a colour role: the hue a view gives it. A
/// view-model maps a daemon status to a `Tone` (it never works out the status
/// itself) and the view turns it into a colour with
/// `oneiric_ui::theme::Color::from(tone)`, so the status-to-colour mapping is
/// made once, here, without GPUI types.
///
/// These are `Color`'s state roles; `Color` adds the text tones. Hue appears
/// only for state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tone {
    /// Links, running, focus.
    Accent,
    /// Passed, open PR.
    Success,
    /// Needs you, in progress.
    Warning,
    /// Failed, CI failing.
    Error,
    Info,
    /// Added lines and files, `+N`.
    Added,
    /// Deleted lines and files, `−N`.
    Deleted,
    /// Modified files, local commits.
    Modified,
    /// A merged PR.
    Merged,
    /// An agent's own mark.
    Agent(AgentKind),
}

impl Tone {
    /// Every tone, each agent's included.
    pub fn all() -> impl Iterator<Item = Tone> {
        use Tone::*;
        [
            Accent, Success, Warning, Error, Info, Added, Deleted, Modified, Merged,
        ]
        .into_iter()
        .chain(AgentKind::ALL.map(Agent))
    }
}

/// A coding agent the UI draws a glyph for, each in its own colour. Only
/// providers with a colour in the theme are listed; others arrive with the
/// protocol data that names them. Adding one: a variant here, its entry in
/// [`AgentKind::ALL`] and its colour in the theme file, under its snake_case
/// name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    ClaudeCode,
}

impl AgentKind {
    /// Every agent, in declaration order (so `agent as usize` indexes it).
    pub const ALL: [AgentKind; 1] = [AgentKind::ClaudeCode];
}

/// One of the bundled themes: the design system's tokens in one palette.
/// Adding one: a variant here, its row in [`THEMES`], and a theme of that
/// [`name`](ThemeId::name) in the theme file (tests check the file and the
/// order).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ThemeId {
    /// The design system's own palette.
    #[default]
    CatppuccinFrappe,
    CatppuccinMocha,
    Graphite,
    RosePine,
    Everforest,
    TokyoNight,
    /// Delta's look, from the canvas's first design system (Page 1).
    Delta,
}

/// Every theme with its name (as people and the theme file call it) and
/// its id (as files spell it: ASCII, so it never depends on how a name is
/// accented), in the order the settings list them and the variants are
/// declared.
const THEMES: [(ThemeId, &str, &str); 7] = [
    (
        ThemeId::CatppuccinFrappe,
        "Catppuccin Frappé",
        "catppuccin-frappe",
    ),
    (
        ThemeId::CatppuccinMocha,
        "Catppuccin Mocha",
        "catppuccin-mocha",
    ),
    (ThemeId::Graphite, "Graphite", "graphite"),
    (ThemeId::RosePine, "Rosé Pine", "rose-pine"),
    (ThemeId::Everforest, "Everforest", "everforest"),
    (ThemeId::TokyoNight, "Tokyo Night", "tokyo-night"),
    (ThemeId::Delta, "Delta", "delta"),
];

impl ThemeId {
    /// Every theme, in [`THEMES`] order (so `theme as usize` indexes it).
    pub const ALL: [ThemeId; THEMES.len()] = {
        let mut all = [ThemeId::CatppuccinFrappe; THEMES.len()];
        let mut index = 0;
        while index < THEMES.len() {
            all[index] = THEMES[index].0;
            index += 1;
        }
        all
    };

    /// Its name, as people and the theme file call it.
    pub fn name(self) -> &'static str {
        THEMES[self as usize].1
    }

    /// Its id, as files spell it.
    pub fn id(self) -> &'static str {
        THEMES[self as usize].2
    }

    /// The theme whose [`id`](ThemeId::id) is `id`.
    pub fn from_id(id: &str) -> Option<Self> {
        THEMES
            .into_iter()
            .find(|(_, _, spelled)| *spelled == id)
            .map(|(theme, _, _)| theme)
    }
}

/// Whether the composer holds something to send. Only how the send button
/// looks depends on it: an empty title is still sent, for the daemon to
/// judge.
pub fn composer_ready(text: &str) -> bool {
    !text.trim().is_empty()
}

/// The Edit menu's name. Its items act on a text field, so the command
/// palette (which has taken the focus from it) leaves them out.
pub const EDIT_MENU: &str = "Edit";

/// The commands the palette offers after the threads, from the app's menus
/// (each menu's name, then its items' names and what they do): every item
/// once (the first of a name wins), except the Edit menu's and the
/// palette's own (`is_palette`).
pub fn palette_commands<M, N, A>(
    menus: impl IntoIterator<Item = (M, Vec<(N, A)>)>,
    is_palette: impl Fn(&A) -> bool,
) -> Vec<(N, A)>
where
    M: AsRef<str>,
    N: AsRef<str>,
{
    let mut commands: Vec<(N, A)> = Vec::new();
    for (menu, items) in menus {
        if menu.as_ref() == EDIT_MENU {
            continue;
        }
        for (name, action) in items {
            let listed = commands
                .iter()
                .any(|(listed, _)| listed.as_ref() == name.as_ref());
            if !listed && !is_palette(&action) {
                commands.push((name, action));
            }
        }
    }
    commands
}

/// How long ago `then` was at `now` (both in milliseconds since the Unix
/// epoch), as the sidebar says it: `now` under a minute, then whole
/// minutes, hours, days, weeks, months (30 days) and years (365 days):
/// `4m`, `3h`, `2d`, `1w`, `5mo`, `2y`. A time in the future (a clock
/// that disagrees with the daemon's) is `now`.
pub fn age(then: u64, now: u64) -> String {
    const MINUTE: u64 = 60_000;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    let elapsed = now.saturating_sub(then);
    let (count, unit) = match elapsed {
        e if e < MINUTE => return "now".to_owned(),
        e if e < HOUR => (e / MINUTE, "m"),
        e if e < DAY => (e / HOUR, "h"),
        e if e < 7 * DAY => (e / DAY, "d"),
        e if e < 30 * DAY => (e / (7 * DAY), "w"),
        e if e < 365 * DAY => (e / (30 * DAY), "mo"),
        e => (e / (365 * DAY), "y"),
    };
    format!("{count}{unit}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connecting,
    Connected,
    Disconnected(String),
}

/// One submission from this UI, so the connection can say what became of it.
/// Unique for the life of a [`WorkspaceModel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubmissionId(pub u64);

/// What became of a submitted command, as the connection reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    /// The daemon answered `accepted`.
    Accepted,
    /// The daemon answered `accepted`, naming the thread the command
    /// created.
    Created(ThreadId),
    /// The daemon answered `rejected`, with its reason.
    Rejected(String),
    /// The daemon answered `failed`: nothing was committed.
    Failed(String),
    /// The command never reached the daemon (and was not queued).
    NotSent(String),
    /// The command may have reached the daemon, but no reply came (the
    /// connection was lost). If the daemon committed it, its row arrives
    /// when the connection resumes; the daemon's log, not this outcome,
    /// says whether it happened.
    Unknown(String),
}

/// A command that did not go through (or may not have), worded once for
/// every surface that reports one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem<'a> {
    pub tone: Tone,
    /// What was sent and what became of it, capitalised: "Command
    /// rejected".
    pub headline: String,
    /// Why, as the daemon or the connection said.
    pub reason: &'a str,
}

impl CommandOutcome {
    /// How this outcome reads for `subject`, a capitalised noun for what
    /// was sent ("Command", "Setting"), or `None` for an accepted
    /// command, which is nothing to report.
    pub(crate) fn problem(&self, subject: &str) -> Option<Problem<'_>> {
        let (tone, phrase, reason) = match self {
            CommandOutcome::Accepted | CommandOutcome::Created(_) => return None,
            CommandOutcome::Rejected(reason) => (Tone::Error, "rejected", reason),
            CommandOutcome::Failed(reason) => (Tone::Error, "failed", reason),
            CommandOutcome::NotSent(reason) => (Tone::Warning, "not sent", reason),
            CommandOutcome::Unknown(reason) => (Tone::Warning, "may not have been sent", reason),
        };
        Some(Problem {
            tone,
            headline: format!("{subject} {phrase}"),
            reason,
        })
    }
}

/// Why a submission made while not connected was refused.
pub const NOT_CONNECTED: &str = "not connected to oneiricd";

#[cfg(test)]
mod tests {
    use super::*;

    /// Only text other than spaces makes the send button bright.
    #[test]
    fn the_composer_is_ready_with_text() {
        assert!(!composer_ready(""));
        assert!(!composer_ready("  \n"));
        assert!(composer_ready(" fix the bug "));
    }

    #[test]
    fn theme_ids_round_trip_and_are_unique() {
        for (index, theme) in ThemeId::ALL.into_iter().enumerate() {
            assert_eq!(theme as usize, index, "{theme:?} is out of order");
            assert_eq!(ThemeId::from_id(theme.id()), Some(theme));
            assert!(theme.id().is_ascii(), "{}", theme.id());
        }
        assert_eq!(ThemeId::from_id("Catppuccin Frappé"), None);
        assert_eq!(ThemeId::default(), ThemeId::CatppuccinFrappe);
    }

    /// The palette lists each menu item once, but not Edit's or its own.
    #[test]
    fn the_palette_offers_each_menu_item_once() {
        let menus = [
            ("File", vec![("New thread", 1), ("Add project…", 2)]),
            (EDIT_MENU, vec![("Copy", 3)]),
            ("View", vec![("Command palette", 0), ("Toggle sidebar", 4)]),
            ("Thread", vec![("New thread", 1), ("Rename", 5)]),
        ];
        let commands = palette_commands(menus, |action| *action == 0);
        assert_eq!(
            commands,
            [
                ("New thread", 1),
                ("Add project…", 2),
                ("Toggle sidebar", 4),
                ("Rename", 5)
            ]
        );
    }

    #[test]
    fn an_age_is_said_in_its_largest_whole_unit() {
        const MINUTE: u64 = 60_000;
        const DAY: u64 = 24 * 60 * MINUTE;
        let now = 1_000 * DAY;
        let cases = [
            (now, "now"),
            (now + MINUTE, "now"),
            (now - 59_999, "now"),
            (now - MINUTE, "1m"),
            (now - 59 * MINUTE, "59m"),
            (now - 60 * MINUTE, "1h"),
            (now - DAY + 1, "23h"),
            (now - DAY, "1d"),
            (now - 6 * DAY, "6d"),
            (now - 7 * DAY, "1w"),
            (now - 29 * DAY, "4w"),
            (now - 30 * DAY, "1mo"),
            (now - 364 * DAY, "12mo"),
            (now - 365 * DAY, "1y"),
            (0, "2y"),
        ];
        for (then, said) in cases {
            assert_eq!(age(then, now), said, "{} ms ago", now as i64 - then as i64);
        }
    }

    #[test]
    fn agent_kinds_are_listed_in_declaration_order() {
        for (index, agent) in AgentKind::ALL.into_iter().enumerate() {
            assert_eq!(agent as usize, index, "{agent:?}");
        }
    }

    /// Every surface words an outcome from the same table, naming its own
    /// subject.
    #[test]
    fn an_outcome_is_worded_the_same_for_any_subject() {
        let cases = [
            (
                CommandOutcome::Rejected("r".into()),
                Tone::Error,
                "rejected",
            ),
            (CommandOutcome::Failed("r".into()), Tone::Error, "failed"),
            (
                CommandOutcome::NotSent("r".into()),
                Tone::Warning,
                "not sent",
            ),
            (
                CommandOutcome::Unknown("r".into()),
                Tone::Warning,
                "may not have been sent",
            ),
        ];
        for (outcome, tone, phrase) in cases {
            for subject in ["Command", "Setting"] {
                assert_eq!(
                    outcome.problem(subject),
                    Some(Problem {
                        tone,
                        headline: format!("{subject} {phrase}"),
                        reason: "r",
                    }),
                    "{outcome:?}"
                );
            }
        }
    }

    #[test]
    fn an_accepted_command_is_no_problem() {
        assert_eq!(CommandOutcome::Accepted.problem("Command"), None);
    }

    #[test]
    fn every_tone_is_listed_once() {
        let tones: Vec<_> = Tone::all().collect();
        for (index, tone) in tones.iter().enumerate() {
            assert!(!tones[..index].contains(tone), "{tone:?}");
        }
        assert_eq!(tones.len(), 9 + AgentKind::ALL.len());
    }
}
