//! What the Providers section's cards say: each provider's setup as the
//! daemon checked it ([`WireProviderStatus`]), in words. The daemon finds
//! the program, compares its version with the tested range and asks it
//! about its sign-in; this only words what it sent.
//!
//! oneiric never signs anyone in to a provider (ADR 0008): a provider
//! that reports no plan is signed in to in its own program, in a terminal.
//!
//! GitHub's card follows the providers' ([`github_card`]): whether the
//! user's `gh` is installed and signed in, which the daemon checks for
//! the threads' pull requests (ADR 0018). It is not a provider, but it is
//! set up the same way, in its own program.

use oneiric_protocol::github::{WireGhCli, WireGhSignIn, WireGithub};
use oneiric_protocol::providers::{
    WireFoundBy, WireMissing, WireProgram, WireProviderStatus, WireSignIn, WireVersion,
};
use oneiric_protocol::usage::WireProvider;

use crate::view_model::{ConnectionStatus, Tone};

/// What the Providers section shows above the providers' settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderList {
    /// A card per provider the daemon has, in the order it sent them.
    Cards(Vec<ProviderCard>),
    /// No list to show, and why: one muted line, as Zed draws an empty
    /// panel.
    Placeholder(&'static str),
}

/// The section's list: the providers the daemon sent on this connection
/// (`None` before it has), `connection` saying how it stands.
pub fn list(
    providers: Option<&[WireProviderStatus]>,
    connection: &ConnectionStatus,
) -> ProviderList {
    match (connection, providers) {
        (ConnectionStatus::Disconnected(_), _) => {
            ProviderList::Placeholder("Not connected to oneiricd. Its providers show once it is.")
        }
        (ConnectionStatus::Connecting, _) => ProviderList::Placeholder("Connecting to oneiricd…"),
        (ConnectionStatus::Connected, None) => {
            ProviderList::Placeholder("Asking oneiricd for its providers…")
        }
        (ConnectionStatus::Connected, Some([])) => {
            ProviderList::Placeholder("oneiricd has no providers.")
        }
        (ConnectionStatus::Connected, Some(providers)) => {
            ProviderList::Cards(providers.iter().map(card).collect())
        }
    }
}

/// What a card's header starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardMark {
    /// The provider's agent mark.
    Provider(WireProvider),
    /// GitHub, for `gh`.
    Github,
}

/// A provider (or GitHub) as the section shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCard {
    pub mark: CardMark,
    /// As selectors name it (`claude`).
    pub id: &'static str,
    /// What people call it (`Claude`).
    pub name: &'static str,
    /// Where it stands, in a few words, and in what tone.
    pub headline: String,
    pub tone: Tone,
    /// What else there is to know, one line each: the version, where the
    /// program is, what to do.
    pub details: Vec<CardLine>,
    /// A check is running.
    pub checking: bool,
    /// What the Check again button says.
    pub check_label: &'static str,
    /// Check again can be asked for now: no check is running.
    pub can_check: bool,
}

/// One line under a card's headline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardLine {
    pub text: String,
    /// `None`: muted, as plain detail.
    pub tone: Option<Tone>,
}

impl CardLine {
    fn muted(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tone: None,
        }
    }

    fn toned(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            text: text.into(),
            tone: Some(tone),
        }
    }
}

/// What people call `provider`, and what selectors call it.
pub fn names(provider: WireProvider) -> (&'static str, &'static str) {
    match provider {
        WireProvider::Claude => ("Claude", "claude"),
    }
}

/// The card for one provider, as the daemon last checked it (while
/// connected: there is no card otherwise).
pub fn card(status: &WireProviderStatus) -> ProviderCard {
    let (name, id) = names(status.provider);
    let (headline, tone, details) = worded(status);
    ProviderCard {
        mark: CardMark::Provider(status.provider),
        id,
        name,
        headline,
        tone,
        details,
        checking: status.checking,
        check_label: if status.checking {
            "Checking…"
        } else {
            "Check again"
        },
        can_check: !status.checking,
    }
}

/// The headline, its tone and the lines under it for what the daemon sent.
fn worded(status: &WireProviderStatus) -> (String, Tone, Vec<CardLine>) {
    match &status.program {
        WireProgram::Unchecked => {
            let headline = if status.checking {
                "Checking…"
            } else {
                "Not checked yet"
            };
            (headline.to_owned(), Tone::Accent, Vec::new())
        }
        WireProgram::Missing { reason, path } => missing(*reason, path.as_deref()),
        WireProgram::Found {
            path,
            found_by,
            version,
        } => found(path, *found_by, version, &status.sign_in),
    }
}

