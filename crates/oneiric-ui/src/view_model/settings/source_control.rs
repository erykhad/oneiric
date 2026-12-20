//! What the Source Control section shows under its settings: the version
//! control system oneiricd drives (the user's `git`) and the source
//! control providers it reads pull requests from (GitHub, through the
//! user's `gh`; ADR 0020), each as the daemon last checked it
//! ([`WireGithub`]). The daemon finds the programs, reads their versions
//! and asks `gh` about its sign-in; this only words what it sent.
//!
//! oneiric never signs anyone in to GitHub: the user runs `gh auth login`
//! in a terminal.

use oneiric_protocol::git::WireGitProgram;
use oneiric_protocol::github::{WireGhCli, WireGhSignIn, WireGithub};

use crate::view_model::{ConnectionStatus, Tone};

/// The section's lists, and whether they can be checked again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceControl {
    /// Under "Version control": git.
    pub version_control: ToolList,
    /// Under "Source control providers": GitHub.
    pub providers: ToolList,
    /// The refresh button: it asks the daemon to check every program
    /// again (`check_providers`).
    pub can_refresh: bool,
    /// A check runs.
    pub checking: bool,
}

/// One of the section's lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolList {
    Rows(Vec<ToolRow>),
    /// Nothing to list yet, and why: one muted line, as Zed draws an empty
    /// panel.
    Placeholder(&'static str),
}

/// A program as the section lists it: a status dot, its name and version,
/// and where it stands under them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRow {
    /// As selectors name it (`git`, `github`).
    pub id: &'static str,
    pub name: &'static str,
    /// The dot's tone; `None`: muted, nothing wrong but nothing to use.
    pub dot: Option<Tone>,
    /// What the program says it is (`git version 2.47.1`), shown in the
    /// code font; `None` when not found or not known.
    pub version: Option<String>,
    /// Where it stands (`Available`).
    pub status: String,
    /// The status's tone; `None`: muted.
    pub status_tone: Option<Tone>,
    /// More to say under the status, in the warning tone (why the pull
    /// requests could not be read).
    pub warning: Option<String>,
}

/// The section's lists from what the daemon last sent on this connection
/// (`None` before it has), `connection` saying how it stands.
pub fn source_control(github: Option<&WireGithub>, connection: &ConnectionStatus) -> SourceControl {
    let placeholder = match (connection, github) {
        (ConnectionStatus::Disconnected(_), _) => {
            Some("Not connected to oneiricd. What it finds shows once it is.")
        }
        (ConnectionStatus::Connecting, _) => Some("Connecting to oneiricd…"),
        (ConnectionStatus::Connected, None) => Some("Asking oneiricd…"),
        (ConnectionStatus::Connected, Some(_)) => None,
    };
    match (placeholder, github) {
        (None, Some(github)) => SourceControl {
            version_control: ToolList::Rows(vec![git_row(&github.git, github.checking)]),
            providers: ToolList::Rows(vec![github_row(github)]),
            can_refresh: !github.checking,
            checking: github.checking,
        },
        (placeholder, _) => {
            let why = placeholder.unwrap_or("Asking oneiricd…");
            SourceControl {
                version_control: ToolList::Placeholder(why),
                providers: ToolList::Placeholder(why),
                can_refresh: false,
                checking: false,
            }
        }
    }
}

/// Not checked yet: being checked, or waiting to be.
fn unchecked(id: &'static str, name: &'static str, checking: bool) -> ToolRow {
    ToolRow {
        id,
        name,
        dot: None,
        version: None,
        status: if checking {
            "Checking…"
        } else {
            "Not checked yet"
        }
        .to_owned(),
        status_tone: None,
        warning: None,
    }
}

/// Git's row: found, with its version, or not.
pub fn git_row(git: &WireGitProgram, checking: bool) -> ToolRow {
    let (id, name) = ("git", "Git");
    match git {
        WireGitProgram::Unchecked => unchecked(id, name, checking),
        // Threads' worktrees, the Changes tab and the git button need it.
        WireGitProgram::Missing { .. } => ToolRow {
            id,
            name,
            dot: Some(Tone::Error),
            version: None,
            status: "Not found".to_owned(),
            status_tone: None,
            warning: None,
        },
        WireGitProgram::Found { version, .. } => ToolRow {
            id,
            name,
            dot: Some(Tone::Success),
            version: version
                .as_ref()
                .map(|version| format!("git version {version}")),
            status: "Available".to_owned(),
            status_tone: None,
            warning: None,
        },
    }
}

