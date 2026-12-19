//! Finding the user's own `claude` and checking that its version is one
//! the adapter was tested against (ADR 0008).

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use oneiric_process::{ResolveError, Spawn};
use semver::Version;

use crate::spawn::with_env;

/// The oldest `claude` the adapter has recordings of
/// (`fixtures/claude-code/<version>/`). An older one is refused.
pub const OLDEST_TESTED: Version = Version::new(2, 1, 352);
/// The newest `claude` the adapter has recordings of. A newer one runs,
/// with [`VersionStatus::Newer`] for the caller to surface.
pub const NEWEST_TESTED: Version = Version::new(2, 1, 352);

/// How long `claude --version` may take before it is killed.
const VERSION_TIMEOUT: Duration = Duration::from_secs(15);

/// The user's `claude`: an absolute path to a native executable (never a
/// `.cmd` or `.bat` wrapper).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claude {
    program: PathBuf,
    found_by: FoundBy,
}

/// How [`Claude::find`] found `claude`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoundBy {
    /// At the path it was given (the daemon's settings name one); a bare
    /// name given is looked up on `PATH`, and counts as found there.
    Explicit,
    /// On `PATH`.
    Path,
    /// In `~/.local/bin`, where the native installer puts it.
    InstallFolder,
}

/// Why no `claude` can be run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FindError {
    /// No native `claude` on `PATH` or where the native installer puts it,
    /// or the path given is not a runnable file.
    #[error("claude is not installed (no native claude on PATH or in ~/.local/bin)")]
    NotInstalled,
    /// Only a `.cmd` or `.bat` launcher (the npm install), whose arguments
    /// `cmd.exe` would parse; refused (ADR 0008).
    #[error(
        "{} is a cmd.exe launcher, which cannot be started safely; install the native claude",
        .0.display()
    )]
    RefusedWrapper(PathBuf),
    /// A relative path with directories in it.
    #[error("{} is a relative path; give an absolute path", .0.display())]
    RelativePath(PathBuf),
}

impl Claude {
    /// Find `claude`: `explicit` if given (an absolute path, or a bare
    /// name looked up on `PATH`), else `claude` on `PATH`, else in
    /// `~/.local/bin`, where the native installer puts it (a daemon started
    /// before the install may not have it on its `PATH` yet).
    pub fn find(explicit: Option<&Path>) -> Result<Self, FindError> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let pathext = std::env::var_os("PATHEXT");
        let local_bin = dirs::home_dir().map(|home| home.join(".local").join("bin"));
        find_in(explicit, &path, pathext.as_deref(), local_bin.as_deref())
    }

    /// The executable's absolute path.
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// How it was found.
    pub fn found_by(&self) -> FoundBy {
        self.found_by
    }

    /// Run `claude --version` and check it against the tested range.
    pub async fn check_version(&self) -> Result<VersionStatus, VersionError> {
        let spawn = with_env(Spawn::background(&self.program).arg("--version"), &[]);
        let output = run_with_timeout(spawn, VERSION_TIMEOUT).await?;
        gate(&output)
    }
}

pub(crate) fn find_in(
    explicit: Option<&Path>,
    path: &OsStr,
    pathext: Option<&OsStr>,
    local_bin: Option<&Path>,
) -> Result<Claude, FindError> {
    let resolve = |program: &OsStr, found_by: FoundBy| {
        oneiric_process::resolve_program_in(program, path, pathext)
            .map(|program| Claude { program, found_by })
            .map_err(|err| match err {
                ResolveError::NotFound(_) => FindError::NotInstalled,
                ResolveError::BatchFile(path) => FindError::RefusedWrapper(path),
                ResolveError::RelativePath(path) => FindError::RelativePath(path),
            })
    };
    if let Some(explicit) = explicit {
        // A bare name (`claude`) is looked up on PATH like the default.
        let bare = explicit.components().count() == 1 && !explicit.has_root();
        let found_by = if bare {
            FoundBy::Path
        } else {
            FoundBy::Explicit
        };
        return resolve(explicit.as_os_str(), found_by);
    }
    match resolve(OsStr::new("claude"), FoundBy::Path) {
        Err(FindError::NotInstalled) => {}
        found => return found,
    }
    // Not on PATH: the native installer's folder, searched as a PATH of
    // its own so the same rules apply (native executables only).
    let Some(local_bin) = local_bin.filter(|dir| dir.is_absolute()) else {
        return Err(FindError::NotInstalled);
    };
    let dirs = std::env::join_paths([local_bin]).map_err(|_| FindError::NotInstalled)?;
    oneiric_process::resolve_program_in("claude", &dirs, pathext)
        .map(|program| Claude {
            program,
            found_by: FoundBy::InstallFolder,
        })
        .map_err(|err| match err {
            ResolveError::BatchFile(path) => FindError::RefusedWrapper(path),
            _ => FindError::NotInstalled,
        })
}

