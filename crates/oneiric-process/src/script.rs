//! A command line the user wrote (a worktree's setup script), run by the
//! platform's shell: `cmd.exe /d /s /c` on Windows, `/bin/sh -c`
//! elsewhere. Unlike every other process here, its text goes through a
//! shell on purpose: it is the user's own command, typed as they would in
//! a terminal.
//!
//! It runs in a [`ProcessTree`], so whatever it starts dies with it, with
//! no input, for at most a time limit, and until the caller cancels it.
//! What it prints, stdout and stderr together in the order they arrive,
//! is kept, only its end once it is long.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::Spawn;

/// How often a running script is checked for its end, the time limit and
/// cancellation.
const POLL: Duration = Duration::from_millis(50);

/// A command line to run in a folder.
#[derive(Debug, Clone)]
#[must_use = "a Script does nothing until `run` is called"]
pub struct Script {
    line: String,
    dir: PathBuf,
    env: Vec<(OsString, OsString)>,
    limit: Duration,
    keep: usize,
}

/// How a script ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptEnd {
    /// The shell exited with this code (`None`: ended by a signal).
    /// Anything it left running was stopped.
    Exited(Option<i32>),
    /// It ran past its time limit and was stopped.
    TimedOut,
    /// The caller cancelled it, and it was stopped.
    Cancelled,
    /// It started, but could no longer be waited for, or what it left
    /// running could not be stopped, for this reason.
    Lost(String),
}

/// What became of a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRun {
    pub end: ScriptEnd,
    /// The end of what it printed, at most the bytes asked for (fewer
    /// where that would split a character), stdout and stderr together.
    pub output: String,
}

impl ScriptRun {
    /// Whether the shell exited with code 0.
    pub fn success(&self) -> bool {
        self.end == ScriptEnd::Exited(Some(0))
    }
}

impl Script {
    /// `line`, run in `dir`, for at most 15 minutes, keeping the last
    /// 16 KiB of what it prints.
    pub fn new(line: impl Into<String>, dir: impl Into<PathBuf>) -> Self {
        Self {
            line: line.into(),
            dir: dir.into(),
            env: Vec::new(),
            limit: Duration::from_secs(15 * 60),
            keep: 16 * 1024,
        }
    }

    /// Set an environment variable for it.
    pub fn env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Stop it once it has run this long.
    pub fn limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }

    /// Keep the last `bytes` of what it prints.
    pub fn keep(mut self, bytes: usize) -> Self {
        self.keep = bytes;
        self
    }

    /// Run it to its end, blocking: until the shell exits, the time limit
    /// passes, or `cancelled` is set. Whatever is still running then is
    /// killed, the whole tree. Fails only if the shell cannot start: an
    /// error once it runs is [`ScriptEnd::Lost`], with what it printed.
    pub fn run(self, cancelled: &AtomicBool) -> io::Result<ScriptRun> {
        let mut tree = shell(&self.line)?
            .current_dir(&self.dir)
            .apply(&self.env)
            .start_tree()?;
        drop(tree.take_stdin());
        let output = Arc::new(Mutex::new(Tail::new(self.keep)));
        let readers: Vec<_> = [
            tree.take_stdout()
                .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
            tree.take_stderr()
                .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        .map(|pipe| read_into(pipe, Arc::clone(&output)))
        .collect();
        let deadline = Instant::now() + self.limit;
        let mut end = loop {
            match tree.try_wait() {
                Ok(Some(status)) => break ScriptEnd::Exited(status.code()),
                Ok(None) => {}
                Err(err) => break ScriptEnd::Lost(format!("waiting for it failed: {err}")),
            }
            if cancelled.load(Ordering::SeqCst) {
                break ScriptEnd::Cancelled;
            }
            if Instant::now() >= deadline {
                break ScriptEnd::TimedOut;
            }
            std::thread::sleep(POLL);
        };
        // What it left running (or all of it, stopped early) goes, which
        // also closes the pipes the readers wait on.
        match tree.kill() {
            Ok(_) => {
                for reader in readers {
                    let _ = reader.join();
                }
            }
            // Something may still hold the pipes: the readers are left to
            // end with it, and what they read so far is kept.
            Err(err) => {
                if !matches!(end, ScriptEnd::Lost(_)) {
                    end = ScriptEnd::Lost(format!("stopping what it left running failed: {err}"));
                }
            }
        }
        let output = output.lock().unwrap_or_else(PoisonError::into_inner).text();
        Ok(ScriptRun { end, output })
    }
}

impl Spawn {
    fn apply(mut self, env: &[(OsString, OsString)]) -> Self {
        for (key, value) in env {
            self = self.env(key.clone(), value.clone());
        }
        self
    }
}

