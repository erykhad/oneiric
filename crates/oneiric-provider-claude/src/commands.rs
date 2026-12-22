//! The commands and skills a message can start with (`/name …`), as
//! `claude` offers them in a folder: the user's own, the project's, those
//! synced from claude.ai and its built-in ones. They come from
//! `initialize`, so nothing of the user's is read here and no model is
//! asked. A `claude` that runs a thread takes `/name …` as a message.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use serde_json::Value;

use crate::binary::{Claude, FindError, VersionError};
use crate::config::ConfigFeed;
use crate::control::Initialized;
use crate::probe::{ProbeError, probe_account};

/// A command or skill `claude` offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommand {
    /// What follows the slash.
    pub name: String,
    /// What it does, in a line where `claude` has one.
    pub description: String,
    /// What it takes (`<words>`), if it says.
    pub argument_hint: Option<String>,
    pub origin: CommandOrigin,
}

/// Where a [`SlashCommand`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CommandOrigin {
    /// The project's own (`.claude/`).
    Project,
    /// The user's own, or a plugin's of theirs.
    User,
    /// Synced from the user's claude.ai account.
    Synced,
    /// `claude`'s own.
    BuiltIn,
}

/// The built-in commands left out: what oneiric does itself, so `claude`
/// and the thread would disagree (its model, effort and session), and what
/// only a terminal shows.
const LEFT_OUT: [&str; 19] = [
    "agents",
    "auto-mode-setup",
    "clear",
    "color",
    "config",
    "effort",
    "extra-usage",
    "fast",
    "focus",
    "heapdump",
    "list-agents",
    "mcp",
    "model",
    "output-style",
    "reload-plugins",
    "reload-skills",
    "rename",
    "usage-credits",
    "workflow-launch-exec",
];

impl Initialized {
    /// What a message can start with, the project's first, then the user's
    /// own, then the rest, each in the order `claude` lists them.
    pub fn slash_commands(&self) -> Vec<SlashCommand> {
        let mut commands: Vec<SlashCommand> = self.raw["commands"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(command)
            .collect();
        commands.sort_by_key(|command| command.origin);
        commands
    }
}

fn command(value: &Value) -> Option<SlashCommand> {
    let name = value["name"].as_str().filter(|name| !name.is_empty())?;
    let origin = match (value["builtin"].as_bool(), value["source"].as_str()) {
        (Some(true), _) => CommandOrigin::BuiltIn,
        (_, Some("project" | "local")) => CommandOrigin::Project,
        (_, Some("synced")) => CommandOrigin::Synced,
        _ => CommandOrigin::User,
    };
    if origin == CommandOrigin::BuiltIn && (name.starts_with('_') || LEFT_OUT.contains(&name)) {
        return None;
    }
    let text = |field: &str| {
        value[field]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    let whole = text("description").unwrap_or_default();
    // It ends with where the command is from (" (user)"), which `origin`
    // says.
    let whole = value["descriptionEnding"]
        .as_str()
        .and_then(|ending| whole.strip_suffix(ending.trim_end()))
        .unwrap_or(whole);
    let line = text("menuDescription").unwrap_or(whole);
    Some(SlashCommand {
        name: name.to_owned(),
        description: line.lines().next().unwrap_or_default().trim().to_owned(),
        argument_hint: text("argumentHint").map(str::to_owned),
        origin,
    })
}

/// Why the commands could not be listed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandsError {
    #[error(transparent)]
    NotFound(#[from] FindError),
    #[error(transparent)]
    Version(#[from] VersionError),
    #[error(transparent)]
    Probe(#[from] ProbeError),
}

/// The commands being asked for.
pub type Listing = Pin<Box<dyn Future<Output = Result<Vec<SlashCommand>, CommandsError>> + Send>>;

/// Lists the commands a folder's threads can use: the user's own `claude`
/// ([`UsersClaudeCommands`]), or, behind `test-support`, the fake
/// (`testing::FakeClaude`).
pub trait CommandLister: Send + Sync + 'static {
    /// What `claude` offers in the working folder `cwd`.
    fn list(&self, cwd: PathBuf) -> Listing;
}

/// The user's own `claude`, found again and its version checked for every
/// listing, as for a thread's run (ADR 0008). It starts one in the folder
/// with no prompt, as the status check does, and stops it once it has
/// said.
#[derive(Debug, Clone)]
pub struct UsersClaudeCommands {
    config: ConfigFeed,
}

impl UsersClaudeCommands {
    pub fn new(config: ConfigFeed) -> Self {
        Self { config }
    }
}

impl CommandLister for UsersClaudeCommands {
    fn list(&self, cwd: PathBuf) -> Listing {
        let explicit = self.config.borrow().path.clone();
        Box::pin(async move {
            let claude = Claude::find(explicit.as_deref())?;
            let version = claude.check_version().await?;
            Ok(probe_account(&claude, version, &cwd)
                .await?
                .slash_commands())
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn commands_are_listed_the_projects_first_without_what_oneiric_does_itself() {
        let init = Initialized::decode(json!({"commands": [
            {"name": "compact", "description": "Free up context", "argumentHint": "<what>", "builtin": true},
            {"name": "model", "description": "Set the AI model", "builtin": true},
            {"name": "__remote-workflow", "description": "Run it", "builtin": true},
            {"name": "code-review", "description": "Review the diff, at length", "menuDescription": "Review the diff", "builtin": true},
            {"name": "tdd", "description": "Test-driven development. (user)", "descriptionEnding": " (user)", "source": "user", "argumentHint": ""},
            {"name": "pdf", "description": "PDFs (claude.ai sync)", "descriptionEnding": " (claude.ai sync)", "source": "synced"},
            {"name": "shout", "description": "Says it loud.\nAlways. (project)", "descriptionEnding": " (project)", "source": "project", "argumentHint": "<words>"},
            {"description": "nameless"},
        ]}))
        .unwrap();
        let listed: Vec<_> = init
            .slash_commands()
            .into_iter()
            .map(|c| (c.name, c.description, c.argument_hint, c.origin))
            .collect();
        let row = |name: &str, says: &str, hint: Option<&str>, origin| {
            (
                name.to_owned(),
                says.to_owned(),
                hint.map(str::to_owned),
                origin,
            )
        };
        assert_eq!(
            listed,
            [
                row(
                    "shout",
                    "Says it loud.",
                    Some("<words>"),
                    CommandOrigin::Project
                ),
                row("tdd", "Test-driven development.", None, CommandOrigin::User),
                row("pdf", "PDFs", None, CommandOrigin::Synced),
                row(
                    "compact",
                    "Free up context",
                    Some("<what>"),
                    CommandOrigin::BuiltIn
                ),
                row(
                    "code-review",
                    "Review the diff",
                    None,
                    CommandOrigin::BuiltIn
                ),
            ]
        );
    }

    /// What the recorded `claude` offers reads whole: every built-in one
    /// left in has a name and says what it does.
    #[test]
    fn the_recorded_commands_are_read() {
        let answer = crate::replay::load("2.1.352", "plain-turn", 0)
            .into_iter()
            .find_map(|step| match step {
                crate::replay::Step::Out(line) => {
                    let line: Value = serde_json::from_str(&line).unwrap();
                    let answer = &line["response"]["response"];
                    answer["commands"].is_array().then(|| answer.clone())
                }
                _ => None,
            })
            .unwrap();
        let commands = Initialized::decode(answer).unwrap().slash_commands();
        assert!(commands.iter().any(|c| c.name == "compact"));
        assert!(commands.iter().all(|c| !c.description.is_empty()));
        assert!(!commands.iter().any(|c| c.name == "model"));
    }
}
