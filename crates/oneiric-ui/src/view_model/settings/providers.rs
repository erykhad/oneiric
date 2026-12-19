//! What the Providers section's cards say: each provider's setup as the
//! daemon checked it ([`WireProviderStatus`]), in words. The daemon finds
//! the program, compares its version with the tested range and asks it
//! about its sign-in; this only words what it sent.
//!
//! oneiric never signs anyone in to a provider (ADR 0008): a provider
//! that reports no plan is signed in to in its own program, in a terminal.

use oneiric_protocol::providers::{
    WireAllowRules, WireFoundBy, WireMissing, WireProgram, WireProviderStatus, WireSignIn,
    WireVersion,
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

/// What Claude does without asking, under its card (board 36): the allow
/// rules Claude keeps in the folders threads run in, one flat list, each
/// naming its project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowRulesView {
    pub title: &'static str,
    pub intro: &'static str,
    pub rows: Vec<AllowRuleRow>,
    /// Why the list is empty, when it is.
    pub empty: Option<&'static str>,
    /// Under the list.
    pub note: &'static str,
    /// Folders whose settings could not be read, or a removal that did
    /// not happen, in the error tone.
    pub problems: Vec<String>,
}

/// One rule in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowRuleRow {
    /// What it covers, in code type (`pnpm add`).
    pub label: String,
    /// The rule as Claude wrote it, muted (`Bash(pnpm add:*)`).
    pub rule: String,
    /// The project whose folder holds it, or "No project" for the home
    /// folder.
    pub place: String,
    /// Where it is, as Remove names it.
    pub folder: String,
    /// Remove can be pressed: connected, and no removal on its way.
    pub can_remove: bool,
}

/// The heading and words of the list of rules.
pub const ALLOW_RULES_TITLE: &str = "Always allowed";
const ALLOW_RULES_INTRO: &str = "What Claude does without asking: the rules Always allow on an approval had it save, and any added by hand. Claude keeps each in its project’s .claude/settings.local.json, which claude in a terminal uses too.";
const ALLOW_RULES_EMPTY: &str = "Nothing yet. Always allow on an approval adds Claude’s rule here.";
const ALLOW_RULES_NOTE: &str =
    "Allow rules from the projects oneiric knows. Remove takes the rule out of that file.";
/// Where a rule in the home folder is, for threads in no project.
pub const NO_PROJECT_PLACE: &str = "No project";

/// The list of rules, from what the daemon last sent on this connection;
/// `None` until it has. `removing` says a removal is on its way, so no
/// Remove can be pressed until the rules come back.
pub fn allow_rules(
    rules: Option<&WireAllowRules>,
    removing: bool,
    connected: bool,
) -> Option<AllowRulesView> {
    let rules = rules.filter(|_| connected)?;
    let rows: Vec<AllowRuleRow> = rules
        .rules
        .iter()
        .map(|rule| AllowRuleRow {
            label: rule.label.clone(),
            rule: rule.rule.clone(),
            place: rule
                .project_name
                .clone()
                .unwrap_or_else(|| NO_PROJECT_PLACE.to_owned()),
            folder: rule.folder.clone(),
            can_remove: !removing,
        })
        .collect();
    Some(AllowRulesView {
        title: ALLOW_RULES_TITLE,
        intro: ALLOW_RULES_INTRO,
        empty: rows.is_empty().then_some(ALLOW_RULES_EMPTY),
        rows,
        note: ALLOW_RULES_NOTE,
        problems: rules.problems.clone(),
    })
}

/// A provider as the section shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderCard {
    pub provider: WireProvider,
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
        provider: status.provider,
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

    #[test]
    fn the_rules_are_one_list_each_naming_its_project() {
        use oneiric_protocol::ProjectId;
        use oneiric_protocol::providers::WireAllowRule;
        let rules = WireAllowRules {
            rules: vec![
                WireAllowRule {
                    project_id: Some(ProjectId::new(1)),
                    project_name: Some("api-server".into()),
                    folder: "C:\\work\\api-server".into(),
                    rule: "Bash(pnpm add:*)".into(),
                    label: "pnpm add".into(),
                },
                WireAllowRule {
                    project_id: None,
                    project_name: None,
                    folder: "C:\\Users\\eryk".into(),
                    rule: "WebFetch(domain:docs.rs)".into(),
                    label: "docs.rs".into(),
                },
            ],
            problems: vec!["could not read C:\\work\\x".into()],
        };
        let view = allow_rules(Some(&rules), false, true).unwrap();
        assert_eq!(view.title, "Always allowed");
        assert_eq!(view.empty, None);
        assert_eq!(
            view.rows,
            [
                AllowRuleRow {
                    label: "pnpm add".into(),
                    rule: "Bash(pnpm add:*)".into(),
                    place: "api-server".into(),
                    folder: "C:\\work\\api-server".into(),
                    can_remove: true,
                },
                AllowRuleRow {
                    label: "docs.rs".into(),
                    rule: "WebFetch(domain:docs.rs)".into(),
                    place: "No project".into(),
                    folder: "C:\\Users\\eryk".into(),
                    can_remove: true,
                },
            ]
        );
        assert_eq!(view.problems, ["could not read C:\\work\\x"]);
        // While a removal is on its way, Remove waits.
        let view = allow_rules(Some(&rules), true, true).unwrap();
        assert!(view.rows.iter().all(|row| !row.can_remove));
        // None read yet, or not connected: no list.
        assert_eq!(allow_rules(None, false, true), None);
        assert_eq!(allow_rules(Some(&rules), false, false), None);
        // None at all: says how one gets there.
        let view = allow_rules(Some(&WireAllowRules::default()), false, true).unwrap();
        assert_eq!(
            view.empty,
            Some("Nothing yet. Always allow on an approval adds Claude’s rule here.")
        );
    }
}
