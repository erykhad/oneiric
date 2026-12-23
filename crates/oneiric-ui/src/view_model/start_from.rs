//! What a new thread starts from (ADR 0022), as its composer's pickers
//! offer it: an issue of its project's repository, in the input box, and
//! the base branch of its worktree's new branch, under it.
//!
//! The daemon does the finding as the user types; this model keeps each
//! picker's search, what was found for its latest search (earlier answers
//! are dropped) and what is picked, and says what the new thread starts
//! from.

use oneiric_protocol::start::{
    WireBranchCommit, WireIssueRef, WireStartFrom, WireStartKind, WireStartPoint,
};

use super::commits::relative_time;

/// The two searchable pickers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StartList {
    /// An open issue of the project's GitHub repository.
    Issues,
    /// The branch a worktree's new branch starts from.
    Bases,
}

impl StartList {
    /// What its search field says while empty.
    pub fn placeholder(self) -> &'static str {
        match self {
            StartList::Issues => "Search open issues",
            StartList::Bases => "Search branches",
        }
    }

    /// What the daemon is asked to find for it.
    fn kind(self) -> WireStartKind {
        match self {
            StartList::Issues => WireStartKind::Issue,
            StartList::Bases => WireStartKind::Branch,
        }
    }
}

/// A search to send: `find_start_points` with this id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartSearch {
    pub id: u64,
    pub kind: WireStartKind,
    pub query: String,
}

/// What a row of a picker picks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPick {
    NoIssue,
    Issue(WireIssueRef),
    DefaultBase,
    Base(String),
}

/// One row of a picker's list, in the words to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRow {
    pub pick: StartPick,
    /// `#12345` for an issue.
    pub number: Option<String>,
    /// The issue's title or the branch's name.
    pub label: String,
    /// Where a branch is, or that it is the default; `None` for an issue.
    pub place: Option<BranchPlace>,
    /// The commit a branch is at, if it is known.
    pub commit: Option<WireBranchCommit>,
    /// It is what is picked now.
    pub checked: bool,
    /// It can be picked: not while it answers an earlier search than what
    /// is typed now, so Enter picks nothing the user has not seen.
    pub enabled: bool,
}

/// Where a base branch is, which its icon shows and its section says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchPlace {
    /// Where a new branch starts unless another is picked; over the rest.
    Default,
    Local,
    Remote,
}

impl BranchPlace {
    /// The section it is listed in, as Zed's branch picker names them.
    pub fn section(self) -> Option<&'static str> {
        match self {
            BranchPlace::Default => None,
            BranchPlace::Local => Some("Local branches"),
            BranchPlace::Remote => Some("Remote branches"),
        }
    }
}

impl StartRow {
    /// The line under a branch's name, in the parts a dot sets apart, as
    /// Zed's branch picker has it: who committed to it last, when, and
    /// what. Empty for an issue.
    pub fn detail(&self, now_ms: u64, utc_offset_ms: i64) -> Vec<String> {
        match (&self.commit, self.place) {
            (Some(commit), _) => vec![
                commit.author.clone(),
                relative_time(commit.committed_at_ms, now_ms, utc_offset_ms),
                commit.subject.clone(),
            ],
            (None, Some(BranchPlace::Default)) => vec![DEFAULT_BASE_DETAIL.to_owned()],
            (None, Some(_)) => vec![NO_COMMIT.to_owned()],
            (None, None) => Vec::new(),
        }
    }
}

/// What the daemon found for a search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartPoints {
    /// The project's folder has no git repository, so nothing is offered.
    pub no_repository: bool,
    /// Where a new branch starts by default, if known.
    pub base: Option<String>,
    pub points: Vec<WireStartPoint>,
}

/// Why a search has no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoStartPoints {
    /// It never reached the daemon, or its reply was lost with the
    /// connection: nothing is known.
    Unanswered(String),
    /// The daemon could not find any, in its words.
    Refused(String),
}

