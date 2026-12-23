//! `oneiric-updater`'s command line: every step of an update as a
//! subcommand, and the release tool that writes manifests.
//!
//! `oneiricd` drives it ([`oneiric_install::updater`]: what it runs, and
//! what `--json` and `apply --report` answer); people can run the same
//! steps by hand, which then say what they did in words.
//!
//! Where releases come from and what they must be signed with is the
//! program's to say ([`Releases`]), never the command line's: `--manifest-url`
//! names another place, but the same key must have signed what is there.

use std::num::ParseIntError;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use anyhow::Context;
use clap::{Args, CommandFactory, Parser, Subcommand};
use oneiric_install::updater::{ApplyReport, EndedUpdate, ReleaseReport, UpdaterStatus};
use semver::Version;

use crate::apply::{self, ApplyOutcome, ApplyRequest, RecoverOptions, Recovered, SystemHost};
use crate::check::{self, Outcome, Policy};
use crate::fetch::{FetchError, Fetcher};
use crate::install::{self, InstallError};
use crate::journal::{Journal, Phase};
use crate::layout::InstallRoot;
use crate::manifest::{current_target, manifest_url, signature_url};
use crate::release::{ReleaseFile, ReleaseInfo, build_manifest};
use crate::staged;
use crate::trust::{KeyError, TrustedKey};
use crate::{
    MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES, StageOutcome, StageRequest, UpdateError,
    fetch_and_stage,
};

/// Where a program's releases come from, and what they must be signed with.
#[derive(Debug)]
pub struct Releases {
    pub key: Result<TrustedKey, KeyError>,
    pub fetcher: Fetcher,
    /// The manifest, unless `--manifest-url` names another; `None` for the
    /// channel's on GitHub Releases.
    pub manifest_url: Option<String>,
}

impl Releases {
    /// The published releases, over HTTPS, signed with the key this build
    /// was given ([`crate::trust::PUBLIC_KEY_ENV`]); without one, none.
    pub fn of_this_build() -> Self {
        Self {
            key: TrustedKey::from_build(),
            fetcher: Fetcher::new(),
            manifest_url: None,
        }
    }

    fn key(&self) -> Result<&TrustedKey, KeyError> {
        self.key.as_ref().map_err(Clone::clone)
    }

