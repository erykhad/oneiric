//! oneiric's own updater. See `docs/adr/0004-self-built-updater.md`.
//!
//! - [`manifest`]: the signed release manifest.
//! - [`trust`] and [`check`]: verifying a manifest and deciding whether it
//!   offers this install an update (pure, no IO).
//! - [`fetch`]: HTTPS downloads checked against the manifest while streaming.
//! - [`layout`]: the per-user install root, side-by-side versions, the
//!   pointer file.
//! - [`stage`]: unpacking a verified archive next to the running version.
//! - [`apply`]: switching versions with a SQLite snapshot, a trial daemon
//!   and rollback.
//! - [`install`]: what the installer may do (no downgrades, never under a
//!   running daemon).
//! - [`release`]: writing a manifest in the release workflow.
//!
//! Binaries: `oneiric-updater` (CLI over all of the above) and
//! `oneiric-launcher` (what shortcuts start).

pub mod apply;
pub mod check;
mod disk;
pub mod fetch;
pub mod install;
pub mod journal;
pub mod layout;
pub mod manifest;
pub mod release;
pub mod stage;
pub mod trust;

use std::time::SystemTime;

use semver::Version;

use crate::check::{Outcome, Policy, Rejection};
use crate::fetch::{FetchError, Fetcher};
use crate::layout::{InstallRoot, LayoutError};
use crate::manifest::signature_url;
use crate::stage::StageError;
use crate::trust::TrustedKey;

/// Manifests and signatures are small; anything bigger is refused unread.
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
pub const MAX_SIGNATURE_BYTES: u64 = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error(transparent)]
    Fetch(#[from] FetchError),
    #[error("manifest refused: {0}")]
    Rejected(Box<Rejection>),
    #[error(transparent)]
    Stage(#[from] StageError),
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error("signature file is not UTF-8")]
    SignatureNotText,
}

impl From<Rejection> for UpdateError {
    fn from(rejection: Rejection) -> Self {
        Self::Rejected(Box::new(rejection))
    }
}

/// What [`fetch_and_stage`] did.
#[derive(Debug, Clone, PartialEq)]
pub enum StageOutcome {
    UpToDate,
    NotInRollout {
        version: Version,
    },
    /// `version` is unpacked in its version directory, ready to apply.
    Staged {
        version: Version,
    },
}

/// Inputs to [`fetch_and_stage`] besides the network and the key.
#[derive(Debug, Clone)]
pub struct StageRequest<'a> {
    pub manifest_url: &'a str,
    pub channel: &'a str,
    pub current: &'a Version,
    pub target: &'a str,
    pub now: SystemTime,
}

/// Fetch the manifest and its signature, verify them, and if a newer
/// version is offered to this install, download, verify and unpack it into
/// the install root. Never touches the running version or the pointer.
pub fn fetch_and_stage(
    fetcher: &Fetcher,
    key: &TrustedKey,
    root: &InstallRoot,
    request: &StageRequest<'_>,
) -> Result<StageOutcome, UpdateError> {
    let manifest_bytes = fetcher.get_small(request.manifest_url, MAX_MANIFEST_BYTES)?;
    let signature = fetcher.get_small(&signature_url(request.manifest_url), MAX_SIGNATURE_BYTES)?;
    let signature = String::from_utf8(signature).map_err(|_| UpdateError::SignatureNotText)?;
    let install_id = root.install_id()?;
    let outcome = check::check(
        &manifest_bytes,
        &signature,
        key,
        &Policy {
            channel: request.channel,
            current: request.current,
            target: request.target,
            install_id: &install_id,
            now: request.now,
        },
    )?;
    let (manifest, file) = match outcome {
        Outcome::UpToDate => return Ok(StageOutcome::UpToDate),
        Outcome::NotInRollout { version } => return Ok(StageOutcome::NotInRollout { version }),
        Outcome::Available { manifest, file } => (manifest, file),
    };
    let downloads = root.updates_dir().join("downloads");
    std::fs::create_dir_all(&downloads).map_err(|source| FetchError::Io {
        action: "creating",
        path: downloads.clone(),
        source,
    })?;
    // `check` guarantees the name is a plain file name.
    let archive = downloads.join(&file.name);
    fetcher.download(&file, &archive)?;
    let staged = stage::unpack(root, &manifest.version, &archive);
    let _ = std::fs::remove_file(&archive);
    staged?;
    Ok(StageOutcome::Staged {
        version: manifest.version,
    })
}