/// GitHub's row: the user's `gh`, signed in or not, and why the pull
/// requests could not be read last, if they could not.
pub fn github_row(github: &WireGithub) -> ToolRow {
    let (id, name) = ("github", "GitHub");
    let mut row = match &github.cli {
        WireGhCli::Unchecked => unchecked(id, name, github.checking),
        // Optional: without it threads show no pull requests.
        WireGhCli::Missing { .. } => ToolRow {
            id,
            name,
            dot: None,
            version: None,
            status: "Not found".to_owned(),
            status_tone: None,
            warning: None,
        },
        WireGhCli::Found {
            version, sign_in, ..
        } => {
            let (dot, status, status_tone) = match sign_in {
                WireGhSignIn::SignedIn { login } => (
                    Some(Tone::Success),
                    format!("Authenticated as {login}"),
                    None,
                ),
                // Not a fault: GitHub is simply not used until it is.
                WireGhSignIn::SignedOut => (
                    None,
                    "Not signed in — run gh auth login in a terminal".to_owned(),
                    None,
                ),
                WireGhSignIn::Failed { reason } => (
                    Some(Tone::Warning),
                    format!("Couldn’t ask gh about its sign-in: {reason}"),
                    Some(Tone::Warning),
                ),
            };
            ToolRow {
                id,
                name,
                dot,
                version: version
                    .as_ref()
                    .map(|version| format!("gh version {version}")),
                status,
                status_tone,
                warning: None,
            }
        }
    };
    row.warning = github
        .problem
        .as_ref()
        .map(|problem| format!("Reading pull requests failed: {problem}"));
    row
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
            path: "C:/Program Files/GitHub CLI/gh.exe".into(),
            version: Some("2.106.0".into()),
            sign_in,
        }
    }

    fn git() -> WireGitProgram {
        WireGitProgram::Found {
            path: "C:/Program Files/Git/cmd/git.exe".into(),
            version: Some("2.47.1.windows.1".into()),
        }
    }

    fn rows(list: &ToolList) -> &[ToolRow] {
        match list {
            ToolList::Rows(rows) => rows,
            ToolList::Placeholder(why) => panic!("no rows: {why}"),
        }
    }

    #[test]
    fn a_found_git_is_available_with_its_version() {
        let row = git_row(&git(), false);
        assert_eq!(
            row,
            ToolRow {
                id: "git",
                name: "Git",
                dot: Some(Tone::Success),
                version: Some("git version 2.47.1.windows.1".into()),
                status: "Available".into(),
                status_tone: None,
                warning: None,
            }
        );
        let missing = git_row(
            &WireGitProgram::Missing {
                reason: "git was not found on PATH".into(),
            },
            false,
        );
        assert_eq!(
            (missing.dot, missing.version, missing.status.as_str()),
            (Some(Tone::Error), None, "Not found")
        );
        let checking = git_row(&WireGitProgram::Unchecked, true);
        assert_eq!(
            (checking.dot, checking.status.as_str()),
            (None, "Checking…")
        );
    }

    #[test]
    fn githubs_row_says_who_gh_is_signed_in_as() {
        let signed_in = github_row(&github(
            gh(WireGhSignIn::SignedIn {
                login: "octocat".into(),
            }),
            git(),
        ));
        assert_eq!(
            signed_in,
            ToolRow {
                id: "github",
                name: "GitHub",
                dot: Some(Tone::Success),
                version: Some("gh version 2.106.0".into()),
                status: "Authenticated as octocat".into(),
                status_tone: None,
                warning: None,
            }
        );
        let missing = github_row(&github(
            WireGhCli::Missing {
                reason: "gh was not found on PATH".into(),
            },
            git(),
        ));
        assert_eq!(
            (missing.dot, missing.version, missing.status.as_str()),
            (None, None, "Not found")
        );
    }

    /// Not signed in is no fault: muted, not the warning tone.
    #[test]
    fn a_signed_out_gh_is_muted_and_says_how_to_sign_in() {
        let row = github_row(&github(gh(WireGhSignIn::SignedOut), git()));
        assert_eq!(row.dot, None);
        assert_eq!(row.status_tone, None);
        assert_eq!(
            row.status,
            "Not signed in — run gh auth login in a terminal"
        );
        assert_eq!(row.version.as_deref(), Some("gh version 2.106.0"));
    }

    #[test]
    fn a_failed_read_of_the_pull_requests_is_a_warning() {
        let mut sent = github(
            gh(WireGhSignIn::SignedIn {
                login: "octocat".into(),
            }),
            git(),
        );
        sent.problem = Some("error connecting to api.github.com".into());
        assert_eq!(
            github_row(&sent).warning.as_deref(),
            Some("Reading pull requests failed: error connecting to api.github.com")
        );
    }

    #[test]
    fn the_lists_wait_for_the_daemon_and_refresh_when_idle() {
        let disconnected = source_control(None, &ConnectionStatus::Disconnected("x".into()));
        assert!(matches!(
            disconnected.version_control,
            ToolList::Placeholder(_)
        ));
        assert!(!disconnected.can_refresh);
        let asking = source_control(None, &ConnectionStatus::Connected);
        assert_eq!(asking.providers, ToolList::Placeholder("Asking oneiricd…"));

        let mut sent = github(gh(WireGhSignIn::SignedOut), git());
        let shown = source_control(Some(&sent), &ConnectionStatus::Connected);
        assert_eq!(rows(&shown.version_control)[0].id, "git");
        assert_eq!(rows(&shown.providers)[0].id, "github");
        assert!(shown.can_refresh && !shown.checking);
        sent.checking = true;
        let checking = source_control(Some(&sent), &ConnectionStatus::Connected);
        assert!(!checking.can_refresh && checking.checking);
    }
}
