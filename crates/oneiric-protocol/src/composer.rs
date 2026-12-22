//! What a client's composer sends besides words, and what it asks the
//! daemon for to offer it (ADR 0025): attachments, a new thread's first
//! message and choices, the files of a thread's folder, the commands and
//! skills its agent takes, and pasted images.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ProjectId, ThreadId, WirePermissionMode};

/// Something the user attached to a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAttachment {
    /// A file or folder on the daemon's machine: an absolute path, or one
    /// relative to the thread's working folder. The agent gets its
    /// contents (a folder's: what is in it).
    File { path: String },
    /// An image on the daemon's machine (an absolute path: a picked
    /// file's, or an `image_saved`'s), which the agent sees.
    Image { path: String },
    /// Issue `number` of the project's GitHub repository, read through
    /// `gh` when the message is sent.
    Issue { number: u64, title: String },
    /// Pull request `number` of the project's GitHub repository, read as
    /// an issue is.
    PullRequest { number: u64, title: String },
}

/// A message of the user's. It has words or attachments, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireUserMessage {
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<WireAttachment>,
}

/// What a new thread starts with besides where it works.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireThreadSetup {
    /// Its first message, sent as soon as it can run. With it `title` may
    /// be empty: the daemon names the thread after the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<WireUserMessage>,
    /// The permission mode it keeps, as `set_permission_mode`'s; left out,
    /// it follows the user's setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<WirePermissionMode>,
    /// How hard its model thinks, as `set_thread_effort`'s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// Whose folder a composer's question is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "in", rename_all = "snake_case")]
pub enum WirePlace {
    /// A thread's working folder.
    Thread { thread_id: ThreadId },
    /// A project's folder, for a thread not made yet.
    Project { project_id: ProjectId },
    /// The home folder, for a thread to be in no project.
    Home,
}

/// A file or folder a `find_files` found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireFoundFile {
    /// Relative to the folder searched, with `/` separators.
    pub path: String,
    /// Left out when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folder: bool,
}

/// A command or skill a message can start with: `/name`, then what it
/// takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireSlashCommand {
    pub name: String,
    pub description: String,
    /// What it takes, as the agent words it (`<words>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    pub origin: WireCommandOrigin,
}

/// Where a [`WireSlashCommand`] comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireCommandOrigin {
    Project,
    User,
    /// Synced from the user's account with the agent's maker.
    Synced,
    BuiltIn,
}