/// A `claude` at `program`, as if found by `found_by` (tests of what
/// uses one).
#[cfg(test)]
pub(crate) fn claude_for_tests(program: PathBuf, found_by: FoundBy) -> Claude {
    Claude { program, found_by }
}

/// A `claude` the adapter will run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionStatus {
    /// Within the tested range.
    Tested(Version),
    /// Newer than any version the adapter has recordings of: it runs, and
    /// the caller should say so (the protocol may have changed).
    Newer {
        version: Version,
        newest_tested: Version,
    },
}

impl VersionStatus {
    /// The version `claude` reported.
    pub fn version(&self) -> &Version {
        match self {
            Self::Tested(version) | Self::Newer { version, .. } => version,
        }
    }
}

/// Why a `claude` will not be run, or its version could not be learned.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VersionError {
    /// Older than any version the adapter was tested against.
    #[error(
        "claude {version} is older than {oldest_tested}, the oldest version oneiric supports; update it"
    )]
    TooOld {
        version: Version,
        oldest_tested: Version,
    },
    /// `claude --version` printed no version.
    #[error("claude --version printed no version: {output:?}")]
    Unrecognized { output: String },
    /// `claude --version` failed.
    #[error("claude --version failed (exit code {code:?}): {stderr}")]
    Failed { code: Option<i32>, stderr: String },
    /// `claude --version` did not finish in time and was killed.
    #[error("claude --version did not finish within {}s", .after.as_secs())]
    TimedOut { after: Duration },
    /// `claude` could not be started.
    #[error("claude could not be started: {0}")]
    Io(String),
}

/// The version in `claude --version`'s output (`2.1.352 (Claude Code)`),
/// checked against the tested range. The first line that starts with a
/// version counts.
pub(crate) fn gate(output: &str) -> Result<VersionStatus, VersionError> {
    let version = output
        .lines()
        .find_map(|line| Version::parse(line.split_whitespace().next()?).ok())
        .ok_or_else(|| VersionError::Unrecognized {
            output: output.trim().to_owned(),
        })?;
    if version < OLDEST_TESTED {
        return Err(VersionError::TooOld {
            version,
            oldest_tested: OLDEST_TESTED,
        });
    }
    if version > NEWEST_TESTED {
        return Ok(VersionStatus::Newer {
            version,
            newest_tested: NEWEST_TESTED,
        });
    }
    Ok(VersionStatus::Tested(version))
}

/// Run `spawn` in a process tree to completion and return its stdout, or
/// kill the tree after `timeout`.
pub(crate) async fn run_with_timeout(
    spawn: Spawn,
    timeout: Duration,
) -> Result<String, VersionError> {
    match run_tree(spawn, None, timeout).await {
        Ok(ran) if ran.success => Ok(ran.stdout),
        Ok(ran) => Err(VersionError::Failed {
            code: ran.code,
            stderr: ran.stderr.trim().to_owned(),
        }),
        Err(RunError::TimedOut) => Err(VersionError::TimedOut { after: timeout }),
        Err(RunError::Io(message)) => Err(VersionError::Io(message)),
    }
}

/// What a process [`run_tree`] ran to the end printed, and how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ran {
    pub stdout: String,
    pub stderr: String,
    /// It exited with 0 (and left nothing running, or nothing that
    /// failed).
    pub success: bool,
    pub code: Option<i32>,
}

/// Why [`run_tree`] has no output to give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RunError {
    /// It did not finish in time, and its tree was killed.
    TimedOut,
    /// It could not be started, or waited for.
    Io(String),
}