    fn manifest_url(&self, source: &Source) -> String {
        source
            .manifest_url
            .clone()
            .or_else(|| self.manifest_url.clone())
            .unwrap_or_else(|| manifest_url(&source.channel))
    }
}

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
        #[command(flatten)]
        json: Json,
    },
    /// Verify the release manifest and report what it offers.
    Check {
        #[command(flatten)]
        root: RootArg,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        json: Json,
    },
    /// Download, verify and unpack a newer version.
    Stage {
        #[command(flatten)]
        root: RootArg,
        #[command(flatten)]
        source: Source,
        #[command(flatten)]
        json: Json,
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

/// `--json`, for `oneiricd`.
#[derive(Debug, Clone, Copy, Args)]
struct Json {
    /// Answer with one line of JSON on stdout, a failure too.
    #[arg(long = "json")]
    on: bool,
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
    /// Write here, as JSON, that the update is recorded (the running daemon
    /// may exit now), or why it did not start.
    #[arg(long, value_name = "FILE", value_parser = absolute)]
    report: Option<PathBuf>,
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

/// Run the command line this process was started with.
pub fn main(releases: Releases) -> ExitCode {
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
    match run(cli, &releases) {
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

fn run(cli: Cli, releases: &Releases) -> anyhow::Result<ExitCode> {
    let Some(command) = cli.command else {
        Cli::command().print_help()?;
        return Ok(ExitCode::SUCCESS);
    };
    match command {
        Command::Status { root, json } if json.on => {
            print_json(&status_report(&root.root()?, releases.key.is_ok())?)
        }
        Command::Status { root, .. } => status(&root.root()?),
        Command::Check { root, source, json } => report(
            root.root().and_then(|root| check(&root, &source, releases)),
            json,
        ),
        Command::Stage { root, source, json } => report(
            root.root().and_then(|root| stage(&root, &source, releases)),
            json,
        ),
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
    if let Some(record) = crate::journal::pending(root)? {
        println!("pending update: {}", serde_json::to_string(&record)?);
    }
    if let Some(record) = crate::journal::last_update(root)? {
        println!("last update: {}", serde_json::to_string(&record)?);
    }
    Ok(ExitCode::SUCCESS)
}

/// The install as the daemon asks about it. An update whose last phase is
/// recorded has ended, though its updater may still be tidying up.
fn status_report(root: &InstallRoot, has_key: bool) -> anyhow::Result<UpdaterStatus> {
    let current = root.read_pointer()?.map(|pointer| pointer.current);
    let (ended, pending) = match crate::journal::pending(root)? {
        Some(record) if record.phase.is_final() => (Some(record), None),
        pending => (crate::journal::last_update(root)?, pending),
    };
    Ok(UpdaterStatus {
        has_key,
        staged: current
            .as_ref()
            .and_then(|current| staged::newer_than(root, current))
            .map(|version| version.to_string()),
        current: current.map(|version| version.to_string()),
        pending: pending.map(|record| record.to.to_string()),
        last: ended.map(|record| EndedUpdate {
            from: record.from.to_string(),
            to: record.to.to_string(),
            failure: match record.phase {
                Phase::RolledBack { reason }
                | Phase::Aborted { reason }
                | Phase::Abandoned { reason } => Some(reason),
                _ => None,
            },
        }),
    })
}

fn print_json(answer: &impl serde::Serialize) -> anyhow::Result<ExitCode> {
    println!("{}", serde_json::to_string(answer)?);
    Ok(ExitCode::SUCCESS)
}

/// What `check` and `stage` found, with what only words say of it.
struct Found {
    report: ReleaseReport,
    current: Version,
    /// The release's file, for people.
    file: Option<String>,
}

/// Why a check or a download failed, in the words the app shows: a server
/// that did not answer by its name, not by the whole address asked.
fn for_people(err: &anyhow::Error) -> String {
    let fetch = match err.downcast_ref::<UpdateError>() {
        Some(UpdateError::Fetch(fetch)) => Some(fetch),
        _ => err.downcast_ref::<FetchError>(),
    };
    let Some(FetchError::Http { url, source }) = fetch else {
        return format!("{err:#}");
    };
    let server = url
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next())
        .unwrap_or(url);
    match source {
        ureq::Error::StatusCode(status) => {
            format!("the server {server} answered with status {status}")
        }
        source => format!("could not reach {server} ({source})"),
    }
}

/// Say what `check` or `stage` found, in words or as JSON. A failure said
/// as JSON is in the answer; it exits 1 either way.
fn report(found: anyhow::Result<Found>, json: Json) -> anyhow::Result<ExitCode> {
    if json.on {
        return match found {
            Ok(found) => print_json(&found.report),
            Err(err) => {
                let code = ExitCode::from(error_code(&err));
                let reason = for_people(&err);
                print_json(&ReleaseReport::Failed { reason }).map(|_| code)
            }
        };
    }
    let Found {
        report,
        current,
        file,
    } = found?;
    match report {
        ReleaseReport::UpToDate => println!("up to date ({current})"),
        ReleaseReport::NotInRollout { version } => {
            println!("{version} is out, but not offered to this install yet")
        }
        ReleaseReport::Available { version } => {
            println!("update available: {current} -> {version}")
        }
        ReleaseReport::Staged { version } => println!("staged {version}"),
        ReleaseReport::Failed { reason } => anyhow::bail!(reason),
    }
    if let Some(file) = file {
        println!("file: {file}");
    }
    Ok(ExitCode::SUCCESS)
}

fn check(root: &InstallRoot, source: &Source, releases: &Releases) -> anyhow::Result<Found> {
    let key = releases.key()?;
    let url = releases.manifest_url(source);
    let fetcher = &releases.fetcher;
    let manifest = fetcher.get_small(&url, MAX_MANIFEST_BYTES)?;
    let signature = fetcher.get_small(&signature_url(&url), MAX_SIGNATURE_BYTES)?;
    let signature = String::from_utf8(signature).context("signature is not UTF-8")?;
    let current = current_version(root)?;
    let install_id = root.install_id()?;
    let outcome = check::check(
        &manifest,
        &signature,
        key,
        &Policy {
            channel: &source.channel,
            current: &current,
            target: &current_target(),
            install_id: &install_id,
            now: SystemTime::now(),
        },
    )?;
    let mut offered = None;
    let report = match outcome {
        Outcome::UpToDate => ReleaseReport::UpToDate,
        Outcome::NotInRollout { version } => ReleaseReport::NotInRollout {
            version: version.to_string(),
        },
        Outcome::Available { manifest, file } => {
            offered = Some(format!("{} ({} bytes)", file.url, file.size));
            ReleaseReport::Available {
                version: manifest.version.to_string(),
            }
        }
    };
    Ok(Found {
        report,
        current,
        file: offered,
    })
}

fn stage(root: &InstallRoot, source: &Source, releases: &Releases) -> anyhow::Result<Found> {
    let key = releases.key()?;
    let url = releases.manifest_url(source);
    let current = current_version(root)?;
    let outcome = fetch_and_stage(
        &releases.fetcher,
        key,
        root,
        &StageRequest {
            manifest_url: &url,
            channel: &source.channel,
            current: &current,
            target: &current_target(),
            now: SystemTime::now(),
        },
    )?;
    let report = match outcome {
        StageOutcome::UpToDate => ReleaseReport::UpToDate,
        StageOutcome::NotInRollout { version } => ReleaseReport::NotInRollout {
            version: version.to_string(),
        },
        StageOutcome::Staged { version } => ReleaseReport::Staged {
            version: version.to_string(),
        },
    };
    Ok(Found {
        report,
        current,
        file: None,
    })
}

/// Apply, and tell the daemon that waits for `--report` when nothing came
/// of it (`apply` itself tells it when the update is recorded).
fn apply_cmd(args: ApplyArgs) -> anyhow::Result<ExitCode> {
    let report = args.report.clone();
    let applied = apply_staged(args);
    let refused = match &applied {
        Err(err) => Some(format!("{err:#}")),
        Ok(Applied { aborted, .. }) => aborted.clone(),
    };
    // One given up after it was recorded: the daemon that has read so took
    // the report away, and may have gone.
    let read_already = applied.is_ok() && report.as_ref().is_some_and(|path| !path.exists());
    if let (Some(report), Some(reason), false) = (report, refused, read_already) {
        // What became of the update is recorded either way.
        let _ = ApplyReport::Refused { reason }.write(&report);
    }
    applied.map(|applied| applied.code)
}

struct Applied {
    code: ExitCode,
    /// Why the update was given up with nothing changed, if it was.
    aborted: Option<String>,
}

impl From<ExitCode> for Applied {
    fn from(code: ExitCode) -> Self {
        Self {
            code,
            aborted: None,
        }
    }
}

fn apply_staged(args: ApplyArgs) -> anyhow::Result<Applied> {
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
        report: args.report,
    };
    match apply::apply(&root, &mut SystemHost, &request)? {
        ApplyOutcome::Committed { daemon_pid } => {
            println!(
                "updated to {} (daemon pid {daemon_pid}); update id {}",
                request.to, request.update_id
            );
            Ok(ExitCode::SUCCESS.into())
        }
        ApplyOutcome::RolledBack {
            reason,
            restarted_pid,
        } => {
            eprintln!("update to {} rolled back: {reason}", request.to);
            if let Some(pid) = restarted_pid {
                eprintln!("previous version restarted (pid {pid})");
            }
            Ok(ExitCode::from(2).into())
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
            Ok(Applied {
                code: ExitCode::from(3),
                aborted: Some(reason),
            })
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
            Ok(ExitCode::from(8).into())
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
    use oneiric_install::updater::{ApplyLaunch, Ask};

    use super::*;

    #[test]
    fn the_command_line_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    /// The daemon builds these from [`oneiric_install::updater`]; this
    /// command line must take exactly them.
    #[test]
    fn the_command_line_takes_what_the_daemon_runs() {
        let root = std::path::absolute("root").unwrap();
        let parse = |args: Vec<std::ffi::OsString>| {
            let args = std::iter::once("oneiric-updater".into()).chain(args);
            Cli::try_parse_from(args).unwrap().command.unwrap()
        };
        for ask in [Ask::Status, Ask::Check, Ask::Stage] {
            let (root_arg, json) = match parse(ask.to_args(&root)) {
                Command::Status { root, json } if ask == Ask::Status => (root, json),
                Command::Check { root, json, .. } if ask == Ask::Check => (root, json),
                Command::Stage { root, json, .. } if ask == Ask::Stage => (root, json),
                other => panic!("{ask:?} parsed as {other:?}"),
            };
            assert_eq!(root_arg.path.as_ref(), Some(&root));
            assert!(json.on);
        }
        let state = std::path::absolute("state").unwrap();
        for secs in [None, Some(5)] {
            let args = oneiric_install::updater::recover_args(&root, &state, secs);
            let Command::Recover {
                state_dir,
                trial_timeout,
                abandon: false,
                ..
            } = parse(args)
            else {
                panic!("not a recover");
            };
            assert_eq!(state_dir.as_ref(), Some(&state));
            assert_eq!(trial_timeout, secs.map(Duration::from_secs));
        }
        let launch = ApplyLaunch {
            root,
            to: "0.2.0".into(),
            state_dir: state,
            config_dir: std::path::absolute("config").unwrap(),
            listen: "127.0.0.1:1".into(),
            wait_pid: 7,
            report: std::path::absolute("report.json").unwrap(),
        };
        let Command::Apply(args) = parse(launch.to_args()) else {
            panic!("not an apply");
        };
        assert_eq!(args.root.path, Some(launch.root));
        assert_eq!(args.to, Version::new(0, 2, 0));
        assert_eq!(args.state_dir, launch.state_dir);
        assert_eq!(args.config_dir, Some(launch.config_dir));
        assert_eq!(args.listen, Some(launch.listen));
        assert_eq!(args.wait_pid, Some(7));
        assert_eq!(args.report, Some(launch.report));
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
    fn a_server_that_does_not_answer_is_named_without_the_address_asked() {
        let failed = |source| FetchError::Http {
            url: "https://github.com/erykhad/oneiric/manifest-stable.json".into(),
            source,
        };
        let missing = failed(ureq::Error::StatusCode(404));
        assert_eq!(
            for_people(&anyhow::Error::from(missing)),
            "the server github.com answered with status 404"
        );
        let offline = UpdateError::from(failed(ureq::Error::HostNotFound));
        let said = for_people(&anyhow::Error::from(offline));
        assert!(said.starts_with("could not reach github.com ("), "{said}");
        assert_eq!(for_people(&anyhow::anyhow!("other")), "other");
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
