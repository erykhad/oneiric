//! `oneiricd`: the oneiric daemon.
//!
//! Usage: `oneiricd [--listen 127.0.0.1:7878] [--state-dir <dir>]
//! [--log-file <file>] [--trial-dir <dir> [--trial-commit-timeout-secs 120]]`
//!
//! The state directory defaults to the per-user data directory
//! (`%LOCALAPPDATA%\oneiric\state` on Windows) when this binary runs from an
//! install root, and to `.dev` (relative to the working directory) for a
//! development build.
//!
//! The daemon holds the database lock (`state.sqlite.lock`) for its whole
//! life: a second daemon on the same state, or one started while the
//! updater holds the lock, exits at once. While an update has fenced the
//! state (`state.sqlite.updating`), only that update's trial may start.
//!
//! With `--trial-dir` the daemon starts as an update trial: it opens (and so
//! migrates) the state, binds, writes `ready.json` into the directory, and
//! then holds at an activation gate, accepting no client and running no
//! engine, until the updater writes `commit` there. Without a commit in time
//! it exits with an error so the updater can roll back. See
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
use oneiric_engine::SystemClock;
use oneiric_install::{COMMIT_FILE, READY_FILE, Ready};
use oneiric_store::{DbLock, Store};
use tokio::net::TcpListener;

struct Args {
    listen: SocketAddr,
    state_dir: PathBuf,
    log_file: Option<PathBuf>,
    trial_dir: Option<PathBuf>,
    trial_commit_timeout: Duration,
}

const USAGE: &str = "usage: oneiricd [--listen 127.0.0.1:7878] [--state-dir <dir>] [--log-file <file>] [--trial-dir <dir> [--trial-commit-timeout-secs 120]]";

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
    Ok(Some(Args {
        listen,
        state_dir: state_dir.unwrap_or_else(default_state_dir),
        log_file,
        trial_dir,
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
    let _lock = DbLock::try_acquire(&db).context("locking the state")?;
    if args.trial_dir.is_none()
        && let Some(update) = oneiric_store::update_fence(&db)?
    {
        bail!(
            "update {update} is in progress on {}; run `oneiric-updater recover` before starting the daemon",
            args.state_dir.display()
        );
    }
    // Opening the store migrates it.
    let store = Store::open(&db).context("opening state")?;
    let listener = TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("binding {}", args.listen))?;
    let addr = listener.local_addr()?;
    if let Some(dir) = &args.trial_dir {
        hold_trial_gate(dir, addr, args.trial_commit_timeout).await?;
    }
    let engine = oneiric_engine::spawn(store, SystemClock).context("starting engine")?;
    tracing::info!(%addr, state = %args.state_dir.display(), "oneiricd listening");
    oneiric_server::serve(listener, engine).await?;
    Ok(())
}