/// Run `spawn` in a process tree to completion, writing `input` to its
/// stdin (then closing it; with none, stdin is closed at once), and return
/// what it printed, or kill the tree after `timeout`.
pub(crate) async fn run_tree(
    spawn: Spawn,
    input: Option<String>,
    timeout: Duration,
) -> Result<Ran, RunError> {
    let io = |err: std::io::Error| RunError::Io(err.to_string());
    let mut tree = spawn.start_tree().map_err(io)?;
    let stdin = tree.take_stdin();
    if let (Some(mut stdin), Some(input)) = (stdin, input) {
        // On a thread of its own, so a process that writes before it has
        // read everything cannot block on a full pipe. A process that
        // exits without reading it all is not an error here; what it
        // printed says what went wrong.
        tokio::task::spawn_blocking(move || {
            use std::io::Write;
            let _ = stdin.write_all(input.as_bytes());
        });
    }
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
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = read(
        tree.take_stderr()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let Ok(Ok(stdout)) = tokio::time::timeout(timeout, stdout).await else {
        // Killing the tree closes its pipes, which ends the readers.
        let _ = tokio::task::spawn_blocking(move || tree.kill()).await;
        return Err(RunError::TimedOut);
    };
    let stderr = stderr.await.unwrap_or_default();
    // Stdout closed: the process has exited or is about to. Reap it, and
    // kill anything it left behind.
    let stopped = tokio::task::spawn_blocking(move || tree.stop(Duration::from_secs(2)))
        .await
        .map_err(|err| RunError::Io(err.to_string()))?
        .map_err(io)?;
    let (status, success) = match stopped {
        oneiric_process::Stopped::Exited(status) => (status, status.success()),
        oneiric_process::Stopped::Killed {
            status,
            root_exited_first,
        } => (status, root_exited_first && status.success()),
    };
    Ok(Ran {
        stdout,
        stderr,
        success,
        code: status.code(),
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn the_tested_version_passes() {
        assert_eq!(
            gate("2.1.352 (Claude Code)\n"),
            Ok(VersionStatus::Tested(Version::new(2, 1, 352)))
        );
    }

    #[test]
    fn an_older_version_is_refused() {
        assert_eq!(
            gate("2.1.351 (Claude Code)"),
            Err(VersionError::TooOld {
                version: Version::new(2, 1, 351),
                oldest_tested: OLDEST_TESTED
            })
        );
        // A pre-release of the oldest tested version comes before it.
        assert!(matches!(
            gate("2.1.352-beta.1 (Claude Code)"),
            Err(VersionError::TooOld { .. })
        ));
    }

    #[test]
    fn a_newer_version_runs_with_a_warning() {
        let status = gate("2.2.0 (Claude Code)").unwrap();
        assert_eq!(
            status,
            VersionStatus::Newer {
                version: Version::new(2, 2, 0),
                newest_tested: NEWEST_TESTED
            }
        );
        assert_eq!(status.version(), &Version::new(2, 2, 0));
    }

    #[test]
    fn output_without_a_version_is_unrecognized() {
        assert!(matches!(
            gate("Claude Code\n"),
            Err(VersionError::Unrecognized { .. })
        ));
        assert!(matches!(gate(""), Err(VersionError::Unrecognized { .. })));
    }

    #[test]
    fn the_first_line_that_starts_with_a_version_counts() {
        assert_eq!(
            gate("running 1 test\n2.1.352 (Claude Code)\n3.0.0\n"),
            Ok(VersionStatus::Tested(Version::new(2, 1, 352)))
        );
    }

    /// An executable file named `name` in `dir`.
    fn touch(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::File::create(&path)
            .unwrap()
            .write_all(b"x")
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    const EXE: &str = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    const PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

    fn find(
        explicit: Option<&Path>,
        path: &[&Path],
        local_bin: Option<&Path>,
    ) -> Result<Claude, FindError> {
        let path = std::env::join_paths(path).unwrap();
        find_in(explicit, &path, Some(OsStr::new(PATHEXT)), local_bin)
    }

    #[test]
    fn claude_is_found_on_path() {
        let dir = tempfile::tempdir().unwrap();
        let exe = touch(dir.path(), EXE);
        let found = find(None, &[dir.path()], None).unwrap();
        assert_eq!(found.program(), exe);
        assert_eq!(found.found_by(), FoundBy::Path);
    }

    #[test]
    fn an_explicit_path_is_found_as_given() {
        let dir = tempfile::tempdir().unwrap();
        let exe = touch(dir.path(), EXE);
        let found = find(Some(&exe), &[], None).unwrap();
        assert_eq!(found.program(), exe);
        assert_eq!(found.found_by(), FoundBy::Explicit);
        // A bare name is looked up on PATH, and said to be found there.
        let found = find(Some(Path::new("claude")), &[dir.path()], None).unwrap();
        assert_eq!(found.program(), exe);
        assert_eq!(found.found_by(), FoundBy::Path);
    }

    #[test]
    fn claude_is_found_in_the_native_installers_folder() {
        let empty = tempfile::tempdir().unwrap();
        let local_bin = tempfile::tempdir().unwrap();
        let exe = touch(local_bin.path(), EXE);
        let found = find(None, &[empty.path()], Some(local_bin.path())).unwrap();
        assert_eq!(found.program(), exe);
        assert_eq!(found.found_by(), FoundBy::InstallFolder);
    }

    #[test]
    fn no_claude_is_not_installed() {
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            find(None, &[empty.path()], Some(empty.path())),
            Err(FindError::NotInstalled)
        );
        assert_eq!(
            find(Some(&empty.path().join(EXE)), &[], None),
            Err(FindError::NotInstalled)
        );
    }

    #[test]
    fn a_batch_wrapper_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = touch(dir.path(), "claude.cmd");
        assert_eq!(
            find(Some(&cmd), &[], None),
            Err(FindError::RefusedWrapper(cmd.clone()))
        );
        if cfg!(windows) {
            // The npm install puts only claude.cmd on PATH.
            assert_eq!(
                find(None, &[dir.path()], None),
                Err(FindError::RefusedWrapper(cmd))
            );
        }
        let bat = touch(dir.path(), "claude.bat");
        assert_eq!(
            find(Some(&bat), &[], None),
            Err(FindError::RefusedWrapper(bat))
        );
    }

    #[test]
    fn a_relative_path_is_refused() {
        let relative = Path::new("bin").join(EXE);
        assert_eq!(
            find(Some(&relative), &[], None),
            Err(FindError::RelativePath(relative))
        );
    }

    /// Helper process: prints what `claude --version` prints. Runs only
    /// when a test starts this binary with `--ignored --exact`.
    #[test]
    #[ignore = "helper process for the version tests"]
    fn helper_prints_a_version() {
        // Not println!, which the test harness captures.
        let mut out = std::io::stdout().lock();
        out.write_all(b"2.1.352 (Claude Code)\n").unwrap();
        out.flush().unwrap();
    }

    #[test]
    #[ignore = "helper process for the version tests"]
    fn helper_hangs() {
        std::thread::sleep(Duration::from_secs(60));
    }

    fn helper(name: &str) -> Spawn {
        let exe = std::env::current_exe().unwrap();
        Spawn::background(exe).args(["--ignored", "--exact", name])
    }

    #[tokio::test]
    async fn the_version_is_read_from_a_process() {
        let out = run_with_timeout(
            helper("binary::tests::helper_prints_a_version"),
            Duration::from_secs(30),
        )
        .await
        .unwrap();
        assert_eq!(
            gate(&out),
            Ok(VersionStatus::Tested(Version::new(2, 1, 352)))
        );
    }

    #[tokio::test]
    async fn a_hung_version_check_is_killed() {
        let started = std::time::Instant::now();
        let err = run_with_timeout(
            helper("binary::tests::helper_hangs"),
            Duration::from_millis(500),
        )
        .await
        .unwrap_err();
        assert_eq!(
            err,
            VersionError::TimedOut {
                after: Duration::from_millis(500)
            }
        );
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[tokio::test]
    async fn a_failing_version_check_is_an_error() {
        let err = run_with_timeout(
            helper("binary::tests::no_such_test").arg("--no-such-flag"),
            Duration::from_secs(30),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, VersionError::Failed { .. }), "{err:?}");
    }
}