/// The base branch while the daemon has not said which is the default.
const DEFAULT_BASE: &str = "Default base";
/// Under the default branch, and under one whose commit is not known.
const DEFAULT_BASE_DETAIL: &str = "The default branch";
const NO_COMMIT: &str = "No commits found";
/// The issue picker with nothing picked, and the row that unpicks one.
const ISSUE_LABEL: &str = "Issue";
const NO_ISSUE: &str = "No issue";

/// One picker's search and what was found for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Found {
    query: String,
    /// The latest search's id (0: none yet); answers to earlier ones are
    /// dropped.
    search: u64,
    /// The latest search has not been answered.
    loading: bool,
    points: Vec<WireStartPoint>,
    /// The query they were found for.
    found_for: String,
    /// Why nothing could be found, in the daemon's words.
    problem: Option<String>,
}

/// The pickers' state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartPicker {
    /// The last search id given, to either list, so an answer finds its
    /// own.
    last_search: u64,
    /// Which draft this is for, counted up by [`Self::reset`].
    draft: u64,
    /// The draft's first search was sent, and not lost.
    asked: bool,
    issues: Found,
    bases: Found,
    /// Where a new branch starts by default (`origin/main`, or the current
    /// branch with no `origin`), once the daemon said.
    default_base: Option<String>,
    issue: Option<WireIssueRef>,
    /// The base branch picked; `None`: the default.
    base: Option<String>,
}

impl StartPicker {
    /// Nothing picked or searched for, for another draft. Search ids go
    /// on, so an answer meant for the last draft (of another project,
    /// say) is dropped.
    pub fn reset(&mut self) {
        *self = Self {
            last_search: self.last_search,
            draft: self.draft + 1,
            ..Self::default()
        };
    }

    /// Which draft this is for: another number once the draft changed.
    pub fn draft(&self) -> u64 {
        self.draft
    }

    fn found_in(&self, list: StartList) -> &Found {
        match list {
            StartList::Issues => &self.issues,
            StartList::Bases => &self.bases,
        }
    }

    fn found_in_mut(&mut self, list: StartList) -> &mut Found {
        match list {
            StartList::Issues => &mut self.issues,
            StartList::Bases => &mut self.bases,
        }
    }

    /// `list` opens, with an empty search: the search to send at once.
    /// What it found before stays until the answer.
    pub fn open(&mut self, list: StartList) -> StartSearch {
        self.found_in_mut(list).query.clear();
        self.search_now(list)
    }

    /// A new search in `list` for what is typed in it.
    fn search_now(&mut self, list: StartList) -> StartSearch {
        self.last_search += 1;
        let search = self.last_search;
        let found = self.found_in_mut(list);
        found.search = search;
        found.loading = true;
        StartSearch {
            id: search,
            kind: list.kind(),
            query: found.query.clone(),
        }
    }

    /// The search that says whether there is a repository and which branch
    /// is its default; `None` once it was sent, unless it was lost.
    pub fn first_search(&mut self) -> Option<StartSearch> {
        if self.asked {
            return None;
        }
        self.asked = true;
        Some(self.search_now(StartList::Bases))
    }

    /// `list`'s search is now `query`; returns its id, to send with
    /// [`Self::search_for`] once typing pauses.
    pub fn set_query(&mut self, list: StartList, query: &str) -> u64 {
        if self.found_in(list).query != query {
            self.last_search += 1;
            let search = self.last_search;
            let found = self.found_in_mut(list);
            found.query = query.to_owned();
            found.search = search;
            found.loading = true;
        }
        self.found_in(list).search
    }

    /// The search to send for id `search`, if `list`'s query has not
    /// changed since; `None` if it has (a later one is coming).
    pub fn search_for(&self, list: StartList, search: u64) -> Option<StartSearch> {
        let found = self.found_in(list);
        (search == found.search).then(|| StartSearch {
            id: search,
            kind: list.kind(),
            query: found.query.clone(),
        })
    }

