//! Where log records go: ours (`tracing`) and GPUI's and other libraries'
//! (`log`, bridged by `tracing-subscriber`), including errors reported by
//! `detach_and_log_err`.
//!
//! `RUST_LOG` filters them (env-filter syntax, e.g. `RUST_LOG=debug` or
//! `RUST_LOG=info,oneiric=debug`); without it the binary's default applies
//! ([`DEFAULT_FILTER`] for `oneiric`).
//!
//! - Debug builds (`just app`, `just dev`) log to stderr.
//! - Release builds have no console on Windows, so they log to a file in the
//!   user's log directory ([`log_file`]); the previous run's log is kept
//!   next to it as `oneiric.old.log`. If the file cannot be opened, records
//!   go to stderr.

use std::fs::File;
use std::io::IsTerminal as _;
use std::path::PathBuf;
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::writer::BoxMakeWriter;

/// What is logged unless `RUST_LOG` says otherwise.
pub const DEFAULT_FILTER: &str = "info";

/// Install the global logger (see the module docs), filtering with
/// `RUST_LOG` or else `default_filter`. Call once, before anything logs;
/// later calls change nothing.
pub fn init(default_filter: &str) {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));
    let file = if cfg!(debug_assertions) {
        None
    } else {
        log_file().and_then(|path| open_log(&path).ok())
    };
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    let _ = match file {
        Some(file) => builder
            .with_ansi(false)
            .with_writer(BoxMakeWriter::new(Mutex::new(file)))
            .try_init(),
        None => builder
            .with_ansi(std::io::stderr().is_terminal())
            .with_writer(std::io::stderr)
            .try_init(),
    };
}

/// The release build's log file: `%LOCALAPPDATA%\oneiric\logs\oneiric.log`
/// on Windows, `~/Library/Logs/oneiric/oneiric.log` on macOS, and
/// `$XDG_STATE_HOME/oneiric/oneiric.log` (default `~/.local/state`)
/// elsewhere. `None` if the environment does not say where that is.
pub fn log_file() -> Option<PathBuf> {
    let env = |name| std::env::var_os(name).map(PathBuf::from);
    let dir = if cfg!(windows) {
        env("LOCALAPPDATA")?.join("oneiric").join("logs")
    } else if cfg!(target_os = "macos") {
        env("HOME")?.join("Library/Logs/oneiric")
    } else {
        env("XDG_STATE_HOME")
            .or_else(|| env("HOME").map(|home| home.join(".local/state")))?
            .join("oneiric")
    };
    Some(dir.join("oneiric.log"))
}

/// Start a fresh log at `path`, keeping the previous one as `*.old.log`.
fn open_log(path: &std::path::Path) -> std::io::Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Missing on the first run; nothing to keep then.
    let _ = std::fs::rename(path, path.with_extension("old.log"));
    File::create(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_run_starts_a_fresh_log_and_keeps_the_previous_one() {
        let dir = std::env::temp_dir().join(format!("oneiric-logging-{}", std::process::id()));
        let path = dir.join("oneiric.log");
        let _ = std::fs::remove_dir_all(&dir);

        std::io::Write::write_all(&mut open_log(&path).unwrap(), b"first run").unwrap();
        std::io::Write::write_all(&mut open_log(&path).unwrap(), b"second run").unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second run");
        let old = std::fs::read_to_string(dir.join("oneiric.old.log")).unwrap();
        assert_eq!(old, "first run");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
