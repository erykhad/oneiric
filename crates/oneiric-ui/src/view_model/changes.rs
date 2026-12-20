//! The review pane's Changes tab (ADR 0015; the design canvas's ConvEdits
//! board): the selected thread's git status, as the daemon reads it from
//! the thread's working folder and sends it ([`WireGitStatus`]).
//!
//! The daemon says which branch is checked out, how far it is from its
//! upstream and how each file differs; this model keeps the latest status
//! of the thread shown and lays it out: a header with the branch, then the
//! tracked files and the untracked ones, each section under its title and
//! count, each file as its name, its folder and the lines it adds and
//! removes. With nothing to list it says why.
//!
//! A file opens under its row, as the canvas's GitReviewChanges board
//! draws it (ADR 0018): its diff against the last commit, which the
//! daemon reads when asked ([`DiffRequest`]), as hunks of numbered lines
//! in the same list. Clicking a line selects it and shift-clicking
//! another selects the lines between, within one file. Commenting on a
//! selection needs a pull request, which comes later, so there is no
//! comment action yet.

use oneiric_protocol::ThreadId;
use oneiric_protocol::git::{
    WireChangeKind, WireChangedFile, WireDiffContent, WireFileDiff, WireGitStatus, WireLineKind,
};

use super::Tone;

/// The header's refresh button.
pub const REFRESH_LABEL: &str = "Refresh changes";
/// What the tab says once the thread's folder is clean.
pub const CLEAN_LABEL: &str = "No changes";
/// What it says until the status comes.
pub const READING_LABEL: &str = "Reading changes…";
/// What it says for a thread in no project.
pub const NO_PROJECT_LABEL: &str = "No project, so no changes to show";
/// What it says for a folder in no repository.
pub const NOT_A_REPOSITORY_LABEL: &str = "Not a git repository";
/// The header's branch while the head is detached.
pub const DETACHED_LABEL: &str = "Detached HEAD";
/// What an open file says until its diff comes.
pub const READING_DIFF_LABEL: &str = "Reading diff…";
/// What an open binary file says.
pub const BINARY_LABEL: &str = "Binary file not shown";
/// What an open file says when no line differs (any more).
pub const NO_LINE_CHANGES_LABEL: &str = "No line changes";
/// The note after a file's last line when it has no line ending.
pub const NO_NEWLINE_LABEL: &str = "No newline at end of file";
/// The note after a diff the daemon cut.
pub const TRUNCATED_LABEL: &str = "Diff too long: the rest is not shown";

/// The header over the files: the branch and how far it is from its
/// upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangesHeader {
    pub branch: String,
    /// How far it is from its upstream ("↑2 ↓1"), or that the upstream is
    /// gone; `None` with no upstream, or none to say (in step with it).
    pub sync: Option<String>,
    /// The upstream's name, for the header's tooltip.
    pub upstream: Option<String>,
}

/// What the tab's body shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangesBody {
    /// A line saying why there is nothing to list.
    Empty(String),
    /// The files ([`ChangesModel::rows`]).
    Files,
}

/// One row of the list, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeRow {
    /// A section's title and how many files it holds: "Tracked 2".
    Section {
        title: &'static str,
        count: usize,
    },
    File(FileRow),
    /// A row of an open file's diff, under the file's row.
    Diff(DiffRow),
    /// How many files the daemon left out: "12 more files".
    Omitted(String),
}

/// A row of an open file's diff. The rows of one file sit in one box:
/// `top` is its first row and `bottom` its last.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    pub kind: DiffRowKind,
    pub top: bool,
    pub bottom: bool,
}

/// What a diff row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffRowKind {
    /// A muted line: the diff is being read, is binary, has no lines, was
    /// cut, or the line above has no line ending; or why it could not be
    /// read (`error`).
    Note {
        text: String,
        error: bool,
    },
    /// A hunk's header, as git writes it: "@@ -1,7 +1,8 @@ fn main()".
    Hunk {
        header: String,
    },
    Line(DiffLineRow),
}

/// One line of a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLineRow {
    /// The file it belongs to, and its index among the file's lines
    /// (hunk headers and notes not counted), to select it by.
    pub path: String,
    pub index: usize,
    pub kind: WireLineKind,
    /// Its number in the last commit's file and in the file now; empty
    /// where it has none.
    pub old: String,
    pub new: String,
    pub text: String,
    /// How many digits the file's widest line number has, so every row
    /// of the file gives its gutters one width.
    pub digits: usize,
    pub selected: bool,
}

/// A diff to ask the daemon for: a file of a thread, and where it was
/// renamed from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRequest {
    pub thread_id: ThreadId,
    pub path: String,
    pub from: Option<String>,
}

