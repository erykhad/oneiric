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
//! With `--trial-dir`, `--update-id` and `--run` the daemon starts as the
//! trial of that run of that update (see `oneiric_install::trial`): it
//! waits briefly for the lock (a daemon started in the moment before the
//! fence turns it away may hold it), refuses unless the fence is the one
//! that run raised, opens (and so migrates) the state, proves it still
//! takes an append (a probe write that is rolled back), loads the whole
//! event log into the engine, binds, writes `ready.json` into the
//! directory, and then holds at an activation gate, serving no client,
//! until the updater writes a `commit` there holding the run's token. A
//! version that cannot read the log, or write to it, therefore never
//! reports ready. Without a commit in time it exits with an error so the
//! updater can roll back. See `oneiric_update::apply`.
//!
//! Settings come from `settings.json` in the config directory
//! (`--config-dir`; by default `%APPDATA%\oneiric` on Windows for an
//! installed build and `.dev` for a development build; see
//! `oneiric_settings`). The daemon reads it at start and again whenever it
//! changes, and logs at `log.level` unless `RUST_LOG` is set. A change that
//! leaves the file unusable keeps the last good settings; every problem is
//! logged as a warning.
//!
//! An installed daemon keeps itself up to date (ADR 0030,
//! [`oneiric_server::updates`]): it has the installed `oneiric-updater` check
//! for a release and stage it, and, once a client asks, take over; then the
//! daemon stops as for Ctrl+C. One that finds its state fenced by an update
//! whose updater died has it `recover` first, and if that update had gone
//! through starts the new version's daemon in its place.
//!
//! With `--log-file` the daemon writes its log there (appending) instead of
//! to stdout; the updater starts daemons that way, with no inherited
//! handles at all.
//!
//! Threads' turns run on the user's own `claude`
//! ([`oneiric_server::ClaudeExecutor`]), found at `providers.claude.path`
//! when the settings name one. Ctrl+C, closing the console, or a
//! logoff or system shutdown (on Unix, SIGTERM) stops the daemon
//! gracefully: it stops serving, then the engine tells running turns to
//! stop (each is interrupted, its `claude` closed and, after a grace
//! period, killed with its process tree) and commits what they report
//! before the state is closed (ADR 0009).

use std::fs::OpenOptions;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use clap::Parser;
use oneiric_engine::SystemClock;
use oneiric_install::Installed;
use oneiric_install::custody::{self, CustodyError, DbLock, Fence, RealTime, Role};
use oneiric_install::launch::{self, DaemonLaunch, TrialLaunch, flag};
use oneiric_install::run::RunToken;
use oneiric_install::trial::{Ready, TRIAL_COMMIT_TIMEOUT, TrialDir};
use oneiric_protocol::settings::{LogLevel, SettingOverride};
use oneiric_protocol::updates::WireNoUpdates;
use oneiric_provider_claude::UsersClaude;
use oneiric_server::updates::{InstalledUpdater, Recovered, recover_at_start};
use oneiric_server::{ClaudeExecutor, DaemonExecutor, Updates};
use oneiric_settings::{Loaded, Watched};
use oneiric_store::Store;
use tokio::net::TcpListener;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Registry, reload};

