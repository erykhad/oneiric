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

use oneiric_protocol::ThreadId;
use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireGitStatus};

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
    /// How many files the daemon left out: "12 more files".
    Omitted(String),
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

/// The selected thread's git status, as the daemon last sent it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangesModel {
    thread_id: Option<ThreadId>,
    status: Option<WireGitStatus>,
}

impl ChangesModel {
    /// Show `thread_id`'s status (or none): what was shown goes. Showing
    /// the same thread again keeps it.
    pub fn show(&mut self, thread_id: Option<ThreadId>) {
        if self.thread_id != thread_id {
            *self = Self {
                thread_id,
                status: None,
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
    /// that thread is shown.
    pub fn set(&mut self, thread_id: ThreadId, status: WireGitStatus) {
        if self.thread_id == Some(thread_id) {
            self.status = Some(status);
        }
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
    /// section under its title, in the daemon's order (by path); then how
    /// many it left out.
    pub fn rows(&self) -> Vec<ChangeRow> {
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
            rows.extend(
                files
                    .into_iter()
                    .map(|file| ChangeRow::File(file_row(file))),
            );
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
    }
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
        commits: None,
        commits_unavailable: None,
    })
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
            commits: None,
            commits_unavailable: None,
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
}
