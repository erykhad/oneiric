//! One changed file's diff against the last commit (ADR 0018): its hunks,
//! each line with its old and new line numbers, as a client draws it.
//!
//! A tracked file's diff is `git diff HEAD -- <path>` (with rename
//! detection when the caller names where it was renamed from), parsed
//! here; an untracked file is read from disk, every line added. Either is
//! cut at [`MAX_DIFF_LINES`] lines or [`MAX_DIFF_BYTES`] of text, and a
//! line longer than [`MAX_LINE_BYTES`] is cut with `…`, so one generated or
//! minified file cannot make the answer huge.

use std::ffi::OsString;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path};

use crate::{Git, GitError};

/// The most lines a diff holds; the rest are left out
/// ([`DiffContent::Text::truncated`]).
pub const MAX_DIFF_LINES: usize = 10_000;
/// The most text, in bytes, a diff's lines hold together.
pub const MAX_DIFF_BYTES: usize = 1024 * 1024;
/// The longest a line's text is kept; a longer one is cut and ends in `…`.
pub const MAX_LINE_BYTES: usize = 2_000;
/// How much of an untracked file is looked at for a NUL byte, as git
/// itself does to call a file binary.
const BINARY_SNIFF_BYTES: usize = 8_000;

/// One file's diff against the last commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Relative to the repository's root, with `/`.
    pub path: String,
    /// Where it was renamed from, when git found the rename.
    pub from: Option<String>,
    pub kind: DiffKind,
    pub content: DiffContent,
}

/// How the file differs, as the diff says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffKind {
    Modified,
    /// New, and known to git (staged).
    Added,
    Deleted,
    Renamed,
    /// New, and not known to git: read from disk.
    Untracked,
}

/// What the diff shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffContent {
    /// Lines changed, in hunks; none when nothing differs any more (or
    /// only the file's mode did).
    Text { hunks: Vec<Hunk>, truncated: bool },
    /// Git calls it binary: there are no lines to show.
    Binary,
}

/// A run of changed lines with the unchanged lines around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// Where the hunk starts in the last commit's file, and how many of
    /// its lines it covers (`@@ -old_start,old_lines …`).
    pub old_start: u32,
    pub old_lines: u32,
    /// Where it starts in the file as it is now, and how many lines.
    pub new_start: u32,
    pub new_lines: u32,
    /// The text git puts after the second `@@` (the enclosing function, if
    /// it found one); empty when none.
    pub section: String,
    pub lines: Vec<DiffLine>,
}

/// One line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Its number in the last commit's file; `None` for an added line.
    pub old: Option<u32>,
    /// Its number in the file as it is now; `None` for a removed line.
    pub new: Option<u32>,
    /// The line without its line ending (`\n` or `\r\n`).
    pub text: String,
    /// It is the file's last line and has no line ending.
    pub no_newline: bool,
}

/// Whether a line was kept, added or removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