/// The oneiric daemon.
#[derive(Debug, Parser)]
#[command(name = "oneiricd", version)]
struct Args {
    #[arg(long = flag::LISTEN, value_name = "ADDR", default_value = "127.0.0.1:7878")]
    listen: SocketAddr,
    /// [default: the per-user state directory for an installed build, `.dev`
    /// for a development build]
    #[arg(long = flag::STATE_DIR, value_name = "DIR")]
    state_dir: Option<PathBuf>,
    /// The directory holding `settings.json` [default: the per-user config
    /// directory for an installed build, `.dev` for a development build]
    #[arg(long = flag::CONFIG_DIR, value_name = "DIR")]
    config_dir: Option<PathBuf>,
    /// Append the log to this file instead of writing it to stdout.
    #[arg(long = flag::LOG_FILE, value_name = "FILE")]
    log_file: Option<PathBuf>,
    /// Run as the trial of an update, reporting readiness in this directory.
    #[arg(
        long = flag::TRIAL_DIR,
        value_name = "DIR",
        requires = "update_id",
        requires = "run"
    )]
    trial_dir: Option<PathBuf>,
    /// The update this trial belongs to.
    #[arg(long = flag::UPDATE_ID, value_name = "ID", requires = "trial_dir")]
    update_id: Option<String>,
    /// The run of the update this trial belongs to: its fence and its
    /// commit hold this token.
    #[arg(long = flag::RUN, value_name = "TOKEN", requires = "trial_dir")]
    run: Option<String>,
    /// How long a trial waits for the updater to commit it (`recover`
    /// counts on the default).
    #[arg(
        long = "trial-commit-timeout-secs",
        value_name = "SECS",
        default_value_t = TRIAL_COMMIT_TIMEOUT.as_secs(),
        requires = "trial_dir"
    )]
    trial_commit_timeout_secs: u64,
}

impl Args {
    /// What makes this daemon a trial, as the updater launched it.
    fn trial(&self) -> Option<TrialLaunch> {
        Some(TrialLaunch {
            dir: self.trial_dir.clone()?,
            update_id: self.update_id.clone()?,
            run: RunToken::new(self.run.clone()?),
        })
    }
}

/// Sets what the log shows as the settings change, unless `RUST_LOG`
/// chose it.
struct LogLevelControl {
    /// `None` when `RUST_LOG` chose the filter.
    handle: Option<reload::Handle<EnvFilter, Registry>>,
    /// `RUST_LOG`, when it chose the filter.
    rust_log: Option<String>,
}

impl LogLevelControl {
    /// What outranks `log.level`: `RUST_LOG`, when it chose the filter.
    fn log_level_override(&self) -> Option<SettingOverride> {
        self.rust_log.clone().map(|value| SettingOverride {
            source: "RUST_LOG".to_owned(),
            value,
        })
    }

    fn set(&self, level: LogLevel) {
        if let Some(handle) = &self.handle
            && let Err(err) = handle.reload(level_filter(level))
        {
            tracing::warn!("cannot change the log level: {err}");
        }
    }
}

/// What `log.level` shows: records up to `level` from oneiric's own crates
/// (`oneiricd`, `oneiric_*`), and at most `info` from the libraries they use,
/// whose debug records would bury the daemon's own.
fn level_filter(level: LogLevel) -> EnvFilter {
    match level {
        LogLevel::Error | LogLevel::Warn | LogLevel::Info => EnvFilter::new(level.as_str()),
        LogLevel::Debug | LogLevel::Trace => {
            EnvFilter::new(format!("info,oneiric={}", level.as_str()))
        }
    }
}

/// Log to `log_file` if given, else to stdout, showing what `RUST_LOG`
/// asks for when it is set and valid, else `level`. Panics are logged too,
/// so a daemon without a console still leaves a trace.
fn init_logging(log_file: Option<&Path>, level: LogLevel) -> anyhow::Result<LogLevelControl> {
    let from_env = EnvFilter::try_from_default_env().ok();
    let env_chose = from_env.is_some();
    let filter = from_env.unwrap_or_else(|| level_filter(level));
    let (filter, handle) = reload::Layer::new(filter);
    let registry = tracing_subscriber::registry().with(filter);
    match log_file {
        Some(path) => {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .with_context(|| format!("opening log file {}", path.display()))?;
            registry
                .with(
                    tracing_subscriber::fmt::layer()
                        .with_ansi(false)
                        .with_writer(Mutex::new(file)),
                )
                .init();
        }
        None => registry.with(tracing_subscriber::fmt::layer()).init(),
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!("panic: {info}");
        default_hook(info);
    }));
    Ok(LogLevelControl {
        handle: (!env_chose).then_some(handle),
        rust_log: env_chose.then(|| std::env::var("RUST_LOG").ok()).flatten(),
    })
}

