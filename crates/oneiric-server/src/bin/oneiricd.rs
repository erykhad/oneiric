//! `oneiricd`: the oneiric daemon.
//!
//! Usage: `oneiricd [--listen 127.0.0.1:7878] [--state-dir <dir>]
//! [--log-file <file>] [--trial-dir <dir> --update-id <id>
//! [--trial-commit-timeout-secs 120]]`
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
//! fence names its update, opens (and so migrates) the state, loads the
//! whole event log into the engine, binds, writes `ready.json` into the
//! directory, and then holds at an activation gate, serving no client,
//! until the updater writes `commit` there. A version that cannot read the
//! log therefore never reports ready. Without a commit in time it exits with
//! an error so the updater can roll back. See `oneiric_update::apply`.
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
use oneiric_engine::SystemClock;
use oneiric_install::{COMMIT_FILE, READY_FILE, Ready};
use oneiric_store::{DbLock, Store};
use tokio::net::TcpListener;

struct Args {
    listen: SocketAddr,
    state_dir: PathBuf,
    log_file: Option<PathBuf>,
    trial_dir: Option<PathBuf>,
    update_id: Option<String>,
    trial_commit_timeout: Duration,
}

const USAGE: &str = "usage: oneiricd [--listen 127.0.0.1:7878] [--state-dir <dir>] [--log-file <file>] [--trial-dir <dir> --update-id <id> [--trial-commit-timeout-secs 120]]";

/// How long a trial waits for the database lock. A normal daemon started
/// just before the fence turned it away may hold it for a moment.
const TRIAL_LOCK_PATIENCE: Duration = Duration::from_secs(15);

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

fn parse_args() -> anyhow::Result<Option<Args>> {
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 7878));
    let mut state_dir = None;
    let mut log_file = None;
    let mut trial_dir = None;
    let mut update_id = None;
    let mut trial_commit_timeout = Duration::from_secs(120);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--listen" => {
                let value = args.next().context("--listen needs an address")?;
                listen = value.parse().context("invalid --listen address")?;
            }
            "--state-dir" => {
                state_dir = Some(args.next().context("--state-dir needs a path")?.into());
            }
            "--log-file" => {
                log_file = Some(args.next().context("--log-file needs a path")?.into());
            }
            "--trial-dir" => {
                trial_dir = Some(args.next().context("--trial-dir needs a path")?.into());
            }
            "--update-id" => {
                update_id = Some(args.next().context("--update-id needs an id")?);
            }
            "--trial-commit-timeout-secs" => {
                let value = args
                    .next()
                    .context("--trial-commit-timeout-secs needs a number")?;
                trial_commit_timeout = Duration::from_secs(
                    value
                        .parse()
                        .context("invalid --trial-commit-timeout-secs")?,
                );
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(None);
            }
            other => bail!("unknown argument: {other}\n{USAGE}"),
        }
    }
    if trial_dir.is_some() != update_id.is_some() {
        bail!("--trial-dir and --update-id go together\n{USAGE}");
    }
    Ok(Some(Args {
        listen,
        state_dir: state_dir.unwrap_or_else(default_state_dir),
        log_file,
        trial_dir,
        update_id,
        trial_commit_timeout,
    }))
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
    let args = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => return ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("oneiricd: {err:#}");
            return ExitCode::FAILURE;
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
    std::fs::create_dir_all(&args.state_dir)
        .with_context(|| format!("creating {}", args.state_dir.display()))?;
    let db = args.state_dir.join("state.sqlite");
    // Held until the process exits.
    let _lock = match &args.update_id {
        None => {
            refuse_if_fenced(&db, &args.state_dir)?;
            let lock = DbLock::try_acquire(&db).context("locking the state")?;
            // The fence may have gone up between the check and the lock.
            refuse_if_fenced(&db, &args.state_dir)?;
            lock
        }
        Some(update) => {
            let lock = lock_for_trial(&db).await?;
            match oneiric_store::update_fence(&db)? {
                Some(fence) if fence == *update => {}
                Some(fence) => bail!(
                    "the state is fenced for update {fence}, not {update}; refusing to run as a trial"
                ),
                None => bail!(
                    "the state is not fenced for update {update}; a trial runs only on a state its updater fenced"
                ),
            }
            lock
        }
    };
    // Opening the store migrates it; starting the engine replays the whole
    // log, so a version that cannot read it fails here, before it is ready.
    let store = Store::open(&db).context("opening state")?;
    let engine = oneiric_engine::spawn(store, SystemClock).context("starting engine")?;
    let listener = TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("binding {}", args.listen))?;
    let addr = listener.local_addr()?;
    if let Some(dir) = &args.trial_dir {
        hold_trial_gate(dir, addr, args.trial_commit_timeout).await?;
    }
    tracing::info!(%addr, state = %args.state_dir.display(), "oneiricd listening");
    oneiric_server::serve(listener, engine).await?;
    Ok(())
}

/// A normal daemon never starts on a state an update has fenced.
fn refuse_if_fenced(db: &Path, state_dir: &Path) -> anyhow::Result<()> {
    if let Some(update) = oneiric_store::update_fence(db)? {
        bail!(
            "update {update} is in progress on {}, or was left unfinished (the state is fenced by {}); \
             run `oneiric-updater recover` to finish it, which also clears a fence no update owns",
            state_dir.display(),
            oneiric_store::fence_path(db).display()
        );
    }
    Ok(())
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
