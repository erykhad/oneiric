//! The review pane's Changes tab (ADR 0015; the design canvas's ConvEdits
//! board): the selected thread's git status, as the daemon reads it from
//! the thread's working folder and sends it ([`WireGitStatus`]).
//!
//! The daemon says which branch is checked out, how far it is from its
//! upstream and how each file differs; this model keeps the latest status
//! of the thread shown and lays it out: the tracked files and the
//! untracked ones, each section under its title and count, each file as
//! its name, its folder and the lines it adds and removes. With nothing to
//! list it says why. The branch row under them is
//! [`crate::view_model::git_bar`]'s.

use oneiric_protocol::ThreadId;
use oneiric_protocol::git::{WireChangeKind, WireChangedFile, WireGitStatus};

use super::Tone;

/// The Changes header's refresh button.
pub const REFRESH_LABEL: &str = "Refresh changes";
/// What the tab says once the thread's folder is clean.
pub const CLEAN_LABEL: &str = "No changes";
/// What it says until the status comes.
pub const READING_LABEL: &str = "Reading changes…";
/// What it says for a thread in no project.
pub const NO_PROJECT_LABEL: &str = "No project, so no changes to show";
/// What it says for a folder in no repository.
pub const NOT_A_REPOSITORY_LABEL: &str = "Not a git repository";
/// The branch row's branch while the head is detached.
pub const DETACHED_LABEL: &str = "Detached HEAD";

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
    /// A folder in the tree view, its single-folder chain joined
    /// ("src/server"), `depth` levels in. Folders do not fold.
    Folder {
        name: String,
        depth: usize,
    },
    /// How many files the daemon left out: "12 more files".
    Omitted(String),
}

/// What a file's row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRow {
    /// The file's name.
    pub name: String,
    /// The folder it is in, relative to the repository's root; empty at
    /// the root, and in the tree view, where its folder row says it.
    pub folder: String,
    /// How many folders in it is drawn: 0 in the list view.
    pub depth: usize,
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

/// How the files are laid out, as Zed's git panel's view options menu
/// sets it; Zed's defaults.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewOptions {
    /// Folders as rows, each file under its folder; else one row a file,
    /// with its folder after its name.
    pub tree: bool,
    pub sort: SortBy,
    pub group: GroupBy,
}

/// The list view's order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Path,
    Name,
}

/// The sections the files are in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GroupBy {
    /// One list, no sections.
    None,
    /// Tracked, then untracked.
    #[default]
    Status,
}

/// One choice in the view options menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewChoice {
    List,
    Tree,
    SortByPath,
    SortByName,
    GroupByNone,
    GroupByStatus,
}

impl ViewChoice {
    pub fn label(self) -> &'static str {
        match self {
            ViewChoice::List => "List",
            ViewChoice::Tree => "Tree",
            ViewChoice::SortByPath => "Path",
            ViewChoice::SortByName => "Name",
            ViewChoice::GroupByNone => "None",
            ViewChoice::GroupByStatus => "Tracked & Untracked",
        }
    }
}

/// A part of the view options menu: its header and its choices, each
/// with whether it is the one in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewMenuSection {
    pub header: &'static str,
    pub choices: Vec<(ViewChoice, bool)>,
}

/// The view options button's label.
pub const VIEW_OPTIONS_LABEL: &str = "View Options";

/// The selected thread's git status, as the daemon last sent it, and how
/// its files are laid out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangesModel {
    thread_id: Option<ThreadId>,
    status: Option<WireGitStatus>,
    options: ViewOptions,
}

