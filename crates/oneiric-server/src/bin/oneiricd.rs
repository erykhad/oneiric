//! `oneiricd`: the oneiric daemon.
//!
//! Usage: `oneiricd [--listen 127.0.0.1:7878] [--state-dir <dir>]
//! [--trial-dir <dir> [--trial-commit-timeout-secs 120]]`
//!
//! With `--trial-dir` the daemon starts as an update trial: it opens (and so
//! migrates) the state, binds, writes `ready.json` into the directory, and
//! then holds at an activation gate, accepting no client, until the updater
//! writes `commit` there. Without a commit in time it exits with an error so
//! the updater can roll back. See `oneiric_update::apply`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use oneiric_engine::SystemClock;
use oneiric_store::Store;
use tokio::net::TcpListener;

struct Args {
    listen: SocketAddr,
    state_dir: PathBuf,
    trial_dir: Option<PathBuf>,
    trial_commit_timeout: Duration,
}

const USAGE: &str = "usage: oneiricd [--listen 127.0.0.1:7878] [--state-dir <dir>] [--trial-dir <dir> [--trial-commit-timeout-secs 120]]";

fn parse_args() -> anyhow::Result<Args> {
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 7878));
    let mut state_dir = PathBuf::from(".dev");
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
                state_dir = args.next().context("--state-dir needs a path")?.into();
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
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}\n{USAGE}"),
        }
    }
    Ok(Args {
        listen,
        state_dir,
        trial_dir,
        trial_commit_timeout,
    })
}

/// Report readiness to the updater, then wait for it to commit the update.
async fn hold_trial_gate(dir: &Path, addr: SocketAddr, timeout: Duration) -> anyhow::Result<()> {
    let ready = oneiric_update::apply::Ready {
        pid: std::process::id(),
        listen: addr.to_string(),
    };
    let ready_path = dir.join(oneiric_update::apply::READY_FILE);
    oneiric_update::layout::write_atomic(&ready_path, &serde_json::to_vec(&ready)?)
        .context("writing the trial ready file")?;
    tracing::info!(dir = %dir.display(), "trial ready; waiting for the updater to commit");
    let commit = dir.join(oneiric_update::apply::COMMIT_FILE);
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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = parse_args()?;
    if !args.listen.ip().is_loopback() {
        tracing::warn!(
            listen = %args.listen,
            "listening beyond loopback without pairing or auth; anyone who can reach this port controls the daemon"
        );
    }
    std::fs::create_dir_all(&args.state_dir)
        .with_context(|| format!("creating {}", args.state_dir.display()))?;
    let store = Store::open(&args.state_dir.join("state.sqlite")).context("opening state")?;
    let engine = oneiric_engine::spawn(store, SystemClock).context("starting engine")?;
    let listener = TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("binding {}", args.listen))?;
    let addr = listener.local_addr()?;
    if let Some(dir) = &args.trial_dir {
        hold_trial_gate(dir, addr, args.trial_commit_timeout).await?;
    }
    tracing::info!(%addr, "oneiricd listening");
    oneiric_server::serve(listener, engine).await?;
    Ok(())
}