fn missing(reason: WireMissing, path: Option<&str>) -> (String, Tone, Vec<CardLine>) {
    let path = path.unwrap_or("the path set");
    let (headline, line) = match reason {
        WireMissing::NotInstalled => (
            "Not found",
            "No claude on PATH or in ~/.local/bin. Install Claude, or choose where claude is \
             below."
                .to_owned(),
        ),
        WireMissing::NotAtPath => (
            "Not found",
            format!(
                "Nothing runnable at {path}. Choose claude again, or reset the path to look for \
                 it on PATH."
            ),
        ),
        WireMissing::Launcher => (
            "Can’t be started",
            format!(
                "{path} is a cmd.exe launcher, which can’t be started safely. Install the native \
                 claude."
            ),
        ),
        WireMissing::RelativePath => (
            "Not found",
            format!("{path} is a relative path. Choose the claude program itself."),
        ),
    };
    (
        headline.to_owned(),
        Tone::Error,
        vec![CardLine::toned(line, Tone::Error)],
    )
}

fn found(
    path: &str,
    found_by: WireFoundBy,
    version: &WireVersion,
    sign_in: &WireSignIn,
) -> (String, Tone, Vec<CardLine>) {
    let location = CardLine::muted(format!(
        "{path} · {}",
        match found_by {
            WireFoundBy::Setting => "the path set below",
            WireFoundBy::Path => "found on PATH",
            WireFoundBy::InstallFolder => "found in ~/.local/bin",
        }
    ));
    let version_line = match version {
        WireVersion::Tested { version } => {
            CardLine::muted(format!("claude {version} · a tested version"))
        }
        WireVersion::Newer {
            version,
            newest_tested,
        } => CardLine::toned(
            format!(
                "claude {version} is newer than oneiric was tested with ({newest_tested}). It \
                     runs, but may not work as expected."
            ),
            Tone::Warning,
        ),
        WireVersion::TooOld {
            version,
            oldest_tested,
        } => {
            let line = CardLine::toned(
                format!(
                    "claude {version} is older than {oldest_tested}, the oldest version oneiric \
                     runs. Update Claude."
                ),
                Tone::Error,
            );
            return ("Too old".to_owned(), Tone::Error, vec![line, location]);
        }
        WireVersion::Unknown { reason } => {
            let line = CardLine::toned(
                format!("Its version could not be read: {reason}"),
                Tone::Error,
            );
            return (
                "Version unknown".to_owned(),
                Tone::Error,
                vec![line, location],
            );
        }
    };
    let (headline, tone, hint) = match sign_in {
        WireSignIn::Plan { plan } => (format!("Ready · {plan}"), Tone::Success, None),
        WireSignIn::Platform { label, .. } => (format!("Ready · {label}"), Tone::Success, None),
        WireSignIn::NoPlan => (
            "No plan reported".to_owned(),
            Tone::Warning,
            Some(CardLine::toned(
                "claude reported no Claude plan. If it isn’t signed in, run claude in a \
                 terminal to sign in.",
                Tone::Warning,
            )),
        ),
        WireSignIn::Failed { reason } => (
            "Couldn’t ask claude".to_owned(),
            Tone::Warning,
            Some(CardLine::toned(
                format!(
                    "Asking it about its sign-in failed: {reason}. If it isn’t signed in, run \
                     claude in a terminal to sign in."
                ),
                Tone::Warning,
            )),
        ),
        WireSignIn::Unknown => ("Found".to_owned(), Tone::Success, None),
    };
    let mut details: Vec<CardLine> = hint.into_iter().collect();
    details.push(version_line);
    details.push(location);
    (headline, tone, details)
}

