//! Finding addresses and file paths in a terminal's text.

use std::ops::Range;
use std::path::{Path, PathBuf};

/// What a link opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// An address for the browser or the mail program: `https`, `http` or
    /// `mailto`, never one that could start anything else.
    Url(String),
    /// What may be a file: its path as written, without the line and
    /// column that may follow it. Whether there is one is for the caller to
    /// see ([`resolve`]).
    File(String),
}

const SCHEMES: [&str; 4] = ["https://", "http://", "file://", "mailto:"];

/// What `uri` opens, as a program links to it. Any program's output can
/// name any address, and some make the system run something, so only those
/// known to be harmless open.
pub(super) fn of_uri(uri: &str) -> Option<Target> {
    let lower = uri.to_ascii_lowercase();
    if ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return Some(Target::Url(uri.to_owned()));
    }
    // `file:///C:/a` and `file://host/a`: this machine's, whatever it is
    // called.
    let path = lower.strip_prefix("file://").map(|_| &uri[7..])?;
    let path = &path[path.find('/')?..];
    let drive = path.as_bytes().get(2) == Some(&b':');
    let path = if drive { &path[1..] } else { path };
    Some(Target::File(path.replace("%20", " ")))
}

/// The link in the line `text` that the character at `at` is part of, with
/// the characters it takes (its line and column too).
pub(super) fn find(text: &[char], at: usize) -> Option<(Range<usize>, Target)> {
    let ends = |c: char| c.is_whitespace() || c == '\0' || "\"'`<>|\u{2502}".contains(c);
    if ends(*text.get(at)?) {
        return None;
    }
    let start = text[..at]
        .iter()
        .rposition(|c| ends(*c))
        .map_or(0, |found| found + 1);
    let end = text[at..]
        .iter()
        .position(|c| ends(*c))
        .map_or(text.len(), |found| at + found);
    let word: String = text[start..end].iter().collect();
    let characters = |text: &str| text.chars().count();

    // An address may follow something: `(https://…)`, `url=https://…`.
    let address = SCHEMES
        .iter()
        .filter_map(|scheme| word.find(scheme))
        .min()
        .map(|found| (start + characters(&word[..found]), trimmed(&word[found..])));
    if let Some((from, url)) = address {
        let range = from..from + characters(url);
        let whole = !SCHEMES.contains(&url);
        if !whole || !range.contains(&at) {
            return None;
        }
        return of_uri(url).map(|target| (range, target));
    }

    // A path, with brackets around it or a colon after it left out.
    let opened = word.trim_start_matches(['(', '[', '{', '=', ',', ':']);
    let from = start + characters(&word) - characters(opened);
    let whole = trimmed(opened);
    let path = without_position(whole);
    let range = from..from + characters(whole);
    (range.contains(&at) && looks_like_a_path(path)).then(|| (range, Target::File(path.to_owned())))
}

/// Whether `text` has a folder in it, or an extension: `1.25` has none.
fn looks_like_a_path(text: &str) -> bool {
    let has_folder = text.contains(['/', '\\']) && text.chars().any(char::is_alphanumeric);
    let has_extension = text.rsplit_once('.').is_some_and(|(name, extension)| {
        !name.is_empty()
            && (1..=10).contains(&extension.len())
            && extension.starts_with(|c: char| c.is_ascii_alphabetic())
            && extension.chars().all(|c| c.is_ascii_alphanumeric())
    });
    has_folder || has_extension
}

/// `text` without the punctuation of the sentence around it: a closing
/// bracket stays if it was opened inside.
fn trimmed(text: &str) -> &str {
    let mut text = text;
    while let Some(last) = text.chars().next_back() {
        let opened = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => None,
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            _ => break,
        };
        if let Some(opened) = opened {
            let count = |bracket: char| text.matches(bracket).count();
            if count(opened) >= count(last) {
                break;
            }
        }
        text = &text[..text.len() - last.len_utf8()];
    }
    text
}

/// `path` without a `:12`, `:12:3` or `(12,3)` after it.
fn without_position(path: &str) -> &str {
    let digits = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    if let Some((before, position)) = path.strip_suffix(')').and_then(|p| p.rsplit_once('('))
        && position.split(',').all(digits)
    {
        return before;
    }
    let mut path = path;
    for _ in 0..2 {
        match path.rsplit_once(':') {
            // Not a drive's colon.
            Some((before, number)) if digits(number) && before.len() > 1 => path = before,
            _ => break,
        }
    }
    path
}

