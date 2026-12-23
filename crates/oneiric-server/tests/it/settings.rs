//! `oneiricd` and its settings file: the real binary.

// Test helpers may panic on setup failure; clippy only exempts #[test] fns.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::time::{Duration, Instant};

use oneiric_process::{Child, Spawn};

const DAEMON: &str = env!("CARGO_BIN_EXE_oneiricd");

/// Run the daemon with `settings` (if any) in its config directory and
/// `RUST_LOG` as given, and return its log. Its default development state
/// (`.dev`) is fenced, so it reads its settings, starts logging and exits.
fn log_of(settings: Option<&str>, rust_log: Option<&str>) -> String {
    let dir = tempfile::tempdir().unwrap();
    let dev = dir.path().join(".dev");
    std::fs::create_dir_all(&dev).unwrap();
    std::fs::write(dev.join("state.sqlite.updating"), "guard").unwrap();
    let config = dir.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    if let Some(settings) = settings {
        std::fs::write(config.join("settings.json"), settings).unwrap();
    }
    let log = dir.path().join("d.log");
    let spawn = Spawn::background(DAEMON)
        .args([
            Path::new("--config-dir"),
            &config,
            Path::new("--log-file"),
            &log,
        ])
        .current_dir(dir.path());
    let spawn = match rust_log {
        Some(filter) => spawn.env("RUST_LOG", filter),
        None => spawn.env_remove("RUST_LOG"),
    };
    let run = spawn.run().unwrap();
    assert_eq!(run.code, Some(1), "the fenced daemon should exit: {run:?}");
    std::fs::read_to_string(log).unwrap()
}

#[test]
fn the_log_level_comes_from_the_settings_file() {
    let log = log_of(
        Some(
            r#"{
                // chasing a bug
                "log": { "level": "debug" },
            }"#,
        ),
        None,
    );
    assert!(log.contains("DEBUG"), "{log}");
    assert!(log.contains("settings loaded"), "{log}");
}

#[test]
fn without_a_settings_file_the_daemon_logs_at_info() {
    let log = log_of(None, None);
    assert!(!log.contains("DEBUG"), "{log}");
    assert!(log.contains("ERROR"), "the fence refusal is logged: {log}");
}

#[test]
fn rust_log_wins_over_the_settings_file() {
    let log = log_of(Some(r#"{ "log": { "level": "debug" } }"#), Some("info"));
    assert!(!log.contains("DEBUG"), "{log}");
}

#[test]
fn a_bad_setting_is_logged_and_the_daemon_carries_on() {
    let log = log_of(Some(r#"{ "log": { "level": "loud" } }"#), None);
    assert!(log.contains("WARN"), "{log}");
    assert!(log.contains("log.level"), "{log}");
    assert!(log.contains("fenced"), "the daemon went on to start: {log}");
}

/// A daemon that is killed when the test ends, even by a failed assertion.
struct Running(Option<Child>);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = self.0.take() {
            let _ = child.kill();
        }
    }
}

/// Wait until the log at `path` contains `text`, and return it.
fn wait_for_log(path: &Path, text: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let log = std::fs::read_to_string(path).unwrap_or_default();
        if log.contains(text) {
            return log;
        }
        assert!(Instant::now() < deadline, "no {text:?} in: {log}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_running_daemon_follows_changes_to_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let settings = config.join("settings.json");
    let log = dir.path().join("d.log");
    let _daemon = Running(Some(
        Spawn::background(DAEMON)
            .args([
                Path::new("--state-dir"),
                &dir.path().join("state"),
                Path::new("--config-dir"),
                &config,
                Path::new("--log-file"),
                &log,
                Path::new("--listen"),
                Path::new("127.0.0.1:0"),
            ])
            .env_remove("RUST_LOG")
            .start()
            .unwrap(),
    ));
    let started = wait_for_log(&log, "oneiricd listening");
    assert!(!started.contains("DEBUG"), "{started}");

    std::fs::write(&settings, r#"{ "log": { "level": "debug" } }"#).unwrap();
    wait_for_log(&log, "settings loaded");

    // A broken file is reported, and the daemon keeps logging at debug.
    std::fs::write(&settings, r#"{ "log": "#).unwrap();
    let broken = wait_for_log(&log, "WARN");
    assert!(broken.contains("line 1"), "{broken}");
}

#[test]
fn the_daemon_writes_the_schema_next_to_the_settings() {
    let dir = tempfile::tempdir().unwrap();
    let dev = dir.path().join(".dev");
    std::fs::create_dir_all(&dev).unwrap();
    std::fs::write(dev.join("state.sqlite.updating"), "guard").unwrap();
    let config = dir.path().join("config");
    let run = Spawn::background(DAEMON)
        .args([Path::new("--config-dir"), &config])
        .current_dir(dir.path())
        .env_remove("RUST_LOG")
        .run()
        .unwrap();
    assert_eq!(run.code, Some(1), "the fenced daemon should exit: {run:?}");
    let schema = std::fs::read_to_string(config.join("settings.schema.json")).unwrap();
    assert!(schema.contains("x-oneiric-scope"), "{schema}");
}