    /// What the daemon found for search `search`, or why it found
    /// nothing. `false` for an answer to an earlier search, which is
    /// dropped.
    pub fn found(&mut self, search: u64, answer: Result<StartPoints, NoStartPoints>) -> bool {
        let Some(list) = [StartList::Issues, StartList::Bases]
            .into_iter()
            .find(|list| self.found_in(*list).search == search)
        else {
            return false;
        };
        let found = self.found_in_mut(list);
        found.loading = false;
        found.found_for.clone_from(&found.query);
        match answer {
            Ok(StartPoints { base, points, .. }) => {
                found.points = points;
                found.problem = None;
                if base.is_some() {
                    self.default_base = base;
                }
            }
            Err(NoStartPoints::Unanswered(problem)) => {
                found.points.clear();
                found.problem = Some(problem);
                if list == StartList::Bases {
                    self.asked = false;
                }
            }
            Err(NoStartPoints::Refused(problem)) => {
                found.points.clear();
                found.problem = Some(problem);
            }
        }
        true
    }

    /// Whether `list` waits for its latest search's answer.
    pub fn loading(&self, list: StartList) -> bool {
        self.found_in(list).loading
    }

    /// `list`'s rows: first the one that goes back to none (an issue is
    /// picked) or to the default branch, while nothing is searched for,
    /// then what was found.
    pub fn rows(&self, list: StartList) -> Vec<StartRow> {
        let found = self.found_in(list);
        let searching = !found.query.trim().is_empty();
        let enabled = found.found_for == found.query;
        let mut rows = Vec::new();
        match list {
            StartList::Issues if self.issue.is_some() && !searching => rows.push(StartRow {
                pick: StartPick::NoIssue,
                number: None,
                label: NO_ISSUE.to_owned(),
                place: None,
                commit: None,
                checked: false,
                enabled: true,
            }),
            StartList::Bases if !searching => rows.push(StartRow {
                pick: StartPick::DefaultBase,
                number: None,
                label: self.default_base().to_owned(),
                place: Some(BranchPlace::Default),
                commit: None,
                checked: self.base.is_none(),
                enabled: true,
            }),
            StartList::Issues | StartList::Bases => {}
        }
        // As the daemon ordered them: local branches, then origin's.
        rows.extend(found.points.iter().filter_map(|point| match point {
            WireStartPoint::Issue { number, title, .. } => {
                let issue = WireIssueRef {
                    number: *number,
                    title: title.clone(),
                };
                Some(StartRow {
                    checked: self.issue.as_ref().is_some_and(|i| i.number == *number),
                    pick: StartPick::Issue(issue),
                    number: Some(format!("#{number}")),
                    label: title.clone(),
                    place: None,
                    commit: None,
                    enabled,
                })
            }
            WireStartPoint::Branch {
                name,
                local,
                commit,
            } => Some(StartRow {
                checked: self.base.as_ref() == Some(name),
                pick: StartPick::Base(name.clone()),
                number: None,
                label: name.clone(),
                place: Some(if *local {
                    BranchPlace::Local
                } else {
                    BranchPlace::Remote
                }),
                commit: commit.clone(),
                enabled,
            }),
            // Neither list asks for pull requests.
            WireStartPoint::PullRequest { .. } => None,
        }));
        rows
    }

    /// What `list` says when it has no rows.
    pub fn empty_text(&self, list: StartList) -> String {
        match (&self.found_in(list).problem, list) {
            (Some(problem), _) => problem.clone(),
            (None, StartList::Issues) => "No open issue matches.".to_owned(),
            (None, StartList::Bases) => "No branch matches.".to_owned(),
        }
    }

    /// Why `list` could not be searched, in the daemon's words: said under
    /// the rows it keeps.
    pub fn problem(&self, list: StartList) -> Option<&str> {
        self.found_in(list).problem.as_deref()
    }

    pub fn pick(&mut self, pick: StartPick) {
        match pick {
            StartPick::NoIssue => self.issue = None,
            StartPick::Issue(issue) => self.issue = Some(issue),
            StartPick::DefaultBase => self.base = None,
            StartPick::Base(name) => self.base = Some(name),
        }
    }

    /// The issue picked, if any.
    pub fn issue(&self) -> Option<&WireIssueRef> {
        self.issue.as_ref()
    }