/// An open file's diff.
#[derive(Debug, Clone, PartialEq, Eq)]
enum DiffState {
    Reading,
    Read(WireFileDiff),
    Failed(String),
}

/// A file open under its row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Opened {
    path: String,
    diff: DiffState,
}

/// The lines selected in one file: from where the selection started to
/// where it was extended, either way round.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Selection {
    path: String,
    anchor: usize,
    head: usize,
}

impl Selection {
    fn contains(&self, path: &str, index: usize) -> bool {
        self.path == path
            && (self.anchor.min(self.head)..=self.anchor.max(self.head)).contains(&index)
    }
}

/// What a file's row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    /// The file's name.
    pub name: String,
    /// The folder it is in, relative to the repository's root; empty at
    /// the root.
    pub folder: String,
    /// The whole path, and where it was renamed from, for the tooltip.
    pub title: String,
    pub badge: Badge,
    /// Lines added and removed ("+6", "−2"), when the daemon counted them.
    pub lines: Option<(String, String)>,
    /// The path, to open the file by.
    pub path: String,
    /// Whether its diff is open under it.
    pub open: bool,
}

/// The mark before a file's name: its kind, in its tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge {
    Modified,
    Added,
    Deleted,
    Renamed,
    Conflicted,
}

impl Badge {
    pub fn tone(self) -> Tone {
        match self {
            Badge::Modified => Tone::Modified,
            Badge::Added => Tone::Added,
            Badge::Deleted => Tone::Deleted,
            Badge::Renamed => Tone::Info,
            Badge::Conflicted => Tone::Error,
        }
    }

    /// What the mark means, for the row's tooltip.
    pub fn label(self) -> &'static str {
        match self {
            Badge::Modified => "Modified",
            Badge::Added => "Added",
            Badge::Deleted => "Deleted",
            Badge::Renamed => "Renamed",
            Badge::Conflicted => "Conflicted",
        }
    }
}

/// The selected thread's git status, as the daemon last sent it, and the
/// files open under their rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangesModel {
    thread_id: Option<ThreadId>,
    status: Option<WireGitStatus>,
    /// Open files, in the order they were opened.
    opened: Vec<Opened>,
    selection: Option<Selection>,
    /// The list's rows, laid out again whenever something above changes,
    /// not on every frame: an open diff may have thousands.
    rows: Vec<ChangeRow>,
}

impl ChangesModel {
    /// Show `thread_id`'s status (or none): what was shown goes, open
    /// files with it. Showing the same thread again keeps it.
    pub fn show(&mut self, thread_id: Option<ThreadId>) {
        if self.thread_id != thread_id {
            *self = Self {
                thread_id,
                ..Self::default()
            };
        }
    }

    pub fn thread_id(&self) -> Option<ThreadId> {
        self.thread_id
    }

    /// The status last read for the thread shown.
    pub fn status(&self) -> Option<&WireGitStatus> {
        self.status.as_ref()
    }

    /// The daemon read `thread_id`'s status: it replaces what is shown, if
    /// that thread is shown. An open file the status no longer lists
    /// closes; the diffs of those it still lists are read again, and are
    /// returned to ask for (what they showed stays until they come).
    pub fn set(&mut self, thread_id: ThreadId, status: WireGitStatus) -> Vec<DiffRequest> {
        if self.thread_id != Some(thread_id) {
            return Vec::new();
        }
        self.status = Some(status);
        let listed: Vec<String> = self.files().map(|file| file.path.clone()).collect();
        self.opened.retain(|opened| listed.contains(&opened.path));
        if let Some(selection) = &self.selection
            && !self.is_open(&selection.path)
        {
            self.selection = None;
        }
        self.layout();
        self.opened
            .iter()
            .filter_map(|opened| self.request(&opened.path))
            .collect()
    }

