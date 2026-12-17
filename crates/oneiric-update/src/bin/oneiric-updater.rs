//! `oneiric-updater`: the out-of-process updater, and the release tool that
//! writes manifests. Run `oneiric-updater help` for usage.
//!
//! The daemon will drive this itself later; for now every step is a
//! subcommand so it can be run and tested on its own.

use std::num::ParseIntError;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use anyhow::Context;
use clap::{Args, CommandFactory, Parser, Subcommand};
use oneiric_update::apply::{
    self, ApplyOutcome, ApplyRequest, RecoverOptions, Recovered, SystemHost,
};
use oneiric_update::check::{self, Outcome, Policy};
use oneiric_update::fetch::Fetcher;
use oneiric_update::install::{self, InstallError};
use oneiric_update::journal::Journal;
use oneiric_update::layout::InstallRoot;
use oneiric_update::manifest::{current_target, manifest_url, signature_url};
use oneiric_update::release::{ReleaseFile, ReleaseInfo, build_manifest};
use oneiric_update::trust::TrustedKey;
use oneiric_update::{
    MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES, StageOutcome, StageRequest, fetch_and_stage,
};
use semver::Version;

const EXIT_CODES: &str = "\
Exit codes:
  0 ok
  1 error (a bad command line too)
  2 update rolled back; the previous version is current again
  3 update aborted; nothing was changed
  4 refused: older than the installed version
  5 refused: oneiric is running
  6 refused: an update is in progress (in this install, or in another one
    on the same state) or another updater runs
  7 update recorded as committed (the new version runs) or rolled back,
    but its fence could not be lifted; it stays pending: run
    `oneiric-updater recover`
  8 update abandoned: its fence was gone before the rollback, so the
    database was kept as it was; the previous version is current again";

/// Apply, recover and check oneiric updates, and write release manifests.
#[derive(Debug, Parser)]
#[command(name = "oneiric-updater", version, after_help = EXIT_CODES)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Show the pointer and update records.
    Status {
        #[command(flatten)]
        root: RootArg,
    },
    /// Verify the release manifest and report what it offers.
    Check {
        #[command(flatten)]
        root: RootArg,
        #[command(flatten)]
        source: Source,
    },
    /// Download, verify and unpack a newer version.
    Stage {
        #[command(flatten)]
        root: RootArg,
        #[command(flatten)]
        source: Source,
    },
    /// Switch to a staged version (trial, commit or roll back).
    Apply(ApplyArgs),
    /// Finish an update an earlier run left in flight, or clear an update
    /// fence no update owns any more.
    Recover {
        #[command(flatten)]
        root: RootArg,
        /// The daemon's state directory [default: the installed daemon's].
        #[arg(long, value_name = "DIR", value_parser = absolute)]
        state_dir: Option<PathBuf>,
        /// How long to wait for a trial still running to give up [default:
        /// as long as a trial may live on the database (15 s for its lock,
        /// 60 s plus 1 s per MiB to get ready, 120 s for its commit) plus
        /// 60 s, and at least 900 s]
        #[arg(long = "trial-timeout-secs", value_name = "SECS", value_parser = secs)]
        trial_timeout: Option<Duration>,
        /// Give the pending update up without restoring its snapshot (for
        /// when the snapshot is gone): the database is kept as it is and the
        /// previous version made current again.
        #[arg(long)]
        abandon: bool,
    },
    /// Point at an installed version (used by the installer). Refuses an
    /// older version, an update in flight, and a running daemon.
    Activate(InstalledVersion),
    /// Check, changing nothing, that activate would be allowed.
    Preinstall(InstalledVersion),
    /// Write an unsigned release manifest (release workflow).
    Manifest(ManifestArgs),
}

/// `--root`, which every command but `manifest` takes.
#[derive(Debug, Args)]
struct RootArg {
    /// The install root [default: the root this exe is in, else
    /// %LOCALAPPDATA%\Programs\oneiric]. Relative paths, here and in every
    /// other path option, are resolved against the current directory.
    #[arg(long = "root", value_name = "DIR", value_parser = absolute)]
    path: Option<PathBuf>,
}

