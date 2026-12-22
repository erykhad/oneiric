//! The files a terminal's text names (ADR 0027): where they are, and
//! whether opening one only shows it. Any program's output can name any
//! file, so what a click on one does is decided here with that in mind.

use std::path::{Path, PathBuf};

use oneiric_protocol::terminal::WireLocatedFile;
use oneiric_pty::is_on_the_network;

/// The file or folder `written` names in a terminal in `folder`, of a
/// thread that works in `root`, if it is there.
pub(super) fn locate(written: &str, folder: &Path, root: &Path) -> Option<WireLocatedFile> {
    let path = resolve(written, folder)?;
    // Without the folders it goes through and back out of.
    let whole = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let real = whole(&path);
    let in_folder = real.strip_prefix(whole(root)).ok().map(|inside| {
        // As git writes it.
        inside.to_string_lossy().replace('\\', "/")
    });
    Some(WireLocatedFile {
        shows: shows(&real),
        path: path.to_string_lossy().into_owned(),
        in_folder,
    })
}

fn resolve(written: &str, folder: &Path) -> Option<PathBuf> {
    // Only asking whether it is there would sign in to that machine.
    if is_on_the_network(written) {
        return None;
    }
    let written = match written.strip_prefix("~/") {
        Some(rest) => dirs::home_dir()?.join(rest),
        None => PathBuf::from(written),
    };
    let path = folder.join(&written);
    if path.exists() {
        return Some(path);
    }
    // `a/` and `b/`, as git writes a change's two sides.
    let in_a_change = written
        .strip_prefix("a")
        .or_else(|_| written.strip_prefix("b"))
        .ok()?;
    Some(folder.join(in_a_change)).filter(|path| path.is_file())
}

/// Whether the system shows what is at `path` when it is opened, rather
/// than runs it. The kinds that are known to: which others run something
/// depends on what is installed (`.sh` does with Git for Windows, `.py`
/// with Python). `path` is where it really is, so a link or a name Windows
/// reads otherwise (`x.exe.`) hides nothing.
fn shows(path: &Path) -> bool {
    const SHOWN: &[&str] = &[
        "adoc", "avif", "bmp", "c", "cc", "cfg", "conf", "cpp", "cs", "css", "csv", "cxx", "dart",
        "diff", "gif", "go", "gql", "graphql", "h", "hpp", "htm", "html", "ico", "ini", "ipynb",
        "java", "jpeg", "jpg", "json", "json5", "jsonc", "jsonl", "jsx", "kt", "kts", "less",
        "lock", "log", "markdown", "md", "mdx", "patch", "pdf", "png", "proto", "rs", "rst",
        "sass", "scala", "scss", "sql", "svelte", "svg", "swift", "tf", "toml", "ts", "tsv", "tsx",
        "txt", "vue", "webp", "xml", "yaml", "yml", "zig",
    ];
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase());
    if path.is_dir() {
        // A Mac's programs are folders.
        return extension.is_none_or(|extension| extension != "app");
    }
    extension.is_some_and(|extension| SHOWN.contains(&extension.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_a_file_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("src")).unwrap();
        let file = root.join("src").join("x.rs");
        std::fs::write(&file, "").unwrap();
        let found = |written: &str, folder: &Path| {
            let found = locate(written, folder, root)?;
            assert!(found.shows);
            assert!(Path::new(&found.path).is_file());
            found.in_folder
        };
        let there = Some("src/x.rs".to_owned());
        assert_eq!(found("src/x.rs", root), there);
        assert_eq!(found("b/src/x.rs", root), there);
        assert_eq!(found("../src/x.rs", &root.join("src")), there);
        assert_eq!(found(file.to_str().unwrap(), Path::new("/")), there);
        assert_eq!(locate("src/y.rs", root, root), None);
        // One outside of the thread's folder is no change of its.
        let elsewhere = tempfile::tempdir().unwrap();
        let outside = locate("src/x.rs", root, elsewhere.path()).unwrap();
        assert_eq!(outside.in_folder, None);
    }

    #[test]
    fn another_machine_is_not_asked() {
        // This machine by a name of the network, where there is a file.
        let system = std::env::var("SystemRoot").unwrap_or_default();
        let share = system.replacen(':', "$", 1);
        for written in [
            format!("\\\\localhost\\{share}\\win.ini"),
            format!("//localhost/{share}/win.ini"),
            "\\\\?\\C:\\Windows\\win.ini".to_owned(),
        ] {
            assert_eq!(locate(&written, Path::new("/"), Path::new("/")), None);
        }
    }

    #[test]
    fn what_would_run_is_told_from_what_would_show() {
        let dir = tempfile::tempdir().unwrap();
        for (name, expected) in [
            ("main.rs", true),
            ("PAGE.HTML", true),
            ("setup.exe", false),
            ("run.bat", false),
            ("link.lnk", false),
            // What Git for Windows and Python run.
            ("deploy.sh", false),
            ("x.py", false),
            ("Makefile", false),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, "").unwrap();
            assert_eq!(shows(&path), expected, "{name}");
        }
        assert!(shows(dir.path()));
        // Windows leaves the dot out as it opens it, so it is that program.
        if let Some(program) = locate("setup.exe.", dir.path(), dir.path()) {
            assert!(!program.shows);
        }
    }
}
