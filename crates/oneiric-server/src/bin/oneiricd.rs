//! `oneiricd`: the oneiric daemon. Run `oneiricd --help` for usage.
//!
//! The state directory defaults to the per-user data directory
//! (`%LOCALAPPDATA%\oneiric\state` on Windows) when this binary runs from an
//! install root, and to `.dev` (relative to the working directory) for a
//! development build.
//!
//! The daemon holds the database lock (`state.sqlite.lock`) for its whole
//! life: a second daemon on the same state, or one started while the
//! updater holds the lock, exits at once. While an update has fenced the
//! state (`state.sqlite.updating`), only that update's trial may start: a
//! normal daemon checks the fence before it takes the lock (so it never
//! holds the lock in the trial's way) and again after.
//!
//! With `--trial-dir` and `--update-id` the daemon starts as the trial of
//! that update: it waits briefly for the lock (a daemon started in the
//! moment before the fence turns it away may hold it), refuses unless the
//! fence names its update, opens (and so migrates) the state, proves it
//! still takes an append (a probe write that is rolled back), loads the
//! whole event log into the engine, binds, writes `ready.json` into the
//! directory, and then holds at an activation gate, serving no client,
//! until the updater writes `commit` there. A version that cannot read the
//! log, or write to it, therefore never reports ready. Without a commit in
//! time it exits with an error so the updater can roll back. See
//! `oneiric_update::apply`.
//!
//! With `--log-file` the daemon writes its log there (appending) instead of
//! to stderr; the updater starts daemons that way, with no inherited
//! handles at all.

use std::fs::OpenOptions;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::Parser;
use oneiric_engine::SystemClock;
use oneiric_install::custody::{self, CustodyError, DbLock, Fence, RealTime, Role};
use oneiric_install::{COMMIT_FILE, READY_FILE, Ready};
use oneiric_store::Store;
use tokio::net::TcpListener;

/// The oneiric daemon.
#[derive(Debug, Parser)]
#[command(name = "oneiricd", version)]
struct Args {
    #[arg(long, value_name = "ADDR", default_value = "127.0.0.1:7878")]
    listen: SocketAddr,
    /// [default: the per-user state directory for an installed build, `.dev`
    /// for a development build]
    #[arg(long, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    /// Append the log to this file instead of writing it to stderr.
    #[arg(long, value_name = "FILE")]
    log_file: Option<PathBuf>,
    /// Run as the trial of an update, reporting readiness in this directory.
    #[arg(long, value_name = "DIR", requires = "update_id")]
    trial_dir: Option<PathBuf>,
    /// The update this trial belongs to.
    #[arg(long, value_name = "ID", requires = "trial_dir")]
    update_id: Option<String>,
    /// How long a trial waits for the updater to commit it.
    // `oneiric_install::TRIAL_COMMIT_TIMEOUT`: `recover` counts on it.
    #[arg(
        long = "trial-commit-timeout-secs",
        value_name = "SECS",
        default_value = "120",
        value_parser = secs,
        requires = "trial_dir"
    )]
    trial_commit_timeout: Duration,
}

fn secs(text: &str) -> Result<Duration, std::num::ParseIntError> {
    text.parse().map(Duration::from_secs)
}

/// The state directory when none is given: per-user for an installed
/// build, `.dev` for a development build.
fn default_state_dir() -> PathBuf {
    let installed = std::env::current_exe()
        .ok()
        .and_then(|exe| oneiric_install::install_root_of(&exe))
        .is_some();
    if installed && let Some(dir) = oneiric_install::per_user_state_dir() {
        return dir;
    }
    PathBuf::from(".dev")
}

/// Log to `log_file` if given, else to stderr. Panics are logged too, so a
/// daemon without a console still leaves a trace.
fn init_logging(log_file: Option<&Path>) -> anyhow::Result<()> {
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    match log_file {
        Some(path) => {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .with_context(|| format!("opening log file {}", path.display()))?;
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(Mutex::new(file))
                .init();
        }
        None => tracing_subscriber::fmt().with_env_filter(filter).init(),
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("panic: {info}");
        default_hook(info);
    }));
    Ok(())
}

