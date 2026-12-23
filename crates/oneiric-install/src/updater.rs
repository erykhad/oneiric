//! How `oneiricd` and `oneiric-updater` work together: the commands the
//! daemon runs, as data, and what the updater answers, as JSON.
//!
//! The daemon does no update work itself (ADR 0030): it runs the updater of
//! its own version to look at the install ([`UpdaterStatus`]), to check for
//! and stage a release ([`ReleaseReport`]) and to `recover`, and the updater
//! of the *staged* version to apply it ([`ApplyLaunch`]). That last one may
//! be newer than the daemon that starts it, so what it is given and what it
//! answers only ever gain optional parts.
//!
//! With `--json` the updater prints one line of JSON on stdout. `apply`
//! instead answers in a file ([`ApplyReport`]): it outlives the daemon that
//! started it, so it shares no pipe with it.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::write_atomic;

/// The updater's program name, without the platform's suffix.
pub const UPDATER: &str = "oneiric-updater";
/// The launcher's, which sits in the install root itself.
pub const LAUNCHER: &str = "oneiric-launcher";

/// `<root>\versions\<version>\<name>`, with the platform's suffix.
pub fn program(root: &Path, version: &str, name: &str) -> PathBuf {
    version_dir(root, version).join(executable(name))
}

/// `<root>\oneiric-launcher`, with the platform's suffix.
pub fn launcher(root: &Path) -> PathBuf {
    root.join(executable(LAUNCHER))
}

pub fn version_dir(root: &Path, version: &str) -> PathBuf {
    root.join("versions").join(version)
}

fn executable(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The install as the updater sees it (`status --json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdaterStatus {
    /// The version the pointer names; `None` if nothing is installed.
    pub current: Option<String>,
    /// This updater has a key to check releases with. One without refuses
    /// every update.
    pub has_key: bool,
    /// A version newer than the current one, downloaded, verified and
    /// complete: `apply` can switch to it.
    pub staged: Option<String>,
    /// The version an update that has not ended yet switches to. While no
    /// updater runs, `recover` ends it.
    pub pending: Option<String>,
    /// The last update that ended.
    pub last: Option<EndedUpdate>,
}

/// How the last update ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndedUpdate {
    pub from: String,
    pub to: String,
    /// Why it did not go through; `None` if it did.
    #[serde(default)]
    pub failure: Option<String>,
}

/// What `check --json` and `stage --json` found or did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum ReleaseReport {
    UpToDate,
    /// It is out, but not offered to this install yet.
    NotInRollout {
        version: String,
    },
    /// `check`: it can be staged.
    Available {
        version: String,
    },
    /// `stage`: it is downloaded, verified and ready to apply.
    Staged {
        version: String,
    },
    /// Nothing was found out, or staged, and why, for people.
    Failed {
        reason: String,
    },
}

/// What `apply --report` writes into its file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum ApplyReport {
    /// The update is durably recorded as pending and waits for the daemon
    /// to exit: from here on the updater, or `recover`, ends it and starts
    /// a daemon again.
    Recorded { update_id: String },
    /// The update did not start, or was given up before it changed
    /// anything, and why. The daemon keeps running.
    Refused { reason: String },
}

impl ApplyReport {
    /// Written atomically, so the daemon never reads half of one.
    pub fn write(&self, path: &Path) -> io::Result<()> {
        write_atomic(path, &serde_json::to_vec(self).map_err(io::Error::other)?)
    }

    /// The report at `path`; `None` until there is one.
    pub fn read(path: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }
}

/// The updater's answer in `stdout`: its last line that is one, so a
/// warning before it does no harm.
pub fn answer<T: DeserializeOwned>(stdout: &str) -> Option<T> {
    stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())
}

/// What the daemon runs an updater for, other than `apply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// Answered with an [`UpdaterStatus`].
    Status,
    /// Answered with a [`ReleaseReport`].
    Check,
    /// Answered with a [`ReleaseReport`].
    Stage,
}

impl Ask {
    /// The command line (without the program) for the install at `root`.
    pub fn to_args(self, root: &Path) -> Vec<OsString> {
        let name = match self {
            Self::Status => "status",
            Self::Check => "check",
            Self::Stage => "stage",
        };
        vec![
            name.into(),
            "--json".into(),
            "--root".into(),
            root.as_os_str().to_owned(),
        ]
    }
}

/// `recover`'s command line for the install at `root` and the daemon's
/// `state_dir`, waiting for a trial still running no longer than
/// `trial_timeout_secs`, or as long as one can live.
pub fn recover_args(
    root: &Path,
    state_dir: &Path,
    trial_timeout_secs: Option<u64>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "recover".into(),
        "--root".into(),
        root.as_os_str().to_owned(),
        "--state-dir".into(),
        state_dir.as_os_str().to_owned(),
    ];
    if let Some(secs) = trial_timeout_secs {
        args.push("--trial-timeout-secs".into());
        args.push(secs.to_string().into());
    }
    args
}

/// How the daemon starts the staged version's updater to replace it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyLaunch {
    pub root: PathBuf,
    pub to: String,
    /// The daemon's own, all absolute, so the next daemon runs on the same
    /// state and settings and at the same address.
    pub state_dir: PathBuf,
    pub config_dir: PathBuf,
    pub listen: String,
    /// The daemon's PID, which must exit before the update goes on.
    pub wait_pid: u32,
    /// Where the updater writes its [`ApplyReport`].
    pub report: PathBuf,
}

impl ApplyLaunch {
    /// The command line (without the program).
    pub fn to_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["apply".into()];
        let mut push = |name: &str, value: OsString| {
            args.push(name.into());
            args.push(value);
        };
        push("--root", self.root.clone().into());
        push("--to", self.to.clone().into());
        push("--state-dir", self.state_dir.clone().into());
        push("--config-dir", self.config_dir.clone().into());
        push("--listen", self.listen.clone().into());
        push("--wait-pid", self.wait_pid.to_string().into());
        push("--report", self.report.clone().into());
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_read_back_and_absent_until_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");
        assert_eq!(ApplyReport::read(&path), None);
        let report = ApplyReport::Recorded {
            update_id: "u1".into(),
        };
        report.write(&path).unwrap();
        assert_eq!(ApplyReport::read(&path), Some(report));
        std::fs::write(&path, b"{\"result\":").unwrap();
        assert_eq!(ApplyReport::read(&path), None, "half a report");
    }

    #[test]
    fn an_answer_is_the_last_line_that_is_one() {
        let stdout = "warning: something\n{\"result\":\"staged\",\"version\":\"0.2.0\"}\n\n";
        assert_eq!(
            answer(stdout),
            Some(ReleaseReport::Staged {
                version: "0.2.0".into()
            })
        );
        assert_eq!(answer::<ReleaseReport>("up to date (0.1.0)\n"), None);
    }

    /// The updater of another version may say more, or less.
    #[test]
    fn a_status_from_another_version_still_reads() {
        let read: UpdaterStatus =
            answer(r#"{"current":"0.1.0","has_key":true,"new":{"a":1}}"#).unwrap();
        assert_eq!(read.current.as_deref(), Some("0.1.0"));
        assert!(read.has_key);
        assert_eq!((read.staged, read.pending, read.last), (None, None, None));
    }
}