/// Where `check` and `stage` read the release manifest.
#[derive(Debug, Args)]
struct Source {
    #[arg(long, default_value = "stable")]
    channel: String,
    /// [default: the channel's manifest on GitHub Releases]
    #[arg(long, value_name = "URL")]
    manifest_url: Option<String>,
}

#[derive(Debug, Args)]
struct ApplyArgs {
    #[command(flatten)]
    root: RootArg,
    /// The staged version to switch to.
    #[arg(long, value_name = "VERSION")]
    to: Version,
    /// The daemon's state directory.
    #[arg(long, value_name = "DIR", value_parser = absolute)]
    state_dir: PathBuf,
    /// The directory holding the daemon's `settings.json` [default: the
    /// daemon's].
    #[arg(long, value_name = "DIR", value_parser = absolute)]
    config_dir: Option<PathBuf>,
    /// The address the new daemon listens on [default: the daemon's].
    #[arg(long, value_name = "ADDR")]
    listen: Option<String>,
    /// The running daemon, which must exit before the update proceeds.
    #[arg(long, value_name = "PID")]
    wait_pid: Option<u32>,
    /// The update id [default: VERSION-<unix seconds>].
    #[arg(long, value_name = "ID")]
    id: Option<String>,
    /// How long to wait for a daemon to exit and let go of the state.
    #[arg(
        long = "exit-timeout-secs",
        value_name = "SECS",
        default_value = "60",
        value_parser = secs
    )]
    exit_timeout: Duration,
    /// How long the new daemon has to report ready [default: grows with
    /// the database: 60 s plus 1 s per MiB].
    #[arg(long = "ready-timeout-secs", value_name = "SECS", value_parser = secs)]
    ready_timeout: Option<Duration>,
}