impl ChangesModel {
    /// Show `thread_id`'s status (or none): what was shown goes. Showing
    /// the same thread again keeps it.
    pub fn show(&mut self, thread_id: Option<ThreadId>) {
        if self.thread_id != thread_id {
            self.thread_id = thread_id;
            self.status = None;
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

    /// How many files differ, for the tab's label; `None` until the status says.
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

    pub fn options(&self) -> ViewOptions {
        self.options
    }

    /// The view options menu, as Zed's: View; Sort By, in the list view;
    /// Group By. (Zed's "Staged & Unstaged" needs staging, which is not
    /// here yet.)
    pub fn view_menu(&self) -> Vec<ViewMenuSection> {
        let ViewOptions { tree, sort, group } = self.options;
        let mut menu = vec![ViewMenuSection {
            header: "View",
            choices: vec![(ViewChoice::List, !tree), (ViewChoice::Tree, tree)],
        }];
        if !tree {
            menu.push(ViewMenuSection {
                header: "Sort By",
                choices: vec![
                    (ViewChoice::SortByPath, sort == SortBy::Path),
                    (ViewChoice::SortByName, sort == SortBy::Name),
                ],
            });
        }
        menu.push(ViewMenuSection {
            header: "Group By",
            choices: vec![
                (ViewChoice::GroupByNone, group == GroupBy::None),
                (ViewChoice::GroupByStatus, group == GroupBy::Status),
            ],
        });
        menu
    }

    /// The user picked `choice` in the view options menu. It holds for
    /// every thread shown after.
    pub fn choose(&mut self, choice: ViewChoice) {
        let options = &mut self.options;
        match choice {
            ViewChoice::List => options.tree = false,
            ViewChoice::Tree => options.tree = true,
            ViewChoice::SortByPath => options.sort = SortBy::Path,
            ViewChoice::SortByName => options.sort = SortBy::Name,
            ViewChoice::GroupByNone => options.group = GroupBy::None,
            ViewChoice::GroupByStatus => options.group = GroupBy::Status,
        }
    }

    /// The list's rows as the view options lay them out: each section
    /// under its title (tracked, then untracked, unless not grouped), its
    /// files by path or name, or as a tree under their folders; then how
    /// many files the daemon left out.
    pub fn rows(&self) -> Vec<ChangeRow> {
        let Some(WireGitStatus::Repository(repo)) = &self.status else {
            return Vec::new();
        };
        let groups: Vec<(Option<&'static str>, Vec<&WireChangedFile>)> = match self.options.group {
            GroupBy::None => vec![(None, repo.files.iter().collect())],
            GroupBy::Status => {
                let (untracked, tracked): (Vec<_>, Vec<_>) = repo
                    .files
                    .iter()
                    .partition(|file| file.kind == WireChangeKind::Untracked);
                vec![(Some("Tracked"), tracked), (Some("Untracked"), untracked)]
            }
        };
        let mut rows = Vec::new();
        for (title, mut files) in groups {
            if files.is_empty() {
                continue;
            }
            if let Some(title) = title {
                rows.push(ChangeRow::Section {
                    title,
                    count: files.len(),
                });
            }
            if self.options.tree {
                tree_rows(&files, &mut rows);
                continue;
            }
            if self.options.sort == SortBy::Name {
                files.sort_by(|a, b| {
                    file_name(&a.path)
                        .cmp(file_name(&b.path))
                        .then_with(|| a.path.cmp(&b.path))
                });
            }
            rows.extend(
                files
                    .into_iter()
                    .map(|file| ChangeRow::File(file_row(file, 0))),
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

fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// A folder of the tree view: its folders by name, then its files.
#[derive(Default)]
struct Folder<'a> {
    folders: std::collections::BTreeMap<&'a str, Folder<'a>>,
    files: Vec<&'a WireChangedFile>,
}

/// `files` as a tree, as Zed's tree view: each folder's folders first,
/// then its files by name; a folder that holds one folder and no files is
/// joined with it ("src/server").
fn tree_rows(files: &[&WireChangedFile], rows: &mut Vec<ChangeRow>) {
    let mut root = Folder::default();
    for file in files {
        let mut folder = &mut root;
        let mut parts: Vec<&str> = file.path.split('/').collect();
        parts.pop();
        for part in parts {
            folder = folder.folders.entry(part).or_default();
        }
        folder.files.push(file);
    }
    push_folder(&root, 0, rows);
}

fn push_folder(folder: &Folder<'_>, depth: usize, rows: &mut Vec<ChangeRow>) {
    for (name, mut child) in &folder.folders {
        let mut name = (*name).to_owned();
        while child.files.is_empty() && child.folders.len() == 1 {
            let Some((next_name, next)) = child.folders.iter().next() else {
                break;
            };
            name = format!("{name}/{next_name}");
            child = next;
        }
        rows.push(ChangeRow::Folder { name, depth });
        push_folder(child, depth + 1, rows);
    }
    let mut files = folder.files.clone();
    files.sort_by(|a, b| file_name(&a.path).cmp(file_name(&b.path)));
    rows.extend(files.into_iter().map(|file| {
        ChangeRow::File(FileRow {
            folder: String::new(),
            ..file_row(file, depth)
        })
    }));
}

fn file_row(file: &WireChangedFile, depth: usize) -> FileRow {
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
        depth,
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
        last_commit: Some(oneiric_protocol::git::WireCommit {
            sha: "9f3c2d1".into(),
            subject: "Add tests for 429 and Retry-After".into(),
        }),
    })
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::WireRepoStatus;

    use super::*;

    const THREAD: ThreadId = ThreadId::new(12);

    fn showing(status: WireGitStatus) -> ChangesModel {
        let mut model = ChangesModel::default();
        model.show(Some(THREAD));
        model.set(THREAD, status);
        model
    }

    fn clean() -> WireGitStatus {
        WireGitStatus::Repository(WireRepoStatus {
            branch: Some("main".into()),
            upstream: None,
            files: Vec::new(),
            omitted: 0,
            default_branch: None,
            has_remote: false,
            last_commit: None,
        })
    }

    #[test]
    fn until_the_status_comes_it_says_it_is_reading() {
        let mut model = ChangesModel::default();
        model.show(Some(THREAD));
        assert_eq!(model.body(), ChangesBody::Empty(READING_LABEL.into()));
        assert_eq!(model.count(), None);
    }

    #[test]
    fn a_clean_folder_says_no_changes() {
        let model = showing(clean());
        assert_eq!(model.body(), ChangesBody::Empty(CLEAN_LABEL.into()));
        assert_eq!(model.count(), Some(0));
        assert!(model.rows().is_empty());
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
                depth: 0,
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
                depth: 0,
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

    /// A row's kind and name, to read a layout at a glance.
    fn outline(rows: &[ChangeRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                ChangeRow::Section { title, count } => format!("# {title} {count}"),
                ChangeRow::Folder { name, depth } => format!("{}{name}/", "  ".repeat(*depth)),
                ChangeRow::File(file) if file.folder.is_empty() => {
                    format!("{}{}", "  ".repeat(file.depth), file.name)
                }
                ChangeRow::File(file) => format!("{} {}", file.name, file.folder),
                ChangeRow::Omitted(text) => text.clone(),
            })
            .collect()
    }

    #[test]
    fn the_view_options_menu_is_zeds() {
        let mut model = showing(fixture_status());
        assert_eq!(model.options(), ViewOptions::default());
        let headers = |model: &ChangesModel| {
            model
                .view_menu()
                .iter()
                .map(|section| section.header)
                .collect::<Vec<_>>()
        };
        assert_eq!(headers(&model), ["View", "Sort By", "Group By"]);
        assert_eq!(
            model.view_menu()[2].choices,
            [
                (ViewChoice::GroupByNone, false),
                (ViewChoice::GroupByStatus, true)
            ]
        );
        model.choose(ViewChoice::Tree);
        assert_eq!(headers(&model), ["View", "Group By"], "a tree has no sort");
        assert_eq!(
            model.view_menu()[0].choices,
            [(ViewChoice::List, false), (ViewChoice::Tree, true)]
        );
        model.show(Some(ThreadId::new(99)));
        assert!(model.options().tree, "options outlive the thread");
    }

    #[test]
    fn the_list_sorts_by_name_and_can_drop_its_sections() {
        let mut model = showing(fixture_status());
        model.choose(ViewChoice::SortByName);
        model.choose(ViewChoice::GroupByNone);
        assert_eq!(
            outline(&model.rows()),
            [
                "export.test.ts src/server/routes",
                "export.ts src/server/routes",
                "limits.ts src/server/middleware",
                "logo.png assets",
                "package.json",
                "rateLimit.ts src/server/middleware",
            ]
        );
    }

    #[test]
    fn the_tree_shows_folders_with_single_folder_chains_joined() {
        let mut model = showing(fixture_status());
        model.choose(ViewChoice::Tree);
        assert_eq!(
            outline(&model.rows()),
            [
                "# Tracked 4",
                "assets/",
                "  logo.png",
                "src/server/",
                "  middleware/",
                "    limits.ts",
                "  routes/",
                "    export.ts",
                "package.json",
                "# Untracked 2",
                "src/server/",
                "  middleware/",
                "    rateLimit.ts",
                "  routes/",
                "    export.test.ts",
            ]
        );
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