/// Whether `path` names something inside a repository: relative, not
/// empty, and never climbing out with `..`.
pub fn is_repo_relative(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

impl Git {
    /// The diff of the file at `path` (relative to the root of the
    /// repository `dir` is in, as a status lists it) against `HEAD`, or
    /// against nothing in a repository with no commit yet. `from` is where
    /// the status says it was renamed from, so git can show it as a
    /// rename. An untracked file is read from disk; a path that differs in
    /// nothing has no hunks.
    pub fn file_diff(
        &self,
        dir: &Path,
        path: &str,
        from: Option<&str>,
    ) -> Result<FileDiff, GitError> {
        for named in std::iter::once(path).chain(from) {
            if !is_repo_relative(named) {
                return Err(GitError::Failed(format!(
                    "{named} is not a path inside the repository"
                )));
            }
        }
        let root = self.root(dir)?;
        let base = if self
            .run(dir, ["rev-parse", "--verify", "--quiet", "HEAD"])
            .is_ok()
        {
            "HEAD".to_owned()
        } else {
            // The empty tree, in this repository's hash: stdin is empty.
            let out = self.run(dir, ["hash-object", "-t", "tree", "--stdin"])?;
            String::from_utf8_lossy(&out).trim().to_owned()
        };
        let mut args: Vec<OsString> = [
            "--no-optional-locks",
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-M",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &base,
            "--",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        args.extend(
            std::iter::once(path)
                .chain(from)
                .map(|named| OsString::from(literal(named))),
        );
        let out = self.run(&root, args)?;
        if let Some(section) = pick(parse(&out)) {
            return Ok(FileDiff {
                path: path.to_owned(),
                from: section.from,
                kind: section.kind,
                content: section.content,
            });
        }
        let listed = self.run(
            &root,
            [
                "--no-optional-locks".to_owned(),
                "ls-files".to_owned(),
                "-z".to_owned(),
                "--others".to_owned(),
                "--exclude-standard".to_owned(),
                "--".to_owned(),
                literal(path),
            ],
        )?;
        if listed.iter().all(|byte| *byte == 0) {
            // Nothing differs (any more): the status was read before.
            return Ok(FileDiff {
                path: path.to_owned(),
                from: None,
                kind: DiffKind::Modified,
                content: DiffContent::Text {
                    hunks: Vec::new(),
                    truncated: false,
                },
            });
        }
        Ok(FileDiff {
            path: path.to_owned(),
            from: None,
            kind: DiffKind::Untracked,
            content: untracked(&root.join(path))?,
        })
    }
}

/// `path` as a pathspec that means exactly that path, from the
/// repository's root.
fn literal(path: &str) -> String {
    format!(":(top,literal){path}")
}

/// One file's part of `git diff` output.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Section {
    kind: DiffKind,
    from: Option<String>,
    content: DiffContent,
}

/// The file asked about, of what `git diff` printed for it (and, for a
/// rename git did not pair up, for where it came from): the part that is
/// not a deletion, if there is one.
fn pick(sections: Vec<Section>) -> Option<Section> {
    let kept = sections
        .iter()
        .position(|section| section.kind != DiffKind::Deleted)
        .unwrap_or(0);
    sections.into_iter().nth(kept)
}

/// How much more a diff may hold.
struct Budget {
    lines: usize,
    bytes: usize,
}

impl Budget {
    fn new() -> Self {
        Self {
            lines: MAX_DIFF_LINES,
            bytes: MAX_DIFF_BYTES,
        }
    }

    /// Take room for a line of `text`; `false` once the diff is full.
    fn take(&mut self, text: &str) -> bool {
        if self.lines == 0 || self.bytes < text.len() {
            self.lines = 0;
            return false;
        }
        self.lines -= 1;
        self.bytes -= text.len();
        true
    }
}

/// A line of a file or of git's output as text: lossy UTF-8, its `\r`
/// dropped, cut at [`MAX_LINE_BYTES`].
fn line_text(bytes: &[u8]) -> String {
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    let mut text = String::from_utf8_lossy(bytes).into_owned();
    if text.len() > MAX_LINE_BYTES {
        let mut end = MAX_LINE_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    text
}

/// Read `git diff` output (unified, `a/` and `b/` prefixes, no colour):
/// each file's part, its kind, and its hunks within the budget.
fn parse(out: &[u8]) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut budget = Budget::new();
    // Line numbers the next old and new lines of the current hunk get.
    let mut old = 0u32;
    let mut new = 0u32;
    let mut in_hunk = false;
    let lines = out.strip_suffix(b"\n").unwrap_or(out);
    for line in lines.split(|byte| *byte == b'\n') {
        if line.starts_with(b"diff --git ") {
            sections.push(Section {
                kind: DiffKind::Modified,
                from: None,
                content: DiffContent::Text {
                    hunks: Vec::new(),
                    truncated: false,
                },
            });
            in_hunk = false;
            continue;
        }
        let Some(section) = sections.last_mut() else {
            continue;
        };
        if let Some(header) = line.strip_prefix(b"@@ ") {
            let Some(hunk) = parse_hunk_header(header) else {
                continue;
            };
            old = hunk.old_start;
            new = hunk.new_start;
            in_hunk = true;
            if let DiffContent::Text { hunks, truncated } = &mut section.content {
                if budget.lines == 0 {
                    *truncated = true;
                } else {
                    hunks.push(hunk);
                }
            }
            continue;
        }
        if !in_hunk {
            if line.starts_with(b"new file mode") {
                section.kind = DiffKind::Added;
            } else if line.starts_with(b"deleted file mode") {
                section.kind = DiffKind::Deleted;
            } else if let Some(from) = line.strip_prefix(b"rename from ") {
                section.kind = DiffKind::Renamed;
                section.from = Some(String::from_utf8_lossy(from).into_owned());
            } else if line.starts_with(b"Binary files ") || line.starts_with(b"GIT binary patch") {
                section.content = DiffContent::Binary;
            }
            continue;
        }
        let DiffContent::Text { hunks, truncated } = &mut section.content else {
            continue;
        };
        if line.starts_with(b"\\") {
            // "\ No newline at end of file": of the line before.
            if let Some(last) = hunks.last_mut().and_then(|hunk| hunk.lines.last_mut()) {
                last.no_newline = true;
            }
            continue;
        }
        let (kind, rest) = match line.split_first() {
            Some((b'+', rest)) => (LineKind::Added, rest),
            Some((b'-', rest)) => (LineKind::Removed, rest),
            Some((_, rest)) => (LineKind::Context, rest),
            // A context line whose space something stripped.
            None => (LineKind::Context, line),
        };
        let (old_number, new_number) = match kind {
            LineKind::Context => (Some(old), Some(new)),
            LineKind::Added => (None, Some(new)),
            LineKind::Removed => (Some(old), None),
        };
        if old_number.is_some() {
            old = old.saturating_add(1);
        }
        if new_number.is_some() {
            new = new.saturating_add(1);
        }
        let text = line_text(rest);
        let Some(hunk) = hunks.last_mut() else {
            continue;
        };
        if !budget.take(&text) {
            *truncated = true;
            continue;
        }
        hunk.lines.push(DiffLine {
            kind,
            old: old_number,
            new: new_number,
            text,
            no_newline: false,
        });
    }
    sections
}

/// Read what follows `@@ ` in a hunk header: `-a[,b] +c[,d] @@ section`.
fn parse_hunk_header(header: &[u8]) -> Option<Hunk> {
    let header = String::from_utf8_lossy(header);
    let (ranges, section) = header.split_once("@@")?;
    let mut ranges = ranges.split_whitespace();
    let (old_start, old_lines) = parse_range(ranges.next()?.strip_prefix('-')?)?;
    let (new_start, new_lines) = parse_range(ranges.next()?.strip_prefix('+')?)?;
    Some(Hunk {
        old_start,
        old_lines,
        new_start,
        new_lines,
        section: section.trim().to_owned(),
        lines: Vec::new(),
    })
}

/// `start[,count]`; a count left out is 1.
fn parse_range(range: &str) -> Option<(u32, u32)> {
    match range.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((range.parse().ok()?, 1)),
    }
}

