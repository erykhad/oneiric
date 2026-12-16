//! The trial handshake: the files the trial daemon and the updater
//! exchange in the trial directory ([`TrialDir`]), and how long a trial
//! waits at each step. How the trial is started is [`crate::launch`].
//!
//! 1. The updater starts `oneiricd` as the trial of one run of an update
//!    ([`crate::launch::TrialLaunch`]: the directory, the update id and the
//!    run token).
//! 2. The trial takes custody of the state (see [`crate::custody`]),
//!    waiting up to [`TRIAL_LOCK_PATIENCE`] for the database lock,
//!    migrates and loads it, binds, and reports ready
//!    ([`TrialDir::report_ready`]).
//! 3. The updater, once it has switched the version pointer, commits the
//!    trial ([`TrialDir::commit`]): the commit file holds the run token.
//! 4. The trial serves only once it finds a commit holding its own token
//!    ([`TrialDir::is_committed`]); a file an earlier run of a reused id
//!    left behind holds another and counts for nothing. Without one within
//!    [`TRIAL_COMMIT_TIMEOUT`] it exits, so the updater rolls back.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::run::RunToken;
use crate::write_atomic;

/// The file a trial daemon writes into its trial directory once it has
/// migrated the state and bound its address.
pub const READY_FILE: &str = "ready.json";

/// The file the updater writes into the trial directory to release the
/// trial daemon's activation gate. It holds the run token.
pub const COMMIT_FILE: &str = "commit";

/// How long a trial daemon waits for the database lock before it starts:
/// a normal daemon started just before the fence turned it away may hold
/// it for a moment.
pub const TRIAL_LOCK_PATIENCE: Duration = Duration::from_secs(15);

/// How long a trial daemon that reported ready holds at its activation
/// gate for the updater's commit before it exits (`oneiricd
/// --trial-commit-timeout-secs` defaults to it).
pub const TRIAL_COMMIT_TIMEOUT: Duration = Duration::from_secs(120);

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
    pub fn commit(&self, run: &RunToken) -> io::Result<()> {
        write_atomic(&self.dir.join(COMMIT_FILE), run.as_str().as_bytes())
    }

    /// Both sides: whether run `run` released its trial (the commit file
    /// holds that run's token).
    pub fn is_committed(&self, run: &RunToken) -> bool {
        std::fs::read_to_string(self.dir.join(COMMIT_FILE))
            .is_ok_and(|token| run.matches(&RunToken::new(token)))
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
        let (run0, run1) = (RunToken::new("run-0"), RunToken::new("run-1"));
        assert!(!trial.is_committed(&run1));
        trial.commit(&run0).unwrap();
        assert!(!trial.is_committed(&run1), "an earlier run's commit");
        trial.commit(&run1).unwrap();
        assert!(trial.is_committed(&run1));
        trial.commit(&RunToken::default()).unwrap();
        assert!(!trial.is_committed(&RunToken::default()));
    }
}
