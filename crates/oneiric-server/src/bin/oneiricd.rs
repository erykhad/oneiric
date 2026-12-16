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
use oneiric_install::{COMMIT_FILE, READY_FILE, Ready, TRIAL_LOCK_PATIENCE};
use oneiric_store::{DbLock, Fence, Store};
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
    let _lock = match &args.update_id {
        None => {
            refuse_if_fenced(&db, &state_dir)?;
            let lock = DbLock::try_acquire(&db).context("locking the state")?;
            // The fence may have gone up between the check and the lock.
            refuse_if_fenced(&db, &state_dir)?;
            lock
        }
        Some(update) => {
            let lock = lock_for_trial(&db).await?;
            match oneiric_store::update_fence(&db)? {
                Some(fence) if fence.update_id() == Some(update.as_str()) => {}
                Some(fence) => bail!(
                    "the state is fenced by {fence}, not by update {update}; refusing to run as a trial"
                ),
                None => bail!(
                    "the state is not fenced for update {update}; a trial runs only on a state its updater fenced"
                ),
            }
            lock
        }
    };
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

/// A normal daemon never starts on a state an update has fenced.
fn refuse_if_fenced(db: &Path, state_dir: &Path) -> anyhow::Result<()> {
    let fence_file = oneiric_store::fence_path(db);
    match oneiric_store::update_fence(db)? {
        None => Ok(()),
        Some(Fence::Update(fence)) => bail!(
            "update {} is in progress on {}, or was left unfinished (the state is fenced by {}); \
             run `oneiric-updater recover --root {}` to finish it, or `oneiric-updater recover` \
             from any install to lift the fence once no update is pending for it",
            fence.update_id,
            state_dir.display(),
            fence_file.display(),
            fence.root.display()
        ),
        Some(Fence::Unowned) => bail!(
            "{} is fenced by {}, which names no update; run `oneiric-updater recover` to lift it",
            state_dir.display(),
            fence_file.display()
        ),
    }
}

/// Take the lock for a trial, waiting up to [`TRIAL_LOCK_PATIENCE`].
async fn lock_for_trial(db: &Path) -> anyhow::Result<DbLock> {
    let deadline = Instant::now() + TRIAL_LOCK_PATIENCE;
    loop {
        match DbLock::try_acquire(db) {
            Ok(lock) => return Ok(lock),
            Err(oneiric_store::StoreError::Locked(_)) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(err) => return Err(err).context("locking the state"),
        }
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
