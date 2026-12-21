//! What the Source Control section's cards say: the user's `git` (version
//! control) and GitHub through the user's `gh` (a source control provider;
//! ADR 0020), as the daemon last checked them ([`WireGithub`]). The cards
//! are the Providers section's ([`StatusCard`]); this only words them.
//!
//! oneiric never signs anyone in to GitHub: the user runs `gh auth login`
//! in a terminal.

use oneiric_protocol::git::WireGitProgram;
use oneiric_protocol::github::{WireGhCli, WireGhSignIn, WireGithub};

use super::card::{CardLine, CardList, CardMark, StatusCard, check_label};
use crate::view_model::{ConnectionStatus, Tone};

/// The section's two lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceControl {
    /// Under "Version control": git.
    pub version_control: CardList,
    /// Under "Source control providers": GitHub.
    pub providers: CardList,
}

/// The section's lists from what the daemon last sent on this connection
/// (`None` before it has), `connection` saying how it stands.
pub fn source_control(github: Option<&WireGithub>, connection: &ConnectionStatus) -> SourceControl {
    let why = match (connection, github) {
        (ConnectionStatus::Connected, Some(github)) => {
            return SourceControl {
                version_control: CardList::Cards(vec![git_card(&github.git, github.checking)]),
                providers: CardList::Cards(vec![github_card(github)]),
            };
        }
        (ConnectionStatus::Disconnected(_), _) => "Not connected to oneiricd.",
        (ConnectionStatus::Connecting, _) => "Connecting to oneiricd…",
        (ConnectionStatus::Connected, None) => "Asking oneiricd…",
    };
    SourceControl {
        version_control: CardList::Placeholder(why),
        providers: CardList::Placeholder(why),
    }
}

/// Whether Check again can be asked for: the daemon sent what it found
/// and no check runs.
pub fn can_check(github: Option<&WireGithub>, connection: &ConnectionStatus) -> bool {
    *connection == ConnectionStatus::Connected && github.is_some_and(|github| !github.checking)
}

fn card(
    mark: CardMark,
    (id, name): (&'static str, &'static str),
    (headline, tone, details): (String, Option<Tone>, Vec<CardLine>),
    checking: bool,
) -> StatusCard {
    StatusCard {
        mark,
        id,
        name,
        headline,
        tone,
        details,
        checking,
        check_label: check_label(checking),
        can_check: !checking,
    }
}

/// Not checked yet: being checked, or waiting to be.
fn unchecked(checking: bool) -> (String, Option<Tone>, Vec<CardLine>) {
    let headline = if checking {
        "Checking…"
    } else {
        "Not checked yet"
    };
    (headline.to_owned(), Some(Tone::Accent), Vec::new())
}

/// Git's card: found, with its version and place, or not.
pub fn git_card(git: &WireGitProgram, checking: bool) -> StatusCard {
    let worded = match git {
        WireGitProgram::Unchecked => unchecked(checking),
        WireGitProgram::Missing { .. } => (
            "Not found".to_owned(),
            Some(Tone::Error),
            vec![CardLine::toned(
                "No git on PATH. Install Git to use worktrees.",
                Tone::Error,
            )],
        ),
        WireGitProgram::Found { path, version } => {
            let mut details = Vec::new();
            if let Some(version) = version {
                details.push(CardLine::muted(format!("git version {version}")));
            }
            details.push(CardLine::muted(format!("{path} · found on PATH")));
            ("Available".to_owned(), Some(Tone::Success), details)
        }
    };
    card(CardMark::Git, ("git", "Git"), worded, checking)
}