/// Report readiness to the updater, then wait for it to commit the update.
async fn hold_trial_gate(dir: &Path, addr: SocketAddr, timeout: Duration) -> anyhow::Result<()> {
    let ready = Ready {
        pid: std::process::id(),
        listen: addr.to_string(),
    };
    let ready_path = dir.join(READY_FILE);
    oneiric_install::write_atomic(&ready_path, &serde_json::to_vec(&ready)?)
        .context("writing the trial ready file")?;
    tracing::info!(dir = %dir.display(), "trial ready; waiting for the updater to commit");
    let commit = dir.join(COMMIT_FILE);
    let deadline = Instant::now() + timeout;
    while !commit.exists() {
        if Instant::now() >= deadline {
            bail!(
                "trial was not committed within {timeout:?}; exiting so the updater can roll back"
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tracing::info!("trial committed");
    Ok(())
}

fn main() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        // Help and version exit 0; a bad command line exits 1 like every
        // other failure (clap's own code would be 2).
        Err(err) => {
            let _ = err.print();
            return if err.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    if let Err(err) = init_logging(args.log_file.as_deref()) {
        eprintln!("oneiricd: {err:#}");
        return ExitCode::FAILURE;
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!("starting the async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!("{err:#}");
            eprintln!("oneiricd: {err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> anyhow::Result<()> {
    if !args.listen.ip().is_loopback() {
        tracing::warn!(
            listen = %args.listen,
            "listening beyond loopback without pairing or auth; anyone who can reach this port controls the daemon"
        );
    }
    let state_dir = args.state_dir.unwrap_or_else(default_state_dir);
    std::fs::create_dir_all(&state_dir)
        .with_context(|| format!("creating {}", state_dir.display()))?;
    let db = state_dir.join("state.sqlite");
    // Held until the process exits.
    let _lock = take_custody(&db, &state_dir, args.update_id.clone()).await?;
    // Opening the store migrates it; the write probe proves the migrated
    // state still takes appends; starting the engine replays the whole log.
    // A version that cannot read or write the state fails here, before it
    // is ready.
    let mut store = Store::open(&db).context("opening state")?;
    store
        .probe_write()
        .context("the state does not accept writes")?;
    let engine = oneiric_engine::spawn(store, SystemClock).context("starting engine")?;
    let listener = TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("binding {}", args.listen))?;
    let addr = listener.local_addr()?;
    if let Some(dir) = &args.trial_dir {
        hold_trial_gate(dir, addr, args.trial_commit_timeout).await?;
    }
    tracing::info!(%addr, state = %state_dir.display(), "oneiricd listening");
    oneiric_server::serve(listener, engine).await?;
    Ok(())
}

/// Take custody of the state (see [`custody::admit`]): as a normal daemon,
/// refused while an update has fenced the state; as the trial of `update`,
/// which may wait a while for the lock, so off the async threads.
async fn take_custody(
    db: &Path,
    state_dir: &Path,
    update: Option<String>,
) -> anyhow::Result<DbLock> {
    let owned = db.to_owned();
    let admitted = tokio::task::spawn_blocking(move || {
        let role = match &update {
            Some(update_id) => Role::Trial { update_id },
            None => Role::Daemon,
        };
        custody::admit(&owned, role, &mut RealTime)
    })
    .await
    .context("taking custody of the state")?;
    match admitted {
        Ok(lock) => Ok(lock),
        Err(CustodyError::Fenced { found, .. }) => Err(fenced(db, state_dir, &found)),
        Err(err @ CustodyError::NotFencedFor { .. }) => Err(err.into()),
        Err(err) => Err(err).context("locking the state"),
    }
}

/// Why a normal daemon does not start on a fenced state, and what to do.
fn fenced(db: &Path, state_dir: &Path, found: &Fence) -> anyhow::Error {
    let fence_file = custody::fence_path(db);
    match found {
        Fence::Update(fence) => anyhow::anyhow!(
            "update {} is in progress on {}, or was left unfinished (the state is fenced by {}); \
             run `oneiric-updater recover --root {}` to finish it, or `oneiric-updater recover` \
             from any install to lift the fence once no update is pending for it",
            fence.update_id,
            state_dir.display(),
            fence_file.display(),
            fence.root.display()
        ),
        Fence::Unowned => anyhow::anyhow!(
            "{} is fenced by {}, which names no update; run `oneiric-updater recover` to lift it",
            state_dir.display(),
            fence_file.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_command_line_definition_is_consistent() {
        Args::command().debug_assert();
    }

    /// `oneiric-updater recover` waits as long as a trial may live, which
    /// counts this default.
    #[test]
    fn a_trial_waits_the_shared_commit_window_by_default() {
        let args = Args::parse_from(["oneiricd", "--trial-dir", "t", "--update-id", "u"]);
        assert_eq!(
            args.trial_commit_timeout,
            oneiric_install::TRIAL_COMMIT_TIMEOUT
        );
    }
}
