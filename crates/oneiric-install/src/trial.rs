//! The trial handshake, both halves: how the updater starts a daemon
//! ([`DaemonLaunch`], which `oneiricd`'s command line mirrors), and the
//! files the trial and the updater exchange in the trial directory
//! ([`TrialDir`]).
//!
//! 1. The updater starts `oneiricd` as the trial of one run of an update
//!    ([`TrialLaunch`]: the directory, the update id and the run token).
//! 2. The trial takes custody of the state (see [`crate::custody`]),
//!    migrates and loads it, binds, and reports ready
//!    ([`TrialDir::report_ready`]).
//! 3. The updater, once it has switched the version pointer, commits the
//!    trial ([`TrialDir::commit`]): the commit file holds the run token.
//! 4. The trial serves only once it finds a commit holding its own token
//!    ([`TrialDir::is_committed`]); a file an earlier run of a reused id
//!    left behind holds another and counts for nothing. Without one within
//!    [`TRIAL_COMMIT_TIMEOUT`] it exits, so the updater rolls back.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::write_atomic;

/// The database file in a daemon's state directory.
pub const STATE_DB_FILE: &str = "state.sqlite";

/// The file a trial daemon writes into its trial directory once it has
/// migrated the state and bound its address.
pub const READY_FILE: &str = "ready.json";

/// The file the updater writes into the trial directory to release the
/// trial daemon's activation gate. It holds the run token.
pub const COMMIT_FILE: &str = "commit";

/// How long a trial daemon that reported ready holds at its activation
/// gate for the updater's commit before it exits (`oneiricd
/// --trial-commit-timeout-secs` defaults to it).
pub const TRIAL_COMMIT_TIMEOUT: Duration = Duration::from_secs(120);

/// The database in the state directory `state_dir`.
pub fn state_db(state_dir: &Path) -> PathBuf {
    state_dir.join(STATE_DB_FILE)
}

/// How the updater starts `oneiricd`: the options it passes, as data.
/// `oneiricd`'s command line accepts exactly what [`Self::to_args`] gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonLaunch {
    /// `--state-dir`.
    pub state_dir: PathBuf,
    /// `--listen`, if not the default.
    pub listen: Option<String>,
    /// Set for an update's trial.
    pub trial: Option<TrialLaunch>,
}

/// What makes a daemon the trial of one run of an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialLaunch {
    /// `--trial-dir`: where it reports ready and finds its commit.
    pub dir: PathBuf,
    /// `--update-id`: the update whose fence admits it.
    pub update_id: String,
    /// `--run`: the run's token, which the fence and the commit hold.
    pub run: String,
}

impl DaemonLaunch {
    /// The database the daemon opens.
    pub fn state_db(&self) -> PathBuf {
        state_db(&self.state_dir)
    }

    /// The command line (without the program).
    pub fn to_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["--state-dir".into(), self.state_dir.clone().into()];
        if let Some(listen) = &self.listen {
            args.extend(["--listen".into(), listen.into()]);
        }
        if let Some(trial) = &self.trial {
            args.extend([
                "--trial-dir".into(),
                trial.dir.clone().into(),
                "--update-id".into(),
                trial.update_id.clone().into(),
                "--run".into(),
                trial.run.clone().into(),
            ]);
        }
        args
    }
}

/// What the trial daemon writes to [`READY_FILE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    pub pid: u32,
    pub listen: String,
}

/// A trial directory, as both sides of the handshake see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialDir {
    dir: PathBuf,
}

impl TrialDir {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// The trial's side: report ready, atomically, so the updater never
    /// reads half a file.
    pub fn report_ready(&self, ready: &Ready) -> io::Result<()> {
        let json = serde_json::to_vec(ready).map_err(io::Error::other)?;
        write_atomic(&self.dir.join(READY_FILE), &json)
    }

    /// The updater's side: what the trial reported, if it has reported
    /// ready (and the file is whole).
    pub fn ready(&self) -> Option<Ready> {
        serde_json::from_slice(&std::fs::read(self.dir.join(READY_FILE)).ok()?).ok()
    }

    /// The updater's side: release the trial of run `run`.
    pub fn commit(&self, run: &str) -> io::Result<()> {
        write_atomic(&self.dir.join(COMMIT_FILE), run.as_bytes())
    }

    /// Both sides: whether run `run` released its trial (the commit file
    /// holds that run's token). An empty token matches nothing.
    pub fn is_committed(&self, run: &str) -> bool {
        !run.is_empty()
            && std::fs::read(self.dir.join(COMMIT_FILE)).is_ok_and(|token| token == run.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ready_file_is_plain_json() {
        let ready = Ready {
            pid: 7,
            listen: "127.0.0.1:7878".into(),
        };
        let json = serde_json::to_string(&ready).unwrap();
        assert_eq!(json, r#"{"pid":7,"listen":"127.0.0.1:7878"}"#);
    }

    #[test]
    fn a_reported_ready_is_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let trial = TrialDir::new(dir.path());
        assert_eq!(trial.ready(), None);
        let ready = Ready {
            pid: 7,
            listen: "127.0.0.1:1".into(),
        };
        trial.report_ready(&ready).unwrap();
        assert_eq!(trial.ready(), Some(ready));
        std::fs::write(dir.path().join(READY_FILE), b"{\"pid\":").unwrap();
        assert_eq!(trial.ready(), None, "half a file counted as ready");
    }

    #[test]
    fn only_the_runs_own_commit_counts() {
        let dir = tempfile::tempdir().unwrap();
        let trial = TrialDir::new(dir.path());
        assert!(!trial.is_committed("run-1"));
        trial.commit("run-0").unwrap();
        assert!(!trial.is_committed("run-1"), "an earlier run's commit");
        trial.commit("run-1").unwrap();
        assert!(trial.is_committed("run-1"));
        assert!(!trial.is_committed(""));
    }

    #[test]
    fn a_normal_launch_names_only_the_state_and_address() {
        let launch = DaemonLaunch {
            state_dir: PathBuf::from("s"),
            listen: Some("127.0.0.1:1".into()),
            trial: None,
        };
        assert_eq!(
            launch.to_args(),
            ["--state-dir", "s", "--listen", "127.0.0.1:1"].map(OsString::from)
        );
        assert_eq!(launch.state_db(), Path::new("s").join(STATE_DB_FILE));
    }

    #[test]
    fn a_trial_launch_names_its_directory_update_and_run() {
        let launch = DaemonLaunch {
            state_dir: PathBuf::from("s"),
            listen: None,
            trial: Some(TrialLaunch {
                dir: PathBuf::from("t"),
                update_id: "u1".into(),
                run: "r1".into(),
            }),
        };
        assert_eq!(
            launch.to_args(),
            [
                "--state-dir",
                "s",
                "--trial-dir",
                "t",
                "--update-id",
                "u1",
                "--run",
                "r1"
            ]
            .map(OsString::from)
        );
    }
}
