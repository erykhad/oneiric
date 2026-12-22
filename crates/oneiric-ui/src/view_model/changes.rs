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
use oneiric_protocol::git::{
    WireChangeKind, WireChangeSources, WireChangedFile, WireChangesSource, WireGitStatus,
    WireSourceChanges, WireStaging,
};

use super::Tone;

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

/// A section of the list, which folds, as Zed's do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    Tracked,
    Untracked,
}

impl Section {
    pub fn title(self) -> &'static str {
        match self {
            Section::Tracked => "Tracked",
            Section::Untracked => "Untracked",
        }
    }
}

/// A checkbox: a file staged or not, or a section with all, none or some
/// of its files staged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Unchecked,
    Checked,
    /// Some, but not all.
    Indeterminate,
}

/// Staging or unstaging these paths: what a checkbox or Stage All asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub paths: Vec<String>,
    /// Stage them; else unstage.
    pub staged: bool,
}

/// The header's mode menu, as Zed's: the uncommitted changes (Zed's
/// other mode, the branch against its base, is not here yet).
pub const UNCOMMITTED_LABEL: &str = "Uncommitted";

/// The header's Stage All or Unstage All.
pub const STAGE_ALL_LABEL: &str = "Stage All";
pub const UNSTAGE_ALL_LABEL: &str = "Unstage All";

/// One row of the list, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeRow {
    /// A section's title, how many files it holds and how many of them are
    /// staged, and whether it is folded: "Tracked 2".
    Section {
        section: Section,
        count: usize,
        /// `None` where nothing can be staged (another source's files).
        checked: Option<CheckState>,
        collapsed: bool,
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
    /// Its path, as the status names it: what staging it sends.
    pub path: String,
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
    /// Staged, unstaged, or partly staged; `None` where nothing can be
    /// staged (another source's files).
    pub checked: Option<CheckState>,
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
    /// The sections folded; they stay folded for every thread shown.
    collapsed: std::collections::HashSet<Section>,
    /// Whose changes are listed (ADR 0018): the working tree's, or a
    /// branch's, a commit's or a turn's.
    source: WireChangesSource,
    /// Another source's files, once asked for.
    read: Option<SourceRead>,
    /// What the mode menu offers, as last read.
    sources: WireChangeSources,
    /// The last `read_changes` asked; only its reply is kept.
    request_id: u64,
    /// The thread shown is a review, whose folder's changes are its
    /// parent's to stage (ADR 0024).
    read_only: bool,
}

/// Another source's files: on their way, read, or why not.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SourceRead {
    Reading,
    Files {
        files: Vec<WireChangedFile>,
        omitted: u32,
    },
    Unavailable(String),
}

/// What the model asks the daemon to read for the thread shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangesRequest {
    /// What the mode menu offers.
    Sources,
    /// A source's files, as request `request_id`: only the reply to the
    /// latest one is kept, as replies may come in any order.
    Changes {
        request_id: u64,
        source: WireChangesSource,
    },
}

/// The mode menu, as Zed's (Uncommitted, Compare Against Base), with a
/// thread's commits and turns besides: each choice with whether it is the
/// one shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeMenu {
    pub uncommitted: ModeChoice,
    pub branches: Vec<ModeChoice>,
    pub commits: Vec<ModeChoice>,
    pub turns: Vec<ModeChoice>,
}

/// One choice of the mode menu: what it says, what it shows, and whether
/// it is shown now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeChoice {
    pub label: String,
    pub source: WireChangesSource,
    pub chosen: bool,
}

/// The mode menu's labels.
pub const COMPARE_LABEL: &str = "Compare Against Base";
pub const COMMIT_SOURCE_LABEL: &str = "Commit";
pub const TURN_SOURCE_LABEL: &str = "Turn";

/// What a source is called: "Uncommitted", "Since main", or the commit
/// or turn.
pub(super) fn source_label(source: &WireChangesSource) -> String {
    match source {
        WireChangesSource::Uncommitted => UNCOMMITTED_LABEL.to_owned(),
        WireChangesSource::Base { branch } => format!("Since {branch}"),
        WireChangesSource::Commit { sha } => format!("{COMMIT_SOURCE_LABEL} {sha}"),
        WireChangesSource::Turn { turn } => format!("{TURN_SOURCE_LABEL} {turn}"),
    }
}