/// The file `written` names in a terminal in `folder`, if there is one.
/// Reads the disk, which is the daemon's while it serves this machine
/// alone.
pub fn resolve(written: &str, folder: &Path) -> Option<PathBuf> {
    let written = match written.strip_prefix("~/") {
        Some(rest) => home()?.join(rest),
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

/// Whether opening `path` would run it rather than show it: a click on
/// what some program printed must not.
pub fn runs(path: &Path) -> bool {
    if path.is_dir() {
        // A Mac's programs are folders.
        return path.extension().is_some_and(|extension| extension == "app");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let executable = |meta: std::fs::Metadata| meta.permissions().mode() & 0o111 != 0;
        if path.metadata().is_ok_and(executable) {
            return true;
        }
    }
    // Windows goes by the name: what it runs, and what runs something for
    // it.
    const RUN: [&str; 29] = [
        "appref-ms",
        "application",
        "bat",
        "chm",
        "cmd",
        "com",
        "command",
        "cpl",
        "desktop",
        "exe",
        "hta",
        "inf",
        "jar",
        "js",
        "jse",
        "lnk",
        "msc",
        "msi",
        "msp",
        "pif",
        "ps1",
        "py",
        "reg",
        "scr",
        "url",
        "vbe",
        "vbs",
        "wsf",
        "wsh",
    ];
    path.extension().is_some_and(|extension| {
        let extension = extension.to_string_lossy().to_lowercase();
        RUN.contains(&extension.as_str())
    })
}

fn home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name).map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The link in `line` at the first character of `needle`: its text and
    /// what it opens.
    fn at(line: &str, needle: &str) -> Option<(String, Target)> {
        let text: Vec<char> = line.chars().collect();
        let byte = line.find(needle).unwrap();
        let (range, target) = find(&text, line[..byte].chars().count())?;
        Some((text[range].iter().collect(), target))
    }

    fn url(url: &str) -> Option<(String, Target)> {
        Some((url.into(), Target::Url(url.into())))
    }

    fn file(text: &str, path: &str) -> Option<(String, Target)> {
        Some((text.into(), Target::File(path.into())))
    }

    #[test]
    fn addresses_end_where_the_sentence_goes_on() {
        let line = "→ see (https://a.example/x_(y)?q=1), or http://localhost:5174/.";
        assert_eq!(at(line, "a.example"), url("https://a.example/x_(y)?q=1"));
        assert_eq!(at(line, "localhost"), url("http://localhost:5174/"));
        assert_eq!(at(line, "see"), None);
        assert_eq!(
            at("url=https://a.example", "a.ex"),
            url("https://a.example")
        );
        assert_eq!(at("https://", "https"), None);
    }

    #[test]
    fn only_harmless_addresses_open() {
        assert_eq!(
            of_uri("HTTPS://a.example"),
            Some(Target::Url("HTTPS://a.example".into()))
        );
        assert_eq!(
            of_uri("file:///C:/a%20b/c.rs"),
            Some(Target::File("C:/a b/c.rs".into()))
        );
        assert_eq!(
            of_uri("file://host/home/x"),
            Some(Target::File("/home/x".into()))
        );
        for uri in [
            "ms-msdt:/id",
            "javascript:1",
            "ssh://host",
            "vscode://x",
            "",
        ] {
            assert_eq!(of_uri(uri), None, "{uri}");
        }
    }

    #[test]
    fn what_would_run_is_told_from_what_would_show() {
        let dir = tempfile::tempdir().unwrap();
        for (name, expected) in [
            ("setup.EXE", true),
            ("run.bat", true),
            ("link.lnk", true),
            ("main.rs", false),
            ("page.html", false),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, "").unwrap();
            assert_eq!(runs(&path), expected, "{name}");
        }
        assert!(!runs(dir.path()));
    }

    #[test]
    fn paths_are_told_from_words_and_from_the_line_they_name() {
        assert_eq!(
            at("  --> src/main.rs:12:3", "main"),
            file("src/main.rs:12:3", "src/main.rs")
        );
        assert_eq!(
            at("C:\\a\\b.cs(12,3): error", "b.cs"),
            file("C:\\a\\b.cs(12,3)", "C:\\a\\b.cs")
        );
        assert_eq!(at("(lib/x.ts)", "x.ts"), file("lib/x.ts", "lib/x.ts"));
        assert_eq!(
            at("edit README.md.", "README"),
            file("README.md", "README.md")
        );
        for (line, word) in [
            ("hello world", "hello"),
            ("took 1.25 s", "1.25"),
            ("v2.1.4", "v2"),
            ("...", "."),
            ("a // b", "//"),
        ] {
            assert_eq!(at(line, word), None, "{line}");
        }
    }

    #[test]
    fn a_path_is_a_file_that_is_there() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        let file = dir.path().join("src").join("x.rs");
        std::fs::write(&file, "").unwrap();
        let found = |written: &str, folder: &Path| {
            resolve(written, folder).map(|path| path.canonicalize().unwrap())
        };
        let there = Some(file.canonicalize().unwrap());
        assert_eq!(found("src/x.rs", dir.path()), there);
        assert_eq!(found("b/src/x.rs", dir.path()), there);
        assert_eq!(found(file.to_str().unwrap(), Path::new("/")), there);
        assert_eq!(found("src/y.rs", dir.path()), None);
    }
}
