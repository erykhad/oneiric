//! Finding a program on `PATH`, without the risks a shell's search brings.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Why [`resolve_program`] found nothing it would run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// No runnable file of that name in any absolute `PATH` directory, or
    /// the absolute path given is not one.
    NotFound(OsString),
    /// The program is a `.cmd` or `.bat` file: given by name or path, or
    /// the only match on `PATH`. Windows runs those through `cmd.exe`,
    /// which reads its metacharacters inside arguments, so an argument can
    /// run commands (CVE-2024-27980, "BatBadBut").
    BatchFile(PathBuf),
    /// A relative path with directories in it, which would be resolved
    /// against the current directory. Give a bare name or an absolute path.
    RelativePath(PathBuf),
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(name) => write!(f, "{} was not found on PATH", name.display()),
            Self::BatchFile(path) => write!(
                f,
                "{} is a batch file, which cannot be started safely; install a native executable",
                path.display()
            ),
            Self::RelativePath(path) => write!(
                f,
                "{} is a relative path; give a bare name or an absolute path",
                path.display()
            ),
        }
    }
}

impl std::error::Error for ResolveError {}

impl From<ResolveError> for io::Error {
    fn from(err: ResolveError) -> Self {
        let kind = match err {
            ResolveError::NotFound(_) => io::ErrorKind::NotFound,
            ResolveError::BatchFile(_) | ResolveError::RelativePath(_) => {
                io::ErrorKind::InvalidInput
            }
        };
        io::Error::new(kind, err)
    }
}

/// Resolve `program` to the absolute path of a file this crate will run.
///
/// An absolute path is checked and returned as it is. A bare name is looked
/// up in the absolute directories of `PATH`, in order; relative entries
/// (`.`, an empty entry) are skipped, so the current directory never
/// decides what runs. On Windows the name is tried as given and then with
/// each `PATHEXT` extension, and only `.exe` and `.com` files are accepted,
/// the ones `CreateProcessW` starts directly; elsewhere the file must be
/// executable. A `.cmd` or `.bat` file is refused everywhere
/// ([`ResolveError::BatchFile`]); on `PATH` it is passed over in favour of
/// a native executable later in the search.
pub fn resolve_program(program: impl AsRef<OsStr>) -> Result<PathBuf, ResolveError> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let pathext = std::env::var_os("PATHEXT");
    resolve_program_in(program, &path, pathext.as_deref())
}

