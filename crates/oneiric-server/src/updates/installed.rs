//! The installed `oneiric-updater`, run as a process: this version's for
//! everything but the switch itself, which the staged version's does, from
//! its own directory, so this version's files are never in use by it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_install::Installed;
use oneiric_install::launch::DaemonLaunch;
use oneiric_install::updater::{
    self, ApplyLaunch, ApplyReport, Ask, ReleaseReport, UPDATER, UpdaterStatus,
};
use oneiric_process::{Spawn, Stopped};
use serde::de::DeserializeOwned;
use tokio::time::Instant;

use super::{Asked, Updater};

/// How long the updater has to say how the install stands: it reads a few
/// small files.
const STATUS_TIMEOUT: Duration = Duration::from_secs(30);
/// To fetch and verify the manifest.
const CHECK_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// To download and unpack a release; the updater's own limit on a request
/// is half an hour.
const STAGE_TIMEOUT: Duration = Duration::from_secs(45 * 60);
/// To take over: it clears what an earlier run left and writes one record.
const HAND_OVER_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `recover` waits for a trial from a running daemon: there can be
/// none, since this daemon holds the state.
const NO_TRIAL_SECS: u64 = 5;
/// `recover` before the daemon starts: at most as long as a trial can live
/// (it says so itself), and then some.
const RECOVER_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const RECOVER_NOW_TIMEOUT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(50);

/// The updater of the install a daemon runs from, and what the next daemon
/// needs to take this one's place. Every path is absolute.
#[derive(Debug, Clone)]
pub struct InstalledUpdater {
    pub installed: Installed,
    pub state_dir: PathBuf,
    pub config_dir: PathBuf,
    /// Where this daemon listens.
    pub listen: String,
}

impl InstalledUpdater {
    fn program(&self) -> PathBuf {
        updater::program(&self.installed.root, &self.installed.version, UPDATER)
    }

    fn ask<T: DeserializeOwned + Send + 'static>(&self, ask: Ask, within: Duration) -> Asked<T> {
        let program = self.program();
        let args = ask.to_args(&self.installed.root);
        Box::pin(async move {
            let ran = run(Spawn::background(program).args(args), within).await?;
            updater::answer(&ran.stdout).ok_or_else(|| ran.problem())
        })
    }
}

impl Updater for InstalledUpdater {
    fn status(&self) -> Asked<UpdaterStatus> {
        self.ask(Ask::Status, STATUS_TIMEOUT)
    }

    fn check(&self) -> Asked<ReleaseReport> {
        self.ask(Ask::Check, CHECK_TIMEOUT)
    }

    fn stage(&self) -> Asked<ReleaseReport> {
        self.ask(Ask::Stage, STAGE_TIMEOUT)
    }

    fn recover(&self) -> Asked<()> {
        let args =
            updater::recover_args(&self.installed.root, &self.state_dir, Some(NO_TRIAL_SECS));
        let spawn = Spawn::background(self.program()).args(args);
        Box::pin(async move {
            let ran = run(spawn, RECOVER_NOW_TIMEOUT).await?;
            ran.succeeded().map(drop)
        })
    }

    fn hand_over(&self, version: String) -> Asked<()> {
        let this = self.clone();
        Box::pin(async move { this.start_applying(version).await })
    }
}

impl InstalledUpdater {
    /// Start the staged `version`'s updater and wait until it says the
    /// update is recorded. It outlives this daemon and inherits nothing of
    /// it, so it answers in a file.
    async fn start_applying(&self, version: String) -> Result<(), String> {
        let root = &self.installed.root;
        let pid = std::process::id();
        let report = root.join("updates").join(format!("handover-{pid}.json"));
        let said = |what: &str, err: std::io::Error| format!("{what} {}: {err}", report.display());
        match std::fs::remove_file(&report) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(said("removing", err));
            }
            _ => {}
        }
        let program = updater::program(root, &version, UPDATER);
        let launch = ApplyLaunch {
            root: root.clone(),
            to: version.clone(),
            state_dir: self.state_dir.clone(),
            config_dir: self.config_dir.clone(),
            listen: self.listen.clone(),
            wait_pid: pid,
            report: report.clone(),
        };
        let mut child = Spawn::daemon(&program)
            .args(launch.to_args())
            .current_dir(updater::version_dir(root, &version))
            .start()
            .map_err(|err| format!("starting {}: {err}", program.display()))?;
        if child.stayed_in_callers_job() {
            tracing::warn!("the updater runs inside oneiricd's job object and may end with it");
        }
        let deadline = Instant::now() + HAND_OVER_TIMEOUT;
        let answered = loop {
            // Asked first: what it wrote before it exited is there then.
            let exited = child.has_exited().unwrap_or(false);
            if let Some(answer) = ApplyReport::read(&report) {
                break Some(answer);
            }
            if exited || Instant::now() >= deadline {
                break None;
            }
            tokio::time::sleep(POLL).await;
        };
        let answered = match answered {
            Some(answer) => Some(answer),
            None => {
                // It would not get past this daemon, which holds the state,
                // but must not go on later either.
                let _ = child.kill();
                let late = ApplyReport::read(&report);
                if let Err(reason) = self.recover().await {
                    tracing::warn!(%reason, "ending an update that did not start");
                }
                let _ = std::fs::remove_file(&report);
                return Err(match late {
                    Some(ApplyReport::Refused { reason }) => reason,
                    _ => "the updater did not start the update".to_owned(),
                });
            }
        };
        let _ = std::fs::remove_file(&report);
        match answered {
            Some(ApplyReport::Refused { reason }) => Err(reason),
            _ => {
                child.detach();
                Ok(())
            }
        }
    }
}

