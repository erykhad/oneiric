//! The open pull request's Changes tab (ADR 0022; the design canvas's
//! boards 12 and 13): its files, each unfolding to its diff, with the
//! review threads on their lines; lines picked to comment on, at once or
//! in a review; which files the user has viewed; and the bar that starts
//! and submits the review.
//!
//! The daemon parses the diffs and sends them while the tab shows; this
//! lays them out a row a line, so the list draws only those in sight.

use std::sync::Arc;

use oneiric_protocol::ThreadId;
use oneiric_protocol::git::WireChangedFile;
use oneiric_protocol::pull_requests::{
    WireDiffSide, WireLineKind, WireLineRange, WireLineSpot, WireNoDiff, WirePullRequestAction,
    WirePullRequestChanges, WirePullRequestOverview, WireReviewEvent, WireReviewThread,
};

use super::{
    CardIn, EditTarget, OverviewItem, PullRequestPanel, PullRequestRequest, PullRequestTab,
    counted, is_open,
};
use crate::view_model::Tone;
use crate::view_model::changes::{FileRow, listed_file};

/// A file with more lines than this starts folded.
const LONG_FILE: usize = 800;
/// What the review bar says before a review is started.
const REVIEW_NOTE: &str =
    "Comment on any line now, or start a review to send your comments together.";

/// A file in the Changes tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFileRow {
    /// Its place in the list.
    pub index: usize,
    pub file: FileRow,
    /// Its diff is unfolded.
    pub open: bool,
    /// How many threads on it are not resolved.
    pub threads: usize,
    pub viewed: bool,
}

/// A line of a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLineRow {
    pub at: LineAt,
    pub kind: WireLineKind,
    /// Its number after the change, or before it for one deleted.
    pub number: Option<u32>,
    pub text: Arc<str>,
    /// It is one of the lines being commented on.
    pub selected: bool,
    /// It is the first of them.
    pub starts_selection: bool,
    /// It begins, or ends, a run of lines: a thread or a gap is before or
    /// after it.
    pub first: bool,
    pub last: bool,
}

/// Which line of the diffs: its file, hunk and place in that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineAt {
    pub file: usize,
    pub hunk: usize,
    pub line: usize,
}

/// The lines being commented on: from where they were picked to where the
/// pointer went, in one hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LineSelection {
    from: LineAt,
    to: usize,
    /// The pointer is still down.
    dragging: bool,
}

impl LineSelection {
    fn contains(&self, at: LineAt) -> bool {
        let (first, last) = self.ends();
        (at.file, at.hunk) == (self.from.file, self.from.hunk) && (first..=last).contains(&at.line)
    }

    fn ends(&self) -> (usize, usize) {
        (self.from.line.min(self.to), self.from.line.max(self.to))
    }
}

/// The bar at the Changes tab's foot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewBar {
    pub note: String,
    /// "1 of 6 viewed", and those numbers; `None` while a review is
    /// started, whose summary takes the place.
    pub viewed: Option<(String, (usize, usize))>,
    /// "Add a summary" may be offered.
    pub summary: bool,
    /// The main button: what it says, in what tone, and what it does.
    pub main: (&'static str, Tone, ReviewStep),
    /// The others, in its menu.
    pub menu: Vec<(&'static str, ReviewStep)>,
    /// Something is being done to the pull request.
    pub busy: bool,
}

/// What a button of the review bar does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewStep {
    Start,
    Submit(WireReviewEvent),
}