    /// The base branch picked, unless it is the default.
    pub fn base(&self) -> Option<&str> {
        self.base.as_deref()
    }

    /// What `list`'s button says: the issue's number or "Issue"; the base
    /// branch.
    pub fn label(&self, list: StartList) -> String {
        match list {
            StartList::Issues => match &self.issue {
                Some(issue) => format!("#{}", issue.number),
                None => ISSUE_LABEL.to_owned(),
            },
            StartList::Bases => self
                .base
                .clone()
                .unwrap_or_else(|| self.default_base().to_owned()),
        }
    }

    /// What `list`'s button says when pointed at.
    pub fn tooltip(&self, list: StartList) -> String {
        match (list, &self.issue) {
            (StartList::Issues, Some(issue)) => {
                format!("Issue #{}: {}", issue.number, issue.title)
            }
            (StartList::Issues, None) => "Start from an issue".to_owned(),
            (StartList::Bases, Some(issue)) => {
                format!(
                    "The branch issue #{}'s new branch starts from",
                    issue.number
                )
            }
            (StartList::Bases, None) => {
                "The branch the worktree's new branch starts from".to_owned()
            }
        }
    }

    fn default_base(&self) -> &str {
        self.default_base.as_deref().unwrap_or(DEFAULT_BASE)
    }