impl ChangesModel {
    /// Show `thread_id`'s status (or none): what was shown goes. Showing
    /// the same thread again keeps it.
    pub fn show(&mut self, thread_id: Option<ThreadId>) {
        if self.thread_id != thread_id {
            self.thread_id = thread_id;
            self.status = None;
            self.source = WireChangesSource::Uncommitted;
            self.read = None;
            self.sources = WireChangeSources::default();
        }
    }

    /// Whose changes are listed.
    pub fn source(&self) -> &WireChangesSource {
        &self.source
    }

    /// Whether the files listed are the working tree's.
    pub fn editable(&self) -> bool {
        self.source == WireChangesSource::Uncommitted
    }

    /// Whether the thread shown is a review, whose files do not stage.
    pub(super) fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    /// Whether the files listed stage: the working tree's, but not in a
    /// review.
    fn stages(&self) -> bool {
        self.editable() && !self.read_only
    }

    /// What to read now that a new status came: the mode menu's sources
    /// (a turn or a commit may have come), and a branch's files, which
    /// reach up to the working tree.
    pub fn after_status(&mut self) -> Vec<ChangesRequest> {
        if !matches!(self.status, Some(WireGitStatus::Repository(_))) {
            return Vec::new();
        }
        let mut requests = vec![ChangesRequest::Sources];
        if matches!(self.source, WireChangesSource::Base { .. }) {
            requests.push(self.read(self.source.clone()));
        }
        requests
    }

    /// The request for `source`'s files, the latest from now on.
    fn read(&mut self, source: WireChangesSource) -> ChangesRequest {
        self.request_id += 1;
        ChangesRequest::Changes {
            request_id: self.request_id,
            source,
        }
    }

    /// Show `source`'s changes: what to read for it, if anything.
    pub fn choose_source(&mut self, source: WireChangesSource) -> Option<ChangesRequest> {
        if source == self.source {
            return None;
        }
        self.source = source.clone();
        if source == WireChangesSource::Uncommitted {
            self.read = None;
            return None;
        }
        self.read = Some(SourceRead::Reading);
        Some(self.read(source))
    }

    /// The daemon read `thread_id`'s `source`: kept if they are what is
    /// shown.
    pub fn changes_read(
        &mut self,
        request_id: u64,
        thread_id: ThreadId,
        source: &WireChangesSource,
        changes: WireSourceChanges,
    ) {
        if request_id != self.request_id
            || self.thread_id != Some(thread_id)
            || *source != self.source
            || self.editable()
        {
            return;
        }
        self.read = Some(match changes {
            WireSourceChanges::Files { files, omitted } => SourceRead::Files { files, omitted },
            WireSourceChanges::Unavailable { message } => SourceRead::Unavailable(message),
        });
    }

    /// The daemon read what `thread_id`'s mode menu offers.
    pub fn sources_read(&mut self, thread_id: ThreadId, sources: WireChangeSources) {
        if self.thread_id == Some(thread_id) {
            self.sources = sources;
        }
    }

    /// The mode menu's button, as Zed's: "Uncommitted", "Since main",
    /// or the commit or turn shown.
    pub fn mode_label(&self) -> String {
        source_label(&self.source)
    }

