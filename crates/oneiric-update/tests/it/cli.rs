//! The real `oneiric-updater` and `oneiric-launcher` binaries.

// Test helpers outside #[test] fns may panic on setup failure.
#![allow(clippy::unwrap_used)]

use oneiric_install::custody::Fencing as _;
use std::path::Path;
use std::time::{Duration, Instant};

use oneiric_install::updater::{
    ApplyReport, Ask, EndedUpdate, ReleaseReport, UpdaterStatus, answer,
};
use oneiric_process::{Finished, Spawn};
use oneiric_update::journal::{self, Phase, Snapshot, UpdateRecord};
use oneiric_update::layout::{APP, InstallRoot, LAUNCHER, REQUIRED_PROGRAMS, exe};
use oneiric_update::manifest::Manifest;
use semver::Version;

const UPDATER_BIN: &str = env!("CARGO_BIN_EXE_oneiric-updater");
const LAUNCHER_BIN: &str = env!("CARGO_BIN_EXE_oneiric-launcher");

fn updater(args: &[&str]) -> Finished {
    Spawn::background(UPDATER_BIN).args(args).run().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn install(root: &InstallRoot, version: &str) {
    let dir = root.version_dir(&version.parse().unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    for name in REQUIRED_PROGRAMS {
        std::fs::write(dir.join(exe(name)), name).unwrap();
    }
}

#[test]
fn manifest_writes_sizes_and_hashes_for_each_file() {
    let dir = tempfile::tempdir().unwrap();
    let zip = dir.path().join("oneiric-0.2.0-windows-x86_64.zip");
    std::fs::write(&zip, b"hello").unwrap();
    let out = dir.path().join("manifest-stable.json");
    let run = updater(&[
        "manifest",
        "--channel",
        "stable",
        "--version",
        "0.2.0",
        "--min-upgrade-from",
        "0.1.0",
        "--base-url",
        "https://github.com/erykhad/oneiric/releases/download/v0.2.0",
        "--file",
        &format!("windows-x86_64={}", zip.display()),
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(run.success(), "{}", text(&run.stderr));
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(manifest.version, Version::new(0, 2, 0));
    assert_eq!(manifest.files[0].size, 5);
    assert_eq!(
        manifest.files[0].sha256,
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
}

#[test]
fn activate_points_at_an_installed_version_and_status_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path());
    install(&root, "0.1.0");
    let run = updater(&[
        "activate",
        "--root",
        root_arg(&root),
        "--version",
        "0.1.0",
        "--state-dir",
        no_state(&dir),
    ]);
    assert!(run.success(), "{}", text(&run.stderr));
    assert_eq!(
        root.read_pointer().unwrap().unwrap().current,
        Version::new(0, 1, 0)
    );
    let status = updater(&["status", "--root", root_arg(&root)]);
    assert!(text(&status.stdout).contains("current: 0.1.0"));
}

#[test]
fn activating_a_missing_version_fails() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path());
    let run = updater(&[
        "activate",
        "--root",
        root_arg(&root),
        "--version",
        "9.9.9",
        "--state-dir",
        no_state(&dir),
    ]);
    assert_eq!(run.code, Some(1));
    assert!(
        text(&run.stderr).contains("missing"),
        "{}",
        text(&run.stderr)
    );
}

#[test]
fn a_build_without_a_public_key_refuses_to_check() {
    if option_env!("ONEIRIC_UPDATE_PUBLIC_KEY").is_some() {
        // This build has a key, so the refusal cannot happen here.
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let run = updater(&["check", "--root", dir.path().to_str().unwrap()]);
    assert_eq!(run.code, Some(1));
    assert!(
        text(&run.stderr).contains("ONEIRIC_UPDATE_PUBLIC_KEY"),
        "{}",
        text(&run.stderr)
    );
}

#[test]
fn unknown_commands_fail_with_usage() {
    let run = updater(&["frobnicate"]);
    assert_eq!(run.code, Some(1));
    // clap's usage line ("Usage: oneiric-updater [COMMAND]").
    assert!(
        text(&run.stderr).contains("Usage:"),
        "{}",
        text(&run.stderr)
    );
}

/// A state directory that does not exist, so a test never reaches the
/// per-user one the updater would otherwise default to.
fn no_state(dir: &tempfile::TempDir) -> &'static str {
    let path = dir.path().join("no-state");
    Box::leak(path.to_str().unwrap().to_owned().into_boxed_str())
}

fn root_arg(root: &InstallRoot) -> &str {
    root.path().to_str().unwrap()
}

fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The launcher starts the current version's `oneiric` with its own
/// arguments. A copy of `oneiric-updater` stands in for the app, and the
/// arguments make it write a file we can see.
#[test]
fn the_launcher_starts_the_current_version_with_its_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("root"));
    install(&root, "0.1.0");
    install(&root, "0.2.0");
    let v2: Version = "0.2.0".parse().unwrap();
    std::fs::copy(UPDATER_BIN, root.program(&v2, APP)).unwrap();
    root.activate(&"0.1.0".parse().unwrap()).unwrap();
    root.activate(&v2).unwrap();
    let launcher = root.path().join(exe(LAUNCHER));
    std::fs::copy(LAUNCHER_BIN, &launcher).unwrap();
    let zip = dir.path().join("a.zip");
    std::fs::write(&zip, b"x").unwrap();
    let marker = dir.path().join("launched.json");

    let run = Spawn::background(&launcher)
        .args([
            "manifest",
            "--channel",
            "stable",
            "--version",
            "1.0.0",
            "--min-upgrade-from",
            "1.0.0",
            "--base-url",
            "https://example.invalid",
            "--file",
            &format!("t={}", zip.display()),
            "--out",
            marker.to_str().unwrap(),
        ])
        .run()
        .unwrap();
    assert!(run.success());
    wait_for_file(&marker);
    assert!(!root.path().join("launcher-error.log").exists());
}