    /// Open the file at `path` under its row, or close it if it is open.
    /// Opening returns the diff to ask the daemon for.
    pub fn toggle_file(&mut self, path: &str) -> Option<DiffRequest> {
        if self.is_open(path) {
            self.opened.retain(|opened| opened.path != path);
            if self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.path == path)
            {
                self.selection = None;
            }
            self.layout();
            return None;
        }
        let request = self.request(path)?;
        self.opened.push(Opened {
            path: path.to_owned(),
            diff: DiffState::Reading,
        });
        self.layout();
        Some(request)
    }

    /// The daemon answered for `path` of `thread_id`: its diff, or why
    /// there is none. Kept only while that file is open. A selection in
    /// it stays only if the diff did not change.
    pub fn diff_read(
        &mut self,
        thread_id: ThreadId,
        path: &str,
        read: Result<WireFileDiff, String>,
    ) {
        if self.thread_id != Some(thread_id) {
            return;
        }
        let Some(opened) = self.opened.iter_mut().find(|opened| opened.path == path) else {
            return;
        };
        let diff = match read {
            Ok(diff) => DiffState::Read(diff),
            Err(reason) => DiffState::Failed(reason),
        };
        if opened.diff != diff {
            opened.diff = diff;
            if self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.path == path)
            {
                self.selection = None;
            }
        }
        self.layout();
    }

    /// The line at `index` of the open file at `path` was clicked: it is
    /// selected alone, or, with `extend` (shift held) and a selection in
    /// that file, the selection runs from where it started to it.
    /// Clicking the one line selected again clears the selection.
    pub fn click_line(&mut self, path: &str, index: usize, extend: bool) {
        self.selection = match self.selection.take() {
            Some(selection) if extend && selection.path == path => Some(Selection {
                head: index,
                ..selection
            }),
            Some(selection)
                if selection.path == path
                    && selection.anchor == index
                    && selection.head == index =>
            {
                None
            }
            _ => Some(Selection {
                path: path.to_owned(),
                anchor: index,
                head: index,
            }),
        };
        self.layout();
    }

    /// The selected lines: the file, and the first and last line's index
    /// among its lines.
    pub fn selection(&self) -> Option<(&str, usize, usize)> {
        self.selection.as_ref().map(|selection| {
            (
                selection.path.as_str(),
                selection.anchor.min(selection.head),
                selection.anchor.max(selection.head),
            )
        })
    }

    fn is_open(&self, path: &str) -> bool {
        self.opened.iter().any(|opened| opened.path == path)
    }

    /// The files the status lists.
    fn files(&self) -> impl Iterator<Item = &WireChangedFile> {
        match &self.status {
            Some(WireGitStatus::Repository(repo)) => repo.files.iter(),
            _ => [].iter(),
        }
    }

    /// The request for `path`'s diff, if the status lists it.
    fn request(&self, path: &str) -> Option<DiffRequest> {
        let thread_id = self.thread_id?;
        let file = self.files().find(|file| file.path == path)?;
        Some(DiffRequest {
            thread_id,
            path: file.path.clone(),
            from: file.from.clone(),
        })
    }

    /// The header, once the thread's folder is in a repository.
    pub fn header(&self) -> Option<ChangesHeader> {
        let Some(WireGitStatus::Repository(repo)) = &self.status else {
            return None;
        };
        let upstream = repo.upstream.as_ref();
        let sync = upstream.and_then(|upstream| {
            if upstream.gone {
                return Some("upstream gone".to_owned());
            }
            let parts: Vec<String> = [("↑", upstream.ahead), ("↓", upstream.behind)]
                .into_iter()
                .filter(|(_, count)| *count > 0)
                .map(|(arrow, count)| format!("{arrow}{count}"))
                .collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        });
        Some(ChangesHeader {
            branch: repo
                .branch
                .clone()
                .unwrap_or_else(|| DETACHED_LABEL.to_owned()),
            sync,
            upstream: upstream.map(|upstream| upstream.name.clone()),
        })
    }

    /// How many files differ, for the header; `None` until the status says.
    pub fn count(&self) -> Option<usize> {
        match &self.status {
            Some(WireGitStatus::Repository(repo)) => {
                Some(repo.files.len() + usize::try_from(repo.omitted).unwrap_or(usize::MAX))
            }
            _ => None,
        }
    }

    /// What the body shows: the files, or why there are none.
    pub fn body(&self) -> ChangesBody {
        match &self.status {
            None => ChangesBody::Empty(READING_LABEL.to_owned()),
            Some(WireGitStatus::NoProject) => ChangesBody::Empty(NO_PROJECT_LABEL.to_owned()),
            Some(WireGitStatus::NotARepository) => {
                ChangesBody::Empty(NOT_A_REPOSITORY_LABEL.to_owned())
            }
            Some(WireGitStatus::Unavailable { message }) => {
                ChangesBody::Empty(format!("Git status unavailable: {message}"))
            }
            Some(WireGitStatus::Repository(repo)) if repo.files.is_empty() => {
                ChangesBody::Empty(CLEAN_LABEL.to_owned())
            }
            Some(WireGitStatus::Repository(_)) => ChangesBody::Files,
        }
    }

    /// The list's rows: the tracked files, then the untracked ones, each
    /// section under its title, in the daemon's order (by path), each open
    /// file's diff under it; then how many it left out.
    pub fn rows(&self) -> &[ChangeRow] {
        &self.rows
    }

    /// Lay the rows out again.
    fn layout(&mut self) {
        self.rows = self.lay_out();
    }

    fn lay_out(&self) -> Vec<ChangeRow> {
        let Some(WireGitStatus::Repository(repo)) = &self.status else {
            return Vec::new();
        };
        let (untracked, tracked): (Vec<_>, Vec<_>) = repo
            .files
            .iter()
            .partition(|file| file.kind == WireChangeKind::Untracked);
        let mut rows = Vec::new();
        for (title, files) in [("Tracked", tracked), ("Untracked", untracked)] {
            if files.is_empty() {
                continue;
            }
            rows.push(ChangeRow::Section {
                title,
                count: files.len(),
            });
            for file in files {
                let opened = self.opened.iter().find(|opened| opened.path == file.path);
                rows.push(ChangeRow::File(FileRow {
                    open: opened.is_some(),
                    ..file_row(file)
                }));
                if let Some(opened) = opened {
                    rows.extend(
                        diff_rows(opened, self.selection.as_ref())
                            .into_iter()
                            .map(ChangeRow::Diff),
                    );
                }
            }
        }
        match repo.omitted {
            0 => {}
            1 => rows.push(ChangeRow::Omitted("1 more file".to_owned())),
            more => rows.push(ChangeRow::Omitted(format!("{more} more files"))),
        }
        rows
    }
}