    /// The mode menu's choices.
    pub fn mode_menu(&self) -> ModeMenu {
        let choice = |label: String, source: WireChangesSource| ModeChoice {
            label,
            chosen: source == self.source,
            source,
        };
        ModeMenu {
            uncommitted: choice(UNCOMMITTED_LABEL.to_owned(), WireChangesSource::Uncommitted),
            branches: self
                .sources
                .branches
                .iter()
                .map(|branch| {
                    choice(
                        branch.clone(),
                        WireChangesSource::Base {
                            branch: branch.clone(),
                        },
                    )
                })
                .collect(),
            commits: self
                .sources
                .commits
                .iter()
                .map(|commit| {
                    choice(
                        format!("{}  {}", commit.sha, commit.subject),
                        WireChangesSource::Commit {
                            sha: commit.sha.clone(),
                        },
                    )
                })
                .collect(),
            turns: self
                .sources
                .turns
                .iter()
                .rev()
                .map(|turn| {
                    choice(
                        format!("{TURN_SOURCE_LABEL} {turn}"),
                        WireChangesSource::Turn { turn: *turn },
                    )
                })
                .collect(),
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

    /// How many files the list shows, for the tab's label: the working
    /// tree's, or another source's once read; `None` until then.
    pub fn count(&self) -> Option<usize> {
        match (&self.read, &self.status) {
            (Some(SourceRead::Files { files, omitted }), _) => {
                Some(files.len() + usize::try_from(*omitted).unwrap_or(usize::MAX))
            }
            (Some(_), _) => None,
            (None, Some(WireGitStatus::Repository(repo))) => {
                Some(repo.files.len() + usize::try_from(repo.omitted).unwrap_or(usize::MAX))
            }
            (None, _) => None,
        }
    }

    /// What the body shows: the files, or why there are none.
    pub fn body(&self) -> ChangesBody {
        match &self.read {
            Some(SourceRead::Reading) => return ChangesBody::Empty(READING_LABEL.to_owned()),
            Some(SourceRead::Unavailable(message)) => {
                return ChangesBody::Empty(message.clone());
            }
            Some(SourceRead::Files { files, .. }) if files.is_empty() => {
                return ChangesBody::Empty(CLEAN_LABEL.to_owned());
            }
            Some(SourceRead::Files { .. }) => return ChangesBody::Files,
            None => {}
        }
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
        let (all, omitted) = match (&self.read, &self.status) {
            (Some(SourceRead::Files { files, omitted }), _) => (files.as_slice(), *omitted),
            (Some(_), _) => return Vec::new(),
            (None, Some(WireGitStatus::Repository(repo))) => (repo.files.as_slice(), repo.omitted),
            (None, _) => return Vec::new(),
        };
        let editable = self.stages();
        let mut rows = Vec::new();
        for (section, mut files) in self.groups(all) {
            if files.is_empty() {
                continue;
            }
            if let Some(section) = section {
                let collapsed = self.collapsed.contains(&section);
                rows.push(ChangeRow::Section {
                    section,
                    count: files.len(),
                    checked: editable.then(|| check_state(&files)),
                    collapsed,
                });
                if collapsed {
                    continue;
                }
            }
            if self.options.tree {
                let start = rows.len();
                tree_rows(&files, &mut rows);
                if !editable {
                    read_only(&mut rows[start..]);
                }
                continue;
            }
            if self.options.sort == SortBy::Name {
                files.sort_by(|a, b| {
                    file_name(&a.path)
                        .cmp(file_name(&b.path))
                        .then_with(|| a.path.cmp(&b.path))
                });
            }
            rows.extend(files.into_iter().map(|file| {
                let mut row = file_row(file, 0);
                if !editable {
                    row.checked = None;
                }
                ChangeRow::File(row)
            }));
        }
        match omitted {
            0 => {}
            1 => rows.push(ChangeRow::Omitted("1 more file".to_owned())),
            more => rows.push(ChangeRow::Omitted(format!("{more} more files"))),
        }
        rows
    }
}

impl ChangesModel {
    /// The files in each section, as the view options group them; one
    /// group with no section when they are not grouped.
    fn groups<'a>(
        &self,
        files: &'a [WireChangedFile],
    ) -> Vec<(Option<Section>, Vec<&'a WireChangedFile>)> {
        // Another source has no untracked files to set apart: one list,
        // as Zed's branch mode.
        let group = if self.editable() {
            self.options.group
        } else {
            GroupBy::None
        };
        match group {
            GroupBy::None => vec![(None, files.iter().collect())],
            GroupBy::Status => {
                let (untracked, tracked): (Vec<_>, Vec<_>) = files
                    .iter()
                    .partition(|file| file.kind == WireChangeKind::Untracked);
                vec![
                    (Some(Section::Tracked), tracked),
                    (Some(Section::Untracked), untracked),
                ]
            }
        }
    }

    /// The files listed: the working tree's, or another source's.
    fn files(&self) -> &[WireChangedFile] {
        match (&self.read, &self.status) {
            (Some(SourceRead::Files { files, .. }), _) => files,
            (Some(_), _) => &[],
            (None, Some(WireGitStatus::Repository(repo))) => &repo.files,
            (None, _) => &[],
        }
    }

    /// The working tree's files, which alone stage; none in a review.
    fn staged_files(&self) -> &[WireChangedFile] {
        if self.read_only {
            return &[];
        }
        match (&self.read, &self.status) {
            (None, Some(WireGitStatus::Repository(repo))) => &repo.files,
            _ => &[],
        }
    }

    /// Fold `section`, or unfold it.
    pub fn toggle_collapsed(&mut self, section: Section) {
        if !self.collapsed.remove(&section) {
            self.collapsed.insert(section);
        }
    }

    /// What a click on `path`'s checkbox asks: unstage it if it is all
    /// staged, else stage it (all of it), as Zed's do.
    pub fn toggle_file(&self, path: &str) -> Option<Stage> {
        let file = self.staged_files().iter().find(|file| file.path == path)?;
        Some(Stage {
            paths: paths_of(file).collect(),
            staged: file.staging != WireStaging::Staged,
        })
    }

    /// What a click on `section`'s checkbox asks: unstage its files if
    /// all are staged, else stage them all.
    pub fn toggle_section(&self, section: Section) -> Option<Stage> {
        let files = self
            .groups(self.staged_files())
            .into_iter()
            .find(|(group, _)| *group == Some(section))?
            .1;
        stage_all_of(&files)
    }

    /// The header's button: Stage All, or Unstage All once every file is
    /// staged; `None` with no files.
    pub fn stage_all(&self) -> Option<(&'static str, Stage)> {
        let files: Vec<&WireChangedFile> = self.staged_files().iter().collect();
        let stage = stage_all_of(&files)?;
        let label = if stage.staged {
            STAGE_ALL_LABEL
        } else {
            UNSTAGE_ALL_LABEL
        };
        Some((label, stage))
    }
}

impl ChangesModel {
    /// The lines every counted file adds and removes, as Zed's header's
    /// diff stat ("+89", "−5"); `None` with nothing counted.
    pub fn diff_stat(&self) -> Option<(String, String)> {
        let counted: Vec<(u32, u32)> = self
            .files()
            .iter()
            .filter_map(|file| Some((file.added?, file.removed?)))
            .collect();
        if counted.is_empty() {
            return None;
        }
        let (added, removed) = counted.iter().fold((0u64, 0u64), |(a, r), (x, y)| {
            (a + u64::from(*x), r + u64::from(*y))
        });
        Some((format!("+{added}"), format!("−{removed}")))
    }

