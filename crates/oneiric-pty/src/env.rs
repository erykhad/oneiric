//! The variables a terminal starts with, over the daemon's own.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The folders a Python virtual environment is looked for in, in order, as
/// Zed's `detect_venv` does.
const VENV_FOLDERS: [&str; 4] = [".venv", "venv", ".env", "env"];

/// Where a terminal's variables come from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvSources {
    /// Oneiric's own (`ONEIRIC_WORKTREE`, …); nothing overrides them, and
    /// the user's values can name them.
    pub own: Vec<(String, String)>,
    /// The user's, from the settings: over a `.env` file's.
    pub user: BTreeMap<String, String>,
    /// A `.env` file to load, if it is there.
    pub dotenv: Option<PathBuf>,
    /// A folder whose Python virtual environment is activated, if it has
    /// one.
    pub venv_in: Option<PathBuf>,
}

/// What to set for a terminal, the last word on a name last. A `.env` file
/// that cannot be read, or lines of it that make no sense, are left out.
pub fn environment(sources: &EnvSources) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = [
        // What the screen is ([`crate::Screen`]), whatever terminal the
        // daemon was started from.
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "oneiric"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .into();
    if let Some(file) = &sources.dotenv {
        env.extend(dotenv(file));
    }
    env.extend(
        sources
            .user
            .iter()
            .filter(|(name, _)| is_name(name))
            .map(|(name, value)| (name.clone(), expand(value, &sources.own))),
    );
    if let Some(venv) = sources.venv_in.as_deref().and_then(find_venv) {
        activate(&venv, &mut env);
    }
    env.extend(sources.own.iter().cloned());
    env
}

fn is_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['=', '\0'])
}

fn dotenv(file: &Path) -> Vec<(String, String)> {
    // `.env` may also be a virtual environment's folder.
    if !file.is_file() {
        return Vec::new();
    }
    dotenvy::from_path_iter(file)
        .map(|lines| lines.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// `value` with each `$NAME` and `${NAME}` of `own` replaced; any other
/// stays as it is, for the program it is meant for.
fn expand(value: &str, own: &[(String, String)]) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let braced = after
            .strip_prefix('{')
            .and_then(|name| name.split_once('}'));
        let (name, following) = braced.unwrap_or_else(|| {
            let end = after
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(after.len());
            after.split_at(end)
        });
        match own.iter().find(|(own, _)| own == name) {
            Some((_, value)) => {
                out.push_str(value);
                rest = following;
            }
            None => {
                out.push('$');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The virtual environment in `folder`, by the file that makes a folder
/// one.
fn find_venv(folder: &Path) -> Option<PathBuf> {
    VENV_FOLDERS
        .iter()
        .map(|name| folder.join(name))
        .find(|venv| venv.join("pyvenv.cfg").is_file())
}

/// Set what activating `venv` sets: its programs first on `PATH`.
fn activate(venv: &Path, env: &mut Vec<(String, String)>) {
    let programs = venv.join(if cfg!(windows) { "Scripts" } else { "bin" });
    let path = env
        .iter()
        .rev()
        .find(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| OsString::from(value))
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let folders = std::iter::once(programs).chain(std::env::split_paths(&path));
    // A folder no `PATH` can hold is no reason to lose the terminal.
    let Ok(path) = std::env::join_paths(folders) else {
        return;
    };
    env.push(("PATH".to_owned(), path.to_string_lossy().into_owned()));
    env.push((
        "VIRTUAL_ENV".to_owned(),
        venv.to_string_lossy().into_owned(),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
        env.iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, value)| value.as_str())
    }

    #[test]
    fn the_users_values_can_name_oneirics_and_nothing_overrides_those() {
        let own = vec![("ONEIRIC_PORT".to_owned(), "4010".to_owned())];
        let user = [
            ("PORT", "$ONEIRIC_PORT"),
            ("URL", "http://localhost:${ONEIRIC_PORT}/$x"),
            ("PRICE", "$5 $ONEIRIC_PORTS ${"),
            ("ONEIRIC_PORT", "1"),
            ("BAD=NAME", "x"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .into();
        let env = environment(&EnvSources {
            own,
            user,
            ..EnvSources::default()
        });
        assert_eq!(value(&env, "PORT"), Some("4010"));
        assert_eq!(value(&env, "URL"), Some("http://localhost:4010/$x"));
        assert_eq!(value(&env, "PRICE"), Some("$5 $ONEIRIC_PORTS ${"));
        assert_eq!(value(&env, "ONEIRIC_PORT"), Some("4010"));
        assert_eq!(value(&env, "BAD=NAME"), None);
        assert_eq!(value(&env, "TERM"), Some("xterm-256color"));
    }

    #[test]
    fn a_dotenv_file_comes_under_the_users_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".env");
        std::fs::write(
            &file,
            "# keys\nexport A=1\nB='two words'\nnot a line\nC=3\n",
        )
        .unwrap();
        let sources = EnvSources {
            user: [("A".to_owned(), "mine".to_owned())].into(),
            dotenv: Some(file),
            ..EnvSources::default()
        };
        let env = environment(&sources);
        assert_eq!(value(&env, "A"), Some("mine"));
        assert_eq!(value(&env, "B"), Some("two words"));
        assert_eq!(value(&env, "C"), Some("3"));
        // A folder of that name, or no file, sets nothing.
        for missing in [dir.path().to_owned(), dir.path().join("none")] {
            let sources = EnvSources {
                dotenv: Some(missing),
                ..EnvSources::default()
            };
            assert_eq!(environment(&sources).len(), 3);
        }
    }

    #[test]
    fn a_virtual_environments_programs_come_first() {
        let dir = tempfile::tempdir().unwrap();
        let sources = EnvSources {
            venv_in: Some(dir.path().to_owned()),
            ..EnvSources::default()
        };
        // `env` is there but is no virtual environment.
        std::fs::create_dir(dir.path().join("env")).unwrap();
        assert_eq!(value(&environment(&sources), "VIRTUAL_ENV"), None);
        let venv = dir.path().join("venv");
        std::fs::create_dir(&venv).unwrap();
        std::fs::write(venv.join("pyvenv.cfg"), "").unwrap();
        let env = environment(&sources);
        assert_eq!(value(&env, "VIRTUAL_ENV"), venv.to_str());
        let path = value(&env, "PATH").unwrap();
        let first = std::env::split_paths(path).next().unwrap();
        assert_eq!(first.parent(), Some(venv.as_path()));
        assert!(path.len() > first.as_os_str().len());
    }
}
