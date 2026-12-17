//! A project's folder (its root): how a typed path becomes the one the
//! daemon keeps, what a project is called by default, and when two roots
//! name the same folder.
//!
//! All of it is string work on the path: nothing here touches the file
//! system, so a root that does not exist (yet) is accepted. Whether a path
//! is absolute follows the rules of the platform the daemon runs on, as
//! [`std::path::Path::is_absolute`] does: the daemon is the one that will
//! work in the folder.

use std::path::Path;

use crate::DecideError;

/// `root` as a project keeps it: trimmed, and without trailing separators
/// (unless they are the root's own, as in `/` or `C:\`). It must be
/// absolute.
pub(crate) fn normalized(root: &str) -> Result<String, DecideError> {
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
    Ok(root.to_owned())
}

/// What two normalized roots are compared by: separators unified, and case
/// folded where the platform's file systems ignore case by default (Windows
/// and macOS). T3 Code's project index keys worktree paths the same way.
pub(crate) fn key(root: &str) -> String {
    let unified = root.replace('\\', "/");
    if cfg!(any(windows, target_os = "macos")) {
        unified.to_lowercase()
    } else {
        unified
    }
}

/// The name a project gets when none is given: its folder's name, or the
/// whole root for a drive or file-system root.
pub(crate) fn default_name(root: &str) -> String {
    Path::new(root)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absolute path on the platform the tests run on.
    fn abs(rest: &str) -> String {
        if cfg!(windows) {
            format!("C:\\{rest}")
        } else {
            format!("/{rest}")
        }
    }

    #[test]
    fn a_root_is_trimmed_and_loses_trailing_separators() {
        let root = abs("work\\oneiric").replace('\\', std::path::MAIN_SEPARATOR_STR);
        assert_eq!(normalized(&format!("  {root}  ")).unwrap(), root);
        assert_eq!(normalized(&format!("{root}//")).unwrap(), root);
    }

    #[test]
    fn the_file_system_root_keeps_its_separator() {
        let root = abs("");
        assert_eq!(normalized(&root).unwrap(), root);
    }

    #[test]
    fn a_relative_or_empty_root_is_refused() {
        assert_eq!(normalized("  "), Err(DecideError::EmptyRoot));
        assert_eq!(
            normalized(" work/oneiric "),
            Err(DecideError::RelativeRoot("work/oneiric".into()))
        );
    }

    #[test]
    fn the_default_name_is_the_folder_name() {
        assert_eq!(default_name(&abs("work/oneiric")), "oneiric");
        assert_eq!(default_name(&abs("")), abs(""));
    }

    #[test]
    fn keys_ignore_the_separator_and_where_the_platform_does_case() {
        assert_eq!(key("C:\\Work\\a"), key("C:/Work/a"));
        let folded = key("/Work") == key("/work");
        assert_eq!(folded, cfg!(any(windows, target_os = "macos")));
    }
}
