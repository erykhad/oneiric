//! Running the user's `gh`: found on `PATH` each time (it may be
//! installed, updated or signed in while the daemon runs), started
//! through `oneiric-process` with no console window, no prompt and no
//! colour, and killed if it takes too long.

use std::future::Future;
use std::io::Read;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use oneiric_process::{ResolveError, Spawn};

/// How long one `gh` call may take before it is killed: a GraphQL query
/// for every thread answers in well under a second, but a network that
/// hangs must not hold the monitor forever.
pub const GH_TIMEOUT: Duration = Duration::from_secs(30);

/// What a `gh` that ran to the end printed, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub stdout: String,
    pub stderr: String,
    /// It exited with 0.
    pub success: bool,
}

/// Why `gh` gave no output.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RunError {
    /// No `gh` to run.
    #[error("{0}")]
    NotFound(String),
    /// It did not finish in time, and was killed.
    #[error("gh did not answer within {} seconds", .0.as_secs())]
    TimedOut(Duration),
    /// It could not be started, or waited for.
    #[error("could not run gh: {0}")]
    Io(String),
}

/// A call to `gh` that is running.
pub type Running = Pin<Box<dyn Future<Output = Result<Ran, RunError>> + Send>>;

/// The `gh` this crate runs: the user's own ([`UsersGh`]), or a fake in
/// tests (`testing::FakeGh`, behind `test-support`).
pub trait Gh: Send + Sync + 'static {
    /// Where `gh` is now, or why there is none to run.
    fn locate(&self) -> Result<PathBuf, ResolveError>;

    /// Run `gh` with `args` to the end.
    fn run(&self, args: Vec<String>) -> Running;
}

/// The user's own `gh`, on `PATH`. Its login is the user's: oneiric never
/// reads or stores its token.
#[derive(Debug, Clone, Copy, Default)]
pub struct UsersGh;

impl Gh for UsersGh {
    fn locate(&self) -> Result<PathBuf, ResolveError> {
        oneiric_process::resolve_program("gh")
    }

    fn run(&self, args: Vec<String>) -> Running {
        let located = self.locate();
        Box::pin(async move {
            let program = located.map_err(|err| RunError::NotFound(err.to_string()))?;
            let spawn = Spawn::background(program)
                .args(args)
                // Never wait for input nobody can see, and print plainly.
                .env("GH_PROMPT_DISABLED", "1")
                .env("GH_NO_UPDATE_NOTIFIER", "1")
                .env("GH_SPINNER_DISABLED", "1")
                .env("NO_COLOR", "1")
                .env("CLICOLOR", "0");
            run_tree(spawn, GH_TIMEOUT).await
        })
    }
}

/// Run `spawn` in a process tree to the end and return what it printed,
/// or kill the tree after `timeout`.
pub(crate) async fn run_tree(spawn: Spawn, timeout: Duration) -> Result<Ran, RunError> {
    let io = |err: std::io::Error| RunError::Io(err.to_string());
    let mut tree = spawn.start_tree().map_err(io)?;
    // Nothing is written to it: closing it at once keeps gh from waiting.
    drop(tree.take_stdin());
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        tokio::task::spawn_blocking(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = read(
        tree.take_stdout()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let stderr = read(
        tree.take_stderr()
            .map(|pipe| Box::new(pipe) as Box<dyn Read + Send>),
    );
    let Ok(Ok(stdout)) = tokio::time::timeout(timeout, stdout).await else {
        // Killing the tree closes its pipes, which ends the readers.
        let _ = tokio::task::spawn_blocking(move || tree.kill()).await;
        return Err(RunError::TimedOut(timeout));
    };
    // Stdout closed: it has exited or is about to. Reap it, and kill
    // anything it left behind, before waiting for stderr: something it
    // started may hold stderr open.
    let stopped = tokio::task::spawn_blocking(move || tree.stop(Duration::from_secs(2)))
        .await
        .map_err(|err| RunError::Io(err.to_string()))?
        .map_err(io)?;
    let stderr = stderr.await.unwrap_or_default();
    let success = match stopped {
        oneiric_process::Stopped::Exited(status) => status.success(),
        oneiric_process::Stopped::Killed {
            status,
            root_exited_first,
        } => root_exited_first && status.success(),
    };
    Ok(Ran {
        stdout,
        stderr,
        success,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    /// Helper process: prints like a `gh` that answers and one that fails.
    /// Runs only when a test starts this binary with `--ignored --exact`.
    #[test]
    #[ignore = "helper process for the run tests"]
    fn helper_prints() {
        let mut out = std::io::stdout().lock();
        writeln!(out, "on stdout").unwrap();
        out.flush().unwrap();
        let mut err = std::io::stderr().lock();
        writeln!(err, "on stderr").unwrap();
        err.flush().unwrap();
        std::process::exit(1);
    }

    #[test]
    #[ignore = "helper process for the run tests"]
    fn helper_hangs() {
        std::thread::sleep(Duration::from_secs(60));
    }

    fn helper(name: &str) -> Spawn {
        let exe = std::env::current_exe().unwrap();
        Spawn::background(exe).args(["--ignored", "--exact", name, "--nocapture"])
    }

    #[tokio::test]
    async fn what_it_printed_and_how_it_ended_come_back() {
        let ran = run_tree(helper("run::tests::helper_prints"), Duration::from_secs(30))
            .await
            .unwrap();
        assert!(ran.stdout.contains("on stdout"), "{ran:?}");
        assert!(ran.stderr.contains("on stderr"), "{ran:?}");
        assert!(!ran.success);
    }

    #[tokio::test]
    async fn a_hung_gh_is_killed() {
        let started = std::time::Instant::now();
        let ran = run_tree(
            helper("run::tests::helper_hangs"),
            Duration::from_millis(500),
        )
        .await;
        assert_eq!(ran, Err(RunError::TimedOut(Duration::from_millis(500))));
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