/// The shell that runs `line`, as a background process.
#[cfg(windows)]
fn shell(line: &str) -> io::Result<Spawn> {
    // cmd.exe from the system folder, not from PATH or COMSPEC. With /s,
    // cmd strips the outer quotes and runs the rest exactly as written;
    // passed raw, so Rust's quoting (which cmd does not follow) never
    // touches it. /d skips AutoRun commands from the registry.
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let cmd = Path::new(&root).join("System32").join("cmd.exe");
    let mut raw = OsString::from("/d /s /c \"");
    raw.push(line);
    raw.push("\"");
    Ok(Spawn::background(cmd).raw_arg(raw))
}

/// The shell that runs `line`, as a background process.
#[cfg(not(windows))]
fn shell(line: &str) -> io::Result<Spawn> {
    Ok(Spawn::background(Path::new("/bin/sh")).args(["-c", line]))
}

/// Read `pipe` to its end into `tail`, on a thread of its own.
fn read_into(
    mut pipe: Box<dyn Read + Send>,
    tail: Arc<Mutex<Tail>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buffer = [0; 4096];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(read) => tail
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(&buffer[..read]),
            }
        }
    })
}

/// The last `keep` bytes written.
#[derive(Debug)]
struct Tail {
    bytes: Vec<u8>,
    keep: usize,
}

impl Tail {
    fn new(keep: usize) -> Self {
        Self {
            bytes: Vec::new(),
            keep,
        }
    }

    fn push(&mut self, more: &[u8]) {
        self.bytes.extend_from_slice(more);
        if self.bytes.len() > self.keep {
            let cut = self.bytes.len() - self.keep;
            self.bytes.drain(..cut);
        }
    }

    /// As text: invalid UTF-8 replaced, and a character the cut split
    /// at the start dropped.
    fn text(&self) -> String {
        let start = self
            .bytes
            .iter()
            .position(|byte| (*byte as i8) >= -0x40)
            .unwrap_or(self.bytes.len());
        String::from_utf8_lossy(&self.bytes[start..]).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(line: &str) -> ScriptRun {
        let dir = tempfile::tempdir().unwrap();
        Script::new(line, dir.path())
            .run(&AtomicBool::new(false))
            .unwrap()
    }

    #[test]
    fn a_script_runs_through_the_shell_and_keeps_what_it_prints() {
        let ran = run("echo one&& echo two 1>&2&& exit 0");
        assert!(ran.success(), "{ran:?}");
        assert!(ran.output.contains("one"), "{ran:?}");
        assert!(ran.output.contains("two"), "{ran:?}");
    }

    #[test]
    fn a_script_that_fails_reports_its_exit_code() {
        let ran = run("echo broken&& exit 3");
        assert_eq!(ran.end, ScriptEnd::Exited(Some(3)));
        assert!(!ran.success());
        assert!(ran.output.contains("broken"));
    }

    /// Quotes and spaces reach the shell as typed.
    #[test]
    fn a_script_is_passed_to_the_shell_as_written() {
        let ran = run(r#"echo "a  b""#);
        assert!(ran.success(), "{ran:?}");
        assert!(ran.output.contains(r#"a  b"#), "{ran:?}");
    }

    #[test]
    fn a_script_runs_in_its_folder_with_its_environment() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("marker.txt"), "here").unwrap();
        let line = if cfg!(windows) {
            "type marker.txt&& echo %ONEIRIC_TEST_VALUE%"
        } else {
            "cat marker.txt&& echo $ONEIRIC_TEST_VALUE"
        };
        let ran = Script::new(line, dir.path())
            .env("ONEIRIC_TEST_VALUE", "from-env")
            .run(&AtomicBool::new(false))
            .unwrap();
        assert!(ran.success(), "{ran:?}");
        assert!(ran.output.contains("here"), "{ran:?}");
        assert!(ran.output.contains("from-env"), "{ran:?}");
    }

    fn long_running() -> &'static str {
        if cfg!(windows) {
            "echo started&& ping -n 60 127.0.0.1 >nul"
        } else {
            "echo started&& sleep 60"
        }
    }

    #[test]
    fn a_script_past_its_limit_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let begun = Instant::now();
        let ran = Script::new(long_running(), dir.path())
            .limit(Duration::from_secs(3))
            .run(&AtomicBool::new(false))
            .unwrap();
        assert_eq!(ran.end, ScriptEnd::TimedOut);
        assert!(ran.output.contains("started"), "{ran:?}");
        assert!(begun.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn a_cancelled_script_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&cancelled);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            cancel.store(true, Ordering::SeqCst);
        });
        let begun = Instant::now();
        let ran = Script::new(long_running(), dir.path())
            .run(&cancelled)
            .unwrap();
        assert_eq!(ran.end, ScriptEnd::Cancelled);
        assert!(begun.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn only_the_end_of_long_output_is_kept() {
        let mut tail = Tail::new(4);
        tail.push(b"abcdef");
        assert_eq!(tail.text(), "cdef");
        // A character cut in two at the start is dropped, not mangled.
        let mut tail = Tail::new(4);
        tail.push("xé€".as_bytes());
        assert_eq!(tail.text(), "€");
    }
}