    /// Stage All's menu: Stage All (what is not all staged) and Unstage
    /// All (what is staged at all), each `None` with nothing to do.
    pub fn stage_menu(&self) -> [(&'static str, Option<Stage>); 2] {
        let paths = |keep: fn(WireStaging) -> bool| -> Option<Vec<String>> {
            let paths: Vec<String> = self
                .staged_files()
                .iter()
                .filter(|file| keep(file.staging))
                .flat_map(paths_of)
                .collect();
            (!paths.is_empty()).then_some(paths)
        };
        [
            (
                STAGE_ALL_LABEL,
                paths(|staging| staging != WireStaging::Staged).map(|paths| Stage {
                    paths,
                    staged: true,
                }),
            ),
            (
                UNSTAGE_ALL_LABEL,
                paths(|staging| staging != WireStaging::Unstaged).map(|paths| Stage {
                    paths,
                    staged: false,
                }),
            ),
        ]
    }
}

/// Unstage `files` if all are staged, else stage them all.
fn stage_all_of(files: &[&WireChangedFile]) -> Option<Stage> {
    if files.is_empty() {
        return None;
    }
    Some(Stage {
        paths: files.iter().copied().flat_map(paths_of).collect(),
        staged: check_state(files) != CheckState::Checked,
    })
}

/// The paths staging `file` touches: its own, and for a rename where it
/// came from, so the rename stays whole (git keeps its two halves apart).
fn paths_of(file: &WireChangedFile) -> impl Iterator<Item = String> + '_ {
    std::iter::once(file.path.clone()).chain(file.from.clone())
}

/// A section's checkbox: checked with every file staged, unchecked with
/// none staged at all, else some.
fn check_state(files: &[&WireChangedFile]) -> CheckState {
    if files.iter().all(|file| file.staging == WireStaging::Staged) {
        CheckState::Checked
    } else if files
        .iter()
        .all(|file| file.staging == WireStaging::Unstaged)
    {
        CheckState::Unchecked
    } else {
        CheckState::Indeterminate
    }
}

/// `rows` without checkboxes: another source's, which do not stage.
fn read_only(rows: &mut [ChangeRow]) {
    for row in rows {
        if let ChangeRow::File(file) = row {
            file.checked = None;
        }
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

/// A file of a pull request's, as the Changes tab lists one: nothing to
/// stage.
pub(crate) fn listed_file(file: &WireChangedFile) -> FileRow {
    FileRow {
        checked: None,
        ..file_row(file, 0)
    }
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
        path: file.path.clone(),
        name,
        folder,
        depth,
        title,
        badge,
        lines,
        checked: Some(match file.staging {
            WireStaging::Unstaged => CheckState::Unchecked,
            WireStaging::Staged => CheckState::Checked,
            WireStaging::Partial => CheckState::Indeterminate,
        }),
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
        staging: WireStaging::Unstaged,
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
            has_parent: true,
        }),
        commits: None,
        commits_unavailable: None,
    })
}