/// What [`recover_at_start`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Recovered {
    /// The state is free again for this version's daemon.
    Continue,
    /// The update had gone through: that version's daemon has been started
    /// in this one's place, with this PID.
    Replaced { version: String, pid: u32 },
}

/// End the update that keeps `launch`'s state fenced, whose updater died:
/// finish it if it had gone through, or else undo it. Waits for a trial that
/// still runs to give up. An error while an updater is still at work on it,
/// or if another install must do it.
///
/// `launch` is how this daemon was started; if the update had gone through,
/// the new version's is started the same way instead of this one.
pub async fn recover_at_start(
    installed: &Installed,
    launch: DaemonLaunch,
) -> Result<Recovered, String> {
    let root = &installed.root;
    let program = updater::program(root, &installed.version, UPDATER);
    let args = updater::recover_args(root, &launch.state_dir, None);
    let ran = run(Spawn::background(program).args(args), RECOVER_TIMEOUT).await?;
    let said = ran.succeeded()?;
    tracing::info!(updater = %said.trim(), "an unfinished update was ended");
    match installed.current_version() {
        Some(version) if version != installed.version => {
            let pid = start_other(root, &version, launch)?;
            Ok(Recovered::Replaced { version, pid })
        }
        _ => Ok(Recovered::Continue),
    }
}

fn start_other(root: &Path, version: &str, launch: DaemonLaunch) -> Result<u32, String> {
    let program = updater::program(root, version, "oneiricd");
    // It inherits no stdout, so it logs where the updater has daemons log.
    let logs = root.join("updates").join("logs");
    let _ = std::fs::create_dir_all(&logs);
    let launch = DaemonLaunch {
        log_file: launch
            .log_file
            .or_else(|| Some(logs.join(format!("oneiricd-{version}.log")))),
        ..launch
    };
    Spawn::daemon(&program)
        .args(launch.to_args())
        .current_dir(updater::version_dir(root, version))
        .start()
        .map(oneiric_process::Child::detach)
        .map_err(|err| format!("starting {}: {err}", program.display()))
}

/// What an updater that ran to its end printed.
struct Ran {
    success: bool,
    stdout: String,
    stderr: String,
}

impl Ran {
    /// What it printed, if it did what it was run for.
    fn succeeded(self) -> Result<String, String> {
        if self.success {
            Ok(self.stdout)
        } else {
            Err(self.problem())
        }
    }

    /// What it said went wrong.
    fn problem(&self) -> String {
        let said = self.stderr.trim();
        let said = said.strip_prefix("oneiric-updater: ").unwrap_or(said);
        if said.is_empty() {
            "oneiric-updater ended without an answer".to_owned()
        } else {
            said.to_owned()
        }
    }
}

/// Run `spawn` to its end and return what it printed, or kill it after
/// `within`. It is killed too when this is dropped, and with the daemon.
async fn run(spawn: Spawn, within: Duration) -> Result<Ran, String> {
    let failed = |err: std::io::Error| format!("running oneiric-updater: {err}");
    let mut tree = spawn.start_tree().map_err(failed)?;
    drop(tree.take_stdin());
    let stdout = read_to_end(tree.take_stdout());
    let stderr = read_to_end(tree.take_stderr());
    // Both close once it has exited: it starts nothing that inherits them.
    let output = tokio::time::timeout(within, async { (stdout.await, stderr.await) }).await;
    let Ok((stdout, stderr)) = output else {
        let _ = tokio::task::spawn_blocking(move || tree.kill()).await;
        return Err(format!("oneiric-updater did not answer within {within:?}"));
    };
    let stopped = tokio::task::spawn_blocking(move || tree.stop(Duration::from_secs(5)))
        .await
        .map_err(|err| err.to_string())?
        .map_err(failed)?;
    Ok(Ran {
        success: matches!(stopped, Stopped::Exited(status) if status.success()),
        stdout: stdout.unwrap_or_default(),
        stderr: stderr.unwrap_or_default(),
    })
}

fn read_to_end(pipe: Option<impl Read + Send + 'static>) -> tokio::task::JoinHandle<String> {
    tokio::task::spawn_blocking(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}