/// [`resolve_program`] against a given `PATH` and `PATHEXT`, such as the
/// ones a [`crate::Spawn`] sets for its child, so the program found is the
/// one the child's environment would run.
pub fn resolve_program_in(
    program: impl AsRef<OsStr>,
    path: &OsStr,
    pathext: Option<&OsStr>,
) -> Result<PathBuf, ResolveError> {
    let program = program.as_ref();
    let given = Path::new(program);
    if given.is_absolute() {
        if is_batch_file(given) {
            return Err(ResolveError::BatchFile(given.to_owned()));
        }
        return if is_runnable(given) {
            Ok(given.to_owned())
        } else {
            Err(ResolveError::NotFound(program.to_owned()))
        };
    }
    if given.components().count() != 1 || given.file_name() != Some(program) {
        return Err(ResolveError::RelativePath(given.to_owned()));
    }
    if is_batch_file(given) {
        return Err(ResolveError::BatchFile(given.to_owned()));
    }
    let suffixes = suffixes(pathext);
    let mut batch_file = None;
    for dir in std::env::split_paths(path).filter(|dir| dir.is_absolute()) {
        for suffix in &suffixes {
            let mut candidate = dir.join(given).into_os_string();
            candidate.push(suffix);
            let candidate = PathBuf::from(candidate);
            if !candidate.is_file() {
                continue;
            }
            if is_batch_file(&candidate) {
                batch_file.get_or_insert(candidate);
            } else if is_runnable(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(batch_file.map_or_else(
        || ResolveError::NotFound(program.to_owned()),
        ResolveError::BatchFile,
    ))
}

/// What to append to a name when trying it in a `PATH` directory: nothing,
/// then on Windows each `PATHEXT` extension, lower-cased.
fn suffixes(pathext: Option<&OsStr>) -> Vec<OsString> {
    let mut suffixes = vec![OsString::new()];
    if cfg!(windows) {
        let pathext = pathext.unwrap_or(OsStr::new(".COM;.EXE;.BAT;.CMD"));
        suffixes.extend(
            pathext
                .to_string_lossy()
                .split(';')
                .filter(|ext| ext.starts_with('.') && ext.len() > 1)
                .map(|ext| OsString::from(ext.to_ascii_lowercase())),
        );
    }
    suffixes
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .is_some_and(|ext| extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

/// Whether `path` names a `.cmd` or `.bat` file, in any letter case.
/// Trailing dots and spaces are ignored, as Windows ignores them when it
/// opens the file (`tool.cmd.` runs `tool.cmd`), and as Rust's std does
/// when it decides whether a program is a batch file.
pub(crate) fn is_batch_file(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy();
    has_extension(
        Path::new(name.trim_end_matches(['.', ' '])),
        &["cmd", "bat"],
    )
}

#[cfg(windows)]
fn is_runnable(path: &Path) -> bool {
    path.is_file() && has_extension(path, &["exe", "com"])
}

#[cfg(unix)]
fn is_runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A file in `dir`, executable on Unix.
    fn program(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn path_of(dirs: &[&Path]) -> OsString {
        std::env::join_paths(dirs).unwrap()
    }

    /// The name a native program has on this platform.
    fn native(name: &str) -> String {
        if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        }
    }

    #[test]
    fn a_bare_name_resolves_to_the_first_match_on_path() {
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let expected = program(first.path(), &native("tool"));
        program(second.path(), &native("tool"));
        let path = path_of(&[first.path(), second.path()]);
        assert_eq!(
            resolve_program_in(OsStr::new("tool"), &path, None).unwrap(),
            expected
        );
    }

    #[test]
    fn a_batch_launcher_is_passed_over_for_a_native_program() {
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        program(first.path(), "tool.cmd");
        program(first.path(), "tool.BAT");
        let expected = program(second.path(), &native("tool"));
        let path = path_of(&[first.path(), second.path()]);
        assert_eq!(
            resolve_program_in(OsStr::new("tool"), &path, None).unwrap(),
            expected
        );
    }

    #[test]
    fn a_batch_launcher_alone_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let shim = program(dir.path(), "tool.cmd");
        let path = path_of(&[dir.path()]);
        let err = if cfg!(windows) {
            resolve_program_in(OsStr::new("tool"), &path, None).unwrap_err()
        } else {
            // Unix has no PATHEXT; the name finds it only with the suffix,
            // and a name ending in .cmd is refused before any search.
            resolve_program_in(shim.as_os_str(), &path, None).unwrap_err()
        };
        assert_eq!(err, ResolveError::BatchFile(shim));
    }

    #[test]
    fn a_batch_file_is_refused_by_name_and_by_path() {
        let dir = tempfile::tempdir().unwrap();
        let shim = program(dir.path(), "tool.Bat");
        let path = path_of(&[dir.path()]);
        assert_eq!(
            resolve_program_in(OsStr::new("tool.Bat"), &path, None).unwrap_err(),
            ResolveError::BatchFile(PathBuf::from("tool.Bat"))
        );
        assert_eq!(
            resolve_program_in(shim.as_os_str(), &path, None).unwrap_err(),
            ResolveError::BatchFile(shim)
        );
    }

    #[test]
    fn trailing_dots_and_spaces_do_not_hide_a_batch_file() {
        for name in ["tool.cmd.", "tool.cmd ", "tool.BAT. .", "tool.cmd"] {
            assert!(is_batch_file(Path::new(name)), "{name:?}");
        }
        for name in ["tool.exe.", "tool", "cmd", "tool.cmdx"] {
            assert!(!is_batch_file(Path::new(name)), "{name:?}");
        }
    }

    #[test]
    fn relative_path_entries_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        program(dir.path(), &native("tool"));
        // A relative entry naming the directory: it would match from the
        // right current directory, so it is never searched.
        let relative = pathdiff(dir.path());
        let path = path_of(&[relative.as_path(), Path::new("")]);
        assert_eq!(
            resolve_program_in(OsStr::new("tool"), &path, None).unwrap_err(),
            ResolveError::NotFound("tool".into())
        );
    }

    /// `dir` relative to the current directory, by enough `..` to reach
    /// the root.
    fn pathdiff(dir: &Path) -> PathBuf {
        let cwd = std::env::current_dir().unwrap();
        let mut relative = PathBuf::new();
        for _ in cwd.components().skip(1) {
            relative.push("..");
        }
        relative.extend(
            dir.components()
                .filter(|part| matches!(part, std::path::Component::Normal(_))),
        );
        relative
    }

    #[test]
    fn a_relative_path_with_directories_is_refused() {
        let name = Path::new("bin").join("tool");
        assert_eq!(
            resolve_program_in(name.as_os_str(), OsStr::new(""), None).unwrap_err(),
            ResolveError::RelativePath(name)
        );
    }

    #[test]
    fn an_absolute_path_is_checked_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let tool = program(dir.path(), &native("tool"));
        assert_eq!(
            resolve_program_in(tool.as_os_str(), OsStr::new(""), None).unwrap(),
            tool
        );
        let missing = dir.path().join(native("missing"));
        assert!(matches!(
            resolve_program_in(missing.as_os_str(), OsStr::new(""), None),
            Err(ResolveError::NotFound(_))
        ));
    }

    #[test]
    fn a_missing_program_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let path = path_of(&[dir.path()]);
        let err = resolve_program_in(OsStr::new("tool"), &path, None).unwrap_err();
        assert_eq!(err, ResolveError::NotFound("tool".into()));
        assert_eq!(io::Error::from(err).kind(), io::ErrorKind::NotFound);
    }

    #[cfg(windows)]
    #[test]
    fn pathext_orders_the_extensions_and_only_native_ones_run() {
        let dir = tempfile::tempdir().unwrap();
        let com = program(dir.path(), "tool.com");
        let exe = program(dir.path(), "tool.exe");
        program(dir.path(), "tool");
        program(dir.path(), "tool.js");
        let path = path_of(&[dir.path()]);
        let resolve = |pathext: &str| {
            resolve_program_in(OsStr::new("tool"), &path, Some(OsStr::new(pathext)))
        };
        assert_eq!(resolve(".COM;.EXE").unwrap(), com);
        assert_eq!(resolve(".EXE;.COM").unwrap(), exe);
        assert_eq!(
            resolve(".JS").unwrap_err(),
            ResolveError::NotFound("tool".into())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_not_executable_is_passed_over() {
        use std::os::unix::fs::PermissionsExt;
        let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let plain = program(first.path(), "tool");
        fs::set_permissions(&plain, fs::Permissions::from_mode(0o644)).unwrap();
        let expected = program(second.path(), "tool");
        let path = path_of(&[first.path(), second.path()]);
        assert_eq!(
            resolve_program_in(OsStr::new("tool"), &path, None).unwrap(),
            expected
        );
    }
}