#[test]
fn the_launcher_logs_why_it_could_not_start() {
    let dir = tempfile::tempdir().unwrap();
    let launcher = dir.path().join(exe(LAUNCHER));
    std::fs::copy(LAUNCHER_BIN, &launcher).unwrap();
    let run = Spawn::background(&launcher).run().unwrap();
    assert_eq!(run.code, Some(1));
    let log = std::fs::read_to_string(dir.path().join("launcher-error.log")).unwrap();
    assert!(log.contains("no installed version"), "{log}");
}

/// Review finding 3: a relative `--state-dir` means the caller's working
/// directory, not the daemon's (its version directory).
#[test]
fn apply_resolves_a_relative_state_dir_against_the_callers_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("root"));
    install(&root, "0.1.0");
    install(&root, "0.2.0");
    root.activate(&"0.1.0".parse().unwrap()).unwrap();
    // The fake programs cannot start, so the update rolls back; what
    // matters is which database it recorded and touched.
    let run = Spawn::background(UPDATER_BIN)
        .args([
            "apply",
            "--root",
            root_arg(&root),
            "--to",
            "0.2.0",
            "--id",
            "rel",
            "--state-dir",
            "relative-state",
            "--exit-timeout-secs",
            "5",
        ])
        .current_dir(dir.path())
        .run()
        .unwrap();
    assert_eq!(run.code, Some(2), "{}", text(&run.stderr));
    let record = oneiric_update::journal::last_update(&root)
        .unwrap()
        .unwrap();
    assert_eq!(
        record.state_db,
        dir.path().join("relative-state").join("state.sqlite")
    );
}

/// Review finding 10: the installer's `activate` never goes back to an
/// older version.
#[test]
fn activate_refuses_an_older_version() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path());
    install(&root, "0.1.0");
    install(&root, "0.2.0");
    root.activate(&"0.2.0".parse().unwrap()).unwrap();
    let run = updater(&[
        "activate",
        "--root",
        root_arg(&root),
        "--version",
        "0.1.0",
        "--state-dir",
        no_state(&dir),
    ]);
    assert_eq!(run.code, Some(4), "{}", text(&run.stderr));
    assert_eq!(
        root.read_pointer().unwrap().unwrap().current,
        Version::new(0, 2, 0)
    );
}