    /// What a new worktree starts from: a new branch, named after the
    /// issue if one is picked, from the base.
    pub fn worktree_start(&self) -> WireStartFrom {
        match (&self.issue, &self.base) {
            (Some(issue), base) => WireStartFrom::Issue {
                number: issue.number,
                title: issue.title.clone(),
                // It goes with the first message, as an attachment.
                seed: false,
                base: base.clone(),
            },
            (None, Some(name)) => WireStartFrom::BaseBranch { name: name.clone() },
            (None, None) => WireStartFrom::DefaultBranch,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(number: u64, title: &str) -> WireStartPoint {
        WireStartPoint::Issue {
            number,
            title: title.into(),
            branch: format!("{number}-branch"),
        }
    }

    fn branch(name: &str, local: bool) -> WireStartPoint {
        WireStartPoint::Branch {
            name: name.into(),
            local,
            commit: None,
        }
    }

    fn ok(base: Option<&str>, points: Vec<WireStartPoint>) -> Result<StartPoints, NoStartPoints> {
        Ok(StartPoints {
            no_repository: false,
            base: base.map(str::to_owned),
            points,
        })
    }

    fn labels(picker: &StartPicker, list: StartList) -> Vec<(String, BranchPlace, bool)> {
        picker
            .rows(list)
            .into_iter()
            .map(|row| (row.label, row.place.unwrap(), row.checked))
            .collect()
    }

    #[test]
    fn a_new_branch_starts_from_the_default_branch_until_another_is_picked() {
        let mut picker = StartPicker::default();
        assert_eq!(picker.label(StartList::Bases), "Default base");
        let search = picker.first_search().unwrap();
        assert_eq!(search.kind, WireStartKind::Branch);
        assert_eq!(picker.first_search(), None, "once");
        picker.found(
            search.id,
            ok(
                Some("origin/main"),
                vec![branch("main", true), branch("release/2", false)],
            ),
        );
        assert_eq!(picker.label(StartList::Bases), "origin/main");
        assert_eq!(picker.worktree_start(), WireStartFrom::DefaultBranch);
        assert_eq!(
            labels(&picker, StartList::Bases),
            [
                ("origin/main".to_owned(), BranchPlace::Default, true),
                ("main".to_owned(), BranchPlace::Local, false),
                ("release/2".to_owned(), BranchPlace::Remote, false),
            ]
        );
        picker.pick(StartPick::Base("release/2".into()));
        assert_eq!(picker.label(StartList::Bases), "release/2");
        assert_eq!(
            picker.worktree_start(),
            WireStartFrom::BaseBranch {
                name: "release/2".into()
            }
        );
        // A search lists only what it found; the pick stays.
        let typed = picker.set_query(StartList::Bases, "mai");
        picker.found(typed, ok(None, vec![branch("main", true)]));
        assert_eq!(
            labels(&picker, StartList::Bases),
            [("main".to_owned(), BranchPlace::Local, false)]
        );
        assert_eq!(picker.label(StartList::Bases), "release/2");
        picker.pick(StartPick::DefaultBase);
        assert_eq!(picker.worktree_start(), WireStartFrom::DefaultBranch);
    }

    /// As Zed's branch picker: local branches over origin's, each with its
    /// last commit.
    #[test]
    fn a_branch_says_who_committed_to_it_last_when_and_what() {
        const DAY: u64 = 24 * 60 * 60 * 1000;
        let with_commit = |name: &str, local| WireStartPoint::Branch {
            name: name.into(),
            local,
            commit: Some(WireBranchCommit {
                author: "Ana".into(),
                committed_at_ms: 100 * DAY,
                subject: "Cut 2.0".into(),
            }),
        };
        let mut picker = StartPicker::default();
        let search = picker.first_search().unwrap();
        picker.found(
            search.id,
            ok(
                Some("origin/main"),
                vec![with_commit("main", true), with_commit("release/2", false)],
            ),
        );
        let rows = picker.rows(StartList::Bases);
        let shown: Vec<_> = rows
            .iter()
            .map(|row| (row.label.as_str(), row.place.unwrap().section()))
            .collect();
        assert_eq!(
            shown,
            [
                ("origin/main", None),
                ("main", Some("Local branches")),
                ("release/2", Some("Remote branches")),
            ]
        );
        assert_eq!(
            rows[1].detail(103 * DAY, 0),
            ["Ana", "3 days ago", "Cut 2.0"]
        );
        assert_eq!(rows[0].detail(103 * DAY, 0), ["The default branch"]);
    }

    #[test]
    fn an_issue_is_picked_from_the_latest_search_and_can_be_unpicked() {
        let mut picker = StartPicker::default();
        let first = picker.open(StartList::Issues);
        assert_eq!(
            (first.kind, first.query.as_str()),
            (WireStartKind::Issue, "")
        );
        assert!(picker.loading(StartList::Issues));
        let typed = picker.set_query(StartList::Issues, "csv");
        // An answer to the empty search, overtaken by typing, is dropped.
        picker.found(first.id, ok(None, vec![issue(1, "Old")]));
        assert!(picker.rows(StartList::Issues).is_empty());
        assert!(picker.loading(StartList::Issues));
        let search = picker.search_for(StartList::Issues, typed).unwrap();
        assert_eq!(search.query, "csv");
        picker.found(
            search.id,
            ok(None, vec![issue(12345, "CSV export breaks on emoji")]),
        );
        assert!(!picker.loading(StartList::Issues));
        let rows = picker.rows(StartList::Issues);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].number.as_deref(), Some("#12345"));
        assert_eq!(picker.label(StartList::Issues), "Issue");

        picker.pick(rows[0].pick.clone());
        assert_eq!(picker.label(StartList::Issues), "#12345");
        assert_eq!(
            picker.tooltip(StartList::Issues),
            "Issue #12345: CSV export breaks on emoji"
        );
        assert_eq!(
            picker.worktree_start(),
            WireStartFrom::Issue {
                number: 12345,
                title: "CSV export breaks on emoji".into(),
                seed: false,
                base: None,
            }
        );
        picker.pick(StartPick::Base("release/2".into()));
        assert!(matches!(
            picker.worktree_start(),
            WireStartFrom::Issue { base: Some(base), .. } if base == "release/2"
        ));

        // Opened again, it starts from an empty search and offers to
        // unpick it.
        picker.open(StartList::Issues);
        let rows = picker.rows(StartList::Issues);
        assert_eq!(rows[0].pick, StartPick::NoIssue);
        assert!(rows[1].checked);
        picker.pick(StartPick::NoIssue);
        assert_eq!(picker.issue(), None);
    }

