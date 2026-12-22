//! Whether the user's `gh` is installed and signed in to GitHub.
//!
//! The sign-in is what `gh auth status --json hosts` reports for
//! github.com: the active account's login, or none. Its token is never
//! asked for (`--show-token` is not passed) and nothing of gh's own files
//! is read.

use std::path::PathBuf;

use serde::Deserialize;

use crate::remote::GITHUB_HOST;
use crate::run::Gh;

/// How the user's `gh` is set up, as one check found it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhCheck {
    /// No `gh` could be found, and why, for people.
    Missing { reason: String },
    /// Found at `path`.
    Found {
        path: PathBuf,
        /// As `gh --version` says it (`2.106.0`); `None` if it could not
        /// be read.
        version: Option<String>,
        sign_in: SignIn,
    },
}

impl GhCheck {
    /// Whether pull requests can be asked for.
    pub fn signed_in(&self) -> bool {
        matches!(
            self,
            Self::Found {
                sign_in: SignIn::SignedIn { .. },
                ..
            }
        )
    }
}

/// What `gh` says about its sign-in to github.com.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignIn {
    /// Signed in, as this account.
    SignedIn { login: String },
    /// No account for github.com, or its token no longer works: the user
    /// runs `gh auth login` in a terminal.
    SignedOut,
    /// Asking failed, and why, for people.
    Failed(String),
}

/// Check the user's `gh`, start to finish.
pub async fn check(gh: &dyn Gh) -> GhCheck {
    let path = match gh.locate() {
        Ok(path) => path,
        Err(err) => {
            return GhCheck::Missing {
                reason: err.to_string(),
            };
        }
    };
    let version = match gh.run(vec!["--version".into()]).await {
        Ok(ran) if ran.success => parse_version(&ran.stdout),
        Ok(_) | Err(_) => None,
    };
    let args = [
        "auth",
        "status",
        "--hostname",
        GITHUB_HOST,
        "--json",
        "hosts",
    ];
    let sign_in = match gh.run(args.map(str::to_owned).to_vec()).await {
        Ok(ran) => parse_auth_status(&ran.stdout, &ran.stderr),
        Err(err) => SignIn::Failed(err.to_string()),
    };
    GhCheck::Found {
        path,
        version,
        sign_in,
    }
}

/// The version in `gh --version`'s first line (`gh version 2.106.0
/// (2026-11-25)`).
pub(crate) fn parse_version(stdout: &str) -> Option<String> {
    let line = stdout.lines().next()?;
    let rest = line.trim().strip_prefix("gh version ")?;
    let version = rest.split_whitespace().next()?;
    (!version.is_empty()).then(|| version.to_owned())
}

#[derive(Deserialize)]
struct Status {
    #[serde(default)]
    hosts: std::collections::HashMap<String, Vec<Account>>,
}

#[derive(Deserialize)]
struct Account {
    #[serde(default)]
    state: String,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    login: String,
}

/// What `gh auth status --json hosts` printed: the active github.com
/// account if its token works. Output that is not that JSON (a `gh` too
/// old for `--json`, say) is a failure, in gh's own words.
pub(crate) fn parse_auth_status(stdout: &str, stderr: &str) -> SignIn {
    let Ok(status) = serde_json::from_str::<Status>(stdout.trim()) else {
        let said = [stderr.trim(), stdout.trim()]
            .into_iter()
            .find(|said| !said.is_empty())
            .unwrap_or("gh auth status printed nothing");
        return SignIn::Failed(said.lines().next().unwrap_or(said).to_owned());
    };
    let accounts = status.hosts.get(GITHUB_HOST).map_or(&[][..], Vec::as_slice);
    match accounts.iter().find(|account| account.active) {
        Some(account) if account.state == "success" && !account.login.is_empty() => {
            SignIn::SignedIn {
                login: account.login.clone(),
            }
        }
        _ => SignIn::SignedOut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_is_read_from_the_first_line() {
        let stdout =
            "gh version 2.106.0 (2026-11-25)\nhttps://github.com/cli/cli/releases/tag/v2.106.0\n";
        assert_eq!(parse_version(stdout).as_deref(), Some("2.106.0"));
        assert_eq!(parse_version("something else"), None);
        assert_eq!(parse_version(""), None);
    }

    /// Recorded from gh 2.106.0, signed in through the keyring.
    const SIGNED_IN: &str = include_str!("../fixtures/auth-status-signed-in.json");

    #[test]
    fn the_active_account_is_the_sign_in() {
        assert_eq!(
            parse_auth_status(SIGNED_IN, ""),
            SignIn::SignedIn {
                login: "octocat".into()
            }
        );
    }

    #[test]
    fn an_inactive_or_broken_account_is_signed_out() {
        let broken = r#"{"hosts":{"github.com":[{"state":"error","error":"bad credentials","active":true,"host":"github.com","login":"octocat","tokenSource":"keyring"}]}}"#;
        assert_eq!(parse_auth_status(broken, ""), SignIn::SignedOut);
        let inactive = r#"{"hosts":{"github.com":[{"state":"success","active":false,"host":"github.com","login":"octocat"}]}}"#;
        assert_eq!(parse_auth_status(inactive, ""), SignIn::SignedOut);
        assert_eq!(parse_auth_status(r#"{"hosts":{}}"#, ""), SignIn::SignedOut);
        let elsewhere =
            r#"{"hosts":{"ghe.example.com":[{"state":"success","active":true,"login":"me"}]}}"#;
        assert_eq!(parse_auth_status(elsewhere, ""), SignIn::SignedOut);
    }

    #[test]
    fn output_that_is_not_the_json_fails_in_ghs_words() {
        assert_eq!(
            parse_auth_status(
                "",
                "unknown flag: --json\n\nUsage:  gh auth status [flags]\n"
            ),
            SignIn::Failed("unknown flag: --json".into())
        );
        assert_eq!(
            parse_auth_status("", ""),
            SignIn::Failed("gh auth status printed nothing".into())
        );
    }
}