/// Review finding 10: the installer's `activate` never switches the
/// pointer under a running daemon.
#[test]
fn activate_refuses_while_a_daemon_runs() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("root"));
    install(&root, "0.1.0");
    install(&root, "0.2.0");
    root.activate(&"0.1.0".parse().unwrap()).unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let _daemon =
        oneiric_install::custody::DbLock::try_acquire(&state.join("state.sqlite")).unwrap();
    let run = updater(&[
        "activate",
        "--root",
        root_arg(&root),
        "--version",
        "0.2.0",
        "--state-dir",
        state.to_str().unwrap(),
    ]);
    assert_eq!(run.code, Some(5), "{}", text(&run.stderr));
    assert_eq!(
        root.read_pointer().unwrap().unwrap().current,
        Version::new(0, 1, 0)
    );
    let check = updater(&[
        "preinstall",
        "--root",
        root_arg(&root),
        "--version",
        "0.2.0",
        "--state-dir",
        state.to_str().unwrap(),
    ]);
    assert_eq!(check.code, Some(5), "{}", text(&check.stderr));
}

/// Fence the state as run `run` of update `update` in `root` does.
fn fence(state: &Path, update: &str, run: &str, root: &InstallRoot) {
    std::fs::create_dir_all(state).unwrap();
    oneiric_install::custody::DbLock::try_acquire(&state.join("state.sqlite"))
        .unwrap()
        .raise(&oneiric_install::custody::UpdateFence {
            update_id: update.into(),
            run: run.into(),
            root: root.path().to_owned(),
        })
        .unwrap();
}

fn fence_of(state: &Path) -> Option<oneiric_install::custody::Fence> {
    oneiric_install::custody::read_fence(&state.join("state.sqlite")).unwrap()
}

/// Re-review finding 2: a fence no update owns kept the daemon out for
/// good, and `recover` said only "no update in progress".
#[test]
fn recover_clears_a_fence_no_update_owns() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("root"));
    install(&root, "0.1.0");
    root.activate(&Version::new(0, 1, 0)).unwrap();
    let state = dir.path().join("state");
    fence(&state, "u-crashed", "r-crashed", &root);

    let run = updater(&[
        "recover",
        "--root",
        root_arg(&root),
        "--state-dir",
        state.to_str().unwrap(),
    ]);

    assert!(run.success(), "{}", text(&run.stderr));
    assert!(
        text(&run.stdout).contains("u-crashed"),
        "{}",
        text(&run.stdout)
    );
    assert_eq!(fence_of(&state), None);
}

#[test]
fn activate_clears_a_fence_no_update_owns() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("root"));
    install(&root, "0.1.0");
    let state = dir.path().join("state");
    fence(&state, "u-crashed", "r-crashed", &root);

    let run = updater(&[
        "activate",
        "--root",
        root_arg(&root),
        "--version",
        "0.1.0",
        "--state-dir",
        state.to_str().unwrap(),
    ]);

    assert!(run.success(), "{}", text(&run.stderr));
    assert_eq!(fence_of(&state), None);
}

