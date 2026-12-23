//! Oneiric's own updates (ADR 0030): which version the daemon is, and how
//! it stands with a newer one.
//!
//! The daemon decides everything here; a client words it, asks for a check
//! or an install, and starts itself again once the daemon has been
//! replaced. Observed, not logged: nothing here is an event.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The daemon's version, and how it stands with a newer one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WireUpdate {
    /// The version of the daemon that sends this.
    pub version: String,
    pub state: WireUpdateState,
}

/// How the daemon stands with a newer version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireUpdateState {
    /// This daemon never updates itself, and why.
    Unavailable {
        reason: WireNoUpdates,
    },
    /// It has not checked since it started.
    Unchecked,
    Checking,
    /// No newer version is offered, as of `checked_at_ms`, in milliseconds
    /// since the Unix epoch.
    UpToDate {
        checked_at_ms: u64,
    },
    Downloading {
        version: String,
    },
    /// `version` is downloaded and verified: `install_update` switches to
    /// it. It stays so while the daemon checks again.
    Ready {
        version: String,
    },
    /// The updater is taking over: the daemon exits soon, and `version`'s
    /// serves at the same address, or this one again if that fails.
    Installing {
        version: String,
    },
    /// The last check, or its download, failed, and why, for people.
    CheckFailed {
        reason: String,
    },
    /// `version` was tried and did not go through, and why, for people:
    /// this version runs on, with nothing lost. It is offered again only
    /// once a client asks for a check.
    InstallFailed {
        version: String,
        reason: String,
    },
}

/// Why a daemon never updates itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum WireNoUpdates {
    /// It is a development build, not an installed one.
    Development,
    /// It was built without the key releases are checked with.
    NoKey,
    /// Its install already runs `version`: another daemon updated it, and
    /// this one is replaced the next time it starts.
    Superseded { version: String },
}