/// GitHub's card: the user's `gh` as the daemon last checked it, and why
/// the threads' pull requests could not be read last, if they could not.
pub fn github_card(github: &WireGithub) -> ProviderCard {
    let (headline, tone, mut details) = match &github.cli {
        WireGhCli::Unchecked => {
            let headline = if github.checking {
                "Checking…"
            } else {
                "Not checked yet"
            };
            (headline.to_owned(), Tone::Accent, Vec::new())
        }
        WireGhCli::Missing { .. } => (
            "Not found".to_owned(),
            Tone::Warning,
            vec![CardLine::toned(
                "No gh on PATH. Install the GitHub CLI and run gh auth login in a terminal to \
                 see threads’ pull requests.",
                Tone::Warning,
            )],
        ),
        WireGhCli::Found {
            path,
            version,
            sign_in,
        } => {
            let (headline, tone, hint) = match sign_in {
                WireGhSignIn::SignedIn { login } => {
                    (format!("Signed in · {login}"), Tone::Success, None)
                }
                WireGhSignIn::SignedOut => (
                    "Not signed in".to_owned(),
                    Tone::Warning,
                    Some(CardLine::toned(
                        "gh isn’t signed in to github.com. Run gh auth login in a terminal.",
                        Tone::Warning,
                    )),
                ),
                WireGhSignIn::Failed { reason } => (
                    "Couldn’t ask gh".to_owned(),
                    Tone::Warning,
                    Some(CardLine::toned(
                        format!("Asking it about its sign-in failed: {reason}"),
                        Tone::Warning,
                    )),
                ),
            };
            let mut details: Vec<CardLine> = hint.into_iter().collect();
            details.push(CardLine::muted(match version {
                Some(version) => format!("gh {version} · {path}"),
                None => path.clone(),
            }));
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
    ProviderCard {
        mark: CardMark::Github,
        id: "github",
        name: "GitHub",
        headline,
        tone,
        details,
        checking: github.checking,
        check_label: if github.checking {
            "Checking…"
        } else {
            "Check again"
        },
        can_check: !github.checking,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(program: WireProgram, sign_in: WireSignIn) -> WireProviderStatus {
        WireProviderStatus {
            provider: WireProvider::Claude,
            checking: false,
            checked_at_ms: Some(1),
            program,
            sign_in,
            models: Vec::new(),
        }
    }

    fn found_at(version: WireVersion) -> WireProgram {
        WireProgram::Found {
            path: "C:/u/.local/bin/claude.exe".into(),
            found_by: WireFoundBy::InstallFolder,
            version,
        }
    }

    fn tested() -> WireVersion {
        WireVersion::Tested {
            version: "2.1.352".into(),
        }
    }

    fn texts(card: &ProviderCard) -> Vec<&str> {
        card.details.iter().map(|line| line.text.as_str()).collect()
    }

    fn github(cli: WireGhCli) -> WireGithub {
        WireGithub {
            checking: false,
            checked_at_ms: Some(1),
            cli,
            pull_requests: Vec::new(),
            on_github: Vec::new(),
            read_at_ms: None,
            stale: false,
            problem: None,
        }
    }

    fn gh_found(sign_in: WireGhSignIn) -> WireGhCli {
        WireGhCli::Found {
            path: "C:/Program Files/GitHub CLI/gh.exe".into(),
            version: Some("2.106.0".into()),
            sign_in,
        }
    }

    #[test]
    fn githubs_card_says_whether_gh_is_signed_in() {
        let signed_in = github_card(&github(gh_found(WireGhSignIn::SignedIn {
            login: "octocat".into(),
        })));
        assert_eq!(
            (signed_in.mark, signed_in.id, signed_in.name),
            (CardMark::Github, "github", "GitHub")
        );
        assert_eq!(signed_in.headline, "Signed in · octocat");
        assert_eq!(signed_in.tone, Tone::Success);
        assert_eq!(
            texts(&signed_in),
            ["gh 2.106.0 · C:/Program Files/GitHub CLI/gh.exe"]
        );
        let signed_out = github_card(&github(gh_found(WireGhSignIn::SignedOut)));
        assert_eq!(signed_out.headline, "Not signed in");
        assert_eq!(
            texts(&signed_out)[0],
            "gh isn’t signed in to github.com. Run gh auth login in a terminal."
        );
        let missing = github_card(&github(WireGhCli::Missing {
            reason: "gh was not found on PATH".into(),
        }));
        assert_eq!(
            (missing.headline.as_str(), missing.tone),
            ("Not found", Tone::Warning)
        );
    }

    #[test]
    fn a_failed_read_of_the_pull_requests_is_said_first() {
        let mut sent = github(gh_found(WireGhSignIn::SignedIn {
            login: "octocat".into(),
        }));
        sent.problem = Some("error connecting to api.github.com".into());
        sent.checking = true;
        let card = github_card(&sent);
        assert_eq!(
            texts(&card)[0],
            "Reading pull requests failed: error connecting to api.github.com"
        );
        assert_eq!((card.check_label, card.can_check), ("Checking…", false));
    }

    #[test]
    fn a_ready_claude_names_its_plan_version_and_place() {
        let status = status(
            found_at(tested()),
            WireSignIn::Plan {
                plan: "Claude Pro".into(),
            },
        );
        let card = card(&status);
        assert_eq!((card.name, card.id), ("Claude", "claude"));
        assert_eq!(card.headline, "Ready · Claude Pro");
        assert_eq!(card.tone, Tone::Success);
        assert_eq!(
            texts(&card),
            [
                "claude 2.1.352 · a tested version",
                "C:/u/.local/bin/claude.exe · found in ~/.local/bin",
            ]
        );
        assert!(card.can_check);
    }

    #[test]
    fn a_platform_is_named_as_the_daemon_words_it() {
        let status = status(
            found_at(tested()),
            WireSignIn::Platform {
                id: "bedrock".into(),
                label: "Amazon Bedrock".into(),
            },
        );
        assert_eq!(card(&status).headline, "Ready · Amazon Bedrock");
    }

    #[test]
    fn a_newer_claude_runs_with_a_warning() {
        let status = status(
            found_at(WireVersion::Newer {
                version: "2.2.0".into(),
                newest_tested: "2.1.352".into(),
            }),
            WireSignIn::Plan {
                plan: "Claude Max".into(),
            },
        );
        let card = card(&status);
        assert_eq!(card.headline, "Ready · Claude Max");
        assert_eq!(card.details[0].tone, Some(Tone::Warning));
        assert!(
            card.details[0]
                .text
                .contains("newer than oneiric was tested")
        );
    }

    #[test]
    fn a_claude_too_old_says_to_update_it() {
        let status = status(
            found_at(WireVersion::TooOld {
                version: "2.0.1".into(),
                oldest_tested: "2.1.352".into(),
            }),
            WireSignIn::Unknown,
        );
        let card = card(&status);
        assert_eq!(card.headline, "Too old");
        assert_eq!(card.tone, Tone::Error);
        assert!(card.details[0].text.ends_with("Update Claude."));
    }

    #[test]
    fn no_plan_points_to_signing_in_through_claude_itself() {
        let status = status(found_at(tested()), WireSignIn::NoPlan);
        let card = card(&status);
        assert_eq!(card.headline, "No plan reported");
        assert_eq!(card.tone, Tone::Warning);
        assert!(
            card.details[0]
                .text
                .contains("run claude in a terminal to sign in"),
            "{:?}",
            card.details
        );
    }

    #[test]
    fn a_missing_claude_says_where_it_looked_and_what_to_do() {
        let card_for = |reason, path: Option<&str>| {
            let status = status(
                WireProgram::Missing {
                    reason,
                    path: path.map(str::to_owned),
                },
                WireSignIn::Unknown,
            );
            card(&status)
        };
        let not_installed = card_for(WireMissing::NotInstalled, None);
        assert_eq!(not_installed.headline, "Not found");
        assert_eq!(not_installed.tone, Tone::Error);
        assert!(texts(&not_installed)[0].starts_with("No claude on PATH or in ~/.local/bin"));
        let not_there = card_for(WireMissing::NotAtPath, Some("D:/claude.exe"));
        assert!(texts(&not_there)[0].starts_with("Nothing runnable at D:/claude.exe."));
        let launcher = card_for(WireMissing::Launcher, Some("C:/npm/claude.cmd"));
        assert_eq!(launcher.headline, "Can’t be started");
        assert!(texts(&launcher)[0].contains("Install the native claude"));
    }

    #[test]
    fn a_check_running_cannot_be_asked_for_again() {
        let mut checking = status(found_at(tested()), WireSignIn::NoPlan);
        checking.checking = true;
        let card = card(&checking);
        assert!(card.checking);
        assert!(!card.can_check);
        assert_eq!(card.check_label, "Checking…");
        // The last check's result stays while the next runs.
        assert_eq!(card.headline, "No plan reported");
    }

    fn claude_ready() -> WireProviderStatus {
        status(
            found_at(tested()),
            WireSignIn::Plan {
                plan: "Claude Pro".into(),
            },
        )
    }

    #[test]
    fn the_list_is_the_providers_the_daemon_sent_in_its_order() {
        let sent = [claude_ready()];
        let ProviderList::Cards(cards) = list(Some(&sent), &ConnectionStatus::Connected) else {
            panic!("expected cards");
        };
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].name, "Claude");
        assert_eq!(cards[0].headline, "Ready · Claude Pro");
    }

    #[test]
    fn without_a_list_from_the_daemon_the_section_says_why() {
        let sent = [claude_ready()];
        let disconnected = ConnectionStatus::Disconnected("connection refused".into());
        // What was sent before belongs to a connection that is gone.
        assert_eq!(
            list(Some(&sent), &disconnected),
            ProviderList::Placeholder("Not connected to oneiricd. Its providers show once it is.")
        );
        assert_eq!(
            list(None, &ConnectionStatus::Connecting),
            ProviderList::Placeholder("Connecting to oneiricd…")
        );
        assert_eq!(
            list(None, &ConnectionStatus::Connected),
            ProviderList::Placeholder("Asking oneiricd for its providers…")
        );
        assert_eq!(
            list(Some(&[]), &ConnectionStatus::Connected),
            ProviderList::Placeholder("oneiricd has no providers.")
        );
    }
}