/// Act on the settings as they now are: report their problems and set the
/// log level.
fn settings_changed(loaded: &Loaded, file: &Path, log: &LogLevelControl) {
    for problem in &loaded.problems {
        tracing::warn!(file = %file.display(), "settings: {problem}");
    }
    log.set(loaded.settings.log.level);
    tracing::debug!(file = %file.display(), "settings loaded");
}

/// Follow the settings file for as long as the daemon runs, from what
/// `changes` last saw (what was acted on at start).
fn follow_settings(
    mut changes: tokio::sync::watch::Receiver<Loaded>,
    file: PathBuf,
    log: LogLevelControl,
) {
    tokio::spawn(async move {
        while changes.changed().await.is_ok() {
            let loaded = changes.borrow_and_update().clone();
            settings_changed(&loaded, &file, &log);
        }
    });
}

/// Report readiness to the updater, then wait for it to commit this run
/// of the update.
async fn hold_trial_gate(
    trial: &TrialLaunch,
    addr: SocketAddr,
    timeout: Duration,
) -> anyhow::Result<()> {
    let ready = Ready {
        pid: std::process::id(),
        listen: addr.to_string(),
    };
    let dir = TrialDir::new(&trial.dir);
    dir.report_ready(&ready)
        .context("writing the trial ready file")?;
    tracing::info!(dir = %trial.dir.display(), "trial ready; waiting for the updater to commit");
    let deadline = Instant::now() + timeout;
    while !dir.is_committed(&trial.run) {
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

/// How long blocking work may go on once the daemon has stopped.
const BLOCKING_WORK_GRACE: Duration = Duration::from_secs(5);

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
    let config_dir = args
        .config_dir
        .clone()
        .unwrap_or_else(oneiric_install::default_config_dir);
    // So it can be watched before there is a file; if this fails, watching
    // fails too and says so.
    let _ = std::fs::create_dir_all(&config_dir);
    // For editors: logged once logging is up.
    let schema = oneiric_settings::write_schema(&config_dir);
    let settings_file = config_dir.join(oneiric_settings::FILE_NAME);
    let settings = Watched::start(settings_file.clone());
    // Taken together, so a change after this read is still followed.
    let mut changes = settings.subscribe();
    let loaded = changes.borrow_and_update().clone();
    let log = match init_logging(args.log_file.as_deref(), loaded.settings.log.level) {
        Ok(log) => log,
        Err(err) => {
            eprintln!("oneiricd: {err:#}");
            return ExitCode::FAILURE;
        }
    };
    settings_changed(&loaded, &settings_file, &log);
    if let Err(err) = schema {
        tracing::warn!(dir = %config_dir.display(), "cannot write the settings schema: {err}");
    }
    let mut daemon_settings = oneiric_server::DaemonSettings::of(&settings);
    if let Some(by) = log.log_level_override() {
        daemon_settings = daemon_settings.overridden("log.level", by);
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
    let daemon = async {
        follow_settings(changes, settings_file, log);
        run(args, config_dir, daemon_settings).await
    };
    let ended = runtime.block_on(daemon);
    // Dropping the runtime would wait for blocking work without a limit: a
    // commit hook, a push or a fetch that hangs. An update waits for this
    // process to exit, and it had the engine's grace period already.
    runtime.shutdown_timeout(BLOCKING_WORK_GRACE);
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!("{err:#}");
            eprintln!("oneiricd: {err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(
    args: Args,
    config_dir: PathBuf,
    settings: oneiric_server::DaemonSettings,
) -> anyhow::Result<()> {
    if !args.listen.ip().is_loopback() {
        tracing::warn!(
            listen = %args.listen,
            "listening beyond loopback without pairing or auth; anyone who can reach this port controls the daemon"
        );
    }
    let trial = args.trial();
    let installed = Installed::running();
    let state_dir = args
        .state_dir
        .unwrap_or_else(oneiric_install::default_state_dir);
    // As another daemon would be started in this one's place, which runs in
    // another working directory.
    let same_again = DaemonLaunch {
        state_dir: std::path::absolute(&state_dir).context("finding the state directory")?,
        config_dir: Some(std::path::absolute(&config_dir).context("finding the config directory")?),
        listen: Some(args.listen.to_string()),
        log_file: args
            .log_file
            .as_deref()
            .map(std::path::absolute)
            .transpose()
            .context("finding the log file")?,
        trial: None,
    };
    std::fs::create_dir_all(&state_dir)
        .with_context(|| format!("creating {}", state_dir.display()))?;
    let db = launch::state_db(&state_dir);
    // Held until the process exits.
    let _lock = match take_custody(
        &db,
        &state_dir,
        trial.clone(),
        installed.as_ref(),
        &same_again,
    )
    .await?
    {
        Custody::Taken(lock) => lock,
        Custody::Replaced { version, pid } => {
            tracing::info!(%version, pid, "the update had gone through; its oneiricd runs instead");
            return Ok(());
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
    // The settings for Claude (its path), as what starts a claude reads
    // them at that moment.
    let claude_config = settings.claude_config();
    let executor =
        ClaudeExecutor::with_settings(UsersClaude::new(claude_config.clone()), &settings);
    let streaming = executor.streaming();
    // Drafts commit messages with a small model through the user's own
    // claude, when a client asks and for the git button (ADR 0016, 0017).
    let drafter = std::sync::Arc::new(oneiric_provider_claude::UsersClaudeDrafter::new(
        claude_config.clone(),
    ));
    // Reaches GitHub through the user's own gh: every thread's pull
    // request, and what a worktree starts from.
    let github = oneiric_server::GithubServices::users_gh();
    // Threads' worktrees go in the state directory, outside every project,
    // and so do the images users paste into messages and what threads'
    // terminals showed.
    let kept = std::path::absolute(&state_dir).context("finding the state directory")?;
    let images = kept.join("images");
    let terminals = oneiric_server::Terminals::new(&kept, settings.changes.clone());
    let executor = DaemonExecutor::new(
        Some(executor),
        kept.join("worktrees"),
        drafter.clone(),
        std::sync::Arc::clone(&github.gh),
        terminals.clone(),
        &settings,
    );
    let auto_fetch = oneiric_server::AutoFetchServices::new(executor.repositories());
    let engine = oneiric_engine::spawn(store, SystemClock, executor).context("starting engine")?;
    let listener = TcpListener::bind(args.listen)
        .await
        .with_context(|| format!("binding {}", args.listen))?;
    let addr = listener.local_addr()?;
    if let Some(trial) = &trial {
        let timeout = Duration::from_secs(args.trial_commit_timeout_secs);
        hold_trial_gate(trial, addr, timeout).await?;
    }
    tracing::info!(%addr, state = %state_dir.display(), "oneiricd listening");
    // Keeps the install up to date; a development build has none.
    let updates = match installed {
        Some(installed) => Updates::start(
            installed.version.clone(),
            InstalledUpdater {
                installed,
                state_dir: same_again.state_dir,
                config_dir: same_again.config_dir.unwrap_or(config_dir),
                // Where it really listens: `--listen` may leave the port to
                // the system, and clients come back to this one.
                listen: addr.to_string(),
            },
            settings.changes.clone(),
            oneiric_server::updates::UpdateOptions::default(),
        ),
        None => Updates::unavailable(env!("CARGO_PKG_VERSION"), WireNoUpdates::Development),
    };
    let handed_over = {
        let updates = updates.clone();
        async move { updates.handed_over().await }
    };
    // Reads the plan usage from the user's own claude, only while a client
    // watches it.
    let usage = oneiric_provider_claude::monitor_usage(
        oneiric_provider_claude::ClaudeUsage::new(claude_config.clone()),
        oneiric_provider_claude::MonitorOptions::default(),
    );
    // Checks how the user's claude is set up when a client first watches,
    // when its settings change, and when a client asks again.
    let providers = oneiric_provider_claude::monitor_status(
        oneiric_provider_claude::ClaudeChecker,
        claude_config.clone(),
        oneiric_provider_claude::StatusOptions::default(),
    );
    let served = oneiric_server::serve_until(
        listener,
        engine.clone(),
        settings,
        oneiric_server::ClaudeServices {
            usage,
            providers,
            drafter,
            commands: std::sync::Arc::new(oneiric_provider_claude::UsersClaudeCommands::new(
                claude_config,
            )),
            images,
        },
        // Reads every thread's pull request through the user's gh, in one
        // query, while clients watch.
        github,
        auto_fetch,
        streaming,
        terminals.clone(),
        updates,
        async {
            tokio::select! {
                () = stop_signal() => {}
                () = handed_over => {}
            }
        },
    )
    .await;
    tracing::info!("oneiricd stopping");
    terminals.shut_down();
    // Running turns are interrupted and their claude stopped; what they
    // report in the grace period is committed (ADR 0009).
    engine.shutdown().await;
    tracing::info!("oneiricd stopped");
    served?;
    Ok(())
}

/// Completes when the daemon is asked to stop: Ctrl+C, and on Windows the
/// console closing, a logoff or a system shutdown (Windows ends the
/// process soon after those; what the grace period could not finish is
/// reported interrupted at the next start), or SIGTERM elsewhere. One that
/// cannot be listened for is logged and never completes.
async fn stop_signal() {
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        let close = windows::ctrl_close();
        let logoff = windows::ctrl_logoff();
        let shutdown = windows::ctrl_shutdown();
        let (mut close, mut logoff, mut shutdown) = match (close, logoff, shutdown) {
            (Ok(close), Ok(logoff), Ok(shutdown)) => (close, logoff, shutdown),
            (close, logoff, shutdown) => {
                let err = [close.err(), logoff.err(), shutdown.err()];
                tracing::warn!(
                    ?err,
                    "cannot listen for the console closing; Ctrl+C still stops the daemon"
                );
                return ctrl_c().await;
            }
        };
        tokio::select! {
            () = ctrl_c() => {}
            _ = close.recv() => {}
            _ = logoff.recv() => {}
            _ = shutdown.recv() => {}
        }
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => tokio::select! {
                () = ctrl_c() => {}
                _ = term.recv() => {}
            },
            Err(err) => {
                tracing::warn!(%err, "cannot listen for SIGTERM; Ctrl+C still stops the daemon");
                ctrl_c().await;
            }
        }
    }
}

/// Completes on Ctrl+C; never, if it cannot be listened for.
async fn ctrl_c() {
    if let Err(err) = tokio::signal::ctrl_c().await {
        tracing::warn!(%err, "cannot listen for Ctrl+C");
        std::future::pending::<()>().await;
    }
}

/// Who uses the state once this daemon has asked for it.
enum Custody {
    /// This daemon, for as long as the lock lives.
    Taken(DbLock),
    /// The daemon of `version`, started in this one's place: an update to it
    /// had gone through.
    Replaced { version: String, pid: u32 },
}

/// Take custody of the state (see [`custody::admit`]): as a normal daemon,
/// refused while an update has fenced the state; as the trial of a run of
/// an update. An installed daemon first has the updater end an update that
/// was left half done, and goes on `same_again` as whichever version that
/// leaves current.
async fn take_custody(
    db: &Path,
    state_dir: &Path,
    trial: Option<TrialLaunch>,
    installed: Option<&Installed>,
    same_again: &DaemonLaunch,
) -> anyhow::Result<Custody> {
    let found = match admit(db, trial.clone()).await? {
        Ok(lock) => return Ok(Custody::Taken(lock)),
        Err(CustodyError::Fenced { found, .. }) => found,
        Err(err) => return Err(not_admitted(db, state_dir, err)),
    };
    let Some(installed) = installed else {
        return Err(fenced(db, state_dir, &found));
    };
    tracing::warn!(by = %found, "the state is fenced by an update; having it finished or undone");
    match recover_at_start(installed, same_again.clone()).await {
        Ok(Recovered::Replaced { version, pid }) => Ok(Custody::Replaced { version, pid }),
        Ok(Recovered::Continue) => match admit(db, trial).await? {
            Ok(lock) => Ok(Custody::Taken(lock)),
            Err(err) => Err(not_admitted(db, state_dir, err)),
        },
        Err(reason) => Err(fenced(db, state_dir, &found).context(reason)),
    }
}

/// [`custody::admit`], which may wait a while for the lock, so off the
/// async threads.
async fn admit(
    db: &Path,
    trial: Option<TrialLaunch>,
) -> anyhow::Result<Result<DbLock, CustodyError>> {
    let owned = db.to_owned();
    tokio::task::spawn_blocking(move || {
        let role = match &trial {
            Some(trial) => Role::Trial {
                update_id: &trial.update_id,
                run: &trial.run,
            },
            None => Role::Daemon,
        };
        custody::admit(&owned, role, &mut RealTime)
    })
    .await
    .context("taking custody of the state")
}

/// Why this daemon does not get the state, for people.
fn not_admitted(db: &Path, state_dir: &Path, err: CustodyError) -> anyhow::Error {
    match err {
        CustodyError::Fenced { found, .. } => fenced(db, state_dir, &found),
        err @ CustodyError::NotFencedFor { .. } => err.into(),
        // A fence that cannot be read is reported as it is; the lock's
        // own failures say they were locking the state.
        err if matches!(&err, CustodyError::Io { path, .. } if *path == custody::fence_path(db)) => {
            err.into()
        }
        err => anyhow::Error::from(err).context("locking the state"),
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
    use oneiric_install::launch::DaemonLaunch;

    use super::*;

    #[test]
    fn the_command_line_definition_is_consistent() {
        Args::command().debug_assert();
    }

    #[test]
    fn a_detailed_level_details_only_oneirics_own_crates() {
        use tracing::Level;
        let subscriber = tracing_subscriber::registry().with(level_filter(LogLevel::Debug));
        tracing::subscriber::with_default(subscriber, || {
            assert!(tracing::enabled!(target: "oneiricd", Level::DEBUG));
            assert!(tracing::enabled!(target: "oneiric_settings::watch", Level::DEBUG));
            assert!(!tracing::enabled!(target: "oneiric_server", Level::TRACE));
            assert!(!tracing::enabled!(target: "hyper::proto", Level::DEBUG));
            assert!(tracing::enabled!(target: "hyper::proto", Level::INFO));
        });
        let subscriber = tracing_subscriber::registry().with(level_filter(LogLevel::Warn));
        tracing::subscriber::with_default(subscriber, || {
            assert!(!tracing::enabled!(target: "oneiricd", Level::INFO));
            assert!(tracing::enabled!(target: "tokio", Level::WARN));
        });
    }

    /// The updater starts daemons with `DaemonLaunch::to_args`; the command
    /// line must take exactly that, for a normal daemon and a trial.
    #[test]
    fn the_command_line_takes_every_launch_the_updater_makes() {
        let mut launch = DaemonLaunch {
            state_dir: PathBuf::from("state"),
            config_dir: Some(PathBuf::from("config")),
            listen: Some("127.0.0.1:1".into()),
            log_file: Some(PathBuf::from("d.log")),
            trial: None,
        };
        let parse = |launch: &DaemonLaunch| {
            let args = std::iter::once("oneiricd".into()).chain(launch.to_args());
            Args::try_parse_from(args).unwrap()
        };
        let normal = parse(&launch);
        assert_eq!(normal.state_dir, Some(launch.state_dir.clone()));
        assert_eq!(normal.config_dir, launch.config_dir);
        assert_eq!(normal.listen.to_string(), "127.0.0.1:1");
        assert_eq!(normal.log_file, launch.log_file);
        assert!(normal.trial().is_none());

        launch.trial = Some(TrialLaunch {
            dir: PathBuf::from("t"),
            update_id: "u1".into(),
            run: "r1".into(),
        });
        assert_eq!(parse(&launch).trial(), launch.trial);
    }
}