#[cfg(test)]
mod tests {
    use oneiric_protocol::git::{WireCommit, WireRepoStatus};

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
            commits: None,
            commits_unavailable: None,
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
                section: Section::Tracked,
                count: 4,
                checked: Some(CheckState::Unchecked),
                collapsed: false,
            }
        );
        assert_eq!(
            rows[1],
            ChangeRow::File(FileRow {
                path: "assets/logo.png".into(),
                name: "logo.png".into(),
                folder: "assets".into(),
                depth: 0,
                title: "Deleted: assets/logo.png".into(),
                badge: Badge::Deleted,
                lines: None,
                checked: Some(CheckState::Unchecked),
            })
        );
        assert_eq!(
            rows[2],
            ChangeRow::File(FileRow {
                path: "package.json".into(),
                name: "package.json".into(),
                folder: String::new(),
                depth: 0,
                title: "Modified: package.json".into(),
                badge: Badge::Modified,
                lines: Some(("+1".into(), "−0".into())),
                checked: Some(CheckState::Unchecked),
            })
        );
        let ChangeRow::File(renamed) = &rows[3] else {
            panic!("{:?}", rows[3]);
        };
        assert_eq!(
            renamed.title,
            "Renamed: src/server/limits.ts → src/server/middleware/limits.ts"
        );
        assert!(matches!(
            rows[5],
            ChangeRow::Section {
                section: Section::Untracked,
                count: 2,
                ..
            }
        ));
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
                ChangeRow::Section { section, count, .. } => {
                    format!("# {} {count}", section.title())
                }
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

    /// The fixture with `staged` files staged in full and `partial` in
    /// part.
    fn staged(staged: &[&str], partial: &[&str]) -> ChangesModel {
        let WireGitStatus::Repository(mut repo) = fixture_status() else {
            unreachable!()
        };
        for file in &mut repo.files {
            if staged.contains(&file.path.as_str()) {
                file.staging = WireStaging::Staged;
            } else if partial.contains(&file.path.as_str()) {
                file.staging = WireStaging::Partial;
            }
        }
        showing(WireGitStatus::Repository(repo))
    }

    fn section_check(model: &ChangesModel, wanted: Section) -> CheckState {
        model
            .rows()
            .into_iter()
            .find_map(|row| match row {
                ChangeRow::Section {
                    section, checked, ..
                } if section == wanted => checked,
                _ => None,
            })
            .unwrap()
    }

    /// Zed's checkboxes: a section is checked when all its files are
    /// staged, a dash when some are, and a click stages what is not.
    #[test]
    fn checkboxes_say_and_change_what_is_staged() {
        let model = staged(&["package.json"], &["src/server/routes/export.ts"]);
        assert_eq!(
            section_check(&model, Section::Tracked),
            CheckState::Indeterminate
        );
        assert_eq!(
            section_check(&model, Section::Untracked),
            CheckState::Unchecked
        );
        assert_eq!(
            model.toggle_file("package.json"),
            Some(Stage {
                paths: vec!["package.json".into()],
                staged: false
            })
        );
        assert_eq!(
            model.toggle_file("src/server/routes/export.ts"),
            Some(Stage {
                paths: vec!["src/server/routes/export.ts".into()],
                staged: true
            }),
            "partly staged: stage the rest"
        );
        assert_eq!(
            model.toggle_section(Section::Untracked),
            Some(Stage {
                paths: vec![
                    "src/server/middleware/rateLimit.ts".into(),
                    "src/server/routes/export.test.ts".into()
                ],
                staged: true
            })
        );
        assert_eq!(model.stage_all().unwrap().0, STAGE_ALL_LABEL);

        let all = staged(
            &[
                "assets/logo.png",
                "package.json",
                "src/server/middleware/limits.ts",
                "src/server/routes/export.ts",
                "src/server/middleware/rateLimit.ts",
                "src/server/routes/export.test.ts",
            ],
            &[],
        );
        assert_eq!(section_check(&all, Section::Tracked), CheckState::Checked);
        let (label, stage) = all.stage_all().unwrap();
        assert_eq!(label, UNSTAGE_ALL_LABEL);
        assert!(!stage.staged);
        assert_eq!(stage.paths.len(), 7, "six files and the rename's origin");
    }

    #[test]
    fn the_header_sums_the_lines_and_offers_stage_and_unstage_all() {
        let model = staged(&["package.json"], &["src/server/routes/export.ts"]);
        assert_eq!(model.diff_stat(), Some(("+89".into(), "−5".into())));
        let [(stage_label, stage), (unstage_label, unstage)] = model.stage_menu();
        assert_eq!(stage_label, STAGE_ALL_LABEL);
        assert_eq!(
            stage.unwrap().paths.len(),
            6,
            "all but the staged one, and the rename's origin"
        );
        assert_eq!(unstage_label, UNSTAGE_ALL_LABEL);
        assert_eq!(
            unstage.unwrap().paths,
            ["package.json", "src/server/routes/export.ts"]
        );
        let [_, (_, nothing)] = showing(fixture_status()).stage_menu();
        assert_eq!(nothing, None, "nothing staged to unstage");
    }

    #[test]
    fn a_rename_is_staged_and_unstaged_whole() {
        let model = staged(&["src/server/middleware/limits.ts"], &[]);
        assert_eq!(
            model.toggle_file("src/server/middleware/limits.ts"),
            Some(Stage {
                paths: vec![
                    "src/server/middleware/limits.ts".into(),
                    "src/server/limits.ts".into()
                ],
                staged: false
            })
        );
    }

    #[test]
    fn a_folded_section_keeps_its_title_and_hides_its_files() {
        let mut model = showing(fixture_status());
        model.toggle_collapsed(Section::Tracked);
        assert_eq!(
            outline(&model.rows()),
            [
                "# Tracked 4",
                "# Untracked 2",
                "rateLimit.ts src/server/middleware",
                "export.test.ts src/server/routes",
            ]
        );
        model.show(Some(ThreadId::new(99)));
        model.set(ThreadId::new(99), fixture_status());
        assert_eq!(model.rows().len(), 4, "still folded for another thread");
        model.toggle_collapsed(Section::Tracked);
        assert_eq!(model.rows().len(), 8);
    }

    fn sources() -> WireChangeSources {
        WireChangeSources {
            branches: vec!["main".into(), "feature".into()],
            commits: vec![WireCommit {
                sha: "abc1234".into(),
                subject: "Add x".into(),
                has_parent: true,
            }],
            turns: vec![1, 2],
        }
    }

    fn files_of(source_files: &[&str]) -> WireSourceChanges {
        WireSourceChanges::Files {
            files: source_files
                .iter()
                .map(|path| WireChangedFile {
                    path: (*path).into(),
                    from: None,
                    kind: WireChangeKind::Added,
                    added: Some(1),
                    removed: Some(0),
                    staging: WireStaging::Unstaged,
                })
                .collect(),
            omitted: 0,
        }
    }

    /// Zed's mode menu, with commits and turns: choosing another source
    /// asks for its files, which list read-only, in one list.
    #[test]
    fn another_source_lists_its_own_files_read_only() {
        let mut model = showing(fixture_status());
        model.sources_read(THREAD, sources());
        let menu = model.mode_menu();
        assert!(menu.uncommitted.chosen);
        let labels = |choices: &[ModeChoice]| {
            choices
                .iter()
                .map(|choice| (choice.label.clone(), choice.chosen))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(&menu.branches),
            [("main".into(), false), ("feature".into(), false)]
        );
        assert_eq!(labels(&menu.commits), [("abc1234  Add x".into(), false)]);
        assert_eq!(
            labels(&menu.turns),
            [("Turn 2".into(), false), ("Turn 1".into(), false)],
            "newest first"
        );

        let base = WireChangesSource::Base {
            branch: "main".into(),
        };
        let Some(ChangesRequest::Changes {
            request_id: first,
            source,
        }) = model.choose_source(base.clone())
        else {
            panic!("a read");
        };
        assert_eq!(source, base);
        assert_eq!(model.mode_label(), "Since main");
        assert_eq!(model.body(), ChangesBody::Empty(READING_LABEL.into()));
        assert_eq!(model.count(), None, "nothing to count yet");
        assert_eq!(model.choose_source(base.clone()), None, "already shown");
        model.changes_read(first, THREAD, &base, files_of(&["src/b.rs", "a.rs"]));
        let rows = model.rows();
        assert_eq!(rows.len(), 2, "no sections");
        assert!(
            rows.iter()
                .all(|row| matches!(row, ChangeRow::File(FileRow { checked: None, .. })))
        );
        assert_eq!(model.count(), Some(2), "the tab counts the list");
        assert_eq!(model.stage_all(), None, "nothing stages");
        assert_eq!(model.toggle_file("a.rs"), None);
        assert_eq!(model.diff_stat(), Some(("+2".into(), "−0".into())));

        // Replies may come in any order: only the latest request's counts.
        let requests = model.after_status();
        let [
            ChangesRequest::Sources,
            ChangesRequest::Changes {
                request_id: second, ..
            },
        ] = requests[..]
        else {
            panic!("{requests:?}");
        };
        let third = match model.after_status()[..] {
            [_, ChangesRequest::Changes { request_id, .. }] => request_id,
            _ => panic!("a read"),
        };
        model.changes_read(third, THREAD, &base, files_of(&["newest.rs"]));
        model.changes_read(second, THREAD, &base, files_of(&["older.rs"]));
        assert!(matches!(
            &model.rows()[..],
            [ChangeRow::File(FileRow { name, .. })] if name == "newest.rs"
        ));

        let turn = WireChangesSource::Turn { turn: 2 };
        let turn_read = match model.choose_source(turn.clone()) {
            Some(ChangesRequest::Changes { request_id, .. }) => request_id,
            other => panic!("{other:?}"),
        };
        model.changes_read(turn_read, THREAD, &base, files_of(&["late.rs"]));
        assert_eq!(
            model.body(),
            ChangesBody::Empty(READING_LABEL.into()),
            "another source's"
        );
        model.changes_read(
            turn_read,
            THREAD,
            &turn,
            WireSourceChanges::Unavailable {
                message: "no snapshots".into(),
            },
        );
        assert_eq!(model.body(), ChangesBody::Empty("no snapshots".into()));
        assert_eq!(model.after_status(), [ChangesRequest::Sources]);
        assert!(model.mode_menu().turns[0].chosen);

        assert_eq!(model.choose_source(WireChangesSource::Uncommitted), None);
        assert_eq!(model.body(), ChangesBody::Files);
        assert_eq!(model.count(), Some(6));
        assert!(model.stage_all().is_some(), "the working tree stages again");
        model.choose_source(turn);
        model.show(Some(ThreadId::new(99)));
        assert_eq!(model.source(), &WireChangesSource::Uncommitted);
        assert!(
            model.mode_menu().branches.is_empty(),
            "another thread's sources come anew"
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
