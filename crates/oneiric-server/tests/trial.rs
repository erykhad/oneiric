//! `oneiricd --trial-dir`: the real binary as an update trial.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use oneiric_install::{COMMIT_FILE, READY_FILE, Ready};
use oneiric_process::{Output, Spawn};

const DAEMON: &str = env!("CARGO_BIN_EXE_oneiricd");

fn wait_for(path: &Path, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while !path.exists() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    true
}

/// Send a plain HTTP request; `Some(status line)` if anything answers.
fn probe(addr: &str, wait: Duration) -> Option<String> {
    let mut stream = TcpStream::connect(addr).ok()?;
    stream.set_read_timeout(Some(wait)).ok()?;
    stream
        .write_all(b"GET /nothing HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut buf = [0u8; 64];
    let n = stream.read(&mut buf).ok()?;
    (n > 0).then(|| {
        String::from_utf8_lossy(&buf[..n])
            .lines()
            .next()
            .unwrap_or("")
            .to_owned()
    })
}

fn start_trial(dir: &Path, extra: &[&str]) -> (oneiric_process::Child, PathBuf) {
    let trial = dir.join("trial");
    std::fs::create_dir_all(&trial).unwrap();
    let child = Spawn::background(DAEMON)
        .args(["--state-dir", dir.join("state").to_str().unwrap()])
        .args(["--listen", "127.0.0.1:0"])
        .args(["--trial-dir", trial.to_str().unwrap()])
        .args(extra.iter().copied())
        .output(Output::AppendTo(dir.join("daemon.log")))
        .start()
        .unwrap();
    (child, trial)
}

#[test]
fn a_trial_reports_ready_and_serves_only_after_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (child, trial) = start_trial(dir.path(), &[]);
    assert!(wait_for(&trial.join(READY_FILE), Duration::from_secs(30)));
    let ready: Ready =
        serde_json::from_slice(&std::fs::read(trial.join(READY_FILE)).unwrap()).unwrap();
    assert_eq!(ready.pid, child.pid());
    // It has opened (and so migrated) the state.
    assert!(dir.path().join("state").join("state.sqlite").exists());

    // Bound, but holding at the gate: nobody is served yet.
    assert_eq!(probe(&ready.listen, Duration::from_millis(500)), None);

    std::fs::write(trial.join(COMMIT_FILE), b"u1").unwrap();
    let answer = probe(&ready.listen, Duration::from_secs(10));
    assert!(
        answer
            .as_deref()
            .is_some_and(|line| line.starts_with("HTTP/1.1")),
        "{answer:?}"
    );
    child.kill().unwrap();
}

#[test]
fn a_trial_that_is_never_committed_exits_on_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (mut child, trial) = start_trial(dir.path(), &["--trial-commit-timeout-secs", "1"]);
    assert!(wait_for(&trial.join(READY_FILE), Duration::from_secs(30)));
    let deadline = Instant::now() + Duration::from_secs(20);
    while !child.has_exited().unwrap() {
        assert!(Instant::now() < deadline, "trial did not give up");
        std::thread::sleep(Duration::from_millis(50));
    }
    let log = std::fs::read_to_string(dir.path().join("daemon.log")).unwrap();
    assert!(log.contains("not committed"), "{log}");
}

fn wait_until_exited(child: &mut oneiric_process::Child, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while !child.has_exited().unwrap() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

fn start_daemon(dir: &Path, log: &str) -> oneiric_process::Child {
    Spawn::background(DAEMON)
        .args(["--state-dir", dir.join("state").to_str().unwrap()])
        .args(["--listen", "127.0.0.1:0"])
        .output(Output::AppendTo(dir.join(log)))
        .start()
        .unwrap()
}

#[test]
fn a_second_daemon_on_the_same_state_exits_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let first = start_daemon(dir.path(), "first.log");
    // The first daemon takes the lock before it creates the database.
    let db = dir.path().join("state").join("state.sqlite");
    assert!(wait_for(&db, Duration::from_secs(60)));

    let mut second = start_daemon(dir.path(), "second.log");
    let exited = wait_until_exited(&mut second, Duration::from_secs(60));
    first.kill().unwrap();
    assert!(exited, "a second daemon ran on the same state");
    let log = std::fs::read_to_string(dir.path().join("second.log")).unwrap();
    assert!(log.contains("in use"), "{log}");
}

#[test]
fn a_fenced_state_refuses_a_normal_daemon_but_not_the_trial() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("state.sqlite.updating"), b"u1").unwrap();

    let mut normal = start_daemon(dir.path(), "normal.log");
    assert!(wait_until_exited(&mut normal, Duration::from_secs(60)));
    let log = std::fs::read_to_string(dir.path().join("normal.log")).unwrap();
    assert!(log.contains("update u1 is in progress"), "{log}");
    assert!(!state.join("state.sqlite").exists(), "it opened the state");

    let (trial, trial_dir) = start_trial(dir.path(), &[]);
    assert!(wait_for(
        &trial_dir.join(READY_FILE),
        Duration::from_secs(60)
    ));
    trial.kill().unwrap();
}

#[test]
fn the_log_file_option_writes_the_log_there() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("own.log");
    let (mut child, trial) = start_trial(
        dir.path(),
        &[
            "--trial-commit-timeout-secs",
            "1",
            "--log-file",
            log.to_str().unwrap(),
        ],
    );
    assert!(wait_for(&trial.join(READY_FILE), Duration::from_secs(60)));
    assert!(wait_until_exited(&mut child, Duration::from_secs(60)));
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("trial ready"), "{text}");
    assert!(text.contains("not committed"), "{text}");
}