fn file_row(file: &WireChangedFile) -> FileRow {
    let (folder, name) = match file.path.rsplit_once('/') {
        Some((folder, name)) => (folder.to_owned(), name.to_owned()),
        None => (String::new(), file.path.clone()),
    };
    let badge = match file.kind {
        WireChangeKind::Modified => Badge::Modified,
        WireChangeKind::Added | WireChangeKind::Untracked => Badge::Added,
        WireChangeKind::Deleted => Badge::Deleted,
        WireChangeKind::Renamed => Badge::Renamed,
        WireChangeKind::Conflicted => Badge::Conflicted,
    };
    let title = match &file.from {
        Some(from) => format!("{}: {from} → {}", badge.label(), file.path),
        None => format!("{}: {}", badge.label(), file.path),
    };
    let lines = match (file.added, file.removed) {
        (Some(added), Some(removed)) => Some((format!("+{added}"), format!("−{removed}"))),
        _ => None,
    };
    FileRow {
        name,
        folder,
        title,
        badge,
        lines,
        path: file.path.clone(),
        open: false,
    }
}

/// An open file's rows: a note while it is read, binary, has no lines or
/// failed; else each hunk's header and lines, a note after a line with no
/// line ending, and one after a diff the daemon cut.
fn diff_rows(opened: &Opened, selection: Option<&Selection>) -> Vec<DiffRow> {
    let note = |text: &str, error: bool| DiffRowKind::Note {
        text: text.to_owned(),
        error,
    };
    let kinds = match &opened.diff {
        DiffState::Reading => vec![note(READING_DIFF_LABEL, false)],
        DiffState::Failed(reason) => {
            vec![note(&format!("Could not read the diff: {reason}"), true)]
        }
        DiffState::Read(WireFileDiff {
            content: WireDiffContent::Binary,
            ..
        }) => vec![note(BINARY_LABEL, false)],
        DiffState::Read(WireFileDiff {
            content: WireDiffContent::Text { hunks, .. },
            ..
        }) if hunks.iter().all(|hunk| hunk.lines.is_empty()) => {
            vec![note(NO_LINE_CHANGES_LABEL, false)]
        }
        DiffState::Read(WireFileDiff {
            content: WireDiffContent::Text { hunks, truncated },
            ..
        }) => {
            let widest = hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .flat_map(|line| [line.old, line.new])
                .flatten()
                .max()
                .unwrap_or(0);
            let digits = widest.to_string().len();
            let mut kinds = Vec::new();
            let mut index = 0;
            for hunk in hunks {
                let range = |start: u32, lines: u32| {
                    if lines == 1 {
                        start.to_string()
                    } else {
                        format!("{start},{lines}")
                    }
                };
                let header = format!(
                    "@@ -{} +{} @@",
                    range(hunk.old_start, hunk.old_lines),
                    range(hunk.new_start, hunk.new_lines)
                );
                kinds.push(DiffRowKind::Hunk {
                    header: if hunk.section.is_empty() {
                        header
                    } else {
                        format!("{header} {}", hunk.section)
                    },
                });
                for line in &hunk.lines {
                    let number =
                        |number: Option<u32>| number.map(|n| n.to_string()).unwrap_or_default();
                    kinds.push(DiffRowKind::Line(DiffLineRow {
                        path: opened.path.clone(),
                        index,
                        kind: line.kind,
                        old: number(line.old),
                        new: number(line.new),
                        text: line.text.clone(),
                        digits,
                        selected: selection
                            .is_some_and(|selection| selection.contains(&opened.path, index)),
                    }));
                    if line.no_newline {
                        kinds.push(note(NO_NEWLINE_LABEL, false));
                    }
                    index += 1;
                }
            }
            if *truncated {
                kinds.push(note(TRUNCATED_LABEL, false));
            }
            kinds
        }
    };
    let last = kinds.len().saturating_sub(1);
    kinds
        .into_iter()
        .enumerate()
        .map(|(at, kind)| DiffRow {
            kind,
            top: at == 0,
            bottom: at == last,
        })
        .collect()
}