/// Re-review finding 11: an update whose snapshot is gone can be given up
/// on purpose, keeping the database.
#[test]
fn recover_abandon_gives_up_an_update_whose_snapshot_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("root"));
    install(&root, "0.1.0");
    install(&root, "0.2.0");
    root.activate(&Version::new(0, 1, 0)).unwrap();
    let state = dir.path().join("state");
    fence(&state, "u1", "r1", &root);
    let db = state.join("state.sqlite");
    let record = UpdateRecord {
        id: "u1".into(),
        from: Version::new(0, 1, 0),
        from_previous: None,
        to: Version::new(0, 2, 0),
        state_db: db,
        snapshot: Snapshot::Taken {
            path: root.updates_dir().join("snapshots").join("u1.sqlite"),
        },
        phase: Phase::Trial { pid: 7 },
        run: "r1".into(),
    };
    journal::testing::leave_pending(&root, &record).unwrap();
    let recover = |extra: &[&str]| {
        let mut args = vec![
            "recover",
            "--root",
            root_arg(&root),
            "--state-dir",
            state.to_str().unwrap(),
            "--trial-timeout-secs",
            "1",
        ];
        args.extend_from_slice(extra);
        updater(&args)
    };

    let stuck = recover(&[]);
    assert!(!stuck.success());
    assert!(
        text(&stuck.stderr).contains("--abandon"),
        "{}",
        text(&stuck.stderr)
    );

    let run = recover(&["--abandon"]);
    assert!(run.success(), "{}", text(&run.stderr));
    assert!(
        text(&run.stdout).contains("abandoned"),
        "{}",
        text(&run.stdout)
    );
    assert_eq!(fence_of(&state), None);
    assert!(!root.updates_dir().join("pending.json").exists());
}

/// A misspelled option is an error, not silently ignored: `recover` with
/// `--state-dri` must not fall back to the default state directory.
#[test]
fn an_unknown_option_is_an_error_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("root"));
    install(&root, "0.1.0");
    root.activate(&"0.1.0".parse().unwrap()).unwrap();
    let state = dir.path().join("state");
    let run = updater(&[
        "recover",
        "--root",
        root_arg(&root),
        "--state-dri",
        state.to_str().unwrap(),
    ]);
    assert_eq!(run.code, Some(1), "{}", text(&run.stderr));
    let stderr = text(&run.stderr);
    assert!(stderr.contains("--state-dri"), "{stderr}");
    assert!(
        stderr.contains("--state-dir"),
        "suggests the right one: {stderr}"
    );
    assert!(!root.updates_dir().exists(), "recover ran");
}

#[test]
fn a_missing_or_malformed_required_option_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let state = dir.path().join("state");
    let base = [
        "apply",
        "--root",
        root.to_str().unwrap(),
        "--state-dir",
        state.to_str().unwrap(),
    ];
    let missing = updater(&base);
    assert_eq!(missing.code, Some(1), "{}", text(&missing.stderr));
    assert!(
        text(&missing.stderr).contains("--to"),
        "{}",
        text(&missing.stderr)
    );

    let malformed = updater(&[&base[..], &["--to", "next"]].concat());
    assert_eq!(malformed.code, Some(1), "{}", text(&malformed.stderr));
    assert!(
        text(&malformed.stderr).contains("next"),
        "{}",
        text(&malformed.stderr)
    );

    let bad_secs =
        updater(&[&base[..], &["--to", "0.2.0", "--exit-timeout-secs", "soon"]].concat());
    assert_eq!(bad_secs.code, Some(1), "{}", text(&bad_secs.stderr));
    assert!(!root.exists(), "apply ran");
}

#[test]
fn help_lists_the_commands_their_options_and_the_exit_codes() {
    for args in [&["help"][..], &["--help"], &[]] {
        let run = updater(args);
        assert!(run.success(), "{args:?}: {}", text(&run.stderr));
        let stdout = text(&run.stdout);
        for word in [
            "apply",
            "recover",
            "activate",
            "preinstall",
            "manifest",
            "Exit codes",
        ] {
            assert!(stdout.contains(word), "{args:?} lacks {word}: {stdout}");
        }
    }
    let run = updater(&["recover", "--help"]);
    assert!(run.success(), "{}", text(&run.stderr));
    let stdout = text(&run.stdout);
    for option in ["--root", "--state-dir", "--trial-timeout-secs", "--abandon"] {
        assert!(stdout.contains(option), "lacks {option}: {stdout}");
    }
}

