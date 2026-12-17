//! Plain data the views render. No GPUI types, so tests need no window.
//!
//! [`WorkspaceModel`] is the window's state: the daemon's projects and
//! threads, what is selected, and what became of this UI's commands. The
//! rest of this module is what it is made of and what views share.

mod workspace;

pub use oneiric_protocol::{ProjectId, ThreadId};
pub use workspace::{
    Banner, Center, Group, NO_PROJECT, ProjectRow, Selection, SidebarEntry, SidebarFooter,
    ThreadRow, WorkspaceModel,
};

pub mod settings;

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
            CommandOutcome::Accepted => return None,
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