    #[test]
    fn each_pickers_answer_is_its_own() {
        let mut picker = StartPicker::default();
        let bases = picker.first_search().unwrap();
        let issues = picker.open(StartList::Issues);
        assert_ne!(bases.id, issues.id);
        picker.found(issues.id, ok(None, vec![issue(12345, "CSV")]));
        picker.found(bases.id, ok(None, vec![branch("main", true)]));
        assert_eq!(picker.rows(StartList::Issues).len(), 1);
        assert_eq!(labels(&picker, StartList::Bases).len(), 2);
    }

    /// An answer for a draft that was left is not taken for the next
    /// one's: its project may be another.
    #[test]
    fn a_new_draft_takes_no_answer_meant_for_the_last() {
        let mut picker = StartPicker::default();
        let old = picker.first_search().unwrap();
        picker.pick(StartPick::Base("release/2".into()));
        picker.reset();
        assert_eq!(picker.worktree_start(), WireStartFrom::DefaultBranch);
        let new = picker.first_search().unwrap();
        picker.found(old.id, ok(Some("origin/old"), Vec::new()));
        assert_eq!(picker.label(StartList::Bases), "Default base");
        picker.found(new.id, ok(Some("origin/main"), Vec::new()));
        assert_eq!(picker.label(StartList::Bases), "origin/main");
    }

    /// While what is typed has no answer yet, the rows found for the search
    /// before it stay, but none can be picked.
    #[test]
    fn rows_of_an_earlier_search_cannot_be_picked() {
        let mut picker = StartPicker::default();
        let first = picker.open(StartList::Issues);
        picker.found(first.id, ok(None, vec![issue(7, "Newest")]));
        assert!(picker.rows(StartList::Issues)[0].enabled);
        let typed = picker.set_query(StartList::Issues, "csv");
        let rows = picker.rows(StartList::Issues);
        assert_eq!((rows.len(), rows[0].enabled), (1, false));
        picker.found(typed, ok(None, vec![issue(9, "CSV")]));
        assert!(picker.rows(StartList::Issues)[0].enabled);
        // Opened again, what was found for "csv" is not the empty search's.
        picker.open(StartList::Issues);
        assert!(!picker.rows(StartList::Issues)[0].enabled);
    }

    /// A first search lost with the connection is asked again, for what is
    /// typed by then; one the daemon answered is not.
    #[test]
    fn a_first_search_that_was_lost_is_asked_again() {
        let mut picker = StartPicker::default();
        let lost = picker.first_search().unwrap();
        picker.found(lost.id, Err(NoStartPoints::Unanswered("offline".into())));
        assert_eq!(picker.problem(StartList::Bases), Some("offline"));
        picker.set_query(StartList::Bases, "rel");
        let again = picker.first_search().unwrap();
        assert_eq!(again.query, "rel");
        picker.found(again.id, Err(NoStartPoints::Refused("gone".into())));
        assert_eq!(picker.first_search(), None);
    }

    #[test]
    fn a_search_typed_over_is_not_sent() {
        let mut picker = StartPicker::default();
        picker.open(StartList::Bases);
        let first = picker.set_query(StartList::Bases, "f");
        let second = picker.set_query(StartList::Bases, "fe");
        assert_eq!(picker.search_for(StartList::Bases, first), None);
        assert!(picker.search_for(StartList::Bases, second).is_some());
        assert_eq!(
            picker.set_query(StartList::Bases, "fe"),
            second,
            "the same query is no new search"
        );
    }

    #[test]
    fn what_could_not_be_found_says_why() {
        let mut picker = StartPicker::default();
        let search = picker.open(StartList::Issues);
        let why = "This project's origin is not on GitHub.";
        picker.found(search.id, Err(NoStartPoints::Refused(why.into())));
        assert_eq!(picker.empty_text(StartList::Issues), why);
        assert_eq!(picker.problem(StartList::Issues), Some(why));
        let search = picker.open(StartList::Issues);
        picker.found(search.id, ok(None, Vec::new()));
        assert_eq!(
            picker.empty_text(StartList::Issues),
            "No open issue matches."
        );
        assert_eq!(picker.problem(StartList::Issues), None);
    }
}
