//! `oneiric-updater`: the out-of-process updater, and the release tool that
//! writes manifests. Run `oneiric-updater help` for usage.
//!
//! The daemon will drive this itself later; for now every step is a
//! subcommand so it can be run and tested on its own.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use anyhow::{Context, bail};
use oneiric_update::apply::{
    self, ApplyOutcome, ApplyRequest, RecoverOptions, Recovered, SystemHost,
};
use oneiric_update::check::{self, Outcome, Policy};
use oneiric_update::fetch::Fetcher;
use oneiric_update::install::{self, InstallError};
use oneiric_update::layout::InstallRoot;
use oneiric_update::manifest::{current_target, manifest_url, signature_url};
use oneiric_update::release::{ReleaseFile, ReleaseInfo, build_manifest};
use oneiric_update::trust::TrustedKey;
use oneiric_update::{
    MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES, StageOutcome, StageRequest, fetch_and_stage,
};
use semver::Version;

const USAGE: &str = "\
usage: oneiric-updater <command> [options]

Commands (all take --root <install root>; default: the root this exe is in,
else %LOCALAPPDATA%\\Programs\\oneiric). Relative paths are resolved against
the current directory.
  status                         show the pointer and update records
  check   [--channel stable] [--manifest-url URL]
                                 verify the release manifest, report what it offers
  stage   [--channel stable] [--manifest-url URL]
                                 download, verify and unpack a newer version
  apply   --to VERSION --state-dir DIR [--listen ADDR] [--wait-pid PID]
          [--id ID] [--exit-timeout-secs 60] [--ready-timeout-secs 60]
                                 switch to a staged version (trial, commit or roll back)
  recover [--state-dir DIR] [--trial-timeout-secs 900] [--abandon]
                                 finish an update an earlier run left in flight, or
                                 clear an update fence no update owns any more (DIR
                                 defaults to the installed daemon's). --abandon gives
                                 the pending update up without restoring its snapshot
                                 (for when the snapshot is gone): the database is kept
                                 as it is and the previous version made current again
  activate --version VERSION [--state-dir DIR]
                                 point at an installed version (used by the installer);
                                 refuses an older version, an update in flight, and a
                                 running daemon (DIR defaults to the installed daemon's)
  preinstall --version VERSION [--state-dir DIR]
                                 check, changing nothing, that activate would be allowed
  manifest --channel C --version V --min-upgrade-from V --base-url URL
           --file TARGET=PATH... --out FILE [--rollout 1.0] [--valid-days 90]
           [--notes-url URL]     write an unsigned release manifest (release workflow)

Exit codes: 0 ok, 1 error, 2 update rolled back, 3 update aborted,
4 refused: older than the installed version, 5 refused: oneiric is running,
6 refused: an update is in progress or another updater runs.
";

struct Args {
    command: String,
    values: HashMap<String, Vec<String>>,
    switches: Vec<String>,
}

/// Flags that take no value.
const SWITCHES: &[&str] = &["abandon"];

impl Args {
    fn parse() -> anyhow::Result<Self> {
        let mut raw = std::env::args().skip(1);
        let command = raw.next().unwrap_or_else(|| "help".into());
        let mut values: HashMap<String, Vec<String>> = HashMap::new();
        let mut switches = Vec::new();
        while let Some(flag) = raw.next() {
            let Some(name) = flag.strip_prefix("--") else {
                bail!("unexpected argument {flag:?}");
            };
            if SWITCHES.contains(&name) {
                switches.push(name.to_owned());
                continue;
            }
            let value = raw
                .next()
                .with_context(|| format!("--{name} needs a value"))?;
            values.entry(name.to_owned()).or_default().push(value);
        }
        Ok(Self {
            command,
            values,
            switches,
        })
    }

    fn switch(&self, name: &str) -> bool {
        self.switches.iter().any(|s| s == name)
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.values
            .get(name)
            .and_then(|v| v.last())
            .map(String::as_str)
    }

    fn require(&self, name: &str) -> anyhow::Result<&str> {
        self.get(name)
            .with_context(|| format!("{} needs --{name}", self.command))
    }

    fn all(&self, name: &str) -> &[String] {
        self.values.get(name).map_or(&[], Vec::as_slice)
    }

    fn parsed<T: std::str::FromStr>(&self, name: &str, default: T) -> anyhow::Result<T>
    where
        T::Err: std::fmt::Display,
    {
        match self.get(name) {
            None => Ok(default),
            Some(text) => text
                .parse()
                .map_err(|err| anyhow::anyhow!("--{name} {text:?}: {err}")),
        }
    }

    /// The value of `--name` as an absolute path: relative paths mean the
    /// caller's working directory, never a daemon's.
    fn path(&self, name: &str) -> anyhow::Result<Option<PathBuf>> {
        self.get(name)
            .map(|text| std::path::absolute(text).with_context(|| format!("--{name} {text:?}")))
            .transpose()
    }

    fn root(&self) -> anyhow::Result<InstallRoot> {
        if let Some(root) = self.path("root")? {
            return Ok(InstallRoot::new(root));
        }
        std::env::current_exe()
            .ok()
            .and_then(|exe| InstallRoot::of_exe(&exe))
            .or_else(InstallRoot::per_user_default)
            .context("cannot find the install root; pass --root")
    }

    fn channel(&self) -> &str {
        self.get("channel").unwrap_or("stable")
    }

    fn manifest_url(&self) -> String {
        self.get("manifest-url")
            .map_or_else(|| manifest_url(self.channel()), str::to_owned)
    }

    fn secs(&self, name: &str, default: u64) -> anyhow::Result<Duration> {
        self.parsed(name, default).map(Duration::from_secs)
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("oneiric-updater: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let args = Args::parse()?;
    match args.command.as_str() {
        "status" => status(&args),
        "check" => check_cmd(&args),
        "stage" => stage(&args),
        "apply" => apply_cmd(&args),
        "recover" => recover(&args),
        "activate" => activate(&args),
        "preinstall" => preinstall(&args),
        "manifest" => manifest(&args),
        "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        other => bail!("unknown command {other:?}\n\n{USAGE}"),
    }
}

/// The version updates are measured from: the installed one, or this build's.
fn current_version(root: &InstallRoot) -> anyhow::Result<Version> {
    match root.read_pointer()? {
        Some(pointer) => Ok(pointer.current),
        None => Ok(env!("CARGO_PKG_VERSION").parse()?),
    }
}

fn status(args: &Args) -> anyhow::Result<ExitCode> {
    let root = args.root()?;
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
    if let Some(record) = apply::pending(&root)? {
        println!("pending update: {}", serde_json::to_string(&record)?);
    }
    if let Some(record) = apply::last_update(&root)? {
        println!("last update: {}", serde_json::to_string(&record)?);
    }
    Ok(ExitCode::SUCCESS)
}

fn check_cmd(args: &Args) -> anyhow::Result<ExitCode> {
    let key = TrustedKey::from_build()?;
    let root = args.root()?;
    let url = args.manifest_url();
    let fetcher = Fetcher::new();
    let manifest = fetcher.get_small(&url, MAX_MANIFEST_BYTES)?;
    let signature = fetcher.get_small(&signature_url(&url), MAX_SIGNATURE_BYTES)?;
    let signature = String::from_utf8(signature).context("signature is not UTF-8")?;
    let current = current_version(&root)?;
    let install_id = root.install_id()?;
    let outcome = check::check(
        &manifest,
        &signature,
        &key,
        &Policy {
            channel: args.channel(),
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

fn stage(args: &Args) -> anyhow::Result<ExitCode> {
    let key = TrustedKey::from_build()?;
    let root = args.root()?;
    let url = args.manifest_url();
    let current = current_version(&root)?;
    let outcome = fetch_and_stage(
        &Fetcher::new(),
        &key,
        &root,
        &StageRequest {
            manifest_url: &url,
            channel: args.channel(),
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

fn apply_cmd(args: &Args) -> anyhow::Result<ExitCode> {
    let root = args.root()?;
    let to: Version = args.require("to")?.parse().context("--to")?;
    let request = ApplyRequest {
        update_id: args
            .get("id")
            .map_or_else(|| format!("{to}-{}", unix_secs()), str::to_owned),
        to,
        old_daemon_pid: args.get("wait-pid").map(str::parse).transpose()?,
        state_dir: {
            args.require("state-dir")?;
            args.path("state-dir")?.context("--state-dir")?
        },
        listen: args.get("listen").map(str::to_owned),
        exit_timeout: args.secs("exit-timeout-secs", 60)?,
        ready_timeout: args.secs("ready-timeout-secs", 60)?,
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
    }
}

fn recover(args: &Args) -> anyhow::Result<ExitCode> {
    let root = args.root()?;
    let options = RecoverOptions {
        // Comfortably longer than a trial can live: its own commit timeout
        // (120 s by default) only starts once it has migrated and is ready.
        trial_timeout: args.secs("trial-timeout-secs", 900)?,
        state_db: installed_state_db(args)?,
        abandon: args.switch("abandon"),
    };
    match apply::recover(&root, &mut SystemHost, &options)? {
        Recovered::Nothing => println!("no update in progress"),
        Recovered::ClearedFence { update_id } => {
            println!("no update in progress; cleared the fence update {update_id} left behind")
        }
        Recovered::Finished(record) => {
            println!("recovered: {}", serde_json::to_string(&record)?)
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The database of the daemon the installer must not disturb: `--state-dir`,
/// or the installed daemon's default.
fn installed_state_db(args: &Args) -> anyhow::Result<Option<PathBuf>> {
    let dir = match args.path("state-dir")? {
        Some(dir) => Some(dir),
        None => oneiric_install::per_user_state_dir(),
    };
    Ok(dir.map(|dir| dir.join("state.sqlite")))
}

/// Report an installer refusal with its own exit code.
fn refused(err: InstallError) -> anyhow::Result<ExitCode> {
    let code = match &err {
        InstallError::Downgrade { .. } => 4,
        InstallError::Running(_) => 5,
        InstallError::UpdateInFlight(_) | InstallError::Busy => 6,
        _ => return Err(err.into()),
    };
    eprintln!("oneiric-updater: {err}");
    Ok(ExitCode::from(code))
}

fn activate(args: &Args) -> anyhow::Result<ExitCode> {
    let root = args.root()?;
    let version: Version = args.require("version")?.parse().context("--version")?;
    let state_db = installed_state_db(args)?;
    let activated = match install::activate_installed(&root, &version, state_db.as_deref()) {
        Ok(done) => done,
        Err(err) => return refused(err),
    };
    if let Some(update) = activated.cleared_fence {
        println!("cleared the fence update {update} left on the state; no update owned it");
    }
    println!("current: {}", activated.pointer.current);
    for version in activated.removed {
        println!("removed: {version}");
    }
    Ok(ExitCode::SUCCESS)
}

fn preinstall(args: &Args) -> anyhow::Result<ExitCode> {
    let root = args.root()?;
    let version: Version = args.require("version")?.parse().context("--version")?;
    let state_db = installed_state_db(args)?;
    match install::preinstall_check(&root, &version, state_db.as_deref()) {
        Ok(stale) => {
            if let Some(update) = stale {
                println!(
                    "the state is fenced for update {update}, which no update owns any more; \
                     installing clears it"
                );
            }
            println!("ok to install {version}");
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => refused(err),
    }
}

fn manifest(args: &Args) -> anyhow::Result<ExitCode> {
    let mut files = Vec::new();
    for spec in args.all("file") {
        let (target, path) = spec
            .split_once('=')
            .with_context(|| format!("--file {spec:?} must be TARGET=PATH"))?;
        files.push(ReleaseFile {
            path: PathBuf::from(path),
            target: target.to_owned(),
        });
    }
    let info = ReleaseInfo {
        channel: args.require("channel")?.to_owned(),
        version: args.require("version")?.parse().context("--version")?,
        released_at: SystemTime::now(),
        valid_for: Duration::from_secs(args.parsed("valid-days", 90u64)? * 86_400),
        min_upgrade_from: args
            .require("min-upgrade-from")?
            .parse()
            .context("--min-upgrade-from")?,
        rollout: args.parsed("rollout", 1.0)?,
        notes_url: args.get("notes-url").map(str::to_owned),
        base_url: args.require("base-url")?.to_owned(),
    };
    let manifest = build_manifest(&info, &files)?;
    args.require("out")?;
    let out = args.path("out")?.context("--out")?;
    std::fs::write(&out, manifest.to_json())
        .with_context(|| format!("writing {}", out.display()))?;
    println!("wrote {}", out.display());
    Ok(ExitCode::SUCCESS)
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