/// A status for the gallery and tests: a thread's branch two ahead of
/// `origin/main`, two tracked files changed, one renamed, a binary one
/// deleted, and two untracked.
pub fn fixture_status() -> WireGitStatus {
    use oneiric_protocol::git::{WireRepoStatus, WireUpstream};
    let file = |path: &str, kind, lines: Option<(u32, u32)>| WireChangedFile {
        path: path.into(),
        from: None,
        kind,
        added: lines.map(|(added, _)| added),
        removed: lines.map(|(_, removed)| removed),
    };
    WireGitStatus::Repository(WireRepoStatus {
        branch: Some("oneiric/thread-12".into()),
        upstream: Some(WireUpstream {
            name: "origin/main".into(),
            ahead: 2,
            behind: 0,
            gone: false,
        }),
        files: vec![
            file("assets/logo.png", WireChangeKind::Deleted, None),
            file("package.json", WireChangeKind::Modified, Some((1, 0))),
            WireChangedFile {
                from: Some("src/server/limits.ts".into()),
                ..file(
                    "src/server/middleware/limits.ts",
                    WireChangeKind::Renamed,
                    Some((3, 3)),
                )
            },
            file(
                "src/server/middleware/rateLimit.ts",
                WireChangeKind::Untracked,
                Some((48, 0)),
            ),
            file(
                "src/server/routes/export.ts",
                WireChangeKind::Modified,
                Some((6, 2)),
            ),
            file(
                "src/server/routes/export.test.ts",
                WireChangeKind::Untracked,
                Some((31, 0)),
            ),
        ],
        omitted: 0,
        default_branch: Some("main".into()),
        has_remote: true,
    })
}