/// Run what the daemon runs, and read its answer.
fn ask<T: serde::de::DeserializeOwned>(ask: Ask, root: &InstallRoot) -> T {
    let run = Spawn::background(UPDATER_BIN)
        .args(ask.to_args(root.path()))
        .run()
        .unwrap();
    answer(&text(&run.stdout)).unwrap_or_else(|| panic!("{ask:?} answered {run:?}"))
}

#[test]
fn the_daemon_is_told_how_the_install_stands() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("root"));
    install(&root, "0.1.0");
    let status: UpdaterStatus = ask(Ask::Status, &root);
    assert_eq!((status.current, status.staged), (None, None));

    root.activate(&Version::new(0, 1, 0)).unwrap();
    install(&root, "0.2.0");
    let record = |phase| UpdateRecord {
        id: "u1".into(),
        from: Version::new(0, 1, 0),
        from_previous: None,
        to: Version::new(0, 2, 0),
        state_db: dir.path().join("state.sqlite"),
        snapshot: Snapshot::NotTaken,
        phase,
        run: "r1".into(),
    };
    journal::testing::leave_pending(&root, &record(Phase::WaitingForOldDaemon)).unwrap();
    std::fs::write(
        root.updates_dir().join("staged.json"),
        br#"{"version":"0.2.0","sha256":"00"}"#,
    )
    .unwrap();
    let status: UpdaterStatus = ask(Ask::Status, &root);
    assert_eq!(status.current.as_deref(), Some("0.1.0"));
    assert_eq!(status.staged.as_deref(), Some("0.2.0"));
    assert_eq!(status.pending.as_deref(), Some("0.2.0"));
    assert_eq!(status.last, None);

    // Its last phase is recorded: it has ended, though it is not cleared
    // yet. (The daemon a rollback starts asks just then.)
    let rolled_back = Phase::RolledBack {
        reason: "the trial failed".into(),
    };
    journal::testing::leave_pending(&root, &record(rolled_back)).unwrap();
    let status: UpdaterStatus = ask(Ask::Status, &root);
    assert_eq!(status.pending, None);
    assert_eq!(
        status.last,
        Some(EndedUpdate {
            from: "0.1.0".into(),
            to: "0.2.0".into(),
            failure: Some("the trial failed".into()),
        })
    );
}

/// A failure is an answer too, not only words on stderr.
#[test]
fn a_check_and_a_stage_that_fail_answer_why() {
    if option_env!("ONEIRIC_UPDATE_PUBLIC_KEY").is_some() {
        // This build has a key and would ask GitHub.
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path());
    let status: UpdaterStatus = ask(Ask::Status, &root);
    assert!(!status.has_key);
    for what in [Ask::Check, Ask::Stage] {
        let ReleaseReport::Failed { reason } = ask(what, &root) else {
            panic!("{what:?} without a key did not fail");
        };
        assert!(reason.contains("ONEIRIC_UPDATE_PUBLIC_KEY"), "{reason}");
    }
}

/// The daemon keeps running on this answer, so a refusal must reach it.
#[test]
fn an_apply_that_is_refused_reports_why() {
    let dir = tempfile::tempdir().unwrap();
    let root = InstallRoot::new(dir.path().join("root"));
    install(&root, "0.1.0");
    root.activate(&Version::new(0, 1, 0)).unwrap();
    let launch = oneiric_install::updater::ApplyLaunch {
        root: root.path().to_owned(),
        to: "0.2.0".into(),
        state_dir: dir.path().join("state"),
        config_dir: dir.path().join("config"),
        listen: "127.0.0.1:1".into(),
        wait_pid: std::process::id(),
        report: dir.path().join("report.json"),
    };
    let run = Spawn::background(UPDATER_BIN)
        .args(launch.to_args())
        .run()
        .unwrap();
    assert_eq!(run.code, Some(1), "{}", text(&run.stderr));
    let Some(ApplyReport::Refused { reason }) = ApplyReport::read(&launch.report) else {
        panic!("no refusal reported");
    };
    assert!(reason.contains("0.2.0"), "{reason}");
}
