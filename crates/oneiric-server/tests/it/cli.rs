//! `oneiricd`'s command line: the real binary.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::Path;

use oneiric_process::{Finished, Spawn};

const DAEMON: &str = env!("CARGO_BIN_EXE_oneiricd");

/// Run the daemon in `dir`, whose default development state (`.dev`) is
/// fenced: should a bad command line ever be accepted and fall back to the
/// default state, the daemon still exits at once instead of serving.
fn daemon_in(dir: &Path, args: &[&str]) -> Finished {
    let dev = dir.join(".dev");
    std::fs::create_dir_all(&dev).unwrap();
    std::fs::write(dev.join("state.sqlite.updating"), "guard").unwrap();
    Spawn::background(DAEMON)
        .args(args.iter().copied())
        .current_dir(dir)
        .run()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn an_unknown_option_stops_the_daemon_before_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let run = daemon_in(
        dir.path(),
        &["--listen", "127.0.0.1:0", "--state-dri", "elsewhere"],
    );
    assert_eq!(run.code, Some(1));
    let stderr = text(&run.stderr);
    assert!(stderr.contains("--state-dri"), "{stderr}");
    assert!(!stderr.contains("fenced"), "the daemon started: {stderr}");
}

#[test]
fn trial_options_need_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let state = state.to_str().unwrap();
    for extra in [
        &["--trial-dir", "trial"][..],
        &["--update-id", "u1"],
        &["--run", "r1"],
        &["--trial-dir", "trial", "--update-id", "u1"],
        &["--trial-commit-timeout-secs", "5"],
    ] {
        let args = [
            &["--listen", "127.0.0.1:0", "--state-dir", state][..],
            extra,
        ]
        .concat();
        let run = daemon_in(dir.path(), &args);
        assert_eq!(run.code, Some(1), "{extra:?}");
        let stderr = text(&run.stderr);
        assert!(stderr.contains("required"), "{extra:?}: {stderr}");
        assert!(!Path::new(state).exists(), "{extra:?}: the daemon started");
    }
}

#[test]
fn a_malformed_listen_address_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let run = daemon_in(dir.path(), &["--listen", "localhost"]);
    assert_eq!(run.code, Some(1));
    assert!(
        text(&run.stderr).contains("localhost"),
        "{}",
        text(&run.stderr)
    );
}

#[test]
fn help_lists_every_option() {
    let dir = tempfile::tempdir().unwrap();
    let run = daemon_in(dir.path(), &["--help"]);
    assert!(run.success(), "{}", text(&run.stderr));
    let stdout = text(&run.stdout);
    for option in [
        "--listen",
        "--state-dir",
        "--config-dir",
        "--log-file",
        "--trial-dir",
        "--update-id",
        "--run",
        "--trial-commit-timeout-secs",
    ] {
        assert!(stdout.contains(option), "lacks {option}: {stdout}");
    }
}
