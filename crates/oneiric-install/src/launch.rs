//! How the updater starts `oneiricd`: its options, as data. `oneiricd`'s
//! command line is built from the same flag names ([`flag`]), and its tests
//! check that it takes every launch [`DaemonLaunch::to_args`] makes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::run::RunToken;

/// The database file in a daemon's state directory.
pub const STATE_DB_FILE: &str = "state.sqlite";

/// The database in the state directory `state_dir`.
pub fn state_db(state_dir: &Path) -> PathBuf {
    state_dir.join(STATE_DB_FILE)
}

/// `oneiricd`'s long option names, without the leading `--`.
pub mod flag {
    pub const STATE_DIR: &str = "state-dir";
    pub const CONFIG_DIR: &str = "config-dir";
    pub const LISTEN: &str = "listen";
    pub const LOG_FILE: &str = "log-file";
    pub const TRIAL_DIR: &str = "trial-dir";
    pub const UPDATE_ID: &str = "update-id";
    pub const RUN: &str = "run";
}

/// How the updater starts a daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonLaunch {
    pub state_dir: PathBuf,
    /// The directory holding `settings.json`, if not the daemon's default.
    pub config_dir: Option<PathBuf>,
    /// The address, if not the default.
    pub listen: Option<String>,
    /// Where the daemon appends its log, instead of stderr (the updater
    /// starts daemons with no inherited handles, so with no stderr).
    pub log_file: Option<PathBuf>,
    /// Set for an update's trial.
    pub trial: Option<TrialLaunch>,
}

/// What makes a daemon the trial of one run of an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrialLaunch {
    /// Where it reports ready and finds its commit.
    pub dir: PathBuf,
    /// The update whose fence admits it.
    pub update_id: String,
    /// The run whose fence admits it and whose commit releases it.
    pub run: RunToken,
}

impl DaemonLaunch {
    /// The database the daemon opens.
    pub fn state_db(&self) -> PathBuf {
        state_db(&self.state_dir)
    }

    /// The command line (without the program).
    pub fn to_args(&self) -> Vec<OsString> {
        let mut args = Vec::new();
        let mut push = |name: &str, value: OsString| {
            args.push(OsString::from(format!("--{name}")));
            args.push(value);
        };
        push(flag::STATE_DIR, self.state_dir.clone().into());
        if let Some(config_dir) = &self.config_dir {
            push(flag::CONFIG_DIR, config_dir.clone().into());
        }
        if let Some(listen) = &self.listen {
            push(flag::LISTEN, listen.into());
        }
        if let Some(log_file) = &self.log_file {
            push(flag::LOG_FILE, log_file.clone().into());
        }
        if let Some(trial) = &self.trial {
            push(flag::TRIAL_DIR, trial.dir.clone().into());
            push(flag::UPDATE_ID, trial.update_id.clone().into());
            push(flag::RUN, trial.run.as_str().into());
        }
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_normal_launch_names_its_state_config_address_and_log() {
        let launch = DaemonLaunch {
            state_dir: PathBuf::from("s"),
            config_dir: Some(PathBuf::from("c")),
            listen: Some("127.0.0.1:1".into()),
            log_file: Some(PathBuf::from("d.log")),
            trial: None,
        };
        assert_eq!(
            launch.to_args(),
            [
                "--state-dir",
                "s",
                "--config-dir",
                "c",
                "--listen",
                "127.0.0.1:1",
                "--log-file",
                "d.log"
            ]
            .map(OsString::from)
        );
        assert_eq!(launch.state_db(), Path::new("s").join(STATE_DB_FILE));
    }

    #[test]
    fn a_trial_launch_names_its_directory_update_and_run() {
        let launch = DaemonLaunch {
            state_dir: PathBuf::from("s"),
            config_dir: None,
            listen: None,
            log_file: None,
            trial: Some(TrialLaunch {
                dir: PathBuf::from("t"),
                update_id: "u1".into(),
                run: RunToken::new("r1"),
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
