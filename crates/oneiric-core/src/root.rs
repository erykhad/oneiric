//! [`ProjectRoot`]: a project's folder, as the daemon keeps it.
//!
//! All of it is string work on the path: nothing here touches the file
//! system, so a root that does not exist (yet) is accepted. Whether a path
//! is absolute follows the rules of the platform the daemon runs on, as
//! [`std::path::Path::is_absolute`] does: the daemon is the one that will
//! work in the folder.

use std::fmt;
use std::path::Path;

use crate::DecideError;

/// A project's folder: an absolute path, trimmed and without trailing
/// separators (unless they are the root's own, as in `/` or `C:\`). Two
/// roots name the same folder when their keys are equal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRoot {
    path: String,
    /// What roots are compared by: separators unified, and case folded
    /// where the platform's file systems ignore case by default (Windows
    /// and macOS). T3 Code's project index keys worktree paths the same way.
    key: String,
}

impl ProjectRoot {
    /// `root` as typed, normalized, if it is an absolute path.
    pub(crate) fn parse(root: &str) -> Result<Self, DecideError> {
        let mut root = root.trim();
        if root.is_empty() {
            return Err(DecideError::EmptyRoot);
        }
        if !Path::new(root).is_absolute() {
            return Err(DecideError::RelativeRoot(root.to_owned()));
        }
        while let Some(shorter) = root.strip_suffix(['/', '\\']) {
            if !Path::new(shorter).is_absolute() {
                break;
            }
            root = shorter;
        }
        Ok(Self::from_stored(root.to_owned()))
    }

    /// A root this log stored, once [`ProjectRoot::parse`] had accepted it.
    /// It is not checked again: what counts as absolute depends on the
    /// platform, and a log must read wherever it is opened.
    pub fn from_stored(path: String) -> Self {
        let unified = path.replace('\\', "/");
        let key = if cfg!(any(windows, target_os = "macos")) {
            unified.to_lowercase()
        } else {
            unified
        };
        Self { path, key }
    }

    pub fn as_str(&self) -> &str {
        &self.path
    }

    /// Whether `self` and `other` name the same folder.
    pub(crate) fn same_folder(&self, other: &ProjectRoot) -> bool {
        self.key == other.key
    }

    /// The name a project gets when none is given: its folder's name, or
    /// the whole root for a drive or file-system root.
    pub(crate) fn default_name(&self) -> String {
        Path::new(&self.path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.clone())
    }
}

impl fmt::Display for ProjectRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.path)
    }
}

/// An absolute path on the platform the tests run on: `rest` under `C:\`
/// on Windows, under `/` elsewhere, with `/` written for separators.
#[cfg(test)]
pub(crate) fn abs(rest: &str) -> String {
    if cfg!(windows) {
        format!("C:\\{}", rest.replace('/', "\\"))
    } else {
        format!("/{rest}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(root: &str) -> String {
        ProjectRoot::parse(root).unwrap().as_str().to_owned()
    }

    #[test]
    fn a_root_is_trimmed_and_loses_trailing_separators() {
        let root = abs("work/oneiric");
        assert_eq!(parsed(&format!("  {root}  ")), root);
        assert_eq!(parsed(&format!("{root}//")), root);
    }

    #[test]
    fn the_file_system_root_keeps_its_separator() {
        assert_eq!(parsed(&abs("")), abs(""));
    }

    #[test]
    fn a_relative_or_empty_root_is_refused() {
        assert_eq!(ProjectRoot::parse("  "), Err(DecideError::EmptyRoot));
        assert_eq!(
            ProjectRoot::parse(" work/oneiric "),
            Err(DecideError::RelativeRoot("work/oneiric".into()))
        );
    }

    #[test]
    fn the_default_name_is_the_folder_name() {
        let name = |root: &str| ProjectRoot::parse(root).unwrap().default_name();
        assert_eq!(name(&abs("work/oneiric")), "oneiric");
        assert_eq!(name(&abs("")), abs(""));
    }

    #[test]
    fn roots_compare_ignoring_the_separator_and_where_the_platform_does_case() {
        let root = |path: &str| ProjectRoot::from_stored(path.into());
        assert!(root("C:\\Work\\a").same_folder(&root("C:/Work/a")));
        let folded = root("/Work").same_folder(&root("/work"));
        assert_eq!(folded, cfg!(any(windows, target_os = "macos")));
    }
}