/// The diffs as sent, their lines shared with the rows that draw them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Diffs {
    pub(super) head_oid: String,
    files: Vec<DiffFile>,
    more: bool,
    /// The files viewed, for those the pull request itself does not list.
    viewed: Vec<String>,
    problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiffFile {
    file: WireChangedFile,
    missing: Option<WireNoDiff>,
    hunks: Vec<(Arc<str>, Vec<DiffLine>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiffLine {
    kind: WireLineKind,
    old: Option<u32>,
    new: Option<u32>,
    text: Arc<str>,
}

impl DiffLine {
    fn number(&self) -> Option<u32> {
        self.new.or(self.old)
    }

    /// Where a comment on it goes.
    fn spot(&self) -> Option<WireLineSpot> {
        let (side, line) = match self.kind {
            WireLineKind::Deleted => (WireDiffSide::Old, self.old?),
            WireLineKind::Added | WireLineKind::Context => (WireDiffSide::New, self.new?),
        };
        Some(WireLineSpot { side, line })
    }

    /// Whether `thread` is on it.
    fn has(&self, thread: &WireReviewThread) -> bool {
        let number = match thread.side {
            WireDiffSide::Old => self.old,
            WireDiffSide::New => self.new,
        };
        number.is_some() && number == thread.line
    }
}

impl DiffFile {
    /// Whether one of the lines shown is `thread`'s.
    fn shows(&self, thread: &WireReviewThread) -> bool {
        self.missing.is_none()
            && self
                .hunks
                .iter()
                .any(|(_, lines)| lines.iter().any(|line| line.has(thread)))
    }
}

impl Diffs {
    /// The lines `picked` in `was`, where they are here: the same lines, by
    /// the numbers a comment names them by and their text, in one hunk.
    fn refind(&self, picked: &LineSelection, was: &Self) -> Option<LineSelection> {
        let (first, last) = picked.ends();
        let file = was.files.get(picked.from.file)?;
        let lines = file.hunks.get(picked.from.hunk)?.1.get(first..=last)?;
        let at = self
            .files
            .iter()
            .position(|now| now.file.path == file.file.path)?;
        let same =
            |a: &DiffLine, b: &DiffLine| (a.kind, a.spot(), &a.text) == (b.kind, b.spot(), &b.text);
        self.files
            .get(at)?
            .hunks
            .iter()
            .enumerate()
            .find_map(|(hunk, (_, now))| {
                let start = now
                    .windows(lines.len())
                    .position(|run| run.iter().zip(lines).all(|(a, b)| same(a, b)))?;
                Some(LineSelection {
                    from: LineAt {
                        file: at,
                        hunk,
                        line: start + (picked.from.line - first),
                    },
                    to: start + (picked.to - first),
                    dragging: picked.dragging,
                })
            })
    }
}

/// Whether the Changes tab has `thread`: one whose line is gone and that is
/// settled is left to the activity.
pub(super) fn is_listed(thread: &WireReviewThread) -> bool {
    thread.line.is_some() || thread.on_file || !thread.resolved
}

/// `text` with tabs as spaces, which every line of code is drawn with.
pub(super) fn untabbed(text: String) -> String {
    if text.contains('\t') {
        text.replace('\t', "    ")
    } else {
        text
    }
}

impl From<WirePullRequestChanges> for Diffs {
    fn from(changes: WirePullRequestChanges) -> Self {
        Self {
            head_oid: changes.head_oid,
            files: changes
                .files
                .into_iter()
                .map(|diff| DiffFile {
                    file: diff.file,
                    missing: diff.missing,
                    hunks: diff
                        .hunks
                        .into_iter()
                        .map(|hunk| {
                            let lines = hunk.lines.into_iter().map(|line| DiffLine {
                                kind: line.kind,
                                old: line.old,
                                new: line.new,
                                text: untabbed(line.text).into(),
                            });
                            (hunk.context.into(), lines.collect())
                        })
                        .collect(),
                })
                .collect(),
            more: changes.more,
            viewed: changes.viewed,
            problem: changes.problem,
        }
    }
}

impl PullRequestPanel {
    /// What the open pull request changes came.
    pub fn set_changes(
        &mut self,
        thread_id: ThreadId,
        number: u64,
        changes: WirePullRequestChanges,
    ) {
        if self.open_key() != Some((thread_id, number)) {
            return;
        }
        let now = Diffs::from(changes);
        let was = self.diffs.take().map(|(_, was)| was);
        // A push to it, or to the branch it is based on, may have moved the
        // lines picked, or taken them away; what was written is kept.
        self.selection = self
            .selection
            .take()
            .and_then(|picked| now.refind(&picked, was.as_ref()?));
        if self.selection.is_none() && matches!(self.editing, Some(EditTarget::Lines(_))) {
            self.editing = None;
        }
        // Marks on files the pull request itself does not list: these say
        // so too, or GitHub may have taken them back for the new commits.
        let same = was.is_some_and(|was| was.head_oid == now.head_oid);
        let listed: Vec<String> = self.read().map_or_else(Vec::new, |pull| {
            pull.files.iter().map(|file| file.path.clone()).collect()
        });
        self.acts.viewed.retain(|(of, path), mark| {
            *of != (thread_id, number)
                || mark.reads == 0
                || listed.contains(path)
                || (same && mark.viewed != now.viewed.contains(path))
        });
        self.diffs = Some((number, now));
    }

    /// Fold every file away, or list them again.
    pub fn toggle_files(&mut self) {
        self.files_folded = !self.files_folded;
    }

    /// Unfold the file at `index`, or fold it.
    pub fn toggle_file(&mut self, index: usize) {
        let Some(pull) = self.read() else {
            return;
        };
        let file = self
            .diffs
            .as_ref()
            .and_then(|(_, diffs)| diffs.files.get(index));
        if let Some(file) = file {
            let (path, open) = (file.file.path.clone(), self.is_unfolded(file, pull));
            self.unfolded.insert(path, !open);
        }
    }

    fn is_unfolded(&self, file: &DiffFile, pull: &WirePullRequestOverview) -> bool {
        self.unfolded
            .get(&file.file.path)
            .copied()
            .unwrap_or_else(|| {
                let lines: usize = file.hunks.iter().map(|(_, lines)| lines.len()).sum();
                !self.is_viewed(&file.file.path, pull) && lines <= LONG_FILE
            })
    }

    fn is_viewed(&self, path: &str, pull: &WirePullRequestOverview) -> bool {
        self.open_key()
            .and_then(|key| self.acts.viewed.get(&(key, path.to_owned())))
            .map_or_else(
                || {
                    let is = |viewed: &String| viewed == path;
                    if pull.files.iter().any(|file| file.path == path) {
                        return pull.viewed.iter().any(is);
                    }
                    self.diffs
                        .as_ref()
                        .is_some_and(|(_, diffs)| diffs.viewed.iter().any(is))
                },
                |mark| mark.viewed,
            )
    }

    /// Mark the file at `index` as viewed, or not: it folds, or unfolds.
    pub fn toggle_viewed(&mut self, index: usize) -> Option<PullRequestRequest> {
        let key = self.open_key()?;
        let pull = self.read()?;
        let path = self.path_at(index)?;
        let viewed = !self.is_viewed(&path, pull);
        let repository = pull.repository.clone();
        self.unfolded.remove(&path);
        let id = self.acts.next_id();
        self.acts.viewed.insert(
            (key, path.clone()),
            super::Mark {
                id,
                viewed,
                reads: 0,
            },
        );
        Some(PullRequestRequest {
            id,
            thread_id: key.0,
            repository,
            number: key.1,
            action: WirePullRequestAction::MarkViewed { path, viewed },
        })
    }

    /// The path of the file at `index`: the diffs' list, or until they
    /// come the overview's.
    fn path_at(&self, index: usize) -> Option<String> {
        match &self.diffs {
            Some((_, diffs)) => Some(diffs.files.get(index)?.file.path.clone()),
            None => Some(self.read()?.files.get(index)?.path.clone()),
        }
    }

    // Picking lines to comment on.

    /// The pointer went down on a line's number: comment on it, or, with
    /// `extend`, on every line from those picked to it.
    pub fn press_line(&mut self, at: LineAt, extend: bool) {
        match &mut self.selection {
            Some(picked)
                if extend && (picked.from.file, picked.from.hunk) == (at.file, at.hunk) =>
            {
                picked.to = at.line;
                picked.dragging = true;
            }
            _ => {
                self.selection = Some(LineSelection {
                    from: at,
                    to: at.line,
                    dragging: true,
                });
            }
        }
    }

    /// The pointer, still down, went over a line: whether that changes
    /// which are picked.
    pub fn drag_line(&mut self, at: LineAt) -> bool {
        match &mut self.selection {
            Some(picked)
                if picked.dragging
                    && (picked.from.file, picked.from.hunk) == (at.file, at.hunk)
                    && picked.to != at.line =>
            {
                picked.to = at.line;
                true
            }
            _ => false,
        }
    }

    /// Lines are being picked.
    pub fn is_dragging(&self) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|picked| picked.dragging)
    }

    /// The pointer came up: write the comment under the lines picked.
    pub fn release_lines(&mut self) {
        let Some(picked) = &mut self.selection else {
            return;
        };
        picked.dragging = false;
        let file = picked.from.file;
        if let Some(path) = self.path_at(file) {
            self.editing = Some(EditTarget::Lines(path));
        }
    }

    /// The lines picked, first to last.
    fn picked(&self) -> Option<(&DiffFile, &DiffLine, &DiffLine)> {
        let picked = self.selection.as_ref()?;
        let file = self.diffs.as_ref()?.1.files.get(picked.from.file)?;
        let (_, lines) = file.hunks.get(picked.from.hunk)?;
        let (first, last) = picked.ends();
        Some((file, lines.get(first)?, lines.get(last)?))
    }

    pub(super) fn selected_lines(&self) -> Option<WireLineRange> {
        let (file, first, last) = self.picked()?;
        let (start, end) = (first.spot()?, last.spot()?);
        Some(WireLineRange {
            path: file.file.path.clone(),
            end,
            start: (start != end).then_some(start),
        })
    }

    pub(super) fn selection_title(&self) -> Option<String> {
        let (_, first, last) = self.picked()?;
        let (first, last) = (first.number()?, last.number()?);
        Some(if first == last {
            format!("Comment on line {first}")
        } else {
            format!("Comment on lines {first}–{last}")
        })
    }

    // The review.

    /// The bar at the Changes tab's foot, while it shows.
    pub fn review_bar(&self) -> Option<ReviewBar> {
        if self.tab != PullRequestTab::Changes {
            return None;
        }
        let pull = self.read()?;
        let paths: Vec<&str> = match &self.diffs {
            Some((_, diffs)) => diffs
                .files
                .iter()
                .map(|diff| diff.file.path.as_str())
                .collect(),
            None => pull.files.iter().map(|file| file.path.as_str()).collect(),
        };
        let viewed = paths
            .iter()
            .filter(|path| self.is_viewed(path, pull))
            .count();
        // GitHub takes no verdict of one's own, nor of one that is done.
        let judges = !pull.own && is_open(pull);
        let submit = |label, event| (label, ReviewStep::Submit(event));
        let (note, main, menu) = match pull.pending_review {
            None => (
                REVIEW_NOTE.to_owned(),
                ("Start review", Tone::Accent, ReviewStep::Start),
                if judges {
                    vec![submit("Approve", WireReviewEvent::Approve)]
                } else {
                    Vec::new()
                },
            ),
            Some(pending) => {
                let note = match pending {
                    0 => "Comments you add wait here until you submit.".to_owned(),
                    1 => "1 pending comment goes with it.".to_owned(),
                    n => format!("{n} pending comments go with it."),
                };
                if judges {
                    (
                        note,
                        (
                            "Approve and submit",
                            Tone::Accent,
                            ReviewStep::Submit(WireReviewEvent::Approve),
                        ),
                        vec![
                            submit("Comment only", WireReviewEvent::Comment),
                            submit("Request changes", WireReviewEvent::RequestChanges),
                        ],
                    )
                } else {
                    (
                        note,
                        (
                            "Submit review",
                            Tone::Accent,
                            ReviewStep::Submit(WireReviewEvent::Comment),
                        ),
                        Vec::new(),
                    )
                }
            }
        };
        Some(ReviewBar {
            note,
            viewed: pull.pending_review.is_none().then(|| {
                (
                    format!("{viewed} of {} viewed", paths.len()),
                    (viewed, paths.len()),
                )
            }),
            summary: pull.pending_review.is_some() && self.editing != Some(EditTarget::Summary),
            main,
            menu,
            busy: self.running().is_some(),
        })
    }

    /// Where the review's summary is being written, if it is.
    pub fn summary_editor(&self) -> Option<super::EditorBox> {
        self.editor_at(&EditTarget::Summary)
    }

    /// Do `step`; `text` is what the text field holds, the review's summary
    /// if that is being written.
    pub fn review(&mut self, step: ReviewStep, text: &str) -> Option<PullRequestRequest> {
        let head_oid = self.read()?.merging.head_oid.clone();
        match step {
            ReviewStep::Start => self.start(WirePullRequestAction::StartReview { head_oid }, None),
            ReviewStep::Submit(event) => {
                let body = self.summary(text);
                self.start(
                    WirePullRequestAction::SubmitReview {
                        event,
                        body,
                        head_oid,
                    },
                    Some(EditTarget::Summary),
                )
            }
        }
    }

    /// Throw the review started away, its comments too.
    pub fn discard_review(&mut self) -> Option<PullRequestRequest> {
        self.start(
            WirePullRequestAction::DiscardReview,
            Some(EditTarget::Summary),
        )
    }

    /// Show review thread `id` on its lines.
    pub fn show_in_changes(&mut self, id: &str) {
        let Some(thread) = self
            .read()
            .and_then(|pull| pull.threads.iter().find(|thread| thread.id == id))
        else {
            return;
        };
        let path = thread.path.clone();
        self.unfolded.insert(path, true);
        self.files_folded = false;
        self.tab = PullRequestTab::Changes;
        self.reveal = Some(id.to_owned());
    }

    /// Where in `items` the thread asked for ([`Self::show_in_changes`])
    /// is, once; nowhere until the diffs come.
    pub fn take_reveal(&mut self, items: &[OverviewItem]) -> Option<usize> {
        let id = self.reveal.as_ref()?;
        self.diffs.as_ref()?;
        let at = items
            .iter()
            .position(|item| matches!(item, OverviewItem::Thread(card) if card.id == *id));
        self.reveal = None;
        at
    }

    /// The Changes tab's rows.
    pub(super) fn changes(
        &self,
        pull: &WirePullRequestOverview,
        now: u64,
        items: &mut Vec<OverviewItem>,
    ) {
        if let Some(pending) = pull.pending_review {
            items.push(OverviewItem::ReviewBanner {
                text: match pending {
                    0 => "Reviewing · no comments yet".to_owned(),
                    n => format!("Reviewing · {}", counted(u64::from(n), "pending comment")),
                },
                busy: self.running().is_some(),
            });
        }
        items.push(OverviewItem::Files {
            count: pull.changed_files,
            open: !self.files_folded,
        });
        let problem = self
            .diffs
            .as_ref()
            .and_then(|(_, diffs)| diffs.problem.clone());
        items.extend(problem.map(OverviewItem::Problem));
        if self.files_folded {
            return;
        }
        let Some((_, diffs)) = &self.diffs else {
            // Named at once; their diffs follow.
            items.extend(pull.files.iter().enumerate().map(|(index, file)| {
                OverviewItem::DiffFile(DiffFileRow {
                    index,
                    file: listed_file(file),
                    open: false,
                    threads: 0,
                    viewed: self.is_viewed(&file.path, pull),
                })
            }));
            items.push(OverviewItem::Note("Reading the changes…".to_owned()));
            return;
        };
        for (index, diff) in diffs.files.iter().enumerate() {
            let threads: Vec<&WireReviewThread> = pull
                .threads
                .iter()
                .filter(|thread| thread.path == diff.file.path && is_listed(thread))
                .collect();
            let open = self.is_unfolded(diff, pull);
            items.push(OverviewItem::DiffFile(DiffFileRow {
                index,
                file: listed_file(&diff.file),
                open,
                threads: threads.iter().filter(|thread| !thread.resolved).count(),
                viewed: self.is_viewed(&diff.file.path, pull),
            }));
            if open {
                items.extend(
                    threads
                        .iter()
                        .filter(|thread| !diff.shows(thread))
                        .map(|thread| {
                            OverviewItem::Thread(self.thread_card(thread, CardIn::File, now))
                        }),
                );
                self.diff_rows(index, diff, &threads, now, items);
            }
        }
        // The user's own waiting on files not listed: here is the only place
        // to change them.
        items.extend(
            pull.threads
                .iter()
                .filter(|thread| {
                    thread.comments.iter().any(|comment| comment.pending)
                        && !diffs.files.iter().any(|diff| diff.file.path == thread.path)
                })
                .map(|thread| OverviewItem::Thread(self.thread_card(thread, CardIn::File, now))),
        );
        if diffs.more {
            let left_out = pull.changed_files.saturating_sub(diffs.files.len() as u64);
            if left_out > 0 {
                items.push(OverviewItem::Note(format!("{left_out} more on GitHub.")));
            }
        }
        items.push(OverviewItem::Gap);
    }

    /// The rows of one file's diff, `threads` under their lines.
    fn diff_rows(
        &self,
        file: usize,
        diff: &DiffFile,
        threads: &[&WireReviewThread],
        now: u64,
        items: &mut Vec<OverviewItem>,
    ) {
        if let Some(missing) = diff.missing {
            let why = match missing {
                WireNoDiff::NoLines => "No lines to show.",
                WireNoDiff::TooLarge => "Too large to show here. GitHub's page may have it.",
            };
            items.push(OverviewItem::Note(why.to_owned()));
            return;
        }
        if diff.hunks.is_empty() {
            items.push(OverviewItem::Note("Renamed, nothing else.".to_owned()));
            return;
        }
        let target = EditTarget::Lines(diff.file.path.clone());
        let editor = self
            .selection
            .as_ref()
            .filter(|picked| picked.from.file == file && !picked.dragging)
            .and_then(|picked| Some((picked, self.editor_at(&target)?)));
        for (hunk, (context, lines)) in diff.hunks.iter().enumerate() {
            if hunk > 0 || !context.is_empty() {
                items.push(OverviewItem::HunkGap(Arc::clone(context)));
            }
            let mut first = true;
            for (index, line) in lines.iter().enumerate() {
                let at = LineAt {
                    file,
                    hunk,
                    line: index,
                };
                let under: Vec<&&WireReviewThread> =
                    threads.iter().filter(|thread| line.has(thread)).collect();
                let editor = editor
                    .as_ref()
                    .filter(|(picked, _)| picked.from.hunk == hunk && picked.ends().1 == index)
                    .map(|(_, editor)| editor.clone());
                let last = index + 1 == lines.len() || !under.is_empty() || editor.is_some();
                items.push(OverviewItem::DiffLine(DiffLineRow {
                    at,
                    kind: line.kind,
                    number: line.number(),
                    text: Arc::clone(&line.text),
                    selected: self
                        .selection
                        .as_ref()
                        .is_some_and(|picked| picked.contains(at)),
                    starts_selection: self
                        .selection
                        .as_ref()
                        .is_some_and(|picked| picked.contains(at) && picked.ends().0 == index),
                    first,
                    last,
                }));
                first = last;
                items.extend(under.into_iter().map(|thread| {
                    OverviewItem::Thread(self.thread_card(thread, CardIn::Lines, now))
                }));
                items.extend(editor.map(OverviewItem::Editor));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{fixture_changes, fixture_reviewing};
    use super::super::{CommandOutcome, Mark};
    use super::*;

    const NOW: u64 = 1_800_000_000_000;
    const THREAD: ThreadId = ThreadId::new(1);
    /// `rateLimit(...)`, line 21 of export.ts, in the second file.
    const LINE: LineAt = LineAt {
        file: 1,
        hunk: 0,
        line: 3,
    };

    fn outline(panel: &PullRequestPanel) -> Vec<String> {
        panel
            .overview(NOW)
            .into_iter()
            .skip(1)
            .map(|item| match item {
                OverviewItem::Files { count, .. } => format!("files {count}"),
                OverviewItem::DiffFile(row) => format!(
                    "{} {}{}",
                    if row.open { "v" } else { ">" },
                    row.file.name,
                    if row.viewed { " viewed" } else { "" }
                ),
                OverviewItem::DiffLine(line) => format!(
                    "{}{}{}{}",
                    if line.selected { "*" } else { "" },
                    line.number.unwrap_or_default(),
                    match line.kind {
                        WireLineKind::Added => "+",
                        WireLineKind::Deleted => "-",
                        WireLineKind::Context => "",
                    },
                    if line.last { "|" } else { "" }
                ),
                OverviewItem::Thread(card) => format!("thread {}", card.place),
                OverviewItem::Editor(editor) => editor.title.unwrap_or_default(),
                OverviewItem::HunkGap(_) => "gap".to_owned(),
                OverviewItem::ReviewBanner { text, .. } | OverviewItem::Note(text) => text,
                OverviewItem::Gap => "end".to_owned(),
                item => format!("{item:?}"),
            })
            .collect()
    }

    #[test]
    fn a_file_unfolds_to_its_diff_with_the_threads_on_their_lines() {
        let mut panel = fixture_changes(THREAD, NOW);
        assert_eq!(
            outline(&panel),
            [
                "files 3",
                "> rateLimit.ts viewed",
                "v export.ts",
                "gap",
                "19",
                "20-",
                "20+",
                "21+|",
                "thread export.ts:21",
                "22|",
                "v rateLimit.test.ts",
                "1+|",
                "end",
            ]
        );
        panel.toggle_file(1);
        panel.toggle_file(2);
        assert_eq!(
            outline(&panel)[1..4],
            [
                "> rateLimit.ts viewed",
                "> export.ts",
                "> rateLimit.test.ts"
            ]
        );
        panel.toggle_files();
        assert_eq!(outline(&panel), ["files 3"]);
    }

    #[test]
    fn until_the_diffs_come_the_files_are_named() {
        let mut panel = fixture_changes(THREAD, NOW);
        panel.diffs = None;
        let rows = outline(&panel);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[4], "Reading the changes…");
    }

    /// Dragging picks lines of one hunk; the comment is written under the
    /// last of them once the pointer is up.
    #[test]
    fn lines_are_picked_by_dragging_and_commented_on() {
        let mut panel = fixture_changes(THREAD, NOW);
        panel.press_line(LINE, false);
        assert!(panel.drag_line(LineAt { line: 1, ..LINE }));
        assert!(!panel.drag_line(LineAt { file: 2, ..LINE }), "another file");
        assert!(!outline(&panel).iter().any(|row| row.contains("Comment on")));
        panel.release_lines();
        let rows = outline(&panel);
        assert_eq!(
            rows[4..10],
            [
                "19",
                "*20-",
                "*20+",
                "*21+|",
                "thread export.ts:21",
                "Comment on lines 20–21"
            ]
        );
        panel.follow_editor("");
        let request = panel.submit_edit("Why?", true).unwrap();
        assert_eq!(
            request.action,
            WirePullRequestAction::CommentOnLines {
                lines: WireLineRange {
                    path: "src/server/routes/export.ts".into(),
                    end: WireLineSpot {
                        side: WireDiffSide::New,
                        line: 21
                    },
                    start: Some(WireLineSpot {
                        side: WireDiffSide::Old,
                        line: 20
                    }),
                },
                body: "Why?".into(),
                head_oid: "8d2b771e0c0f4b1f9b3c1c0d5a7e6f4b2a190817".into(),
                in_review: false,
            }
        );
    }

    #[test]
    fn one_line_needs_no_range_and_shift_extends_it() {
        let mut panel = fixture_changes(THREAD, NOW);
        panel.press_line(LINE, false);
        panel.release_lines();
        assert_eq!(panel.selected_lines().unwrap().start, None);
        assert_eq!(panel.selection_title().unwrap(), "Comment on line 21");
        panel.press_line(LineAt { line: 4, ..LINE }, true);
        panel.release_lines();
        assert_eq!(panel.selection_title().unwrap(), "Comment on lines 21–22");
        panel.cancel_edit();
        assert_eq!(panel.selected_lines(), None);
    }

    /// New commits may have moved the lines: they are let go of, but not
    /// what was written.
    #[test]
    fn new_commits_drop_the_lines_picked_and_keep_the_text() {
        let mut panel = fixture_changes(THREAD, NOW);
        panel.press_line(LINE, false);
        panel.release_lines();
        panel.follow_editor("");
        panel.set_changes(
            THREAD,
            31,
            WirePullRequestChanges {
                head_oid: "new".into(),
                files: Vec::new(),
                more: false,
                viewed: Vec::new(),
                problem: None,
            },
        );
        assert_eq!(panel.editing(), None);
        assert_eq!(panel.follow_editor("Why?"), None);
        panel.edit(EditTarget::Lines("src/server/routes/export.ts".into()));
        assert_eq!(panel.follow_editor("").as_deref(), Some("Why?"));
    }

    /// A push to the branch it is based on puts lines elsewhere in the
    /// list: the comment stays on those it is about.
    #[test]
    fn the_lines_picked_are_found_again_when_the_diffs_change() {
        let mut panel = fixture_changes(THREAD, NOW);
        panel.press_line(LINE, false);
        panel.drag_line(LineAt { line: 2, ..LINE });
        panel.release_lines();
        let before = panel.selected_lines().unwrap();
        let mut changes = wire_changes(&panel);
        // The first file is as it was before, and the second gained a line
        // at its top and an earlier hunk, its old numbers moved.
        changes.files.remove(0);
        let hunk = changes.files[0].hunks[0].clone();
        let mut earlier = hunk;
        earlier.lines.truncate(1);
        changes.files[0].hunks[0]
            .lines
            .insert(0, earlier.lines[0].clone());
        for line in &mut changes.files[0].hunks[0].lines {
            line.old = line.old.map(|old| old + 7);
        }
        changes.files[0].hunks.insert(0, earlier);
        panel.set_changes(THREAD, 31, changes.clone());
        assert_eq!(panel.selected_lines(), Some(before));
        assert!(matches!(panel.editing(), Some(EditTarget::Lines(_))));
        assert!(outline(&panel).contains(&"Comment on lines 20–21".to_owned()));

        // Reworded, the line is another.
        changes.files[0].hunks[1].lines[4].text = "  rateLimit(),".into();
        panel.set_changes(THREAD, 31, changes);
        assert_eq!((panel.selected_lines(), panel.editing()), (None, None));
    }

    /// The panel's diffs as the daemon sent them.
    fn wire_changes(panel: &PullRequestPanel) -> WirePullRequestChanges {
        use oneiric_protocol::pull_requests::{WireDiffHunk, WireDiffLine, WireFileDiff};
        let (_, diffs) = panel.diffs.as_ref().unwrap();
        WirePullRequestChanges {
            head_oid: diffs.head_oid.clone(),
            files: diffs
                .files
                .iter()
                .map(|diff| WireFileDiff {
                    file: diff.file.clone(),
                    hunks: diff
                        .hunks
                        .iter()
                        .map(|(context, lines)| WireDiffHunk {
                            context: context.to_string(),
                            lines: lines
                                .iter()
                                .map(|line| WireDiffLine {
                                    kind: line.kind,
                                    old: line.old,
                                    new: line.new,
                                    text: line.text.to_string(),
                                })
                                .collect(),
                        })
                        .collect(),
                    missing: diff.missing,
                })
                .collect(),
            more: diffs.more,
            viewed: diffs.viewed.clone(),
            problem: None,
        }
    }

    /// A thread none of the lines shown is on goes under its file, saying
    /// where it is; one of the user's own waiting on a file that is not
    /// there goes after them all.
    #[test]
    fn a_thread_on_no_line_shown_is_under_its_file() {
        let mut panel = fixture_changes(THREAD, NOW);
        let (number, mut view) = panel.view.clone().unwrap();
        let threads = &mut view.pull_request.as_mut().unwrap().threads;
        threads[0].on_file = true;
        threads[0].line = None;
        let mut gone = threads[0].clone();
        gone.id = "PRRT_3".into();
        gone.on_file = false;
        let mut settled = gone.clone();
        settled.id = "PRRT_4".into();
        settled.resolved = true;
        let mut elsewhere = gone.clone();
        elsewhere.id = "PRRT_5".into();
        elsewhere.path = "src/old.ts".into();
        threads.extend([gone, settled, elsewhere.clone()]);
        elsewhere.id = "PRRT_6".into();
        elsewhere.comments[0].pending = true;
        threads.push(elsewhere);
        panel.set_view(THREAD, number, view);
        let rows = outline(&panel);
        assert_eq!(
            rows[2..6],
            [
                "v export.ts",
                "thread export.ts · whole file",
                "thread export.ts · outdated",
                "gap"
            ]
        );
        assert_eq!(rows[rows.len() - 2..], ["thread old.ts · outdated", "end"]);
        let cards: Vec<(bool, bool)> = panel
            .overview(NOW)
            .into_iter()
            .filter_map(|item| match item {
                OverviewItem::Thread(card) => Some((card.headed, card.excerpt.is_empty())),
                _ => None,
            })
            .collect();
        assert_eq!(cards, [(true, false); 3]);
    }

    /// The pull request itself says what was viewed of its first hundred
    /// files only; the rest comes with the diffs.
    #[test]
    fn a_file_the_pull_request_does_not_list_stays_viewed() {
        let mut panel = fixture_changes(THREAD, NOW);
        let (number, mut view) = panel.view.clone().unwrap();
        let pull = view.pull_request.as_mut().unwrap();
        pull.files.retain(|file| !file.path.ends_with("export.ts"));
        panel.set_view(THREAD, number, view.clone());
        let viewed = |panel: &PullRequestPanel| panel.review_bar().unwrap().viewed.unwrap().1.0;
        assert_eq!(viewed(&panel), 1);
        let request = panel.toggle_viewed(1).unwrap();
        panel.acted((THREAD, 31), request.id, CommandOutcome::Accepted);
        for _ in 0..5 {
            panel.set_view(THREAD, number, view.clone());
        }
        assert_eq!(viewed(&panel), 2, "no read says otherwise");
        // The diffs as they were read before the mark.
        let mut changes = wire_changes(&panel);
        panel.set_changes(THREAD, 31, changes.clone());
        assert_eq!(viewed(&panel), 2);
        changes.head_oid = "new".into();
        panel.set_changes(THREAD, 31, changes.clone());
        assert_eq!(viewed(&panel), 1, "GitHub takes it back when it changes");
        changes.viewed = vec!["src/server/routes/export.ts".into()];
        panel.set_changes(THREAD, 31, changes);
        assert_eq!(viewed(&panel), 2);
    }

    /// A file marked as viewed folds at once, and stays so while GitHub
    /// still says otherwise.
    #[test]
    fn a_viewed_file_folds_at_once() {
        let mut panel = fixture_changes(THREAD, NOW);
        let bar = panel.review_bar().unwrap();
        assert_eq!(bar.viewed.unwrap().0, "1 of 3 viewed");
        let request = panel.toggle_viewed(1).unwrap();
        assert_eq!(
            request.action,
            WirePullRequestAction::MarkViewed {
                path: "src/server/routes/export.ts".into(),
                viewed: true
            }
        );
        // Another may be marked meanwhile.
        assert!(panel.toggle_viewed(2).is_some());
        assert_eq!(
            panel.review_bar().unwrap().viewed.unwrap().0,
            "3 of 3 viewed"
        );
        assert_eq!(outline(&panel)[2], "> export.ts viewed");
        let view = panel.view.clone().unwrap().1;
        panel.set_view(THREAD, 31, view);
        assert_eq!(
            panel.review_bar().unwrap().viewed.unwrap().0,
            "3 of 3 viewed"
        );
        panel.acted(
            (THREAD, 31),
            request.id,
            CommandOutcome::Failed("offline".into()),
        );
        assert_eq!(
            panel.review_bar().unwrap().viewed.unwrap().0,
            "2 of 3 viewed"
        );
        assert_eq!(panel.action_problem(), Some("offline"));
        assert!(matches!(
            panel.acts.viewed.values().next(),
            Some(Mark { viewed: true, .. })
        ));
    }

    #[test]
    fn a_review_is_started_then_submitted_with_its_summary() {
        let mut panel = fixture_changes(THREAD, NOW);
        let bar = panel.review_bar().unwrap();
        assert_eq!(bar.main.0, "Start review");
        assert!(bar.menu.is_empty(), "nobody approves their own");
        assert!(matches!(
            panel.review(ReviewStep::Start, "").unwrap().action,
            WirePullRequestAction::StartReview { .. }
        ));

        let mut panel = fixture_reviewing(THREAD, NOW);
        assert_eq!(outline(&panel)[0], "Reviewing · 1 pending comment");
        let bar = panel.review_bar().unwrap();
        assert_eq!(bar.main.0, "Approve and submit");
        assert_eq!(bar.note, "1 pending comment goes with it.");
        panel.edit(EditTarget::Summary);
        panel.follow_editor("");
        let request = panel.review(bar.menu[1].1, " Not yet. ").unwrap();
        assert!(matches!(
            request.action,
            WirePullRequestAction::SubmitReview {
                event: WireReviewEvent::RequestChanges,
                body,
                ..
            } if body == "Not yet."
        ));
    }

    #[test]
    fn a_thread_opens_on_its_lines() {
        let mut panel = fixture_changes(THREAD, NOW);
        panel.toggle_file(1);
        panel.select_tab(PullRequestTab::Conversation);
        panel.show_in_changes("PRRT_1");
        assert_eq!(panel.tab(), PullRequestTab::Changes);
        let items = panel.overview(NOW);
        let at = panel.take_reveal(&items).unwrap();
        assert!(matches!(&items[at], OverviewItem::Thread(card) if card.id == "PRRT_1"));
        assert_eq!(panel.take_reveal(&items), None, "once");
    }
}