/// The diff the gallery and tests show for `src/server/routes/export.ts`
/// of [`fixture_status`]: one hunk, two lines replaced by six.
pub fn fixture_diff() -> WireFileDiff {
    use oneiric_protocol::git::{WireDiffLine, WireHunk};
    let line = |kind, old: Option<u32>, new: Option<u32>, text: &str| WireDiffLine {
        kind,
        old,
        new,
        text: text.into(),
        no_newline: false,
    };
    use WireLineKind::{Added, Context, Removed};
    WireFileDiff {
        path: "src/server/routes/export.ts".into(),
        from: None,
        kind: WireChangeKind::Modified,
        content: WireDiffContent::Text {
            hunks: vec![WireHunk {
                old_start: 9,
                old_lines: 6,
                new_start: 9,
                new_lines: 10,
                section: "export function exportRoutes(router: Router) {".into(),
                lines: vec![
                    line(
                        Context,
                        Some(9),
                        Some(9),
                        "router.get('/export', requireOrg,",
                    ),
                    line(Context, Some(10), Some(10), "  async (req, res) => {"),
                    line(
                        Context,
                        Some(11),
                        Some(11),
                        "    const rows = await exportRows(req.org)",
                    ),
                    line(Removed, Some(12), None, "    res.send(rows)"),
                    line(Added, None, Some(12), "    await auditLog.write({"),
                    line(
                        Added,
                        None,
                        Some(13),
                        "      org: req.org, kind: 'export' })",
                    ),
                    line(Added, None, Some(14), ""),
                    line(Added, None, Some(15), "    res.send(toCsv(rows))"),
                    line(Context, Some(13), Some(16), "  })"),
                    WireDiffLine {
                        no_newline: true,
                        ..line(Removed, Some(14), None, "export default router")
                    },
                    line(Added, None, Some(17), "export default router"),
                    line(Added, None, Some(18), "export { toCsv }"),
                ],
            }],
            truncated: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::{WireRepoStatus, WireUpstream};

    use super::*;

    const THREAD: ThreadId = ThreadId::new(12);

    fn showing(status: WireGitStatus) -> ChangesModel {
        let mut model = ChangesModel::default();
        model.show(Some(THREAD));
        model.set(THREAD, status);
        model
    }

    fn clean(branch: Option<&str>, upstream: Option<WireUpstream>) -> WireGitStatus {
        WireGitStatus::Repository(WireRepoStatus {
            branch: branch.map(str::to_owned),
            upstream,
            files: Vec::new(),
            omitted: 0,
            default_branch: None,
            has_remote: false,
        })
    }

    #[test]
    fn until_the_status_comes_it_says_it_is_reading() {
        let mut model = ChangesModel::default();
        model.show(Some(THREAD));
        assert_eq!(model.body(), ChangesBody::Empty(READING_LABEL.into()));
        assert_eq!(model.header(), None);
    }

    #[test]
    fn a_clean_folder_says_no_changes_under_its_branch() {
        let model = showing(clean(Some("main"), None));
        assert_eq!(model.body(), ChangesBody::Empty(CLEAN_LABEL.into()));
        assert_eq!(
            model.header(),
            Some(ChangesHeader {
                branch: "main".into(),
                sync: None,
                upstream: None,
            })
        );
        assert!(model.rows().is_empty());
    }

    #[test]
    fn the_header_says_how_far_the_branch_is_from_its_upstream() {
        let upstream = |ahead, behind, gone| WireUpstream {
            name: "origin/main".into(),
            ahead,
            behind,
            gone,
        };
        let sync = |status| showing(status).header().unwrap().sync;
        assert_eq!(
            sync(clean(Some("b"), Some(upstream(2, 1, false)))),
            Some("↑2 ↓1".into())
        );
        assert_eq!(
            sync(clean(Some("b"), Some(upstream(0, 3, false)))),
            Some("↓3".into())
        );
        assert_eq!(sync(clean(Some("b"), Some(upstream(0, 0, false)))), None);
        assert_eq!(
            sync(clean(Some("b"), Some(upstream(0, 0, true)))),
            Some("upstream gone".into())
        );
        assert_eq!(
            showing(clean(None, None)).header().unwrap().branch,
            DETACHED_LABEL
        );
    }

    #[test]
    fn files_are_listed_tracked_then_untracked_with_their_lines() {
        let model = showing(fixture_status());
        assert_eq!(model.body(), ChangesBody::Files);
        assert_eq!(model.count(), Some(6));
        let rows = model.rows();
        assert_eq!(
            rows[0],
            ChangeRow::Section {
                title: "Tracked",
                count: 4
            }
        );
        assert_eq!(
            rows[1],
            ChangeRow::File(FileRow {
                name: "logo.png".into(),
                folder: "assets".into(),
                title: "Deleted: assets/logo.png".into(),
                badge: Badge::Deleted,
                lines: None,
                path: "assets/logo.png".into(),
                open: false,
            })
        );
        assert_eq!(
            rows[2],
            ChangeRow::File(FileRow {
                name: "package.json".into(),
                folder: String::new(),
                title: "Modified: package.json".into(),
                badge: Badge::Modified,
                lines: Some(("+1".into(), "−0".into())),
                path: "package.json".into(),
                open: false,
            })
        );
        let ChangeRow::File(renamed) = &rows[3] else {
            panic!("{:?}", rows[3]);
        };
        assert_eq!(
            renamed.title,
            "Renamed: src/server/limits.ts → src/server/middleware/limits.ts"
        );
        assert_eq!(
            rows[5],
            ChangeRow::Section {
                title: "Untracked",
                count: 2
            }
        );
        let ChangeRow::File(untracked) = &rows[6] else {
            panic!("{:?}", rows[6]);
        };
        assert_eq!(untracked.badge, Badge::Added);
        assert_eq!(rows.len(), 8);
    }

    #[test]
    fn files_the_daemon_left_out_are_counted_last() {
        let WireGitStatus::Repository(mut repo) = fixture_status() else {
            unreachable!()
        };
        repo.omitted = 12;
        let model = showing(WireGitStatus::Repository(repo));
        assert_eq!(model.count(), Some(18));
        assert_eq!(
            model.rows().last(),
            Some(&ChangeRow::Omitted("12 more files".into()))
        );
    }

    #[test]
    fn a_folder_with_no_repository_says_why() {
        assert_eq!(
            showing(WireGitStatus::NoProject).body(),
            ChangesBody::Empty(NO_PROJECT_LABEL.into())
        );
        assert_eq!(
            showing(WireGitStatus::NotARepository).body(),
            ChangesBody::Empty(NOT_A_REPOSITORY_LABEL.into())
        );
        assert_eq!(
            showing(WireGitStatus::Unavailable {
                message: "git was not found".into()
            })
            .body(),
            ChangesBody::Empty("Git status unavailable: git was not found".into())
        );
    }

    #[test]
    fn another_threads_status_is_ignored_and_switching_threads_clears_it() {
        let mut model = showing(fixture_status());
        model.set(ThreadId::new(99), WireGitStatus::NotARepository);
        assert_eq!(model.body(), ChangesBody::Files);
        model.show(Some(THREAD));
        assert_eq!(model.body(), ChangesBody::Files, "the same thread keeps it");
        model.show(Some(ThreadId::new(99)));
        assert_eq!(model.body(), ChangesBody::Empty(READING_LABEL.into()));
    }

    const EXPORT: &str = "src/server/routes/export.ts";

    fn diff_rows_of(model: &ChangesModel) -> Vec<DiffRowKind> {
        model
            .rows()
            .iter()
            .filter_map(|row| match row {
                ChangeRow::Diff(row) => Some(row.kind.clone()),
                _ => None,
            })
            .collect()
    }

    fn lines_of(model: &ChangesModel) -> Vec<DiffLineRow> {
        diff_rows_of(model)
            .into_iter()
            .filter_map(|kind| match kind {
                DiffRowKind::Line(line) => Some(line),
                _ => None,
            })
            .collect()
    }

    fn note(text: &str) -> DiffRowKind {
        DiffRowKind::Note {
            text: text.into(),
            error: false,
        }
    }

    #[test]
    fn opening_a_file_asks_for_its_diff_and_shows_it_is_reading() {
        let mut model = showing(fixture_status());
        let request = model.toggle_file("src/server/middleware/limits.ts");
        assert_eq!(
            request,
            Some(DiffRequest {
                thread_id: THREAD,
                path: "src/server/middleware/limits.ts".into(),
                from: Some("src/server/limits.ts".into()),
            }),
            "a rename is asked for with where it came from"
        );
        let rows = model.rows();
        let ChangeRow::File(file) = &rows[3] else {
            panic!("{:?}", rows[3]);
        };
        assert!(file.open);
        assert_eq!(
            rows[4],
            ChangeRow::Diff(DiffRow {
                kind: note(READING_DIFF_LABEL),
                top: true,
                bottom: true,
            })
        );
        assert_eq!(model.toggle_file("src/server/middleware/limits.ts"), None);
        assert!(diff_rows_of(&model).is_empty(), "toggling again closes it");
        assert_eq!(model.toggle_file("not/listed.rs"), None);
    }

    #[test]
    fn a_read_diff_is_laid_out_as_hunks_of_numbered_lines() {
        let mut model = showing(fixture_status());
        model.toggle_file(EXPORT);
        model.diff_read(THREAD, EXPORT, Ok(fixture_diff()));
        let rows = diff_rows_of(&model);
        assert_eq!(
            rows[0],
            DiffRowKind::Hunk {
                header: "@@ -9,6 +9,10 @@ export function exportRoutes(router: Router) {".into()
            }
        );
        assert_eq!(
            rows[1],
            DiffRowKind::Line(DiffLineRow {
                path: EXPORT.into(),
                index: 0,
                kind: WireLineKind::Context,
                old: "9".into(),
                new: "9".into(),
                text: "router.get('/export', requireOrg,".into(),
                digits: 2,
                selected: false,
            })
        );
        let lines = lines_of(&model);
        assert_eq!((lines[3].old.as_str(), lines[3].new.as_str()), ("12", ""));
        assert_eq!((lines[4].old.as_str(), lines[4].new.as_str()), ("", "12"));
        let removed_last = rows
            .iter()
            .position(|row| matches!(row, DiffRowKind::Line(line) if line.index == 9))
            .unwrap();
        assert_eq!(rows[removed_last + 1], note(NO_NEWLINE_LABEL));
        let boxed: Vec<_> = model
            .rows()
            .iter()
            .filter_map(|row| match row {
                ChangeRow::Diff(row) => Some((row.top, row.bottom)),
                _ => None,
            })
            .collect();
        assert_eq!(boxed.first(), Some(&(true, false)));
        assert_eq!(boxed.last(), Some(&(false, true)));
    }

    #[test]
    fn binary_empty_cut_and_failed_diffs_each_say_so() {
        use oneiric_protocol::git::WireHunk;
        let mut model = showing(fixture_status());
        let path = "assets/logo.png";
        model.toggle_file(path);
        let diff = |content| WireFileDiff {
            path: path.into(),
            from: None,
            kind: WireChangeKind::Deleted,
            content,
        };
        model.diff_read(THREAD, path, Ok(diff(WireDiffContent::Binary)));
        assert_eq!(diff_rows_of(&model), [note(BINARY_LABEL)]);
        model.diff_read(
            THREAD,
            path,
            Ok(diff(WireDiffContent::Text {
                hunks: Vec::new(),
                truncated: false,
            })),
        );
        assert_eq!(diff_rows_of(&model), [note(NO_LINE_CHANGES_LABEL)]);
        let WireDiffContent::Text { hunks, .. } = fixture_diff().content else {
            unreachable!()
        };
        let cut: Vec<WireHunk> = hunks;
        model.diff_read(
            THREAD,
            path,
            Ok(diff(WireDiffContent::Text {
                hunks: cut,
                truncated: true,
            })),
        );
        assert_eq!(diff_rows_of(&model).last(), Some(&note(TRUNCATED_LABEL)));
        model.diff_read(THREAD, path, Err("git was not found".into()));
        assert_eq!(
            diff_rows_of(&model),
            [DiffRowKind::Note {
                text: "Could not read the diff: git was not found".into(),
                error: true,
            }]
        );
    }

    #[test]
    fn a_diff_for_a_closed_file_or_another_thread_is_dropped() {
        let mut model = showing(fixture_status());
        model.diff_read(THREAD, EXPORT, Ok(fixture_diff()));
        assert!(diff_rows_of(&model).is_empty());
        model.toggle_file(EXPORT);
        model.diff_read(ThreadId::new(99), EXPORT, Ok(fixture_diff()));
        assert_eq!(diff_rows_of(&model), [note(READING_DIFF_LABEL)]);
    }

    #[test]
    fn clicking_selects_a_line_and_shift_clicking_extends_it() {
        let mut model = showing(fixture_status());
        model.toggle_file(EXPORT);
        model.diff_read(THREAD, EXPORT, Ok(fixture_diff()));
        model.click_line(EXPORT, 6, false);
        assert_eq!(model.selection(), Some((EXPORT, 6, 6)));
        model.click_line(EXPORT, 4, true);
        assert_eq!(model.selection(), Some((EXPORT, 4, 6)), "either way round");
        let selected: Vec<usize> = lines_of(&model)
            .iter()
            .filter(|line| line.selected)
            .map(|line| line.index)
            .collect();
        assert_eq!(selected, [4, 5, 6]);
        model.click_line(EXPORT, 8, false);
        assert_eq!(
            model.selection(),
            Some((EXPORT, 8, 8)),
            "a plain click starts again"
        );
        model.click_line(EXPORT, 8, false);
        assert_eq!(
            model.selection(),
            None,
            "clicking the one selected line clears it"
        );
    }

    #[test]
    fn shift_clicking_in_another_file_starts_a_new_selection() {
        let mut model = showing(fixture_status());
        model.toggle_file(EXPORT);
        model.click_line(EXPORT, 2, false);
        model.toggle_file("package.json");
        model.click_line("package.json", 0, true);
        assert_eq!(model.selection(), Some(("package.json", 0, 0)));
        model.toggle_file("package.json");
        assert_eq!(model.selection(), None, "closing its file clears it");
    }

    #[test]
    fn a_new_status_reads_open_files_again_and_closes_those_it_no_longer_lists() {
        let mut model = showing(fixture_status());
        model.toggle_file(EXPORT);
        model.toggle_file("package.json");
        model.diff_read(THREAD, EXPORT, Ok(fixture_diff()));
        model.click_line(EXPORT, 1, false);
        let WireGitStatus::Repository(mut repo) = fixture_status() else {
            unreachable!()
        };
        repo.files.retain(|file| file.path != "package.json");
        let requests = model.set(THREAD, WireGitStatus::Repository(repo));
        assert_eq!(
            requests,
            [DiffRequest {
                thread_id: THREAD,
                path: EXPORT.into(),
                from: None,
            }]
        );
        assert_eq!(
            lines_of(&model).len(),
            12,
            "the old diff shows until the new one"
        );
        model.diff_read(THREAD, EXPORT, Ok(fixture_diff()));
        assert_eq!(
            model.selection(),
            Some((EXPORT, 1, 1)),
            "an unchanged diff keeps it"
        );
        let mut changed = fixture_diff();
        changed.from = Some("elsewhere.ts".into());
        model.diff_read(THREAD, EXPORT, Ok(changed));
        assert_eq!(model.selection(), None, "a changed diff drops it");
        assert!(model.set(ThreadId::new(99), fixture_status()).is_empty());
        model.show(Some(ThreadId::new(99)));
        assert!(model.rows().is_empty(), "another thread opens nothing");
    }
}
