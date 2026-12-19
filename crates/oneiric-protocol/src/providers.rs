//! How each provider is set up on the daemon's machine, as the daemon last
//! checked it and clients show it (the settings window's Providers
//! section).
//!
//! The daemon works all of it out: where the provider's program is and how
//! it was found, its version against the range the adapter was tested
//! with, and what the program itself says about its sign-in. A client only
//! words it. oneiric never signs anyone in to a provider and never reads a
//! provider's credentials (ADR 0008): the sign-in state is what the
//! provider's own program reports.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ProjectId;
use crate::usage::WireProvider;

/// The allow rules Claude keeps in the folders oneiric's threads run in
/// (each project's root, and the home folder for threads in no project):
/// what "always allow" had Claude save (ADR 0013), with any rules the
/// user added there themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireAllowRules {
    /// Every rule, project by project in the order they were created,
    /// the home folder last, each folder's in its file's order.
    pub rules: Vec<WireAllowRule>,
    /// A folder whose settings could not be read, or a removal that did
    /// not happen, in words to show. Left out when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

/// One allow rule Claude keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireAllowRule {
    /// The project whose folder holds it; `null` for the home folder,
    /// where threads in no project run.
    pub project_id: Option<ProjectId>,
    /// That project's name; `null` for the home folder.
    pub project_name: Option<String>,
    /// The folder, as `remove_allow_rule` names it.
    pub folder: String,
    /// The rule as Claude wrote it (`Bash(pnpm add:*)`).
    pub rule: String,
    /// What it covers, in a few words (`pnpm add`).
    pub label: String,
}

/// One provider's setup, as last checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireProviderStatus {
    pub provider: WireProvider,
    /// A check is running; the rest is what the last one found.
    pub checking: bool,
    /// When the last check ended, in milliseconds since the Unix epoch;
    /// `null` before the first one has.
    pub checked_at_ms: Option<u64>,
    /// The provider's program.
    pub program: WireProgram,
    /// What the program says about its sign-in.
    pub sign_in: WireSignIn,
    /// The models the program offers, in its order; empty when it was not
    /// asked (not found, too old, or not checked yet).
    #[serde(default)]
    pub models: Vec<WireModel>,
}

/// A model a provider's program offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireModel {
    /// The name the program takes for it (`opus`), which the model
    /// setting holds.
    pub value: String,
    /// What the program calls it, for people (`Opus`).
    pub label: String,
    /// What the program says about it (`Opus 5.5 · For complex work`).
    pub description: Option<String>,
    /// It is the program's own pick, what it uses when no model is set:
    /// choosing it is the model setting unset.
    #[serde(default)]
    pub default: bool,
}

/// Where the provider's program is, or why there is none to run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireProgram {
    /// Not checked yet.
    Unchecked,
    /// Nothing runnable was found.
    Missing {
        reason: WireMissing,
        /// The path concerned: the one the settings name, or the launcher
        /// that was refused; `null` when nothing was found anywhere.
        path: Option<String>,
    },
    /// Found, at this absolute path.
    Found {
        path: String,
        found_by: WireFoundBy,
        version: WireVersion,
    },
}

/// Why no program can be run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireMissing {
    /// Not on `PATH`, nor where the provider's installer puts it.
    NotInstalled,
    /// Nothing runnable at the path the settings name.
    NotAtPath,
    /// Only a `.cmd` or `.bat` launcher, which cannot be started safely;
    /// the native program is needed.
    Launcher,
    /// The settings name a relative path; it must be absolute.
    RelativePath,
}

/// How the program was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WireFoundBy {
    /// At the path the settings name.
    Setting,
    /// On the daemon's `PATH`.
    Path,
    /// Where the provider's own installer puts it (Claude's:
    /// `~/.local/bin`).
    InstallFolder,
}

/// The program's version against the range the adapter was tested with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WireVersion {
    /// Within the tested range.
    Tested { version: String },
    /// Newer than the newest version tested: it runs, but its protocol may
    /// have changed.
    Newer {
        version: String,
        newest_tested: String,
    },
    /// Older than the oldest version tested: it is not run.
    TooOld {
        version: String,
        oldest_tested: String,
    },
    /// The version could not be learned, and why, for people.
    Unknown { reason: String },
}

/// What the provider's program says about its sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireSignIn {
    /// Not asked: there is no program to ask, it is too old, or no check
    /// has run.
    Unknown,
    /// Signed in to a plan, named as the program names it (`Claude Pro`).
    Plan { plan: String },
    /// Using a cloud platform or gateway rather than a plan: its id as the
    /// program sends it (`bedrock`) and its name, as the daemon words it
    /// (`Amazon Bedrock`).
    Platform { id: String, label: String },
    /// The program reported no plan and no platform: it may not be signed
    /// in. Signing in is done in the program itself, in a terminal.
    NoPlan,
    /// Asking failed, and why, for people.
    Failed { reason: String },
}