/// An untracked file's content as one hunk of added lines; a symbolic
/// link as its target, as git would store it, never what it points at.
fn untracked(path: &Path) -> Result<DiffContent, GitError> {
    let failed = |source| GitError::Copy {
        path: path.to_owned(),
        source,
    };
    let metadata = fs::symlink_metadata(path).map_err(failed)?;
    let (bytes, cut) = if metadata.file_type().is_symlink() {
        let target = fs::read_link(path).map_err(failed)?;
        // Git keeps a link's target with no line ending.
        let target = target.to_string_lossy().replace('\\', "/");
        (target.into_bytes(), false)
    } else if metadata.is_dir() {
        return Err(GitError::Failed(format!(
            "{} is a folder (a repository of its own?)",
            path.display()
        )));
    } else {
        let limit = MAX_DIFF_BYTES + 1;
        let mut bytes = Vec::new();
        fs::File::open(path)
            .and_then(|file| file.take(limit as u64).read_to_end(&mut bytes))
            .map_err(failed)?;
        let cut = bytes.len() > MAX_DIFF_BYTES;
        (bytes, cut)
    };
    if bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
        return Ok(DiffContent::Binary);
    }
    Ok(added_lines(&bytes, cut))
}

/// Every line of `bytes` added, as one hunk; `cut`: `bytes` is only the
/// start of the file, so its last, partial line is left out.
fn added_lines(bytes: &[u8], cut: bool) -> DiffContent {
    if bytes.is_empty() {
        return DiffContent::Text {
            hunks: Vec::new(),
            truncated: false,
        };
    }
    let terminated = bytes.ends_with(b"\n");
    let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let mut pieces: Vec<&[u8]> = body.split(|byte| *byte == b'\n').collect();
    let mut truncated = false;
    if cut && !terminated {
        pieces.pop();
        truncated = true;
    }
    let mut budget = Budget::new();
    let mut lines = Vec::new();
    for (index, piece) in pieces.iter().enumerate() {
        let text = line_text(piece);
        if !budget.take(&text) {
            truncated = true;
            break;
        }
        lines.push(DiffLine {
            kind: LineKind::Added,
            old: None,
            new: Some(u32::try_from(index + 1).unwrap_or(u32::MAX)),
            text,
            no_newline: false,
        });
    }
    if !terminated
        && !truncated
        && let Some(last) = lines.last_mut()
    {
        last.no_newline = true;
    }
    let new_lines = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    DiffContent::Text {
        hunks: vec![Hunk {
            old_start: 0,
            old_lines: 0,
            new_start: 1,
            new_lines,
            section: String::new(),
            lines,
        }],
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git() -> Git {
        Git::find().unwrap()
    }

    /// A repository with one commit on `main`; line endings kept as
    /// written.
    fn repo(files: &[(&str, &[u8])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let git = git();
        let root = dir.path();
        git.run(root, ["init", "-q", "-b", "main"]).unwrap();
        git.run(root, ["config", "user.email", "test@example.com"])
            .unwrap();
        git.run(root, ["config", "user.name", "Test"]).unwrap();
        git.run(root, ["config", "core.autocrlf", "false"]).unwrap();
        for (path, content) in files {
            write(root, path, content);
        }
        git.run(root, ["add", "-A"]).unwrap();
        git.run(root, ["commit", "-q", "--allow-empty", "-m", "first"])
            .unwrap();
        dir
    }

    fn write(root: &Path, path: &str, content: &[u8]) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn diff(root: &Path, path: &str, from: Option<&str>) -> FileDiff {
        git().file_diff(root, path, from).unwrap()
    }

    fn hunks(diff: &FileDiff) -> &[Hunk] {
        match &diff.content {
            DiffContent::Text { hunks, .. } => hunks,
            DiffContent::Binary => panic!("binary: {diff:?}"),
        }
    }

    fn line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old,
            new,
            text: text.into(),
            no_newline: false,
        }
    }

    const TEN: &[u8] = b"1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";

    #[test]
    fn a_modified_file_has_hunks_with_old_and_new_numbers() {
        let twenty: String = (1..=20).map(|i| format!("{i}\n")).collect();
        let dir = repo(&[("src/a.txt", twenty.as_bytes())]);
        let changed = twenty.replace("\n4\n", "\nfour\n") + "21\n";
        write(dir.path(), "src/a.txt", changed.as_bytes());
        let diff = diff(dir.path(), "src/a.txt", None);
        assert_eq!(diff.kind, DiffKind::Modified);
        assert_eq!(diff.path, "src/a.txt");
        let hunks = hunks(&diff);
        assert_eq!(hunks.len(), 2, "{hunks:#?}");
        let first = &hunks[0];
        assert_eq!(
            (
                first.old_start,
                first.old_lines,
                first.new_start,
                first.new_lines
            ),
            (1, 7, 1, 7)
        );
        use LineKind::*;
        assert_eq!(first.lines[2], line(Context, Some(3), Some(3), "3"));
        assert_eq!(first.lines[3], line(Removed, Some(4), None, "4"));
        assert_eq!(first.lines[4], line(Added, None, Some(4), "four"));
        assert_eq!(first.lines[5], line(Context, Some(5), Some(5), "5"));
        let last = hunks[1].lines.last().unwrap();
        assert_eq!(*last, line(Added, None, Some(21), "21"));
    }

    #[test]
    fn the_hunk_header_keeps_the_enclosing_function() {
        let mut before = b"fn main() {\n".to_vec();
        for i in 0..10 {
            before.extend_from_slice(format!("    let x{i} = {i};\n").as_bytes());
        }
        before.extend_from_slice(b"}\n");
        let dir = repo(&[("main.rs", &before)]);
        let after = String::from_utf8(before)
            .unwrap()
            .replace("x8 = 8", "x8 = 80");
        write(dir.path(), "main.rs", after.as_bytes());
        let diff = diff(dir.path(), "main.rs", None);
        assert_eq!(hunks(&diff)[0].section, "fn main() {");
    }

    #[test]
    fn a_missing_newline_at_the_end_is_marked_on_its_line() {
        let dir = repo(&[("a.txt", b"one\ntwo\n")]);
        write(dir.path(), "a.txt", b"one\ntwo\nthree");
        let diff = diff(dir.path(), "a.txt", None);
        let lines = &hunks(&diff)[0].lines;
        let last = lines.last().unwrap();
        assert_eq!(last.text, "three");
        assert!(last.no_newline, "{lines:#?}");
        assert!(lines.iter().rev().skip(1).all(|line| !line.no_newline));
    }

    #[test]
    fn crlf_lines_lose_their_carriage_return() {
        let dir = repo(&[("w.txt", b"one\r\ntwo\r\n")]);
        write(dir.path(), "w.txt", b"one\r\nTWO\r\n");
        let diff = diff(dir.path(), "w.txt", None);
        let lines = &hunks(&diff)[0].lines;
        assert!(
            lines.iter().all(|line| !line.text.contains('\r')),
            "{lines:#?}"
        );
        assert_eq!(lines[0], line(LineKind::Context, Some(1), Some(1), "one"));
        assert_eq!(lines[2], line(LineKind::Added, None, Some(2), "TWO"));
    }

    #[test]
    fn a_staged_rename_shows_where_it_came_from_and_what_changed() {
        let dir = repo(&[("old.txt", TEN)]);
        let root = dir.path();
        git().run(root, ["mv", "old.txt", "new.txt"]).unwrap();
        write(root, "new.txt", b"1\n2\n3\n4\n5\n6\n7\n8\n9\nten\n");
        let diff = diff(root, "new.txt", Some("old.txt"));
        assert_eq!(diff.kind, DiffKind::Renamed);
        assert_eq!(diff.from.as_deref(), Some("old.txt"));
        let lines = &hunks(&diff)[0].lines;
        assert!(lines.contains(&line(LineKind::Removed, Some(10), None, "10")));
        assert!(lines.contains(&line(LineKind::Added, None, Some(10), "ten")));
    }

    #[test]
    fn a_rename_git_cannot_pair_shows_the_new_file() {
        let dir = repo(&[("old.txt", TEN)]);
        let root = dir.path();
        git().run(root, ["mv", "old.txt", "new.txt"]).unwrap();
        write(root, "new.txt", b"entirely\ndifferent\n");
        let diff = diff(root, "new.txt", Some("old.txt"));
        assert_eq!(diff.kind, DiffKind::Added);
        assert_eq!(hunks(&diff)[0].lines.len(), 2);
    }

    #[test]
    fn a_binary_file_has_no_lines() {
        let dir = repo(&[("logo.png", b"\x89PNG\0\0\0\x01")]);
        write(dir.path(), "logo.png", b"\x89PNG\0\0\0\x02");
        assert_eq!(
            diff(dir.path(), "logo.png", None).content,
            DiffContent::Binary
        );
        write(dir.path(), "new.bin", b"a\0b");
        let untracked = diff(dir.path(), "new.bin", None);
        assert_eq!(untracked.kind, DiffKind::Untracked);
        assert_eq!(untracked.content, DiffContent::Binary);
    }

    #[test]
    fn a_deleted_file_is_all_removed_lines() {
        let dir = repo(&[("gone.txt", b"a\nb\n")]);
        fs::remove_file(dir.path().join("gone.txt")).unwrap();
        let diff = diff(dir.path(), "gone.txt", None);
        assert_eq!(diff.kind, DiffKind::Deleted);
        assert_eq!(
            hunks(&diff)[0].lines,
            [
                line(LineKind::Removed, Some(1), None, "a"),
                line(LineKind::Removed, Some(2), None, "b"),
            ]
        );
    }

    #[test]
    fn a_staged_new_file_is_added() {
        let dir = repo(&[]);
        write(dir.path(), "new.txt", b"x\n");
        git().run(dir.path(), ["add", "new.txt"]).unwrap();
        let diff = diff(dir.path(), "new.txt", None);
        assert_eq!(diff.kind, DiffKind::Added);
        assert_eq!(
            hunks(&diff)[0].lines,
            [line(LineKind::Added, None, Some(1), "x")]
        );
    }

    #[test]
    fn an_untracked_file_is_read_from_disk_every_line_added() {
        let dir = repo(&[]);
        write(dir.path(), "src/new.rs", b"fn main() {}\r\n\nlast");
        let diff = diff(dir.path(), "src/new.rs", None);
        assert_eq!(diff.kind, DiffKind::Untracked);
        let hunk = &hunks(&diff)[0];
        assert_eq!(
            (
                hunk.old_start,
                hunk.old_lines,
                hunk.new_start,
                hunk.new_lines
            ),
            (0, 0, 1, 3)
        );
        assert_eq!(
            hunk.lines[0],
            line(LineKind::Added, None, Some(1), "fn main() {}")
        );
        assert_eq!(hunk.lines[1], line(LineKind::Added, None, Some(2), ""));
        assert!(hunk.lines[2].no_newline);
    }

    #[test]
    fn an_empty_untracked_file_has_no_hunks() {
        let dir = repo(&[]);
        write(dir.path(), "empty.txt", b"");
        let diff = diff(dir.path(), "empty.txt", None);
        assert_eq!(diff.kind, DiffKind::Untracked);
        assert!(hunks(&diff).is_empty());
    }

    #[test]
    fn a_file_that_no_longer_differs_has_no_hunks() {
        let dir = repo(&[("a.txt", b"a\n")]);
        let diff = diff(dir.path(), "a.txt", None);
        assert_eq!(diff.kind, DiffKind::Modified);
        assert!(hunks(&diff).is_empty());
        let ignored = repo(&[(".gitignore", b"*.log\n")]);
        write(ignored.path(), "out.log", b"x\n");
        assert!(
            hunks(&self::diff(ignored.path(), "out.log", None)).is_empty(),
            "an ignored file is not read"
        );
    }

    #[test]
    fn paths_are_from_the_repositorys_root_even_in_a_subfolder() {
        let dir = repo(&[("src/a.txt", b"a\n"), ("top.txt", b"t\n")]);
        write(dir.path(), "top.txt", b"T\n");
        let diff = diff(&dir.path().join("src"), "top.txt", None);
        assert_eq!(hunks(&diff)[0].lines.len(), 2);
    }

    #[test]
    fn a_path_with_glob_characters_means_only_itself() {
        let dir = repo(&[("[a].txt", b"x\n"), ("a.txt", b"y\n")]);
        write(dir.path(), "a.txt", b"Y\n");
        assert!(hunks(&diff(dir.path(), "[a].txt", None)).is_empty());
    }

    #[test]
    fn a_repository_with_no_commit_diffs_against_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git().run(root, ["init", "-q"]).unwrap();
        write(root, "staged.txt", b"s\n");
        git().run(root, ["add", "staged.txt"]).unwrap();
        let diff = diff(root, "staged.txt", None);
        assert_eq!(diff.kind, DiffKind::Added);
        assert_eq!(
            hunks(&diff)[0].lines,
            [line(LineKind::Added, None, Some(1), "s")]
        );
    }

    #[test]
    fn a_path_outside_the_repository_is_refused() {
        let dir = repo(&[]);
        for path in ["../secret", "/etc/passwd", "", "a/../../b"] {
            let err = git().file_diff(dir.path(), path, None).unwrap_err();
            assert!(matches!(err, GitError::Failed(_)), "{path}: {err}");
        }
        assert!(git().file_diff(dir.path(), "a", Some("../b")).is_err());
    }

    #[test]
    fn outside_a_repository_it_fails_with_what_git_said() {
        let plain = tempfile::tempdir().unwrap();
        let err = git().file_diff(plain.path(), "a", None).unwrap_err();
        assert!(
            matches!(&err, GitError::Failed(message) if message.contains("not a git repository")),
            "{err}"
        );
    }

    #[test]
    fn a_long_diff_is_cut_at_the_line_cap() {
        let many: String = (0..MAX_DIFF_LINES + 50).map(|i| format!("{i}\n")).collect();
        let dir = repo(&[]);
        write(dir.path(), "many.txt", many.as_bytes());
        let diff = diff(dir.path(), "many.txt", None);
        let DiffContent::Text { hunks, truncated } = &diff.content else {
            panic!();
        };
        assert!(truncated);
        assert_eq!(hunks[0].lines.len(), MAX_DIFF_LINES);
        git().run(dir.path(), ["add", "many.txt"]).unwrap();
        let staged = self::diff(dir.path(), "many.txt", None);
        let DiffContent::Text { hunks, truncated } = &staged.content else {
            panic!();
        };
        assert!(truncated, "a tracked diff is cut too");
        assert_eq!(hunks[0].lines.len(), MAX_DIFF_LINES);
    }

    #[test]
    fn a_very_long_line_is_cut_with_an_ellipsis() {
        let dir = repo(&[]);
        let long = "é".repeat(MAX_LINE_BYTES);
        write(dir.path(), "min.js", long.as_bytes());
        let diff = diff(dir.path(), "min.js", None);
        let text = &hunks(&diff)[0].lines[0].text;
        assert!(text.ends_with('…'));
        assert!(text.len() <= MAX_LINE_BYTES + '…'.len_utf8());
    }

    #[test]
    fn hunk_headers_are_read_with_or_without_counts() {
        let hunk = parse_hunk_header(b"-3 +4,0 @@ fn x()").unwrap();
        assert_eq!(
            (
                hunk.old_start,
                hunk.old_lines,
                hunk.new_start,
                hunk.new_lines
            ),
            (3, 1, 4, 0)
        );
        assert_eq!(hunk.section, "fn x()");
        assert!(parse_hunk_header(b"nonsense").is_none());
    }

    #[test]
    fn output_with_an_empty_context_line_keeps_counting() {
        let out = b"diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,3 +1,3 @@\n a\n\n-b\n+c\n";
        let sections = parse(out);
        let DiffContent::Text { hunks, .. } = &sections[0].content else {
            panic!();
        };
        assert_eq!(
            hunks[0].lines[1],
            line(LineKind::Context, Some(2), Some(2), "")
        );
        assert_eq!(
            hunks[0].lines[2],
            line(LineKind::Removed, Some(3), None, "b")
        );
    }

    #[test]
    fn repo_relative_paths() {
        assert!(is_repo_relative("src/a.rs"));
        assert!(is_repo_relative("./a"));
        assert!(!is_repo_relative("../a"));
        assert!(!is_repo_relative("/a"));
        assert!(!is_repo_relative(""));
        #[cfg(windows)]
        assert!(!is_repo_relative("C:\\a"));
    }
}