/// What `activate` and `preinstall` take.
#[derive(Debug, Args)]
struct InstalledVersion {
    #[command(flatten)]
    root: RootArg,
    /// The version the installer copied.
    #[arg(long, value_name = "VERSION")]
    version: Version,
    /// The daemon's state directory [default: the installed daemon's].
    #[arg(long, value_name = "DIR", value_parser = absolute)]
    state_dir: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct ManifestArgs {
    #[arg(long)]
    channel: String,
    #[arg(long, value_name = "VERSION")]
    version: Version,
    #[arg(long, value_name = "VERSION")]
    min_upgrade_from: Version,
    /// The URL the release's files are downloaded from.
    #[arg(long, value_name = "URL")]
    base_url: String,
    /// A release file and the target it is for; repeat for each file.
    #[arg(long = "file", value_name = "TARGET=PATH", value_parser = release_file)]
    files: Vec<ReleaseFile>,
    /// Where to write the manifest.
    #[arg(long, value_name = "FILE", value_parser = absolute)]
    out: PathBuf,
    /// The fraction of installs offered the release.
    #[arg(long, default_value_t = 1.0)]
    rollout: f64,
    /// How long the manifest stays valid.
    #[arg(long, value_name = "DAYS", default_value_t = 90)]
    valid_days: u64,
    #[arg(long, value_name = "URL")]
    notes_url: Option<String>,
}

/// A path option as an absolute path: relative paths mean the caller's
/// working directory, never a daemon's.
fn absolute(text: &str) -> std::io::Result<PathBuf> {
    std::path::absolute(text)
}

fn secs(text: &str) -> Result<Duration, ParseIntError> {
    text.parse().map(Duration::from_secs)
}

fn release_file(spec: &str) -> Result<ReleaseFile, String> {
    let (target, path) = spec
        .split_once('=')
        .ok_or_else(|| format!("{spec:?} must be TARGET=PATH"))?;
    Ok(ReleaseFile {
        path: PathBuf::from(path),
        target: target.to_owned(),
    })
}

impl RootArg {
    fn root(&self) -> anyhow::Result<InstallRoot> {
        if let Some(root) = &self.path {
            return Ok(InstallRoot::new(root));
        }
        std::env::current_exe()
            .ok()
            .and_then(|exe| InstallRoot::of_exe(&exe))
            .or_else(InstallRoot::per_user_default)
            .context("cannot find the install root; pass --root")
    }
}

impl Source {
    fn manifest_url(&self) -> String {
        self.manifest_url
            .clone()
            .unwrap_or_else(|| manifest_url(&self.channel))
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        // Help and version go to stdout with 0. A bad command line exits 1,
        // not clap's 2, which here means "update rolled back".
        Err(err) => {
            let _ = err.print();
            return if err.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("oneiric-updater: {err:#}");
            ExitCode::from(error_code(&err))
        }
    }
}

/// The exit code for a command that failed with `err` (see [`EXIT_CODES`]).
fn error_code(err: &anyhow::Error) -> u8 {
    match err.downcast_ref::<apply::ApplyError>() {
        Some(apply::ApplyError::Unfinished { .. }) => 7,
        Some(
            apply::ApplyError::Busy
            | apply::ApplyError::InFlight(_)
            | apply::ApplyError::FencedByPending { .. },
        ) => 6,
        _ => 1,
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let Some(command) = cli.command else {
        Cli::command().print_help()?;
        return Ok(ExitCode::SUCCESS);
    };
    match command {
        Command::Status { root } => status(&root.root()?),
        Command::Check { root, source } => check_cmd(&root.root()?, &source),
        Command::Stage { root, source } => stage(&root.root()?, &source),
        Command::Apply(args) => apply_cmd(args),
        Command::Recover {
            root,
            state_dir,
            trial_timeout,
            abandon,
        } => recover(
            &root.root()?,
            RecoverOptions {
                trial_timeout,
                state_db: installed_state_db(state_dir),
                abandon,
            },
        ),
        Command::Activate(args) => activate(args),
        Command::Preinstall(args) => preinstall(args),
        Command::Manifest(args) => manifest(args),
    }
}

/// The version updates are measured from: the installed one, or this build's.
/// The pointer is read under the updater lock (see `journal`), so an
/// `apply` or `activate` in progress cannot change it underneath.
fn current_version(root: &InstallRoot) -> anyhow::Result<Version> {
    match Journal::open(root)?.pointer()? {
        Some(pointer) => Ok(pointer.current),
        None => Ok(env!("CARGO_PKG_VERSION").parse()?),
    }
}

fn status(root: &InstallRoot) -> anyhow::Result<ExitCode> {
    println!("root: {}", root.path().display());
    match root.read_pointer()? {
        Some(pointer) => {
            println!("current: {}", pointer.current);
            if let Some(previous) = pointer.previous {
                println!("previous: {previous}");
            }
        }
        None => println!("current: (nothing installed)"),
    }
    let installed: Vec<String> = root
        .installed_versions()?
        .iter()
        .map(ToString::to_string)
        .collect();
    println!("installed: {}", installed.join(", "));
    if let Some(record) = oneiric_update::journal::pending(root)? {
        println!("pending update: {}", serde_json::to_string(&record)?);
    }
    if let Some(record) = oneiric_update::journal::last_update(root)? {
        println!("last update: {}", serde_json::to_string(&record)?);
    }
    Ok(ExitCode::SUCCESS)
}

fn check_cmd(root: &InstallRoot, source: &Source) -> anyhow::Result<ExitCode> {
    let key = TrustedKey::from_build()?;
    let url = source.manifest_url();
    let fetcher = Fetcher::new();
    let manifest = fetcher.get_small(&url, MAX_MANIFEST_BYTES)?;
    let signature = fetcher.get_small(&signature_url(&url), MAX_SIGNATURE_BYTES)?;
    let signature = String::from_utf8(signature).context("signature is not UTF-8")?;
    let current = current_version(root)?;
    let install_id = root.install_id()?;
    let outcome = check::check(
        &manifest,
        &signature,
        &key,
        &Policy {
            channel: &source.channel,
            current: &current,
            target: &current_target(),
            install_id: &install_id,
            now: SystemTime::now(),
        },
    )?;
    match outcome {
        Outcome::UpToDate => println!("up to date ({current})"),
        Outcome::NotInRollout { version } => {
            println!("{version} is out, but not offered to this install yet")
        }
        Outcome::Available { manifest, file } => {
            println!("update available: {current} -> {}", manifest.version);
            println!("file: {} ({} bytes)", file.url, file.size);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn stage(root: &InstallRoot, source: &Source) -> anyhow::Result<ExitCode> {
    let key = TrustedKey::from_build()?;
    let url = source.manifest_url();
    let current = current_version(root)?;
    let outcome = fetch_and_stage(
        &Fetcher::new(),
        &key,
        root,
        &StageRequest {
            manifest_url: &url,
            channel: &source.channel,
            current: &current,
            target: &current_target(),
            now: SystemTime::now(),
        },
    )?;
    match outcome {
        StageOutcome::UpToDate => println!("up to date ({current})"),
        StageOutcome::NotInRollout { version } => {
            println!("{version} is out, but not offered to this install yet")
        }
        StageOutcome::Staged { version } => println!("staged {version}"),
    }
    Ok(ExitCode::SUCCESS)
}

fn apply_cmd(args: ApplyArgs) -> anyhow::Result<ExitCode> {
    let root = args.root.root()?;
    let to = args.to;
    let request = ApplyRequest {
        update_id: args.id.unwrap_or_else(|| format!("{to}-{}", unix_secs())),
        to,
        old_daemon_pid: args.wait_pid,
        state_dir: args.state_dir,
        config_dir: args.config_dir,
        listen: args.listen,
        exit_timeout: args.exit_timeout,
        ready_timeout: args.ready_timeout,
    };
    match apply::apply(&root, &mut SystemHost, &request)? {
        ApplyOutcome::Committed { daemon_pid } => {
            println!(
                "updated to {} (daemon pid {daemon_pid}); update id {}",
                request.to, request.update_id
            );
            Ok(ExitCode::SUCCESS)
        }
        ApplyOutcome::RolledBack {
            reason,
            restarted_pid,
        } => {
            eprintln!("update to {} rolled back: {reason}", request.to);
            if let Some(pid) = restarted_pid {
                eprintln!("previous version restarted (pid {pid})");
            }
            Ok(ExitCode::from(2))
        }
        ApplyOutcome::Aborted {
            reason,
            restarted_pid,
        } => {
            eprintln!(
                "update to {} aborted, nothing changed: {reason}",
                request.to
            );
            if let Some(pid) = restarted_pid {
                eprintln!("previous version restarted (pid {pid})");
            }
            Ok(ExitCode::from(3))
        }
        ApplyOutcome::Abandoned {
            reason,
            restarted_pid,
        } => {
            eprintln!(
                "update to {} abandoned, the database was kept as it was: {reason}",
                request.to
            );
            if let Some(pid) = restarted_pid {
                eprintln!("previous version restarted (pid {pid})");
            }
            Ok(ExitCode::from(8))
        }
    }
}

fn recover(root: &InstallRoot, options: RecoverOptions) -> anyhow::Result<ExitCode> {
    match apply::recover(root, &mut SystemHost, &options)? {
        Recovered::Nothing => println!("no update in progress"),
        Recovered::ClearedFence {
            update_id: Some(update_id),
        } => {
            println!("no update in progress; cleared the fence update {update_id} left behind")
        }
        Recovered::ClearedFence { update_id: None } => {
            println!("no update in progress; cleared a fence that named no update")
        }
        Recovered::Finished(record) => {
            println!("recovered: {}", serde_json::to_string(&record)?)
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The database of the daemon the installer must not disturb: `--state-dir`,
/// or the installed daemon's default.
fn installed_state_db(state_dir: Option<PathBuf>) -> Option<PathBuf> {
    state_dir
        .or_else(oneiric_install::per_user_state_dir)
        .map(|dir| oneiric_install::launch::state_db(&dir))
}

/// Report an installer refusal with its own exit code.
fn refused(err: InstallError) -> anyhow::Result<ExitCode> {
    let code = match &err {
        InstallError::Downgrade { .. } => 4,
        InstallError::Running(_) => 5,
        InstallError::UpdateInFlight(_)
        | InstallError::Busy
        | InstallError::Apply(apply::ApplyError::FencedByPending { .. }) => 6,
        _ => return Err(err.into()),
    };
    eprintln!("oneiric-updater: {err}");
    Ok(ExitCode::from(code))
}

fn activate(args: InstalledVersion) -> anyhow::Result<ExitCode> {
    let root = args.root.root()?;
    let version = args.version;
    let state_db = installed_state_db(args.state_dir);
    let activated = match install::activate_installed(&root, &version, state_db.as_deref()) {
        Ok(done) => done,
        Err(err) => return refused(err),
    };
    if let Some(fence) = activated.cleared_fence {
        println!("cleared {fence} from the state; no update owned it any more");
    }
    println!("current: {}", activated.pointer.current);
    for version in activated.removed {
        println!("removed: {version}");
    }
    Ok(ExitCode::SUCCESS)
}

fn preinstall(args: InstalledVersion) -> anyhow::Result<ExitCode> {
    let root = args.root.root()?;
    let version = args.version;
    let state_db = installed_state_db(args.state_dir);
    match install::preinstall_check(&root, &version, state_db.as_deref()) {
        Ok(stale) => {
            if let Some(fence) = stale {
                println!(
                    "the state is fenced by {fence}, which no update owns any more; \
                     installing clears it"
                );
            }
            println!("ok to install {version}");
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => refused(err),
    }
}

fn manifest(args: ManifestArgs) -> anyhow::Result<ExitCode> {
    let info = ReleaseInfo {
        channel: args.channel,
        version: args.version,
        released_at: SystemTime::now(),
        valid_for: Duration::from_secs(args.valid_days * 86_400),
        min_upgrade_from: args.min_upgrade_from,
        rollout: args.rollout,
        notes_url: args.notes_url,
        base_url: args.base_url,
    };
    let manifest = build_manifest(&info, &args.files)?;
    std::fs::write(&args.out, manifest.to_json())
        .with_context(|| format!("writing {}", args.out.display()))?;
    println!("wrote {}", args.out.display());
    Ok(ExitCode::SUCCESS)
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    /// Re-check finding 4: an update that is committed (the new daemon
    /// runs) but whose fence could not be lifted is not a generic failure.
    #[test]
    fn an_unfinished_update_has_its_own_exit_code() {
        for committed in [true, false] {
            let err = anyhow::Error::from(apply::ApplyError::Unfinished {
                id: "u1".into(),
                committed,
                reason: "its update fence could not be lifted".into(),
            });
            assert_eq!(error_code(&err), 7);
        }
    }

    #[test]
    fn an_update_in_flight_is_a_refusal() {
        for err in [
            apply::ApplyError::Busy,
            apply::ApplyError::InFlight("u1".into()),
            apply::ApplyError::FencedByPending {
                update: "u1".into(),
                root: "C:\\other".into(),
            },
        ] {
            assert_eq!(error_code(&anyhow::Error::from(err)), 6);
        }
        assert_eq!(error_code(&anyhow::anyhow!("anything else")), 1);
    }

    #[test]
    fn the_help_documents_every_exit_code() {
        for code in 0..=8 {
            assert!(
                EXIT_CODES.contains(&format!("{code} ")),
                "{code}: {EXIT_CODES}"
            );
        }
    }
}