/// GitHub's card: the user's `gh`, signed in or not, and why the pull
/// requests could not be read last, if they could not.
pub fn github_card(github: &WireGithub) -> StatusCard {
    let (headline, tone, mut details) = match &github.cli {
        WireGhCli::Unchecked => unchecked(github.checking),
        // Optional: without it threads show no pull requests.
        WireGhCli::Missing { .. } => (
            "Not found".to_owned(),
            None,
            vec![CardLine::muted(
                "Install the GitHub CLI to see threads’ pull requests.",
            )],
        ),
        WireGhCli::Found {
            path,
            version,
            sign_in,
        } => {
            let (headline, tone, hint) = match sign_in {
                WireGhSignIn::SignedIn { login } => (
                    format!("Authenticated as {login}"),
                    Some(Tone::Success),
                    None,
                ),
                // No fault: GitHub is simply not used until it is.
                WireGhSignIn::SignedOut => (
                    "Not signed in".to_owned(),
                    None,
                    Some(CardLine::muted("Run gh auth login in a terminal.")),
                ),
                WireGhSignIn::Failed { reason } => (
                    "Couldn’t ask gh".to_owned(),
                    Some(Tone::Warning),
                    Some(CardLine::toned(
                        format!("Asking about its sign-in failed: {reason}"),
                        Tone::Warning,
                    )),
                ),
            };
            let mut details: Vec<CardLine> = hint.into_iter().collect();
            if let Some(version) = version {
                details.push(CardLine::muted(format!("gh version {version}")));
            }
            details.push(CardLine::muted(format!("{path} · found on PATH")));
            (headline, tone, details)
        }
    };
    if let Some(problem) = &github.problem {
        details.insert(
            0,
            CardLine::toned(
                format!("Reading pull requests failed: {problem}"),
                Tone::Warning,
            ),
        );
    }
    card(
        CardMark::Github,
        ("github", "GitHub"),
        (headline, tone, details),
        github.checking,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn github(cli: WireGhCli, git: WireGitProgram) -> WireGithub {
        WireGithub {
            checking: false,
            checked_at_ms: Some(1),
            cli,
            git,
            pull_requests: Vec::new(),
            read_at_ms: None,
            stale: false,
            problem: None,
        }
    }

    fn gh(sign_in: WireGhSignIn) -> WireGhCli {
        WireGhCli::Found {
            path: "C:/gh.exe".into(),
            version: Some("2.106.0".into()),
            sign_in,
        }
    }

    fn git() -> WireGitProgram {
        WireGitProgram::Found {
            path: "C:/git.exe".into(),
            version: Some("2.47.1.windows.1".into()),
        }
    }

    fn texts(card: &StatusCard) -> Vec<&str> {
        card.details.iter().map(|line| line.text.as_str()).collect()
    }

    fn cards(list: &CardList) -> &[StatusCard] {
        match list {
            CardList::Cards(cards) => cards,
            CardList::Placeholder(why) => panic!("no cards: {why}"),
        }
    }

    #[test]
    fn a_found_git_is_available_with_its_version_and_place() {
        let card = git_card(&git(), false);
        assert_eq!(
            (card.mark, card.id, card.name),
            (CardMark::Git, "git", "Git")
        );
        assert_eq!(
            (card.headline.as_str(), card.tone),
            ("Available", Some(Tone::Success))
        );
        assert_eq!(
            texts(&card),
            ["git version 2.47.1.windows.1", "C:/git.exe · found on PATH"]
        );
        assert_eq!((card.check_label, card.can_check), ("Check again", true));
        let missing = git_card(
            &WireGitProgram::Missing {
                reason: "git was not found on PATH".into(),
            },
            false,
        );
        assert_eq!(
            (missing.headline.as_str(), missing.tone),
            ("Not found", Some(Tone::Error))
        );
        let checking = git_card(&WireGitProgram::Unchecked, true);
        assert_eq!(
            (checking.headline.as_str(), checking.can_check),
            ("Checking…", false)
        );
    }

    #[test]
    fn githubs_card_says_who_gh_is_signed_in_as() {
        let signed_in = github_card(&github(
            gh(WireGhSignIn::SignedIn {
                login: "octocat".into(),
            }),
            git(),
        ));
        assert_eq!(
            (signed_in.mark, signed_in.id, signed_in.name),
            (CardMark::Github, "github", "GitHub")
        );
        assert_eq!(
            (signed_in.headline.as_str(), signed_in.tone),
            ("Authenticated as octocat", Some(Tone::Success))
        );
        assert_eq!(
            texts(&signed_in),
            ["gh version 2.106.0", "C:/gh.exe · found on PATH"]
        );
        let missing = github_card(&github(
            WireGhCli::Missing {
                reason: "gh was not found on PATH".into(),
            },
            git(),
        ));
        assert_eq!(
            (missing.headline.as_str(), missing.tone),
            ("Not found", None)
        );
    }

    /// Not signed in is no fault: muted, not the warning tone.
    #[test]
    fn a_signed_out_gh_is_muted_and_says_how_to_sign_in() {
        let card = github_card(&github(gh(WireGhSignIn::SignedOut), git()));
        assert_eq!((card.headline.as_str(), card.tone), ("Not signed in", None));
        assert!(card.details.iter().all(|line| line.tone.is_none()));
        assert_eq!(texts(&card)[0], "Run gh auth login in a terminal.");
    }

    #[test]
    fn a_failed_read_of_the_pull_requests_is_said_first() {
        let mut sent = github(
            gh(WireGhSignIn::SignedIn {
                login: "octocat".into(),
            }),
            git(),
        );
        sent.problem = Some("timed out".into());
        let card = github_card(&sent);
        assert_eq!(card.details[0].tone, Some(Tone::Warning));
        assert_eq!(texts(&card)[0], "Reading pull requests failed: timed out");
    }

    #[test]
    fn the_lists_wait_for_the_daemon_and_check_again_when_idle() {
        let connected = ConnectionStatus::Connected;
        let disconnected = ConnectionStatus::Disconnected("x".into());
        assert_eq!(
            source_control(None, &disconnected).version_control,
            CardList::Placeholder("Not connected to oneiricd.")
        );
        assert_eq!(
            source_control(None, &connected).providers,
            CardList::Placeholder("Asking oneiricd…")
        );
        assert!(!can_check(None, &connected));

        let mut sent = github(gh(WireGhSignIn::SignedOut), git());
        let shown = source_control(Some(&sent), &connected);
        assert_eq!(cards(&shown.version_control)[0].id, "git");
        assert_eq!(cards(&shown.providers)[0].id, "github");
        assert!(can_check(Some(&sent), &connected));
        assert!(!can_check(Some(&sent), &disconnected));
        sent.checking = true;
        assert!(!can_check(Some(&sent), &connected));
    }
}
