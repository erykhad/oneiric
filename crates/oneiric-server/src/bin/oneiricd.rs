//! `oneiricd`: the oneiric daemon.
//!
//! Usage: `oneiricd [--listen 127.0.0.1:7878] [--state-dir <dir>]`

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, bail};
use oneiric_engine::SystemClock;
use oneiric_store::Store;
use tokio::net::TcpListener;

struct Args {
    listen: SocketAddr,
    state_dir: PathBuf,
}

fn parse_args() -> anyhow::Result<Args> {
    let mut listen = SocketAddr::from(([127, 0, 0, 1], 7878));
    let mut state_dir = PathBuf::from(".dev");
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
            "--help" | "-h" => {
                println!("usage: oneiricd [--listen 127.0.0.1:7878] [--state-dir <dir>]");
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }
    Ok(Args { listen, state_dir })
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
    tracing::info!(addr = %listener.local_addr()?, "oneiricd listening");
    oneiric_server::serve(listener, engine).await?;
    Ok(())
}
